#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The conversation search on the full screen, replayed through vt100: the View panel's JUMP cases
//! (`surface/search/view_search_tests.rs`) carried onto the buffer — the first jump centred, n/p
//! wrapping, the walker holding its hit through new output, Esc's way back, a new query from the
//! walker, the highlight living and leaving with the search, a wrapped row counted by its lines, the
//! counter — and what only the buffer has: a jump while following the tail, a hit 500 screens back
//! and the exact way back from it, a query that matches nothing, a hit that straddles a wrap.

use ratatui::layout::Size;

/// Committed rows as the buffer's blocks.
fn rows_of(lines: &[String]) -> Vec<crate::ui::block::Block> {
    crate::ui::block::Block::rows(lines.iter().cloned())
}

use super::SearchOp;
use crate::ui::render::frame::FrameView;
use crate::ui::render::theme::{search_cur, search_hit};
use crate::ui::runtime::screen::{Prompt, Screen, ViewOp};
use crate::ui::testutil::SharedBuf;

const W: u16 = 40;
const H: u16 = 12;

fn frame() -> FrameView {
    FrameView {
        lit: Vec::new(),
        float: 0,
        rows: vec![
            "─".repeat(40),
            String::new(),
            "─".repeat(40),
            "status".to_owned(),
        ],
        cursor: Some((0, 1)),
        map: crate::ui::render::frame::FrameMap::default(),
    }
}

struct T {
    s: Screen<SharedBuf>,
    buf: SharedBuf,
    query: String,
    typing: bool,
}

impl T {
    fn new(rows: &[String]) -> Self {
        let buf = SharedBuf::default();
        let mut s = Screen::new(buf.clone(), Size::new(W, H), false, false).unwrap();
        s.push(rows_of(rows));
        s.draw_frame(&frame(), None).unwrap();
        Self {
            s,
            buf,
            query: String::new(),
            typing: false,
        }
    }

    fn op(&mut self, op: SearchOp) {
        match &op {
            SearchOp::Open => {
                self.typing = true;
                self.query.clear();
            }
            SearchOp::Query(q) => self.query.clone_from(q),
            SearchOp::Accept | SearchOp::Cancel => self.query.clear(),
            SearchOp::Step(_) => {}
        }
        self.s.view(ViewOp::Search(op)).unwrap();
        self.draw();
    }

    /// Types `q` and presses Enter: the walker applied.
    fn search(&mut self, q: &str) {
        self.op(SearchOp::Open);
        self.op(SearchOp::Query(q.to_owned()));
        self.typing = false;
        self.draw();
    }

    fn draw(&mut self) {
        let on = !self.query.is_empty() || self.typing;
        let prompt = on.then(|| Prompt {
            text: self.query.clone(),
            cursor: self.typing.then_some(self.query.len()),
        });
        self.s.draw_frame(&frame(), prompt.as_ref()).unwrap();
    }

    fn parser(&self) -> vt100::Parser {
        let mut p = vt100::Parser::new(H, W, 0);
        p.process(&self.buf.bytes());
        p
    }

    fn grid(&self) -> Vec<String> {
        let p = self.parser();
        p.screen()
            .rows(0, W)
            .map(|r| r.trim_end().to_owned())
            .collect()
    }

    /// The viewport's rows (the frame's four and the search line aside).
    fn view(&self) -> Vec<String> {
        self.grid()[..usize::from(H) - 5].to_vec()
    }

    /// Whether the cell at (row, col) is lit: the selection's fill, not reversed (a highlight).
    fn lit(&self, row: u16, col: u16) -> bool {
        self.parser()
            .screen()
            .cell(row, col)
            .is_some_and(|c| c.bgcolor() == vt100::Color::Idx(243) && !c.inverse())
    }
}

fn rows(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("line-{i:05}")).collect()
}

/// `rows(n)` with `word` written into rows `at`.
fn rows_with(n: usize, word: &str, at: &[usize]) -> Vec<String> {
    let mut r = rows(n);
    for &i in at {
        r[i] = format!("line-{i:05} {word}");
    }
    r
}

#[test]
fn a_query_rides_to_the_nearest_hit_above_the_view_centred() {
    let mut t = T::new(&rows_with(200, "needle", &[20, 120, 150]));
    t.search("needle");
    let v = t.view();
    assert!(
        v[4].starts_with("line-00150 needle"),
        "centred on the nearest hit above: {v:#?}"
    );
    assert!(
        t.grid()[7].contains("3/3"),
        "the third hit in document order: {:?}",
        t.grid()[7]
    );
}

#[test]
fn n_and_p_walk_the_hits_and_wrap_at_both_ends() {
    let mut t = T::new(&rows_with(200, "needle", &[20, 120, 150]));
    t.search("needle");
    t.op(SearchOp::Step(1)); // past the last: the first
    assert!(
        t.view()[4].starts_with("line-00020 needle"),
        "{:#?}",
        t.view()
    );
    assert!(t.grid()[7].contains("1/3"));
    t.op(SearchOp::Step(-1)); // before the first: the last
    assert!(t.view()[4].starts_with("line-00150 needle"));
    t.op(SearchOp::Step(-1));
    assert!(t.view()[4].starts_with("line-00120 needle"));
    assert!(t.grid()[7].contains("2/3"));
}

#[test]
fn a_hit_500_screens_back_and_esc_returns_exactly_where_the_view_was() {
    // 500 screens of 7 lines, one hit near the start; the view scrolled back a little first.
    let mut t = T::new(&rows_with(3600, "faraway", &[10]));
    t.s.view(ViewOp::HalfUp).unwrap();
    t.s.view(ViewOp::HalfUp).unwrap();
    t.draw();
    let before = t.view();
    t.search("faraway");
    assert!(
        t.view()[4].starts_with("line-00010 faraway"),
        "{:#?}",
        t.view()
    );
    t.op(SearchOp::Cancel);
    assert_eq!(t.view(), before, "Esc came back somewhere else");
    // From the tail, Esc comes back to the tail — following again.
    t.s.view(ViewOp::Bottom).unwrap();
    t.draw();
    let tail = t.view();
    t.search("faraway");
    t.op(SearchOp::Cancel);
    assert_eq!(t.view(), tail);
    assert!(!t.s.paused(), "following again");
}

#[test]
fn esc_while_typing_also_goes_back() {
    let mut t = T::new(&rows_with(300, "needle", &[5]));
    let before = t.view();
    t.op(SearchOp::Open);
    t.op(SearchOp::Query("need".to_owned()));
    assert!(
        t.view()[4].starts_with("line-00005"),
        "the live query rode to the hit"
    );
    t.op(SearchOp::Cancel);
    assert_eq!(t.view(), before);
}

#[test]
fn a_query_that_matches_nothing_says_so_and_leaves_the_view_alone() {
    let mut t = T::new(&rows_with(300, "needle", &[5]));
    t.s.view(ViewOp::HalfUp).unwrap();
    t.draw();
    let before = t.view();
    t.op(SearchOp::Open);
    t.op(SearchOp::Query("needle".to_owned()));
    t.op(SearchOp::Query("needlex".to_owned()));
    assert_eq!(
        t.view(),
        before,
        "a query narrowed to nothing puts the view back"
    );
    assert!(t.grid()[7].contains("no match"), "{:?}", t.grid()[7]);
    t.op(SearchOp::Step(1));
    assert_eq!(t.view(), before, "n with no hit moves nothing");
}

#[test]
fn a_jump_while_following_leaves_the_tail_and_enter_stays_there() {
    let mut t = T::new(&rows_with(100, "needle", &[40]));
    assert!(!t.s.paused());
    t.search("needle");
    assert!(t.s.paused(), "the jump anchored the view");
    assert!(t.view()[4].starts_with("line-00040 needle"));
    t.op(SearchOp::Accept);
    assert!(
        t.view()[4].starts_with("line-00040 needle"),
        "Enter left the view on the hit"
    );
    assert!(
        t.grid()[7].contains("Ctrl+End"),
        "…with the way back: {:?}",
        t.grid()[7]
    );
}

#[test]
fn output_during_a_search_is_searched_and_the_walker_keeps_its_hit() {
    let mut t = T::new(&rows_with(100, "needle", &[10, 50]));
    t.search("needle");
    t.op(SearchOp::Step(-1)); // on l10
    assert!(t.grid()[7].contains("1/2"));
    t.s.push(rows_of(&rows_with(1, "needle", &[0]))); // a new row with a hit
    t.draw();
    assert!(
        t.view()[4].starts_with("line-00010 needle"),
        "the view did not move"
    );
    assert!(
        t.grid()[7].contains("1/3"),
        "the new row's hit counts: {:?}",
        t.grid()[7]
    );
}

#[test]
fn a_new_query_from_the_walker_keeps_the_way_back() {
    let mut t = T::new(&rows_with(300, "alpha beta", &[5, 200]));
    let before = t.view();
    t.search("alpha");
    t.op(SearchOp::Step(1));
    t.op(SearchOp::Open); // `/` again
    t.op(SearchOp::Query("beta".to_owned()));
    assert!(t.view()[4].starts_with("line-00200"));
    t.op(SearchOp::Cancel);
    assert_eq!(t.view(), before, "Esc goes back to before the FIRST query");
}

#[test]
fn hits_are_highlighted_the_current_one_brighter_and_they_go_with_the_search() {
    let mut t = T::new(&rows_with(50, "needle", &[20, 21]));
    t.search("needle");
    // l21 is the nearest above: current; l20 the other.
    let cur = (0..8)
        .find(|&r| t.view()[r].starts_with("line-00021"))
        .unwrap();
    let other = (0..8)
        .find(|&r| t.view()[r].starts_with("line-00020"))
        .unwrap();
    let col = u16::try_from("line-00021 ".len()).unwrap();
    assert!(t.lit(u16::try_from(cur).unwrap(), col));
    assert!(t.lit(u16::try_from(other).unwrap(), col));
    assert!(!t.lit(u16::try_from(cur).unwrap(), 0), "only the match");
    let fg = |r: usize| {
        t.parser()
            .screen()
            .cell(u16::try_from(r).unwrap(), col)
            .map(vt100::Cell::fgcolor)
    };
    assert_eq!(
        fg(cur),
        Some(vt100::Color::Idx(3)),
        "the current hit is yellow"
    );
    assert_eq!(fg(other), Some(vt100::Color::Default), "the other is not");
    t.op(SearchOp::Accept);
    let cur = (0..8)
        .find(|&r| t.view()[r].starts_with("line-00021"))
        .unwrap();
    assert!(
        !t.lit(u16::try_from(cur).unwrap(), col),
        "the highlight left with the search"
    );
}

#[test]
fn a_hit_that_straddles_a_wrap_is_found_lands_on_its_first_line_and_lights_both() {
    // 40 columns: the row wraps at 40, and "needle" starts at column 37 — `nee|dle`.
    let row = format!("{}needle and the rest", "x".repeat(37));
    let mut r = rows(100);
    r[30] = row;
    let mut t = T::new(&r);
    t.search("needle");
    let v = t.view();
    let first = (0..8)
        .find(|&i| v[i].ends_with("nee"))
        .expect("the row's first line");
    assert_eq!(v[first + 1], "dle and the rest", "{v:#?}");
    assert_eq!(first, 4, "centred on the line the match starts on: {v:#?}");
    let f = u16::try_from(first).unwrap();
    assert!(t.lit(f, 37) && t.lit(f, 39), "`nee` lit");
    assert!(t.lit(f + 1, 0) && t.lit(f + 1, 2), "`dle` lit");
    assert!(!t.lit(f + 1, 4), "and nothing past it");
}

#[test]
fn a_row_wrapped_into_many_lines_is_counted_by_them_when_centring() {
    // A hit in the 4th line of a long wrapped row lands on that line, centred.
    let long = format!("{}target{}", "y".repeat(130), "z".repeat(30));
    let mut r = rows(60);
    r[25] = long;
    let mut t = T::new(&r);
    t.search("target");
    let v = t.view();
    assert!(
        v[4].contains("target") || (v[4].contains("targ") || v[5].starts_with("et")),
        "{v:#?}"
    );
    assert!(
        v[4].starts_with("yyyyyyyyyy"),
        "the 4th line of the row (130 y's = 3 lines + 10): {v:#?}"
    );
}

#[test]
fn the_search_line_shows_the_query_and_the_cursor_sits_on_it_while_typing() {
    let mut t = T::new(&rows(30));
    t.op(SearchOp::Open);
    t.op(SearchOp::Query("lin".to_owned()));
    let line = &t.grid()[7];
    assert!(line.starts_with("/lin"), "{line:?}");
    let p = t.parser();
    assert_eq!(
        p.screen().cursor_position(),
        (7, 4),
        "the cursor after the query"
    );
}

#[test]
fn rows_the_cap_drops_take_their_hits_with_them() {
    let buf = SharedBuf::default();
    let mut s = Screen::new(buf, Size::new(W, H), false, false).unwrap();
    let mut conv = crate::ui::runtime::screen::conversation::Conversation::with_cap(10);
    conv.push(rows_of(&rows_with(10, "needle", &[1, 8])));
    let mut search = super::Search::new(&conv, 9);
    search.set_query(&mut conv, "needle", 80);
    assert_eq!(search.status(), "2/2");
    conv.push(rows_of(&rows(5))); // l1 goes
    search.catch_up(&mut conv, 80);
    assert_eq!(search.status(), "1/1");
    drop(s.view(ViewOp::Bottom));
}

/// Search and the write-out stack: Ctrl+O with a search on writes the rows plain (no highlight), the
/// key after it comes back to the search as it was, and an exit with a search on writes plain rows too.
#[test]
fn a_write_out_during_a_search_writes_plain_rows_and_the_search_survives() {
    let mut t = T::new(&rows_with(50, "needle", &[20]));
    t.search("needle");
    let mark = t.buf.bytes().len();
    t.s.view(ViewOp::Dump).unwrap();
    let dumped = String::from_utf8_lossy(&t.buf.bytes()[mark..]).into_owned();
    assert!(
        dumped.contains("line-00020 needle\u{1b}[0m\r\n"),
        "the row, plain: {dumped:?}"
    );
    assert!(
        !dumped.contains(search_hit(true)) && !dumped.contains(search_cur(true)),
        "a highlight was written out"
    );
    t.s.view(ViewOp::Return).unwrap();
    t.draw();
    assert!(
        t.grid()[7].contains("1/1"),
        "the search is still on: {:?}",
        t.grid()[7]
    );
    t.s.push(rows_of(&rows_with(1, "needle", &[0])));
    t.draw();
    let mark = t.buf.bytes().len();
    t.s.leave().unwrap();
    let out = String::from_utf8_lossy(&t.buf.bytes()[mark..]).into_owned();
    assert!(
        out.contains("line-00000 needle\u{1b}[0m\r\n") && !out.contains(search_hit(true)),
        "{out:?}"
    );
}

/// A block whose layouts are counted.
struct Counted(std::sync::Arc<std::sync::atomic::AtomicUsize>, usize);

impl crate::ui::block::Layout for Counted {
    fn lines(&self, width: usize) -> Vec<crate::text::line::Line> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        vec![crate::text::line::Line::new(format!(
            "block {} needle {}",
            self.1,
            "x".repeat(width / 2)
        ))]
    }
}

/// The review's S1: after a width change a search lays out no block to scan — what it scans does
/// not depend on the width — and only the block a jump lands in is laid out at the new width.
#[test]
fn a_search_after_a_resize_lays_out_only_the_block_it_jumps_to() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let mut conv = crate::ui::runtime::screen::conversation::Conversation::new();
    conv.push(
        (0..1000)
            .map(|i| crate::ui::block::Block::laid(Counted(std::sync::Arc::clone(&calls), i)))
            .collect(),
    );
    let mut search = super::Search::new(&conv, 999);
    search.set_query(&mut conv, "needle", 80);
    assert_eq!(search.status(), "1000/1000");
    let at_80 = calls.load(Ordering::Relaxed);
    assert_eq!(
        at_80, 1000,
        "a block no draw reached is laid out once, by the first scan"
    );
    // The window narrows to 60: a new query and the catch-up scan again, nothing is laid out.
    search.catch_up(&mut conv, 60);
    search.set_query(&mut conv, "needle", 60);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        at_80,
        "a resize costs a search no layout"
    );
    let hit = search.current().unwrap();
    conv.jump_to(hit, search.query(), 60, 5);
    let laid = calls.load(Ordering::Relaxed) - at_80;
    assert!(
        (1..=5).contains(&laid),
        "the jump laid out its block and the 5-line viewport around it, nothing else: {laid}"
    );
}

/// The review's N1: the walk keeps WHICH occurrence it is on across a width change, and the line
/// it jumps to at the new width is the one that occurrence is on.
#[test]
fn the_walk_keeps_its_occurrence_across_a_width_change() {
    let mut conv = crate::ui::runtime::screen::conversation::Conversation::new();
    let row = format!("needle {} needle {} needle", "a".repeat(30), "b".repeat(30));
    conv.push(rows_of(&["before".to_owned(), row, "after".to_owned()]));
    let mut search = super::Search::new(&conv, 2);
    search.set_query(&mut conv, "needle", 100);
    assert_eq!(
        search.current(),
        Some((1, 2)),
        "parked on the last above: the third"
    );
    search.catch_up(&mut conv, 20);
    assert_eq!(
        search.current(),
        Some((1, 2)),
        "still the third after the resize"
    );
    // At 20 columns the row wraps into 5 lines; the third needle's first byte is on the fourth.
    conv.jump_to(search.current().unwrap(), search.query(), 20, 3);
    let shown = conv.view_lines(20, 3, None);
    assert_eq!(
        shown[1], "bbbbbbbbbbbbbbb need",
        "the jump centres that line"
    );
}
