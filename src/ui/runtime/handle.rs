//! `TuiHandle` — the facade impl over the loop mailbox (`TUI_DESIGN` §3): the blocking
//! calls' oneshot three-way-select discipline with the eager revoke, every
//! fire-and-forget verb, `BusyGuard`/`ScopeGuard` wiring, `start_stream`'s turn-scope
//! push, `close` (flush → quit → join via `spawn_blocking`), and the `TermGuard`
//! raw-mode restore.
//!
//! **Reply-channel discipline** (Go's "buffered(1) + three-way select" law, ui.go:186):
//! each blocking call creates a `tokio::sync::oneshot`, sends its request message, then
//! selects over {the reply; the caller's cancel token → send the revoke message
//! (`ReadCancel`/`SurfaceCancel`) and resolve the cancelled shape; `done` →
//! `Err(Closed)`}. The loop stores reply senders as `Option` and `.take()`s them, so a
//! double send is unrepresentable; a dropped receiver IS a revoked waiter (send results
//! are ignored, never unwrapped). **Shutdown fails all waiters:** when the loop thread
//! exits, its `Model` drops every parked sender (receivers resolve `Err(Closed)`) and
//! `done` is cancelled (pending selects resolve). Liveness at idle is wart W10: the
//! loop's poll deadline is always finite, so a request or `Quit` posted while the loop
//! is fully idle drains within one `IDLE_POLL_MAX`.
//!
//! **Ordering:** fire-and-forget verbs never block — region verbs publish under the
//! shared `Mutex<Region>` (chunked `Scrollback` batches, then the snapshot), pure loop
//! verbs are one mailbox send; the mailbox FIFO preserves arrival order for the single
//! consumer (the Go publish-under-the-lock law's Rust shape).

use std::io::{self, Write};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use crate::sync::lock;
use std::thread;
use std::time::Duration;

use crate::BoxFuture;
use crate::ui::block::{Block, UserBlock};
use crate::ui::facade::{
    BusyGuard, Delivered, Dialogs, Input, Picture, ProgressState, ScopeGuard, StatusData,
    Suggestion, TabbedResult, TabbedSpec, TurnBusy, Ui, UiError, UiStreamSink,
    sanitize_window_title,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::event_loop::{CrosstermEvents, EventSource, LoopShared, run_loop};
use super::msgs::{MailboxPublish, UiMsg};
use super::screen::images::{ImageOp, delete_seq};
use super::term::Term;
use crate::ui::render::region::{Emit, Region};
use crate::ui::render::sink::StreamSink;
use crate::ui::{Tui, TuiOptions};

/// Restores the terminal — bracketed paste off, cursor shown, raw mode off — exactly
/// once, on `Drop`. The loop thread holds it across `run_loop` so EVERY exit path
/// (clean `Quit`, a draw error) restores; `Tui::start`'s failure paths restore through
/// it too. `panic = "abort"` means no unwind-based restore: [`install_panic_hook`] restores first
/// instead (proven by L4 45 through a debug build's `IOTA_TEST_PANIC` hook).
pub(crate) struct TermGuard(());

impl TermGuard {
    /// Arms the restore; call right after `enable_raw_mode` succeeded.
    pub(crate) fn new() -> Self {
        Self(())
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// A program the terminal is lent to told to end (`SIGTERM`); bracketed paste off, cursor shown, raw mode off — when raw mode is on, and a no-op otherwise, so a
/// headless run's stdout never sees the sequences and a second call (the guard after [`Ui::close`]
/// gave up on the loop, or a forced exit) writes nothing. Best-effort: restore errors are
/// unreportable on an exit path. The alternate screen a run still holds (a panic, a second
/// SIGTERM, a loop that died before its exit) is left first, the pictures sent to it deleted — once, like the rest; the
/// conversation is not written out on these paths.
pub(crate) fn restore_terminal() {
    // A program the terminal is lent to would go on holding it: it is told to end.
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(super::screen::LENT_TO.swap(0, Ordering::Relaxed))
        && pid > 0
    {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
    let mouse = super::screen::MOUSE_ACTIVE.swap(false, Ordering::Relaxed);
    if super::screen::ALT_ACTIVE.swap(false, Ordering::Relaxed) {
        let mut out = io::stdout();
        for id in &super::screen::IMAGES_SENT {
            let id = id.swap(0, Ordering::Relaxed);
            if id != 0 {
                let _ = out.write_all(delete_seq(id).as_bytes());
            }
        }
        if mouse {
            let _ = out.write_all(super::screen::MOUSE_OFF);
        }
        let _ = out.write_all(super::screen::LEAVE);
        let _ = out.flush();
    }
    if !crossterm::terminal::is_raw_mode_enabled().unwrap_or(false) {
        return;
    }
    let mut out = io::stdout();
    let _ = crossterm::execute!(
        out,
        crossterm::event::DisableBracketedPaste,
        crossterm::cursor::Show
    );
    let _ = crossterm::terminal::disable_raw_mode();
}

/// Makes a panic hand the terminal back before it reports (`panic = "abort"` still runs the hook):
/// the alternate screen left, raw mode and bracketed paste off, so the report lands on the shell's
/// screen. Once per process — the session picker and the REPL both take the terminal.
pub(crate) fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            prev(info);
        }));
    });
}

/// How long [`Ui::close`] waits for the loop thread to stop after `Quit`. An idle loop drains `Quit`
/// within one `IDLE_POLL_MAX`; a busy one lands its last inserts first — seconds only on a terminal that
/// is barely reading. A loop that has not stopped by then never will (a terminal operation that does not
/// return), and the run must still end: the caller restores the terminal and goes on without it.
pub(crate) const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// The facade handle (`TUI_CONTRACTS` §2): shared by every consumer, talks to the
/// `"iota-tui"` loop thread through the mailbox and to the region (the call preview)
/// through the shared `Mutex<Region>`.
pub(crate) struct TuiHandle {
    /// The loop mailbox (unbounded; producers are human/turn-paced — the documented
    /// backpressure choice).
    tx: mpsc::Sender<UiMsg>,
    /// Terminal width in columns (starts 80; the loop's resize pass stores).
    width: Arc<AtomicU16>,
    /// Terminal height in rows (starts 24 — "24 until the first resize event").
    height: Arc<AtomicU16>,
    /// The call preview; every region verb publishes under this lock.
    region: Arc<Mutex<Region>>,
    /// Cancelled when the loop thread exits (background reporters select on it).
    done: CancellationToken,
    /// The loop's io error, stored on exit; [`Ui::close`] returns it once.
    err: Mutex<Option<io::Error>>,
    /// The loop thread's join handle; [`Ui::close`] takes it exactly once.
    join: Mutex<Option<thread::JoinHandle<()>>>,
    /// `read_input` waiter ids — [`UiMsg::ReadCancel`] revokes only the SAME id.
    next_read_id: AtomicU64,
    /// The surfaces open now ([`Ui::tabbed`] counts them).
    dialogs: Dialogs,
}

/// Spawns the named `"iota-tui"` loop thread over an already-built terminal and event
/// source, and wires the facade handle around its mailbox. `restore` rides into the
/// thread so the terminal is restored on every exit path (`None` for headless tests).
pub(crate) fn spawn<W, E>(
    term: Term<W>,
    events: E,
    width: Arc<AtomicU16>,
    height: Arc<AtomicU16>,
    restore: Option<TermGuard>,
) -> io::Result<Arc<TuiHandle>>
where
    W: Write + Send + 'static,
    E: EventSource + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let region = Arc::new(Mutex::new(Region::new(Emit::Live {
        tx: Box::new(MailboxPublish(tx.clone())),
    })));
    let handle = Arc::new(TuiHandle {
        tx,
        width: Arc::clone(&width),
        height: Arc::clone(&height),
        region: Arc::clone(&region),
        done: CancellationToken::new(),
        err: Mutex::new(None),
        join: Mutex::new(None),
        next_read_id: AtomicU64::new(1),
        dialogs: Dialogs::default(),
    });
    let shared = LoopShared { width, height };
    let thread_handle = Arc::clone(&handle);
    let join = thread::Builder::new()
        .name("iota-tui".to_owned())
        .spawn(move || {
            let result = run_loop(&rx, events, term, shared);
            // Every exit path: restore the terminal FIRST, then fail the waiters —
            // dropping the loop's Model already dropped every parked reply sender
            // (their receivers resolve Err(Closed)), and cancelling `done` resolves
            // the callers' pending selects.
            drop(restore);
            if let Err(e) = result {
                *lock(&thread_handle.err) = Some(e);
            }
            thread_handle.done.cancel();
        })?;
    *lock(&handle.join) = Some(join);
    Ok(handle)
}

/// `Tui::start` (`TUI_CONTRACTS` §5): enables raw mode + bracketed paste, queries the
/// initial size into the shared atomics (bubbletea sent `WindowSizeMsg` automatically;
/// crossterm is asked once here), and spawns the `"iota-tui"` loop thread owning the full
/// screen (one OS thread — `event::poll` blocks, and wart W8 wants a single crossterm owner).
/// The terminal is asked nothing else: no cursor query.
pub(crate) fn start(opts: TuiOptions) -> io::Result<Tui> {
    crossterm::terminal::enable_raw_mode()?;
    // From here on every failure path restores the terminal via the guard.
    let restore = TermGuard::new();
    crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste)?;
    let (w, h) = crossterm::terminal::size()?;
    let width = Arc::new(AtomicU16::new(if w > 0 { w } else { 80 }));
    let height = Arc::new(AtomicU16::new(if h > 0 { h } else { 24 }));
    install_panic_hook();
    let term = Term::new(Box::new(io::stdout), opts.mouse)?;
    let handle = spawn(term, CrosstermEvents::new(), width, height, Some(restore))?;
    handle.job_control();
    // The probed tone is the loop's first message: the input shade follows it from frame one.
    handle.set_dark_background(opts.dark);
    Ok(Tui { handle })
}

impl TuiHandle {
    /// Job control from outside, each signal a loop message. SIGTSTP is [`UiMsg::Suspend`]: the loop
    /// hands the terminal back before the process stops, which the default action would not (it
    /// would stop with the alternate screen and raw mode still up); Ctrl+Z is a key in raw mode and
    /// takes the same path (`keys.rs`). SIGCONT is [`UiMsg::Resumed`]: a stop the loop never saw —
    /// `SIGTTIN`, `SIGTTOU`, `kill -STOP` — ends with the shell's `fg` handing the terminal over
    /// cooked, so the loop takes it back whole (`Term::reassert`). Needs the runtime `Tui::start`
    /// runs on; without one both signals keep their default actions.
    #[cfg(unix)]
    fn job_control(&self) {
        use nix::sys::signal::Signal;
        self.forward(Signal::SIGTSTP, || UiMsg::Suspend);
        self.forward(Signal::SIGCONT, || UiMsg::Resumed);
    }

    /// Sends the loop `msg()` on every `sig`, until the loop is gone.
    #[cfg(unix)]
    fn forward(&self, sig: nix::sys::signal::Signal, msg: fn() -> UiMsg) {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let tx = self.tx.clone();
        rt.spawn(async move {
            let Ok(mut caught) = signal(SignalKind::from_raw(sig as i32)) else {
                return;
            };
            while caught.recv().await.is_some() {
                if tx.send(msg()).is_err() {
                    return;
                }
            }
        });
    }

    // No job control off unix; the twin keeps the unix method's signature, so `self` goes unused.
    #[cfg(not(unix))]
    #[allow(clippy::unused_self)]
    fn job_control(&self) {}
}

impl Ui for TuiHandle {
    fn read_input<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Input, UiError>> {
        Box::pin(async move {
            let id = self.next_read_id.fetch_add(1, Ordering::Relaxed);
            let (reply_tx, mut reply_rx) = oneshot::channel();
            if self
                .tx
                .send(UiMsg::ReadReq {
                    id,
                    reply: reply_tx,
                })
                .is_err()
            {
                return Err(UiError::Closed);
            }
            tokio::select! {
                biased;
                r = &mut reply_rx => return r.unwrap_or(Err(UiError::Closed)),
                () = cancel.cancelled() => {}
                () = self.done.cancelled() => return Err(UiError::Closed),
            }
            // Revoke, acknowledged (X-84). The loop may already have served the waiter — a submit or a notice
            // it handled before this message — so the reply channel stays open until the ack: the mailbox is
            // FIFO and the loop sends any reply before it acks, so a reply that won the race is read here and
            // returned, never dropped. Only the ack alone means nothing was delivered. A later submit finds no
            // waiter and queues (the loop revokes only the SAME id — a newer waiter is untouched).
            let (ack_tx, ack_rx) = oneshot::channel();
            if self.tx.send(UiMsg::ReadCancel { id, ack: ack_tx }).is_err() {
                return Err(UiError::Closed);
            }
            // The ack alone decides: a revoked waiter's reply sender is dropped, which closes the channel
            // before the ack lands, so the reply is read only once the ack is in.
            let acked = tokio::select! {
                biased;
                a = ack_rx => a.is_ok(),
                () = self.done.cancelled() => false,
            };
            match reply_rx.try_recv() {
                Ok(r) => r,
                Err(_) if acked => Err(UiError::Cancelled),
                Err(_) => Err(UiError::Closed),
            }
        })
    }

    fn open_surface<'a>(
        &'a self,
        cancel: &'a CancellationToken,
        spec: TabbedSpec,
    ) -> BoxFuture<'a, Result<TabbedResult, UiError>> {
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if self
                .tx
                .send(UiMsg::TabbedOpen {
                    spec,
                    reply: reply_tx,
                })
                .is_err()
            {
                return Err(UiError::Closed);
            }
            tokio::select! {
                biased;
                r = reply_rx => r.map_err(|_| UiError::Closed),
                () = cancel.cancelled() => {
                    let _ = self.tx.send(UiMsg::SurfaceCancel);
                    Err(UiError::Interrupted)
                }
                () = self.done.cancelled() => Err(UiError::Closed),
            }
        })
    }

    fn dialogs(&self) -> &Dialogs {
        &self.dialogs
    }

    fn next_edit<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, UiError>> {
        Box::pin(async move {
            // A dropped receiver is the revoke: a Ctrl+G meeting it finds the send refused and does nothing.
            let (reply_tx, reply_rx) = oneshot::channel();
            if self.tx.send(UiMsg::EditReq(reply_tx)).is_err() {
                return Err(UiError::Closed);
            }
            tokio::select! {
                biased;
                r = reply_rx => r.map_err(|_| UiError::Closed),
                () = cancel.cancelled() => Err(UiError::Cancelled),
                () = self.done.cancelled() => Err(UiError::Closed),
            }
        })
    }

    fn run_external(
        &self,
        argv: Vec<std::ffi::OsString>,
    ) -> BoxFuture<'_, io::Result<std::process::ExitStatus>> {
        Box::pin(async move {
            let closed = || io::Error::other(UiError::Closed);
            let (reply_tx, reply_rx) = oneshot::channel();
            if self
                .tx
                .send(UiMsg::Exec {
                    argv,
                    reply: reply_tx,
                })
                .is_err()
            {
                return Err(closed());
            }
            tokio::select! {
                biased;
                r = reply_rx => r.unwrap_or_else(|_| Err(closed())),
                () = self.done.cancelled() => Err(closed()),
            }
        })
    }

    fn edit_done(&self, text: Option<String>, notice: Option<String>) {
        let _ = self.tx.send(UiMsg::Draft { text, notice });
    }

    fn take_queued_messages(&self) -> BoxFuture<'_, Vec<Input>> {
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if self.tx.send(UiMsg::TakeQueued { reply: reply_tx }).is_err() {
                return Vec::new();
            }
            tokio::select! {
                biased;
                r = reply_rx => r.unwrap_or_default(),
                // Go returns nil once the Program died (ui.go:207-217).
                () = self.done.cancelled() => Vec::new(),
            }
        })
    }

    fn close(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            // Quit: every commit went to the mailbox ahead of it (FIFO), and wart W10
            // guarantees a fully idle loop drains Quit within one 50ms poll deadline (the
            // close-at-idle deadlock regression).
            let _ = self.tx.send(UiMsg::Quit);
            if tokio::time::timeout(CLOSE_GRACE, self.done.cancelled())
                .await
                .is_err()
            {
                // The loop is wedged and holds the guard: restore from here, and leave the thread
                // (the process exit ends it). Nothing is joined — the join would wait just the same.
                restore_terminal();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the terminal loop did not stop",
                ));
            }
            let join = lock(&self.join).take();
            if let Some(handle) = join {
                // Join off the async worker (a thread join is blocking I/O); the
                // thread is already past `done.cancel()`, so this is brief. A
                // panicked loop thread is unreachable under the lint wall — the
                // join result is deliberately ignored (the stored io error is the
                // real outcome).
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
            // A second close finds the slots empty and returns Ok(()).
            match lock(&self.err).take() {
                Some(e) => Err(e),
                None => Ok(()),
            }
        })
    }

    fn enqueue(&self, input: Input) {
        // Fire-and-forget like every other injection: a closed loop drops it, and the caller (a job
        // supervisor task) must never block on the UI.
        let _ = self.tx.send(UiMsg::Enqueue(input));
    }

    fn deliver(&self, input: Input, cap: usize) -> BoxFuture<'_, Result<Delivered, UiError>> {
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if self
                .tx
                .send(UiMsg::Deliver {
                    input,
                    cap,
                    reply: reply_tx,
                })
                .is_err()
            {
                return Err(UiError::Closed);
            }
            tokio::select! {
                biased;
                r = reply_rx => r.map_err(|_| UiError::Closed),
                () = self.done.cancelled() => Err(UiError::Closed),
            }
        })
    }

    fn print(&self, blocks: Vec<Block>) {
        if blocks.is_empty() {
            return; // ui.go:220-222
        }
        lock(&self.region).commit(blocks);
    }

    fn user_block(&self, display: &str, claimed: Option<&str>) {
        lock(&self.region).commit(vec![Block::laid(UserBlock::new(display, claimed))]);
    }

    fn start_stream(&self, cancel: CancellationToken) -> Box<dyn UiStreamSink> {
        // The TURN cancel scope (stack index 0) — sink.done() pops it (ui.go:248).
        let _ = self.tx.send(UiMsg::ScopePush(cancel));
        let tx = self.tx.clone();
        Box::new(StreamSink::new(Arc::clone(&self.region), move || {
            let _ = tx.send(UiMsg::ScopePop);
        }))
    }

    fn busy(&self, label: &str) -> BusyGuard {
        let _ = self.tx.send(UiMsg::BusyOn(label.to_owned()));
        let tx = self.tx.clone();
        BusyGuard::new(move || {
            let _ = tx.send(UiMsg::BusyOff);
        })
    }

    fn busy_detail(&self, detail: &str) {
        let _ = self.tx.send(UiMsg::BusyDetail(detail.to_owned()));
    }

    fn turn_busy(&self, state: TurnBusy) {
        let _ = self.tx.send(UiMsg::Turn(state));
    }

    fn push_cancel_scope(&self, cancel: CancellationToken) -> ScopeGuard {
        let _ = self.tx.send(UiMsg::ScopePush(cancel));
        let tx = self.tx.clone();
        ScopeGuard::new(move || {
            let _ = tx.send(UiMsg::ScopePop);
        })
    }

    fn set_status(&self, s: StatusData) {
        let _ = self.tx.send(UiMsg::Status(s));
    }

    fn set_title(&self, title: &str) {
        // Sanitized HERE — a security property (ui.go:297-313): the loop emits the
        // title as a raw OSC sequence, so control bytes must never reach it.
        let _ = self.tx.send(UiMsg::Title(sanitize_window_title(title)));
    }

    fn set_slash_commands(&self, cmds: Vec<Suggestion>) {
        let _ = self.tx.send(UiMsg::Commands(cmds));
    }

    fn set_jobs(&self, jobs: Vec<crate::shell::jobs::JobInfo>) {
        let _ = self.tx.send(UiMsg::Jobs(jobs));
    }

    fn call_preview(&self, label: &str) {
        lock(&self.region).open_call_preview(label);
    }

    fn call_detail(&self, detail: &str) {
        lock(&self.region).set_call_detail(detail);
    }

    fn call_line(&self, line: &str) {
        lock(&self.region).preview_line(line);
    }

    fn close_preview(&self) {
        lock(&self.region).close_preview();
    }

    fn pause_clock(&self) {
        lock(&self.region).pause_clock();
    }

    fn resume_clock(&self) {
        lock(&self.region).resume_clock();
    }

    fn call_body(&self, rows: Vec<String>) {
        // Like `call_detail`: straight into the region, no mailbox hop (handle.rs precedent).
        lock(&self.region).set_call_body(rows);
    }

    fn image(&self, picture: Picture) {
        let _ = self.tx.send(UiMsg::Image(ImageOp::Add(picture)));
    }

    fn drop_images(&self) {
        let _ = self.tx.send(UiMsg::Image(ImageOp::Clear));
    }

    fn set_progress(&self, s: ProgressState) {
        let _ = self.tx.send(UiMsg::Progress(s));
    }

    fn notify(&self, text: &str) {
        // Sanitized HERE like the title: the loop emits it as a raw OSC 9 sequence.
        let _ = self.tx.send(UiMsg::Notify(sanitize_window_title(text)));
    }

    fn in_band(&self, seq: &str) {
        let _ = self.tx.send(UiMsg::InBand(seq.to_owned()));
    }

    fn rewrite_on_resume(&self, rewrite: crate::ui::facade::Rewrite) {
        let _ = self.tx.send(UiMsg::RewriteOnResume(rewrite));
    }

    fn set_dark_background(&self, dark: bool) {
        let _ = self.tx.send(UiMsg::DarkBackground(dark));
    }

    fn background_from_host(&self) {
        let _ = self.tx.send(UiMsg::BackgroundFromHost);
    }

    fn requery_background(&self) -> BoxFuture<'_, Option<bool>> {
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            self.tx.send(UiMsg::RequeryBackground(reply_tx)).ok()?;
            tokio::select! {
                biased;
                answer = reply_rx => answer.ok().flatten(),
                () = self.done.cancelled() => None,
            }
        })
    }

    fn width(&self) -> u16 {
        self.width.load(Ordering::Relaxed)
    }

    fn height(&self) -> u16 {
        self.height.load(Ordering::Relaxed)
    }

    fn done(&self) -> CancellationToken {
        self.done.clone()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    //! WP45 facade-contract suite: the blocking calls' three-way-select discipline over the
    //! REAL loop thread (waiter delivery, eager revoke, idle Ctrl+C, shutdown failing
    //! waiters), the surface reply path, and `close` (flush → quit → join) including the
    //! close-at-idle W10 regression.
    //!
    //! The modules under test are crate-private by design (`TUI_CONTRACTS` §5), so these tests live
    //! in-file (formerly a `#[path]`-mounted `tests/facade.rs` of the terminal crate; merged 2026-09-02).

    use std::future::Future;

    use std::pin::Pin;
    use std::sync::atomic::AtomicU16;
    use std::sync::{Arc, mpsc};
    use std::task::{Context, Poll, Waker};
    use std::thread;
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    use crate::ui::block::Block;
    use crate::ui::facade::{SelectSpec, Ui, UiError};
    use crate::ui::testutil::{ChannelEvents, SharedBuf};
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use tokio_util::sync::CancellationToken;

    /// The facade under test: the REAL `crate::ui::runtime::handle::spawn` loop thread over a headless
    /// terminal, driven through the `Arc<TuiHandle>` exactly like a consumer.
    struct FacadeHarness {
        ui: Arc<crate::ui::runtime::handle::TuiHandle>,
        etx: mpsc::Sender<Event>,
        buf: SharedBuf,
    }

    fn start_facade() -> FacadeHarness {
        let width = Arc::new(AtomicU16::new(80));
        let height = Arc::new(AtomicU16::new(24));
        let buf = SharedBuf::default();
        let wtr = buf.clone();
        let t = crate::ui::runtime::term::Term::headless(
            Box::new(move || wtr.clone()),
            ratatui::layout::Size::new(80, 24),
            false,
        )
        .unwrap();
        let (etx, erx) = mpsc::channel();
        let events = ChannelEvents::new(erx);
        let ui = crate::ui::runtime::handle::spawn(t, events, width, height, None).unwrap();
        FacadeHarness { ui, etx, buf }
    }

    impl FacadeHarness {
        fn contents(&self) -> String {
            let mut p = vt100::Parser::new(24, 80, 500);
            p.process(&self.buf.bytes());
            p.screen().contents()
        }

        fn wait_until(&self, timeout: Duration, pred: impl Fn(&Self) -> bool) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if pred(self) {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            pred(self)
        }

        fn wait_frame(&self) {
            assert!(
                self.wait_until(Duration::from_secs(2), |h| h.contents().contains('─')),
                "initial frame never painted:\n{}",
                self.contents()
            );
        }

        fn key(&self, code: KeyCode, mods: KeyModifiers) {
            self.etx
                .send(Event::Key(KeyEvent::new(code, mods)))
                .unwrap();
        }

        fn type_text(&self, s: &str) {
            for c in s.chars() {
                self.key(KeyCode::Char(c), KeyModifiers::NONE);
            }
        }

        /// Waits until the terminal is lent: the alternate screen left in what was written since
        /// byte `since`. The loop is then inside the program's wait, serving only its mailbox.
        #[cfg(unix)]
        fn wait_lent(&self, since: usize) {
            assert!(
                self.wait_until(Duration::from_secs(5), |h| has(
                    &h.buf.bytes()[since..],
                    b"\x1b[?1049l"
                )),
                "the terminal was never lent"
            );
        }

        /// Returns once the loop has APPLIED every mailbox message posted before this call.
        ///
        /// A facade request travels on the mailbox, a key travels on the event channel, and
        /// `run_loop` drains events BEFORE the mailbox on every iteration — so a key sent after a
        /// request can still meet a model that has not seen the request yet. `wait_until` cannot
        /// close that gap for a `read_input`: parking a waiter leaves no mark on the frame.
        /// `TakeQueued` can, because it is a request with a REPLY over that same single-consumer
        /// FIFO — when its answer lands, everything posted ahead of it has been applied. The
        /// assert pins the one precondition: it is a barrier only while the queue is empty,
        /// because otherwise it would also DRAIN the queue it walks past.
        async fn barrier(&self) {
            let drained = bounded("the barrier", self.ui.take_queued_messages()).await;
            assert!(
                drained.is_empty(),
                "barrier drained queued input: {drained:?}"
            );
        }
    }

    /// Awaits `f`, failing the test after 10 s with `what` named: a wait the loop never answers
    /// fails in seconds instead of holding the CI job until its timeout.
    async fn bounded<T>(what: &str, f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), f)
            .await
            .unwrap_or_else(|_| panic!("stalled: {what}"))
    }

    /// One poll of `f` under a no-op waker — enough to run an async block up to its first await,
    /// which for every facade call is AFTER it has posted its mailbox request.
    fn poll_once<F: Future + Unpin>(f: &mut F) -> Poll<F::Output> {
        Pin::new(f).poll(&mut Context::from_waker(Waker::noop()))
    }

    /// With a pending `read_input`, Enter delivers the input directly (no queueing) and
    /// clears the waiter.
    #[tokio::test(flavor = "multi_thread")]
    async fn enter_delivers_the_input_to_the_pending_reader() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut read = h.ui.read_input(&cancel);
        assert!(poll_once(&mut read).is_pending());
        h.barrier().await; // the waiter is parked
        h.type_text("hello");
        h.key(KeyCode::Enter, KeyModifiers::NONE);
        let got = bounded("the reader's answer", read)
            .await
            .expect("waiter delivered");
        assert_eq!(got.text, "hello");
        assert_eq!(got.display, "hello");
        h.ui.close().await.expect("close");
    }

    /// A `read_input` whose cancel token died revokes its waiter eagerly, so a later
    /// submit queues instead of vanishing into a dead channel — the next `read_input`
    /// drains it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_read_revokes_its_waiter_so_the_next_submit_queues() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut read = h.ui.read_input(&cancel);
        assert!(poll_once(&mut read).is_pending());
        h.barrier().await; // the waiter is parked
        cancel.cancel();
        assert_eq!(
            bounded("the revoke's acknowledgement", read)
                .await
                .expect_err("cancelled call"),
            UiError::Cancelled,
            "the cancel arm resolves the caller once the loop acknowledged the revoke"
        );
        // No grace period: the revoke is acknowledged before the call returns (X-84).
        h.type_text("late");
        h.key(KeyCode::Enter, KeyModifiers::NONE);
        // The late submit queued; a fresh read_input drains the queue head.
        let got = bounded(
            "the queued late submit",
            h.ui.read_input(&CancellationToken::new()),
        )
        .await
        .expect("queued late submit drained");
        assert_eq!(got.text, "late");
        h.ui.close().await.expect("close");
    }

    /// X-84 (B1), through the real loop and handle with no grace period: a submit sent while the revoke is
    /// pending is either the cancelled call's answer or the next call's — never lost. The loop reads terminal
    /// events before its mailbox, so which one it is depends on the scheduler; that it is one of them does not.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_submit_racing_a_revoke_is_never_lost() {
        for round in 0..20 {
            let h = start_facade();
            h.wait_frame();
            let cancel = CancellationToken::new();
            let mut read = h.ui.read_input(&cancel);
            assert!(poll_once(&mut read).is_pending());
            h.barrier().await; // the waiter is parked
            let text = format!("enter {round}");
            h.type_text(&text);
            h.key(KeyCode::Enter, KeyModifiers::NONE);
            cancel.cancel(); // the revoke goes out on the next poll, racing the Enter
            let got = match tokio::time::timeout(Duration::from_secs(10), read)
                .await
                .expect("the revoke was never answered")
            {
                Ok(input) => input,
                Err(UiError::Cancelled) => tokio::time::timeout(
                    Duration::from_secs(10),
                    h.ui.read_input(&CancellationToken::new()),
                )
                .await
                .expect("the Enter was swallowed")
                .expect("queued submit"),
                Err(e) => panic!("round {round}: {e}"),
            };
            assert_eq!(got.text, text, "round {round}");
            h.ui.close().await.expect("close");
        }
    }

    /// The queued-notice variant, deterministic: a notice the mailbox carries ahead of the revoke is served
    /// to the waiter first (FIFO), so the cancelled call returns it instead of `Cancelled`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_notice_ahead_of_a_revoke_is_returned_not_dropped() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut read = h.ui.read_input(&cancel);
        assert!(poll_once(&mut read).is_pending());
        h.barrier().await;
        h.ui.enqueue(crate::ui::facade::Input {
            display: "[background job b1 finished]".to_owned(),
            text: "[background job b1 finished]\nok".to_owned(),
            kind: crate::ui::facade::InputKind::Notice,
        });
        cancel.cancel();
        let got = tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("the revoke was never answered")
            .expect("the notice won the race");
        assert_eq!(got.display, "[background job b1 finished]");
        h.ui.close().await.expect("close");
    }

    /// An idle Ctrl+D that lands while no reader is parked — between a turn's end and the REPL's
    /// next `read_input` — is the next read's answer, not a lost key (tui-plan S4, S2's lead (a)).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_ctrl_d_between_reads_ends_the_next_read() {
        let h = start_facade();
        h.wait_frame();
        h.key(KeyCode::Char('d'), KeyModifiers::CONTROL);
        h.barrier().await;
        let cancel = CancellationToken::new();
        let got = tokio::time::timeout(Duration::from_secs(5), h.ui.read_input(&cancel))
            .await
            .expect("the Ctrl+D pressed between reads was lost");
        assert_eq!(got.expect_err("idle EOF"), UiError::Interrupted);
        h.ui.close().await.expect("close");
    }

    /// With no cancel scopes, Ctrl+C surfaces `Err(Interrupted)` to the pending
    /// `read_input` — the caller's cue to exit (double-Ctrl+C-exits emerges from this).
    /// An idle Ctrl+C is the ONE input this loop drops when no waiter is parked
    /// (`fail_waiter_interrupted` takes an `Option`), and nothing else would ever resolve the call
    /// — so a Ctrl+C that overtakes the `ReadReq` does not fail this test, it hangs it forever.
    /// That is not hypothetical: the 100ms sleep this once slept lost the race on a macOS runner,
    /// libtest has no per-test timeout, and the test binary held the CI job until the 45-minute
    /// cap ended it (run 34772709712). Hence the barrier, and hence the deadline: whatever else
    /// this test does, it must not be able to hang.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_ctrl_c_interrupts_the_pending_reader() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut read = h.ui.read_input(&cancel);
        // `read_input` posts its `ReadReq` before its first await, so one poll is what puts the
        // request IN the mailbox — and it cannot be ready yet, nothing has answered it.
        assert!(poll_once(&mut read).is_pending());
        // …and the barrier is what has the loop apply it before the key below is sent.
        h.barrier().await;
        h.key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let got = tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("Ctrl+C never reached the parked waiter");
        assert_eq!(got.expect_err("idle interrupt"), UiError::Interrupted);
        h.ui.close().await.expect("close");
    }

    /// Shutdown fails ALL outstanding waiters: a parked `read_input` resolves
    /// `Err(Closed)` when the loop exits, and every later blocking call fails fast.
    #[tokio::test(flavor = "multi_thread")]
    async fn waiter_fails_on_shutdown() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut read = h.ui.read_input(&cancel);
        assert!(poll_once(&mut read).is_pending());
        h.barrier().await; // the waiter is parked
        h.ui.close().await.expect("close");
        assert_eq!(
            bounded("the parked waiter's failure", read)
                .await
                .expect_err("shutdown fails the waiter"),
            UiError::Closed
        );
        assert_eq!(
            h.ui.read_input(&CancellationToken::new())
                .await
                .expect_err("closed ui fails immediately"),
            UiError::Closed
        );
    }

    /// The select sugar's reply path over the real loop: the surface renders BELOW the
    /// composer line, and ↓ + Enter resolve the blocked caller with the chosen index.
    #[tokio::test(flavor = "multi_thread")]
    async fn select_below_composer_reply_path() {
        let h = start_facade();
        h.wait_frame();
        let ui = Arc::clone(&h.ui);
        let sel = tokio::spawn(async move {
            let cancel = CancellationToken::new();
            ui.select(
                &cancel,
                SelectSpec {
                    title: "/model".to_owned(),
                    items: vec!["alpha".to_owned(), "beta".to_owned(), "gamma".to_owned()],
                    cursor: 0,
                },
            )
            .await
        });
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h.contents().contains("/model")),
            "surface never rendered:\n{}",
            h.contents()
        );
        let c = h.contents();
        let composer = c.find('─').expect("the composer's upper separator");
        let surface = c.find("/model").expect("surface title");
        assert!(
            composer < surface,
            "selector must render BELOW the composer:\n{c}"
        );
        h.key(KeyCode::Down, KeyModifiers::NONE);
        h.key(KeyCode::Enter, KeyModifiers::NONE);
        let r = bounded("the select reply", sel)
            .await
            .unwrap()
            .expect("select reply");
        assert!(!r.cancelled);
        assert_eq!(r.index, 1);
        h.ui.close().await.expect("close");
    }

    /// ESC cancels the surface WITHOUT firing turn scopes: the blocked caller gets the
    /// cancelled shape and the pushed cancel token stays un-fired.
    #[tokio::test(flavor = "multi_thread")]
    async fn esc_cancels_the_surface_without_firing_the_turn_scope() {
        let h = start_facade();
        h.wait_frame();
        let token = CancellationToken::new();
        let guard = h.ui.push_cancel_scope(token.clone());
        let ui = Arc::clone(&h.ui);
        let sel = tokio::spawn(async move {
            let cancel = CancellationToken::new();
            ui.select(
                &cancel,
                SelectSpec {
                    title: "t".to_owned(),
                    items: vec!["only-item".to_owned()],
                    cursor: 0,
                },
            )
            .await
        });
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h
                .contents()
                .contains("only-item")),
            "surface never rendered:\n{}",
            h.contents()
        );
        h.key(KeyCode::Esc, KeyModifiers::NONE);
        let r = bounded("the select reply", sel)
            .await
            .unwrap()
            .expect("select reply");
        assert!(r.cancelled, "esc should cancel the select");
        assert!(
            !token.is_cancelled(),
            "surface ESC must not fire the turn cancel scope"
        );
        guard.pop();
        h.ui.close().await.expect("close");
    }

    /// `close` commits what is pending BEFORE quitting: the mailbox FIFO lands the `Scrollback`
    /// batches ahead of `Quit`, so the loop pushes them on its way out and the exit writes the
    /// whole conversation into the main screen (X-99) — each line on the final grid ONCE, in
    /// order, and no frame.
    #[tokio::test(flavor = "multi_thread")]
    async fn close_writes_every_row_once_in_order() {
        let h = start_facade();
        h.wait_frame();
        let tail = ["tail-one", "tail-two", "tail-three", "tail-four"];
        h.ui.print(crate::ui::block::Block::rows(tail));
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h
                .contents()
                .contains("tail-four")),
            "the rows never rendered:\n{}",
            h.contents()
        );
        h.ui.close().await.expect("close");
        // The exit wrote the conversation into the main screen — each line on the final grid
        // exactly once, in order, under the transcript mark, and no frame (the frame lives on the
        // alternate screen and is never written out).
        let c = h.contents();
        assert!(
            !c.contains('─'),
            "a frame row left on the main screen:\n{c}"
        );
        let mark = c
            .lines()
            .position(|l| l.contains(crate::ui::runtime::screen::TRANSCRIPT_MARK))
            .expect("the transcript mark");
        let mut last = mark;
        for line in tail {
            let rows: Vec<usize> = c
                .lines()
                .enumerate()
                .filter(|(_, l)| l.contains(line))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(
                rows.len(),
                1,
                "{line}: want the written-out copy alone, got {} occurrences:\n{c}",
                rows.len()
            );
            assert!(rows[0] > last, "{line}: out of order:\n{c}");
            last = rows[0];
        }
    }

    /// The `ui.close()`-at-idle deadlock regression (wart W10): Quit posted while the
    /// loop is FULLY idle terminates it within finite poll deadlines — close returns
    /// promptly, `done` is cancelled, and a second close is a quiet `Ok(())`.
    #[tokio::test(flavor = "multi_thread")]
    async fn close_at_idle_terminates_within_deadline() {
        let h = start_facade();
        h.wait_frame();
        tokio::time::sleep(Duration::from_millis(150)).await; // deep idle: deadlines elapse
        let t0 = Instant::now();
        h.ui.close().await.expect("close at idle");
        let elapsed = t0.elapsed();
        // The 1s bound is 20× the 50ms W10 deadline — generous for CI; an infinite
        // idle poll would hang here forever.
        assert!(
            elapsed < Duration::from_secs(1),
            "close at idle took {elapsed:?} (W10 IDLE_WAKE violated)"
        );
        assert!(
            h.ui.done().is_cancelled(),
            "done cancels when the loop exits"
        );
        h.ui.close().await.expect("second close is Ok(())");
    }

    /// Whether `hay` holds `needle`.
    #[cfg(unix)]
    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// Ctrl+G through the real loop: the parked edit waiter is handed the draft with its paste tag
    /// expanded; a program runs with the terminal lent — the alternate screen left before it and
    /// entered again after — and the answer replaces the draft, the cursor at its end, the status row
    /// saying so.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn ctrl_g_hands_out_the_draft_and_the_answer_replaces_it() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut edit = h.ui.next_edit(&cancel);
        assert!(poll_once(&mut edit).is_pending());
        h.barrier().await; // the edit waiter is parked
        h.etx.send(Event::Paste("one\ntwo".to_owned())).unwrap();
        h.type_text(" tail");
        h.key(KeyCode::Char('g'), KeyModifiers::CONTROL);
        let seed = bounded("the draft handed to the edit waiter", edit)
            .await
            .expect("the waiter was handed the draft");
        assert_eq!(seed, "one\ntwo tail", "paste tags expanded");
        let before = h.buf.bytes().len();
        let status = bounded(
            "the program's exit",
            h.ui.run_external(vec!["sh".into(), "-c".into(), "exit 3".into()]),
        )
        .await
        .expect("the program ran");
        assert_eq!(status.code(), Some(3));
        h.ui.edit_done(Some("edited".to_owned()), Some("draft updated".to_owned()));
        // The loop reads keys before its mailbox: the answer lands first, then the key.
        h.barrier().await;
        h.type_text("!");
        assert!(
            h.wait_until(Duration::from_secs(2), |h| {
                let c = h.contents();
                c.contains("edited!") && c.contains("draft updated")
            }),
            "the draft was not replaced:\n{}",
            h.contents()
        );
        let written = h.buf.bytes()[before..].to_vec();
        let left = written.windows(8).position(|w| w == b"\x1b[?1049l");
        let back = written.windows(8).rposition(|w| w == b"\x1b[?1049h");
        assert!(
            matches!((left, back), (Some(l), Some(b)) if l < b),
            "the alternate screen was not left and entered again"
        );
        h.ui.close().await.expect("close");
    }

    /// Risk 6: the editor's text is applied only to the draft it was handed. One typed meanwhile wins,
    /// and the notice row says the editor's was dropped.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_draft_changed_while_editing_is_kept() {
        let h = start_facade();
        h.wait_frame();
        let cancel = CancellationToken::new();
        let mut edit = h.ui.next_edit(&cancel);
        assert!(poll_once(&mut edit).is_pending());
        h.barrier().await; // the edit waiter is parked
        h.type_text("ab");
        h.key(KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert_eq!(
            bounded("the draft handed to the edit waiter", edit)
                .await
                .unwrap(),
            "ab"
        );
        h.type_text("c");
        h.barrier().await;
        h.ui.edit_done(Some("zzz".to_owned()), Some("draft updated".to_owned()));
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h
                .contents()
                .contains("the draft changed meanwhile")),
            "no notice:\n{}",
            h.contents()
        );
        let c = h.contents();
        assert!(c.contains("abc") && !c.contains("zzz"), "{c}");
        h.ui.close().await.expect("close");
    }

    /// While the terminal is lent nothing is drawn: rows committed meanwhile land once the program
    /// has exited.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn rows_committed_while_lent_land_after() {
        let h = start_facade();
        h.wait_frame();
        // The program runs until the test lets it go, so the row is committed while it certainly runs.
        let dir = tempfile::tempdir().unwrap();
        let go = dir.path().join("go");
        let before = h.buf.bytes().len();
        let mut run = h.ui.run_external(vec![
            "sh".into(),
            "-c".into(),
            r#"while [ ! -e "$1" ]; do sleep 0.02; done"#.into(),
            "sh".into(),
            go.clone().into_os_string(),
        ]);
        assert!(poll_once(&mut run).is_pending());
        h.wait_lent(before);
        h.ui.print(Block::rows(["committed while lent"]));
        h.barrier().await; // the row was applied, while lent
        assert!(
            !has(&h.buf.bytes(), b"committed while lent"),
            "a row was drawn while the terminal was lent"
        );
        std::fs::write(&go, b"").unwrap();
        assert!(
            bounded("the program's exit", run)
                .await
                .expect("ran")
                .success()
        );
        assert!(
            h.wait_until(Duration::from_secs(2), |h| h
                .contents()
                .contains("committed while lent")),
            "the row never landed:\n{}",
            h.contents()
        );
        h.ui.close().await.expect("close");
    }

    /// `close` while the terminal is lent ends the program and the loop well inside `CLOSE_GRACE`.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn close_while_lent_kills_the_program() {
        let h = start_facade();
        h.wait_frame();
        let before = h.buf.bytes().len();
        let mut run = h.ui.run_external(vec!["sleep".into(), "30".into()]);
        assert!(poll_once(&mut run).is_pending());
        h.wait_lent(before);
        let t0 = Instant::now();
        h.ui.close().await.expect("close");
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        let ran = bounded("the ended program's status", run).await;
        assert!(
            ran.as_ref().map_or(true, |s| !s.success()),
            "the program was not ended: {ran:?}"
        );
    }

    /// The cross-thread reads: width/height atomics start 80×24 and `done` is live until
    /// the loop exits.
    #[tokio::test(flavor = "multi_thread")]
    async fn size_atomics_and_done_before_close() {
        let h = start_facade();
        h.wait_frame();
        assert_eq!((h.ui.width(), h.ui.height()), (80, 24));
        assert!(!h.ui.done().is_cancelled());
        h.ui.close().await.expect("close");
    }
}
