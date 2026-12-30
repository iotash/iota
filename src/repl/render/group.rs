//! The activity-group state machine (chat/transcript.go:75-719): the run of thinking
//! segments and tool calls between two content boundaries shares ONE lifecycle widget —
//! completed events scroll through its body — and settles into a single summary line.
//! Degenerate groups keep the classic forms (a lone tool call = header + result lines,
//! thinking only = the `"◇ thought for Ns"` marker), which is also exactly what verbose
//! mode produces by settling after every event. Failed calls always break out as their
//! own red rows — aggregation never swallows an error.
//!
//! A background job's end is an event of the group that is running when its notice arrives: it scrolls
//! through the widget like a call's return and the summary counts it (`· job b1 finished`, `· 3 jobs
//! finished`); a group with nothing else settles into the job's own line. A failed job is red and breaks
//! out like a failed call.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::text::{elapsed, tokens};
use crate::tool::{Artifact, ArtifactKind};

use crate::repl::render::diff::DiffRows;
use crate::repl::render::styles::{dim, red, truncate_runes};
use crate::repl::render::transcript::{BlockKind, Inner, Transcript};
use crate::shell::jobs::{JobEnd, JobOutcome};
use crate::text::go_duration;
use crate::ui::facade::{Block, Layout, Picture};
use crate::ui::render::label::paint_label;

/// Aggregation state for one activity group (transcript.go `activityGroup`). The group
/// owns the lifecycle widget for its whole lifetime; a content boundary (or
/// `reset_turn`) settles it. A group that recorded no events yet (a composing call whose
/// text spills) survives content — collapsing it would erase a call still in flight.
#[derive(Default)]
pub struct ActivityGroup {
    /// Widget raised (the group's separator is paid).
    pub up: bool,
    /// A thinking segment owns the widget label.
    pub thinking_up: bool,
    /// Current widget header (restored after a pause).
    pub label: String,
    /// Clock frozen while the user is consulted.
    pub paused: bool,
    /// Settled thinking segments (a count — a segment can measure 0ns).
    pub thinks: u32,
    /// Σ settled thinking segments.
    pub think_dur: Duration,
    /// Σ reasoning tokens (meter estimate, live detail).
    pub think_tokens: u64,
    /// Completed tool calls.
    pub tools: u32,
    /// Failed tool calls.
    pub fails: u32,
    /// Σ tool execution time (human waits excluded).
    pub tools_dur: Duration,
    /// The lone call's classic form, valid while `tools == 1`.
    pub first_header: String,
    /// The lone call's result.
    pub first_result: String,
    /// Whether the lone call failed.
    pub first_err: bool,
    /// The lone call's user-only trailing detail.
    pub first_note: String,
    /// The lone call's job, when it became one (`ArtifactKind::Job`): the classic block's receipt row.
    pub first_job: Option<Artifact>,
    /// Red breakout rows appended under the summary.
    pub fail_lines: Vec<String>,
    /// The jobs the group's calls started — yielded or `background: true` — by id, for the summary's
    /// `job b3 started` / `3 jobs started` segment.
    pub jobs: Vec<String>,
    /// The background jobs whose end landed in the group, in arrival order.
    pub ends: Vec<JobEnd>,
}

impl ActivityGroup {
    /// Whether anything settled into the group — the guard between "a group worth
    /// summarizing" and "a raised widget still composing".
    pub fn has_events(&self) -> bool {
        self.tools > 0 || self.thinks > 0 || !self.ends.is_empty()
    }
}

/// Raises the group's lifecycle widget (paying the group's one separator) or relabels it
/// in place — the clock keeps running (transcript.go `ensureWidgetLocked`).
pub(crate) fn ensure_widget(inner: &mut Inner, label: &str) {
    if !inner.grp.up {
        inner.grp.up = true;
        inner.begin(BlockKind::Activity);
    }
    label.clone_into(&mut inner.grp.label);
    inner.u.call_preview(label);
}

/// Folds the group into its settled scrollback form and resets it (transcript.go
/// `settleGroupLocked`). Groups without recorded events keep their widget; a group whose
/// widget was already dropped (turn teardown) commits its summary as plain lines.
pub(crate) fn settle_group(inner: &mut Inner) {
    if !inner.grp.has_events() {
        return;
    }
    let lines = group_lines(&inner.grp);
    let was_up = inner.grp.up;
    inner.grp = ActivityGroup::default();
    if inner.last != BlockKind::Activity {
        // An async block interleaved since the raise: re-open so the summary doesn't
        // glue to the stranger.
        inner.begin(BlockKind::Activity);
    }
    if was_up {
        inner.u.close_preview();
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    inner.push_lines(&refs);
}

/// Raises a tool call deferred while the thinking widget or a streaming content block
/// owned the slot, in lifecycle order (transcript.go `raisePendingLocked`). A no-op while
/// the other guard is still up.
pub(crate) fn raise_pending(inner: &mut Inner) {
    if inner.pending_call.is_empty() || inner.grp.thinking_up || inner.content_open {
        return;
    }
    let label = std::mem::take(&mut inner.pending_call);
    ensure_widget(inner, &label);
}

/// The group's settled form (transcript.go `groupLinesLocked`):
///
/// - thinking only        → `"◇ thought for 15s"` (the classic marker)
/// - job ends only        → [`jobs_alone`]: one job's own line, or `◇ 3 jobs finished`
/// - a lone unthought call → the classic header + result lines (a yielded call: its receipt row over
///   the output it had so far)
/// - anything else        → one summary line — with the jobs its calls started, `job b3 started` or
///   `3 jobs started`, and the jobs that ended in it ([`job_segments`]) — + red breakout rows per
///   failure, a failed job's among them
///
/// The summary's clock counts a yielded call up to its yield only, and the line never changes once it
/// is down: it says what the group did, never what is still running.
fn group_lines(g: &ActivityGroup) -> Vec<String> {
    if g.tools == 0 && g.thinks == 0 {
        return jobs_alone(&g.ends);
    }
    if g.tools == 0 && g.ends.is_empty() {
        return vec![dim(&format!("◇ thought for {}", elapsed(g.think_dur)))];
    }
    if g.tools == 1 && g.thinks == 0 && g.ends.is_empty() {
        // The classic block keeps the note too: a lone call that folds away would
        // otherwise be the one case where a call's note is visible while it runs and
        // gone once it finishes.
        let mut head = g.first_header.clone();
        if !g.first_note.is_empty() {
            head.push_str(&dim(&format!(" · {}", g.first_note)));
        }
        let mut lines = vec![head];
        lines.extend(classic_rows(
            &g.first_result,
            g.first_err,
            g.first_job.as_ref(),
        ));
        return lines;
    }
    let mut parts = Vec::new();
    if g.thinks > 0 {
        parts.push(format!("thought for {}", elapsed(g.think_dur)));
    }
    if g.tools > 0 {
        parts.push(format!(
            "ran {} {} in {}",
            g.tools,
            plural_tools(g.tools),
            elapsed(g.tools_dur)
        ));
    }
    match g.jobs.as_slice() {
        [] => {}
        [id] => parts.push(format!("job {id} started")),
        many => parts.push(format!("{} jobs started", many.len())),
    }
    let (ended, ended_failed) = job_segments(&g.ends);
    let mut line = dim(&format!("◇ {}{ended}", parts.join(" · ")));
    if g.fails > 0 {
        line.push_str(&red(&format!(" · {} failed", g.fails)));
    }
    if !ended_failed.is_empty() {
        line.push_str(&red(&ended_failed));
    }
    let mut lines = vec![line];
    lines.extend(g.fail_lines.iter().cloned());
    lines
}

/// `job b1 · exit 0 after 42s · make test`: the job, its [`crate::shell::jobs::job_status`] verdict and
/// the command's header label.
fn job_line(end: &JobEnd) -> String {
    if end.command.is_empty() {
        format!("job {} · {}", end.id, end.status)
    } else {
        format!("job {} · {} · {}", end.id, end.status, end.command)
    }
}

/// A job's end as a row in the widget's body: `✓ job b1 · …` dim — a kill too, the user's own doing —
/// or `✗ job b2 · …` red, the same row a failure breaks out as under the summary.
fn job_event_row(end: &JobEnd) -> String {
    match end.outcome {
        JobOutcome::Failed => job_fail_row(end),
        JobOutcome::Ok | JobOutcome::Killed => dim(&format!("✓ {}", job_line(end))),
    }
}

/// A failed job's red breakout row: `✗ job b2 · exit 1 after 42s · make test`.
fn job_fail_row(end: &JobEnd) -> String {
    red(&format!("✗ {}", job_line(end)))
}

/// The settled form of a group that holds nothing but job ends — one job is its own line (`◇ job b1 ·
/// exit 0 after 42s · make test`, a failed one only its red `✗` row); more are counted (`◇ 3 jobs
/// finished · 1 killed`, red `· 1 job failed`) over a red row per failure. Shared with the resume replay.
pub(crate) fn jobs_alone(ends: &[JobEnd]) -> Vec<String> {
    match ends {
        [] => Vec::new(),
        [end] if end.outcome == JobOutcome::Failed => vec![job_fail_row(end)],
        [end] => vec![dim(&format!("◇ {}", job_line(end)))],
        many => {
            let (ended, failed) = job_segments(many);
            let mut head = dim(&format!("◇ {}", ended.trim_start_matches(" · ")));
            if !failed.is_empty() {
                head.push_str(&red(&failed));
            }
            let mut lines = vec![head];
            lines.extend(job_fail_rows(many));
            lines
        }
    }
}

/// The red breakout rows of the failed jobs among `ends`, in arrival order.
pub(crate) fn job_fail_rows(ends: &[JobEnd]) -> Vec<String> {
    ends.iter()
        .filter(|e| e.outcome == JobOutcome::Failed)
        .map(job_fail_row)
        .collect()
}

/// The summary's segments for the jobs that ended in the group, dim and red, each with its leading ` · `:
/// one job keeps its id — `· job b1 finished`, `· job b2 killed`, or (red) `· job b2 failed`; more are
/// counted — `· 3 jobs finished` (every end, the failed and the killed among them), `· 1 killed`, and
/// (red) `· 2 jobs failed`. Empty strings for no ends. Shared with the resume replay.
pub(crate) fn job_segments(ends: &[JobEnd]) -> (String, String) {
    match ends {
        [] => (String::new(), String::new()),
        [end] => match end.outcome {
            JobOutcome::Ok => (format!(" · job {} finished", end.id), String::new()),
            JobOutcome::Killed => (format!(" · job {} killed", end.id), String::new()),
            JobOutcome::Failed => (String::new(), format!(" · job {} failed", end.id)),
        },
        many => {
            let count = |o| many.iter().filter(|e| e.outcome == o).count();
            let ended = match count(JobOutcome::Killed) {
                0 => format!(" · {} jobs finished", many.len()),
                killed => format!(" · {} jobs finished · {killed} killed", many.len()),
            };
            let failed = match count(JobOutcome::Failed) {
                0 => String::new(),
                1 => " · 1 job failed".to_owned(),
                n => format!(" · {n} jobs failed"),
            };
            (ended, failed)
        }
    }
}

/// The classic block's rows under the header: a yielded call's receipt row (`⎿ still running after 20s
/// → background job b3`) over the output it had so far, folded like any result and dim; every other
/// call's result rows.
fn classic_rows(result: &str, is_error: bool, job: Option<&Artifact>) -> Vec<String> {
    let Some(receipt) = yield_receipt(job) else {
        return classic_result(result, is_error);
    };
    let mut rows = vec![dim(&format!("  ⎿ {receipt}"))];
    let Some(art) = job else { return rows };
    if !art.lines.is_empty() {
        rows.extend(
            crate::tool::fmt::continuation_rows(&art.lines.join("\n"))
                .iter()
                .map(|row| dim(row)),
        );
    }
    rows
}

/// The one line that says a call is a job now — `still running after 20s → background job b3` —
/// for a `Job` artifact that yielded; `None` for anything else, a `background: true` start included
/// (its result text IS its receipt).
pub(crate) fn yield_receipt(art: Option<&Artifact>) -> Option<String> {
    match art {
        Some(Artifact {
            kind: ArtifactKind::Job {
                yielded_after: Some(after),
            },
            title,
            ..
        }) => Some(format!(
            "still running after {} → background job {title}",
            go_duration(*after)
        )),
        _ => None,
    }
}

/// Renders a `Note` artifact into the event row's trailing detail: a short fact about
/// the call meant for the user and withheld from the model (approval.go:84-89
/// `artifactNote`). The `Diff` kind belongs to the expanded path and the `Job` kind to the
/// group's own rows — one side channel, read differently by the renderers.
pub(crate) fn artifact_note(art: Option<&Artifact>) -> String {
    match art {
        Some(a) if a.kind == ArtifactKind::Note && !a.lines.is_empty() => a.lines.join(" · "),
        _ => String::new(),
    }
}

/// A result rendered the way the settle path shows it: the unstyled
/// [`crate::tool::fmt::print_tool_result_lines`] rows, each styled dim (red on error)
/// self-contained. (Go produced the same visible rows through fatih + the lineCommitter
/// glue; the Rust rows are SGR-self-contained by construction — deviation noted.)
pub(crate) fn classic_result(result: &str, is_error: bool) -> Vec<String> {
    let style: fn(&str) -> String = if is_error { red } else { dim };
    crate::tool::fmt::print_tool_result_lines(result, is_error)
        .iter()
        .map(|row| style(row))
        .collect()
}

/// A completed call's body row inside the widget (transcript.go `eventLine`): a glyph,
/// the header, and a snippet of the first result line.
pub(crate) fn event_line(header: &str, result: &str, is_error: bool, note: &str) -> String {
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

/// A failed call's red breakout row under the group summary (transcript.go `failLine`).
pub(crate) fn fail_line(header: &str, result: &str) -> String {
    let mut line = format!("{} {header}", red("✗"));
    let first = first_result_line(result);
    if !first.is_empty() {
        line.push_str(&red(&format!(" · {}", truncate_runes(&first, 64))));
    }
    line
}

/// The first non-blank line of a tool result (transcript.go `firstResultLine`).
fn first_result_line(result: &str) -> String {
    result
        .split('\n')
        .map(str::trim)
        .find(|ln| !ln.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn plural_tools(n: u32) -> &'static str {
    if n == 1 { "tool" } else { "tools" }
}

/// Refreshes the widget's live status-row prefix from the group's counters
/// (`"3 tools · 1 job · 1.2k tokens"`; transcript.go `callDetailLocked`) — the jobs are those that
/// ended in the group.
fn call_detail(inner: &mut Inner) {
    let mut parts = Vec::new();
    if inner.grp.tools > 0 {
        parts.push(format!(
            "{} {}",
            inner.grp.tools,
            plural_tools(inner.grp.tools)
        ));
    }
    match inner.grp.ends.len() {
        0 => {}
        1 => parts.push("1 job".to_owned()),
        n => parts.push(format!("{n} jobs")),
    }
    if inner.grp.think_tokens > 0 {
        parts.push(format!("{} tokens", tokens(inner.grp.think_tokens)));
    }
    inner.u.call_detail(&parts.join(" · "));
}

/// Renders an interactive tool's outcome as the `"?"` record block's styled lines —
/// shared between the live [`Transcript::ask_record`] and the resume replay so the two
/// never drift (transcript.go `askRecordLines`).
pub(crate) fn ask_record_lines(result: &str, is_error: bool) -> Vec<String> {
    let style: fn(&str) -> String = if is_error { red } else { dim };
    let result = result.trim_end_matches('\n');
    let result = if result.trim().is_empty() {
        "(no answer)"
    } else {
        result
    };
    result
        .split('\n')
        .enumerate()
        .map(|(i, ln)| {
            let prefix = if i == 0 { "? " } else { "  " };
            style(&format!("{prefix}{ln}"))
        })
        .collect()
}

/// The showcase widget gives way to `blocks`.
fn settle_expanded(inner: &mut Inner, blocks: Vec<Block>) {
    inner.grp = ActivityGroup::default();
    if inner.last != BlockKind::Activity {
        inner.begin(BlockKind::Activity);
    }
    inner.u.close_preview();
    inner.push(blocks);
}

impl Transcript {
    /// Raises the tool-call lifecycle widget into the current group, or relabels it in
    /// place (transcript.go `openCall`). While the thinking widget owns the slot or
    /// content is streaming, the call is only remembered; `settle_thinking` /
    /// `close_content` raises it.
    pub fn open_call(&self, label: &str) {
        let mut inner = self.lock();
        if inner.grp.thinking_up || inner.content_open {
            label.clone_into(&mut inner.pending_call);
            return;
        }
        ensure_widget(&mut inner, label);
    }

    /// Records a completed tool call into the group (transcript.go `finishCall`):
    /// counters, a body row scrolling through the widget, the failure breakout, and —
    /// while it is the group's only call — the material for the classic degenerate form.
    /// In verbose mode the group settles immediately. `art` is what the call posted for
    /// the user's eyes — a `Note` becomes the event row's trailing detail, a `Job` the
    /// receipt of a call that is a background job now (the row's snippet, the classic
    /// block's `⎿` line, the summary's `job b3 started`) — and the model is never billed
    /// for it.
    pub fn finish_call(
        &self,
        header: &str,
        result: &str,
        is_error: bool,
        dur: Duration,
        art: Option<&Artifact>,
    ) {
        let note = artifact_note(art);
        let job = art.filter(|a| matches!(a.kind, ArtifactKind::Job { .. }));
        let mut inner = self.lock();
        if !inner.grp.up {
            // Defensive: a finish without a raise (never in practice).
            ensure_widget(&mut inner, header);
        }
        inner.grp.tools += 1;
        inner.grp.tools_dur += dur;
        if inner.grp.tools == 1 {
            header.clone_into(&mut inner.grp.first_header);
            result.clone_into(&mut inner.grp.first_result);
            inner.grp.first_err = is_error;
            note.clone_into(&mut inner.grp.first_note);
            inner.grp.first_job = job.cloned();
        }
        if let Some(job) = job {
            inner.grp.jobs.push(job.title.clone());
        }
        if is_error {
            inner.grp.fails += 1;
            let fl = fail_line(header, result);
            inner.grp.fail_lines.push(fl);
        }
        if inner.verbose_on() {
            settle_group(&mut inner);
            return;
        }
        // A yielded call's row says what became of it, not the first line of a receipt written for
        // the model.
        let snippet = yield_receipt(job);
        let row = event_line(
            header,
            snippet.as_deref().unwrap_or(result),
            is_error,
            &note,
        );
        inner.u.call_line(&row);
        ensure_widget(&mut inner, &dim("Working…"));
        call_detail(&mut inner);
    }

    /// Records a background job's end into the running group — the notice's `headline`
    /// ([`crate::shell::jobs::notice_headline`]), drained at a round boundary or waking the idle loop.
    /// Like a call's return: a body row scrolling through the widget (raised, `Working…`, when no group
    /// runs), the detail's `N job(s)`, a failure's red breakout, and in verbose mode an immediate settle.
    /// The group is not cut: what runs after the notice joins the same summary. A text that is not a job's
    /// headline is printed as a notice line.
    pub fn job_end(&self, headline: &str) {
        let Some(end) = crate::shell::jobs::headline_parts(headline) else {
            self.notice(headline);
            return;
        };
        let mut inner = self.lock();
        if !inner.grp.up {
            ensure_widget(&mut inner, &dim("Working…"));
        }
        let row = job_event_row(&end);
        if end.outcome == JobOutcome::Failed {
            inner.grp.fail_lines.push(row.clone());
        }
        inner.grp.ends.push(end);
        if inner.verbose_on() {
            settle_group(&mut inner);
            return;
        }
        inner.u.call_line(&row);
        call_detail(&mut inner);
    }

    /// Raises an expanded call's standalone widget (transcript.go `openShowcase`;
    /// `PresentExpanded`: file mutations showing their diff). An expanded call is a group
    /// boundary like content — the running group settles first, and whatever follows
    /// opens a fresh group.
    pub fn open_showcase(&self, header: &str) {
        let mut inner = self.lock();
        inner.pending_call.clear();
        settle_group(&mut inner);
        ensure_widget(&mut inner, header);
    }

    /// Morphs the showcase widget into its expanded block (transcript.go
    /// `settleShowcase`): the header (with ±row counts) over the rendered diff — or the
    /// classic result form when the call posted no diff artifact (errors, declines,
    /// tools that had nothing to show).
    pub fn settle_showcase(
        &self,
        header: &str,
        art: Option<&Artifact>,
        result: &str,
        is_error: bool,
    ) {
        let mut inner = self.lock();
        let blocks = match art {
            Some(a) if a.kind == ArtifactKind::Diff && !a.lines.is_empty() && !is_error => {
                let adds = a.lines.iter().filter(|l| l.starts_with('+')).count();
                let dels = a.lines.iter().filter(|l| l.starts_with('-')).count();
                vec![
                    Block::Row(format!("{header}{}", dim(&format!("  +{adds} -{dels}")))),
                    Block::laid(DiffListing {
                        title: a.title.clone(),
                        // Cut once to the dynamic row budget — the live screen height, floored
                        // at 24 (`diffMinRows`): a taller terminal earns a fuller diff.
                        rows: DiffRows::new(
                            &a.lines.join("\n"),
                            usize::from(inner.u.height()).max(24),
                        ),
                        color: crate::app::color::enabled(),
                        dark: inner.dark,
                    }),
                ]
            }
            _ => {
                let mut lines = vec![header.to_owned()];
                lines.extend(classic_result(result, is_error));
                Block::rows(lines)
            }
        };
        settle_expanded(&mut inner, blocks);
    }

    /// Morphs the showcase widget into the block of the files a `send_user_file` call showed
    /// ([`sent_blocks`](crate::repl::render::sent::sent_blocks)), its pictures registered first.
    pub(crate) fn settle_sent(&self, blocks: Vec<Block>, pictures: Vec<Picture>) {
        let mut inner = self.lock();
        for picture in pictures {
            inner.u.image(picture);
        }
        settle_expanded(&mut inner, blocks);
    }

    /// Raises the thinking segment into the group's widget (transcript.go
    /// `openThinking`) and returns the meter that feeds its token count.
    pub fn open_thinking(self: &Arc<Self>) -> ThinkingMeter {
        let base = {
            let mut inner = self.lock();
            inner.grp.thinking_up = true;
            ensure_widget(&mut inner, &dim("Thinking"));
            inner.grp.think_tokens
        };
        ThinkingMeter {
            tr: Arc::clone(self),
            base,
            n: 0,
            last: None,
        }
    }

    /// Completes the thinking segment (transcript.go `settleThinking`): the group
    /// accumulates its duration and shows the `"◇ thought Ns"` body row; in verbose mode
    /// the group settles immediately. A tool call announced during the thinking stream is
    /// raised here, in lifecycle order.
    pub fn settle_thinking(&self, start: Instant) {
        let mut inner = self.lock();
        inner.grp.thinking_up = false;
        let d = start.elapsed();
        inner.grp.thinks += 1;
        inner.grp.think_dur += d;
        if inner.verbose_on() {
            settle_group(&mut inner);
        } else {
            inner
                .u
                .call_line(&dim(&format!("◇ thought {}", elapsed(d))));
            if inner.pending_call.is_empty() {
                ensure_widget(&mut inner, &dim("Working…"));
            }
            call_detail(&mut inner);
        }
        raise_pending(&mut inner);
    }

    /// Commits an interactive tool's outcome — the user's own answers — as a `"?"` record
    /// block (transcript.go `askRecord`). Interactive calls never enter the activity
    /// group.
    pub fn ask_record(&self, result: &str, is_error: bool) {
        let mut inner = self.lock();
        inner.begin(BlockKind::Ask);
        let lines = ask_record_lines(result, is_error);
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        inner.push_lines(&refs);
    }

    /// Marks the turn as waiting on the user (transcript.go `pauseForInput`): the widget
    /// relabels to the reason and the elapsed clock freezes — human deliberation must not
    /// inflate the group's timings. A no-op without a live widget.
    pub fn pause_for_input(&self, reason: &str) {
        let mut inner = self.lock();
        if !inner.grp.up || inner.grp.paused {
            return;
        }
        inner.grp.paused = true;
        inner.u.call_preview(&dim(&format!("⏸ {reason}")));
        inner.u.pause_clock();
    }

    /// Restores the widget label and restarts the clock (transcript.go
    /// `resumeFromInput`).
    pub fn resume_from_input(&self) {
        let mut inner = self.lock();
        if !inner.grp.paused {
            return;
        }
        inner.grp.paused = false;
        inner.u.resume_clock();
        let label = inner.grp.label.clone();
        inner.u.call_preview(&label);
    }
}

/// Counts streamed reasoning into the widget's status row (transcript.go
/// `thinkingMeter`): tokens estimated per delta, updates throttled to 150ms so
/// high-frequency deltas don't flood the mailbox. `base` carries the group's tokens from
/// earlier segments, so the detail row keeps counting up across thinking rounds.
pub struct ThinkingMeter {
    tr: Arc<Transcript>,
    base: u64,
    n: u64,
    last: Option<Instant>,
}

impl ThinkingMeter {
    /// Feeds one reasoning delta into the meter.
    pub fn add(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        {
            let inner = self.tr.lock();
            if let Some(est) = &inner.tokens {
                self.n += est(s);
            }
        }
        if let Some(last) = self.last
            && last.elapsed() < Duration::from_millis(150)
        {
            return;
        }
        self.last = Some(Instant::now());
        let mut inner = self.tr.lock();
        inner.grp.think_tokens = self.base + self.n;
        call_detail(&mut inner);
    }
}

/// The streaming header, painted exactly like the final committed tool-call header
/// (`"[name …]"`, [`paint_label`]) so the widget settles into the collapsed form without
/// changing its look (chat/run.go:1247-1253 `composingLabel`; `"tool"` when nameless).
pub(crate) fn composing_label(name: &str) -> String {
    paint_label(&crate::tool::fmt::composing_label(name))
}

/// A file mutation's annotated diff listing (`render_diff`), laid out at the width of the draw:
/// the code truncated and the ± background blocks padded to the width the screen has, the
/// line-number gutter kept. Only the rows within the budget the screen earned when the call
/// settled are kept (`DiffRows`), never the whole body: a large file costs the buffer its listing,
/// not its bytes.
struct DiffListing {
    title: String,
    rows: DiffRows,
    color: bool,
    dark: bool,
}

impl Layout for DiffListing {
    fn lines(&self, width: usize) -> Vec<crate::text::line::Line> {
        self.rows
            .render(&self.title, width, self.color, self.dark)
            .into_iter()
            .map(crate::text::line::Line::new)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::DiffListing;
    use crate::repl::render::diff::DiffRows;
    use crate::text::ansi::{ansi_width, strip_sgr};
    use crate::ui::facade::Layout as _;

    /// A file mutation's listing drawn at 60, 100 and back at 60: the line-number gutter holds
    /// on every row, the ± background blocks reach the width the screen has (not the width of the
    /// moment the call settled), and a long code line is truncated only where it does not fit.
    #[test]
    fn a_diff_listing_keeps_its_gutter_and_fills_its_background_at_each_width() {
        let long = format!("let s = \"{}\";", "y".repeat(70));
        let listing = DiffListing {
            title: "src/main.rs".to_owned(),
            rows: DiffRows::new(
                &[
                    "@@ -9,2 +9,2 @@",
                    " fn main() {",
                    "-    old();",
                    &format!("+    {long}"),
                ]
                .join("\n"),
                24,
            ),
            color: true,
            dark: true,
        };
        for w in [60, 100, 60] {
            let rows = crate::text::line::texts(listing.lines(w));
            let plain: Vec<String> = rows.iter().map(|r| strip_sgr(r)).collect();
            assert_eq!(rows.len(), 3, "{plain:#?}");
            // The gutter: two blanks, the right-aligned number, the marker.
            for (row, (n, k)) in plain.iter().zip([("9", ' '), ("10", '-'), ("10", '+')]) {
                assert!(
                    row.starts_with(&format!("  {n:>2} {k}")),
                    "{w}: the gutter broke: {row:?}"
                );
            }
            // The background block: the ± rows are painted to the full width.
            for row in &rows[1..] {
                assert!(row.contains("\x1b[48;"), "{w}: no background: {row:?}");
                assert_eq!(ansi_width(row), w, "{w}: the block stops short: {row:?}");
            }
            assert_eq!(plain[2].contains('…'), w < 100, "{w}: {:?}", plain[2]);
        }
    }
}
