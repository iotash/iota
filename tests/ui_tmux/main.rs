#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! L4 — the tmux end-to-end harness (`TUI_TEST_PLAN` §L4).
//!
//! The ONLY layer that proves real-terminal behaviour: the physical cursor, the alternate
//! screen and what the exit writes into the main one, TRUE bracketed paste and a real SIGWINCH. Everything else (geometry,
//! orderings, byte shapes) is proved cheaper in L1–L3 and L2b and is deliberately NOT
//! repeated here.
//!
//! **Shape.** Rust owns the gate, the mock provider and the scheduling; `bash` owns the
//! tmux driving, because `capture-pane | grep` is what the spike proved on this host.
//! Each scenario is a standalone script under `tests/ui_tmux/scenarios/`, sourcing
//! `tests/ui_tmux/lib.sh` (the ratatui inline spike's tmux-check.sh helpers,
//! generalised). A scenario exits non-zero when any of its assertions fail and prints one
//! `PASS:`/`FAIL:` line each, so a failure names itself.
//!
//! **ENV-GATED (single-execution rule).** The suite runs only with `IOTA_TMUX=1` set —
//! read, never written. `cargo test` therefore never pays for tmux, and the one `cargo test`
//! of `ci.sh` is the one execution. Without the variable, without tmux, or without a built
//! `iota` binary every test prints a `SKIP:` line and passes — unless `IOTA_TMUX_REQUIRED=1`
//! is set, which enables the suite AND turns every one of those skips into a red test naming
//! what is missing. `ci.sh` sets it: a machine without tmux fails the gate instead of passing
//! it quietly (2026-09-13: six rounds of CI for problems the local run had been skipping).
//!
//! **Provider.** A dependency-free SSE mock on `127.0.0.1:<ephemeral>`, reached through
//! config file (`providers.mock` pointed at `http://127.0.0.1:<port>`) — no environment is mutated and
//! nothing touches the network. The reply is scripted by the user message the request
//! carries, so a scenario picks its own transcript by typing into the composer.
//!
//! **Serialisation.** Scenarios take a process-wide lock: ten concurrent tmux servers on
//! one host trade real signal for timing flakes, and the whole suite still runs in about
//! twenty-five seconds.
//!
//! **Provenance.** Each scenario descends from a gate of the ratatui inline spike
//! (tmux-check.sh, 35/35 on this host; kept at tag go-final) and from a numbered
//! scenario of `TUI_TEST_PLAN` §L4:
//!
//! | scenario | plan | spike gate |
//! |---|---|---|
//! | `01-startup.sh` | #1 | G1 (pinned frame), G3 (real cursor over CJK) |
//! | `02-markdown-turn.sh` | #2 | G1 (native scrollback, wrap accounting) |
//! | `03-surface-selfheal.sh` | #3 | G2 (selector below composer, no ghosts, self-heal) |
//! | `04-esc-midstream.sh` | #4 | G5 (ESC during the busy render loop) |
//! | `05-ctrlc-twice.sh` | #5 | G5 (double Ctrl+C exits) |
//! | `07-paste.sh` | #7 | G3 (true bracketed paste, one event) |
//! | `08-big-resume.sh` | #8 | G1 (contiguous history under chunked inserts) |
//! | `09-non-tty.sh` | #9 | — (cmd/root.go:397-401) |
//! | `10-edge-pins.sh` | edge pins | G1 (wrap accounting), G3 (wide runes) |
//! | `11-export-picker.sh` | T3 §7 | — (`/export`: the format picker and the file it writes) |
//! | `12-debug.sh` | T3 §7 | — (`/debug`: the recording switch and the two-tab inspector) |
//! | `13-edit-picker.sh` | T3 §7 | — (images: widget, half-blocks, `/edit` picker, `/redo`) |
//! | `14-osc-signals.sh` | T3 §7 | — (`pipe-pane`: mode 1004 and the OSC 9;4 progress bytes) |
//! | `15-model-combo.sh` | Phase 1b §10 | — (`/model`: the combo's keys, filter, typed row, ESC) |
//! | `16-nocolor.sh` | Roadmap §3 #2 | — (`NO_COLOR`: a bare chat side, a frame with attributes and no colors) |
//! | `17-title-stack.sh` | TUI-VERIFY §5 | — (`pipe-pane`: the title stack push/pop, OSC 0 and `#{pane_title}`) |
//! | `18-host-channels.sh` | TUI-VERIFY §7 | — (`pipe-pane`: the approval warning state, focus-gated OSC 9, a mid-turn quit) |
//! | `19-background-jobs.sh` | TUI-VERIFY §8 | — (a `shell` job from the mock's tool call: wake-up, draft, round boundary, queue, ESC and exit) |
//! | `20-block-preview.sh` | TUI-VERIFY §2 | — (a 40-line document: the open blocks show their lines as they stream, no counter row, history contiguous) |
//! | `21-emoji-table.sh` | TUI-VERIFY §6.4 | — (emoji, flags and VS16 in a table, every row measured by tmux's own ruler) |
//! | `22-retry.sh` | TUI-VERIFY batch C | — (503 → `retrying (attempt`, the steer message lands once, Ctrl+C during the backoff leaves no red block) |
//! | `23-mcp-oauth.sh` | brain `mcp-cli-and-oauth` | — (a server whose 401 asks for a login, `auth` undeclared: the not-logged-in notice, the server's row and page in `/tools`, `iota mcp login` through `$BROWSER` beside the chat, a reconnect from the page and a restart that both connect, `iota mcp logout`) |
//! | `24-iota-outside-sandbox.sh` | brain `harness-prompt`, X-44 | — (a sandboxed `shell` set asked about `iota mcp list` from the model: the `(outside the sandbox)` mark on the prompt and the header, the allowed call's output, iota in a pipe unasked and unmarked) |
//! | `25-shell-yield.sh` | TUI-VERIFY §8.6–8.9, X-47, X-50 | — (a foreground `shell` call past its window: the receipt row, `/jobs` in the completion row, its list and the page a row opens, the list's clock walking with a second job started, the Kill tab ending that job with its `killed` notice, the status row's job clock walking, all gone after the notice; the OSC 9;4 state held busy while a job runs and cleared after the last notice turn) |
//! | `27-hung-provider.sh` | request-cancellation recon, reviews | — (a provider that sends a head and then nothing: `Waiting for the first token`, ESC then the next message and ESC then the exit without the title pass's 30 s, `IOTA_STREAM_IDLE_TIMEOUT=2` failing the stream as `Response stalled`, not retried; a title pass that alone never answers holding neither the next message nor the exit; a complete answer whose body stays open ending at `[DONE]`, not as a stall) |
//! | `28-composer-newline.sh` | X-65 | — (Ctrl+J, the LF byte, Alt+Enter and CSI-u Shift+Enter each add a composer row without submitting, Enter sends ONE two-line message; a two-line queued item is one ` ⏎ ` row and folds back on ESC) |
//! | `29-signal-exit.sh` | the 2026-10-02 orphan leak | — (SIGTERM mid-turn: the run ends with status 130 (I-03), the turn in the session log, raw mode and bracketed paste handed back to the shell; an idle Ctrl+D exits 0; `kill-server` under an idle run: the process gone within 2 s, inside the 5 s close backstop) |
//! | `30-thinking-cut.sh` | F3, X-69 | — (Anthropic dialect: a reply cut mid-thought — the red `Output truncated` block and its detail, the widget wound down, the frame intact, no fake answer, the next request clean; a finished turn as the no-red control) |
//! | `34-busy-span.sh` | busy-span, X-76 | — (the status row's turn layer phase by phase: the wait for the model, `Responding`, the approval hiding the row, `Running tools` with the approval's wait out of the turn's clock and one cancel hint on screen, a job after the turn as a static segment alone, and at 40 columns the spinner, the clock and the context still on the fitted row) |
//! | `33-trailing-text.sh` | busy-span §2.7 | — (a call composed and then followed by text — its arguments anonymous, then named: the call runs under its own live widget with its clock row, not under nothing or the composing label) |
//! | `31-tool-args-cut.sh` | F3, X-69 | — (Anthropic dialect: a reply cut mid-arguments — the error naming the dropped `shell` call, the `[shell …]` row torn down, no `tool_result` answering the call and the next request without it (not dispatched); the whole call as the control that does run) |
//! | `35-rate-limit-hold.sh` | X-84 | — (ESC with a job's notice queued behind the stream: one dim `⏸ … held` line, no turn of its own, the headline going with the next typed message; a notice refused with 429: the `retrying (attempt n/3)` row, ONE `✗ Rate limited (429)` block whose hint names the next try, the next job's notice put aside `held until` with no second block) |
//! | `36-config-trust.sh` | config-trust | — (a project `.iota.yaml` on a terminal: the question before anything runs, Enter = not now with the home config in force and the marker absent, `t` trusts, a trusted file asks nothing) |
//! | `37-fullscreen-scroll.sh` | tui-plan S1 | — (the alternate screen held, the frame the bottom rows at full width, PgUp to the banner and PgDn back to the tail) |
//! | `38-fullscreen-resize.sh` | tui-plan S1 | — (a fast and a paced drag, and a drag through a stream — the frame on the bottom at full width after every step, no hole, no duplicate, every streamed row reachable) |
//! | `39-fullscreen-exit.sh` | tui-plan S1 | — (Ctrl+D leaves the alternate screen and writes the conversation into the main screen at the exit width, once, without the frame) |
//! | `40-fullscreen-signal.sh` | tui-plan S1 | — (SIGTERM — one, and two in a row — hands back a usable terminal: the main screen, cooked mode, the shell's prompt) |
//! | `41-fullscreen-search.sh` | tui-plan S3 | — (Ctrl+R finds a word ~110 screens back, highlighted and counted; n/p wrap; Esc back exactly; Enter stays with the way back; no match moves nothing; `/` following the tail is the composer's) |
//! | `42-resize-and-key.sh` | tui-plan S4 | — (a key sent in the same instant as a resize is read at once, 40 rounds, and the loop never spins with input waiting; an idle Ctrl+D under a resize ends the run) |
//! | `43-fullscreen-early-exit.sh` | tui-plan S4 | — (`--help`, a bad config, a missing session end before the first frame — no `?1049h`, the message on the shell's screen, the tty canonical; the next iota starts and exits cleanly) |
//! | `44-fullscreen-suspend.sh` | tui-plan S4 | — (Ctrl+Z and SIGTSTP hand the terminal back — main screen, canonical tty, paste off, a stopped job; `fg` repaints everything at the new size; the run goes on and leaves its conversation) |
//! | `45-fullscreen-crash.sh` | tui-plan S4 | — (a panic on request — the hook leaves the alternate screen before the report, tty canonical; SIGTERM twice while a stuck MCP server holds the wind-down — the forced branch exits at once, 130, usable; a clean next run) |
//! | `48-fullscreen-relayout.sh` | tui-plan S7a | — (a table, a nested list, a code block and a quote laid out again at 80, 160 and 60 columns: the box whole and inside the window, long cells on one row only at 160, wrapped list rows hanging under the item text, code wrapping under its gutter, the quote's bar on every row, the blank rows unchanged; at 60 a drag over the table and the code block copies the table as a pipe table and the wrapped item and code line as one line each)
//! | `49-fullscreen-grow.sh` | tui-plan S7b | — (a code block and a table streamed with holds mid-block: the arrived lines on screen and no metered counter, the code re-laid-out under its gutter at 50 columns mid-stream, the table's rows boxed as they arrive, each line once in the history) |
//! | `50-list-overlay.sh` | sel-float, sel-top | — (a fresh session: the banner on the first rows, unchanged byte for byte while `/` opens the list under it, `d` narrows it and it closes; over a full screen, `/` opens the list and `d` narrows it: the rows above the area unchanged byte for byte through both, the top edge coming down with the narrowed list onto it and the rows it gave back showing the conversation, the list one blank row over the composer, the gap row blank in raw bytes; closing gives the screen back) |
//! | `51-xml-tab.sh` | xml-tab | — (a pasted `<hc>` snippet on a plain terminal — no host claims an element — is the user block byte for byte, with no tab, on screen and in the exit's write-out) |
//! | `53-mcp-grant.sh` | grants-refactor, X-112 | — (a stdio MCP server's tool called by the model: the dialog's four items, Esc denying it, `/allow srv:echo` saying the grant and the bare `/allow`'s Grants tab listing it, the same call then running without a dialog) |
//! | `54-allow-panel.sh` | allow-panel, X-111 | — (`/allow ../zz-out` grants a sibling directory and the transcript says it is writable, `/status` counting it; the bare `/allow` opens `Grants` and `Static` and no directory browser; the `Grants` tab lists the grant, Space and Enter revoke it, `/status`'s Grants row down to `1 static`; the next bare `/allow`'s Grants tab says `No grants.`, and the `Static` tab says what it is, lists the directory as `allow:   <path>`, and Enter there closes it changing nothing) |
//! | `55-allow-completion.sh` | allow-rows-mcp, X-111 | — (the `/allow ` completion list walked key by key against a stdio MCP server `github`: level 1 lists the built-ins that ask and `github:` with its count once it connects, `g` leaves the server alone, Tab writes `/allow github:`, Enter on it submits nothing and shows `*` and the tool with its description, `e` Tab Space Tab Enter grants `github:echo` for the project, and the model's next call of it runs without a dialog) |
//! | `56-widget-scrolls.sh` | widget-in-frame-switch, X-119 | — (the running call's widget is the conversation's tail block: during a `sleep 4` call PgUp takes its rows off the screen while the status row says `Running tools`, Ctrl+End brings them back, and after the settle the call's committed form is there once and no widget row is left) |
//! | `57-tools-reconnect.sh` | tools-page-reconnect, X-79 | — (a stdio server that fails two seconds into its start: Enter on its `/tools` page reconnects it in place — `Reconnecting…`, `connecting…` and `why (last attempt)` on the very rows the failed page had, and the same rows when the retry fails again; in a short pane scrolled to the page's foot, the foot stays on its row and the top stays off the screen through the retry) |
//! | `58-composer-editor.sh` | composer-editor-flow | — (Ctrl+G with stub editors as `editor:`: one that appends a line — handed the draft and one newline, the draft back with the line under it, `draft updated`, the draft file gone; one that exits 1 — the draft as it was, `editor exited with status 1 — draft unchanged`; one that empties the file — the draft cleared, `draft cleared`; one that holds the terminal while the pane is resized — the main screen its meanwhile, the frame back at the new width with the edited draft, which submits; a command that is not there — a `⚠` line naming it, the draft kept, the alternate screen never left; an editor that stops its process group as vim's Ctrl+Z does — iota stopped with it, the shell's, and `fg` bringing the edited draft back) |
//! | `59-composer-editor-picker.sh` | composer-editor-picker | — (no `editor:` in a fresh HOME, `$EDITOR` a stub: Ctrl+G opens the `Editor` list below the composer, the environment's row first and preselected, `Other…` last; `Other…` naming a missing command — a `⚠` line and the list back on `Other…`, nothing written; the environment's row — the draft edited and `~/.iota.yaml` holding `editor: stub-ed`, its other lines kept; the second Ctrl+G runs the editor with no list) |
//! | `60-copy-joins.sh` | copy-joins | — (the `relayout` reply at 60 columns: a drag from the first item's number to the end of the row its text wraps onto, released, puts `1. listone has text … a little` on the clipboard as one line — the wrap's space back, the hanging indent gone) |
//! | `61-copy-list.sh` | copy-joins round 3 | — (the `lists` reply at 60 columns, a loose bullet list with a wrapped item and a nested one: a drag over all its items copies `- ` lines, one `\n` between items, the spacer rows nothing, the wrapped item one line, the nested item two spaces in, no tab) |
//! | `62-resume-reassert.sh` | tui-resume-reassert | — (iota under the pane's shell stopped from outside — `kill -STOP`, nothing handed back — and continued: `fg` repaints the alternate screen whole over the shell's line, the draft kept, bracketed paste on, keys reaching the composer without an Enter; `bg` writes nothing, the next read stops it (`SIGTTIN`), and `fg` takes the terminal back the same way) |
//! | `63-program-resume.sh` | program-resume | — (`OSC7577_TOKEN` in the pane's shell, the bytes off `pipe-pane`: no report before the first saved turn, then one, decoding to `iota resume <the banner's id>` in the pane's directory, iota's pid, the mac verified; Ctrl+D writes `clear=1`, the token never written; a second chat's report, then `kill-server` (SIGHUP) writes no withdrawal; the reported argv run as a terminal would — bare `iota` on PATH, the reported directory — brings the session back with its question, and again after that run is SIGKILLed) |
//! | `64-job-events.sh` | TUI-VERIFY §8.10, X-124 | — (a background job's end as an event of the activity group: mid-turn, its `✓ job b1 · …` row in the running widget with the detail `1 tool · 1 job` and the group's one summary `◇ ran 1 tool in 2s · job b1 finished`; idle, the job's own dim line above the reply; failed, the red `✗ job b3 · exit 3 after …` row alone; killed from the Kill tab, the dim `◇ job b4 · killed · …`; never the bracket headline) |
//! | `65-hyperlinks.sh` | TUI-VERIFY §4c.11, X-125 | — (OSC 8 on a link's cells, wrapped and wide ones too, in the pane and through a tmux client; a click opens, a right-click copies the URL, a drag, a double-click and a `file:` link do neither; `mouse: false`, `NO_COLOR`; the address hidden under `FORCE_HYPERLINK=1` alone, back with `link_urls: always`) |
//! | `66-send-user-file.sh` | X-127 | — (`send_user_file` called by the model with an HTML file, a picture and a path that is not there: the block's rows, the card a hyperlink, the half blocks over their caption, the refusal; the same block after `iota resume`, the picture out of the bundle and without its link once the file is gone) |

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The mock provider's port, bound once for the whole test process.
static PORT: OnceLock<Option<u16>> = OnceLock::new();

/// The resolved `iota` binary, built and announced once for the whole test process.
static BIN: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The mock OAuth authorization server's port (scenario 23), started once for the whole test process.
static OAUTH_PORT: OnceLock<Option<u16>> = OnceLock::new();

// The mock is a module of this one binary (`tests/ui_tmux/mock.rs`), never a test target of its own.
mod mock;

// The mock OAuth server is the shared fixture (`tests/common/oauth_mock.rs`), on wiremock; it runs on its
// own thread's runtime for the life of the process.
#[path = "../common/oauth_mock.rs"]
mod common_oauth;

/// Starts the mock OAuth server on a thread of its own and returns its port (`None` when it could not bind).
fn start_oauth_mock() -> Option<u16> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
            let mock = common_oauth::start(3600).await;
            let _ = tx.send(mock.server.address().port());
            std::future::pending::<()>().await;
        });
    });
    rx.recv_timeout(std::time::Duration::from_secs(30)).ok()
}

/// Prints straight to the process stdout, bypassing libtest's capture.
///
/// `println!` output from a PASSING test is swallowed unless the runner is given
/// `--nocapture`, and `ci.sh` does not pass it — but the `SKIP:` lines are required to be
/// visible (`TUI_TEST_PLAN` §L4 "probe-and-skip"), and so is a scenario's own PASS/FAIL
/// log. `std::io::stdout()` is the real handle and is not intercepted.
fn say(msg: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// One scenario at a time (see the module note on serialisation).
fn serial_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The package root (`…/rust`): this crate's manifest directory.
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// This binary's own directory (`tests/ui_tmux`): the scenario scripts and `lib.sh` live beside `main.rs`.
fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("ui_tmux")
}

/// Where the `iota` binary can be, cheapest first: this test binary's own profile
/// directory (the usual `CARGO_TARGET_DIR` case), then the workspace's default `target/`.
fn binary_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(profile) = exe.parent().and_then(Path::parent)
    {
        out.push(profile.join("iota"));
    }
    let target = workspace_root().join("target");
    out.push(target.join("debug").join("iota"));
    out.push(target.join("release").join("iota"));
    out
}

/// Resolves the `iota` binary the scenarios drive — and makes it DETERMINISTIC.
///
/// `target/debug/iota` is whatever the last `cargo build` in the tree wrote, which may
/// be stale relative to the sources under test. Driving whichever binary happens to be lying
/// there would make the layer-4 result mean something different from run to run, so this
/// asks cargo for a fresh build first: the relink is a fraction of a second on a warm tree,
/// and cargo does not hold the target-directory lock while the outer `cargo test` runs its
/// test binaries (measured).
///
/// `IOTA_TMUX_BIN` overrides everything — that is how you point the suite at a release
/// binary deliberately. If the build fails or overruns, any binary already in the tree is
/// used rather than skipping the whole layer; only a tree with none at all skips.
fn iota_binary() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("IOTA_TMUX_BIN") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    if let Ok(mut child) = std::process::Command::new(cargo)
        .args(["build", "--bin", "iota"])
        .current_dir(workspace_root())
        .spawn()
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                _ => {
                    let _ = child.kill();
                    say(
                        "NOTE: `cargo build --bin iota` did not finish — falling back to whatever binary the tree has",
                    );
                    break;
                }
            }
        }
    }
    binary_candidates().into_iter().find(|p| p.is_file())
}

/// Everything a scenario script needs, resolved once the gate is open.
struct Gate {
    tmux: String,
    binary: PathBuf,
    port: u16,
    oauth_port: u16,
}

/// Whether `IOTA_TMUX_REQUIRED` is set: the suite is enabled, and a probe that comes up empty is a
/// failure rather than a `SKIP:` line.
fn required() -> bool {
    std::env::var_os("IOTA_TMUX_REQUIRED").is_some()
}

/// What happens when something the suite needs is missing: the visible `SKIP:` line — or, under
/// `IOTA_TMUX_REQUIRED`, a panic that names it, so the test is red instead of quietly green.
fn skip_or_fail(missing: &str) {
    assert!(!required(), "IOTA_TMUX_REQUIRED is set and {missing}");
    say(&format!("SKIP: {missing}"));
}

/// The env gate and the probes; `Err` names what is missing.
///
/// Order matters: the env gate is first so a sandbox without tmux never pays for the
/// binary probe, and the binary probe is last because it is the only step that can build.
fn probe() -> Result<Gate, String> {
    if !required() && std::env::var_os("IOTA_TMUX").is_none() {
        return Err("IOTA_TMUX not set".to_owned());
    }
    let tmux = std::env::var("TMUX_BIN").unwrap_or_else(|_| "tmux".to_owned());
    let probe = std::process::Command::new(&tmux).arg("-V").output();
    if !probe.is_ok_and(|o| o.status.success()) {
        return Err(format!(
            "tmux not found (`{tmux} -V` did not run; install tmux or point TMUX_BIN at it)"
        ));
    }
    if std::process::Command::new("bash")
        .arg("--version")
        .output()
        .is_err()
    {
        return Err("bash not found".to_owned());
    }
    let resolved = BIN.get_or_init(|| {
        let found = iota_binary();
        // Say WHICH binary — a layer-4 result is only readable next to the build it drove.
        if let Some(p) = &found {
            let bytes = std::fs::metadata(p).map_or(0, |m| m.len());
            say(&format!("L4 binary: {} ({bytes} bytes)", p.display()));
        }
        found
    });
    let Some(binary) = resolved.clone() else {
        return Err("iota binary not built (run `cargo build --bin iota` first)".to_owned());
    };
    let Some(port) = *PORT.get_or_init(|| mock::start().ok()) else {
        return Err("mock provider could not bind 127.0.0.1".to_owned());
    };
    let Some(oauth_port) = *OAUTH_PORT.get_or_init(start_oauth_mock) else {
        return Err("mock OAuth server could not bind 127.0.0.1".to_owned());
    };
    Ok(Gate {
        tmux,
        binary,
        port,
        oauth_port,
    })
}

/// Applies the env gate and the probes. `None` means "a SKIP was printed, pass"; under
/// `IOTA_TMUX_REQUIRED` a miss panics instead ([`skip_or_fail`]).
fn gate() -> Option<Gate> {
    match probe() {
        Ok(gate) => Some(gate),
        Err(missing) => {
            skip_or_fail(&missing);
            None
        }
    }
}

/// Runs one scenario script and fails the test when it reports a failure.
///
/// The script's whole log is echoed through [`say`] so a CI run shows every `PASS:`/
/// `FAIL:`/`WART:` line, not just the exit status.
fn run_scenario(script: &str) {
    let _serial = serial_lock();
    let Some(g) = gate() else { return };
    mock::reset();
    let scratch = std::env::temp_dir().join(format!(
        "iota-tmux-{}-{}",
        std::process::id(),
        script.replace(['/', '.'], "-")
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        skip_or_fail(&format!(
            "scratch directory {} could not be created: {e}",
            scratch.display()
        ));
        return;
    }
    let dir = tests_dir();
    let path = dir.join("scenarios").join(script);
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(&path)
        .env("TMUX_BIN", &g.tmux)
        .env(
            "TMUX_SOCKET",
            format!(
                "iota-test-{}-{}",
                std::process::id(),
                script.replace(['.', '-', '/'], "")
            ),
        )
        .env("IOTA_BIN", &g.binary)
        .env("IOTA_PORT", g.port.to_string())
        .env("IOTA_OAUTH_PORT", g.oauth_port.to_string())
        .env("SCEN_TMP", &scratch)
        .env("TMUX_LIB", dir.join("lib.sh"));
    let out = cmd.output();
    let out = match out {
        Ok(o) => o,
        Err(e) => panic!("could not run {}: {e}", path.display()),
    };
    say(&format!("==== {script} ===="));
    say(String::from_utf8_lossy(&out.stdout).trim_end());
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        say(&format!("---- stderr ----\n{}", stderr.trim_end()));
    }
    // A failing scenario keeps its scratch dir (session bundles, the captured stderr) —
    // an L4 failure is exactly the kind you cannot reproduce from the log alone.
    if out.status.success() {
        let _ = std::fs::remove_dir_all(&scratch);
    }
    assert!(
        out.status.success(),
        "scenario {script} reported failures; scratch kept at {}",
        scratch.display()
    );
}

// ------------------------------------------------------------------ the scenarios

/// L4 #1 — startup: banner, then the frame; separators span the terminal; the composer is
/// the one input row between them; the real cursor sits at the draft's logical column and
/// does not drift while the app idles.
#[test]
fn tmux_startup_frame_and_pinned_cursor() {
    run_scenario("01-startup.sh");
}

/// L4 #2 — one streamed markdown turn: every rendered line lands in the scrollback exactly
/// once, the `◇ thought for …` marker lands once, and the banner above is not eaten.
#[test]
fn tmux_streamed_markdown_turn_history_exact() {
    run_scenario("02-markdown-turn.sh");
}

/// L4 #3 — surface open/close self-heal: the panel renders BELOW the composer, a cancelled
/// panel restores the pane byte-for-byte, a committed one leaves exactly ONE record line,
/// and a command submitted mid-stream queues (type-ahead law) and opens on the far side
/// with the history still contiguous.
#[test]
fn tmux_surface_open_close_self_heal() {
    run_scenario("03-surface-selfheal.sh");
}

/// L4 #4 — ESC mid-stream: `Interrupted.` is committed once, the type-ahead queue and the
/// half-typed draft fold back into the composer, and the insert counter freezes.
#[test]
fn tmux_esc_mid_stream_folds_queue() {
    run_scenario("04-esc-midstream.sh");
}

/// L4 #5 — Ctrl+C mid-turn cancels the turn and leaves the app running; a second Ctrl+C at
/// idle exits the process.
#[test]
fn tmux_double_ctrl_c_exits() {
    run_scenario("05-ctrlc-twice.sh");
}

/// L4 #7 — TRUE bracketed paste (`load-buffer` + `paste-buffer -p`): one Paste event, a
/// one-row tag in the composer, a bounded echo on submit and W7 CR normalisation.
#[test]
fn tmux_bracketed_paste_round_trip() {
    run_scenario("07-paste.sh");
}

/// L4 #8 — resuming a 32-round session whose echo window overflows the screen: the
/// chunking law holds (no eaten separators or status row) and every echoed line appears
/// exactly once.
#[test]
fn tmux_big_resume_echo_chunking() {
    run_scenario("08-big-resume.sh");
}

/// L4 #9 — a piped run has no interactive mode: the byte-exact refusal on stderr, exit 1,
/// nothing on stdout.
#[test]
fn tmux_non_tty_refusal() {
    run_scenario("09-non-tty.sh");
}

/// L4 edge pins — a wide rune straddling the last column, a line exactly the terminal
/// width (T-01), a terminal shorter than the frame needs, and a paste larger than a
/// screen.
#[test]
fn tmux_edge_pins() {
    run_scenario("10-edge-pins.sh");
}

/// T3 §7 #11 — `/export`: the format picker opens below the composer, a cancel restores the
/// pane and writes nothing, and a commit leaves ONE record line and a file in the pane's cwd.
#[test]
fn tmux_export_picker_writes_a_file() {
    run_scenario("11-export-picker.sh");
}

/// T3 §7 #12 — `/debug`: `on` puts the `debug` segment on the status row, the inspector lists
/// the round-trip the binary itself made, Enter drills into `↑ Request`/`↓ Response` and Esc
/// walks back out one level at a time.
#[test]
fn tmux_debug_inspector_two_tabs() {
    run_scenario("12-debug.sh");
}

/// T3 §7 #13 — the image path: the generation widget rises, a progressive frame paints into
/// it, the finished picture morphs it into half-block rows with one `🖼 saved:` caption, and
/// `/edit`'s Picker (the one panel kind with an inline preview) opens and cancels cleanly.
#[test]
fn tmux_image_widget_and_edit_picker() {
    run_scenario("13-edit-picker.sh");
}

/// T3 §7 #14 — the out-of-band channels, read off `pipe-pane` because `capture-pane` cannot
/// see them: mode 1004 on at startup, OSC 9;4;3 during a turn, 9;4;0 at idle, 1004 off at exit.
#[test]
fn tmux_osc_progress_and_focus_bytes() {
    run_scenario("14-osc-signals.sh");
}

/// Phase 1b §10 — `/model`'s combo box in a real terminal: the candidate set of a mixed agent
/// (a `models:` entry, one wildcard that answers and one that cannot), typing as a live filter,
/// the `use "…" as typed` row that makes Enter unambiguous, arrow navigation and ESC.
#[test]
fn tmux_model_combo() {
    run_scenario("15-model-combo.sh");
}

/// Roadmap §3 #2 — `NO_COLOR=1` in a real terminal (DIVERGENCES X-27, X-28): a committed
/// markdown heading carries no SGR at all, the whole byte stream carries no foreground or
/// background color, and the frame still stands. A control run without the variable first
/// proves both assertions are live.
#[test]
fn tmux_no_color() {
    run_scenario("16-nocolor.sh");
}

/// TUI-VERIFY §5 — the window title: the stack is pushed (`CSI 22;0 t`) before the first OSC 0,
/// tmux reads the title back, a CJK session title lands on the tab, and a clean exit pops the
/// stack after the loop released the terminal.
#[test]
fn tmux_title_stack() {
    run_scenario("17-title-stack.sh");
}

/// TUI-VERIFY §7.1/§7.2 — the host channels tmux can reach after all: an approval prompt puts
/// the progress bar in its warning state, the OSC 9 notification is written only while the
/// terminal reported itself unfocused (`ESC [ O` / `ESC [ I` sent as bytes), and a quit
/// straight out of a turn clears the bar before focus reporting goes off.
#[test]
fn tmux_host_channels() {
    run_scenario("18-host-channels.sh");
}

/// TUI-VERIFY §8 — background jobs, started by the mock's `shell` tool call: an idle wake-up
/// is one dim line and a turn, a half-typed draft survives it, a mid-turn arrival lands at the
/// round boundary, the headline queues as a `»` row that ↑ steps over, ESC keeps the job and
/// the exit gesture kills it.
#[test]
fn tmux_background_jobs() {
    run_scenario("19-background-jobs.sh");
}

/// TUI-VERIFY §2.1/§2.2 — a 40-line streamed document with a fenced block and a table: the open
/// blocks grow in place (tui-plan S7b), every rendered row lands exactly once, no raw source row
/// leaks, and the first line is still in the scrollback.
#[test]
fn tmux_open_blocks_grow_once_each() {
    run_scenario("20-block-preview.sh");
}

/// TUI-VERIFY §6.4 — a table with emoji, flag sequences, VS16 and a skin-tone modifier: every
/// rendered row is the same width by tmux's own ruler, no row wrapped, the variation selectors
/// never reached the terminal.
#[test]
fn tmux_emoji_table_alignment() {
    run_scenario("21-emoji-table.sh");
}

/// TUI-VERIFY batch C — the retryable error path: a 503 puts `retrying (attempt n/10)` on the
/// status row, a message queued during the backoff lands exactly once after the recovery,
/// Ctrl+C during a backoff interrupts without a red block, and a 400 (the control) does paint one.
#[test]
fn tmux_retry_path() {
    run_scenario("22-retry.sh");
}

/// Brain page `mcp-cli-and-oauth` — a server that asks for a login in the chat, its `auth` undeclared (the
/// default: the 401 at the first handshake is the ask): the one-line not-logged-in notice naming
/// `iota mcp login`, the MCP tab of `/tools` reading `disconnected` with the same sentence, the CLI login
/// run beside the chat through `$BROWSER` to the loopback callback (the token file lands, mode 600), a
/// restarted chat connecting through the OAuth transport with the server's tool, and `iota mcp logout`
/// forgetting the file (X-42: no `/mcp` in the chat).
#[test]
fn tmux_mcp_oauth_round_trip() {
    run_scenario("23-mcp-oauth.sh");
}

/// DIVERGENCES X-44 (brain page `harness-prompt`) — the one call a sandboxed `shell` set lets out, as the
/// user is asked about it: `iota mcp list` from the model opens the approval prompt with `(outside the
/// sandbox)` in its title and on the call's header, the allowed call runs and closes the round with
/// `iota mcp list`'s own output, and the same binary in a pipe is an ordinary sandboxed call — no prompt,
/// no mark.
#[test]
fn tmux_iota_outside_the_sandbox() {
    run_scenario("24-iota-outside-sandbox.sh");
}

/// TUI-VERIFY §8.6–8.8 (DIVERGENCES X-50) — a foreground `shell` call that runs past its window (two
/// seconds here, through `IOTA_SHELL_YIELD`) lets go: the classic block's `⎿ still running after 2s →
/// background job b1` receipt, the model's reply carrying the text it was told, `/j` completing to `/jobs`
/// and the Jobs list's row and page, the row's clock walking while the list is open and the Kill tab ending a
/// second job (its `◇ job b2 · killed` line, the list reopened one row shorter), the status row's `job b1
/// <command> Ns` segment with its seconds walking — and after the notice, no row, no segment, `/j` completing
/// to nothing.
#[test]
fn tmux_shell_yield() {
    run_scenario("25-shell-yield.sh");
}

/// L4 #27 — a hung provider (docs/history/request-cancellation-recon.md): the busy row's
/// first-token phase, ESC followed by the next message and by the exit with no wait on the title
/// pass, the stream idle bound failing a silent stream (the `IOTA_STREAM_IDLE_TIMEOUT=2` test hook)
/// with a block that names no knob, a title pass that alone hangs holding neither the next message
/// nor the exit, and a finished answer over a body that never closes succeeding.
#[test]
fn tmux_hung_provider() {
    run_scenario("27-hung-provider.sh");
}

/// L4 #28 (X-65) — the composer's newline keys through a real pty: Ctrl+J (and its LF byte),
/// Alt+Enter and an injected CSI-u Shift+Enter grow the draft without submitting; Enter sends
/// both lines as one message; a two-line queued item keeps one frame row.
#[test]
fn tmux_composer_newline() {
    run_scenario("28-composer-newline.sh");
}

/// L4 #29 — signals and a hangup end the run: SIGTERM mid-turn winds down with the turn
/// persisted and the terminal restored, and exits 130 where an idle Ctrl+D exits 0; a pty that hangs up (`tmux kill-server`) takes the process
/// with it in seconds instead of leaving a 100%-CPU orphan only SIGKILL ends.
#[test]
fn tmux_signal_exit() {
    run_scenario("29-signal-exit.sh");
}

/// L4 #30 (X-69, F3) — an Anthropic reply the output ceiling cuts off mid-THOUGHT, on a real terminal: the red
/// `Output truncated` block with its detail, the thinking widget wound down, the frame intact, no answer made
/// of the half-thought, and the next request (read off the mock's log) carrying neither the question nor the
/// thought — with a finished turn as the control that the no-red reads are live.
#[test]
fn tmux_thinking_cut() {
    run_scenario("30-thinking-cut.sh");
}

/// L4 #31 (X-69, F3) — an Anthropic reply cut off mid-ARGUMENTS: the error names the dropped `shell` call,
/// the composing `[shell …]` row is torn down, the call is not dispatched (no `tool_result` answers it on the
/// wire, the next request's history holds only the control's call; no marker file is observed, which alone
/// proves nothing), the frame intact — and the same call made whole (the control) does run.
#[test]
fn tmux_tool_args_cut() {
    run_scenario("31-tool-args-cut.sh");
}

/// L4 #32 (X-75) — `/new` on a real terminal: the divider below the untouched transcript, the status row's
/// token half back at zero, the second message in a new bundle in the same bucket, and `iota resume <old id>`
/// bringing the first session back.
#[test]
fn tmux_new_session() {
    run_scenario("32-new-session.sh");
}

/// L4 #33 (busy-span §2.7) — a tool call followed by text: anonymous and named, the call runs under its own
/// live widget, not under nothing (the widget rising only once the call was over) or the composing label.
#[test]
fn tmux_trailing_text() {
    run_scenario("33-trailing-text.sh");
}

/// L4 #34 (busy-span, X-76) — the status row's busy over the whole turn: each phase named on the one turn
/// layer, the cancel hint there alone, an approval's wait out of the turn's clock, a job outliving the
/// turn shown by its static segment only, and the fitted row at 40 columns keeping the turn and the context.
#[test]
fn tmux_busy_span() {
    run_scenario("34-busy-span.sh");
}

/// L4 #35 (X-84) — the notice gate: ESC puts aside a job's notice queued behind the stream and the next
/// message carries it; a 429 the ladder cannot clear is one block, and the next job's notice waits.
#[test]
fn tmux_rate_limit_hold() {
    run_scenario("35-rate-limit-hold.sh");
}

/// L4 #36 (config-trust) — a project's `.iota.yaml` on a real terminal: the question shows what the file
/// does before any of it runs, Enter is "not now" (the home config in force, the file's MCP server never
/// started), `t` trusts it, and a trusted file asks nothing.
#[test]
fn tmux_config_trust() {
    run_scenario("36-config-trust.sh");
}

/// L4 #37 (tui-plan S1) — the full screen: the alternate screen held, the frame pinned to the bottom at
/// full width, `PgUp` walking back to the banner and `PgDn` returning to the tail, a submit following the tail.
#[test]
fn tmux_fullscreen_scroll() {
    run_scenario("37-fullscreen-scroll.sh");
}

/// L4 #38 (tui-plan S1) — the full screen through drags of any pace and a drag mid-stream: after every
/// step the frame is the bottom rows at full width, the conversation has no hole and no duplicate.
#[test]
fn tmux_fullscreen_resize() {
    run_scenario("38-fullscreen-resize.sh");
}

/// L4 #39 (tui-plan S1) — Ctrl+D on the full screen: the main screen is back and holds the conversation,
/// wrapped at the exit width, exactly once, and no frame row.
#[test]
fn tmux_fullscreen_exit() {
    run_scenario("39-fullscreen-exit.sh");
}

/// L4 #41 (tui-plan S3) — searching the full screen's conversation from the tail and coming back.
#[test]
fn tmux_fullscreen_search() {
    run_scenario("41-fullscreen-search.sh");
}

/// L4 #42 (tui-plan S4) — a key that arrives together with a resize is read at once.
#[test]
fn tmux_resize_and_key() {
    run_scenario("42-resize-and-key.sh");
}

/// L4 #43 (tui-plan S4) — a run that ends before the first frame never enters the alternate screen.
#[test]
fn tmux_fullscreen_early_exit() {
    run_scenario("43-fullscreen-early-exit.sh");
}

/// L4 #44 (tui-plan S4) — job control on the full screen: Ctrl+Z / SIGTSTP, then `fg`.
#[test]
fn tmux_fullscreen_suspend() {
    run_scenario("44-fullscreen-suspend.sh");
}

/// L4 #45 (tui-plan S4) — the forced ways out: the panic hook and a second SIGTERM.
#[test]
fn tmux_fullscreen_crash() {
    run_scenario("45-fullscreen-crash.sh");
}

/// L4 #40 (tui-plan S1) — SIGTERM on the full screen, once and twice: the terminal is handed back usable.
#[test]
fn tmux_fullscreen_signal() {
    run_scenario("40-fullscreen-signal.sh");
}

/// L4 #46 (tui-plan S6) — the mouse: the wheel pauses and resumes following, a click places the
/// composer's cursor, a drag held at the edge selects three screens and pastes elsewhere whole, a
/// surface takes the interaction cap (half the screen, at most 15 rows) and scrolls; outside tmux a
/// copy reaches the terminal as one OSC 52 beside the local tool.
#[test]
fn tmux_fullscreen_mouse() {
    run_scenario("46-fullscreen-mouse.sh");
}

/// L4 #47 (tui-plan S6) — the mouse through tmux itself: `mouse on` passes the wheel and a drag on,
/// so does `mouse off` (tmux 3.8 forwards to a pane that asks) and the keyboard still works;
/// `mouse: false` asks for no reporting and the wheel moves neither the view nor the history.
#[test]
fn tmux_fullscreen_mouse_through_tmux() {
    run_scenario("47-fullscreen-mouse-tmux.sh");
}

/// L4 #48 (tui-plan S7a) — a width change re-lays-out the conversation from source: a table, a
/// nested list, a code block and a quote, the window pulled from 80 to 160 and back to 60.
#[test]
fn tmux_fullscreen_relayout() {
    run_scenario("48-fullscreen-relayout.sh");
}

/// tui-plan S7b: a block still being written grows line by line in the conversation, and a
/// resize mid-stream lays out again what has arrived.
#[test]
fn tmux_fullscreen_grow() {
    run_scenario("49-fullscreen-grow.sh");
}

/// sel-float, sel-top: the completion list floats over the conversation — a fresh session's
/// banner at the top stays put while the list opens under it; typing into the list moves no row
/// above it, its top edge comes down with a narrowing list, and closing it gives the rows back.
#[test]
fn tmux_list_overlay() {
    run_scenario("50-list-overlay.sh");
}

/// xml-tab: on a plain terminal no host claims an element, so a pasted `<hc>` snippet stays verbatim.
#[test]
fn tmux_xml_tab() {
    run_scenario("51-xml-tab.sh");
}

/// theme-live (X-108): the background asked again through a real terminal and the real crossterm
/// reader — focus writes OSC 11, tmux's answer re-shades the current list row when the pane's
/// background changed, and no character of the reply reaches the composer.
#[test]
fn tmux_theme_live() {
    run_scenario("52-theme-live.sh");
}

/// grants (X-112): an MCP tool's approval dialog offers its four items, and a `/allow <server>:<tool>` grant
/// takes effect at the next call — the one grant interaction with no other real-terminal coverage.
#[test]
fn tmux_mcp_grant() {
    run_scenario("53-mcp-grant.sh");
}

/// allow-panel (X-111): a directory granted by the typed `/allow <dir>`, then revoked from the bare `/allow`'s
/// `Grants` tab, `/status` following both; no directory browser; the read-only `Static` tab listing the
/// agent's `allow:` directory.
#[test]
fn tmux_allow_panel() {
    run_scenario("54-allow-panel.sh");
}

/// allow-rows-mcp (X-111, docs/design/allow-completion.md §4.3): the `/allow ` completion list's two levels
/// walked through the real composer against a real stdio server, ending in a project grant the next call obeys.
#[test]
fn tmux_allow_completion() {
    run_scenario("55-allow-completion.sh");
}

/// widget-in-frame-switch (X-119, docs/design/fullscreen-tui.md §尾块): the running call's widget is the
/// conversation's tail block — `PgUp` during a `sleep 4` call scrolls it away while the status row says the turn
/// runs, Ctrl+End brings it back, and the settle leaves its committed form once and no widget row.
#[test]
fn tmux_widget_scrolls_with_the_output() {
    run_scenario("56-widget-scrolls.sh");
}

/// tools-page-reconnect (X-79, docs/design/tools-command.md): Enter on a failed server's `/tools` page
/// reconnects it in place — the prompt, the status row and the last attempt's `why` keep their pane rows
/// through the retry, and a page scrolled to its foot keeps its scroll.
#[test]
fn tmux_tools_reconnect_in_place() {
    run_scenario("57-tools-reconnect.sh");
}

/// composer-editor-flow: Ctrl+G hands the draft to the `editor:` command on the main screen and takes it
/// back — changed, unchanged after a failed exit, emptied, across a resize while the editor holds the
/// terminal, and through a Ctrl+Z inside the editor and `fg` — and a missing command is one `⚠` line with
/// the screen never lent.
#[test]
fn tmux_composer_editor() {
    run_scenario("58-composer-editor.sh");
}

/// composer-editor-picker: with no `editor:`, Ctrl+G asks which editor below the composer — the
/// environment's first — retries a choice that fails, writes the one that works into `~/.iota.yaml`,
/// and does not ask again.
#[test]
fn tmux_composer_editor_picker() {
    run_scenario("59-composer-editor-picker.sh");
}

/// copy-joins: a list item the layout wrapped, dragged over and released in the real loop, reaches
/// the clipboard as one line.
#[test]
fn tmux_copy_joins() {
    run_scenario("60-copy-joins.sh");
}

/// copy-joins round 3: a drag over several list items reaches the clipboard as markdown lines.
#[test]
fn tmux_copy_list() {
    run_scenario("61-copy-list.sh");
}

/// tui-resume-reassert: a stop the loop never saw (`kill -STOP`, a `SIGTTIN` after `bg`) ends with
/// `fg` handing the terminal back cooked and written over; iota takes it back whole — the screen
/// repainted, keys read raw — and from the background takes nothing.
#[test]
fn tmux_resume_reassert() {
    run_scenario("62-resume-reassert.sh");
}

/// docs/design/program-resume.md — OSC 7577 reported once the session is on disk, withdrawn on the user's
/// quit and not on a hang-up, and the reported command bringing the session back after SIGHUP and SIGKILL.
#[test]
fn tmux_program_resume() {
    run_scenario("63-program-resume.sh");
}

/// TUI-VERIFY §8.10 (DIVERGENCES X-124) — a background job's end is an event of the running activity
/// group: a row through the widget and a count in its summary mid-turn, the job's own line when it wakes
/// the loop, red with its `✗` row when it failed, dim when the user killed it.
#[test]
fn tmux_job_events() {
    run_scenario("64-job-events.sh");
}

/// TUI-VERIFY §4c.11 (DIVERGENCES X-125) — a markdown link is an OSC 8 hyperlink on its cells, in the pane
/// and in the terminal a tmux client runs in; a click opens it through `$BROWSER`, a right-click copies
/// its URL, a drag, a double-click and a `file:` link do neither; `mouse: false` and `NO_COLOR`; the address
/// is shown in tmux, not with `FORCE_HYPERLINK=1`, and again with `link_urls: always`.
#[test]
fn tmux_hyperlinks() {
    run_scenario("65-hyperlinks.sh");
}

/// DIVERGENCES X-127 — the files a model hands over with `send_user_file`: the card, the picture and the
/// refusal in one block, and the same block out of the session's bundle after a resume.
#[test]
fn tmux_send_user_file() {
    run_scenario("66-send-user-file.sh");
}

/// M2 (tui-plan §7) — a measurement, not a check: the bytes the tmux iota runs in sends to its own
/// terminal for typing, a stream and a drag (`measure/m2-bytes.sh`). Runs only with
/// `IOTA_TMUX_MEASURE=1`; `TMUX_BIN` picks the tmux under test.
#[test]
fn tmux_measure_m2() {
    if std::env::var_os("IOTA_TMUX_MEASURE").is_none() {
        return;
    }
    run_scenario("../measure/m2-bytes.sh");
}
