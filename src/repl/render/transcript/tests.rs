#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The transcript suite: the transcript + activity-group choreography against the `ScriptedUi`-backed
//! recorder (the single highest-value block), plus the notify digest. Style bytes are the frozen SGR
//! pins (`TUI_CONTRACTS` §9), rebuilt locally the way the tests rebuild them from the style API.
//!
//! The transcript is crate-private by design, so these tests live in-file (formerly a `tests/repl/compose.rs`
//! reached through a hidden `pub use` re-export; moved 2026-09-15).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::repl::render::diff::render_diff;
use crate::repl::render::transcript::{Transcript, notify_digest};
use crate::testing::{ScriptedUi, UiEvent};
use crate::tool::{Artifact, ArtifactKind};
use crate::ui::facade::ImageBlock;
use pretty_assertions::assert_eq;

fn dim(s: &str) -> String {
    format!("\x1b[2m{s}\x1b[0m")
}

fn red(s: &str) -> String {
    format!("\x1b[31m{s}\x1b[0m")
}

fn working() -> String {
    dim("Working…")
}

fn truncate_runes(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        head + "…"
    } else {
        head
    }
}

fn first_result_line(result: &str) -> String {
    result
        .split('\n')
        .map(str::trim)
        .find(|ln| !ln.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// `transcript.go` `eventLine` twin for expectations.
fn event_line(header: &str, result: &str, is_error: bool, note: &str) -> String {
    let glyph = if is_error { red("✗") } else { dim("✓") };
    let mut line = format!("{glyph} {header}");
    let first = first_result_line(result);
    if !first.is_empty() {
        line.push_str(&dim(&format!(" · {}", truncate_runes(&first, 48))));
    }
    if !note.is_empty() {
        line.push_str(&dim(&format!(" · {note}")));
    }
    line
}

/// `transcript.go` `failLine` twin for expectations.
fn fail_line(header: &str, result: &str) -> String {
    let mut line = format!("{} {header}", red("✗"));
    let first = first_result_line(result);
    if !first.is_empty() {
        line.push_str(&red(&format!(" · {}", truncate_runes(&first, 64))));
    }
    line
}

/// Renders a result the way the settle path does (Go `classicResult`).
fn classic(result: &str, is_error: bool) -> Vec<String> {
    let style: fn(&str) -> String = if is_error { red } else { dim };
    crate::tool::fmt::print_tool_result_lines(result, is_error)
        .iter()
        .map(|r| style(r))
        .collect()
}

/// Records the transcript's surface calls in order (Go `recSurface`).
/// Records the transcript's facade calls as the `kind:payload` lines the assertions compare
/// (a `ScriptedUi` at 80×30 plus the rendering of its event log).
#[derive(Clone)]
struct Rec(Arc<ScriptedUi>);

impl Default for Rec {
    fn default() -> Self {
        let ui = ScriptedUi::new(Vec::new());
        ui.set_size(80, 30);
        Self(ui)
    }
}

impl Rec {
    /// The facade the transcript under test writes to.
    fn ui(&self) -> Arc<ScriptedUi> {
        Arc::clone(&self.0)
    }

    fn lines(&self) -> Vec<String> {
        self.0
            .events()
            .into_iter()
            .filter_map(|e| {
                Some(match e {
                    UiEvent::Print(lines) => format!("print:{}", lines.join("|")),
                    UiEvent::UserBlock(s) => format!("user:{s}"),
                    UiEvent::CallPreview(l) => format!("call:{l}"),
                    UiEvent::CallDetail(d) => format!("detail:{d}"),
                    UiEvent::CallLine(l) => format!("line:{l}"),
                    UiEvent::ClosePreview => "settle".to_owned(),
                    UiEvent::PauseClock => "pause".to_owned(),
                    UiEvent::ResumeClock => "resume".to_owned(),
                    UiEvent::CallBody(rows) => format!("body:{}", rows.join("|")),
                    _ => return None,
                })
            })
            .collect()
    }

    fn joined(&self) -> String {
        self.lines().join("\n")
    }
}

fn transcript(rec: &Rec) -> Arc<Transcript> {
    Arc::new(Transcript::new(rec.ui(), None))
}

// Thinking and consecutive
// tool calls share ONE widget (one separator, relabels in place, event rows through the
// body) and a content boundary settles them into a single summary line.
#[test]
fn an_activity_group_aggregates_thinking_and_tool_calls_into_one_widget() {
    let rec = Rec::default();
    let est = |s: &str| u64::try_from(s.len()).unwrap() / 4;
    let tr = Arc::new(Transcript::new(rec.ui(), Some(Box::new(est))));

    tr.user("hello");
    let start = Instant::now();
    let mut m = tr.open_thinking();
    m.add("some reasoning text");
    tr.settle_thinking(start);
    tr.open_call("[a …]");
    tr.open_call("[a full]"); // header expansion: same widget, no separator
    tr.finish_call("[a full]", "ok", false, Duration::from_secs(2), None);
    tr.open_call("[b]");
    tr.finish_call("[b]", "out", false, Duration::from_secs(3), None);
    let mut content = tr.content_block();
    content.push(&["Done."]);

    let tokens = format!("{} tokens", crate::text::tokens(est("some reasoning text")));
    let want = [
        "user:hello".to_owned(),
        "print:".to_owned(),
        format!("call:{}", dim("Thinking")),
        format!("detail:{tokens}"),
        format!("line:{}", dim("◇ thought <1s")),
        format!("call:{}", working()),
        format!("detail:{tokens}"),
        "call:[a …]".to_owned(),
        "call:[a full]".to_owned(),
        format!("line:{}", event_line("[a full]", "ok", false, "")),
        format!("call:{}", working()),
        format!("detail:1 tool · {tokens}"),
        "call:[b]".to_owned(),
        format!("line:{}", event_line("[b]", "out", false, "")),
        format!("call:{}", working()),
        format!("detail:2 tools · {tokens}"),
        "settle".to_owned(),
        format!("print:{}", dim("◇ thought for <1s · ran 2 tools in 5s")),
        "print:".to_owned(),
        "print:Done.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A lone tool call with
// no thinking keeps the classic block: header over the "⎿" result lines.
#[test]
fn a_lone_tool_call_keeps_the_classic_block() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("x");
    tr.open_call("[read_file path:a]");
    tr.finish_call(
        "[read_file path:a]",
        "line1\nline2",
        false,
        Duration::from_secs(1),
        None,
    );
    let mut content = tr.content_block();
    content.push(&["Answer."]);

    let mut classic_block = vec!["[read_file path:a]".to_owned()];
    classic_block.extend(classic("line1\nline2", false));
    let want = [
        "user:x".to_owned(),
        "print:".to_owned(),
        "call:[read_file path:a]".to_owned(),
        format!(
            "line:{}",
            event_line("[read_file path:a]", "line1\nline2", false, "")
        ),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")),
        "print:".to_owned(),
        "print:Answer.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A message from another process drained at a round boundary (`Steerer::drain`) lands AFTER the
// running group's rows, exactly as a steer message's `▌` block does: the group settles first. A plain
// `notice` would have printed the line above the call it interrupted.
#[test]
fn a_boundary_notice_settles_the_running_group_first() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("x");
    tr.open_call("[shell sleep 3]");
    tr.finish_call(
        "[shell sleep 3]",
        "[command produced no output]",
        false,
        Duration::from_secs(3),
        None,
    );
    tr.boundary_notice("<hc from=\"t2m\">deploy done</hc>");
    let mut content = tr.content_block();
    content.push(&["Answer."]);

    let mut classic_block = vec!["[shell sleep 3]".to_owned()];
    classic_block.extend(classic("[command produced no output]", false));
    let want = [
        "user:x".to_owned(),
        "print:".to_owned(),
        "call:[shell sleep 3]".to_owned(),
        format!(
            "line:{}",
            event_line("[shell sleep 3]", "[command produced no output]", false, "")
        ),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")),
        "print:".to_owned(),
        format!("print:{}", dim("<hc from=\"t2m\">deploy done</hc>")),
        "print:".to_owned(),
        "print:Answer.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

const B1_OK: &str = "[background job b1 finished: exit 0 after 42s] make test";
const B2_FAIL: &str = "[background job b2 finished: exit 1 after 42s] make test";

// A job that ends while a group runs is an event of that group, like a call's return: a row scrolls
// through the widget, the detail counts it, the group is NOT cut — the call after it joins the same
// widget — and the summary says the job finished.
#[test]
fn a_job_end_mid_turn_joins_the_running_group() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("x");
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(2), None);
    tr.job_end(B1_OK);
    tr.open_call("[b]");
    tr.finish_call("[b]", "ok", false, Duration::from_secs(3), None);
    let mut content = tr.content_block();
    content.push(&["Answer."]);

    let want = [
        "user:x".to_owned(),
        "print:".to_owned(),
        "call:[a]".to_owned(),
        format!("line:{}", event_line("[a]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        format!("line:{}", dim("✓ job b1 · exit 0 after 42s · make test")),
        "detail:1 tool · 1 job".to_owned(),
        "call:[b]".to_owned(),
        format!("line:{}", event_line("[b]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:2 tools · 1 job".to_owned(),
        "settle".to_owned(),
        format!("print:{}", dim("◇ ran 2 tools in 5s · job b1 finished")),
        "print:".to_owned(),
        "print:Answer.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A group that holds nothing but one job's end — the idle wake-up, a job that outlived its turn —
// raises the widget itself and settles into the job's own line, with the reply under it.
#[test]
fn a_lone_job_end_is_a_line_of_its_own() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.job_end("[background job b3 finished: exit 0 after 10m 20s] cargo build");
    let mut content = tr.content_block();
    content.push(&["All 212 tests pass."]);

    let want = [
        format!("call:{}", working()),
        format!(
            "line:{}",
            dim("✓ job b3 · exit 0 after 10m 20s · cargo build")
        ),
        "detail:1 job".to_owned(),
        "settle".to_owned(),
        format!(
            "print:{}",
            dim("◇ job b3 · exit 0 after 10m 20s · cargo build")
        ),
        "print:".to_owned(),
        "print:All 212 tests pass.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));

    // A kill is the user's own doing: dim, never red.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.job_end("[background job b2 finished: killed] sleep 600");
    tr.reset_turn();
    assert!(
        rec.joined()
            .ends_with(&format!("print:{}", dim("◇ job b2 · killed · sleep 600"))),
        "{}",
        rec.joined()
    );
}

// A failed job — a non-zero exit or a timeout — is red: its row in the widget, and a breakout row
// under the summary that names it, which aggregation never swallows. Alone in its group, the red row
// is the whole of it.
#[test]
fn a_failed_job_is_red_and_breaks_out() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.job_end(B2_FAIL);
    tr.open_call("[b]");
    tr.finish_call("[b]", "ok", false, Duration::from_secs(2), None);
    tr.reset_turn();
    let row = red("✗ job b2 · exit 1 after 42s · make test");
    assert!(
        rec.joined().contains(&format!("line:{row}")),
        "{}",
        rec.joined()
    );
    let summary = format!("{}{}", dim("◇ ran 2 tools in 3s"), red(" · job b2 failed"));
    assert!(
        rec.joined().ends_with(&format!("print:{summary}|{row}")),
        "{}",
        rec.joined()
    );

    // Alone: the red row only.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.job_end("[background job b2 finished: timed out after 10m 0s] npm run e2e");
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "settle\nprint:{}",
            red("✗ job b2 · timed out after 10m 0s · npm run e2e")
        )),
        "{}",
        rec.joined()
    );
}

// The summary counts the ends: one by id, more by count — every end, the failed and the killed among
// them — with the kills dim and the failures red after it, a red row per failure, a tool's failure still
// counted on its own. A group of ends only is `◇ N jobs finished`.
#[test]
fn the_summary_counts_the_job_ends() {
    let end =
        |id: &str, status: &str| format!("[background job {id} finished: {status}] make {id}");

    // Three, after the group's calls.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    for _ in 0..4 {
        tr.open_call("[a]");
        tr.finish_call("[a]", "ok", false, Duration::from_secs(2), None);
    }
    for id in ["b1", "b2", "b3"] {
        tr.job_end(&end(id, "exit 0 after 1s"));
    }
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "print:{}",
            dim("◇ thought for <1s · ran 4 tools in 8s · 3 jobs finished")
        )),
        "{}",
        rec.joined()
    );

    // Sixteen, two of them failed and one killed, behind thinking only; a failed tool too.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    tr.open_call("[shell false]");
    tr.finish_call(
        "[shell false]",
        "\n[exit code 1]",
        true,
        Duration::from_secs(1),
        None,
    );
    for i in 1..=16 {
        let status = match i {
            4 => "exit 2 after 1m 5s",
            9 => "timed out after 10m 0s",
            12 => "killed",
            _ => "exit 0 after 3s",
        };
        tr.job_end(&end(&format!("b{i}"), status));
    }
    tr.reset_turn();
    let summary = format!(
        "{}{}{}",
        dim("◇ thought for <1s · ran 1 tool in 1s · 16 jobs finished · 1 killed"),
        red(" · 1 failed"),
        red(" · 2 jobs failed")
    );
    let rows = [
        fail_line("[shell false]", "\n[exit code 1]"),
        red("✗ job b4 · exit 2 after 1m 5s · make b4"),
        red("✗ job b9 · timed out after 10m 0s · make b9"),
    ];
    assert!(
        rec.joined()
            .ends_with(&format!("print:{summary}|{}", rows.join("|"))),
        "{}",
        rec.joined()
    );
    assert!(
        rec.joined().contains("detail:1 tool · 16 jobs"),
        "{}",
        rec.joined()
    );

    // Ends only: counted, and one failure breaks out.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.job_end(&end("b1", "exit 0 after 1s"));
    tr.job_end(&end("b2", "exit 1 after 1s"));
    tr.job_end(&end("b3", "killed"));
    tr.reset_turn();
    let head = format!(
        "{}{}",
        dim("◇ 3 jobs finished · 1 killed"),
        red(" · 1 job failed")
    );
    assert!(
        rec.joined().ends_with(&format!(
            "print:{head}|{}",
            red("✗ job b2 · exit 1 after 1s · make b2")
        )),
        "{}",
        rec.joined()
    );

    // One killed among calls keeps its id: `· job b2 killed`.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.job_end(&end("b2", "killed"));
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "print:{}",
            dim("◇ ran 1 tool in 1s · job b2 killed")
        )),
        "{}",
        rec.joined()
    );
}

// A job started and ended in the same group reads `· job b3 started · job b3 finished` — the tense-less
// `started` is what keeps the line true once it is down.
#[test]
fn a_job_started_and_ended_in_one_group_says_both() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[shell (background) make b3]");
    tr.finish_call(
        "[shell (background) make b3]",
        "Started background job b3 (pid 9). Output: /tmp/b3.log",
        false,
        Duration::from_secs(1),
        Some(&backgrounded("b3")),
    );
    tr.job_end("[background job b3 finished: exit 0 after 2s] make b3");
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "print:{}",
            dim("◇ ran 1 tool in 1s · job b3 started · job b3 finished")
        )),
        "{}",
        rec.joined()
    );
}

// Verbose mode settles after every event: a job's end is its own line at once, like a call's classic
// block.
#[test]
fn verbose_mode_settles_a_job_end_at_once() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.set_verbose(Some(Box::new(|| true)));
    tr.job_end(B1_OK);
    let want = [
        format!("call:{}", working()),
        "settle".to_owned(),
        format!("print:{}", dim("◇ job b1 · exit 0 after 42s · make test")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A text that is not a job's headline is drawn as a notice line, as before.
#[test]
fn a_job_end_that_does_not_parse_is_a_notice() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.job_end("something else");
    assert_eq!(rec.joined(), format!("print:{}", dim("something else")));
}

// Thinking with no tool
// calls settles into the classic "◇ thought for Ns" marker at the content boundary.
#[test]
fn thinking_alone_settles_into_the_thought_marker() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    let mut content = tr.content_block();
    content.push(&["The reply."]);

    let want = [
        format!("call:{}", dim("Thinking")), // first block: no separator
        format!("line:{}", dim("◇ thought <1s")),
        format!("call:{}", working()),
        "detail:".to_owned(),
        "settle".to_owned(),
        format!("print:{}", dim("◇ thought for <1s")),
        "print:".to_owned(),
        "print:The reply.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Failed calls are never
// swallowed by aggregation: the summary carries a red failure count and each failed call
// breaks out as its own red row.
#[test]
fn failed_calls_break_out_of_the_group_as_red_rows() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.open_call("[a]");
    tr.finish_call("[a]", "fine", false, Duration::from_secs(1), None);
    tr.open_call("[shell cmd:x]");
    tr.finish_call(
        "[shell cmd:x]",
        "exit 1\ndetail",
        true,
        Duration::from_secs(1),
        None,
    );
    let mut content = tr.content_block();
    content.push(&["So."]);

    let summary = format!("{}{}", dim("◇ ran 2 tools in 2s"), red(" · 1 failed"));
    let want = [
        "call:[a]".to_owned(),
        format!("line:{}", event_line("[a]", "fine", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "call:[shell cmd:x]".to_owned(),
        format!(
            "line:{}",
            event_line("[shell cmd:x]", "exit 1\ndetail", true, "")
        ),
        format!("call:{}", working()),
        "detail:2 tools".to_owned(),
        "settle".to_owned(),
        format!(
            "print:{summary}|{}",
            fail_line("[shell cmd:x]", "exit 1\ndetail")
        ),
        "print:".to_owned(),
        "print:So.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Verbose mode (/debug on)
// settles the group after every event, reproducing the classic per-item blocks (the
// T-18 hook survives as a closure although /debug itself is unregistered this slice).
#[test]
fn verbose_mode_settles_the_group_after_every_event() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.set_verbose(Some(Box::new(|| true)));

    tr.user("hello");
    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    let mut content = tr.content_block();
    content.push(&["The reply."]);
    tr.open_call("[a …]");
    tr.open_call("[a full]");
    tr.finish_call("[a full]", "ok", false, Duration::from_secs(1), None);
    tr.open_call("[b]");
    tr.finish_call("[b]", "", false, Duration::from_secs(1), None);
    let mut content2 = tr.content_block();
    content2.push(&["Done."]);

    let mut a_block = vec!["[a full]".to_owned()];
    a_block.extend(classic("ok", false));
    let mut b_block = vec!["[b]".to_owned()];
    b_block.extend(classic("", false));
    let want = [
        "user:hello".to_owned(),
        "print:".to_owned(),
        format!("call:{}", dim("Thinking")),
        "settle".to_owned(),
        format!("print:{}", dim("◇ thought for <1s")),
        "print:".to_owned(),
        "print:The reply.".to_owned(),
        "print:".to_owned(),
        "call:[a …]".to_owned(),
        "call:[a full]".to_owned(),
        "settle".to_owned(),
        format!("print:{}", a_block.join("|")),
        "print:".to_owned(),
        "call:[b]".to_owned(),
        "settle".to_owned(),
        format!("print:{}", b_block.join("|")),
        "print:".to_owned(),
        "print:Done.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Interior blanks pass through
// once more content follows; trailing blanks are dropped.
#[test]
fn the_blank_latch_passes_interior_blanks_and_drops_trailing_ones() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.echo(&[
        "▌ hi".to_owned(),
        String::new(),
        "line-1".to_owned(),
        String::new(),
        String::new(),
        "line-2".to_owned(),
        String::new(),
        String::new(),
    ]);
    tr.user("next");

    let want = [
        "print:▌ hi||line-1|||line-2", // interior blanks intact, trailing dropped
        "print:",
        "user:next",
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Consecutive notices (and errors)
// group into one block; a different kind in between starts fresh; content re-opens after
// an async interleave.
#[test]
fn consecutive_notices_group_and_a_different_kind_starts_fresh() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.notice("AGENTS.md reloaded (2 files)");
    tr.notice("Skills reloaded (3 skill(s))");
    tr.error("⚠ MCP srv failed: boom");
    tr.notice("Context compacted");

    let mut content = tr.content_block();
    content.push(&["streaming…"]);
    tr.error("⚠ MCP other failed: late"); // async interleave
    content.push(&["more content"]); // same committer re-opens

    let want = [
        format!("print:{}", dim("AGENTS.md reloaded (2 files)")),
        format!("print:{}", dim("Skills reloaded (3 skill(s))")),
        "print:".to_owned(),
        format!("print:{}", red("⚠ MCP srv failed: boom")),
        "print:".to_owned(),
        format!("print:{}", dim("Context compacted")),
        "print:".to_owned(),
        "print:streaming…".to_owned(),
        "print:".to_owned(),
        format!("print:{}", red("⚠ MCP other failed: late")),
        "print:".to_owned(),
        "print:more content".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// The observer's openCall
// must not hijack the thinking widget: the call is remembered and raised at settle, in
// lifecycle order, into the same group (last label wins while queued).
#[test]
fn a_call_opening_during_thinking_is_raised_at_settle_in_lifecycle_order() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("do it");
    tr.open_thinking();
    tr.open_call("[write_file …]"); // observer fires mid-thought: queued
    tr.open_call("[shell …]"); // label change while queued: last wins
    tr.settle_thinking(Instant::now());
    tr.open_call("[shell cmd:ls]"); // the tool walk expands the raised widget
    tr.finish_call("[shell cmd:ls]", "ok", false, Duration::from_secs(1), None);
    let mut content = tr.content_block();
    content.push(&["Done."]);

    let want = [
        "user:do it".to_owned(),
        "print:".to_owned(),
        format!("call:{}", dim("Thinking")),
        format!("line:{}", dim("◇ thought <1s")),
        "detail:".to_owned(),
        "call:[shell …]".to_owned(), // the pending call raised at settle, same widget
        "call:[shell cmd:ls]".to_owned(),
        format!("line:{}", event_line("[shell cmd:ls]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", dim("◇ thought for <1s · ran 1 tool in 1s")),
        "print:".to_owned(),
        "print:Done.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// An openCall arriving
// while content is open defers until closeContent; the group settles at the content's
// first commit and the deferred call opens the NEXT group.
#[test]
fn a_call_opening_during_content_defers_until_the_content_closes() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("table then tool");
    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    let mut content = tr.open_content();
    content.push(&["intro line"]);
    tr.open_call("[shell …]"); // observer fires; the table is still buffered
    content.push(&["| a | b |", "| 1 |"]); // renderer flush: same block, no re-open
    tr.open_call("[shell cmd:pwd]"); // label refresh while deferred: last wins
    tr.close_content(); // content over → the widget raises NOW

    let want = [
        "user:table then tool".to_owned(),
        "print:".to_owned(),
        format!("call:{}", dim("Thinking")),
        format!("line:{}", dim("◇ thought <1s")),
        format!("call:{}", working()), // no pending call yet at settle time
        "detail:".to_owned(),
        "settle".to_owned(),
        format!("print:{}", dim("◇ thought for <1s")), // the group settles at content
        "print:".to_owned(),
        "print:intro line".to_owned(),
        "print:| a | b ||| 1 |".to_owned(), // committed into the SAME content block
        "print:".to_owned(),
        "call:[shell cmd:pwd]".to_owned(), // raised at closeContent: a new group
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// MarkContent runs on the
// stream side at the FIRST content byte, so an openCall arriving before openContent
// still defers.
#[test]
fn mark_content_at_the_first_byte_defers_a_call_that_beats_open_content() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.begin_round();
    tr.mark_content(); // stream side: first content byte
    tr.open_call("[shell …]"); // observer, before openContent ran: must defer
    let mut content = tr.open_content();
    content.push(&["the text"]);
    tr.close_content();

    let want = [
        "print:the text", // first block: no separator
        "print:",
        "call:[shell …]",
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A round that died
// mid-stream leaks its guards; beginRound clears them so the next round's widget is not
// silently deferred forever.
#[test]
fn begin_round_clears_the_guards_a_dead_round_leaked() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.mark_content(); // round 1 died after content started
    tr.begin_round(); // round 2 (retry) begins
    tr.open_call("[shell …]");

    assert_eq!(rec.joined(), "call:[shell …]");
}

// CloseContent with no
// deferred call is a no-op; openCall after the close raises immediately.
#[test]
fn close_content_with_no_deferred_call_is_a_no_op() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    let mut content = tr.open_content();
    content.push(&["reply"]);
    tr.close_content();
    tr.open_call("[shell …]");

    let want = ["print:reply", "print:", "call:[shell …]"];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A widget dropped
// before any event settled leaves its separator with nothing under it; the next block
// reuses that orphan instead of stacking a second blank.
#[test]
fn the_next_block_reuses_an_orphaned_widgets_separator() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("x");
    tr.open_call("[shell …]"); // separator paid, widget raised
    tr.reset_turn(); // turn died; sink.done dropped the widget
    tr.notice("Interrupted.");
    tr.user("next"); // a normal turn afterwards pays its own separator again

    let want = [
        "user:x".to_owned(),
        "print:".to_owned(),
        "call:[shell …]".to_owned(),
        format!("print:{}", dim("Interrupted.")), // no extra separator
        "print:".to_owned(),
        "user:next".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A group with recorded
// events still settles when the turn dies: the partial summary is its trace (the widget
// itself was already dropped; the summary commits as plain lines).
#[test]
fn reset_turn_settles_a_group_with_recorded_events() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("x");
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.open_call("[b]");
    tr.finish_call("[b]", "ok", false, Duration::from_secs(1), None);
    tr.reset_turn(); // interrupted before any content boundary
    tr.notice("Interrupted.");

    let want = [
        "user:x".to_owned(),
        "print:".to_owned(),
        "call:[a]".to_owned(),
        format!("line:{}", event_line("[a]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "call:[b]".to_owned(),
        format!("line:{}", event_line("[b]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:2 tools".to_owned(),
        "settle".to_owned(),
        format!("print:{}", dim("◇ ran 2 tools in 2s")),
        "print:".to_owned(),
        format!("print:{}", dim("Interrupted.")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// An async error
// interleaving between the raise and the settle forces the summary to re-open the block
// — it never glues to the stranger.
#[test]
fn a_settle_after_an_interleaved_error_reopens_its_block() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.open_call("[shell …]");
    tr.error("⚠ MCP srv failed: boom"); // async reporter mid-execution
    tr.finish_call("[shell cmd:ls]", "ok", false, Duration::from_secs(1), None);
    let mut content = tr.content_block();
    content.push(&["Done."]);

    let mut classic_block = vec!["[shell cmd:ls]".to_owned()];
    classic_block.extend(classic("ok", false));
    let want = [
        "call:[shell …]".to_owned(),
        "print:".to_owned(),
        format!("print:{}", red("⚠ MCP srv failed: boom")),
        format!("line:{}", event_line("[shell cmd:ls]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "print:".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")),
        "print:".to_owned(),
        "print:Done.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A mid-turn injected user
// message (steering) is a stronger boundary than content: the running group settles
// first, the ▌ block lands, and the next round's activity opens a fresh group.
#[test]
fn an_injected_user_message_settles_the_open_group_first() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.user("also check the tests"); // steering injection at the round boundary
    tr.open_call("[b]");

    let mut classic_block = vec!["[a]".to_owned()];
    classic_block.extend(classic("ok", false));
    let want = [
        "call:[a]".to_owned(),
        format!("line:{}", event_line("[a]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")),
        "print:".to_owned(),
        "user:also check the tests".to_owned(),
        "print:".to_owned(),
        "call:[b]".to_owned(), // fresh group, own separator
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// An interactive tool's outcome lands as
// the "?" record block, outside any activity group.
#[test]
fn an_interactive_tools_outcome_is_its_own_record_block() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("pick");
    tr.ask_record("Auth: JWT\nLib: chi", false);
    tr.ask_record("", false);

    let want = [
        "user:pick".to_owned(),
        "print:".to_owned(),
        format!("print:{}|{}", dim("? Auth: JWT"), dim("  Lib: chi")),
        "print:".to_owned(),
        format!("print:{}", dim("? (no answer)")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// PauseForInput relabels the live
// widget and freezes its clock; resume restores the group's label. Without a widget both
// are no-ops.
#[test]
fn pause_for_input_relabels_the_widget_and_freezes_its_clock() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.pause_for_input("waiting for your input"); // no widget: nothing
    tr.resume_from_input();

    tr.open_call("[edit_file path:x]");
    tr.pause_for_input("waiting for approval");
    tr.resume_from_input();

    let want = [
        "call:[edit_file path:x]".to_owned(),
        format!("call:{}", dim("⏸ waiting for approval")),
        "pause".to_owned(),
        "resume".to_owned(),
        "call:[edit_file path:x]".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A provider error
// carries its multi-line JSON body in ONE string; the transcript expands embedded
// newlines so the blank latch works at line granularity, with trailing newlines latched
// away.
#[test]
fn embedded_newlines_are_split_so_the_blank_latch_works_per_line() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.error("Error: 400 Bad Request {\n  \"message\": \"bad\",\n  \"code\": \"x\"\n}\n");
    tr.user("next");

    let styled = red("Error: 400 Bad Request {\n  \"message\": \"bad\",\n  \"code\": \"x\"\n}\n");
    let rows: Vec<&str> = styled
        .strip_suffix('\n')
        .unwrap_or(&styled)
        .split('\n')
        .collect();
    let want = [
        format!("print:{}", rows.join("|")),
        "print:".to_owned(),
        "user:next".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// An expanded call
// (PresentExpanded) is a group boundary: the running group settles first, the showcase
// takes its own widget, and the result expands into the colored diff block under a
// ±count header. Whatever follows opens a fresh group.
#[test]
fn a_showcase_settles_the_group_and_expands_its_diff() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("edit it");
    tr.open_call("[read_file path:a]");
    tr.finish_call(
        "[read_file path:a]",
        "ok",
        false,
        Duration::from_secs(1),
        None,
    );
    let art = Artifact {
        kind: ArtifactKind::Diff,
        title: "a".to_owned(),
        lines: vec![
            "@@ -1,3 +1,3 @@".to_owned(),
            " one".to_owned(),
            "-two".to_owned(),
            "+2".to_owned(),
            " three".to_owned(),
        ],
    };
    tr.open_showcase("[edit_file path:a]");
    tr.settle_showcase(
        "[edit_file path:a]",
        Some(&art),
        "1 replacement(s) in a",
        false,
    );
    tr.open_call("[read_file path:b]");

    let mut classic_block = vec!["[read_file path:a]".to_owned()];
    classic_block.extend(classic("ok", false));
    let mut diff_block = vec![format!("[edit_file path:a]{}", dim("  +1 -1"))];
    diff_block.extend(render_diff("a", &art.lines.join("\n"), 30, 80, true, true));
    let want = [
        "user:edit it".to_owned(),
        "print:".to_owned(),
        "call:[read_file path:a]".to_owned(),
        format!("line:{}", event_line("[read_file path:a]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")), // the group settles first
        "print:".to_owned(),
        "call:[edit_file path:a]".to_owned(), // showcase widget: own block
        "settle".to_owned(),
        format!("print:{}", diff_block.join("|")),
        "print:".to_owned(),
        "call:[read_file path:b]".to_owned(), // a fresh group follows
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// The diff budget follows the live
// screen height (floored at diffMinRows=24): rows beyond it collapse into the
// "… +N more lines" tail.
#[test]
fn the_diff_budget_follows_the_screen_height() {
    let mut lines = vec!["@@ -0,0 +1,40 @@".to_owned()];
    for i in 0..40 {
        lines.push(format!("+row-{i}"));
    }
    let rec = Rec::default(); // Height() = 30 → budget 30: 29 rows + tail
    let tr = transcript(&rec);
    tr.open_showcase("[write_file path:big]");
    tr.settle_showcase(
        "[write_file path:big]",
        Some(&Artifact {
            kind: ArtifactKind::Diff,
            title: String::new(),
            lines,
        }),
        "ok",
        false,
    );

    let out = rec.joined();
    assert!(
        out.contains("… +11 more lines"),
        "missing truncation tail:\n{out}"
    );
    assert!(
        out.contains("row-28") && !out.contains("row-29"),
        "budget must cut after row 28:\n{out}"
    );
    assert!(
        !out.contains("@@"),
        "hunk headers must translate into line numbers, not render:\n{out}"
    );
}

// A showcase without an
// artifact (declines, errors, tools with nothing to show) falls back to the classic
// header + result form.
#[test]
fn a_showcase_without_an_artifact_falls_back_to_the_classic_form() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_showcase("[edit_file path:x]");
    tr.settle_showcase(
        "[edit_file path:x]",
        None,
        "The user declined this call.",
        true,
    );

    let mut classic_block = vec!["[edit_file path:x]".to_owned()];
    classic_block.extend(classic("The user declined this call.", true));
    let want = [
        "call:[edit_file path:x]".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

/// A half-block picture of `rows` over `caption`.
fn picture(rows: &[&str], caption: &str) -> ImageBlock {
    let rows = rows.iter().map(|&r| r.to_owned()).collect();
    ImageBlock::half(rows, dim(caption))
}

/// A picture the terminal draws is handed over before the block that shows it.
#[test]
fn a_picture_is_registered_before_its_block_is_printed() {
    use crate::app::graphics::Graphics;
    let rec = Rec::default();
    let tr = transcript(&rec);
    let (block, sent) = crate::ui::picture::draw(
        crate::ui::testutil::WIDE_PNG,
        72,
        14,
        "cap".to_owned(),
        Graphics::Kitty,
    )
    .expect("the fixture decodes");
    tr.image(block, sent);
    let events = rec.0.events();
    assert!(
        matches!(
            events.as_slice(),
            [UiEvent::Image { cols: 72, rows: 9 }, UiEvent::Print(rows)] if rows.len() == 10
        ),
        "{events:?}"
    );
}

// An image block is the half-block
// rows plus a dim caption in ONE block, paying one separator like every other block.
#[test]
fn an_image_block_is_rows_plus_caption_for_one_separator() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    let mut content = tr.content_block();
    content.push(&["Here you go."]);
    tr.close_content();
    tr.image(picture(&["ROW1", "ROW2"], "🖼 saved: /x/y.png"), None);

    let want = [
        "print:Here you go.".to_owned(),
        "print:".to_owned(),
        // One block, uniform two-space indent.
        format!("print:  ROW1|  ROW2|  {}", dim("🖼 saved: /x/y.png")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// An image-generation widget
// (raised via the composing observer) morphs INTO the image block: the separator was paid at
// the raise, so the image pays no second one.
#[test]
fn an_image_morphs_into_its_generation_widget_paying_no_second_separator() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("draw");
    tr.open_call("[image_generation …]");
    tr.image(picture(&["ROW"], "🖼 saved: /p.png"), None);

    let want = [
        "user:draw".to_owned(),
        "print:".to_owned(),
        "call:[image_generation …]".to_owned(),
        "settle".to_owned(),
        format!("print:  ROW|  {}", dim("🖼 saved: /p.png")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Progressive frames
// arriving over a group with recorded activity settle the group FIRST (frames replace the
// widget body wholesale), and the image then morphs a fresh, dedicated widget.
#[test]
fn progressive_frames_settle_recorded_activity_before_morphing() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("draw with tools");
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.image_widget(); // the first partial frame arrives
    tr.image(picture(&["ROW"], "🖼 saved: /p.png"), None);

    let mut classic_block = vec!["[a]".to_owned()];
    classic_block.extend(classic("ok", false));
    let want = [
        "user:draw with tools".to_owned(),
        "print:".to_owned(),
        "call:[a]".to_owned(),
        format!("line:{}", event_line("[a]", "ok", false, "")),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", classic_block.join("|")), // the lone call settles classic
        "print:".to_owned(),
        "call:image".to_owned(), // a fresh widget hosts the frames
        "settle".to_owned(),
        // …and the image morphs it
        format!("print:  ROW|  {}", dim("🖼 saved: /p.png")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

/// New (no Go twin — Go's `imageWidget` deferral is only covered end to end): while a content
/// block streams, the image widget defers exactly like a composing tool call and rises when the
/// block closes, keeping an already-pending call ahead of it.
#[test]
fn image_widget_defers_behind_streaming_content() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    let mut content = tr.open_content();
    content.push(&["thinking out loud"]);
    tr.image_widget(); // deferred: content owns the slot
    assert_eq!(rec.joined(), "print:thinking out loud");
    tr.close_content();

    let want = [
        "print:thinking out loud".to_owned(),
        "print:".to_owned(),
        "call:image".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

/// New (no Go twin — Go's compaction rode the status row's busy segment, X-74): a compaction's summary pass
/// runs under the lifecycle widget, raised with the group's one separator and dropped without a summary, and
/// the outcome reuses that separator — it lands where the widget was, never a second blank above it.
#[test]
fn a_raised_widget_closes_into_the_outcome_with_one_separator() {
    let rec = Rec::default();
    let tr = transcript(&rec);

    tr.user("/compact");
    tr.raise_widget("Compacting context…");
    tr.close_widget();
    tr.notice("Context compacted → ≈27 / 128k (0%)");
    tr.close_widget(); // nothing up: a no-op, no second close

    let want = [
        "user:/compact".to_owned(),
        "print:".to_owned(),
        format!("call:{}", dim("Compacting context…")),
        "settle".to_owned(),
        format!("print:{}", dim("Context compacted → ≈27 / 128k (0%)")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// The PLAIN wrapper the user block and
// composer echo use: CJK runes are width 2, a wide rune never splits across the
// boundary, embedded behavior is pure hard wrap.
#[test]
fn wrap_by_width_hard_wraps_by_display_width_without_splitting_wide_runes() {
    let tests: [(&str, &str, usize, &[&str]); 6] = [
        ("empty", "", 10, &[""]),
        ("fits", "hello", 10, &["hello"]),
        ("exact", "hello", 5, &["hello"]),
        ("hardwrap", "abcdefg", 3, &["abc", "def", "g"]),
        ("cjk", "你好吗", 3, &["你", "好", "吗"]),
        ("cjk-mixed", "a你b", 3, &["a你", "b"]),
    ];
    for (name, input, width, want) in tests {
        assert_eq!(
            crate::text::ansi::wrap_by_width(input, width),
            want,
            "{name}"
        );
    }
}

// --- the error block ---------------------------------------------------------

// `error_block` renders headline + tool-result-idiom detail rows in ONE block (one separator), and
// groups with adjacent error output like `error()`.
#[test]
fn an_error_block_is_one_block_that_groups_with_adjacent_errors() {
    let rec = Rec::default();
    let tr = Transcript::new(rec.ui(), None);

    tr.user("hi");
    tr.error_block(
        "Rate limited (429)",
        &["Rate limit reached".to_owned(), "second row".to_owned()],
    );
    tr.error_block("Provider server error (500)", &[]); // consecutive: same block

    let want = [
        "user:hi".to_owned(),
        "print:".to_owned(), // one separator opens the error block
        format!(
            "print:{}",
            [
                red("✗ Rate limited (429)"),
                dim("  ⎿ Rate limit reached"),
                dim("    second row"),
            ]
            .join("|")
        ),
        format!("print:{}", red("✗ Provider server error (500)")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Overlong detail rows pre-wrap under the hanging indent (width 80 → wrap at 75), so region-level
// wrapping never restarts a continuation row at column zero.
#[test]
fn error_block_detail_rows_pre_wrap_under_the_hanging_indent() {
    let rec = Rec::default();
    let tr = Transcript::new(rec.ui(), None);
    tr.user("hi");
    let long = "x".repeat(100);
    tr.error_block("Rate limited (429)", std::slice::from_ref(&long));

    let want = [
        "user:hi".to_owned(),
        "print:".to_owned(),
        format!(
            "print:{}",
            [
                red("✗ Rate limited (429)"),
                dim(&format!("  ⎿ {}", &long[..75])),
                dim(&format!("    {}", &long[75..])),
            ]
            .join("|")
        ),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// Detail entries carrying embedded newlines are split and indented per row (blank rows dropped).
#[test]
fn error_block_detail_entries_split_on_embedded_newlines() {
    let rec = Rec::default();
    let tr = Transcript::new(rec.ui(), None);
    tr.user("hi");
    tr.error_block("Request failed", &["line one\nline two\n\n".to_owned()]);

    let want = [
        "user:hi".to_owned(),
        "print:".to_owned(),
        format!(
            "print:{}",
            [
                red("✗ Request failed"),
                dim("  ⎿ line one"),
                dim("    line two"),
            ]
            .join("|")
        ),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// --- the notify digest -------------------------------------------------------

// The notify digest: markdown stripping, blank skipping, the "Response ready" fallback, and the
// 60-rune CJK-safe cap + '…' (61 runes total).
#[test]
fn the_notify_digest_strips_markdown_and_caps_at_sixty_runes() {
    let cases = [
        (
            "heading stripped",
            "## The fix\n\ndetails follow",
            "The fix",
        ),
        (
            "list and bold",
            "- **Done**: `main.rs` updated",
            "Done: main.rs updated",
        ),
        ("leading blanks", "\n\n\nplain answer", "plain answer"),
        ("empty reply", "", "Response ready"),
        ("whitespace only", "  \n\t\n", "Response ready"),
        ("quote block", "> quoted insight", "quoted insight"),
    ];
    for (name, input, want) in cases {
        assert_eq!(notify_digest(input), want, "{name}");
    }

    let long = "很长的回复".repeat(20);
    let got = notify_digest(&long);
    let runes: Vec<char> = got.chars().collect();
    assert_eq!(runes.len(), 61, "long digest = {got:?}");
    assert_eq!(runes[60], '…');
}

// ---- a call that is a background job now (`ArtifactKind::Job`) ----

/// The artifact a yielded `shell` call posts: the job it became, the window, its output so far.
fn yielded(id: &str, after_secs: u64, output: &[&str]) -> Artifact {
    Artifact {
        kind: ArtifactKind::Job {
            yielded_after: Some(Duration::from_secs(after_secs)),
        },
        title: id.to_owned(),
        lines: output.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// The artifact a `background: true` call posts: the job, no window, no rows.
fn backgrounded(id: &str) -> Artifact {
    Artifact {
        kind: ArtifactKind::Job {
            yielded_after: None,
        },
        title: id.to_owned(),
        lines: Vec::new(),
    }
}

/// What the model was told by a yielded call — never what the user sees.
const YIELD_TEXT: &str = "Still running after 20s as background job b3 (pid 4242). Output so far:\ncompiling…\nA notice with its exit status and output arrives when it finishes; do not poll (`tail -n 50 /tmp/b3.log` only if you need progress).";

// Go: chat/approval.go:84-89 — note lines join with " · "; diffs, jobs and empties render nothing (moved
// here from `repl::turn::approval` with the note's reader, 2026-09-22).
#[test]
fn test_artifact_note() {
    use crate::repl::render::group::artifact_note;
    let note = Artifact {
        kind: ArtifactKind::Note,
        title: "note".to_owned(),
        lines: vec!["3 rounds".to_owned(), "1.2k tokens".to_owned()],
    };
    assert_eq!(artifact_note(Some(&note)), "3 rounds · 1.2k tokens");
    let diff = Artifact {
        kind: ArtifactKind::Diff,
        title: "a.txt".to_owned(),
        lines: vec!["+x".to_owned()],
    };
    assert_eq!(artifact_note(Some(&diff)), "");
    let empty = Artifact {
        kind: ArtifactKind::Note,
        title: String::new(),
        lines: Vec::new(),
    };
    assert_eq!(artifact_note(Some(&empty)), "");
    assert_eq!(artifact_note(None), "");
    assert_eq!(artifact_note(Some(&yielded("b3", 20, &["x"]))), "");
}

// A lone call that yielded keeps the classic block, with the receipt where the result's first row would
// be — `⎿ still running after 20s → background job b3` — and the output it had so far under it, dim and
// folded like any result. The receipt written for the model never reaches the screen.
#[test]
fn a_lone_yielded_call_shows_its_receipt_over_the_output_so_far() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.user("test it");
    tr.open_call("[shell cargo test --test session resume]");
    let art = yielded("b3", 20, &["compiling…", "one", "two", "three", "four"]);
    tr.finish_call(
        "[shell cargo test --test session resume]",
        YIELD_TEXT,
        false,
        Duration::from_secs(20),
        Some(&art),
    );
    let mut content = tr.content_block();
    content.push(&["Started."]);

    let receipt = "still running after 20s → background job b3";
    let block = [
        "[shell cargo test --test session resume]".to_owned(),
        dim(&format!("  ⎿ {receipt}")),
        dim("    compiling…"),
        dim("    one"),
        dim("    … +3 lines"),
    ];
    let want = [
        "user:test it".to_owned(),
        "print:".to_owned(),
        "call:[shell cargo test --test session resume]".to_owned(),
        // The event row's snippet is the receipt too, not the first line of the model's text.
        format!(
            "line:{}",
            event_line(
                "[shell cargo test --test session resume]",
                receipt,
                false,
                ""
            )
        ),
        format!("call:{}", working()),
        "detail:1 tool".to_owned(),
        "settle".to_owned(),
        format!("print:{}", block.join("|")),
        "print:".to_owned(),
        "print:Started.".to_owned(),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
    assert!(
        !rec.joined().contains("pid 4242"),
        "the model's receipt leaked"
    );

    // No output yet: the receipt row stands alone.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[shell sleep 60]");
    tr.finish_call(
        "[shell sleep 60]",
        "Still running after 20s as background job b4 (pid 1). No output so far.\nA notice…",
        false,
        Duration::from_secs(20),
        Some(&yielded("b4", 20, &[])),
    );
    tr.reset_turn();
    let block = [
        "[shell sleep 60]".to_owned(),
        dim("  ⎿ still running after 20s → background job b4"),
    ];
    assert!(
        rec.joined()
            .ends_with(&format!("print:{}", block.join("|"))),
        "{}",
        rec.joined()
    );
}

// A `background: true` start keeps its own receipt (the result text IS the receipt) — the job artifact
// counts it in the summary, nothing else.
#[test]
fn a_backgrounded_call_keeps_the_classic_result_block() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[shell (background) make test]");
    let receipt = "Started background job b1 (pid 7). Output: /tmp/b1.log\nA notice…";
    tr.finish_call(
        "[shell (background) make test]",
        receipt,
        false,
        Duration::from_millis(3),
        Some(&backgrounded("b1")),
    );
    tr.reset_turn();
    let mut block = vec!["[shell (background) make test]".to_owned()];
    block.extend(classic(receipt, false));
    assert!(
        rec.joined()
            .ends_with(&format!("print:{}", block.join("|"))),
        "{}",
        rec.joined()
    );
}

// The group summary names the jobs its calls started: one by id, more by count — after the clock, which
// counts a yielded call up to its yield only, and before the red failure count. A `background: true`
// start is a job too.
#[test]
fn the_group_summary_counts_the_jobs_its_calls_started() {
    // One job: `· job b3 started`.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_millis(400), None);
    tr.open_call("[b]");
    tr.finish_call("[b]", "ok", false, Duration::from_millis(400), None);
    tr.open_call("[shell cargo test]");
    tr.finish_call(
        "[shell cargo test]",
        YIELD_TEXT,
        false,
        Duration::from_secs(20),
        Some(&yielded("b3", 20, &["compiling…"])),
    );
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "print:{}",
            dim("◇ ran 3 tools in 20s · job b3 started")
        )),
        "{}",
        rec.joined()
    );

    // Three jobs, one of them backgrounded: `· 3 jobs started`; a failure still breaks out after it.
    let rec = Rec::default();
    let tr = transcript(&rec);
    for (i, id) in ["b1", "b2"].iter().enumerate() {
        let header = format!("[shell job {i}]");
        tr.open_call(&header);
        tr.finish_call(
            &header,
            YIELD_TEXT,
            false,
            Duration::from_secs(8),
            Some(&yielded(id, 8, &[])),
        );
    }
    tr.open_call("[shell (background) serve]");
    tr.finish_call(
        "[shell (background) serve]",
        "Started background job b3 (pid 9). Output: /tmp/b3.log",
        false,
        Duration::from_secs(1),
        Some(&backgrounded("b3")),
    );
    tr.open_call("[shell false]");
    tr.finish_call(
        "[shell false]",
        "\n[exit code 1]",
        true,
        Duration::from_secs(1),
        None,
    );
    tr.open_call("[read_file x]");
    tr.finish_call("[read_file x]", "ok", false, Duration::from_secs(2), None);
    tr.reset_turn();
    let summary = format!(
        "{}{}",
        dim("◇ ran 5 tools in 20s · 3 jobs started"),
        red(" · 1 failed")
    );
    let tail = format!(
        "print:{summary}|{}",
        fail_line("[shell false]", "\n[exit code 1]")
    );
    assert!(rec.joined().ends_with(&tail), "{}", rec.joined());

    // With thinking ahead of the calls, the thought clock leads as always.
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.open_thinking();
    tr.settle_thinking(Instant::now());
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::ZERO, None);
    tr.open_call("[b]");
    tr.finish_call("[b]", "ok", false, Duration::ZERO, None);
    tr.open_call("[shell cargo test]");
    tr.finish_call(
        "[shell cargo test]",
        YIELD_TEXT,
        false,
        Duration::from_secs(20),
        Some(&yielded("b3", 20, &[])),
    );
    tr.reset_turn();
    assert!(
        rec.joined().ends_with(&format!(
            "print:{}",
            dim("◇ thought for <1s · ran 3 tools in 20s · job b3 started")
        )),
        "{}",
        rec.joined()
    );
}

// Verbose mode settles after every event, so a yielded call among others still lands as its own classic
// block with the receipt row — never as a summary segment.
#[test]
fn verbose_mode_gives_a_yielded_call_its_classic_receipt_block() {
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.set_verbose(Some(Box::new(|| true)));
    tr.open_call("[a]");
    tr.finish_call("[a]", "ok", false, Duration::from_secs(1), None);
    tr.open_call("[shell cargo test]");
    tr.finish_call(
        "[shell cargo test]",
        YIELD_TEXT,
        false,
        Duration::from_secs(20),
        Some(&yielded("b3", 20, &["compiling…"])),
    );
    let mut a_block = vec!["[a]".to_owned()];
    a_block.extend(classic("ok", false));
    let yield_block = [
        "[shell cargo test]".to_owned(),
        dim("  ⎿ still running after 20s → background job b3"),
        dim("    compiling…"),
    ];
    let want = [
        "call:[a]".to_owned(),
        "settle".to_owned(),
        format!("print:{}", a_block.join("|")),
        "print:".to_owned(),
        "call:[shell cargo test]".to_owned(),
        "settle".to_owned(),
        format!("print:{}", yield_block.join("|")),
    ];
    assert_eq!(rec.joined(), want.join("\n"));
}

// A LAID block through the latch (tui-plan S7a): a reply whose code block ends in blank source
// lines. On the row path those indent-only rows were blanks the latch dropped at the block's end;
// as one laid-out block they are content to the latch, so the block itself must not carry them —
// else the reply ends in a blank-looking row and the next block's separator makes it two.
#[test]
fn a_laid_out_block_through_the_latch_carries_no_trailing_blank() {
    use crate::markdown::{CodeTheme, RenderOptions, Writer};
    use crate::repl::render::uisink::UiMdSink;

    let rec = Rec::default();
    let tr = transcript(&rec);
    let mut content = tr.content_block();
    let sink = UiMdSink::new(Box::new(move |blocks| content.push(&blocks)));
    let mut w = Writer::new(
        Box::new(sink.clone()),
        RenderOptions {
            color: false,
            code_theme: CodeTheme::Monokai,
            hide_link_urls: false,
        },
    );
    w.write(b"```\nx\n\n\n```\n");
    w.flush();
    sink.flush();
    tr.notice("next");

    let want = ["print:  x", "print:", &format!("print:{}", dim("next"))];
    assert_eq!(rec.joined(), want.join("\n"));
}

// X-107: the submit path hands the host's element name to the block, and picks the FULL text when
// that text is one such element — a long `hc send` paste whose bounded display lost `</hc>` still
// gets its tab — and the bounded display, with no name, for anything else.
#[test]
fn a_submitted_host_element_reaches_the_block_with_its_name_and_its_full_text() {
    use crate::ui::facade::Input;
    let rec = Rec::default();
    let tr = transcript(&rec);
    tr.set_claimed_element(Some("hc"));
    let body: Vec<String> = (1..=25).map(|n| format!("line {n}")).collect();
    let full = format!("<hc from=\"worker-2\">{}</hc>", body.join("\n"));
    let bounded = format!(
        "{}\n… +5 more lines",
        full.lines().take(20).collect::<Vec<_>>().join("\n")
    );
    tr.user_input(&Input {
        text: full.clone(),
        display: bounded,
        ..Input::default()
    });
    tr.user_input(&Input {
        text: "<foo>x</foo>".to_owned(),
        display: "<foo>x</foo>".to_owned(),
        ..Input::default()
    });
    let blocks: Vec<String> = rec
        .0
        .events()
        .into_iter()
        .filter_map(|e| match e {
            UiEvent::UserBlock(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(blocks, [full, "<foo>x</foo>".to_owned()]);
    assert_eq!(rec.0.user_block_claims(), [Some("hc".to_owned()), None]);
}
