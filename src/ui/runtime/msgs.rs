//! `UiMsg` — the handle→loop mailbox vocabulary (`TUI_CONTRACTS` §5), plus the region's
//! live-publish seam implemented over it.
//!
//! The mailbox is a plain unbounded `std::sync::mpsc` channel: producers are human- and
//! turn-paced, the one bulk producer (region overflow) is already chunked below the
//! screen height, and no send toward the loop may ever block (`TUI_DESIGN` §3 — the
//! documented backpressure choice). Global ordering is the Go publish law's Rust shape:
//! writers serialize on the region `Mutex`, and this FIFO preserves their arrival order
//! for the single consumer. Reply channels are `tokio::sync::oneshot` senders stored in
//! the message; the loop's sends ignore the result (a dropped receiver IS a revoked
//! waiter), and the explicit [`UiMsg::ReadCancel`] still clears a parked waiter eagerly.

use std::ffi::OsString;
use std::io;
use std::process::ExitStatus;
use std::sync::mpsc;

use crate::ui::facade::{
    Input, ProgressState, StatusData, Suggestion, TabbedResult, TabbedSpec, UiError,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::ui::block::Block;
use crate::ui::render::region::{LivePublish, RegionSnapshot};
use crate::ui::runtime::screen::images::ImageOp;

/// One message from the facade handle (WP45) to the `"iota-tui"` loop thread.
pub(crate) enum UiMsg {
    /// One pre-chunked batch of committed blocks for the conversation, in arrival order
    /// (region overflow, ≤ `max(2, screen_height/2)` blocks per batch — T-06).
    Scrollback(Vec<Block>),
    /// A fresh region snapshot (the call preview); always follows its mutation's committed blocks.
    Region(RegionSnapshot),
    /// Replaces the status-row data.
    Status(StatusData),
    /// Replaces the window title (already sanitized by the facade — a security
    /// property; the loop emits the OSC only on change).
    Title(String),
    /// Installs the slash-command table (completion + suggestion row).
    Commands(Vec<Suggestion>),
    /// Replaces the running background jobs (the status row's job segment, and its one-second tick).
    Jobs(Vec<crate::shell::jobs::JobInfo>),
    /// Starts a busy phase: the label mounts on the status row, the phase clock
    /// restarts, any previous detail clears (model.go busyOnMsg). Inside a turn the segment's
    /// clock is the turn's ([`UiMsg::Turn`]), which a phase never resets.
    BusyOn(String),
    /// Updates the busy detail only — never the phase clock (model.go busyDetailMsg).
    BusyDetail(String),
    /// Ends the busy phase.
    BusyOff,
    /// Moves the status row's whole-turn layer (`facade::TurnBusy`).
    Turn(crate::ui::facade::TurnBusy),
    /// Pushes a cancel scope (bottom index 0 = the turn).
    ScopePush(CancellationToken),
    /// Pops the top cancel scope.
    ScopePop,
    /// Parks a `read_input` waiter — or serves it straight from the queue head
    /// (FIFO type-ahead drain, model.go readReqMsg).
    ReadReq {
        /// Caller-unique id; [`UiMsg::ReadCancel`] revokes only the SAME id.
        id: u64,
        /// Receives the input (or `Err(Interrupted)` on an idle Ctrl+C/Ctrl+D).
        reply: oneshot::Sender<Result<Input, UiError>>,
    },
    /// Revokes the parked waiter with this id (the caller gave up — eager clear;
    /// a different id means a newer waiter already replaced it).
    ReadCancel {
        /// The id passed with the matching [`UiMsg::ReadReq`].
        id: u64,
        /// Answered once the revoke is applied. Whatever the waiter was served before it — a submit, a
        /// notice, an idle interrupt — was sent on its reply channel first, so the caller reads that
        /// channel after this ack and loses nothing (X-84).
        ack: oneshot::Sender<()>,
    },
    /// Host-injected input: served straight to a parked waiter, else appended to the
    /// type-ahead queue (the composer's draft is never touched).
    Enqueue(Input),
    /// [`UiMsg::Enqueue`] with a receipt (`Ui::deliver`): the same two branches, refused when the queue
    /// already holds `cap` messages from other processes.
    Deliver {
        /// The message, an `InputKind::Message`.
        input: Input,
        /// How many such messages the queue may hold.
        cap: usize,
        /// What became of it.
        reply: oneshot::Sender<crate::ui::facade::Delivered>,
    },
    /// Steering drain: pops the contiguous non-`'/'` prefix of the queue
    /// (a slash command stops the take — model.go takeQueuedMsg).
    TakeQueued {
        /// Receives the drained inputs (empty when the head is a command or none).
        reply: oneshot::Sender<Vec<Input>>,
    },
    /// Opens a tabbed surface below the composer (mailbox FIFO lands every commit sent
    /// before it first).
    TabbedOpen {
        /// The surface spec.
        spec: TabbedSpec,
        /// Receives the commit/cancel result when the surface closes.
        reply: oneshot::Sender<TabbedResult>,
    },
    /// Closes whatever surface is open as cancelled (the blocking caller's
    /// cancel token fired).
    SurfaceCancel,
    /// Replaces the progress state (model.go:215 progressMsg).
    Progress(ProgressState),
    /// A change to the pictures the terminal draws itself (`Ui::image`, `Ui::drop_images`).
    Image(ImageOp),
    /// Attention ping text, already sanitized (model.go:217 notifyMsg).
    Notify(String),
    /// One in-band report (OSC 7501 or OSC 7577), already encoded by the host (`Ui::in_band`).
    InBand(String),
    /// Re-shade the composer for a background flip.
    DarkBackground(bool),
    /// Ask the terminal for its background again (`Ui::requery_background`, `super::requery`): the
    /// loop writes the query and answers with the reply it finds among its events — `None` when
    /// the terminal does not answer, at once when it has not answered before.
    RequeryBackground(oneshot::Sender<Option<bool>>),
    /// A host answers for the background (`Ui::background_from_host`): the terminal is no longer
    /// asked, on focus or otherwise.
    BackgroundFromHost,
    /// Runs a program in the terminal (`Ui::run_external`): the loop lends it the terminal — the main
    /// screen, cooked mode — waits for it on its own thread, drawing nothing and reading no event,
    /// and takes the terminal back. Unix only; elsewhere the answer is `Unsupported`.
    Exec {
        /// The program and its arguments; no shell.
        #[cfg_attr(
            not(unix),
            expect(
                dead_code,
                reason = "off unix the loop answers `Unsupported` without it"
            )
        )]
        argv: Vec<OsString>,
        /// Receives how it exited, or why it could not run.
        reply: oneshot::Sender<io::Result<ExitStatus>>,
    },
    /// Parks the edit waiter (`Ui::next_edit`): the next Ctrl+G answers it with the draft, paste tags
    /// expanded. A newer request replaces it; a dropped receiver is a revoked one.
    EditReq(oneshot::Sender<String>),
    /// What became of the draft Ctrl+G handed out (`Ui::edit_done`): `text` replaces it — only while the
    /// draft is still what was handed out — and `notice` goes on the notice row.
    Draft {
        /// The new draft; `None` leaves it as it is.
        text: Option<String>,
        /// What the notice row says, if anything.
        notice: Option<String>,
    },
    /// Job control from outside (SIGTSTP, the full screen only): hand the terminal back and stop
    /// until `fg` (tui-plan S4). Unix only: a Windows console has no job control.
    #[cfg(unix)]
    Suspend,
    /// The process was continued (SIGCONT, the full screen only): when the terminal's foreground is
    /// this process again, the terminal's state is not trusted and is taken back whole
    /// (`Term::reassert`) — the shell's `fg` after a stop from outside hands it over cooked.
    #[cfg(unix)]
    Resumed,
    /// A sequence to write again after each take-back ([`crate::ui::facade::Ui::rewrite_on_resume`]).
    RewriteOnResume(crate::ui::facade::Rewrite),
    /// Terminates the loop thread. `close()` flushes the region first, so the
    /// mailbox FIFO lands the flushed scrollback ahead of this (ui.go Close).
    Quit,
}

/// The [`LivePublish`] impl over the loop mailbox (the WP43 seam): one
/// [`UiMsg::Scrollback`] per chunk, then the [`UiMsg::Region`] snapshot — all sent while
/// the caller holds the region `Mutex`, preserving Go's publish-under-the-lock ordering.
pub(crate) struct MailboxPublish(pub(crate) mpsc::Sender<UiMsg>);

impl LivePublish for MailboxPublish {
    fn scrollback(&self, rows: Vec<Block>) {
        // A closed loop drops the message; the producer must never block or fail.
        let _ = self.0.send(UiMsg::Scrollback(rows));
    }

    fn region(&self, snap: RegionSnapshot) {
        let _ = self.0.send(UiMsg::Region(snap));
    }
}
