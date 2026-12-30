#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The full-screen terminal over a vt100 replay: the frame pinned to the bottom, the
//! conversation on it, a resize as one full repaint, half-screen scrolling, and the exit that
//! hands the conversation to the main screen.

use ratatui::layout::Size;

/// Committed rows as the buffer's blocks.
fn rows_of(lines: &[String]) -> Vec<crate::ui::block::Block> {
    crate::ui::block::Block::rows(lines.iter().cloned())
}

use super::{SYNC_BEGIN, Screen, TRANSCRIPT_MARK, ViewOp};
use crate::ui::render::frame::FrameView;
use crate::ui::testutil::SharedBuf;

fn screen(w: u16, h: u16) -> (Screen<SharedBuf>, SharedBuf) {
    let buf = SharedBuf::default();
    (
        Screen::new(buf.clone(), Size::new(w, h), false, false).unwrap(),
        buf,
    )
}

fn frame(w: usize) -> FrameView {
    FrameView {
        lit: Vec::new(),
        float: 0,
        rows: vec![
            "─".repeat(w),
            String::new(),
            "─".repeat(w),
            "status".to_owned(),
        ],
        cursor: Some((0, 1)),
        map: crate::ui::render::frame::FrameMap::default(),
    }
}

fn rows(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("line-{i:03}")).collect()
}

fn replay(buf: &SharedBuf, h: u16, w: u16) -> vt100::Parser {
    let mut p = vt100::Parser::new(h, w, 1000);
    p.process(&buf.bytes());
    p
}

fn grid(p: &vt100::Parser) -> Vec<String> {
    let cols = p.screen().size().1;
    p.screen()
        .rows(0, cols)
        .map(|r| r.trim_end().to_owned())
        .collect()
}

/// A conversation shorter than the screen starts at its top and grows downward (every chat UI's
/// model); the frame is pinned to the bottom, the rows between are blank.
#[test]
fn the_conversation_starts_at_the_top_and_the_frame_sits_on_the_bottom() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(3)));
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 12, 40);
    assert!(p.screen().alternate_screen(), "on the alternate screen");
    let g = grid(&p);
    assert_eq!(g[11], "status", "{g:#?}");
    assert_eq!(g[8], "─".repeat(40));
    assert_eq!(&g[..3], &["line-000", "line-001", "line-002"], "{g:#?}");
    assert!(g[3..8].iter().all(String::is_empty), "{g:#?}");
    assert_eq!(
        p.screen().cursor_position(),
        (9, 0),
        "the composer's cursor"
    );
}

/// A resize repaints the whole screen at the new size: the screen grows taller than the
/// conversation, so the rows the old layout used — its frame at rows 8–11 — are blank at the new
/// size and a repaint that did not clear first would leave that frame there as a ghost.
#[test]
fn a_resize_repaints_the_whole_screen_at_the_new_size() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(2)));
    s.push(rows_of(&[format!("{}END", "w".repeat(30))]));
    s.draw_frame(&frame(40), None).unwrap();
    let mark = buf.bytes().len();
    s.resize(Size::new(20, 20));
    s.draw_frame(&frame(20), None).unwrap();
    // The emulator itself resized before the repaint arrived.
    let mut p = vt100::Parser::new(12, 40, 0);
    p.process(&buf.bytes()[..mark]);
    p.screen_mut().set_size(20, 20);
    p.process(&buf.bytes()[mark..]);
    let g = grid(&p);
    assert_eq!(g[19], "status");
    assert_eq!(g[16], "─".repeat(20), "the frame is full width: {g:#?}");
    assert_eq!(&g[..2], &["line-000", "line-001"], "{g:#?}");
    assert_eq!(g[2], "w".repeat(20));
    assert_eq!(g[3], "wwwwwwwwwwEND", "the wide row wraps at the new width");
    assert!(
        g[4..16].iter().all(String::is_empty),
        "the old layout left a ghost: {g:#?}"
    );
    assert_eq!(g.iter().filter(|r| *r == "status").count(), 1, "{g:#?}");
}

#[test]
fn page_keys_walk_back_to_the_first_row_and_down_to_the_tail() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(50)));
    s.draw_frame(&frame(40), None).unwrap();
    for _ in 0..40 {
        s.view(ViewOp::HalfUp).unwrap();
    }
    s.draw_frame(&frame(40), None).unwrap();
    let g = grid(&replay(&buf, 12, 40));
    assert_eq!(g[0], "line-000", "the top of the session: {g:#?}");
    assert_eq!(g[11], "status", "the frame stays");
    // Clamped at the top: one PgDn moves at once.
    s.view(ViewOp::HalfDown).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(grid(&replay(&buf, 12, 40))[0], "line-004");
    for _ in 0..40 {
        s.view(ViewOp::HalfDown).unwrap();
    }
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(
        grid(&replay(&buf, 12, 40))[7],
        "line-049",
        "back on the tail"
    );
}

#[test]
fn the_exit_writes_the_conversation_into_the_main_screen_at_the_exit_width() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(5)));
    s.push(rows_of(&[format!("{}END", "w".repeat(30))]));
    s.draw_frame(&frame(40), None).unwrap();
    s.resize(Size::new(20, 12));
    s.leave().unwrap();
    let mut p = vt100::Parser::new(12, 40, 1000);
    p.process(b"$ iota\r\n");
    p.process(&buf.bytes());
    assert!(!p.screen().alternate_screen(), "the main screen is back");
    let g = grid(&p);
    assert_eq!(g[0], "$ iota", "{g:#?}");
    assert_eq!(g[1], TRANSCRIPT_MARK);
    assert_eq!(&g[2..7], &rows(5)[..]);
    assert_eq!(g[7], "w".repeat(20), "wrapped at the exit width");
    assert_eq!(g[8], "wwwwwwwwwwEND");
    assert!(
        !g.iter().any(|r| r.contains("status")),
        "no frame row: {g:#?}"
    );
    assert_eq!(
        p.screen().cursor_position(),
        (9, 0),
        "a fresh line for the shell"
    );
}

/// After a resume the buffer holds only the replayed rounds, so the exit writes only those: a
/// ten-round session leaves its last three in the main screen, once each, and nothing older
/// (DIVERGENCES X-98/X-99).
#[test]
fn the_exit_after_a_resume_writes_only_the_replayed_rounds() {
    use crate::provider::model::Message;
    use crate::repl::render::replay::{echo_rounds, resume_echo};
    let history: Vec<Message> = (0..10)
        .flat_map(|i| {
            [
                Message::user(format!("q{i}")),
                Message::assistant(format!("r{i}")),
            ]
        })
        .collect();
    let lines = echo_rounds(
        resume_echo(&history),
        |_| false,
        40,
        None,
        std::path::Path::new("/"),
        None,
    )
    .blocks;
    let (mut s, buf) = screen(40, 12);
    s.push(lines);
    s.draw_frame(&frame(40), None).unwrap();
    s.leave().unwrap();
    let mut p = vt100::Parser::new(12, 40, 1000);
    p.process(&buf.bytes());
    let all = reachable(&mut p);
    let count = |t: &str| all.iter().filter(|r| r.trim() == t).count();
    for i in 7..10 {
        assert_eq!(count(&format!("▌ q{i}")), 1, "round {i} once: {all:#?}");
        assert_eq!(count(&format!("r{i}")), 1, "reply {i} once: {all:#?}");
    }
    for i in 0..7 {
        assert!(
            !all.iter()
                .any(|r| r.contains(&format!("q{i}")) || r.contains(&format!("r{i}"))),
            "round {i} was not replayed, so it is not written: {all:#?}"
        );
    }
}

#[test]
fn a_frame_larger_than_sync_min_is_one_synchronized_update_and_a_keystroke_is_bare() {
    let (mut s, buf) = screen(80, 24);
    s.push(rows_of(
        &(0..30)
            .map(|i| format!("{i:02} {}", "x".repeat(70)))
            .collect::<Vec<_>>(),
    ));
    let mark = buf.bytes().len();
    s.begin_batch();
    s.draw_frame(&frame(80), None).unwrap();
    s.end_batch().unwrap();
    let first = buf.bytes()[mark..].to_vec();
    assert!(first.starts_with(SYNC_BEGIN), "a full paint is one block");
    let mark = buf.bytes().len();
    let mut typed = frame(80);
    typed.rows[1] = "x".to_owned();
    typed.cursor = Some((1, 1));
    s.begin_batch();
    s.draw_frame(&typed, None).unwrap();
    s.end_batch().unwrap();
    let key = &buf.bytes()[mark..];
    assert!(!key.is_empty() && key.len() < 64, "{} bytes", key.len());
    assert!(!key.starts_with(SYNC_BEGIN), "a keystroke goes out bare");
}

const SU_REGION: &str = "\u{1b}[r";

fn fresh_paint(rows_in: &[String], w: u16, h: u16, f: &FrameView) -> Vec<String> {
    let (mut s, buf) = screen(w, h);
    s.push(rows_of(rows_in));
    s.draw_frame(f, None).unwrap();
    grid(&replay(&buf, h, w))
}

/// Following the tail, a new line scrolls the viewport with ONE scroll-region operation and the
/// draw after it writes the new line, not every row that moved — and the screen it leaves is the
/// screen a fresh paint of the same state draws.
#[test]
fn following_output_scrolls_the_viewport_with_one_operation() {
    let (mut s, buf) = screen(80, 24);
    let all: Vec<String> = (0..60)
        .map(|i| format!("{i:02} {}", "x".repeat(60)))
        .collect();
    s.push(rows_of(&all[..40]));
    s.draw_frame(&frame(80), None).unwrap();
    let mut sizes = Vec::new();
    for i in 40..60 {
        let mark = buf.bytes().len();
        s.push(rows_of(&all[i..=i]));
        s.draw_frame(&frame(80), None).unwrap();
        let out = String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned();
        assert!(
            out.contains("\u{1b}[1;20r\u{1b}[1S"),
            "line {i}: no scroll: {out:?}"
        );
        sizes.push(out.len());
    }
    assert!(
        sizes.iter().all(|n| *n < 200),
        "a line costs the line, not the viewport: {sizes:?}"
    );
    assert_eq!(
        grid(&replay(&buf, 24, 80)),
        fresh_paint(&all, 80, 24, &frame(80))
    );
}

/// Several lines between two frames are one scroll of that many lines.
#[test]
fn a_batch_of_lines_is_one_scroll_of_that_many() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(20)));
    s.draw_frame(&frame(40), None).unwrap();
    let mark = buf.bytes().len();
    let more: Vec<String> = (20..23).map(|i| format!("line-{i:03}")).collect();
    s.push(rows_of(&more));
    s.draw_frame(&frame(40), None).unwrap();
    let out = String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned();
    assert_eq!(out.matches("S\u{1b}[r").count(), 1, "{out:?}");
    assert!(out.contains("\u{1b}[1;8r\u{1b}[3S"), "{out:?}");
    let mut all = rows(20);
    all.extend(more);
    assert_eq!(
        grid(&replay(&buf, 12, 40)),
        fresh_paint(&all, 40, 12, &frame(40))
    );
}

/// No scroll where the viewport did not simply move up: a paused view, a resize, a frame that
/// changed height, a clear.
#[test]
fn no_scroll_when_the_viewport_did_not_just_move_up() {
    let scrolled = |buf: &SharedBuf, mark: usize| {
        String::from_utf8_lossy(&buf.bytes()[mark..]).contains(SU_REGION)
    };
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(30)));
    s.draw_frame(&frame(40), None).unwrap();
    // Paused.
    s.view(ViewOp::HalfUp).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    let mark = buf.bytes().len();
    s.push(rows_of(&rows(1)));
    s.draw_frame(&frame(40), None).unwrap();
    assert!(!scrolled(&buf, mark), "a paused view scrolled");
    // Back on the tail: the first frame repaints, the next one scrolls.
    s.view(ViewOp::Bottom).unwrap();
    let mark = buf.bytes().len();
    s.draw_frame(&frame(40), None).unwrap();
    assert!(
        !scrolled(&buf, mark),
        "the frame that resumed following scrolled"
    );
    let mark = buf.bytes().len();
    s.push(rows_of(&rows(1)));
    s.draw_frame(&frame(40), None).unwrap();
    assert!(scrolled(&buf, mark), "following again, a new line scrolls");
    // A resize.
    s.resize(Size::new(40, 14));
    s.push(rows_of(&rows(1)));
    let mark = buf.bytes().len();
    s.draw_frame(&frame(40), None).unwrap();
    assert!(!scrolled(&buf, mark), "a resize scrolled");
    // A taller frame.
    let mut tall = frame(40);
    tall.rows.insert(0, "preview".to_owned());
    s.push(rows_of(&rows(1)));
    let mark = buf.bytes().len();
    s.draw_frame(&tall, None).unwrap();
    assert!(
        !scrolled(&buf, mark),
        "a frame that changed height scrolled"
    );
    // A clear.
    s.clear().unwrap();
    s.push(rows_of(&rows(1)));
    let mark = buf.bytes().len();
    s.draw_frame(&tall, None).unwrap();
    assert!(!scrolled(&buf, mark), "a cleared screen scrolled");
}

/// A paused view: new output moves nothing on screen, the last viewport row counts it, and the
/// view survives a resize — the anchored row stays the first one shown.
#[test]
fn a_paused_view_holds_through_output_and_a_resize() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(40)));
    s.draw_frame(&frame(40), None).unwrap();
    s.view(ViewOp::HalfUp).unwrap();
    s.view(ViewOp::HalfUp).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    let before = grid(&replay(&buf, 12, 40));
    assert!(before[7].contains("Ctrl+End"), "{before:#?}");
    s.push(rows_of(&rows(5)));
    s.draw_frame(&frame(40), None).unwrap();
    let after = grid(&replay(&buf, 12, 40));
    assert_eq!(&after[..7], &before[..7], "new output moved the view");
    assert!(after[7].contains("↓ 5 new lines"), "{after:#?}");
    let mark = buf.bytes().len();
    s.resize(Size::new(30, 16));
    s.draw_frame(&frame(30), None).unwrap();
    let mut p = vt100::Parser::new(12, 40, 0);
    p.process(&buf.bytes()[..mark]);
    p.screen_mut().set_size(16, 30);
    p.process(&buf.bytes()[mark..]);
    assert_eq!(
        grid(&p)[0],
        before[0],
        "the anchored row is still the first one shown"
    );
}

/// Ctrl+O: the main screen holds the whole conversation under the mark, nothing is drawn while it
/// is out (output keeps collecting), and the next key repaints the full screen with what arrived.
/// An exit after a dump writes everything once more and never leaves the alternate screen twice.
#[test]
fn a_dump_writes_the_conversation_out_and_the_next_key_comes_back() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(30)));
    s.draw_frame(&frame(40), None).unwrap();
    s.view(ViewOp::Dump).unwrap();
    let mut p = vt100::Parser::new(12, 40, 100);
    p.process(&buf.bytes());
    assert!(
        !p.screen().alternate_screen(),
        "the main screen shows the dump"
    );
    let mark = buf.bytes().len();
    s.push(rows_of(&rows(2)));
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(buf.bytes().len(), mark, "nothing drawn while dumped");
    s.view(ViewOp::Return).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 12, 40);
    assert!(p.screen().alternate_screen());
    let g = grid(&p);
    assert_eq!(g[7], "line-001", "the rows that arrived meanwhile: {g:#?}");
    assert_eq!(g[11], "status");
    s.push(rows_of(&["after".to_owned()]));
    let mark = buf.bytes().len();
    s.view(ViewOp::Dump).unwrap();
    s.push(rows_of(&["last".to_owned()]));
    s.leave().unwrap();
    let tail = String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned();
    assert_eq!(
        tail.matches("\u{1b}[?1049l").count(),
        1,
        "one leave: {tail:?}"
    );
    // Each row once, in order, across the three writes; one mark, at the start.
    let mut p = vt100::Parser::new(12, 40, 200);
    p.process(b"$ iota\r\n");
    p.process(&buf.bytes());
    let all = reachable(&mut p);
    let mut want = vec!["$ iota".to_owned(), TRANSCRIPT_MARK.to_owned()];
    want.extend(rows(30));
    want.extend(rows(2));
    want.extend(["after".to_owned(), "last".to_owned()]);
    let got: Vec<String> = all.into_iter().filter(|r| !r.is_empty()).collect();
    assert_eq!(got, want);
}

/// Every row reachable on the main screen: its history, oldest first, then the screen.
fn reachable(p: &mut vt100::Parser) -> Vec<String> {
    let cols = p.screen().size().1;
    let screen: Vec<String> = p
        .screen()
        .rows(0, cols)
        .map(|r| r.trim_end().to_owned())
        .collect();
    p.screen_mut().set_scrollback(usize::MAX);
    let depth = p.screen().scrollback();
    let mut all = Vec::with_capacity(depth + screen.len());
    for off in (1..=depth).rev() {
        p.screen_mut().set_scrollback(off);
        all.push(
            p.screen()
                .rows(0, cols)
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_owned(),
        );
    }
    p.screen_mut().set_scrollback(0);
    all.extend(screen);
    all
}

/// The current resident set of this process, in KiB (`ps`, so no extra dependency).
fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// Runs the M1 scenario `name` (a test of this module) ALONE, in a fresh process of this test
/// binary (`--exact`), and prints what it printed. Two scenarios in one process share its
/// allocator — the first one's freed pages are the second one's for nothing — so the RSS one
/// reports depended on whether the other ran before it (the S7a review: +16 MB alone, +50 MB beside
/// its neighbour). Here a number means one thing however the tests are invoked. Only with
/// `IOTA_MEASURE_M1=1`; the child is marked by `IOTA_M1_CHILD` and runs `body`. The mark is
/// trusted: with `IOTA_M1_CHILD` already set in the environment, every scenario runs in the
/// parent and its number is the shared-allocator one again — leave it unset.
fn m1_alone(name: &str, body: impl FnOnce()) {
    if std::env::var_os("IOTA_MEASURE_M1").is_none() {
        return;
    }
    if std::env::var_os("IOTA_M1_CHILD").is_some() {
        body();
        return;
    }
    let path = module_path!().split_once("::").map_or("", |(_, rest)| rest);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&format!("{path}::{name}"), "--exact", "--nocapture"])
        .env("IOTA_M1_CHILD", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{name} failed alone:\n{stdout}");
    let lines: Vec<&str> = stdout.lines().filter(|l| l.starts_with("M1")).collect();
    assert!(
        !lines.is_empty(),
        "{name} printed no measurement:\n{stdout}"
    );
    for l in lines {
        println!("{l}");
    }
}

/// M1 (tui-plan §7) — a measurement, not a check: a synthetic 100k-row session (coloured rows of
/// 40–120 columns, one in ten wider than the 120-column screen) — the RSS it adds, one `PgUp`
/// frame at the deepest point, one resize repaint there and one at the tail. Runs only with
/// `IOTA_MEASURE_M1=1`, each M1 scenario in a process of its own ([`m1_alone`]);
/// `IOTA_MEASURE_M1=1 cargo test --release --lib m1_ -- --nocapture --test-threads=1` for the
/// numbers (one at a time, so the timings do not share the machine either).
#[test]
fn m1_a_hundred_thousand_rows() {
    m1_alone("m1_a_hundred_thousand_rows", m1_rows);
}

fn m1_rows() {
    use std::time::Instant;
    let rows: Vec<String> = (0..100_000)
        .map(|i| {
            let len = if i % 10 == 0 { 200 } else { 40 + i % 80 };
            format!(
                "\u{1b}[36m{i:06}\u{1b}[0m {}",
                "lorem ipsum ".repeat(len / 12 + 1)[..len].to_owned()
            )
        })
        .collect();
    let (mut s, _buf) = screen(120, 40);
    let base = rss_kib();
    for chunk in rows.chunks(20) {
        s.push(rows_of(chunk));
    }
    drop(rows);
    s.draw_frame(&frame(120), None).unwrap();
    let grown = rss_kib();
    let frame_time = |s: &mut Screen<SharedBuf>, op: Option<ViewOp>| {
        let t = Instant::now();
        if let Some(op) = op {
            s.view(op).unwrap();
        }
        s.draw_frame(&frame(120), None).unwrap();
        t.elapsed()
    };
    let tail_pgup = frame_time(&mut s, Some(ViewOp::HalfUp));
    s.view(ViewOp::Top).unwrap();
    s.draw_frame(&frame(120), None).unwrap();
    for _ in 0..3 {
        s.view(ViewOp::HalfDown).unwrap();
    }
    s.draw_frame(&frame(120), None).unwrap();
    let deep_pgup = frame_time(&mut s, Some(ViewOp::HalfUp));
    let top = frame_time(&mut s, Some(ViewOp::Top));
    s.resize(Size::new(100, 40));
    let deep_resize = frame_time(&mut s, None);
    s.view(ViewOp::Bottom).unwrap();
    s.draw_frame(&frame(100), None).unwrap();
    s.resize(Size::new(90, 40));
    let tail_resize = frame_time(&mut s, None);
    let bottom = frame_time(&mut s, Some(ViewOp::Bottom));
    s.view(ViewOp::Search(super::search::SearchOp::Open))
        .unwrap();
    let t = Instant::now();
    s.view(ViewOp::Search(super::search::SearchOp::Query(
        "000123".to_owned(),
    )))
    .unwrap();
    let query = t.elapsed();
    let searched = frame_time(&mut s, None);
    println!(
        "M1: RSS +{} KiB for 100k rows; PgUp frame at the tail {tail_pgup:?}, near the first row \
         {deep_pgup:?}; Ctrl+Home frame {top:?}; resize repaint near the first row {deep_resize:?}, \
         at the tail {tail_resize:?}; Ctrl+End frame {bottom:?}; a query over every row {query:?}, \
         the frame on its hit {searched:?}",
        grown.saturating_sub(base)
    );
}

/// M1 with laid-out blocks (the S7a review's probes, kept): replies until 30 000 blocks are laid
/// out from source (a table, a code block and a list per reply, each distinct, ~90 000 blocks) —
/// the RSS a push and its draw add, a resize repaint near the first block, and the first search
/// after a width change (S1: it must lay nothing out). Same switch as M1, alone like it.
#[test]
fn m1_laid_out_blocks() {
    m1_alone("m1_laid_out_blocks", m1_laid);
}

fn m1_laid() {
    use std::time::Instant;
    let mut blocks = Vec::new();
    let mut laid = 0;
    let mut i = 0;
    while laid < 30_000 {
        let md = format!(
            "reply {i} opens\n\n| key | value |\n|---|---|\n| n{i} | the value of row {i} in a cell |\n\n```rust\nfn f{i}() -> u32 {{ {i} }}\n```\n\n- item {i} one\n- item {i} two\n\nreply {i} closes\n"
        );
        let b = crate::ui::testutil::markdown_blocks(&md);
        laid += b
            .iter()
            .filter(|b| matches!(b, crate::ui::block::Block::Laid(_)))
            .count();
        blocks.extend(b);
        i += 1;
    }
    while blocks.len() < 70_000 {
        blocks.push(crate::ui::block::Block::Row(format!(
            "plain row {}",
            blocks.len()
        )));
    }
    let n = blocks.len();
    let (mut s, _buf) = screen(120, 40);
    let base = rss_kib();
    let t = Instant::now();
    s.push(blocks);
    s.draw_frame(&frame(120), None).unwrap();
    let push_draw = t.elapsed();
    let grown = rss_kib();
    let frame_time = |s: &mut Screen<SharedBuf>, op: Option<ViewOp>, w: usize| {
        let t = Instant::now();
        if let Some(op) = op {
            s.view(op).unwrap();
        }
        s.draw_frame(&frame(w), None).unwrap();
        t.elapsed()
    };
    let top = frame_time(&mut s, Some(ViewOp::Top), 120);
    s.resize(Size::new(100, 40));
    let deep_resize = frame_time(&mut s, None, 100);
    s.view(ViewOp::Search(super::search::SearchOp::Open))
        .unwrap();
    let t = Instant::now();
    s.view(ViewOp::Search(super::search::SearchOp::Query(
        "value of row 2999".to_owned(),
    )))
    .unwrap();
    let cold_query = t.elapsed();
    s.resize(Size::new(80, 40));
    let resize_searching = frame_time(&mut s, None, 80);
    let t = Instant::now();
    s.view(ViewOp::Search(super::search::SearchOp::Query(
        "fn f1234".to_owned(),
    )))
    .unwrap();
    let query_after_resize = t.elapsed();
    let after = rss_kib();
    println!(
        "M1 laid: {n} blocks ({laid} laid out): push + first draw {push_draw:?}, RSS +{} KiB \
         (the draw lays out only what it shows); Ctrl+Home {top:?}; \
         resize repaint near the first block {deep_resize:?}; first query after the resize \
         (lays out, once, every block no draw reached) {cold_query:?}; a resize with the search open {resize_searching:?}; a new query after it \
         {query_after_resize:?}; RSS at the end +{} KiB",
        grown.saturating_sub(base),
        after.saturating_sub(base)
    );
}

/// M1 for a block that grows (tui-plan S7b): a 2 000-line Rust code block streamed one line at a
/// time through the real renderer, highlighted, each line committed as the block's replacement and a frame drawn
/// after it — what streaming a long block costs now that it is laid out again on every line: the
/// whole stream, the slowest line, and the RSS it adds. Same switch as M1, alone like it.
#[test]
fn m1_a_growing_code_block() {
    m1_alone("m1_a_growing_code_block", m1_grow);
}

fn m1_grow() {
    use std::time::{Duration, Instant};
    let (mut s, _buf) = screen(120, 40);
    let mut md = crate::ui::testutil::Streamed::with_color(true);
    let base = rss_kib();
    s.push(md.feed("```rust\n"));
    let t = Instant::now();
    let mut slowest = (Duration::ZERO, 0);
    let mut last = Duration::ZERO;
    for i in 0..2_000 {
        let line = Instant::now();
        s.push(md.feed(&format!(
            "let v{i} = compute({i}, \"a streaming line of about eighty columns\");\n"
        )));
        s.draw_frame(&frame(120), None).unwrap();
        last = line.elapsed();
        slowest = slowest.max((last, i));
    }
    s.push(md.feed("```\n"));
    s.push(md.end());
    s.draw_frame(&frame(120), None).unwrap();
    let total = t.elapsed();
    println!(
        "M1 grow: 2000 lines streamed into one block, a frame per line: {total:?} in all, the \
         slowest line (number {}) {:?}, the last {last:?}; RSS +{} KiB",
        slowest.1,
        slowest.0,
        rss_kib().saturating_sub(base)
    );
}

/// The point of no return is the first frame: a screen built and fed rows writes nothing, and one
/// left before any frame writes the conversation out on the main screen it never left — no
/// alternate-screen sequence either way.
#[test]
fn nothing_reaches_the_terminal_before_the_first_frame() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(3)));
    assert!(
        buf.bytes().is_empty(),
        "written before the first frame: {:?}",
        buf.bytes()
    );
    s.leave().unwrap();
    let out = String::from_utf8_lossy(&buf.bytes()).into_owned();
    assert!(
        !out.contains("\u{1b}[?1049"),
        "an alternate-screen sequence: {out:?}"
    );
    assert!(
        out.contains("line-000") && out.contains("line-002"),
        "{out:?}"
    );
    // …and a screen that drew a frame entered it with that frame.
    let (mut s, buf) = screen(40, 12);
    s.draw_frame(&frame(40), None).unwrap();
    assert!(String::from_utf8_lossy(&buf.bytes()).starts_with("\u{1b}[?1049h"));
}

/// The write-out policy across a resize: rows a mid-session write-out wrote stay as they were written
/// (the terminal owns them now), and the exit writes the rest wrapped at the width it has then.
#[test]
fn rows_written_before_a_resize_keep_their_width_and_the_rest_take_the_exit_width() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&[format!("{}END", "a".repeat(30))]));
    s.draw_frame(&frame(40), None).unwrap();
    s.view(ViewOp::Dump).unwrap();
    s.view(ViewOp::Return).unwrap();
    s.push(rows_of(&[format!("{}END", "b".repeat(30))]));
    s.resize(Size::new(20, 12));
    s.draw_frame(&frame(20), None).unwrap();
    s.leave().unwrap();
    let out = String::from_utf8_lossy(&buf.bytes()).into_owned();
    assert!(
        out.contains(&format!("{}END\u{1b}[0m\r\n", "a".repeat(30))),
        "the first row as written at 40"
    );
    assert!(
        out.contains(&format!(
            "{}\u{1b}[0m\r\n{}END",
            "b".repeat(20),
            "b".repeat(10)
        )),
        "the second wrapped at the exit's 20: {out:?}"
    );
    assert_eq!(out.matches(TRANSCRIPT_MARK).count(), 1);
}

// --- the mouse (tui-plan S6) ---------------------------------------------------------------------

use super::{LEAVE, MOUSE_OFF, MOUSE_ON, SelectOp};

fn mouse_screen(w: u16, h: u16) -> (Screen<SharedBuf>, SharedBuf) {
    let buf = SharedBuf::default();
    (
        Screen::new(buf.clone(), Size::new(w, h), false, true).unwrap(),
        buf,
    )
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn select(s: &mut Screen<SharedBuf>, op: SelectOp) {
    s.view(ViewOp::Select(op)).unwrap();
}

/// Reporting is asked for on the alternate screen only, and dropped before every way out of it —
/// a write-out, the exit — so the main screen has the terminal's own selection; off, no mouse
/// sequence is written at all.
#[test]
fn mouse_reporting_lives_with_the_alternate_screen_and_the_off_switch_writes_none() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(3)));
    s.draw_frame(&frame(40), None).unwrap();
    assert!(
        has(&buf.bytes(), MOUSE_ON),
        "asked for with the first frame"
    );
    let mark = buf.bytes().len();
    s.view(ViewOp::Dump).unwrap();
    let dump = buf.bytes()[mark..].to_vec();
    let mut off_then_leave = MOUSE_OFF.to_vec();
    off_then_leave.extend_from_slice(LEAVE);
    assert!(
        dump.starts_with(&off_then_leave),
        "off before the main screen"
    );
    let mark = buf.bytes().len();
    s.view(ViewOp::Return).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    assert!(
        has(&buf.bytes()[mark..], MOUSE_ON),
        "back on with the full screen"
    );
    s.leave().unwrap();
    assert!(
        has(&buf.bytes()[mark..], &off_then_leave),
        "off at the exit"
    );
    let p = replay(&buf, 12, 40);
    assert_eq!(
        p.screen().mouse_protocol_mode(),
        vt100::MouseProtocolMode::None
    );

    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(3)));
    s.draw_frame(&frame(40), None).unwrap();
    s.view(ViewOp::Dump).unwrap();
    s.view(ViewOp::Return).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    s.leave().unwrap();
    assert!(
        !has(&buf.bytes(), b"\x1b[?1000") && !has(&buf.bytes(), b"\x1b[?1006"),
        "the off switch never touches mouse reporting"
    );
}

/// The wheel scrolls three lines at a step: up leaves the tail (new output then holds still), down
/// to the bottom follows it again.
#[test]
fn the_wheel_pauses_following_and_the_bottom_follows_again() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(50)));
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(grid(&replay(&buf, 12, 40))[7], "line-049");
    s.view(ViewOp::Wheel(-3)).unwrap();
    assert!(s.paused(), "a step up leaves the tail");
    s.push(rows_of(&rows(2)));
    s.draw_frame(&frame(40), None).unwrap();
    let g = grid(&replay(&buf, 12, 40));
    assert_eq!(
        g[0], "line-039",
        "three lines up, held through new output: {g:#?}"
    );
    s.view(ViewOp::Wheel(3)).unwrap();
    s.view(ViewOp::Wheel(3)).unwrap();
    assert!(!s.paused(), "the bottom follows the tail again");
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(grid(&replay(&buf, 12, 40))[7], "line-001", "the tail");
}

/// A drag held at the viewport's top row scrolls a line a step, so the selection runs three
/// screens back; the release copies every line from there down to the press, in order, plain.
#[test]
fn a_drag_past_the_top_edge_selects_across_three_screens() {
    let (mut s, _buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(100)));
    s.draw_frame(&frame(40), None).unwrap();
    // The viewport is rows 0–7 (lines 92–99); press on line-098, col 0.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 6,
            clicks: 1,
        },
    );
    for _ in 0..24 {
        select(&mut s, SelectOp::Drag { col: 0, row: 0 });
        s.draw_frame(&frame(40), None).unwrap();
    }
    select(&mut s, SelectOp::Release);
    let text = s.take_copied().expect("the drag copies");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.len() > 24, "three viewports' worth: {}", lines.len());
    let want: Vec<String> = (99 - lines.len()..99)
        .map(|i| format!("line-{i:03}"))
        .collect();
    assert_eq!(&lines[..lines.len() - 1], &want[..want.len() - 1]);
    assert_eq!(lines[lines.len() - 1], "l", "the press's own cell ends it");
    assert!(!text.contains('\x1b'), "plain text");
    assert!(s.take_copied().is_none(), "copied once");
}

/// A drag below the viewport scrolls toward the tail and follows it at the bottom.
#[test]
fn a_drag_into_the_frame_scrolls_down_to_the_tail() {
    let (mut s, _buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(100)));
    s.draw_frame(&frame(40), None).unwrap();
    for _ in 0..4 {
        s.view(ViewOp::HalfUp).unwrap();
    }
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    for _ in 0..40 {
        select(&mut s, SelectOp::Drag { col: 39, row: 10 });
        s.draw_frame(&frame(40), None).unwrap();
    }
    select(&mut s, SelectOp::Release);
    let text = s.take_copied().unwrap();
    assert!(text.ends_with("line-099"), "down to the last line: {text}");
    s.draw_frame(&frame(40), None).unwrap();
    assert!(
        !s.paused(),
        "released at the bottom, it follows the tail again"
    );
}

/// The mirror of the drag below: held on the viewport's top row past the session's first line,
/// the edge scroll stops there and the viewport keeps all its rows at every step.
#[test]
fn a_drag_above_the_top_row_keeps_the_viewport_full() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(20)));
    s.draw_frame(&frame(40), None).unwrap();
    // The viewport is rows 0–7 (lines 12–19); press on line-017, col 0.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 5,
            clicks: 1,
        },
    );
    for _ in 0..20 {
        select(&mut s, SelectOp::Drag { col: 0, row: 0 });
        s.draw_frame(&frame(40), None).unwrap();
        let g = grid(&replay(&buf, 12, 40));
        assert!(g[..8].iter().all(|l| l.starts_with("line-")), "{g:#?}");
    }
    let g = grid(&replay(&buf, 12, 40));
    let head: Vec<String> = (0..8).map(|i| format!("line-{i:03}")).collect();
    assert_eq!(&g[..8], &head[..], "at the first line: {g:#?}");
    select(&mut s, SelectOp::Release);
    let text = s.take_copied().expect("the drag copies");
    assert!(text.starts_with("line-000\n"), "{text}");
    assert_eq!(text.lines().count(), 18, "{text}");
}

/// The owner's drag: pressed at the tail, dragged down past the viewport's last row and on into
/// the frame and below it. The viewport keeps all its rows — the last one included — while the
/// pointer is out there, and the selection runs to the last line.
#[test]
fn a_drag_below_the_last_row_keeps_the_viewport_full() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(100)));
    s.draw_frame(&frame(40), None).unwrap();
    let tail: Vec<String> = (92..100).map(|i| format!("line-{i:03}")).collect();
    // The viewport is rows 0–7 (lines 92–99); press on line-094, col 0.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 2,
            clicks: 1,
        },
    );
    for row in [7, 8, 9, 10, 11, 11, 11] {
        select(&mut s, SelectOp::Drag { col: 3, row });
        s.draw_frame(&frame(40), None).unwrap();
        let g = grid(&replay(&buf, 12, 40));
        assert_eq!(&g[..8], &tail[..], "pointer on row {row}: {g:#?}");
    }
    select(&mut s, SelectOp::Release);
    let text = s.take_copied().expect("the drag copies");
    assert_eq!(text, tail[2..].join("\n"));

    // Scrolled back, the edge scroll moves the view down to the tail and stops there, every step
    // a full viewport.
    for _ in 0..4 {
        s.view(ViewOp::HalfUp).unwrap();
    }
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    for _ in 0..20 {
        select(&mut s, SelectOp::Drag { col: 3, row: 11 });
        s.draw_frame(&frame(40), None).unwrap();
        let g = grid(&replay(&buf, 12, 40));
        assert!(g[..8].iter().all(|l| l.starts_with("line-")), "{g:#?}");
    }
    let g = grid(&replay(&buf, 12, 40));
    assert_eq!(&g[..8], &tail[..], "at the tail: {g:#?}");
    select(&mut s, SelectOp::Release);
    assert!(s.take_copied().unwrap().ends_with("line-099"));
}

/// A double-click takes the word under it; a triple-click the whole row; a plain click selects
/// and copies nothing.
#[test]
fn a_double_click_copies_the_word_and_a_click_nothing() {
    let (mut s, _buf) = mouse_screen(40, 12);
    s.push(rows_of(&["see src/ui/mod.rs:12. now".to_owned()]));
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 9,
            row: 0,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied(), None, "a plain click");
    select(
        &mut s,
        SelectOp::Press {
            col: 9,
            row: 0,
            clicks: 2,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied().as_deref(), Some("src/ui/mod.rs:12"));
    select(
        &mut s,
        SelectOp::Press {
            col: 9,
            row: 0,
            clicks: 3,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(
        s.take_copied().as_deref(),
        Some("see src/ui/mod.rs:12. now")
    );
    // A press on a blank row below a short conversation selects nothing.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 5,
            clicks: 2,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied(), None);
}

/// Whether a replayed cell is the selection's fill: the `SELECTION_BG` background, not reversed.
fn filled(c: &vt100::Cell) -> bool {
    c.bgcolor() == vt100::Color::Idx(243) && !c.inverse()
}

/// The selection is drawn on the screen's cells only: shown as the fill, and a write-out after
/// it carries the rows as committed — no fill, no selection at all.
#[test]
fn the_selection_is_drawn_as_a_fill_and_never_written_out() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(8)));
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 2,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 7, row: 4 });
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 12, 40);
    let lit = |row, col| p.screen().cell(row, col).is_some_and(filled);
    assert!(lit(2, 0) && lit(3, 7) && lit(4, 7), "drawn as the fill");
    assert!(!lit(1, 0) && !lit(4, 8) && !lit(5, 0), "only the selection");
    let mark = buf.bytes().len();
    s.view(ViewOp::Dump).unwrap();
    let out = buf.bytes()[mark..].to_vec();
    assert!(has(&out, b"line-002") && has(&out, b"line-004"));
    assert!(
        !has(&out, b"\x1b[7m") && !has(&out, b"243"),
        "no selection styling in the write-out"
    );
    assert_eq!(s.take_copied(), None, "a write-out copies nothing");
}

/// A drag that starts while the view follows holds it: output arriving mid-drag moves nothing
/// under the pointer, so the drag selects the text it was pressed and moved over. Released, the
/// view follows the tail again if it still shows the last line; otherwise it stays, scrolled back.
#[test]
fn a_drag_holds_a_following_view_until_the_release() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(20)));
    s.draw_frame(&frame(40), None).unwrap();
    // Rows 0–7 show line-012…line-019.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 4,
            clicks: 1,
        },
    );
    s.push(rows_of(&[
        "new-a".to_owned(),
        "new-b".to_owned(),
        "new-c".to_owned(),
    ]));
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(
        grid(&replay(&buf, 12, 40))[0],
        "line-012",
        "held, not scrolled"
    );
    assert!(
        grid(&replay(&buf, 12, 40))[7].contains("3 new lines"),
        "the way-back row counts what arrived below"
    );
    select(&mut s, SelectOp::Drag { col: 7, row: 6 });
    select(&mut s, SelectOp::Release);
    assert_eq!(
        s.take_copied().as_deref(),
        Some("line-016\nline-017\nline-018")
    );
    s.draw_frame(&frame(40), None).unwrap();
    assert!(
        s.paused(),
        "output arrived below: the view stays on what was selected"
    );
    s.view(ViewOp::Bottom).unwrap();
    s.draw_frame(&frame(40), None).unwrap();
    assert_eq!(grid(&replay(&buf, 12, 40))[7], "new-c");
    // With nothing new below, the release follows the tail again at once.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 4,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 7, row: 5 });
    select(&mut s, SelectOp::Release);
    s.draw_frame(&frame(40), None).unwrap();
    assert!(!s.paused(), "released at the bottom, it follows");
}

/// A press that jitters a cell before the release is a click: nothing is selected and the
/// clipboard keeps what it had. Two columns, or another line, is a drag.
#[test]
fn a_one_cell_jitter_copies_nothing() {
    let (mut s, _buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(8)));
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 3,
            row: 2,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 4, row: 2 });
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied(), None, "a jitter");
    select(
        &mut s,
        SelectOp::Press {
            col: 3,
            row: 2,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 5, row: 2 });
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied().as_deref(), Some("e-0"));
}

/// Below the viewport the edge scroll speeds up with the distance: three rows into the frame
/// moves seven lines a step, the viewport's last row one.
#[test]
fn the_edge_scroll_speeds_up_with_the_distance_below_the_viewport() {
    let top_after = |row: u16| {
        let (mut s, buf) = mouse_screen(40, 12);
        s.push(rows_of(&rows(100)));
        s.draw_frame(&frame(40), None).unwrap();
        s.view(ViewOp::Top).unwrap();
        s.draw_frame(&frame(40), None).unwrap();
        select(
            &mut s,
            SelectOp::Press {
                col: 0,
                row: 0,
                clicks: 1,
            },
        );
        select(&mut s, SelectOp::Drag { col: 0, row });
        s.draw_frame(&frame(40), None).unwrap();
        grid(&replay(&buf, 12, 40))[0].clone()
    };
    assert_eq!(top_after(7), "line-001", "the last row: one line");
    assert_eq!(top_after(10), "line-007", "three below: seven lines");
}

/// Copying laid-out blocks (S7a review B1, copy-joins): a drag over a code block and a table copies
/// the code line for line without its margin — a laid-out block is many lines, not one row
/// wrapped into segments —
/// and the table as a pipe table, never its box; a triple-click inside one copies the one line
/// under the pointer. A row the screen wraps still copies back as the one line it was committed
/// as.
#[test]
fn a_drag_over_a_code_block_and_a_table_copies_the_code_and_the_table_as_text() {
    let (mut s, _buf) = mouse_screen(60, 20);
    let long = format!("tail-{}", "w".repeat(90));
    let mut blocks = crate::ui::testutil::markdown_blocks(
        "```\nfn main() {\n    body();\n}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
    );
    blocks.push(crate::ui::block::Block::Row(long.clone()));
    s.push(blocks);
    s.draw_frame(&frame(60), None).unwrap();
    // The viewport is rows 0–15 and the conversation starts at its top: 3 code lines, a blank, a
    // 5-line table, the long row's 2 segments — 11 lines, rows 0–10.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 59, row: 10 });
    select(&mut s, SelectOp::Release);
    let text = s.take_copied().expect("the drag copies");
    assert_eq!(
        text,
        [
            "fn main() {",
            "    body();",
            "}",
            "",
            "| a | b |",
            "|---|---|",
            "| 1 | 2 |",
            &long,
        ]
        .join("\n")
    );
    // A triple-click on the code block's middle line copies that line alone.
    select(
        &mut s,
        SelectOp::Press {
            col: 3,
            row: 1,
            clicks: 3,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied().as_deref(), Some("    body();"));
}

/// A drag over a block still being written (tui-plan S7b): the view is held while the block grows
/// under the pointer, so what was selected stays where it was, and the release copies those lines
/// as they stand — the block's own lines, one per line.
#[test]
fn a_drag_over_a_growing_code_block_holds_the_view_and_copies_its_lines() {
    let (mut s, _buf) = mouse_screen(60, 20);
    let mut md = crate::ui::testutil::Streamed::new();
    s.push(rows_of(&rows(20)));
    s.push(md.feed("\n```\n"));
    for i in 0..4 {
        s.push(md.feed(&format!("fn step_{i}() {{}}\n")));
    }
    s.draw_frame(&frame(60), None).unwrap();
    // The viewport is rows 0–15 and follows the tail: the four code lines are rows 12–15.
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 13,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 59, row: 14 });
    // The block grows while the button is down; the held view does not follow it.
    for i in 4..10 {
        s.push(md.feed(&format!("fn step_{i}() {{}}\n")));
        s.draw_frame(&frame(60), None).unwrap();
    }
    select(&mut s, SelectOp::Release);
    assert_eq!(
        s.take_copied().as_deref(),
        Some("fn step_1() {}\nfn step_2() {}")
    );
}

/// A triple-click on the line an empty layout holds selects that blank line and copies nothing —
/// it used to land on a row with no lines and index past the end (a panic, which `panic =
/// "abort"` turns into the process dying with the conversation unwritten). A double-click above
/// it still copies the word on the row the screen shows there.
#[test]
fn a_triple_click_on_an_empty_block_copies_nothing_and_the_marks_stay_on_their_rows() {
    struct Nothing;
    impl crate::ui::block::Layout for Nothing {
        fn lines(&self, _width: usize) -> Vec<crate::text::line::Line> {
            Vec::new()
        }
    }
    let (mut s, buf) = mouse_screen(40, 12);
    let mut blocks = rows_of(&rows(20));
    blocks.push(crate::ui::block::Block::laid(Nothing));
    s.push(blocks);
    s.draw_frame(&frame(40), None).unwrap();
    // The viewport is rows 0–7 and follows the tail: line-013 … line-019, then the blank line.
    let g = grid(&replay(&buf, 12, 40));
    assert_eq!(
        (g[0].as_str(), g[6].as_str()),
        ("line-013", "line-019"),
        "{g:#?}"
    );
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 7,
            clicks: 3,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied(), None);
    select(
        &mut s,
        SelectOp::Press {
            col: 2,
            row: 0,
            clicks: 2,
        },
    );
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied().as_deref(), Some("line-013"));
}

/// A row carrying a hyperlink copies the text the screen shows: no OSC 8 byte reaches the
/// clipboard, and columns count the visible cells (the URL takes none).
#[test]
fn a_selection_over_a_hyperlink_copies_its_text_alone() {
    let link = crate::markdown::hyperlink("https://example.com/docs", "docs", true);
    let (mut s, _buf) = mouse_screen(40, 12);
    s.push(rows_of(&[format!("see {link} now")]));
    s.draw_frame(&frame(40), None).unwrap();
    let click = |s: &mut Screen<SharedBuf>, col, clicks| {
        select(
            s,
            SelectOp::Press {
                col,
                row: 0,
                clicks,
            },
        );
        select(s, SelectOp::Release);
        s.take_copied()
    };
    assert_eq!(click(&mut s, 0, 3).as_deref(), Some("see docs now"));
    assert_eq!(click(&mut s, 5, 2).as_deref(), Some("docs"));
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 6, row: 0 });
    select(&mut s, SelectOp::Release);
    assert_eq!(s.take_copied().as_deref(), Some("see doc"));
}

// --- a frame floating over the conversation (the completion list's area) ----------------------

/// [`frame`] with an area of `k` floating rows under its top rule — the completion list's.
fn floating(w: usize, k: usize) -> FrameView {
    let mut f = frame(w);
    for i in 0..k {
        f.rows.insert(1 + i, format!("  item-{i}"));
    }
    f.cursor = Some((0, u16::try_from(1 + k).unwrap()));
    f.float = k;
    f
}

/// The floating rows cover the conversation's last rows and move none of it: the rows above them
/// are what the screen shows with no area; the scrolled-back view's way back to the tail is on the
/// last row NOT covered; the conversation's scroll keys still measure its whole rectangle.
#[test]
fn a_floating_area_covers_the_last_rows_and_the_way_back_stays_visible() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(40)));
    s.draw_frame(&frame(40), None).unwrap();
    let closed = grid(&replay(&buf, 12, 40));
    s.draw_frame(&floating(40, 3), None).unwrap();
    let open = grid(&replay(&buf, 12, 40));
    assert_eq!(&open[..5], &closed[..5], "{open:#?}");
    assert_eq!(open[5], "─".repeat(40), "the area's top edge: {open:#?}");
    assert_eq!(open[6], "  item-0");
    assert_eq!(s.view_height(), 5, "the rows above the frame");
    s.view(ViewOp::HalfUp).unwrap();
    s.draw_frame(&floating(40, 3), None).unwrap();
    let back = grid(&replay(&buf, 12, 40));
    assert_eq!(back[0], "line-030", "half of the 5 visible rows: {back:#?}");
    assert!(
        back[4].contains("Ctrl+End"),
        "the way back is visible: {back:#?}"
    );
    assert_eq!(back[5], "─".repeat(40), "{back:#?}");
}

/// A selection never reaches the floating rows: a drag down onto them selects to the end of the
/// last visible line, and nothing on the area is drawn as the fill.
#[test]
fn a_selection_is_never_drawn_on_the_floating_rows() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(8)));
    s.draw_frame(&floating(40, 3), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 2,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 3, row: 6 });
    s.draw_frame(&floating(40, 3), None).unwrap();
    let p = replay(&buf, 12, 40);
    let lit = |row, col| p.screen().cell(row, col).is_some_and(filled);
    assert!(lit(2, 0) && lit(4, 7), "drawn as the fill above the area");
    assert!((5..12).all(|r| (0..40).all(|c| !lit(r, c))), "on the frame");
    select(&mut s, SelectOp::Release);
    let copied = s.take_copied().unwrap();
    assert_eq!(
        copied, "line-002\nline-003\nline-004",
        "to the last visible line"
    );
}

/// Streaming under a floating area scrolls only the rows above it: the region ends at the last
/// visible row, and the area is not rewritten.
#[test]
fn following_output_under_a_floating_area_scrolls_the_visible_rows_only() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(30)));
    s.draw_frame(&floating(40, 3), None).unwrap();
    let mark = buf.bytes().len();
    s.push(rows_of(&rows(1)));
    s.draw_frame(&floating(40, 3), None).unwrap();
    let out = String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned();
    assert!(out.contains("\u{1b}[1;5r\u{1b}[1S"), "{out:?}");
    assert!(!out.contains("item-"), "the area was rewritten: {out:?}");
    let g = grid(&replay(&buf, 12, 40));
    assert_eq!(g[4], "line-027", "the covered rows came up: {g:#?}");
    assert_eq!(g[6], "  item-0", "{g:#?}");
}

/// Under a floating area `PgDn` and `PgUp` page by half of what is SEEN, so no line is skipped: the
/// first line after a page down was on the screen before it (the last visible row being the way
/// back to the tail), and a page up comes back to where it started.
#[test]
fn paging_under_a_floating_area_skips_no_line() {
    let (mut s, buf) = screen(40, 12);
    s.push(rows_of(&rows(40)));
    s.draw_frame(&floating(40, 3), None).unwrap();
    s.view(ViewOp::Top).unwrap();
    s.draw_frame(&floating(40, 3), None).unwrap();
    let before = grid(&replay(&buf, 12, 40));
    assert_eq!(
        &before[..4],
        &["line-000", "line-001", "line-002", "line-003"]
    );
    assert!(before[4].contains("Ctrl+End"), "{before:#?}");
    s.view(ViewOp::HalfDown).unwrap();
    s.draw_frame(&floating(40, 3), None).unwrap();
    let after = grid(&replay(&buf, 12, 40));
    assert_eq!(after[0], "line-002", "half of 5 visible rows: {after:#?}");
    s.view(ViewOp::HalfUp).unwrap();
    s.draw_frame(&floating(40, 3), None).unwrap();
    assert_eq!(grid(&replay(&buf, 12, 40))[0], "line-000");
}

/// The case the fill exists for: a user block is reverse video already, so a reversed selection
/// over it could not be seen. Selected, the block's text cells are the fill behind the terminal's
/// foreground, not reversed; the rows around it are filled the same way. Its `▌` bar, its gutter
/// and its padding are never copied, so never lit (copy-joins: what is not copied is not
/// selected).
#[test]
fn a_selection_over_a_user_block_is_the_fill_not_reverse_video() {
    let (mut s, buf) = mouse_screen(40, 12);
    s.push(rows_of(&rows(2)));
    s.push(vec![crate::ui::block::Block::laid(
        crate::ui::block::UserBlock::new("hello there", None),
    )]);
    s.push(rows_of(&rows(2)));
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 12, 40);
    let at = grid(&p)
        .iter()
        .position(|r| r.starts_with("▌ hello there"))
        .expect("the user block's row");
    let row = u16::try_from(at).unwrap();
    assert!(
        p.screen().cell(row, 4).is_some_and(vt100::Cell::inverse),
        "a user block is reverse video"
    );
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    select(
        &mut s,
        SelectOp::Drag {
            col: 5,
            row: row + 1,
        },
    );
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 12, 40);
    let lit = |r, c| p.screen().cell(r, c).is_some_and(filled);
    assert!(lit(0, 0) && lit(1, 3), "the rows above");
    assert!(
        (2..13).all(|c| lit(row, c)),
        "the block's text: the fill, not reversed"
    );
    assert!(
        !lit(row, 0) && !lit(row, 1),
        "the bar and the gutter are not lit"
    );
    assert!((13..40).all(|c| !lit(row, c)), "the padding is not lit");
}

/// A reply's blocks pushed at 40 columns, the whole conversation dragged over, drawn: the
/// replayed screen's rows and which of their cells are lit.
fn lit_after_dragging_over(md: &str) -> (Vec<String>, Vec<Vec<bool>>) {
    let (mut s, buf) = mouse_screen(40, 24);
    s.push(crate::ui::testutil::markdown_blocks(md));
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: 0,
            row: 0,
            clicks: 1,
        },
    );
    select(&mut s, SelectOp::Drag { col: 39, row: 19 });
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 24, 40);
    let lit = (0..20)
        .map(|r| {
            (0..40)
                .map(|c| p.screen().cell(r, c).is_some_and(filled))
                .collect()
        })
        .collect();
    (grid(&p)[..20].to_vec(), lit)
}

/// A list's blocks pushed at 40 columns, dragged from screen (row, col) `from` to `to` and
/// released: what the release copied, and for each screen row the columns lit while the
/// selection was drawn.
fn drag_list(md: &str, from: (u16, u16), to: (u16, u16)) -> (String, Vec<Vec<usize>>) {
    let (mut s, buf) = mouse_screen(40, 24);
    s.push(crate::ui::testutil::markdown_blocks(md));
    s.draw_frame(&frame(40), None).unwrap();
    select(
        &mut s,
        SelectOp::Press {
            col: from.1,
            row: from.0,
            clicks: 1,
        },
    );
    select(
        &mut s,
        SelectOp::Drag {
            col: to.1,
            row: to.0,
        },
    );
    s.draw_frame(&frame(40), None).unwrap();
    let p = replay(&buf, 24, 40);
    let lit = (0..20)
        .map(|r| {
            (0..40)
                .filter(|&c| p.screen().cell(r, c).is_some_and(filled))
                .map(usize::from)
                .collect()
        })
        .collect();
    select(&mut s, SelectOp::Release);
    let copied = s.take_copied().expect("the drag copies");
    assert!(!copied.contains('\t'), "never a tab: {copied:?}");
    (copied, lit)
}

/// The owner's case (copy-list-prefix, 2026-12-06): a drag starting inside the first item's text
/// writes and lights that item's marker like every later item's — and, nested, its indent too.
/// What follows the prefix is only the text selected.
#[test]
fn a_drag_from_inside_the_first_items_text_writes_and_lights_its_marker() {
    let (copied, lit) = drag_list("- alpha\n- beta\n- gamma\n", (0, 3), (2, 39));
    assert_eq!(copied, "- lpha\n- beta\n- gamma");
    assert_eq!(
        lit[0],
        [0, 1, 3, 4, 5, 6],
        "the marker, then the text selected"
    );
    assert_eq!(lit[1], (0..6).collect::<Vec<_>>());

    let (copied, lit) = drag_list("- outer\n  - alpha\n- beta\n- gamma\n", (1, 5), (3, 39));
    assert_eq!(copied, "  - lpha\n- beta\n- gamma");
    assert_eq!(
        lit[1],
        [0, 1, 2, 3, 5, 6, 7, 8],
        "indent and marker, then the text"
    );
    assert!(lit[0].is_empty(), "the row above the drag");

    // A task box: written `- [ ] `, lit on the drawn marker's cells, `☐ `.
    let (copied, lit) = drag_list("- [ ] todo\n- [x] done\n", (0, 3), (1, 39));
    assert_eq!(copied, "- [ ] odo\n- [x] done");
    assert_eq!(lit[0], [0, 1, 3, 4, 5]);
}

/// Starting before the marker changes nothing: the same copy, each prefix column lit once.
#[test]
fn a_drag_from_before_the_marker_copies_and_lights_the_prefix_once() {
    let (copied, lit) = drag_list("- alpha\n- beta\n- gamma\n", (0, 0), (2, 39));
    assert_eq!(copied, "- alpha\n- beta\n- gamma");
    assert_eq!(lit[0], (0..7).collect::<Vec<_>>());

    let (copied, lit) = drag_list("- outer\n  - alpha\n- beta\n- gamma\n", (1, 0), (3, 39));
    assert_eq!(copied, "  - alpha\n- beta\n- gamma");
    assert_eq!(lit[1], (0..9).collect::<Vec<_>>());
}

/// A nested item that is the shallowest one reached: the dedent takes its whole indent off, so
/// none is written and none is lit — only its marker and text, like its sibling's.
#[test]
fn a_dedented_nested_item_writes_and_lights_no_indent() {
    let (copied, lit) = drag_list("- outer\n  - alpha\n  - beta\n", (1, 5), (2, 39));
    assert_eq!(copied, "- lpha\n- beta");
    assert_eq!(lit[1], [2, 3, 5, 6, 7, 8]);
    assert_eq!(lit[2], (2..8).collect::<Vec<_>>());
}

/// The pad that right-aligns ` 1.` beside `10.` is alignment, not content: never written, never
/// lit — so a nested item's lit prefix is two spans, its indent and its marker.
#[test]
fn the_alignment_pad_of_a_number_is_never_lit() {
    let (copied, lit) = drag_list("1. alpha\n10. beta\n", (0, 5), (1, 39));
    assert_eq!(copied, "1. lpha\n10. beta");
    assert_eq!(lit[0], [1, 2, 3, 5, 6, 7, 8]);
    assert_eq!(lit[1], (0..8).collect::<Vec<_>>());

    let (copied, lit) = drag_list("- outer\n  1. alpha\n  10. beta\n- end\n", (1, 0), (3, 39));
    assert_eq!(copied, "  1. alpha\n  10. beta\n- end");
    assert_eq!(
        lit[1],
        [0, 1, 3, 4, 5, 6, 7, 8, 9, 10],
        "column 2, the pad, dark"
    );
    assert_eq!(lit[2], (0..10).collect::<Vec<_>>());
}

/// One item alone copies as drawn, unchanged: the marker whole or not at all, the nesting indent
/// neither copied nor lit.
#[test]
fn one_item_alone_copies_as_drawn() {
    let md = "- outer\n  - alpha\n  - beta\n";
    let (copied, lit) = drag_list(md, (1, 0), (1, 39));
    assert_eq!(copied, "• alpha");
    assert_eq!(lit[1], (2..9).collect::<Vec<_>>());
    let (copied, lit) = drag_list(md, (1, 3), (1, 39));
    assert_eq!(copied, "alpha", "from inside the marker: no marker");
    assert_eq!(lit[1], (4..9).collect::<Vec<_>>());
    let (copied, lit) = drag_list(md, (1, 5), (1, 39));
    assert_eq!(copied, "lpha");
    assert_eq!(lit[1], (5..9).collect::<Vec<_>>());
}

/// The columns of `row` that hold a glyph (not a blank).
fn glyphs(row: &str) -> Vec<usize> {
    row.chars()
        .enumerate()
        .filter(|(_, c)| *c != ' ')
        .map(|(i, _)| i)
        .collect()
}

/// A quote's `│ ` is never copied, so never lit — two bars on a nested quote's rows — while every
/// glyph of its text is.
#[test]
fn a_drag_over_a_quote_lights_no_bar() {
    let (rows, lit) = lit_after_dragging_over(
        "> a quoted paragraph long enough to wrap at forty columns, yes\n>\n> > inner\n",
    );
    let quoted: Vec<usize> = (0..rows.len())
        .filter(|&r| rows[r].starts_with('│'))
        .collect();
    assert!(quoted.len() >= 4, "{rows:#?}");
    for &r in &quoted {
        let bars = if rows[r].starts_with("│ │") { 4 } else { 2 };
        assert!(
            (0..bars).all(|c| !lit[r][c]),
            "row {r} lights a bar: {:?}",
            rows[r]
        );
        for c in glyphs(&rows[r]).into_iter().filter(|&c| c >= bars) {
            assert!(lit[r][c], "row {r} col {c} unlit: {:?}", rows[r]);
        }
    }
    assert!(rows.iter().any(|r| r.starts_with("│ │ inner")), "{rows:#?}");
}

/// A list item's wrapped continuation: its hanging indent is never lit, its text is; the item's
/// first row is lit from the bullet.
#[test]
fn a_drag_over_a_wrapped_list_item_lights_no_hanging_indent() {
    let (rows, lit) =
        lit_after_dragging_over("- a list item long enough to wrap at forty columns and more\n");
    assert!(rows[0].starts_with("• a list item"), "{rows:#?}");
    assert!(
        rows[1].starts_with("  ") && rows[1].trim() != "",
        "{rows:#?}"
    );
    assert!(lit[0][0], "the bullet is copied and lit");
    assert!(
        !lit[1][0] && !lit[1][1],
        "the indent is not lit: {:?}",
        rows[1]
    );
    for c in glyphs(&rows[1]) {
        assert!(lit[1][c], "col {c} unlit: {:?}", rows[1]);
    }
}

/// A code block's two-column margin is never lit; the code's own indentation is (it copies).
#[test]
fn a_drag_over_a_code_block_lights_no_margin() {
    let (rows, lit) = lit_after_dragging_over("```\nfn main() {\n    body();\n}\n```\n");
    assert_eq!(rows[..3], ["  fn main() {", "      body();", "  }"]);
    for r in 0..3 {
        assert!(!lit[r][0] && !lit[r][1], "row {r} lights the margin");
        for c in glyphs(&rows[r]) {
            assert!(lit[r][c], "row {r} col {c} unlit");
        }
    }
    assert!((2..6).all(|c| lit[1][c]), "the code's own indent is lit");
}

/// A display-math block's two-column margin is decoration, as a code block's is: a drag over it
/// lights none of it, and every glyph of the formula.
#[test]
fn a_drag_over_a_math_block_lights_no_margin() {
    let (rows, lit) = lit_after_dragging_over("$$\n\\frac{a+b}{c}\n$$\n");
    let math: Vec<usize> = (0..rows.len())
        .filter(|&r| !rows[r].trim().is_empty())
        .collect();
    assert!(math.len() > 1, "{rows:#?}");
    for &r in &math {
        assert!(rows[r].starts_with("  "), "{rows:#?}");
        assert!(!lit[r][0] && !lit[r][1], "row {r} lights the margin");
        for c in glyphs(&rows[r]) {
            assert!(lit[r][c], "row {r} col {c} unlit: {:?}", rows[r]);
        }
    }
}

/// A loose list's spacer row copies nothing, so a drag over it lights nothing there; the items'
/// markers and text are lit.
#[test]
fn a_drag_over_a_loose_list_lights_no_spacer_row() {
    let (rows, lit) = lit_after_dragging_over("- alpha\n\n- beta\n");
    assert_eq!(rows[..3], ["• alpha", "", "• beta"]);
    assert!(lit[1].iter().all(|l| !l), "the spacer row lights nothing");
    for r in [0, 2] {
        for c in glyphs(&rows[r]) {
            assert!(lit[r][c], "row {r} col {c} unlit");
        }
    }
}

/// A table lights its cells' text only: no border glyph, no rule row, no cell padding.
#[test]
fn a_drag_over_a_table_lights_only_the_cells_text() {
    let (rows, lit) = lit_after_dragging_over("| a | bb |\n|---|---|\n| 1 | 22 |\n");
    assert_eq!(
        rows[..5],
        [
            "┌─────┬─────┐",
            "│ a   │ bb  │",
            "├─────┼─────┤",
            "│ 1   │ 22  │",
            "└─────┴─────┘"
        ]
    );
    for r in [0, 2, 4] {
        assert!(lit[r].iter().all(|l| !l), "border row {r} lights a cell");
    }
    for r in [1, 3] {
        let text: Vec<usize> = rows[r]
            .chars()
            .enumerate()
            .filter(|(_, c)| c.is_alphanumeric())
            .map(|(i, _)| i)
            .collect();
        let on: Vec<usize> = (0..40).filter(|&c| lit[r][c]).collect();
        assert_eq!(on, text, "row {r}: only the cells' text: {:?}", rows[r]);
    }
}

/// With colour off the fill would be dropped like every colour, so a selected cell is reverse
/// video — the one marker left; with it on the reverse goes and the fill comes.
#[test]
fn a_selected_cell_is_reversed_with_colour_off_and_filled_with_it_on() {
    use ratatui::buffer::Cell;
    use ratatui::style::{Color, Modifier};
    let mut off = Cell::default();
    super::select_cell(&mut off, false);
    assert!(off.modifier.contains(Modifier::REVERSED));
    assert_eq!(off.bg, Color::Reset);
    let mut on = Cell::default();
    on.modifier.insert(Modifier::REVERSED);
    super::select_cell(&mut on, true);
    assert!(!on.modifier.contains(Modifier::REVERSED));
    assert_eq!(on.bg, Color::Indexed(243));
}

/// `suspend` is `lend` + the stop + `reclaim`: lending writes, byte for byte, what a suspend
/// writes (mouse off, the main screen with the cursor shown, paste and focus reporting off), a
/// test's screen reclaims without a byte, and the next frame enters the alternate screen again
/// and paints every cell.
#[cfg(unix)]
#[test]
fn lend_and_reclaim_write_what_suspend_writes() {
    let run = |split: bool| {
        let (mut s, buf) = mouse_screen(40, 12);
        s.push(rows_of(&rows(3)));
        s.draw_frame(&frame(40), None).unwrap();
        let mark = buf.bytes().len();
        let size = if split {
            s.lend(true).unwrap();
            let lent = buf.bytes().len();
            let size = s.reclaim(true).unwrap();
            assert_eq!(buf.bytes().len(), lent, "a test's screen reclaims silently");
            size
        } else {
            s.suspend(true).unwrap()
        };
        assert_eq!(size, None);
        let handed = buf.bytes()[mark..].to_vec();
        let mark = buf.bytes().len();
        s.draw_frame(&frame(40), None).unwrap();
        (handed, buf.bytes()[mark..].to_vec(), replay(&buf, 12, 40))
    };
    let (suspended, back, _) = run(false);
    let (lent, back_split, p) = run(true);
    let mut want = MOUSE_OFF.to_vec();
    want.extend_from_slice(LEAVE);
    want.extend_from_slice(b"\x1b[?2004l");
    want.extend_from_slice(crate::ui::runtime::osc::CSI_FOCUS_OFF.as_bytes());
    assert_eq!(suspended, want);
    assert_eq!(lent, suspended);
    assert_eq!(back_split, back);
    assert!(has(&back, b"\x1b[?1049h") && has(&back, MOUSE_ON));
    assert!(grid(&p).iter().any(|r| r == "line-002"), "repainted whole");

    let (mut s, buf) = mouse_screen(40, 12);
    s.lend(false).unwrap();
    assert_eq!(
        buf.bytes(),
        b"\x1b[?2004l",
        "off the alternate screen: only the modes"
    );
}

/// A wrapped first item dragged from the row its text wrapped onto: the copy opens there, so the
/// item's prefix is completed (`- `) and the copy stays a list. The marker is on the row above,
/// outside the selection, so it is not lit — the one exception to "what is not copied is not
/// selected"; the hanging indent of the row dragged is not lit either.
#[test]
fn a_drag_from_a_wrapped_first_items_second_row_completes_its_prefix() {
    let md = "- alpha bravo charlie delta echo foxtrot golf hotel india\n- beta\n";
    let (copied, lit) = drag_list(md, (1, 3), (2, 39));
    assert_eq!(copied, "- olf hotel india\n- beta");
    assert!(lit[0].is_empty(), "the row above: the marker is not lit");
    assert_eq!(
        lit[1],
        (3..18).collect::<Vec<_>>(),
        "the text dragged, no indent"
    );
    assert_eq!(lit[2], (0..6).collect::<Vec<_>>());
}

/// A quote holding two lists: each list decides its form alone. One item of each reached: both as
/// drawn. Two of the first and one of the second: the first in markdown form, the second as drawn
/// — in one block.
#[test]
fn each_list_of_a_quote_decides_its_own_form() {
    let md = "> - a\n> - b\n>\n> mid\n>\n> - c\n> - d\n";
    let (copied, lit) = drag_list(md, (1, 2), (5, 39));
    assert_eq!(copied, "• b\n\nmid\n\n• c");
    assert_eq!(lit[1], [2, 3, 4]);
    assert_eq!(lit[5], [2, 3, 4]);

    let (copied, lit) = drag_list(md, (0, 4), (5, 39));
    assert_eq!(
        copied, "- a\n- b\n\nmid\n\n• c",
        "one list markdown, the other as drawn"
    );
    assert_eq!(
        lit[0],
        [2, 3, 4],
        "the marker completed and lit, the bar not"
    );
    assert_eq!(lit[5], [2, 3, 4]);
}

/// A loose item's second paragraph in markdown form is written two spaces in — it needs them to
/// stay in the item — and those two columns are lit: the fill lights what the copy writes.
#[test]
fn a_loose_items_second_paragraph_lights_the_indent_it_writes() {
    let (copied, lit) = drag_list("- one\n\n  more\n- two\n", (0, 0), (4, 39));
    assert_eq!(copied, "- one\n\n  more\n- two");
    assert_eq!(
        lit[2],
        (0..6).collect::<Vec<_>>(),
        "the two spaces written, then the text"
    );
    assert!(lit[3].is_empty(), "the spacer row");
}

// --- hyperlinks: OSC 8 around their cells, and the mouse on them --------------------------------

use std::time::{Duration, Instant};

use crate::markdown::hyperlink;
use crate::ui::testutil::linked_cells;

const DOCS: &str = "https://example.com/docs";

/// Each row's links as drawn, `"3-6 url"` by inclusive columns — checked cell by cell against what
/// the screen itself hit-tests.
fn links_on(s: &Screen<SharedBuf>, buf: &SharedBuf) -> Vec<Vec<String>> {
    let Size { width, height } = s.size();
    let cells = linked_cells(&buf.bytes(), width, height);
    let mut out = Vec::new();
    for (y, row) in cells.iter().enumerate() {
        let mut runs: Vec<(usize, usize, &str)> = Vec::new();
        for (x, url) in row.iter().enumerate() {
            let known = s
                .term
                .backend()
                .links
                .at(u16::try_from(x).unwrap(), u16::try_from(y).unwrap());
            assert_eq!(url.as_deref(), known.map(|u| &**u), "cell ({x}, {y})");
            let Some(url) = url else { continue };
            match runs.last_mut() {
                Some((_, to, u)) if *to + 1 == x && u == url => *to = x,
                _ => runs.push((x, x, url)),
            }
        }
        out.push(
            runs.iter()
                .map(|(a, b, u)| format!("{a}-{b} {u}"))
                .collect(),
        );
    }
    out
}

/// The bytes a draw of `s` adds.
fn drawn(s: &mut Screen<SharedBuf>, buf: &SharedBuf) -> String {
    let mark = buf.bytes().len();
    let w = usize::from(s.size().width);
    s.draw_frame(&frame(w), None).unwrap();
    String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned()
}

/// A link is opened once before its cells and closed after them, whatever styles its text has; a
/// frame without one writes no OSC 8 at all.
#[test]
fn a_link_is_written_as_one_osc_8_around_its_cells() {
    let (mut s, buf) = screen(40, 12);
    let first = drawn(&mut s, &buf);
    assert!(!first.contains("\x1b]8;"), "{first:?}");
    let link = hyperlink(DOCS, "a \x1b[1mb\x1b[0m", true);
    s.push(rows_of(&[format!("see {link} now")]));
    let out = drawn(&mut s, &buf);
    assert_eq!(
        out.matches(&format!("\x1b]8;;{DOCS}\x1b\\")).count(),
        1,
        "{out:?}"
    );
    assert_eq!(out.matches("\x1b]8;;\x1b\\").count(), 1, "{out:?}");
    assert_eq!(links_on(&s, &buf)[0], [format!("4-6 {DOCS}")]);
    assert_eq!(grid(&replay(&buf, 12, 40))[0], "see a b now");
}

/// Wide characters: a link covers both columns of each, also where the wrap leaves the last column
/// of a row empty; its continuation rows are links on their own — after a scroll that puts the
/// first of them off the screen, and wrapped anew at another width.
#[test]
fn a_wrapped_link_of_wide_characters_covers_every_row() {
    let (mut s, buf) = screen(11, 12);
    let link = hyperlink(DOCS, "中文链接一二三四", true);
    s.push(rows_of(&[format!("ab {link} z")]));
    s.push(rows_of(&rows(6)));
    drawn(&mut s, &buf);
    // Eight visible rows, all in use.
    let g = grid(&replay(&buf, 12, 11));
    assert_eq!(&g[..2], ["ab 中文链接", "一二三四 z"], "{g:#?}");
    let l = links_on(&s, &buf);
    assert_eq!(l[0], [format!("3-10 {DOCS}")]);
    assert_eq!(l[1], [format!("0-7 {DOCS}")]);
    assert!(l[2..].iter().all(Vec::is_empty), "{l:#?}");

    // The frame after a link's first may write its cells once more.
    drawn(&mut s, &buf);
    s.push(rows_of(&rows(1)));
    let out = drawn(&mut s, &buf);
    assert!(out.contains("\x1b[1S"), "one scroll of the region: {out:?}");
    assert!(
        !out.contains(DOCS),
        "the link moved with its cells: {out:?}"
    );
    let l = links_on(&s, &buf);
    assert_eq!(l[0], [format!("0-7 {DOCS}")], "the continuation alone");
    assert!(l[1..].iter().all(Vec::is_empty), "{l:#?}");

    s.view(ViewOp::HalfUp).unwrap();
    drawn(&mut s, &buf);
    assert_eq!(links_on(&s, &buf)[0], [format!("3-10 {DOCS}")]);

    s.resize(Size::new(10, 16));
    // The emulator's own resize is not under test: what it shows is what comes after.
    let resized = SharedBuf::default();
    let out = drawn(&mut s, &buf);
    std::io::Write::write_all(&mut resized.clone(), out.as_bytes()).unwrap();
    let l = links_on(&s, &resized);
    assert_eq!(
        l[0],
        [format!("3-8 {DOCS}")],
        "a wide character does not fit in column 9"
    );
    assert_eq!(l[1], [format!("0-9 {DOCS}")]);
}

/// A redraw of a part of a link opens and closes it around that part; one that takes the link
/// away, or puts another under the same text, rewrites the cells although their text is the same —
/// a wide character's second column and an unstyled blank among them.
#[test]
fn a_partial_redraw_keeps_links_right_and_leaves_none_behind() {
    let (mut s, buf) = screen(40, 12);
    let tail = |s: &mut Screen<SharedBuf>, text: String| {
        s.set_tail(Some(crate::ui::block::Block::Row(text)));
    };
    let other = "https://example.com/other";
    tail(&mut s, hyperlink(DOCS, "step 1 中 done", true));
    drawn(&mut s, &buf);
    tail(&mut s, hyperlink(DOCS, "step 2 中 done", true));
    let out = drawn(&mut s, &buf);
    assert_eq!(links_on(&s, &buf)[0], [format!("0-13 {DOCS}")]);
    // The second frame of a link may write its cells once more; the third writes what changed.
    tail(&mut s, hyperlink(DOCS, "step 3 中 done", true));
    let third = drawn(&mut s, &buf);
    assert!(
        third.contains(&format!("\x1b]8;;{DOCS}\x1b\\")),
        "{third:?}"
    );
    assert!(!third.contains("done"), "only the digit: {out:?} {third:?}");
    assert_eq!(links_on(&s, &buf)[0], [format!("0-13 {DOCS}")]);

    tail(&mut s, hyperlink(other, "step 3 中 done", true));
    drawn(&mut s, &buf);
    assert_eq!(
        links_on(&s, &buf)[0],
        [format!("0-13 {other}")],
        "another link"
    );
    tail(
        &mut s,
        format!("step {} x  done", hyperlink(other, "3", true)),
    );
    drawn(&mut s, &buf);
    assert_eq!(links_on(&s, &buf)[0], [format!("5-5 {other}")]);
    tail(&mut s, "step 3 x  done".to_owned());
    drawn(&mut s, &buf);
    assert!(links_on(&s, &buf).iter().all(Vec::is_empty));
    assert_eq!(grid(&replay(&buf, 12, 40))[0], "step 3 x  done");
    drawn(&mut s, &buf);
    let quiet = drawn(&mut s, &buf);
    assert!(!quiet.contains("step"), "settled: {quiet:?}");
}

/// The frame drawn over a link hides it, for the terminal and for the mouse; the write-out and the
/// way back repaint it.
#[test]
fn a_covered_link_is_gone_and_comes_back_with_its_row() {
    let (mut s, buf) = screen(40, 12);
    let mut lines = rows(7);
    lines.push(hyperlink(DOCS, "docs", true));
    s.push(rows_of(&lines));
    drawn(&mut s, &buf);
    assert_eq!(links_on(&s, &buf)[7], [format!("0-3 {DOCS}")]);
    s.draw_frame(&floating(40, 2), None).unwrap();
    assert!(links_on(&s, &buf).iter().all(Vec::is_empty));
    drawn(&mut s, &buf);
    assert_eq!(links_on(&s, &buf)[7], [format!("0-3 {DOCS}")]);
    s.view(ViewOp::Dump).unwrap();
    s.view(ViewOp::Return).unwrap();
    let out = drawn(&mut s, &buf);
    assert_eq!(out.matches(DOCS).count(), 1, "{out:?}");
    assert_eq!(links_on(&s, &buf)[7], [format!("0-3 {DOCS}")]);
}

/// A press and its release on screen row 0, as the mouse routes a plain click.
fn click_at(s: &mut Screen<SharedBuf>, col: u16, clicks: u8, due: Option<Instant>) {
    let row = 0;
    select(s, SelectOp::Press { col, row, clicks });
    select(s, SelectOp::Release);
    if let Some(due) = due {
        s.view(ViewOp::Click { col, row, due }).unwrap();
    }
}

/// A click's link is due when it was told to be and not before; a second press on the cell takes
/// it back, even after new output moved the text away from under it; one on another link does not.
#[test]
fn a_clicked_link_waits_for_a_second_press() {
    let (mut s, buf) = mouse_screen(40, 12);
    let other = "mailto:a@example.com";
    let (a, b) = (
        hyperlink(DOCS, "docs", true),
        hyperlink(other, "mail", true),
    );
    s.push(rows_of(&[format!("{a} {b}")]));
    s.push(rows_of(&rows(7)));
    drawn(&mut s, &buf);
    let now = Instant::now();
    let due = now + Duration::from_millis(500);
    let urls = |v: Vec<std::sync::Arc<str>>| v.iter().map(ToString::to_string).collect::<Vec<_>>();

    click_at(&mut s, 1, 1, Some(due));
    assert_eq!(s.next_due(), Some(due));
    assert!(s.take_due(now).is_empty(), "not yet");
    assert_eq!(urls(s.take_due(due)), [DOCS]);
    assert_eq!(
        (s.next_due(), s.take_copied()),
        (None, None),
        "once, and nothing copied"
    );

    click_at(&mut s, 1, 1, Some(due));
    click_at(&mut s, 2, 1, Some(due));
    click_at(&mut s, 6, 1, Some(due));
    assert_eq!(
        urls(s.take_due(due)),
        [DOCS, other],
        "a link twice is one opening"
    );

    click_at(&mut s, 1, 1, Some(due));
    s.push(rows_of(&rows(3)));
    drawn(&mut s, &buf);
    click_at(&mut s, 1, 2, None);
    assert!(s.take_due(due).is_empty(), "a double-click opens nothing");
}

/// The rows the markdown renderer writes for `src`, its links' addresses hidden where they may be
/// (`hide`: what `app::hyperlinks` decides).
fn markdown_rows(src: &str, hide: bool) -> Vec<String> {
    use crate::markdown::{CodeTheme, Fragment, RenderOptions, Sink, Writer};
    struct Text(SharedBuf);
    impl Sink for Text {
        fn write(&mut self, rendered: &str) {
            std::io::Write::write_all(&mut self.0, rendered.as_bytes()).unwrap();
        }
        fn write_block(&mut self, block: Fragment) {
            let text = block.render(self.width());
            self.write(&text);
        }
        fn width(&self) -> usize {
            80
        }
    }
    let out = SharedBuf::default();
    let opts = RenderOptions {
        color: true,
        code_theme: CodeTheme::Monokai,
        hide_link_urls: hide,
    };
    let mut w = Writer::new(Box::new(Text(out.clone())), opts);
    w.write(src.as_bytes());
    w.flush();
    let text = String::from_utf8(out.bytes()).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// What the terminal receives where addresses are hidden and where they are not: the hyperlink on
/// the text's cells both times, the address on screen only the second — and always for a link the
/// mouse leaves alone.
#[test]
fn a_hidden_address_leaves_the_hyperlink_and_a_click_as_they_are() {
    let src = "see [docs](https://example.com/docs) and [src](a/b.rs)";
    for (hide, row, file_at) in [
        (true, "see docs and src (a/b.rs)", 13),
        (
            false,
            "see docs (https://example.com/docs) and src (a/b.rs)",
            40,
        ),
    ] {
        let (mut s, buf) = mouse_screen(80, 12);
        s.push(rows_of(&markdown_rows(src, hide)));
        drawn(&mut s, &buf);
        assert_eq!(grid(&replay(&buf, 12, 80))[0], row);
        assert_eq!(
            links_on(&s, &buf)[0],
            [
                format!("4-7 {DOCS}"),
                format!("{file_at}-{} a/b.rs", file_at + 2)
            ]
        );
        assert_eq!(s.link_at(5, 0).as_deref(), Some(DOCS));
        assert_eq!(s.link_at(file_at, 0), None);
        // The write-out has the same text.
        let mark = buf.bytes().len();
        s.view(ViewOp::Dump).unwrap();
        let out = String::from_utf8_lossy(&buf.bytes()[mark..]).into_owned();
        let written = out.lines().find(|l| l.starts_with("see ")).unwrap();
        assert_eq!(crate::text::ansi::strip_ansi(written), row, "{out:?}");
    }
}

/// What a click opens and a right-click copies is the address the renderer read: balanced
/// parentheses are part of it, a title is not.
#[test]
fn a_click_and_a_right_click_take_the_address_the_renderer_read() {
    for (src, url) in [
        (
            "[Rust](https://en.wikipedia.org/wiki/Rust_(language))",
            "https://en.wikipedia.org/wiki/Rust_(language)",
        ),
        (r#"[text](https://a.com "title")"#, "https://a.com"),
    ] {
        let (mut s, buf) = mouse_screen(80, 12);
        s.push(rows_of(&markdown_rows(src, true)));
        drawn(&mut s, &buf);
        assert_eq!(s.link_at(1, 0).as_deref(), Some(url), "{src}");
        let due = Instant::now();
        click_at(&mut s, 1, 1, Some(due));
        let opened = s.take_due(due);
        assert_eq!(opened.iter().map(|u| &**u).collect::<Vec<_>>(), [url]);
    }
}

/// Both gestures are for web and mail links; a file's still has its OSC 8. Off a link a right-click
/// copies nothing.
#[test]
fn only_web_links_take_a_click_or_a_right_click() {
    let (mut s, buf) = mouse_screen(40, 12);
    let file = hyperlink("file:///tmp/a.png", "a.png", true);
    s.push(rows_of(&[format!(
        "{file} {}",
        hyperlink(DOCS, "docs", true)
    )]));
    drawn(&mut s, &buf);
    assert_eq!(
        links_on(&s, &buf)[0],
        ["0-4 file:///tmp/a.png".to_owned(), format!("6-9 {DOCS}")]
    );
    let now = Instant::now();
    for col in [2, 5, 20] {
        click_at(&mut s, col, 1, Some(now));
        assert!(s.take_due(now).is_empty(), "column {col}");
        s.view(ViewOp::CopyLink { col, row: 0 }).unwrap();
        assert_eq!(s.take_copied(), None, "column {col}");
    }
    s.view(ViewOp::CopyLink { col: 9, row: 0 }).unwrap();
    assert_eq!(s.take_copied().as_deref(), Some(DOCS));
    assert!(s.copied_link());
}
