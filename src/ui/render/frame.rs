//! The frame builder — a pure port of Go `model.View` + `model.statusLine`
//! (internal/ui/model.go:914-1193).
//!
//! Builds the pinned bottom frame as raw ANSI rows in the FIXED stacking order
//! `[spacer][queue] ─sep─ [completion list][gap] [composer] ─sep─ [surface | status]`
//! (the spacer is the notice row: blank, or a transient notice centered on it)
//! — the running call's widget is not here: it is the conversation's tail block
//! (`render/widget.rs`, docs/design/fullscreen-tui.md §尾块), tracking `rows_above`
//! for the real-cursor offset. Every appended row is exactly one visual line (the
//! one-entry-one-row law) or the cursor desyncs. Above the composer the frame only ever
//! GROWS; busy is a status-row SEGMENT so toggling it never changes the frame height
//! (`TestBusyInStatusLine`); the bottom zone swaps content on existing rows
//! (surface > status).
//!
//! Pure data in, rows out: the loop model assembles a [`FrameInput`] from its state, so
//! layer-2 goldens drive this builder without a terminal and WP46/WP47 feed the
//! composer/list/surface slots from their own modules without touching this file.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// The composer's two separators are drawn with this glyph, repeated across the width, in the
/// faint hue: the light solid rule (U+2500), as the Go build drew it (model.go:1022-1046).
/// Everything that FINDS a separator row — the composer geometry, the frame tests, the tmux
/// suite's `frame_top`/`row_width` — keys on this one string.
pub const SEPARATOR_GLYPH: &str = "─";

use crate::shell::jobs::JobInfo;
use crate::text;
use crate::text::ansi::{ansi_width, strip_sgr, truncate_ansi};
use crate::text::width::str_width;
use crate::ui::facade::StatusData;

use super::theme::{CYAN, FAINT, GREEN, RED, RESET, YELLOW};

/// Braille spinner frames — single column, width-safe (model.go:25). One counter
/// drives both the call widget's header and the status-line busy glyph.
pub(crate) const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Visible queued lines cap; beyond it a `"+N more"` row (model.go:32).
pub(crate) const QUEUE_SHOWN_MAX: usize = 3;

/// Busy elapsed time renders only past this threshold (model.go:1127).
pub(crate) const BUSY_ELAPSED_MIN: Duration = Duration::from_secs(2);

/// The queue-management hint, appended to the last fully-visible row — or to the
/// overflow row when newest items are hidden (model.go:998) — while ↑ has something to edit.
const QUEUE_HINT: &str = " · ↑ edit";

/// What a newline inside a queued item renders as — the item stays one row (X-65).
const QUEUE_NEWLINE: &str = " ⏎ ";

/// The live busy phase (model.go `busyState`): label + optional detail + phase clock.
#[derive(Debug, Clone)]
pub(crate) struct BusyView {
    /// The phase label (`"Waiting for the model"`).
    pub(crate) label: String,
    /// Live sub-state (`"4.2 KB"`); updates keep the clock (model.go busyDetailMsg).
    pub(crate) detail: String,
    /// Phase start; elapsed renders after [`BUSY_ELAPSED_MIN`].
    pub(crate) since: Instant,
}

/// The whole-turn layer's clock (docs/design/busy-span.md §3.1, point 4): it starts when the turn does,
/// never restarts on a phase change, and stands still while the turn waits on the user — the time a human
/// spends deciding is taken out, as the call widget's own clock does (`pause_clock`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TurnClock {
    /// When the turn started.
    since: Instant,
    /// When the current wait on the user began, while there is one.
    paused_at: Option<Instant>,
    /// Σ the waits already over.
    paused: Duration,
}

impl TurnClock {
    /// A clock started at `at`.
    pub(crate) fn start(at: Instant) -> Self {
        Self {
            since: at,
            paused_at: None,
            paused: Duration::ZERO,
        }
    }

    /// Stops the clock at `at` (idempotent).
    pub(crate) fn pause(&mut self, at: Instant) {
        self.paused_at.get_or_insert(at);
    }

    /// Restarts the clock at `at`, the wait taken out (idempotent).
    pub(crate) fn resume(&mut self, at: Instant) {
        if let Some(p) = self.paused_at.take() {
            self.paused += at.saturating_duration_since(p);
        }
    }

    /// The turn's running time at `now`: started, minus the waits.
    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        self.paused_at
            .unwrap_or(now)
            .saturating_duration_since(self.since)
            .saturating_sub(self.paused)
    }
}

/// What occupies the bottom-zone slot below the second separator (surface > status — model.go:1049-1058).
pub(crate) enum BottomZone<'a> {
    /// The status line (the default resident).
    Status,
    /// An open interaction surface's rows (pre-rendered by the surface engine).
    Surface(&'a [String]),
}

/// Everything the frame renders, as plain data (assembled by the loop model).
pub(crate) struct FrameInput<'a> {
    /// Terminal width (0/unknown → separators fall back to 80 columns).
    pub(crate) width: u16,
    /// The shared spinner counter.
    pub(crate) spin: usize,
    /// Whether any cancel scope is active (renders the ESC hints).
    pub(crate) scopes_active: bool,
    /// Queued type-ahead submits, oldest first.
    pub(crate) queue: &'a [&'a str],
    /// Whether ↑ has a queued entry to pop — a TYPED one; host notices are not editable, so
    /// a queue of notices alone carries no hint.
    pub(crate) queue_editable: bool,
    /// The composer's rows (the text from column 0 — no prompt glyph), 1..=5.
    pub(crate) composer_rows: &'a [String],
    /// The composer cursor as (the text's column, row within the composer
    /// block); `None` while a surface owns (and hides) the cursor.
    pub(crate) composer_cursor: Option<(u16, u16)>,
    /// The completion list's rows (pre-rendered by suggest; empty = none), above the composer, one
    /// [`LIST_GAP`] row between them, under the upper separator: it grows upward, over the
    /// conversation's rows.
    pub(crate) list: &'a [String],
    /// The bottom-zone occupant.
    pub(crate) bottom: BottomZone<'a>,
    /// Status-row data.
    pub(crate) status: &'a StatusData,
    /// The live busy phase, if any.
    pub(crate) busy: Option<&'a BusyView>,
    /// The running background jobs, oldest first (the status row's closing segment; empty = none).
    pub(crate) jobs: &'a [JobInfo],
    /// "Now" for every elapsed figure (injected so goldens control the clock).
    pub(crate) now: Instant,
    /// A moment's notice (what a copy or the editor did), drawn centered on the spacer row while it
    /// lasts.
    pub(crate) notice: Option<&'a str>,
    /// How many of the frame's [`SHED_ORDER`] rows a screen too short for the completion list's
    /// highlighted item leaves out (0 = all drawn).
    pub(crate) shed: usize,
}

/// The blank row between an open completion list and the composer, so the two read as two blocks:
/// a frame row, not a list row (never tinted, never hit as the list), and none while no list shows.
pub(crate) const LIST_GAP: usize = 1;

/// What gives way, in this order, when the screen is too short for the composer and the completion
/// list's highlighted item: the [`LIST_GAP`] row, the lower separator, the upper separator, then
/// the status row. The gap and the separators are chrome; the status
/// row goes before the highlighted item loses a row.
pub(crate) const SHED_ORDER: usize = 4;

/// The built frame: one string per visual row (raw ANSI, no trailing newlines) and the
/// real-cursor target relative to the frame origin.
pub(crate) struct FrameView {
    /// Every frame row, top to bottom.
    pub(crate) rows: Vec<String>,
    /// Real-cursor (x, y) within the frame; `None` = hidden (a surface open, a composer selection standing).
    pub(crate) cursor: Option<(u16, u16)>,
    /// Which frame rows are what — where a click lands.
    pub(crate) map: FrameMap,
    /// How many of the frame's rows are drawn OVER the conversation instead of taken from it: the
    /// completion list's rows, which are its whole area, and the [`LIST_GAP`] row under them. The
    /// conversation keeps the rectangle it has with no list open (`Screen::paint`).
    pub(crate) float: usize,
    /// The frame cells the composer's selection covers, as (frame row, from column, to column):
    /// the screen draws them in reverse video on its cells, never in the rows.
    pub(crate) lit: Vec<(usize, usize, usize)>,
}

/// Where the frame's clickable blocks sit, in frame rows (0 = its top row).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FrameMap {
    /// The composer's first row.
    pub(crate) composer: usize,
    /// How many rows the composer has.
    pub(crate) composer_rows: usize,
    /// The surface's first row, while one is open.
    pub(crate) surface: Option<usize>,
    /// The completion list's first row, while it shows.
    pub(crate) list: Option<usize>,
    /// How many rows the completion list has.
    pub(crate) list_rows: usize,
    /// The frame's top rows the screen left out because the frame was taller than it (what the
    /// draw returned; `Screen::paint` keeps the bottom while a surface is open).
    pub(crate) cut: usize,
}

impl FrameMap {
    /// How many of a `rows`-row frame's top rows a `height`-row screen leaves out: none while it
    /// fits; with a surface open the frame's BOTTOM is kept — the surface (an approval dialog) must
    /// be on the screen, the spacer, the queue and the composer above it yield; otherwise the rows above the
    /// completion list and the composer yield. The list itself is never cut here: the loop sizes
    /// the frame so it fits, shedding chrome ([`SHED_ORDER`]) and the highlighted item's
    /// description rows before its label.
    pub(crate) fn cut_for(&self, rows: usize, height: usize) -> usize {
        let over = rows.saturating_sub(height);
        if self.surface.is_some() {
            over
        } else {
            over.min(self.composer)
        }
    }
}

/// `max(4, width - reserve)` in display columns (Go `maxInt(4, m.width-…)`).
fn budget(width: u16, reserve: usize) -> usize {
    (width as usize).saturating_sub(reserve).max(4)
}

/// The spacer row holding `notice`: centered in `width` columns, cut to them with `…`.
fn notice_row(notice: &str, width: u16) -> String {
    let w = if width < 1 { 80 } else { width as usize };
    let text = truncate_ansi(notice, w, "…");
    let pad = " ".repeat(w.saturating_sub(ansi_width(&text)) / 2);
    format!("{pad}{GREEN}{FAINT}{text}{RESET}")
}

/// Builds the frame rows in the fixed stacking order (model.go View, 914-1076).
pub(crate) fn build_frame(fi: &FrameInput<'_>) -> FrameView {
    let mut rows: Vec<String> = Vec::new();

    // Spacer: one CONSTANT row between the content side and everything input-side — it can never
    // bounce the frame (model.go:983-988). It is also the notice row: a notice (what a copy or the
    // editor did) shows here, centered, for its moment, and the row is blank otherwise. The row
    // count is the same either way, so nothing on screen moves; and it is above the bottom zone, so
    // the status row keeps the status and a surface taking that zone does not hide the notice.
    // Green and faint, never reverse video: the conversation's bottom-left pill is reversed, and
    // the two must not read as one thing.
    rows.push(
        fi.notice
            .map_or_else(String::new, |n| notice_row(n, fi.width)),
    );

    // Type-ahead queue: dim "»" rows; the block's bottom row carries the management
    // hint — on the overflow row instead when newest items are hidden
    // (model.go:993-1020; the hint reserve uses BYTE length, Go `len` parity).
    let n = fi.queue.len();
    if n > 0 {
        let shown = n.min(QUEUE_SHOWN_MAX);
        for (i, entry) in fi.queue.iter().enumerate().take(shown) {
            let hinted = fi.queue_editable && i == shown - 1 && n == shown;
            let width = if hinted {
                budget(fi.width, 4 + QUEUE_HINT.len())
            } else {
                budget(fi.width, 4)
            };
            // One frame row per item: a multi-line draft shows its breaks as ` ⏎ `. A raw
            // `\n` never reaches the wire — the ratatui buffer drops control characters —
            // so the lines would silently glue (`a\nb` → `ab`). `queue_rows()` keeps the
            // original text for ↑ and fold-back.
            let flat = entry.replace('\n', QUEUE_NEWLINE);
            let mut item = truncate_ansi(&flat, width, "…");
            if item.starts_with('/') {
                item = format!("{GREEN}{item}{RESET}{FAINT}");
            }
            if hinted {
                item.push_str(QUEUE_HINT);
            }
            rows.push(format!("{FAINT}» {item}{RESET}"));
        }
        if n > shown {
            let hint = if fi.queue_editable { QUEUE_HINT } else { "" };
            rows.push(format!("{FAINT}  … +{} more{hint}{RESET}", n - shown));
        }
    }

    // The composer sits between TWO separators. An open completion list goes between the upper
    // one and the composer, so the upper separator is the area's top edge: the area is exactly
    // the list, it grows and shrinks upward with the matches, and the composer never moves. One
    // blank row (`LIST_GAP`) parts the list's last row from the composer's first; it floats with
    // the list and goes with it.
    let w = if fi.width < 1 { 80 } else { fi.width as usize };
    let sep = format!("{FAINT}{}{RESET}", SEPARATOR_GLYPH.repeat(w));
    if fi.shed < 3 {
        rows.push(sep.clone());
    }
    let list_at = rows.len();
    rows.extend(fi.list.iter().cloned());
    let gap = if fi.list.is_empty() || fi.shed >= 1 {
        0
    } else {
        LIST_GAP
    };
    rows.extend(std::iter::repeat_n(String::new(), gap));
    let float = fi.list.len() + gap;
    let rows_above = rows.len(); // frame rows above the composer = the cursor Y offset
    rows.extend(fi.composer_rows.iter().cloned());
    if fi.shed < 2 {
        rows.push(sep);
    }

    // The bottom zone holds exactly ONE of surface | status; swapping is a content change,
    // never a composer move (model.go:1049-1058).
    let bottom_at = rows.len();
    match fi.bottom {
        BottomZone::Surface(surface_rows) => rows.extend(surface_rows.iter().cloned()),
        BottomZone::Status if fi.shed >= SHED_ORDER => {}
        BottomZone::Status => rows.push(status_line(
            fi.status,
            fi.busy,
            fi.spin,
            fi.scopes_active,
            fi.jobs,
            fi.width,
            fi.now,
        )),
    }

    let cursor = fi.composer_cursor.map(|(x, y)| {
        let above = u16::try_from(rows_above).unwrap_or(u16::MAX);
        (x, above.saturating_add(y))
    });
    let map = FrameMap {
        composer: rows_above,
        composer_rows: fi.composer_rows.len(),
        surface: matches!(fi.bottom, BottomZone::Surface(_)).then_some(bottom_at),
        list: (!fi.list.is_empty()).then_some(list_at),
        list_rows: fi.list.len(),
        cut: 0,
    };
    FrameView {
        rows,
        cursor,
        map,
        float,
        lit: Vec::new(),
    }
}

/// Renders the status line (model.go statusLine, 1083-1179): `"model"` then `" · "`-joined
/// optional segments in this order at every width — tokens, ctx, debug, busy, jobs — with
/// per-segment hues. The jobs segment closes the row while a background job runs
/// (2026-09-22): one job by id with its command and clock, `job b3 cargo test 1m 12s`, the
/// command in the `[shell …]` header's cyan; several by count with the oldest's clock,
/// `3 jobs 3m 1s`.
///
/// A row that fits the width is the full form. One that does not is FITTED (status-bar-abbrev,
/// owner 2026-12-08): segments take shorter forms and the least important go first, one
/// [`Rung`] of [`LADDER`] at a time, until it fits — nothing reorders, and the spinner, the
/// elapsed time, the context percentage and `debug` never go. Below even the last rung the row
/// is cut from the right as before, `debug` re-appended.
pub(crate) fn status_line(
    s: &StatusData,
    busy: Option<&BusyView>,
    spin: usize,
    scopes_active: bool,
    jobs: &[JobInfo],
    width: u16,
    now: Instant,
) -> String {
    let row = StatusRow::new(s, busy, spin, scopes_active, jobs, now);
    let width = usize::from(width);
    let fits = |shed: Shed| ansi_width(&row.render(shed, width, false)) <= width;

    let mut shed = Shed::default();
    let mut ladder = LADDER
        .iter()
        .filter(|rung| busy.is_some() || !rung.busy_only());
    while !fits(shed) {
        let Some(&rung) = ladder.next() else {
            return row.cut(shed, width);
        };
        shed.add(rung);
    }
    // Hints and qualifiers were shed first so the rest could be tried in one sweep; they come
    // back where the fitted row has room for them — but never while a whole segment above the
    // token totals (the model, the jobs) is off the row.
    if !shed.has(Rung::Model) && !shed.has(Rung::Jobs) {
        for rung in [Rung::Window, Rung::Cached, Rung::Hint] {
            if shed.has(rung) && fits(shed.without(rung)) {
                shed = shed.without(rung);
            }
        }
    }
    row.render(shed, width, true)
}

/// One step of the status row's ladder: what gives way, in the order it gives way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rung {
    /// ` (ESC to cancel)` goes.
    Hint,
    /// The tokens lose `(N% cached)` and their spaces: `↑127.8k ↓3.6k`.
    Cached,
    /// The context loses its window: `1%`.
    Window,
    /// The token totals go.
    Tokens,
    /// The one job's command goes (it comes back cut into what the fitted row has left).
    Command,
    /// The busy detail goes.
    Detail,
    /// The busy label is its first word.
    LabelWord,
    /// The model name is cut to eight columns.
    ModelShort,
    /// The jobs segment is `b1 1m 12s` / `3 jobs`.
    JobsShort,
    /// The model name goes — only while busy.
    Model,
    /// The busy label goes: the spinner and the elapsed time stay.
    Label,
    /// The jobs segment goes — only while busy, last of all.
    Jobs,
}

impl Rung {
    /// Whether this rung is on the ladder only while a turn runs: idle, the model and the jobs
    /// stay, and a row too narrow for them is cut.
    fn busy_only(self) -> bool {
        matches!(self, Self::Model | Self::Jobs)
    }
}

/// The ladder, least important first.
const LADDER: [Rung; 12] = [
    Rung::Hint,
    Rung::Cached,
    Rung::Window,
    Rung::Tokens,
    Rung::Command,
    Rung::Detail,
    Rung::LabelWord,
    Rung::ModelShort,
    Rung::JobsShort,
    Rung::Model,
    Rung::Label,
    Rung::Jobs,
];

/// The rungs taken so far.
#[derive(Debug, Clone, Copy, Default)]
struct Shed(u16);

impl Shed {
    fn bit(rung: Rung) -> u16 {
        1 << rung as u16
    }
    fn has(self, rung: Rung) -> bool {
        self.0 & Self::bit(rung) != 0
    }
    fn add(&mut self, rung: Rung) {
        self.0 |= Self::bit(rung);
    }
    fn without(self, rung: Rung) -> Self {
        Self(self.0 & !Self::bit(rung))
    }
}

/// The status row's parts, formatted once and rendered in any [`Shed`].
struct StatusRow<'a> {
    model: &'a str,
    /// `↑ 127.8k (49% cached) ↓ 3.6k` — empty without token accounting.
    tokens: String,
    /// `↑127.8k ↓3.6k`.
    tokens_short: String,
    /// `1% / 1m`, `≈` marking an estimate — empty while unknown.
    ctx: String,
    /// `1%`.
    ctx_short: String,
    ctx_hue: &'static str,
    debug: bool,
    busy: Option<BusyParts<'a>>,
    jobs: &'a [JobInfo],
    now: Instant,
}

/// The busy segment's parts: `⠋ label · detail  1m 2s (ESC to cancel)`.
struct BusyParts<'a> {
    frame: &'static str,
    label: &'a str,
    detail: &'a str,
    /// Shown from [`BUSY_ELAPSED_MIN`].
    elapsed: Option<String>,
    hint: bool,
}

impl<'a> StatusRow<'a> {
    fn new(
        s: &'a StatusData,
        busy: Option<&'a BusyView>,
        spin: usize,
        scopes_active: bool,
        jobs: &'a [JobInfo],
        now: Instant,
    ) -> Self {
        // Session cost: each arrow only once its side is non-zero (token-less providers
        // drop the segment, never zeros); the cache share QUALIFIES ↑ (model.go:1093-1105).
        let mut tokens = String::new();
        let mut tokens_short = String::new();
        if s.in_tokens > 0 {
            let n = text::tokens(s.in_tokens);
            tokens = format!("↑ {n}");
            tokens_short = format!("↑{n}");
            if s.cache_hit_pct > 0.0 {
                let _ = write!(tokens, " ({:.0}% cached)", s.cache_hit_pct);
            }
        }
        if s.out_tokens > 0 {
            if !tokens.is_empty() {
                tokens.push(' ');
                tokens_short.push(' ');
            }
            let n = text::tokens(s.out_tokens);
            let _ = write!(tokens, "↓ {n}");
            let _ = write!(tokens_short, "↓{n}");
        }

        // Context fill, warming as the window fills; `≈` marks an estimate
        // (model.go:1109-1118).
        let mut ctx = String::new();
        let mut ctx_short = String::new();
        let mut ctx_hue = GREEN;
        if let Some(pct) = (s.ctx_used * 100).checked_div(s.ctx_window) {
            let approx = if s.estimated { "≈" } else { "" };
            ctx_short = format!("{approx}{pct}%");
            ctx = format!("{ctx_short} / {}", text::tokens(s.ctx_window));
            ctx_hue = usage_hue(pct);
        }

        let busy = busy.map(|b| BusyParts {
            frame: SPINNER_FRAMES[spin % SPINNER_FRAMES.len()],
            label: &b.label,
            detail: &b.detail,
            elapsed: Some(now.duration_since(b.since))
                .filter(|e| *e >= BUSY_ELAPSED_MIN)
                .map(text::elapsed),
            hint: scopes_active,
        });

        Self {
            model: if s.model.is_empty() { "—" } else { &s.model },
            tokens,
            tokens_short,
            ctx,
            ctx_short,
            ctx_hue,
            debug: s.debug,
            busy,
            jobs,
            now,
        }
    }

    /// The row in the forms `shed` leaves. The one job's command takes what the row has left
    /// once it is shed and `fill` asks for it — unless the busy detail, which outranks it, is gone
    /// too; while it is not shed it is whole (the `[shell …]` header's 64 runes).
    fn render(&self, shed: Shed, width: usize, fill: bool) -> String {
        let mut out = String::new();
        if !shed.has(Rung::Model) {
            let model = if shed.has(Rung::ModelShort) {
                truncate_ansi(self.model, MODEL_SHORT, "…")
            } else {
                self.model.to_owned()
            };
            let _ = write!(out, "{CYAN}{FAINT}{model}{RESET}");
        }
        let tokens = if shed.has(Rung::Cached) {
            &self.tokens_short
        } else {
            &self.tokens
        };
        if !tokens.is_empty() && !shed.has(Rung::Tokens) {
            sep(&mut out);
            let _ = write!(out, "{GREEN}{FAINT}{tokens}{RESET}");
        }
        let ctx = if shed.has(Rung::Window) {
            &self.ctx_short
        } else {
            &self.ctx
        };
        if !ctx.is_empty() {
            sep(&mut out);
            let _ = write!(out, "{}{FAINT}{ctx}{RESET}", self.ctx_hue);
        }
        // Recording is a MODE, not a figure — the one segment no width takes away
        // (model.go:1139-1142).
        if self.debug {
            sep(&mut out);
            let _ = write!(out, "{YELLOW}{FAINT}debug{RESET}");
        }
        if let Some(b) = &self.busy {
            sep(&mut out);
            let _ = write!(
                out,
                "{CYAN}{}{RESET}{FAINT}{}{RESET}",
                b.frame,
                b.tail(shed)
            );
        }
        let room = if !shed.has(Rung::Command) {
            usize::MAX
        } else if fill && !shed.has(Rung::Detail) {
            width.saturating_sub(ansi_width(&out) + 3)
        } else {
            0
        };
        if !shed.has(Rung::Jobs)
            && let Some(seg) = jobs_segment(self.jobs, self.now, room, shed.has(Rung::JobsShort))
        {
            // The jobs segment's separator is faint with it: the segment is faint to its end.
            let _ = write!(out, "{FAINT} · {seg}{RESET}");
        }
        out
    }

    /// The last resort, for a width below even the last rung's row: cut from the right, `debug`
    /// re-appended — the narrowest terminal is exactly where a silently changed mode is hardest to
    /// explain. `truncate_ansi` walks the styled row by display width and keeps every escape, the
    /// closing reset included, so what is left keeps its hues (2026-09-23).
    fn cut(&self, shed: Shed, width: usize) -> String {
        let out = self.render(shed, width, false);
        let line = truncate_ansi(&out, width.max(4), "…");
        if !self.debug || strip_sgr(&line).contains("debug") {
            return line;
        }
        let marker = format!("{FAINT} · {RESET}{YELLOW}{FAINT}debug{RESET}");
        let room = width.saturating_sub(str_width(" · debug"));
        if room > 4 {
            truncate_ansi(&out, room, "…") + &marker
        } else {
            line
        }
    }
}

impl BusyParts<'_> {
    /// The text after the spinner: ` label · detail  1m 2s (ESC to cancel)` whole
    /// (model.go:1120-1132); a shortened label (its first word, or none) is followed by the clock
    /// after ONE space, `⠋ Waiting 1m 2s` — the owner's picture of the narrow row.
    fn tail(&self, shed: Shed) -> String {
        let label = if shed.has(Rung::Label) {
            ""
        } else if shed.has(Rung::LabelWord) {
            self.label.split_whitespace().next().unwrap_or("")
        } else {
            self.label
        };
        let mut tail = String::new();
        if !label.is_empty() {
            let _ = write!(tail, " {label}");
        }
        if !self.detail.is_empty() && !shed.has(Rung::Detail) {
            let _ = write!(tail, " · {}", self.detail);
        }
        if let Some(elapsed) = &self.elapsed {
            let gap = if shed.has(Rung::LabelWord) { " " } else { "  " };
            let _ = write!(tail, "{gap}{elapsed}");
        }
        if self.hint && !shed.has(Rung::Hint) {
            tail.push_str(" (ESC to cancel)");
        }
        tail
    }
}

/// The model name's short form: eight columns, `deepsee…`.
const MODEL_SHORT: usize = 8;

/// Appends the faint ` · ` that joins two segments, unless the row is still empty (the model can be
/// shed).
fn sep(out: &mut String) {
    if !out.is_empty() {
        let _ = write!(out, "{FAINT} · {RESET}");
    }
}

/// The job segment for `room` columns: `job b3 <command> 1m 12s` for one job — the command as the
/// `[shell …]` header showed it ([`crate::text::header_command`]: one line, 64 runes), then cut to
/// the columns between the id and the clock and dropped below four of them, and in the header's
/// cyan (2026-09-23) where the id and the clock keep the row's faint — or `3 jobs 3m 1s` for
/// several, with the oldest's clock; `None` with none. `short` is the narrow form: `b3 1m 12s`,
/// `3 jobs`.
fn jobs_segment(jobs: &[JobInfo], now: Instant, room: usize, short: bool) -> Option<String> {
    let clock_of = |job: &JobInfo| text::elapsed(now.saturating_duration_since(job.started));
    match jobs {
        [] => None,
        [job] if short => Some(format!("{} {}", job.id, clock_of(job))),
        [job] => {
            let head = format!("job {}", job.id);
            let clock = clock_of(job);
            let command = crate::text::header_command(&job.command);
            let cmd_room = room.saturating_sub(str_width(&head) + str_width(&clock) + 2);
            if command.is_empty() || cmd_room < 4 {
                Some(format!("{head} {clock}"))
            } else {
                let command = truncate_ansi(&command, cmd_room, "…");
                Some(format!(
                    "{head} {RESET}{CYAN}{command}{RESET}{FAINT} {clock}"
                ))
            }
        }
        many if short => Some(format!("{} jobs", many.len())),
        many => {
            let oldest = many
                .iter()
                .min_by_key(|j| j.started)
                .map_or_else(String::new, clock_of);
            Some(format!("{} jobs {oldest}", many.len()))
        }
    }
}

/// Context-fill hue: green while there is room, yellow past 70%, red past 90% — the
/// 80% auto-compaction prompt should never arrive as a surprise (model.go:1184-1193).
pub(crate) fn usage_hue(pct: u64) -> &'static str {
    if pct > 90 {
        RED
    } else if pct > 70 {
        YELLOW
    } else {
        GREEN
    }
}

#[cfg(test)]
mod tests;
