//! The resume echo (chat/replay.go): the last rounds of a resumed conversation replayed into the
//! conversation buffer, so the user sees where they left off.
//!
//! The replay mirrors the LIVE layout rather than the log: user messages as full-width
//! reversed blocks, assistant replies through the markdown renderer, and one blank line
//! between blocks. Tool activity is deliberately NOT replayed verbatim — each run of tool
//! results collapses into the live summary's timeless form, a dim `"◇ ran N tool(s)"` line,
//! and a background job's end joins it as the live group counts it (`· job b1 finished`), or is
//! its own line when the round ran nothing else — except interactive tools, whose results replay as their `"?"` record blocks: those
//! are the user's own answers — and `send_user_file`, whose files replay as the block they were shown in.
//! Reasoning and other tool bodies are never replayed.

use std::path::Path;

use crate::headless::images::{IMAGE_INDENT_COLS, IMAGE_MAX_COLS, IMAGE_MAX_ROWS};
use crate::markdown::hyperlink;
use crate::provider::model::{Attachment, JsonObject, Message, Role};
use crate::sync::lock;
use crate::tool::sent::{SEND_USER_FILE, read_report};

use crate::repl::render::group::{ask_record_lines, job_fail_rows, job_segments, jobs_alone};
use crate::repl::render::sent::sent_blocks;
use crate::repl::render::styles::{dim, red};
use crate::shell::jobs::JobEnd;
use crate::ui::facade::{Block, Picture, UserBlock};

/// How many rounds a resume replays (chat/replay.go:19 `resumeEchoRounds`). Every path takes the same cap:
/// the interactive `/resume`, `-c`, `iota resume` and a bot. The full screen replayed everything for a
/// while, and the owner reversed that (DIVERGENCES X-98): the cost was linear in the session on every
/// restart, and since the exit writes the buffer out (X-99), a bot that restarts often left a full copy
/// of its history in the scrollback each time.
const RESUME_ECHO_ROUNDS: usize = 3;

/// What a resumed session replays: its last [`RESUME_ECHO_ROUNDS`] rounds.
pub(crate) fn resume_echo(history: &[Message]) -> &[Message] {
    last_rounds(history, RESUME_ECHO_ROUNDS)
}

/// The tail of `history` covering at most `n` rounds — a round starts at a user message
/// and runs until the next one (chat/replay.go:26-48).
///
/// When `history` holds fewer than `n` rounds the whole tail is returned; `n == 0` returns
/// nothing.
///
/// Go filtered system messages OUT of the returned slice; a borrowed subslice can only
/// trim its front, so LEADING system messages are skipped here and an interior one (the
/// `system-tools` mount a round appends) rides along — [`echo_rounds`] renders nothing for
/// the System role, so the echoed bytes are identical either way (DEVIATIONS3 `[WP50]`).
pub(crate) fn last_rounds(history: &[Message], n: usize) -> &[Message] {
    if n == 0 {
        return &[];
    }
    let mut start = 0;
    let mut rounds = 0;
    for (i, m) in history.iter().enumerate().rev() {
        if m.role() == Role::User {
            rounds += 1;
            if rounds == n {
                start = i;
                break;
            }
        }
    }
    while start < history.len() && history[start].role() == Role::System {
        start += 1;
    }
    &history[start..]
}

/// Whether `path` names an existing REGULAR file (chat/replay.go:194-198 `fileExists`) — the
/// guard behind every `file://` caption: a missing file gets the bare name, never a dead link.
pub(crate) fn file_exists(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// The clickable caption for an attachment whose file still lives under `img_dir`
/// (chat/replay.go:167-172): the absolute path, hyperlinked; `None` when there is no directory,
/// no filename, or no file.
fn linked_path(img_dir: Option<&Path>, filename: &str) -> Option<String> {
    let dir = img_dir?;
    if filename.is_empty() {
        return None;
    }
    let p = dir.join(filename);
    if !file_exists(&p) {
        return None;
    }
    let p = p.to_string_lossy().into_owned();
    Some(hyperlink(
        &format!("file://{p}"),
        &p,
        crate::app::color::enabled(),
    ))
}

/// Renders one replayed attachment (chat/replay.go:163-192 `echoImage`): the live turn's image block,
/// at its size caps, over a dim caption; the picture for the terminal, if there is one, joins `pictures`.
///
/// The caption is the bare filename, upgraded to the live turn's clickable path (OSC 8) when the
/// file still exists under `img_dir`. A non-image attachment, empty data or a decode failure
/// falls back to the caption line ALONE — the replay never claims to have drawn what it could
/// not decode.
pub(crate) fn echo_image(
    att: &Attachment,
    term_width: usize,
    img_dir: Option<&Path>,
    pictures: &mut Vec<Picture>,
) -> Block {
    let caption = linked_path(img_dir, &att.filename).unwrap_or_else(|| att.filename.clone());
    let caption = format!("🖼 {caption}");
    let alone = || Block::from(dim(&format!("{}{caption}", " ".repeat(IMAGE_INDENT_COLS))));
    if !att.is_image() || att.data.is_empty() {
        return alone();
    }
    let max_cols = IMAGE_MAX_COLS.min(term_width.saturating_sub(2 + IMAGE_INDENT_COLS));
    let Ok((block, picture)) = crate::ui::picture::draw(
        &att.data,
        max_cols,
        IMAGE_MAX_ROWS,
        dim(&caption),
        crate::app::graphics::current(),
    ) else {
        return alone();
    };
    pictures.extend(picture);
    Block::laid(block)
}

/// The echo being built: rows written as text (each line `\n`-terminated), and the laid-out
/// blocks between them — the user blocks and the reply's closed markdown blocks, which keep their
/// source and are laid out at the width of every draw like the live ones (tui-plan S7a).
#[derive(Default)]
struct Echo {
    text: String,
    out: Vec<Block>,
}

impl Echo {
    fn write(&mut self, s: &str) {
        self.text.push_str(s);
    }

    /// The written text so far as rows (one trailing newline dropped; an escape-only line glued
    /// onto the row before it, the `LineCommitter` rule), then `blocks`.
    fn extend(&mut self, blocks: impl IntoIterator<Item = Block>) {
        self.cut();
        self.out.extend(blocks);
    }

    fn cut(&mut self) {
        let text = std::mem::take(&mut self.text);
        if text.is_empty() {
            return;
        }
        let text = text.strip_suffix('\n').unwrap_or(&text);
        for ln in text.split('\n') {
            if !ln.is_empty()
                && crate::text::ansi::strip_sgr(ln).is_empty()
                && let Some(Block::Row(last)) = self.out.last_mut()
            {
                last.push_str(ln);
                continue;
            }
            self.out.push(Block::from(ln));
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.cut();
        self.out
    }
}

/// The activity a replayed round has gathered since its last printed block: tool results and the
/// job ends that landed among them.
#[derive(Default)]
struct Activity {
    tools: u32,
    ends: Vec<JobEnd>,
}

/// Commits the round's aggregated activity line, once something else is about to print (or the
/// replay ends), so it lands ABOVE the round's reply like the live summary: `◇ ran N tool(s)` with
/// the live summary's job segments and a failed job's red row, or the job ends alone in the live
/// group's form.
fn flush_activity(w: &mut Echo, act: &mut Activity) {
    let Activity { tools, ends } = std::mem::take(act);
    let lines = if tools == 0 {
        jobs_alone(&ends)
    } else {
        let unit = if tools == 1 { "tool" } else { "tools" };
        let (ended, failed) = job_segments(&ends);
        let mut line = dim(&format!("◇ ran {tools} {unit}{ended}"));
        if !failed.is_empty() {
            line.push_str(&red(&failed));
        }
        let mut lines = vec![line];
        lines.extend(job_fail_rows(&ends));
        lines
    };
    if lines.is_empty() {
        return;
    }
    for ln in lines {
        w.write(&ln);
        w.write("\n");
    }
    w.write("\n");
}

/// What [`echo_rounds`] made: the pictures, which the screen is to hold ([`Ui::image`]) before the
/// blocks, which show them, are printed.
///
/// [`Ui::image`]: crate::ui::facade::Ui::image
pub(crate) struct Replay {
    pub(crate) blocks: Vec<Block>,
    pub(crate) pictures: Vec<Picture>,
}

/// Replays `msgs` (as returned by [`resume_echo`]) as conversation blocks (chat/replay.go:56-160
/// `echoRounds`): the user blocks and the replies' closed markdown blocks laid out at the width of
/// every draw, the images sized at `width` columns, the activity lines as rows.
///
/// `interactive` reports whether a tool's results are the USER's answers (the ask set):
/// those replay as `"?"` record blocks through the live renderer, everything else folds
/// into the round's `"◇ ran N tool(s)"` line.
///
/// `img_dir` is the session's images directory (`None` while ephemeral): an image whose file
/// still exists there re-renders under the live turn's clickable-path caption
/// ([`echo_image`]), and a user attachment still on disk gets the same clickable marker.
///
/// `root` is the project root the relative paths of a `send_user_file` result start from: its files replay as
/// the block they were shown in, the pictures out of the message, a path that is gone without its link.
///
/// `claimed` is the element name the host wraps its own messages in
/// (`host::Presenter::message_element`): a user message that is exactly one such element replays
/// under its tab, as the live block drew it.
pub(crate) fn echo_rounds(
    msgs: &[Message],
    interactive: impl Fn(&str) -> bool,
    width: usize,
    img_dir: Option<&Path>,
    root: &Path,
    claimed: Option<&str>,
) -> Replay {
    let mut w = Echo::default();
    let mut pictures = Vec::new();
    // Assistant attachment names in this window: a user attachment with the same name is
    // the /edit canvas copy of an image rendered elsewhere in the echo — repeating it as a
    // marker is pure noise. When the canvas's source round fell outside the window the
    // name will not match and the marker rightly shows (then it IS the only trace).
    let rendered: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role() == Role::Assistant)
        .flat_map(|m| m.attachments.iter())
        .map(|a| a.filename.as_str())
        .filter(|n| !n.is_empty())
        .collect();

    let mut act = Activity::default();
    for (at, msg) in msgs.iter().enumerate() {
        match msg.role() {
            // A job's end joins the round's activity, as it joined the live group: its headline is
            // what the transcript drew from, the rest of its text is the job output the model read,
            // and the log file still holds it.
            Role::User if msg.is_notice() => {
                if let Some(end) = crate::shell::jobs::headline_parts(&msg.content) {
                    act.ends.push(end);
                    continue;
                }
                // Any other notice — a message from another process — replays as the ONE dim line it
                // was printed as, not as a `▌` block.
                flush_activity(&mut w, &mut act);
                w.write(&dim(msg.content.lines().next().unwrap_or_default()));
                w.write("\n\n");
            }
            Role::User => {
                flush_activity(&mut w, &mut act);
                w.extend([Block::laid(UserBlock::new(&msg.content, claimed))]);
                // Named per-file lines instead of a bare count; canvas copies are
                // suppressed (see `rendered`).
                for att in &msg.attachments {
                    if rendered.contains(&att.filename.as_str()) {
                        continue;
                    }
                    // Files still present in the session's images dir get the clickable path.
                    let label = linked_path(img_dir, &att.filename).unwrap_or_else(|| {
                        if att.filename.is_empty() {
                            att.mime_type.clone()
                        } else {
                            att.filename.clone()
                        }
                    });
                    w.write(&dim(&format!("📎 {label}")));
                    w.write("\n");
                }
                w.write("\n");
            }
            Role::Assistant => {
                if msg.content.is_empty() && msg.attachments.is_empty() {
                    continue; // a tool-call-only step; its results are counted below
                }
                flush_activity(&mut w, &mut act);
                if !msg.content.is_empty() {
                    w.extend(render_markdown(msg.content.trim_end_matches('\n'), width));
                }
                // Generated images re-render mirroring the live turn (same size
                // caps and indent); a decode failure or a non-image attachment falls back to the
                // caption line alone.
                for (i, att) in msg.attachments.iter().enumerate() {
                    if !msg.content.is_empty() || i > 0 {
                        w.write("\n");
                    }
                    w.extend([echo_image(att, width, img_dir, &mut pictures)]);
                }
                if msg.interrupted() {
                    w.write(&dim("(interrupted)"));
                    w.write("\n");
                }
                w.write("\n");
            }
            Role::Tool => {
                if interactive(msg.tool_call_name()) {
                    // The user's own answers replay as the "?" record block, in the live
                    // block's exact styling (the shared renderer).
                    flush_activity(&mut w, &mut act);
                    for ln in ask_record_lines(&msg.content, msg.is_error()) {
                        w.write(&ln);
                        w.write("\n");
                    }
                    w.write("\n");
                    continue;
                }
                let sent = if msg.tool_call_name() == SEND_USER_FILE {
                    read_report(&msg.content, &msg.attachments, root)
                } else {
                    Vec::new()
                };
                if sent.is_empty() {
                    act.tools += 1;
                    continue;
                }
                flush_activity(&mut w, &mut act);
                // The caption is the call's: the nearest one before the result with its id.
                let no_args = JsonObject::new();
                let args = msgs[..at]
                    .iter()
                    .rev()
                    .flat_map(Message::tool_calls)
                    .find(|c| c.id == msg.tool_call_id())
                    .map_or(&no_args, |c| &c.arguments);
                let (blocks, shown) = sent_blocks(args, &sent, &msg.content, width);
                pictures.extend(shown);
                w.extend(blocks);
                w.write("\n");
            }
            Role::System => {}
        }
    }
    flush_activity(&mut w, &mut act);
    Replay {
        blocks: w.finish(),
        pictures,
    }
}

/// One-shot markdown render of a replayed reply, its rows always newline-terminated.
///
/// `Writer::write` consumes complete lines and `flush` may leave the trailing one
/// unterminated; closing it here (and only when needed) keeps the round separator at
/// exactly one blank line — the live loop's spacing. `width` is the layout width of the
/// renderer's spacing decisions only: every closed block is kept as its source.
fn render_markdown(content: &str, width: usize) -> Vec<Block> {
    let out = std::sync::Arc::new(std::sync::Mutex::new(Echo::default()));
    let mut mdw = crate::markdown::Writer::new(
        Box::new(EchoSink {
            out: std::sync::Arc::clone(&out),
            width,
        }),
        crate::markdown::RenderOptions {
            color: crate::app::color::enabled(),
            code_theme: crate::markdown::CodeTheme::Monokai,
            hide_link_urls: crate::app::hyperlinks::hide_urls(),
        },
    );
    mdw.write(content.as_bytes());
    mdw.flush();
    drop(mdw);
    let mut echo = std::mem::take(&mut *lock(&out));
    if !echo.text.is_empty() && !echo.text.ends_with('\n') {
        echo.text.push('\n');
    }
    echo.finish()
}

/// The replay's markdown sink: a fixed width and no previews (nothing is streaming).
struct EchoSink {
    out: std::sync::Arc<std::sync::Mutex<Echo>>,
    width: usize,
}

impl crate::markdown::sink::Sink for EchoSink {
    fn write(&mut self, rendered: &str) {
        lock(&self.out).write(rendered);
    }

    fn write_block(&mut self, block: crate::markdown::Fragment) {
        lock(&self.out).extend([Block::laid(block)]);
    }

    fn width(&self) -> usize {
        self.width
    }
}

#[cfg(test)]
mod tests {
    #![allow(dead_code)]
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    //! The resume echo (`chat/replay_test.go`): which messages a round covers, and what the
    //! replay may and may not show.
    //!
    //! `print_user_block` is crate-private, so these tests live in-file (formerly a
    //! `#[path]`-mounted `tests/replay.rs`; merged 2026-09-02).

    use std::path::Path;

    use crate::provider::model::{AssistantBody, Attachment, Body, Message, ToolBody, ToolCall};
    use crate::repl::render::replay::{last_rounds, resume_echo};
    use crate::text::ansi::strip_sgr;
    use crate::text::width::str_width;
    use crate::ui::facade::Block;
    use pretty_assertions::assert_eq;

    fn user(s: &str) -> Message {
        Message::user(s)
    }

    fn assistant(s: &str) -> Message {
        Message::assistant(s)
    }

    fn tool(name: &str, content: &str) -> Message {
        Message {
            content: content.to_owned(),
            body: Body::Tool(ToolBody {
                call_name: name.to_owned(),
                ..ToolBody::default()
            }),
            ..Message::default()
        }
    }

    fn calls(name: &str) -> Message {
        Message {
            body: Body::Assistant(AssistantBody {
                tool_calls: vec![ToolCall {
                    name: name.to_owned(),
                    ..ToolCall::default()
                }],
                ..AssistantBody::default()
            }),
            ..Message::default()
        }
    }

    /// The replay's blocks.
    fn echo_rounds(
        msgs: &[Message],
        interactive: impl Fn(&str) -> bool,
        width: usize,
        img_dir: Option<&Path>,
        claimed: Option<&str>,
    ) -> Vec<Block> {
        super::echo_rounds(msgs, interactive, width, img_dir, Path::new("/"), claimed).blocks
    }

    /// One attachment's rows.
    fn echo_image(att: &Attachment, width: usize, img_dir: Option<&Path>) -> Vec<String> {
        super::echo_image(att, width, img_dir, &mut Vec::new()).render(width)
    }

    /// Nothing is interactive (Go's `nil` predicate).
    fn no_ask(_: &str) -> bool {
        false
    }

    /// The echo's blocks laid out at 80 columns, as lines.
    fn rendered(blocks: &[crate::ui::facade::Block]) -> Vec<String> {
        blocks.iter().flat_map(|b| b.render(80)).collect()
    }

    fn plain(blocks: &[crate::ui::facade::Block]) -> String {
        rendered(blocks)
            .iter()
            .map(|l| strip_sgr(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A ten-round session replays exactly its last three rounds; a shorter one replays all of
    /// them, from its first non-system message.
    /// The user block the echo lays out, at `width`.
    fn print_user_block(display: &str, width: usize, claimed: Option<&str>) -> Vec<String> {
        use crate::ui::facade::Layout as _;
        crate::text::line::texts(crate::ui::facade::UserBlock::new(display, claimed).lines(width))
    }

    #[test]
    fn resume_echo_is_the_last_three_rounds() {
        let history: Vec<Message> = std::iter::once(Message::system("sys"))
            .chain((0..10).flat_map(|i| [user(&format!("q{i}")), assistant(&format!("r{i}"))]))
            .collect();
        assert_eq!(resume_echo(&history), &history[15..]);
        assert_eq!(resume_echo(&history)[0].content, "q7");
        assert_eq!(
            resume_echo(&history[..5]),
            &history[1..5],
            "two rounds: both"
        );
        assert_eq!(resume_echo(&[Message::system("sys")]), []);
    }

    // Go: chat/replay_test.go:16 TestLastRounds — a round starts at a user message; system
    // messages are excluded; fewer rounds than asked returns the whole tail; trailing tool
    // results belong to the round that called them.
    #[test]
    fn test_last_rounds() {
        let sys = Message::system("sys");
        let cases: Vec<(&str, Vec<Message>, usize, Vec<Message>)> = vec![
            ("empty", Vec::new(), 3, Vec::new()),
            (
                "zero-rounds",
                vec![user("q"), assistant("r")],
                0,
                Vec::new(),
            ),
            (
                "fewer-than-n-returns-all",
                vec![user("q1"), assistant("r1"), user("q2"), assistant("r2")],
                3,
                vec![user("q1"), assistant("r1"), user("q2"), assistant("r2")],
            ),
            (
                "exactly-n",
                vec![
                    user("q1"),
                    assistant("r1"),
                    user("q2"),
                    assistant("r2"),
                    user("q3"),
                    assistant("r3"),
                ],
                3,
                vec![
                    user("q1"),
                    assistant("r1"),
                    user("q2"),
                    assistant("r2"),
                    user("q3"),
                    assistant("r3"),
                ],
            ),
            (
                "more-than-n-keeps-last-n-starting-at-user",
                vec![
                    user("q1"),
                    assistant("r1"),
                    user("q2"),
                    assistant("r2"),
                    user("q3"),
                    assistant("r3"),
                    user("q4"),
                    assistant("r4"),
                ],
                3,
                vec![
                    user("q2"),
                    assistant("r2"),
                    user("q3"),
                    assistant("r3"),
                    user("q4"),
                    assistant("r4"),
                ],
            ),
            (
                "system-excluded",
                vec![sys.clone(), user("q1"), assistant("r1")],
                3,
                vec![user("q1"), assistant("r1")],
            ),
            (
                "trailing-tool-results-kept",
                vec![
                    user("q1"),
                    assistant("r1"),
                    user("q2"),
                    calls("f"),
                    tool("f", "result"),
                    tool("f", "result"),
                ],
                1,
                vec![
                    user("q2"),
                    calls("f"),
                    tool("f", "result"),
                    tool("f", "result"),
                ],
            ),
        ];
        for (name, history, n, want) in cases {
            assert_eq!(last_rounds(&history, n), want.as_slice(), "{name}");
        }
    }

    // Go: chat/replay_test.go:70 TestEchoRounds — the replay shows the conversation's SHAPE:
    // user blocks, attachment markers, one aggregated tool line ABOVE the round's reply, the
    // reply itself and the interrupted marker. Tool bodies and reasoning never replay.
    #[test]
    fn test_echo_rounds() {
        let msgs = vec![
            Message {
                attachments: vec![
                    Attachment {
                        filename: "a.png".to_owned(),
                        ..Attachment::default()
                    },
                    Attachment {
                        filename: "b.pdf".to_owned(),
                        ..Attachment::default()
                    },
                ],
                ..user("first question")
            },
            calls("shell"),
            tool("shell", "output 1"),
            tool("shell", "output 2"),
            assistant("final answer").with_reasoning("secret thinking".to_owned()),
            user("second question"),
            assistant("partial reply").with_interrupted(true),
        ];
        let out = plain(&echo_rounds(&msgs, no_ask, 80, None, None));

        for want in [
            "first question",
            "📎 a.png",
            "📎 b.pdf",
            "◇ ran 2 tools",
            "final answer",
            "second question",
            "partial reply",
            "(interrupted)",
        ] {
            assert!(out.contains(want), "missing {want:?} in:\n{out}");
        }
        for forbidden in ["output 1", "output 2", "secret thinking"] {
            assert!(!out.contains(forbidden), "leaked {forbidden:?} in:\n{out}");
        }
        assert!(
            out.find("◇ ran 2 tools") < out.find("final answer"),
            "the tool line must precede the round's reply:\n{out}"
        );
    }

    // A job's end replays as the live group drew it: a segment of the round's tool line when it
    // landed among the calls, a line of its own when it woke the loop, a count when several came back
    // together, and a failure's red row; a message from another process stays its own dim line.
    #[test]
    fn test_echo_rounds_job_ends() {
        let ok = |id: &str| {
            Message::notice(format!(
                "[background job {id} finished: exit 0 after 42s] make {id}\nall green"
            ))
        };
        let msgs = vec![
            user("build it"),
            calls("shell"),
            tool("shell", "out"),
            ok("b1"),
            tool("shell", "out"),
            assistant("built"),
            ok("b3"),
            assistant("b3 is done"),
            Message::notice("[background job b4 finished: exit 2 after 1m 5s] cargo clippy"),
            ok("b5"),
            user("and now?"),
            Message::notice("<hc from=\"t2m\">deploy</hc>"),
            assistant("ok"),
        ];
        let out = plain(&echo_rounds(&msgs, no_ask, 80, None, None));
        let want = [
            "◇ ran 2 tools · job b1 finished",
            "built",
            "◇ job b3 · exit 0 after 42s · make b3",
            "b3 is done",
            "◇ 2 jobs finished · 1 job failed",
            "✗ job b4 · exit 2 after 1m 5s · cargo clippy",
            "and now?",
            "<hc from=\"t2m\">deploy</hc>",
            "ok",
        ];
        let mut at = 0;
        for w in want {
            let i = out[at..]
                .find(w)
                .unwrap_or_else(|| panic!("missing {w:?} after byte {at} in:\n{out}"));
            at += i + w.len();
        }
        assert!(!out.contains("all green"), "{out}");
        assert!(!out.contains("[background job"), "{out}");
    }

    // Go: chat/replay_test.go:110 TestEchoRoundsTrailingToolResults — a history ending in tool
    // results still flushes its aggregated line at the end of the replay.
    #[test]
    fn test_echo_rounds_trailing_tool_results() {
        let msgs = vec![user("do the thing"), calls("f"), tool("f", "out")];
        let out = plain(&echo_rounds(&msgs, no_ask, 80, None, None));
        assert!(out.contains("◇ ran 1 tool"), "{out}");
    }

    // Go: chat/replay_test.go:256 TestEchoRoundsAskRecord — interactive results are the USER's
    // own answers: they replay as the "?" record block instead of folding into the tool count.
    #[test]
    fn test_echo_rounds_ask_record() {
        let msgs = vec![
            user("pick for me"),
            calls("choose"),
            tool("choose", "Auth: JWT\nLib: chi"),
            tool("shell", "out"),
            assistant("done"),
        ];
        let out = plain(&echo_rounds(&msgs, |n| n == "choose", 80, None, None));
        for want in ["? Auth: JWT", "  Lib: chi", "◇ ran 1 tool"] {
            assert!(out.contains(want), "missing {want:?} in:\n{out}");
        }
        assert!(
            !out.contains("2 tools"),
            "the ask result must not count as a tool:\n{out}"
        );
    }

    // Go: chat/replay_test.go:281 TestEchoRoundsAskRecordParity — the replayed record uses the
    // LIVE block's renderer: error styling survives and an empty answer falls back to
    // "(no answer)" rather than a blank row.
    #[test]
    fn test_echo_rounds_ask_record_parity() {
        let msgs = vec![
            user("pick"),
            calls("choose"),
            tool("choose", "boom").with_error(true),
            tool("confirm", "  \n"),
        ];
        let blocks = echo_rounds(&msgs, |_| true, 80, None, None);
        let lines = rendered(&blocks);
        let styled_first = crate::repl::render::group::ask_record_lines("boom", true)
            .first()
            .cloned()
            .expect("the shared renderer produces a row");
        assert!(
            lines.contains(&styled_first),
            "an errored ask must replay with the live error styling: {lines:?}"
        );
        assert!(
            plain(&blocks).contains("? (no answer)"),
            "an empty ask must replay as \"(no answer)\": {lines:?}"
        );
    }

    // Go: chat/replay_test.go:224 TestPrintUserBlockMultiline — one row per embedded line, the
    // "▌ " gutter on every row (iota draws the bar down the whole block), every row padded to the SAME display
    // width (that is what makes the reversed span a block).
    #[test]
    fn test_print_user_block_multiline() {
        let rows = print_user_block("first line\nsecond line\nthird", 40, None);
        assert_eq!(rows.len(), 3, "one row per line: {rows:?}");
        let mut width = 0;
        for (i, row) in rows.iter().enumerate() {
            let flat = strip_sgr(row);
            assert!(
                !flat.contains('\r'),
                "row {i} carries a control char: {flat:?}"
            );
            let want = "▌ ";
            assert!(
                flat.starts_with(want),
                "row {i} = {flat:?}, want the {want:?} gutter"
            );
            let w = str_width(&flat);
            if i == 0 {
                width = w;
            } else {
                assert_eq!(w, width, "row {i} must pad to the full block width");
            }
        }
        assert_eq!(width, 40, "the block fills the terminal width");
    }

    /// The checked-in 2×2 fixture: top row red, bottom row blue — the rasteriser's byte golden
    /// (`T3_TEST_PLAN` §2). Kept HERE rather than in `imgterm.rs` because only that module may
    /// name the `image` crate, so this is the one place a real PNG file proves the pipeline.
    const RB_2X2_PNG: &[u8] = include_bytes!("../../../tests/fixtures/images/rb-2x2.png");

    /// GOLDEN: the checked-in PNG rasterises to the exact Go bytes (`imgterm_test.go:44`) — one
    /// line of two half-block cells, fg the top pixel, bg the bottom, reset-terminated.
    #[test]
    fn rasteriser_golden_from_the_checked_in_png() {
        let rows = crate::imgterm::render(RB_2X2_PNG, 80, 24).expect("the fixture decodes");
        assert_eq!(
            rows,
            vec![
                "\x1b[38;2;255;0;0m\x1b[48;2;0;0;255m▀\x1b[38;2;255;0;0m\x1b[48;2;0;0;255m▀\x1b[0m"
                    .to_owned()
            ]
        );
    }

    // Go: chat/replay_test.go:128 TestEchoRoundsRendersImages — a replayed assistant image
    // renders as half-blocks with a filename caption, not just the name (the pre-imagen
    // placeholder); undecodable data falls back to the caption line alone.
    #[test]
    fn test_echo_rounds_renders_images() {
        let msgs = vec![
            user("draw"),
            Message {
                attachments: vec![Attachment {
                    filename: "image-1.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    data: RB_2X2_PNG.to_vec(),
                }],
                ..Message {
                    body: Body::Assistant(AssistantBody {
                        ..AssistantBody::default()
                    }),
                    ..Message::default()
                }
            },
        ];
        let out = plain(&echo_rounds(&msgs, no_ask, 100, None, None));
        assert!(out.contains('▀'), "no half-block rows in echo:\n{out}");
        assert!(out.contains("🖼 image-1.png"), "caption missing:\n{out}");

        let broken = vec![Message {
            attachments: vec![Attachment {
                filename: "broken.png".to_owned(),
                mime_type: "image/png".to_owned(),
                data: vec![1, 2],
            }],
            ..Message {
                body: Body::Assistant(AssistantBody {
                    ..AssistantBody::default()
                }),
                ..Message::default()
            }
        }];
        let out = plain(&echo_rounds(&broken, no_ask, 100, None, None));
        assert!(
            !out.contains('▀') && out.contains("🖼 broken.png"),
            "a broken image must fall back to the caption line:\n{out}"
        );
    }

    // Go: chat/replay_test.go:165 TestEchoImageLinkedCaption — with the session's images
    // directory supplied and the file still on disk the caption becomes the live turn's
    // clickable path; a missing file falls back to the bare filename.
    #[test]
    fn test_echo_image_linked_caption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("image-1.png");
        std::fs::write(&path, [9_u8]).expect("write");
        // Undecodable data: the caption line is all there is, which is what is pinned.
        let att = Attachment {
            filename: "image-1.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: vec![1],
        };

        let out = plain(&crate::ui::facade::Block::rows(echo_image(
            &att,
            100,
            Some(dir.path()),
        )));
        assert!(
            out.contains(&path.to_string_lossy().into_owned()),
            "the caption must carry the on-disk path:\n{out}"
        );

        let gone = Attachment {
            filename: "gone.png".to_owned(),
            ..att.clone()
        };
        let out = plain(&crate::ui::facade::Block::rows(echo_image(
            &gone,
            100,
            Some(dir.path()),
        )));
        assert!(
            !out.contains(&dir.path().to_string_lossy().into_owned()) && out.contains("gone.png"),
            "a missing file must fall back to the bare name:\n{out}"
        );
    }

    // Go: chat/replay_test.go:192 TestEchoRoundsCanvasDedup — a user attachment sharing its name
    // with an assistant image in the echoed window is suppressed (that picture already rendered
    // above); when the source round fell outside the window the marker shows — then it is the
    // only trace of the reference.
    #[test]
    fn test_echo_rounds_canvas_dedup() {
        let img = Attachment {
            filename: "gen-1.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: vec![1],
        };
        let gen2 = Attachment {
            filename: "gen-2.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: vec![2],
        };
        let assistant_with = |att: &Attachment| Message {
            attachments: vec![att.clone()],
            body: Body::Assistant(AssistantBody {
                ..AssistantBody::default()
            }),
            ..Message::default()
        };

        let msgs = vec![
            user("a cat"),
            assistant_with(&img),
            Message {
                attachments: vec![img.clone()],
                ..user("add a hat")
            }, // the /edit turn
            assistant_with(&gen2),
        ];
        let out = plain(&echo_rounds(&msgs, no_ask, 100, None, None));
        assert!(
            !out.contains('📎'),
            "the canvas copy must be suppressed:\n{out}"
        );

        // The same /edit turn, but its source round is outside the window.
        let msgs = vec![
            Message {
                attachments: vec![img],
                ..user("add a hat")
            },
            assistant_with(&gen2),
        ];
        let out = plain(&echo_rounds(&msgs, no_ask, 100, None, None));
        assert!(
            out.contains("📎 gen-1.png"),
            "a cut-off canvas must keep its marker:\n{out}"
        );
    }

    /// `send_user_file` replays as its live block: the caption out of its call, the files out of the result's
    /// text, the picture out of the message; the file that is still there is a link, the one that is gone is
    /// not. It is no part of the round's `ran N tools`; a call that showed nothing is.
    #[test]
    fn sent_files_replay_as_their_block() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.csv"), "1").expect("write");
        let mut call = calls("send_user_file");
        call.as_assistant_mut().unwrap().tool_calls[0]
            .arguments
            .insert("caption".to_owned(), "Sales".into());
        let mut sent = tool(
            "send_user_file",
            "Shown to the user:\n- gone.png (image/png, 75 B, 2×2)\n- a.csv (text/csv, 1 B)\n\
             Not shown: x: is a directory",
        );
        sent.attachments = vec![Attachment {
            filename: "gone.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: RB_2X2_PNG.to_vec(),
        }];
        let msgs = vec![
            user("q"),
            tool("shell", "ok"),
            call,
            sent,
            tool("send_user_file", "Not shown: y: file does not exist").with_error(true),
        ];
        let blocks = super::echo_rounds(&msgs, no_ask, 80, None, dir.path(), None).blocks;
        let text = crate::text::ansi::strip_ansi(&rendered(&blocks).join("\n"));
        let at = text.find("◇ ran 1 tool\n").expect("the call before it");
        let block = "[send_user_file] 2 files\n  Sales\n  ▀▀\n  🖼 gone.png\n  📎 a.csv · text/csv · 1 B\n  \
                     Not shown: x: is a directory\n\n◇ ran 1 tool";
        assert!(text[at..].contains(block), "{text}");
        let raw = rendered(&blocks).join("\n");
        let link = format!("file://{}", dir.path().join("a.csv").display());
        assert!(
            raw.contains(&link) && !raw.contains("gone.png\x1b]8"),
            "{raw}"
        );
        assert_eq!(
            raw.matches("file://").count(),
            1,
            "a file that is gone has no link"
        );
    }

    /// New (no Go twin — Go's `echoImage` never saw a linked, DECODABLE image in a test): with
    /// the file on disk the caption is a real OSC 8 hyperlink wrapping the absolute path, and
    /// the half-block rows still precede it under the two-space indent.
    #[test]
    fn linked_caption_wraps_the_path_in_osc8() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("image-1.png");
        std::fs::write(&path, RB_2X2_PNG).expect("write");
        let att = Attachment {
            filename: "image-1.png".to_owned(),
            mime_type: "image/png".to_owned(),
            data: RB_2X2_PNG.to_vec(),
        };
        let rows = echo_image(&att, 100, Some(dir.path()));
        assert_eq!(rows.len(), 2, "one picture row plus the caption: {rows:?}");
        assert!(rows[0].starts_with("  \x1b[38;2;255;0;0m"), "{:?}", rows[0]);
        let want_url = format!("file://{}", path.display());
        assert!(rows[1].contains(&want_url), "{:?}", rows[1]);
        assert!(rows[1].contains("\x1b]8;;"), "OSC 8 missing: {:?}", rows[1]);
    }

    /// New: `Path`-typed `file_exists` refuses a DIRECTORY, so a directory named like an image
    /// never becomes a `file://` link (Go pinned `fi.Mode().IsRegular()`).
    #[test]
    fn file_exists_rejects_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!super::file_exists(dir.path()));
        let f = dir.path().join("x");
        std::fs::write(&f, b"1").expect("write");
        assert!(super::file_exists(&f));
        assert!(!super::file_exists(Path::new("/definitely/not/here")));
    }

    /// New (no Go equivalent — Go measured the terminal inside the function): the block wraps
    /// to the width it is GIVEN, and a CJK run is never split mid-rune.
    #[test]
    fn user_block_wraps_cjk_at_the_given_width() {
        let rows = print_user_block("生成一张图片的描述", 12, None);
        assert!(rows.len() > 1, "a 18-column run must wrap at 12: {rows:?}");
        for row in &rows {
            assert_eq!(str_width(&strip_sgr(row)), 12);
        }
    }

    /// The echo lays a user message out as the very block the live one draws — one reverse-video
    /// span: the 245 bar, the gutter space and the text padded to the edge — with nothing of its
    /// own to pick.
    #[test]
    fn the_echo_draws_the_live_user_block() {
        let blocks = echo_rounds(&[user("q")], no_ask, 80, None, None);
        let live = print_user_block("q", 80, None);
        assert_eq!(rendered(&blocks)[..1], live[..]);
        assert_eq!(
            live,
            [format!(
                "\x1b[7m\x1b[48;5;245m▌\x1b[49m q{}\x1b[0m",
                " ".repeat(77)
            )]
        );
    }

    /// A tagged message replays with its tab, the same rows the live block drew: the tab first,
    /// then the inner text alone.
    #[test]
    fn the_echo_draws_a_tagged_message_with_its_tab() {
        let msg = r#"<hc from="worker-2">done</hc>"#;
        let blocks = echo_rounds(&[user(msg)], no_ask, 80, None, Some("hc"));
        let live = print_user_block(msg, 80, Some("hc"));
        assert_eq!(live.len(), 2);
        assert_eq!(rendered(&blocks)[..2], live[..]);
        assert_eq!(strip_sgr(&live[0]), "  hc from:worker-2 ");
        assert!(strip_sgr(&live[1]).starts_with("▌ done "));
        // With no host claiming the name, the same history replays the message as it was written.
        let plain = echo_rounds(&[user(msg)], no_ask, 80, None, None);
        assert!(strip_sgr(&rendered(&plain)[0]).starts_with(&format!("▌ {msg}")));
    }
}
