#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! WP44 L2 suite — `TestBackend` frame goldens with an EMPTY composer (stacking order,
//! exactly 2 separators, bottom-slot swap), the status-line suite (exact SGR bytes),
//! the call-widget render, and the `ansi_to_spans` round-trip goldens (T-05).
//!
//! The composer-complete crown jewel (`TestWrappedComposerLayout`) lives WHOLLY in
//! WP46's tests/composer.rs — this file never renders composer content.
//!
//! The modules under test are crate-private by design (`TUI_CONTRACTS` §5), so these tests live
//! in-file (formerly a `#[path]`-mounted `tests/frame_goldens.rs` of the terminal crate; merged 2026-09-02).

use std::time::{Duration, Instant};

use crate::shell::jobs::JobInfo;
use crate::text::ansi::strip_sgr;
use crate::text::width::str_width;
use crate::ui::facade::{StatusData, Suggestion};
use crate::ui::input::suggest::item_rows;
use crate::ui::render::frame::{
    BottomZone, BusyView, FrameInput, FrameView, build_frame, status_line,
};
use crate::ui::render::theme::{CYAN, FAINT, GREEN, RED, RESET, YELLOW};
use crate::ui::testutil::SPINNER_GLYPHS;
use ratatui::style::{Color, Modifier};

/// One frame case; defaults = idle 80-col frame with an EMPTY composer.
struct Case {
    width: u16,
    spin: usize,
    scopes_active: bool,
    queue: Vec<String>,
    /// Whether ↑ has a typed entry to pop (read only with a non-empty queue).
    queue_editable: bool,
    status: StatusData,
    busy: Option<BusyView>,
    jobs: Vec<JobInfo>,
    list: Vec<String>,
    surface: Option<Vec<String>>,
    now: Instant,
    /// How many [`SHED_ORDER`](super::SHED_ORDER) rows the screen left out.
    shed: usize,
    /// The notice up, if any.
    notice: Option<String>,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            width: 80,
            spin: 0,
            scopes_active: false,
            queue: Vec::new(),
            queue_editable: true,
            status: StatusData::default(),
            busy: None,
            jobs: Vec::new(),
            list: Vec::new(),
            surface: None,
            now: Instant::now(),
            shed: 0,
            notice: None,
        }
    }
}

/// Builds the frame for a case with a one-row composer holding `draft` (no prompt glyph: the
/// text at column 0, the cursor right after it at column 5).
fn view(c: &Case) -> FrameView {
    let composer_rows = vec!["draft".to_owned()];
    let bottom = if let Some(s) = &c.surface {
        BottomZone::Surface(s)
    } else {
        BottomZone::Status
    };
    build_frame(&FrameInput {
        width: c.width,
        spin: c.spin,
        scopes_active: c.scopes_active,
        queue: &c.queue.iter().map(String::as_str).collect::<Vec<_>>(),
        queue_editable: c.queue_editable,
        composer_rows: &composer_rows,
        composer_cursor: if c.surface.is_some() {
            None
        } else {
            Some((5, 0))
        },
        list: &c.list,
        bottom,
        status: &c.status,
        busy: c.busy.as_ref(),
        jobs: &c.jobs,
        now: c.now,
        notice: c.notice.as_deref(),
        shed: c.shed,
    })
}

/// SGR-stripped frame rows (the Go `stripSGR(content(m))` instrument).
fn plain(v: &FrameView) -> Vec<String> {
    v.rows.iter().map(|r| strip_sgr(r)).collect()
}

/// Renders raw ANSI rows through `ansi_to_spans` into a ratatui `TestBackend` and
/// reads the cell grid back as plain strings — the L2 geometry instrument.
fn render_plain(rows: &[String], w: u16, h: u16) -> Vec<String> {
    let backend = ratatui::backend::TestBackend::new(w, h);
    let mut term = ratatui::Terminal::new(backend).unwrap();
    let lines: Vec<ratatui::text::Line<'static>> = rows
        .iter()
        .map(|r| crate::ui::render::spans::ansi_to_spans(r).line)
        .collect();
    term.draw(|f| {
        f.render_widget(
            ratatui::widgets::Paragraph::new(ratatui::text::Text::from(lines)),
            f.area(),
        );
    })
    .unwrap();
    let buf = term.backend().buffer();
    let width = usize::from(buf.area.width);
    buf.content
        .chunks(width)
        .map(|cells| {
            let mut s = String::new();
            let mut skip = 0usize;
            for c in cells {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let sym = c.symbol();
                s.push_str(sym);
                skip = str_width(sym).saturating_sub(1);
            }
            s.trim_end().to_owned()
        })
        .collect()
}

fn find(rows: &[String], pred: impl Fn(&str) -> bool) -> Option<usize> {
    rows.iter().position(|r| pred(r))
}

fn separator_indices(rows: &[String]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.starts_with(&super::SEPARATOR_GLYPH.repeat(3)))
        .map(|(i, _)| i)
        .collect()
}

/// The fixed stacking order with an EMPTY composer, exactly 2 separators, the
/// bottom-slot swap (surface > status), the cursor offset math, and the
/// idle-frame no-spinner-glyph invariant — through BOTH the raw rows and the
/// `TestBackend` cell grid.
// Composer content is the composer suite's own; the frame order around an empty one is pinned here.
#[test]
fn frame_order_with_empty_composer_and_slot_swap() {
    let case = Case {
        status: StatusData {
            model: "gpt-4o".to_owned(),
            ctx_used: 1,
            ctx_window: 100,
            ..StatusData::default()
        },
        queue: vec!["queued".to_owned()],
        ..Case::default()
    };
    let v = view(&case);
    let rows = plain(&v);

    let seps = separator_indices(&rows);
    assert_eq!(seps.len(), 2, "want exactly 2 separators:\n{rows:#?}");
    let queue = find(&rows, |r| r.contains("» queued")).expect("queue row");
    let composer = find(&rows, |r| r == "draft").expect("composer row");
    let status = find(&rows, |r| r.contains("gpt-4o · ")).expect("status row");
    assert!(
        queue < seps[0] && seps[0] < composer && composer < seps[1] && seps[1] < status,
        "layout order wrong (queue={queue} sep={seps:?} composer={composer} status={status}):\n{rows:#?}"
    );
    assert_eq!(
        status,
        rows.len() - 1,
        "status must be the frame's last row"
    );
    // Spacer sits between the content side and the queue.
    assert_eq!(
        rows[queue - 1].trim(),
        "",
        "no blank spacer above the queue"
    );
    // The real cursor: the text's column (no prompt gutter), offset by every row above the composer.
    assert_eq!(
        v.cursor,
        Some((5, u16::try_from(composer).unwrap())),
        "cursor must sit at the text column on the composer row"
    );
    // The idle frame carries no spinner glyph (T-03's surviving half).
    let joined = rows.join("\n");
    assert!(
        !joined.chars().any(|c| SPINNER_GLYPHS.contains(c)),
        "idle frame must carry no spinner glyph:\n{joined}"
    );

    // The TestBackend cell grid agrees on the order.
    let h = u16::try_from(v.rows.len()).unwrap();
    let grid = render_plain(&v.rows, 80, h);
    let g_composer = find(&grid, |r| r == "draft").expect("composer in grid");
    let g_status = find(&grid, |r| r.contains("gpt-4o")).expect("status in grid");
    assert!(g_composer < g_status, "grid order wrong:\n{grid:#?}");

    // A surface replaces the status row, below the composer.
    let case = Case {
        surface: Some(vec!["── /model ──".to_owned(), "▸ a".to_owned()]),
        ..case
    };
    let v = view(&case);
    let rows = plain(&v);
    assert_eq!(separator_indices(&rows).len(), 2);
    assert!(
        !rows.iter().any(|r| r.contains("gpt-4o · ")),
        "status visible while a surface is open:\n{rows:#?}"
    );
    let composer = find(&rows, |r| r == "draft").expect("composer row");
    let surface = find(&rows, |r| r.contains("/model")).expect("surface row");
    assert!(composer < surface, "surface not below the composer");
    assert_eq!(
        v.cursor, None,
        "composer cursor must hide while a surface is open"
    );

    // The completion list sits under the upper separator — the area's top edge — one blank gap row
    // above the composer, which is above the status row; the map says where the list is (the gap is
    // not in it), the composer's cursor row counts the list's rows and the gap above it, and both
    // float over the conversation.
    // A real highlighted item, two rows tall: its description wraps once at 80 columns.
    let list = item_rows(
        &Suggestion {
            value: "/model".to_owned(),
            label: String::new(),
            desc: "Pick the model the agent runs on, with its context window, its effort and its \
                   temperature, then Pick a model"
                .to_owned(),
            after: None,
        },
        true,
        5,
        80,
        true,
    );
    assert_eq!(list.len(), 2, "{list:#?}");
    let case = Case {
        surface: None,
        list,
        ..case
    };
    let v = view(&case);
    let rows = plain(&v);
    let seps = separator_indices(&rows);
    assert_eq!(seps.len(), 2);
    let item = find(&rows, |r| r.contains("▸ model")).expect("list row");
    let desc = find(&rows, |r| r.contains("then Pick a model")).expect("desc row");
    let composer = find(&rows, |r| r == "draft").expect("composer row");
    let status = find(&rows, |r| r.contains("gpt-4o · ")).expect("status row");
    assert!(
        seps[0] + 1 == item
            && item + 1 == desc
            && desc + 2 == composer
            && composer < seps[1]
            && seps[1] < status,
        "upper separator, list, gap, composer, lower separator, status — in that order (sep={seps:?} item={item} desc={desc} composer={composer} status={status}):\n{rows:#?}"
    );
    assert_eq!(
        v.rows[desc + 1],
        "",
        "the gap row is blank, no tint, no glyph"
    );
    assert!(
        rows[seps[0] - 1].contains("queued"),
        "the queue stays above the area's top edge:\n{rows:#?}"
    );
    assert_eq!(status, rows.len() - 1, "status stays the frame's last row");
    assert_eq!(v.map.composer, composer);
    assert_eq!(v.cursor.map(|(_, y)| usize::from(y)), Some(composer));
    assert_eq!((v.map.list, v.map.list_rows), (Some(item), 2));
    assert_eq!(v.float, 3, "the list's rows and the gap float");

    // A narrowed list is its own area: the edge comes down onto it, no blank rows between them.
    let mut fi_rows = case.list.clone();
    fi_rows.truncate(1);
    let narrowed = Case {
        list: fi_rows,
        ..case
    };
    let w = view(&narrowed);
    let rows = plain(&w);
    let seps = separator_indices(&rows);
    let item = find(&rows, |r| r.contains("▸ model")).expect("list row");
    assert_eq!(item, seps[0] + 1, "the edge sits on the list:\n{rows:#?}");
    assert_eq!(rows[item + 1], "", "the gap under the list");
    assert_eq!(rows[item + 2], "draft", "the composer under the gap");
    assert_eq!((w.map.list, w.map.list_rows, w.float), (Some(item), 1, 2));

    // A shed of one takes the gap first: the list sits on the composer again, both separators stay.
    let shed = view(&Case {
        shed: 1,
        ..narrowed
    });
    let rows = plain(&shed);
    let item = find(&rows, |r| r.contains("▸ model")).expect("list row");
    assert_eq!(rows[item + 1], "draft", "{rows:#?}");
    assert_eq!(separator_indices(&rows).len(), 2, "{rows:#?}");
    assert_eq!(shed.float, 1);
}

/// One CONSTANT blank row separates the content side from everything input-side —
/// directly above the queue when one shows, else above the completion list when one shows,
/// directly above the top separator otherwise.
#[test]
fn spacer_above_input_zone() {
    let v = view(&Case::default());
    let rows = plain(&v);
    let sep = separator_indices(&rows)[0];
    assert!(sep >= 1, "no room for a spacer:\n{rows:#?}");
    assert_eq!(
        rows[sep - 1].trim(),
        "",
        "no blank spacer above the top separator"
    );

    let v = view(&Case {
        queue: vec!["queued".to_owned()],
        ..Case::default()
    });
    let rows = plain(&v);
    let queue = find(&rows, |r| r.contains("» queued")).expect("queue row");
    assert!(queue >= 1);
    assert_eq!(
        rows[queue - 1].trim(),
        "",
        "no blank spacer above the queue row"
    );
}

/// The spacer is the notice row: a notice is drawn on it centered (green, faint — never the pill's
/// reverse video) and cut to the width with `…`; without one it is blank. Either way the frame has
/// the same rows, and the status row keeps the status.
#[test]
fn the_spacer_carries_the_notice_centered() {
    const NOTE: &str =
        "copied 14 characters (pbcopy + OSC 52) · Shift+drag selects in the terminal";
    let status = StatusData {
        model: "fake".to_owned(),
        ..StatusData::default()
    };
    let none = view(&Case {
        status: status.clone(),
        ..Case::default()
    });
    let up = view(&Case {
        status: status.clone(),
        notice: Some(NOTE.to_owned()),
        ..Case::default()
    });
    assert_eq!(plain(&none)[0], "", "no notice: the spacer is blank");
    assert_eq!(up.rows.len(), none.rows.len(), "a notice moves no row");
    // 80 columns, a 76-column notice: two spaces on its left.
    assert_eq!(plain(&up)[0], format!("  {NOTE}"));
    assert_eq!(up.rows[0], format!("  {GREEN}{FAINT}{NOTE}{RESET}"));
    assert!(!up.rows[0].contains("\x1b[7m"), "never reverse video");
    assert_eq!(
        up.rows[1..],
        none.rows[1..],
        "every other row as without it"
    );
    let last = plain(&up).last().cloned().unwrap();
    assert!(
        last.contains("fake"),
        "the status row shows the status: {last:?}"
    );

    let short = view(&Case {
        notice: Some("draft updated".to_owned()),
        ..Case::default()
    });
    assert_eq!(plain(&short)[0], format!("{}draft updated", " ".repeat(33)));

    let cut = view(&Case {
        width: 40,
        notice: Some(NOTE.to_owned()),
        ..Case::default()
    });
    let row = &plain(&cut)[0];
    assert_eq!(str_width(row), 40, "{row:?}");
    assert!(
        row.starts_with("copied 14 characters") && row.ends_with('…'),
        "{row:?}"
    );
}

/// A surface owns the bottom zone, not the spacer: with one open the notice is still drawn and
/// the surface's rows are as they are without it.
#[test]
fn a_surface_leaves_the_notice_up() {
    let surface = vec!["Allow shell?".to_owned(), "y/n".to_owned()];
    let bare = view(&Case {
        surface: Some(surface.clone()),
        ..Case::default()
    });
    let up = view(&Case {
        surface: Some(surface),
        notice: Some("draft updated".to_owned()),
        ..Case::default()
    });
    assert_eq!(plain(&up)[0].trim(), "draft updated");
    assert_eq!(up.rows[1..], bare.rows[1..], "the bottom zone untouched");
    assert_eq!(up.map, bare.map);
}

/// Busy toggling on/off changes ZERO frame rows; the label lives on the SAME row as
/// the model/context status (the height invariant that killed the composer bounce).
#[test]
fn busy_in_status_line() {
    let status = StatusData {
        model: "gpt-4o".to_owned(),
        ctx_used: 1000,
        ctx_window: 128_000,
        ..StatusData::default()
    };
    let base = Case {
        status: status.clone(),
        ..Case::default()
    };
    let before = plain(&view(&base));

    let during_case = Case {
        status: status.clone(),
        busy: Some(BusyView {
            label: "Compacting context…".to_owned(),
            detail: String::new(),
            since: Instant::now(),
        }),
        ..Case::default()
    };
    let during = plain(&view(&during_case));
    assert_eq!(
        during.len(),
        before.len(),
        "busy ON changed the frame height:\n{during:#?}"
    );
    let row = during
        .iter()
        .find(|r| r.contains("Compacting context…"))
        .expect("busy label not in the frame");
    assert!(
        row.contains("gpt-4o"),
        "busy not on the status row: {row:?}"
    );

    let after = plain(&view(&Case {
        status,
        ..Case::default()
    }));
    assert_eq!(
        after.len(),
        before.len(),
        "busy OFF changed the frame height"
    );
    assert!(
        !after.join("\n").contains("Compacting context…"),
        "busy label not cleared"
    );
}

/// A job running `ago` seconds before `now`.
fn job(id: &str, command: &str, ago: u64, now: Instant) -> JobInfo {
    JobInfo {
        id: id.to_owned(),
        command: command.to_owned(),
        pid: None,
        started: now.checked_sub(Duration::from_secs(ago)).unwrap_or(now),
        output_path: std::path::PathBuf::from(format!("/tmp/{id}.log")),
    }
}

/// The job segment closes the status row — after busy — as a SEGMENT: the frame height
/// never moves. One job: `job b3 <command> 1m 12s`, the command as the `[shell …]` header
/// showed it (one line, 64 runes — `header_command`) and cut to what the row has left,
/// dropped when fewer than four columns are; several: `3 jobs 3m 1s` with the oldest's
/// clock. No job, no segment.
#[test]
fn jobs_segment_in_status_line() {
    let now = Instant::now();
    let status = StatusData {
        model: "gpt-4o".to_owned(),
        ..StatusData::default()
    };
    let before = plain(&view(&Case {
        status: status.clone(),
        now,
        ..Case::default()
    }));

    let one = Case {
        status: status.clone(),
        jobs: vec![job("b3", "cargo test --test session resume", 72, now)],
        now,
        ..Case::default()
    };
    let rows = plain(&view(&one));
    assert_eq!(rows.len(), before.len(), "a job changed the frame height");
    let row = rows.last().expect("the status row");
    assert_eq!(
        row.as_str(),
        "gpt-4o · job b3 cargo test --test session resume 1m 12s"
    );
    // The command wears the `[shell …]` header's cyan — not the row's faint — between the id and
    // the clock, which keep the row's own style; the text under the escapes is the row above.
    let raw = status_line(&status, None, 0, false, &one.jobs, 80, now);
    assert_eq!(strip_sgr(&raw), *row);
    assert!(
        raw.ends_with(&format!(
            "{FAINT} · job b3 {RESET}{CYAN}cargo test --test session resume{RESET}{FAINT} 1m 12s{RESET}"
        )),
        "{raw:?}"
    );

    // Busy comes first; the job segment closes the row.
    let busy = Case {
        status: status.clone(),
        busy: Some(BusyView {
            label: "Waiting".to_owned(),
            detail: String::new(),
            since: now,
        }),
        jobs: one.jobs.clone(),
        now,
        ..Case::default()
    };
    let row = plain(&view(&busy)).pop().expect("the status row");
    assert!(
        row.ends_with(" Waiting · job b3 cargo test --test session resume 1m 12s"),
        "{row:?}"
    );

    // The command is the header's label: a script is its first line and ` …`, a long line is cut
    // at 64 runes before the row's own width has a say — the same text as the `[shell …]` row.
    let script = [job("b3", "cargo test\n   --test session resume", 72, now)];
    let row = strip_sgr(&status_line(&status, None, 0, false, &script, 80, now));
    assert_eq!(row, "gpt-4o · job b3 cargo test … 1m 12s");
    let long = [job("b3", &"x".repeat(100), 72, now)];
    let row = strip_sgr(&status_line(&status, None, 0, false, &long, 120, now));
    assert_eq!(row, format!("gpt-4o · job b3 {}… 1m 12s", "x".repeat(63)));

    // Narrow: once the hints and the token totals are gone the command gives way — shed, then
    // put back cut to what the fitted row has left, gone below four columns — and the clock stays.
    // The cut's `…` is the command's, so it is cyan too; a segment without a command carries no cyan.
    let raw = status_line(&status, None, 0, false, &one.jobs, 35, now);
    let narrow = strip_sgr(&raw);
    assert_eq!(narrow, "gpt-4o · job b3 cargo test … 1m 12s");
    assert_eq!(str_width(&narrow), 35);
    assert!(
        raw.contains(&format!("{RESET}{CYAN}cargo test …{RESET}{FAINT} 1m 12s")),
        "{raw:?}"
    );
    let raw = status_line(&status, None, 0, false, &one.jobs, 22, now);
    let narrower = strip_sgr(&raw);
    assert_eq!(narrower, "gpt-4o · job b3 1m 12s");
    assert!(
        !raw.contains(&format!("{CYAN}1m 12s"))
            && raw.ends_with(&format!("{FAINT} · job b3 1m 12s{RESET}")),
        "{raw:?}"
    );
    // Narrower, the segment's short form: the id and the clock.
    let short = strip_sgr(&status_line(&status, None, 0, false, &one.jobs, 18, now));
    assert_eq!(short, "gpt-4o · b3 1m 12s");
    // Below even that, the row's own truncation takes over as for any segment.
    let tiny = strip_sgr(&status_line(&status, None, 0, false, &one.jobs, 12, now));
    assert!(str_width(&tiny) <= 12, "{tiny:?}");

    // Several: a count and the OLDEST job's clock, whatever the order given.
    let many = Case {
        status: status.clone(),
        jobs: vec![
            job("b4", "sleep 5", 12, now),
            job("b2", "make", 181, now),
            job("b5", "true", 1, now),
        ],
        now,
        ..Case::default()
    };
    let row = plain(&view(&many)).pop().expect("the status row");
    assert_eq!(row, "gpt-4o · 3 jobs 3m 1s");
    let raw = status_line(&status, None, 0, false, &many.jobs, 80, now);
    assert!(
        raw.ends_with(&format!("{FAINT} · 3 jobs 3m 1s{RESET}")),
        "a count names no command, so nothing is cyan: {raw:?}"
    );

    // The clock walks: a second later the same jobs read a second more.
    let later = now + Duration::from_secs(1);
    let row = strip_sgr(&status_line(&status, None, 0, false, &one.jobs, 80, later));
    assert!(row.ends_with(" 1m 13s"), "{row:?}");

    // No job: no segment, and the segment's absence leaves the row exactly as before.
    let after = plain(&view(&Case {
        status,
        now,
        ..Case::default()
    }));
    assert_eq!(after, before);
    assert!(!after.join("\n").contains("job "));
}

/// The live sub-state renders after the label (`"label · detail"`); the state-machine
/// halves (clock kept, phase clears detail, idle drop) live in the loop units.
#[test]
fn busy_detail_renders_after_label() {
    let v = view(&Case {
        busy: Some(BusyView {
            label: "Composing tool call — write_file".to_owned(),
            detail: "4.2 KB".to_owned(),
            since: Instant::now(),
        }),
        ..Case::default()
    });
    let joined = plain(&v).join("\n");
    assert!(
        joined.contains("Composing tool call — write_file · 4.2 KB"),
        "detail not rendered after the label:\n{joined}"
    );
}

/// Fields render; a narrow width fits them to a single row.
#[test]
fn status_line_renders_fields_and_truncates() {
    let s = StatusData {
        model: "gpt-4o".to_owned(),
        ctx_used: 12_000,
        ctx_window: 128_000,
        estimated: true,
        in_tokens: 148_000,
        out_tokens: 3_400,
        ..StatusData::default()
    };
    let line = strip_sgr(&status_line(&s, None, 0, false, &[], 80, Instant::now()));
    for want in ["gpt-4o", "↑ 148k", "↓ 3.4k", "≈9% / 128k"] {
        assert!(line.contains(want), "status missing {want:?}: {line:?}");
    }
    let narrow = strip_sgr(&status_line(&s, None, 0, false, &[], 20, Instant::now()));
    assert_eq!(narrow, "gpt-4o · ≈9% / 128k");
}

/// A narrow row keeps its hues, fitted or cut: the model stays cyan, the context green, and the
/// row closes its styles. The port's fallback to one faint plain row is what made a chat's status
/// row lose its colours after a few turns on a narrow pane (2026-09-23).
#[test]
fn status_line_keeps_its_hues_when_cut() {
    let s = StatusData {
        model: "claude-sonnet-4-5-20250929".to_owned(),
        ctx_used: 12_000,
        ctx_window: 200_000,
        estimated: false,
        in_tokens: 148_000,
        out_tokens: 3_400,
        ..StatusData::default()
    };
    let wide = status_line(&s, None, 0, false, &[], 120, Instant::now());
    let fitted = status_line(&s, None, 0, false, &[], 40, Instant::now());
    assert_ne!(wide, fitted, "40 columns must fit this row");
    assert_eq!(strip_sgr(&fitted), "claude-sonnet-4-5-20250929 · 6% / 200k");
    assert!(
        fitted.contains(&format!("{CYAN}{FAINT}claude-sonnet-4-5-20250929{RESET}"))
            && fitted.contains(&format!("{GREEN}{FAINT}6% / 200k{RESET}")),
        "the fitted row lost its hues:\n{fitted:?}"
    );
    // The model's short form, then the last resort's cut, keep the hues too.
    let short = status_line(&s, None, 0, false, &[], 14, Instant::now());
    assert_eq!(strip_sgr(&short), "claude-… · 6%");
    assert!(
        short.contains(&format!("{CYAN}{FAINT}claude-…{RESET}")),
        "{short:?}"
    );
    let cut = status_line(&s, None, 0, false, &[], 10, Instant::now());
    assert_eq!(strip_sgr(&cut), "claude-… …");
    assert!(
        cut.contains(&format!("{CYAN}{FAINT}claude-…")) && cut.ends_with(RESET),
        "the cut row lost its hues or left a style open:\n{cut:?}"
    );
}

/// Exact SGR bytes per segment: model cyan+faint, tokens green+faint, ctx hue+faint;
/// the em-dash placeholder keeps the model field visible.
#[test]
fn status_line_field_hues() {
    let s = StatusData {
        model: "gpt-4o".to_owned(),
        ctx_used: 1000,
        ctx_window: 128_000,
        estimated: true,
        in_tokens: 1000,
        out_tokens: 500,
        ..StatusData::default()
    };
    let line = status_line(&s, None, 0, false, &[], 80, Instant::now());
    assert!(
        line.contains(&format!("{CYAN}{FAINT}gpt-4o{RESET}")),
        "model segment not cyan+faint:\n{line:?}"
    );
    assert!(
        line.contains(&format!("{GREEN}{FAINT}↑ 1k ↓ 500{RESET}")),
        "token segment not green+faint (or format drifted):\n{line:?}"
    );
    assert!(
        line.contains(&format!("{GREEN}{FAINT}≈0% / 128k{RESET}")),
        "context segment not green+faint (or format drifted):\n{line:?}"
    );

    let line = status_line(
        &StatusData::default(),
        None,
        0,
        false,
        &[],
        80,
        Instant::now(),
    );
    assert!(
        strip_sgr(&line).contains('—'),
        "missing em-dash placeholder:\n{line:?}"
    );
}

/// The context figure warms as the window fills: green roomy, yellow past 70%, red
/// past 90%.
#[test]
fn status_line_context_hues() {
    for (used, hue, name) in [
        (50_000_u64, GREEN, "roomy"),
        (100_000, YELLOW, "past 70%"),
        (120_000, RED, "past 90%"),
    ] {
        let s = StatusData {
            model: "gpt-4o".to_owned(),
            ctx_used: used,
            ctx_window: 128_000,
            ..StatusData::default()
        };
        let line = status_line(&s, None, 0, false, &[], 80, Instant::now());
        assert!(
            line.contains(&format!("{hue}{FAINT}")),
            "{name}: context segment missing its hue:\n{line:?}"
        );
    }
}

/// A token-less provider drops both figure segments instead of rendering zeros.
#[test]
fn status_line_without_token_accounting() {
    let s = StatusData {
        model: "imagen-4".to_owned(),
        ..StatusData::default()
    };
    let line = strip_sgr(&status_line(&s, None, 0, false, &[], 80, Instant::now()));
    assert!(
        !line.contains(['↑', '↓', '%']),
        "token-less status should carry no figures: {line:?}"
    );
}

/// Without token figures the ctx segment hides too (the T1 default shape).
#[test]
fn status_line_hides_ctx_without_tokens() {
    let s = StatusData {
        model: "seedream-5.0-pro".to_owned(),
        ..StatusData::default()
    };
    let line = strip_sgr(&status_line(&s, None, 0, false, &[], 80, Instant::now()));
    assert!(line.contains("seedream-5.0-pro"), "model missing: {line:?}");
    assert!(!line.contains('%'), "ctx segment must hide: {line:?}");
}

/// The cache share QUALIFIES the input figure (`"↑ 148k (77% cached) ↓ 22k"`) and
/// disappears when nothing was cached.
#[test]
fn status_line_cache_share() {
    let s = StatusData {
        model: "gpt-4o".to_owned(),
        ctx_used: 12_000,
        ctx_window: 128_000,
        in_tokens: 148_000,
        out_tokens: 22_000,
        cache_hit_pct: 76.8,
        ..StatusData::default()
    };
    let line = strip_sgr(&status_line(&s, None, 0, false, &[], 120, Instant::now()));
    assert!(
        line.contains("↑ 148k (77% cached) ↓ 22k"),
        "cache share missing or misplaced: {line:?}"
    );

    let s = StatusData {
        cache_hit_pct: 0.0,
        model: "claude".to_owned(),
        ..s
    };
    let line = strip_sgr(&status_line(&s, None, 0, false, &[], 120, Instant::now()));
    assert!(
        !line.contains("cached"),
        "cache share without activity: {line:?}"
    );
}

/// The `debug` marker renders yellow+faint and no width takes it away: the fitted row keeps it in
/// its place (status-bar-abbrev, owner 2026-12-08), and the last resort's cut re-appends it — a
/// mode that rewrites the layout must not vanish on narrow terminals.
#[test]
fn status_line_debug_marker() {
    let off = StatusData {
        model: "gpt-4o".to_owned(),
        ctx_used: 1000,
        ctx_window: 128_000,
        ..StatusData::default()
    };
    let line = strip_sgr(&status_line(&off, None, 0, false, &[], 80, Instant::now()));
    assert!(!line.contains("debug"), "marker shown while off: {line:?}");

    let on = StatusData { debug: true, ..off };
    let line = status_line(&on, None, 0, false, &[], 80, Instant::now());
    assert!(
        line.contains(&format!("{YELLOW}{FAINT}debug{RESET}")),
        "marker missing or not yellow+faint:\n{line:?}"
    );

    // Narrow: the context's window gives way and `debug` stays where it was — column 0 is the
    // model, with no gutter left over from the composer's old `❯ `.
    for width in [24_u16, 20] {
        let narrow = strip_sgr(&status_line(
            &on,
            None,
            0,
            false,
            &[],
            width,
            Instant::now(),
        ));
        assert_eq!(narrow, "gpt-4o · 0% · debug", "at {width}");
    }
    // Below the last rung the row is cut from the right and the marker re-appended.
    let cut = strip_sgr(&status_line(&on, None, 0, false, &[], 14, Instant::now()));
    assert_eq!(cut, "gpt-4… · debug");
}

/// The frame of a running call: the cancel hint is the status row's alone (docs/design/busy-span.md
/// §3.4, point 6), once, and no row of the call widget is in the frame — the widget is the
/// conversation's tail block (fullscreen-tui.md §尾块), so the frame is the idle frame's five rows.
#[test]
fn a_running_call_has_no_widget_rows_in_the_frame_and_one_cancel_hint() {
    let base = Instant::now();
    let idle = plain(&view(&Case::default()));
    let case = Case {
        scopes_active: true,
        busy: Some(BusyView {
            label: "Running tools".to_owned(),
            detail: String::new(),
            since: base,
        }),
        spin: 3,
        now: base + Duration::from_secs(3),
        ..Case::default()
    };
    let rows = plain(&view(&case));
    assert_eq!(rows.len(), idle.len(), "the frame's height: {rows:#?}");
    assert_eq!(
        rows.len(),
        5,
        "spacer, sep, composer, sep, status: {rows:#?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains('⎿')),
        "no widget status row in the frame: {rows:#?}"
    );
    let hints: Vec<&String> = rows
        .iter()
        .filter(|r| r.contains("ESC to cancel"))
        .collect();
    assert_eq!(hints.len(), 1, "one cancel hint per frame: {rows:#?}");
    assert!(
        hints[0].contains("Running tools  3s (ESC to cancel)"),
        "the hint is the status row's: {hints:?}"
    );
}

/// Queue rendering laws at the frame level: the hint rides the last fully-visible row
/// only when nothing is hidden; the overflow row carries it otherwise; slash items
/// re-wrap green.
// The render laws; the model-driven queue suite is queue_tests.rs.
#[test]
fn queue_rows_hint_laws() {
    let full = Case {
        queue: vec!["a", "b", "c", "d", "e"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ..Case::default()
    };
    let joined = plain(&view(&full)).join("\n");
    assert!(
        joined.contains("  … +2 more · ↑ edit"),
        "overflow row must advertise ↑ edit:\n{joined}"
    );
    assert!(
        !joined.contains("» c · ↑ edit"),
        "hidden-newest case must not hint on a visible row:\n{joined}"
    );

    let exact = Case {
        queue: vec!["/model".to_owned(), "b".to_owned()],
        ..Case::default()
    };
    let v = view(&exact);
    let joined = plain(&v).join("\n");
    assert!(
        joined.contains("» b · ↑ edit"),
        "fully-visible queue must hint on its last row:\n{joined}"
    );
    // The slash item re-wraps green inside the faint row (raw bytes).
    assert!(
        v.rows
            .iter()
            .any(|r| r.contains(&format!("{GREEN}/model{RESET}{FAINT}"))),
        "slash queue item not green:\n{:#?}",
        v.rows
    );
}

/// Nothing for ↑ to edit (a queue of host notices): no hint on the bottom row, none on the
/// overflow row — the rows themselves render as before.
#[test]
fn queue_rows_without_an_editable_entry_carry_no_hint() {
    for (queue, row) in [
        (vec!["n1"], "» n1"),
        (vec!["n1", "n2", "n3", "n4"], "  … +1 more"),
    ] {
        let c = Case {
            queue: queue.into_iter().map(str::to_owned).collect(),
            queue_editable: false,
            ..Case::default()
        };
        let rows = plain(&view(&c));
        assert!(
            rows.iter().any(|r| r == row),
            "row {row:?} missing:\n{rows:#?}"
        );
        assert!(
            !rows.iter().any(|r| r.contains("↑ edit")),
            "nothing to edit, yet the frame hints:\n{rows:#?}"
        );
    }
}

// ---------------------------------------------------------------------------
// ansi_to_spans round-trip goldens (T-05)
// ---------------------------------------------------------------------------

fn spans_of(s: &str) -> Vec<(String, ratatui::style::Style)> {
    crate::ui::render::spans::ansi_to_spans(s)
        .line
        .spans
        .into_iter()
        .map(|sp| (sp.content.into_owned(), sp.style))
        .collect()
}

// T-05 round-trip: 16-color + bold pin ("\x1b[1mb\x1b[0m" — markdown_test.go's byte pin).
#[test]
fn spans_roundtrip_bold_and_named() {
    let got = spans_of("\x1b[1mb\x1b[0m plain \x1b[36mcyan\x1b[0m");
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0].0, "b");
    assert!(got[0].1.add_modifier.contains(Modifier::BOLD));
    assert_eq!(got[1].0, " plain ");
    assert_eq!(got[1].1, ratatui::style::Style::new());
    assert_eq!(got[2].0, "cyan");
    assert_eq!(got[2].1.fg, Some(Color::Cyan));
}

// T-05 round-trip: 256-color foreground/background (the diff-shade palette class).
#[test]
fn spans_roundtrip_256_color() {
    let got = spans_of("\x1b[38;5;114m+add\x1b[0m\x1b[48;5;52mdel\x1b[0m");
    assert_eq!(got[0].1.fg, Some(Color::Indexed(114)));
    assert_eq!(got[1].1.bg, Some(Color::Indexed(52)));
    assert_eq!(got[1].1.fg, None, "reset must clear the foreground");
}

// T-05 round-trip: truecolor.
#[test]
fn spans_roundtrip_truecolor() {
    let got = spans_of("\x1b[38;2;1;2;3mfg\x1b[48;2;9;8;7mbg\x1b[0m");
    assert_eq!(got[0].1.fg, Some(Color::Rgb(1, 2, 3)));
    assert_eq!(got[1].1.bg, Some(Color::Rgb(9, 8, 7)));
    assert_eq!(
        got[1].1.fg,
        Some(Color::Rgb(1, 2, 3)),
        "fg carries until reset"
    );
}

// T-05 round-trip: reverse + faint, the merged sgr_carry form "\x1b[2;36m", and the
// clear-then-apply "0;7" law.
#[test]
fn spans_roundtrip_reverse_faint_and_merged() {
    let got = spans_of("\x1b[7mrev\x1b[0m");
    assert!(got[0].1.add_modifier.contains(Modifier::REVERSED));

    let got = spans_of("\x1b[2;36mdim-cyan\x1b[0m");
    assert!(got[0].1.add_modifier.contains(Modifier::DIM));
    assert_eq!(got[0].1.fg, Some(Color::Cyan));

    let got = spans_of("\x1b[1;31mx\x1b[0;7my\x1b[0m");
    assert!(got[1].1.add_modifier.contains(Modifier::REVERSED));
    assert!(
        !got[1].1.add_modifier.contains(Modifier::BOLD),
        "0; must clear first"
    );
    assert_eq!(got[1].1.fg, None);
}

// T-05: the removal codes 21-24/27/39/49.
#[test]
fn spans_removal_codes() {
    let got = spans_of("\x1b[1;2;3;4;7;31;41ma\x1b[22;23;24;27;39;49mb");
    let a = &got[0].1;
    assert!(a.add_modifier.contains(Modifier::BOLD | Modifier::DIM));
    let b = &got[1].1;
    assert_eq!(
        b.add_modifier,
        Modifier::empty(),
        "removals must clear: {b:?}"
    );
    assert_eq!(b.fg, None);
    assert_eq!(b.bg, None);
}

// T-05: bright named colors 90-97.
#[test]
fn spans_bright_named_colors() {
    let got = spans_of("\x1b[90ma\x1b[97mb\x1b[92mc");
    assert_eq!(got[0].1.fg, Some(Color::DarkGray));
    assert_eq!(got[1].1.fg, Some(Color::White));
    assert_eq!(got[2].1.fg, Some(Color::LightGreen));
}

// T-05: OSC 8 hyperlinks pass through ZERO-WIDTH — the text renders, the escapes
// contribute nothing, parsing never desyncs (BEL- and ST-terminated forms).
#[test]
fn spans_osc8_zero_width_passthrough() {
    let st = "\x1b]8;;http://e\x1b\\link\x1b]8;;\x1b\\";
    let got = spans_of(st);
    let text: String = got.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(text, "link");
    assert_eq!(str_width(&text), 4);

    let bel = "\x1b]8;;http://e\x07link\x1b]8;;\x07 tail";
    let text: String = spans_of(bel).iter().map(|(t, _)| t.clone()).collect();
    assert_eq!(text, "link tail");

    // Styling survives around the link.
    let styled = format!("{FAINT}\u{1b}]8;;http://e\u{1b}\\x\u{1b}]8;;\u{1b}\\y{RESET}");
    let got = spans_of(&styled);
    assert!(
        got.iter()
            .all(|(_, st)| st.add_modifier.contains(Modifier::DIM))
    );
}

/// The whole-turn layer's clock (busy-span point 4): it runs from the turn's start, stands still while
/// the turn waits on the user, and the waits are taken out of it — however many, and whether or not one
/// is still open.
#[test]
fn the_turn_clock_takes_the_waits_out() {
    use crate::ui::render::frame::TurnClock;
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut c = TurnClock::start(t0);
    assert_eq!(c.elapsed(at(5)), Duration::from_secs(5));
    c.pause(at(5)); // an approval
    c.pause(at(7)); // idempotent: the wait began at 5
    assert_eq!(
        c.elapsed(at(30)),
        Duration::from_secs(5),
        "frozen while waiting"
    );
    c.resume(at(30));
    c.resume(at(31)); // idempotent
    assert_eq!(
        c.elapsed(at(32)),
        Duration::from_secs(7),
        "25 s of waiting taken out"
    );
    c.pause(at(40));
    c.resume(at(50));
    assert_eq!(
        c.elapsed(at(60)),
        Duration::from_secs(25),
        "every wait taken out"
    );
}

/// The separators are the faint solid rule, one cell per column at every width — odd ones too,
/// under a completion row of double-width characters (at an odd width it ends one column short
/// of the edge, where the next wide cell would straddle it) —
/// and the rows around them stay where they were: the list row directly under the upper
/// separator, on the prompt, the status row under the lower one.
#[test]
fn the_separators_are_a_faint_solid_rule_the_width_of_the_frame() {
    for w in [21u16, 40, 79, 80, 160] {
        let wide = "你".repeat(usize::from(w) / 2 - usize::from(w % 2 == 0));
        let case = Case {
            width: w,
            list: vec![wide.clone()],
            ..Case::default()
        };
        let v = view(&case);
        let rows = plain(&v);
        let seps = separator_indices(&rows);
        assert_eq!(seps.len(), 2, "{w}: {rows:#?}");
        let rule = "─".repeat(usize::from(w));
        for &i in &seps {
            assert_eq!(v.rows[i], format!("{FAINT}{rule}{RESET}"), "{w}: row {i}");
            assert_eq!(str_width(&rows[i]), usize::from(w), "{w}: row {i}");
        }
        let [top, bot] = [seps[0], seps[1]];
        assert_eq!(
            rows[top + 1],
            wide,
            "{w}: the list row sits under the upper separator"
        );
        assert_eq!(rows[top + 2], "", "{w}: the gap row under the list");
        assert_eq!(
            rows[top + 3],
            "draft",
            "{w}: the composer under the gap, between the separators"
        );
        assert_eq!(bot, top + 4, "{w}: one list row, the gap, one composer row");
        assert_eq!(
            bot + 1,
            rows.len() - 1,
            "{w}: the status row under the lower separator"
        );
        let grid = render_plain(&v.rows, w, u16::try_from(rows.len()).unwrap());
        assert_eq!(grid[top], rule, "{w}: the cell grid");
        assert_eq!(grid[top + 1], wide, "{w}: the wide row's cells");
    }
}

/// The five states the narrow-row work was decided on (status-bar-abbrev, owner 2026-12-08):
/// a fresh session, idle with tokens, a turn waiting on the model, idle with one background job,
/// and the worst case — busy, two jobs, `debug`, 71%. Returns the row at `width`.
fn abbrev_row(state: usize, width: u16, now: Instant) -> String {
    let tokens = StatusData {
        model: "deepseek-flash".to_owned(),
        ctx_used: 10_000,
        ctx_window: 1_000_000,
        in_tokens: 127_800,
        out_tokens: 3_600,
        cache_hit_pct: 49.0,
        ..StatusData::default()
    };
    let ago = |s: u64| now.checked_sub(Duration::from_secs(s)).unwrap();
    match state {
        0 => {
            let fresh = StatusData {
                model: "deepseek-flash".to_owned(),
                ctx_used: 1_000,
                ctx_window: 1_000_000,
                estimated: true,
                ..StatusData::default()
            };
            status_line(&fresh, None, 0, false, &[], width, now)
        }
        1 => status_line(&tokens, None, 0, false, &[], width, now),
        2 => {
            let busy = BusyView {
                label: "Waiting for the model".to_owned(),
                detail: "4.2 KB".to_owned(),
                since: ago(62),
            };
            status_line(&tokens, Some(&busy), 0, true, &[], width, now)
        }
        3 => {
            let jobs = [job("b1", "sleep 900; echo done", 72, now)];
            status_line(&tokens, None, 0, false, &jobs, width, now)
        }
        _ => {
            let worst = StatusData {
                ctx_used: 710_000,
                debug: true,
                ..tokens
            };
            let busy = BusyView {
                label: "Running tools".to_owned(),
                detail: String::new(),
                since: ago(760),
            };
            let jobs = [job("b1", "sleep 900", 181, now), job("b2", "make", 30, now)];
            status_line(&worst, Some(&busy), 0, true, &jobs, width, now)
        }
    }
}

/// The row at each width in the five states, pinned (status-bar-abbrev, owner 2026-12-08): the
/// order never changes; a row that fits is today's; one that does not sheds `(ESC to cancel)`,
/// `(N% cached)` and the context's window first, then the token totals, the job's command, the
/// busy detail, the label down to its first word, the model down to eight columns, the jobs down
/// to their short form, and — only while busy — the model, the label and the jobs. The rows at 40
/// and 28 are the ones the owner chose.
#[test]
fn the_status_row_at_each_width() {
    #[rustfmt::skip]
    let want: [(u16, [&str; 5]); 8] = [
        (120, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 1% / 1m",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 1% / 1m · ⠋ Waiting for the model · 4.2 KB  1m 2s (ESC to cancel)",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 1% / 1m · job b1 sleep 900; echo done 1m 12s",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 71% / 1m · debug · ⠋ Running tools  12m 40s · 2 jobs 3m 1s",
        ]),
        (80, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 1% / 1m",
            "deepseek-flash · ↑127.8k ↓3.6k · 1% · ⠋ Waiting for the model · 4.2 KB  1m 2s",
            "deepseek-flash · ↑127.8k ↓3.6k · 1% / 1m · job b1 sleep 900; echo done 1m 12s",
            "deepseek-flash · 71% / 1m · debug · ⠋ Running tools  12m 40s · 2 jobs 3m 1s",
        ]),
        (60, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · ↑ 127.8k (49% cached) ↓ 3.6k · 1% / 1m",
            "deepseek-flash · 1% / 1m · ⠋ Waiting for the model  1m 2s",
            "deepseek-flash · 1% · job b1 sleep 900; echo done 1m 12s",
            "deepsee… · 71% · debug · ⠋ Running 12m 40s · 2 jobs 3m 1s",
        ]),
        (46, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · ↑127.8k ↓3.6k · 1% / 1m",
            "deepseek-flash · 1% / 1m · ⠋ Waiting 1m 2s",
            "deepseek-flash · 1% / 1m · job b1 slee… 1m 12s",
            "71% · debug · ⠋ Running 12m 40s · 2 jobs",
        ]),
        (40, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · ↑127.8k ↓3.6k · 1% / 1m",
            "deepseek-flash · 1% · ⠋ Waiting 1m 2s",
            "deepseek-flash · 1% / 1m · job b1 1m 12s",
            "71% · debug · ⠋ Running 12m 40s · 2 jobs",
        ]),
        (30, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · 1% / 1m",
            "1% · ⠋ Waiting 1m 2s",
            "deepsee… · 1% · job b1 1m 12s",
            "71% · debug · ⠋ 12m 40s",
        ]),
        (28, [
            "deepseek-flash · ≈0% / 1m",
            "deepseek-flash · 1% / 1m",
            "1% · ⠋ Waiting 1m 2s",
            "deepsee… · 1% · b1 1m 12s",
            "71% · debug · ⠋ 12m 40s",
        ]),
        // Below the last rung: idle, the model is not shed, so the job's clock is cut; the worst
        // case's shortest row is 23 columns, so its clock is cut too.
        (20, [
            "deepseek-flash · ≈0%",
            "deepseek-flash · 1%",
            "1% · ⠋ Waiting 1m 2s",
            "deepsee… · 1% · b1 …",
            "71% · debug · ⠋ 12m…",
        ]),
    ];
    let now = Instant::now();
    for (width, rows) in want {
        for (state, want) in rows.iter().enumerate() {
            let row = strip_sgr(&abbrev_row(state, width, now));
            assert_eq!(row, *want, "state {state} at {width} columns");
        }
    }
}

/// The ladder's laws over every width from 4 to 200 in the five states: the row never overflows;
/// a row that fits is byte for byte the full row; from 20 columns the context percentage and
/// `debug` are always there, and while busy the spinner and the clock — from the state's shortest
/// row (23 columns in the worst case); and nothing that may be shed is on the row while something
/// that may not is missing — the jobs included, which only the last rung takes, while busy.
#[test]
fn the_status_row_ladder_laws() {
    let now = Instant::now();
    // (must-keep marks, may-shed marks, the width from which the must-keeps all show)
    let laws: [(&[&str], &[&str], u16); 5] = [
        (&["≈0%"], &["/ 1m"], 20),
        (&["1%"], &["↑", "↓", "cached", "/ 1m"], 20),
        (
            &["1%", "⠋", "1m 2s"],
            &["deepsee", "↑", "/ 1m", "ESC", "4.2 KB", "Waiting"],
            20,
        ),
        (&["1%", "b1"], &["↑", "/ 1m", "sleep"], 20),
        (
            &["71%", "debug", "⠋", "12m 40s", "jobs"],
            &["deepsee", "↑", "/ 1m", "ESC", "Running"],
            23,
        ),
    ];
    for (state, (keep, shed, from)) in laws.iter().enumerate() {
        let full = abbrev_row(state, 1000, now);
        let full_width = str_width(&strip_sgr(&full));
        for width in 4..=200_u16 {
            let raw = abbrev_row(state, width, now);
            let row = strip_sgr(&raw);
            let at = format!("state {state} at {width}: {row:?}");
            assert!(str_width(&row) <= usize::from(width), "overflows — {at}");
            if full_width <= usize::from(width) {
                assert_eq!(raw, full, "a row that fits is not the full row — {at}");
            }
            if width >= 20 {
                assert!(row.contains(keep[0]), "the context is missing — {at}");
                if state == 4 {
                    assert!(row.contains("debug"), "`debug` is missing — {at}");
                }
            }
            if width >= *from {
                // The jobs are the one must-keep the last rung sheds, while busy.
                for k in keep.iter().filter(|k| **k != "jobs") {
                    assert!(row.contains(k), "{k:?} is missing — {at}");
                }
            }
            if keep.iter().any(|k| !row.contains(k)) {
                for s in *shed {
                    assert!(
                        !row.contains(s),
                        "{s:?} is on while a must-keep is off — {at}"
                    );
                }
            }
        }
    }
}
