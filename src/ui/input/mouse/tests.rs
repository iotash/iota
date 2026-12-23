#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The mouse's hit-testing, its click counting and its routing into the model.

use std::time::{Duration, Instant};

use super::*;

fn map(composer: usize, rows: usize, surface: Option<usize>) -> FrameMap {
    FrameMap {
        composer,
        composer_rows: rows,
        surface,
        list: None,
        list_rows: 0,
        cut: 0,
    }
}

/// Above the frame is the conversation (its last row the search line or the way back, when one
/// is shown); in the frame, the composer's and the surface's rows by their own index.
#[test]
fn a_row_is_the_viewport_the_composer_or_the_surface() {
    // A 20-row viewport over a frame: spacer, separator, two composer rows, separator, surface.
    let m = map(2, 2, Some(5));
    assert_eq!(target(0, 20, &m, false, false), Target::View);
    assert_eq!(target(19, 20, &m, false, false), Target::View);
    assert_eq!(target(19, 20, &m, true, false), Target::SearchLine);
    assert_eq!(target(19, 20, &m, false, true), Target::WayBack);
    assert_eq!(target(18, 20, &m, true, true), Target::View);
    assert_eq!(
        target(20, 20, &m, false, false),
        Target::Frame,
        "the spacer"
    );
    assert_eq!(target(22, 20, &m, false, false), Target::Composer(0));
    assert_eq!(target(23, 20, &m, false, false), Target::Composer(1));
    assert_eq!(
        target(24, 20, &m, false, false),
        Target::Frame,
        "the separator"
    );
    assert_eq!(target(25, 20, &m, false, false), Target::Surface(0));
    assert_eq!(target(31, 20, &m, false, false), Target::Surface(6));
    let none = map(2, 1, None);
    assert_eq!(target(25, 20, &none, false, false), Target::Frame);
}

/// The top row and anything from the last viewport row down is the edge a held drag scrolls at.
#[test]
fn the_edge_is_the_top_row_and_the_last_one_down() {
    assert!(at_edge(0, 20));
    assert!(!at_edge(1, 20));
    assert!(!at_edge(18, 20));
    assert!(at_edge(19, 20));
    assert!(at_edge(25, 20));
}

/// Presses on one cell within the window count up to three and start over; another cell or a
/// late press is a single click.
#[test]
fn presses_on_one_cell_count_to_a_triple() {
    let mut s = MouseState::default();
    let t = Instant::now();
    assert_eq!(s.press(3, 4, t), 1);
    assert_eq!(s.press(3, 4, t + Duration::from_millis(200)), 2);
    assert_eq!(s.press(3, 4, t + Duration::from_millis(400)), 3);
    assert_eq!(s.press(3, 4, t + Duration::from_millis(600)), 1);
    assert_eq!(
        s.press(4, 4, t + Duration::from_millis(700)),
        1,
        "another cell"
    );
    assert_eq!(
        s.press(4, 4, t + Duration::from_millis(700) + MULTI_CLICK),
        1,
        "too late"
    );
}

// --- routed through the model ---------------------------------------------------------------------

use crossterm::event::{Event, KeyModifiers};

use crate::ui::facade::{Panel, TabbedSpec};
use crate::ui::runtime::msgs::UiMsg;
use crate::ui::testutil::{key, test_model, type_text};
use crossterm::event::KeyCode;

/// A report at (`col`, `row`).
fn ev(kind: MouseEventKind, col: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

/// The model after a frame, as the loop leaves it: the frame laid out, the viewport above it.
fn laid_out(m: &mut Model) {
    let view = m.frame_view();
    m.vis_h = 24 - u16::try_from(view.rows.len()).unwrap();
}

/// A click on the composer puts the cursor under the pointer — the text starts at column 0, no
/// prompt glyph before it; on a wide glyph, the glyph.
#[test]
fn a_click_on_the_composer_places_its_cursor() {
    let mut m = test_model();
    type_text(&mut m, "hello 中文 world");
    laid_out(&mut m);
    let row = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 0, row));
    assert_eq!(
        m.composer.cursor_pos(80),
        (0, 0),
        "column 0 is the text's first"
    );
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 3, row));
    assert_eq!(m.composer.cursor_pos(80), (3, 0), "before the second `l`");
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 9, row));
    assert_eq!(
        m.composer.cursor_pos(80),
        (8, 0),
        "on `文`, its first column"
    );
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 70, row));
    assert_eq!(m.composer.cursor_pos(80), (16, 0), "past the end: the end");
    assert!(m.view_ops.is_empty(), "nothing for the conversation");
}

/// On a surface, the first click gives a row the cursor and the second chooses it; the wheel
/// moves the list; the conversation is untouched.
#[test]
fn a_surface_row_takes_the_cursor_then_a_second_click_chooses_it() {
    let mut m = test_model();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    m.apply(UiMsg::TabbedOpen {
        spec: TabbedSpec {
            panels: vec![Panel::list(
                "Pick",
                vec!["alpha".to_owned(), "beta".to_owned(), "gamma".to_owned()],
            )],
            ..TabbedSpec::default()
        },
        reply: tx,
    });
    laid_out(&mut m);
    let top = m.vis_h + u16::try_from(m.frame_map.surface.unwrap()).unwrap();
    // Row 0 is the title chip; the items follow.
    let gamma = top + 3;
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 4, gamma));
    assert!(m.surface.is_some(), "one click only moves the cursor");
    assert_eq!(m.surface.as_ref().unwrap().st.slots[0].state.cursor, 2);
    m.handle_event(ev(MouseEventKind::ScrollUp, 4, gamma));
    assert_eq!(
        m.surface.as_ref().unwrap().st.slots[0].state.cursor,
        1,
        "the wheel"
    );
    laid_out(&mut m);
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 4, top + 2));
    let result = rx.try_recv().expect("the second click chose beta");
    assert!(!result.cancelled);
    assert_eq!(result.panels[0].cursor, 1);
    assert!(m.view_ops.is_empty(), "nothing for the conversation");
}

/// The wheel over the conversation or the composer scrolls the conversation; a press, drag and
/// release on it are the selection's; a key afterwards drops the selection.
#[test]
fn the_conversation_takes_the_wheel_and_the_selection() {
    let mut m = test_model();
    laid_out(&mut m);
    let composer = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    m.handle_event(ev(MouseEventKind::ScrollUp, 0, 3));
    m.handle_event(ev(MouseEventKind::ScrollDown, 0, composer));
    assert_eq!(
        std::mem::take(&mut m.view_ops),
        vec![ViewOp::Wheel(-WHEEL_LINES), ViewOp::Wheel(WHEEL_LINES)]
    );
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 1, 5));
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 4, 6));
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 4, 6));
    assert_eq!(
        std::mem::take(&mut m.view_ops),
        vec![
            ViewOp::Select(SelectOp::Press {
                col: 1,
                row: 5,
                clicks: 1
            }),
            ViewOp::Select(SelectOp::Drag { col: 4, row: 6 }),
            ViewOp::Select(SelectOp::Release),
        ]
    );
    m.handle_key(key(KeyCode::Char('x')));
    assert_eq!(m.view_ops, vec![ViewOp::Select(SelectOp::Clear)]);
    assert_eq!(m.composer.value(), "x", "and the key is typed");
}

/// A drag held at the edge steps every `EDGE_STEP` without the pointer moving; released, it stops.
#[test]
fn a_drag_held_at_the_edge_keeps_scrolling() {
    let mut m = test_model();
    laid_out(&mut m);
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 1, 5));
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 1, 0));
    m.view_ops.clear();
    let t = Instant::now();
    tick_edge(&mut m, t);
    assert!(m.view_ops.is_empty(), "not yet due");
    tick_edge(&mut m, t + EDGE_STEP);
    tick_edge(&mut m, t + EDGE_STEP * 2);
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Select(SelectOp::Drag { col: 1, row: 0 }); 2]
    );
    assert!(edge_due(&m, t + EDGE_STEP * 2).is_some());
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 1, 0));
    assert_eq!(
        edge_due(&m, t + EDGE_STEP * 3),
        None,
        "released: no more steps"
    );
}

/// A press held on the top row without moving is a click: over any number of loop iterations the
/// view stays put and the selection is only the press. The first Drag report arms the edge step,
/// which then keeps its cadence for the rest of the drag.
#[test]
fn a_press_held_at_the_edge_scrolls_only_once_it_moves() {
    let mut m = test_model();
    laid_out(&mut m);
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 1, 0));
    let pressed = vec![ViewOp::Select(SelectOp::Press {
        col: 1,
        row: 0,
        clicks: 1,
    })];
    assert_eq!(m.view_ops, pressed);
    let t = Instant::now();
    for i in 0..10 {
        assert_eq!(
            edge_due(&m, t + EDGE_STEP * i),
            None,
            "the loop is not woken"
        );
        tick_edge(&mut m, t + EDGE_STEP * i);
    }
    assert_eq!(
        m.view_ops, pressed,
        "no step, no drag: the view did not move"
    );
    m.view_ops.clear();
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 2, 0));
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Select(SelectOp::Drag { col: 2, row: 0 })],
        "the drag steps at once"
    );
    m.view_ops.clear();
    let t = Instant::now();
    assert!(edge_due(&m, t).is_some(), "armed");
    tick_edge(&mut m, t + EDGE_STEP);
    tick_edge(&mut m, t + EDGE_STEP * 2);
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Select(SelectOp::Drag { col: 2, row: 0 }); 2],
        "and keeps the cadence while held"
    );
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 2, 0));
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 2, 0));
    assert_eq!(
        edge_due(&m, t + EDGE_STEP * 3),
        None,
        "a release disarms it: the next press starts unmoved"
    );
}

/// The search line, clicked while an applied query is walked, takes the keys again; the way-back
/// row returns to the tail.
#[test]
fn the_search_line_and_the_way_back_row_answer_a_click() {
    let mut m = test_model();
    laid_out(&mut m);
    m.handle_key(crate::ui::testutil::ctrl('r'));
    type_text(&mut m, "needle");
    m.handle_key(key(KeyCode::Enter));
    m.view_ops.clear();
    let last = m.vis_h - 1;
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 3, last));
    type_text(&mut m, "s");
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Search(SearchOp::Query("needles".to_owned()))],
        "typing again edits the kept query"
    );
    m.search = None;
    m.view_ops.clear();
    m.view_paused = true;
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 3, last));
    assert_eq!(m.view_ops, vec![ViewOp::Bottom]);
}

/// A release that is never reported (the button came up outside the window) must not leave a
/// drag scrolling at the edge for good: a key drops it (and the selection), losing focus and a
/// resize end it as a release would.
#[test]
fn a_lost_release_is_ended_by_a_key_focus_loss_or_a_resize() {
    let t = Instant::now();
    let held_at_top = |m: &mut Model| {
        laid_out(m);
        m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 1, 5));
        m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 1, 0));
        m.view_ops.clear();
        assert!(edge_due(m, t).is_some(), "scrolling at the edge");
    };
    let mut m = test_model();
    held_at_top(&mut m);
    m.handle_key(key(KeyCode::Esc));
    assert_eq!(
        edge_due(&m, t + EDGE_STEP * 10),
        None,
        "a key ends the drag"
    );
    tick_edge(&mut m, t + EDGE_STEP * 10);
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Select(SelectOp::Clear)],
        "and drops it, no step after"
    );

    let mut m = test_model();
    held_at_top(&mut m);
    m.handle_event(Event::FocusLost);
    assert_eq!(
        edge_due(&m, t + EDGE_STEP * 10),
        None,
        "losing focus ends it"
    );
    assert_eq!(m.view_ops, vec![ViewOp::Select(SelectOp::Release)]);

    let mut m = test_model();
    held_at_top(&mut m);
    m.handle_event(Event::Resize(100, 30));
    assert_eq!(edge_due(&m, t + EDGE_STEP * 10), None, "a resize ends it");
    assert_eq!(m.view_ops, vec![ViewOp::Select(SelectOp::Release)]);
}

/// A click anywhere in a completion item's rows — its label row or its second description line — highlights
/// that item, over items of different heights; the separator under the list is frame chrome, the
/// composer under that the composer.
#[test]
fn a_click_on_a_completion_item_highlights_it() {
    let mut m = test_model();
    m.apply(UiMsg::Commands(vec![
        crate::ui::facade::Suggestion {
            value: "/alpha".to_owned(),
            label: String::new(),
            desc: String::new(),
            after: None,
        },
        crate::ui::facade::Suggestion {
            value: "/beta".to_owned(),
            label: String::new(),
            desc: "a description long enough to wrap onto a second line at the seventy-two \
                   column measure the list keeps"
                .to_owned(),
            after: None,
        },
        crate::ui::facade::Suggestion {
            value: "/gamma".to_owned(),
            label: String::new(),
            desc: "short".to_owned(),
            after: None,
        },
    ]));
    type_text(&mut m, "/");
    laid_out(&mut m);
    assert_eq!(m.list_items, vec![0, 1, 1, 2]);
    let top = m.vis_h + u16::try_from(m.frame_map.list.unwrap()).unwrap();
    // The second description line of /beta.
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 10, top + 2));
    assert_eq!(m.composer.value(), "/beta");
    assert_eq!(m.composer.suggestion_index, Some(1));
    laid_out(&mut m);
    // /gamma's description, beside its label.
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 20, top + 3));
    assert_eq!(m.composer.value(), "/gamma");
    assert_eq!(
        m.composer.suggestion_base, "/",
        "the list still filters by what was typed"
    );
    assert_eq!(
        target(top - 1, m.vis_h, &m.frame_map, false, false),
        Target::Frame,
        "the composer's upper separator, the list area's top edge"
    );
    assert_eq!(
        target(top + 4, m.vis_h, &m.frame_map, false, false),
        Target::Frame,
        "the blank gap row under the list is a frame row, not the list's"
    );
    assert_eq!(
        target(top + 5, m.vis_h, &m.frame_map, false, false),
        Target::Composer(0),
        "the composer, under the gap, is still the composer"
    );
}

/// A press on the composer with no drag (a click's one-cell jitter included) places the cursor and
/// copies nothing; a drag selects — through a pointer that leaves the composer for the
/// conversation, which it never selects — and the release copies exactly the selected text, drawn
/// as reversed cells only (the rows carry no styling for it). A press on the conversation drops it.
#[test]
fn a_drag_on_the_composer_selects_and_its_release_copies() {
    let mut m = test_model();
    type_text(&mut m, "hello world");
    laid_out(&mut m);
    let row = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 3, row));
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 4, row));
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 4, row));
    assert_eq!(m.composer.cursor_pos(80), (3, 0), "the cursor is placed");
    assert_eq!(m.composer.selected_text(), None);
    assert!(m.view_ops.is_empty(), "a click copies nothing");
    assert!(m.frame_view().lit.is_empty());

    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 6, row));
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 2, 3));
    m.handle_event(ev(MouseEventKind::Drag(MouseButton::Left), 70, row));
    assert_eq!(
        edge_due(&m, Instant::now()),
        None,
        "the composer never scrolls the view"
    );
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 70, row));
    assert_eq!(m.view_ops, vec![ViewOp::Copy("world".to_owned())]);
    assert_eq!(
        m.composer.cursor_pos(80),
        (11, 0),
        "the cursor at the focus"
    );
    let v = m.frame_view();
    assert_eq!(v.lit, vec![(m.frame_map.composer, 6, 11)]);
    assert!(
        !v.rows.iter().any(|r| r.contains("\u{1b}[7m")),
        "the rows carry no selection: {:?}",
        v.rows
    );

    m.view_ops.clear();
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 1, 5));
    assert_eq!(
        m.composer.selected_text(),
        None,
        "the conversation's press drops it"
    );
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Select(SelectOp::Press {
            col: 1,
            row: 5,
            clicks: 1
        })]
    );
}

/// A double-click on the last word of `hello world ` selects exactly `world` — the selection ends
/// before the space — and the release copies it without the trailing space; the cursor sits at the
/// word's end (on the space) and the frame draws no caret while the selection stands.
#[test]
fn a_double_click_on_the_last_word_selects_it_without_the_space() {
    let mut m = test_model();
    m.composer.set_value("hello world ");
    laid_out(&mut m);
    let top = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    for _ in 0..2 {
        m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 8, top));
        m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 8, top));
    }
    assert_eq!(m.composer.selected_text(), Some("world"));
    assert_eq!(m.view_ops, vec![ViewOp::Copy("world".to_owned())]);
    assert_eq!(
        m.composer.cursor_pos(80),
        (11, 0),
        "the cursor at the word's end"
    );
    let v = m.frame_view();
    assert_eq!(v.lit, vec![(m.frame_map.composer, 6, 11)]);
    assert_eq!(v.cursor, None, "no caret while the selection stands");
}

/// A double-click on the composer copies the WORD under the pointer by the conversation's rule —
/// a path whole, its sentence's full stop left out; a word that wraps at 80 columns whole — and a
/// triple-click the whole draft; the selection stays for a key to act on. A single click copies
/// nothing, and a fourth press is a single click again, as the conversation's count wraps.
#[test]
fn a_multi_click_on_the_composer_selects_a_word_or_the_draft() {
    let mut m = test_model();
    let long = "w".repeat(100);
    let draft = format!("see src/ui/render/selection.rs.\n{long} end");
    m.composer.set_value(&draft);
    laid_out(&mut m);
    assert_eq!(m.frame_map.composer_rows, 3, "the long word wraps at 80");
    let top = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    let click = |m: &mut Model, col, row| {
        m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), col, row));
        m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), col, row));
    };

    click(&mut m, 20, top);
    assert!(m.view_ops.is_empty(), "a single click copies nothing");
    assert_eq!(m.composer.selected_text(), None);

    click(&mut m, 20, top);
    assert_eq!(
        m.view_ops,
        vec![ViewOp::Copy("src/ui/render/selection.rs".to_owned())],
        "the path, its full stop dropped"
    );
    assert_eq!(
        m.composer.selected_text(),
        Some("src/ui/render/selection.rs"),
        "it stays"
    );

    m.view_ops.clear();
    click(&mut m, 20, top);
    assert_eq!(m.view_ops, vec![ViewOp::Copy(draft.clone())], "the draft");

    m.view_ops.clear();
    click(&mut m, 20, top);
    assert!(m.view_ops.is_empty(), "a fourth press is a click: no copy");
    assert_eq!(m.composer.selected_text(), None);

    // The long word's wrapped second row (another cell: the count starts over).
    for _ in 0..2 {
        click(&mut m, 5, top + 2);
    }
    assert_eq!(
        m.view_ops.last(),
        Some(&ViewOp::Copy(long.clone())),
        "the word across the wrap"
    );
    m.handle_key(key(KeyCode::Backspace));
    assert_eq!(
        m.composer.value(),
        "see src/ui/render/selection.rs.\n end",
        "a key acts on the selection"
    );
}

// --- links ---------------------------------------------------------------------------------------

/// The ops `events` — reports at (kind, column) on conversation row 5 — leave, without the
/// selection's own.
fn link_ops(events: &[(MouseEventKind, u16)]) -> Vec<ViewOp> {
    let mut m = test_model();
    laid_out(&mut m);
    for &(kind, col) in events {
        m.handle_event(ev(kind, col, 5));
    }
    m.view_ops.retain(|op| !matches!(op, ViewOp::Select(_)));
    m.view_ops
}

/// A click is one press and its release on the same cell. A drag, one that came back to the cell
/// too, a release elsewhere and any press of a run after the first — the fourth, which selects like
/// a first one, among them — are none.
#[test]
fn a_plain_click_is_one_press_and_release_on_a_cell() {
    const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
    const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
    const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
    let clicks = |events: &[(MouseEventKind, u16)]| {
        let ops = link_ops(events);
        assert!(
            ops.iter()
                .all(|op| matches!(op, ViewOp::Click { row: 5, .. })),
            "{ops:?}"
        );
        ops.len()
    };
    assert_eq!(clicks(&[(DOWN, 3), (UP, 3)]), 1);
    assert_eq!(clicks(&[(DOWN, 3), (DRAG, 3), (UP, 3)]), 1, "never off it");
    assert_eq!(clicks(&[(DOWN, 3), (DRAG, 4), (UP, 4)]), 0);
    assert_eq!(clicks(&[(DOWN, 3), (DRAG, 4), (DRAG, 3), (UP, 3)]), 0);
    assert_eq!(clicks(&[(DOWN, 3), (UP, 4)]), 0);
    let four = [(DOWN, 3), (UP, 3)].repeat(4);
    assert_eq!(clicks(&four), 1, "the first alone");
    assert_eq!(clicks(&[(DOWN, 3), (UP, 3), (DOWN, 9), (UP, 9)]), 2);
}

/// What ends a drag whose release never came — the window losing focus, a resize, a key — ends no
/// click, and neither does a release on the composer.
#[test]
fn a_release_that_never_came_is_no_click() {
    let down = ev(MouseEventKind::Down(MouseButton::Left), 3, 5);
    let up = ev(MouseEventKind::Up(MouseButton::Left), 3, 5);
    for end in [
        Event::FocusLost,
        Event::Resize(80, 24),
        Event::Key(key(KeyCode::Char('x'))),
    ] {
        let mut m = test_model();
        laid_out(&mut m);
        m.handle_event(down.clone());
        m.handle_event(end);
        m.handle_event(up.clone());
        assert!(
            !m.view_ops
                .iter()
                .any(|op| matches!(op, ViewOp::Click { .. })),
            "{:?}",
            m.view_ops
        );
    }
    let mut m = test_model();
    laid_out(&mut m);
    let row = m.vis_h + u16::try_from(m.frame_map.composer).unwrap();
    m.handle_event(ev(MouseEventKind::Down(MouseButton::Left), 0, row));
    m.handle_event(ev(MouseEventKind::Up(MouseButton::Left), 0, row));
    assert_eq!(m.view_ops, []);
}

/// The link is due a double-click's time after the PRESS, the instant a second press is measured
/// from too.
#[test]
fn a_click_is_due_when_a_second_press_would_be_too_late() {
    let before = Instant::now();
    let ops = link_ops(&[
        (MouseEventKind::Down(MouseButton::Left), 3),
        (MouseEventKind::Up(MouseButton::Left), 3),
    ]);
    let after = Instant::now();
    let [ViewOp::Click { due, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    assert!(before + MULTI_CLICK <= due && due <= after + MULTI_CLICK);
}

/// A right press on the conversation asks for the link under it, and only there: the frame's rows
/// keep ignoring it.
#[test]
fn a_right_press_on_the_conversation_asks_for_its_link() {
    let right = MouseEventKind::Down(MouseButton::Right);
    assert_eq!(
        link_ops(&[(right, 3), (MouseEventKind::Up(MouseButton::Right), 3)]),
        [ViewOp::CopyLink { col: 3, row: 5 }]
    );
    let mut m = test_model();
    laid_out(&mut m);
    for row in m.vis_h..24 {
        m.handle_event(ev(right, 3, row));
    }
    assert_eq!(m.view_ops, []);
}
