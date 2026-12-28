#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Pictures the terminal draws itself, by the bytes that reach it: vt100 knows no graphics, so what is
//! pinned is what is sent, when, and which cells carry placeholders. That a terminal then shows the picture
//! is TUI-VERIFY's to say.

use base64::Engine as _;
use ratatui::layout::Size;

use super::images::{IMAGE_CAP, ImageOp, delete_seq};
use super::{SYNC_BEGIN, SYNC_END, Screen, SelectOp, ViewOp};
use crate::app::graphics::Graphics;
use crate::imgterm::placeholder_rows;
use crate::ui::block::Block;
use crate::ui::picture::draw;
use crate::ui::render::frame::{FrameMap, FrameView};
use crate::ui::testutil::{SharedBuf, WIDE_PNG};

/// Where the pictures of these tests are placed: [`WIDE_PNG`] in the transcript's largest box.
const COLS: usize = 72;
const ROWS: usize = 9;

fn screen(w: u16, h: u16) -> (Screen<SharedBuf>, SharedBuf) {
    let buf = SharedBuf::default();
    let s = Screen::new(buf.clone(), Size::new(w, h), false, false).unwrap();
    (s, buf)
}

/// Registers a picture and commits its block over `caption`, as the transcript does; its id.
fn show(s: &mut Screen<SharedBuf>, caption: &str) -> u32 {
    let (block, picture) =
        draw(WIDE_PNG, 72, 14, caption.to_owned(), Graphics::Kitty).expect("the fixture decodes");
    let picture = picture.expect("the fixture is wider than its box");
    let id = picture.id;
    s.image(ImageOp::Add(picture));
    s.push(vec![Block::laid(block)]);
    id
}

/// Draws a frame of one status row and returns what it wrote.
fn paint(s: &mut Screen<SharedBuf>, buf: &SharedBuf) -> String {
    let from = buf.bytes().len();
    let view = FrameView {
        lit: Vec::new(),
        float: 0,
        rows: vec!["status".to_owned()],
        cursor: Some((0, 0)),
        map: FrameMap::default(),
    };
    s.draw_frame(&view, None).unwrap();
    since(buf, from)
}

fn since(buf: &SharedBuf, from: usize) -> String {
    String::from_utf8(buf.bytes()[from..].to_vec()).expect("whole sequences")
}

/// The ids transmitted in `out`, in order.
fn sent(out: &str) -> Vec<u32> {
    out.split("\x1b_Ga=T,U=1,q=2,f=100,i=")
        .skip(1)
        .map(|s| s.split(',').next().unwrap().parse().unwrap())
        .collect()
}

/// What the screen shows after everything written so far.
fn shown(buf: &SharedBuf, w: u16, h: u16) -> vt100::Parser {
    let mut p = vt100::Parser::new(h, w, 1000);
    p.process(&buf.bytes());
    p
}

/// Whether the picture's first row is placeholders on screen row `y`.
fn placed(p: &vt100::Parser, y: u16) -> bool {
    let cell = p.screen().cell(y, 2).unwrap();
    cell.contents().starts_with('\u{10EEEE}')
}

/// The transmit: one command in chunks of at most 4096 bytes, quiet, its placement virtual, its payload
/// the PNG — inside the frame's one synchronized write.
#[test]
fn a_picture_is_sent_whole_in_the_batch_of_the_frame_that_shows_it() {
    let (mut s, buf) = screen(80, 24);
    let id = show(&mut s, "cap");
    assert!(buf.bytes().is_empty(), "registering writes nothing");
    let out = paint(&mut s, &buf);
    assert!(out.as_bytes().starts_with(SYNC_BEGIN) && out.as_bytes().ends_with(SYNC_END));
    let commands: Vec<&str> = out
        .split("\x1b_G")
        .skip(1)
        .map(|c| c.split("\x1b\\").next().unwrap())
        .collect();
    let (heads, chunks): (Vec<&str>, Vec<&str>) =
        commands.iter().map(|c| c.split_once(';').unwrap()).unzip();
    assert_eq!(
        heads,
        [
            format!("a=T,U=1,q=2,f=100,i={id},c={COLS},r={ROWS},m=1").as_str(),
            "q=2,m=0"
        ]
    );
    assert_eq!(chunks[0].len(), 4096);
    let data = base64::engine::general_purpose::STANDARD
        .decode(chunks.concat())
        .unwrap();
    assert_eq!(data, WIDE_PNG);
}

/// Every cell of the picture reaches the terminal as its own placeholder: the id as the foreground, the
/// row's and the column's diacritics.
#[test]
fn every_cell_carries_the_id_its_row_and_its_column() {
    let (mut s, buf) = screen(80, 24);
    let id = show(&mut s, "cap");
    paint(&mut s, &buf);
    let p = shown(&buf, 80, 24);
    let [_, red, green, blue] = id.to_be_bytes();
    let color = vt100::Color::Rgb(red, green, blue);
    for (y, row) in (0..).zip(placeholder_rows(id, COLS, ROWS)) {
        let row = crate::text::ansi::strip_ansi(&row);
        for (x, want) in (2..).zip(crate::text::width::graphemes(&row)) {
            let cell = p.screen().cell(y, x).unwrap();
            assert_eq!(cell.contents(), want, "({x}, {y})");
            assert_eq!(cell.fgcolor(), color, "({x}, {y})");
        }
    }
    let caption = u16::try_from(ROWS).unwrap();
    assert_eq!(p.screen().rows(0, 80).nth(caption.into()).unwrap(), "  cap");
}

/// Once per picture: not by a later frame, a scroll or a resize.
#[test]
fn a_picture_is_sent_once() {
    let (mut s, buf) = screen(80, 24);
    let id = show(&mut s, "cap");
    assert_eq!(sent(&paint(&mut s, &buf)), [id]);
    let from = buf.bytes().len();
    s.push(Block::rows((0..30).map(|i| format!("line {i}"))));
    paint(&mut s, &buf);
    s.view(ViewOp::Top).unwrap();
    paint(&mut s, &buf);
    s.resize(Size::new(90, 24));
    paint(&mut s, &buf);
    assert!(!since(&buf, from).contains("\x1b_G"));
    assert!(placed(&shown(&buf, 90, 24), 0), "still the picture");
}

/// The terminal's store is the alternate screen's: deleted before it is left, sent again after it is
/// entered — back from Ctrl+O and from a stop alike.
#[test]
fn every_way_back_into_the_alternate_screen_sends_the_pictures_again() {
    let (mut s, buf) = screen(80, 24);
    let ids = [show(&mut s, "one"), show(&mut s, "two")];
    assert_eq!(sent(&paint(&mut s, &buf)), ids);

    let from = buf.bytes().len();
    s.view(ViewOp::Dump).unwrap();
    let out = since(&buf, from);
    let gone: String = ids.map(delete_seq).concat();
    assert!(out.contains(&format!("{gone}\x1b[?25h\x1b[?1049l")));
    s.view(ViewOp::Return).unwrap();
    assert_eq!(sent(&paint(&mut s, &buf)), ids);

    #[cfg(unix)]
    {
        let from = buf.bytes().len();
        s.suspend(false).unwrap();
        assert!(since(&buf, from).starts_with(&gone));
        assert_eq!(sent(&paint(&mut s, &buf)), ids);
        s.reassert(false).unwrap();
        assert_eq!(sent(&paint(&mut s, &buf)), ids, "a stop from outside");
    }

    let from = buf.bytes().len();
    s.leave().unwrap();
    let left = format!("{gone}\x1b[?25h\x1b[?1049l");
    assert!(since(&buf, from).contains(&left), "the exit too");
}

/// What Ctrl+O and the exit write is half blocks: the main screen never got the picture.
#[test]
fn the_write_out_is_half_blocks() {
    let (mut s, buf) = screen(80, 24);
    show(&mut s, "cap");
    paint(&mut s, &buf);
    let from = buf.bytes().len();
    s.view(ViewOp::Dump).unwrap();
    let out = since(&buf, from);
    assert!(!out.contains('\u{10EEEE}'));
    assert_eq!(out.matches('▀').count(), COLS * ROWS);
    assert!(out.contains("  cap"));
}

/// A drag over the picture and its caption copies the caption and lights nothing of the picture; a drag
/// inside the picture copies nothing.
#[test]
fn a_copy_takes_the_caption_alone() {
    let (mut s, buf) = screen(80, 24);
    show(&mut s, "the caption");
    paint(&mut s, &buf);
    let mut drag = |to: (u16, u16)| {
        let (col, row) = (0, 0);
        s.view(ViewOp::Select(SelectOp::Press {
            col,
            row,
            clicks: 1,
        }))
        .unwrap();
        let (col, row) = to;
        s.view(ViewOp::Select(SelectOp::Drag { col, row })).unwrap();
        s.view(ViewOp::Select(SelectOp::Release)).unwrap();
        s.take_copied()
    };
    assert_eq!(drag((30, 3)), None);
    assert_eq!(drag((79, 9)).as_deref(), Some("the caption"));
    paint(&mut s, &buf);
    let p = shown(&buf, 80, 24);
    let bg = |y, x| p.screen().cell(y, x).unwrap().bgcolor();
    assert_eq!(bg(0, 10), vt100::Color::Default);
    assert_ne!(bg(9, 4), vt100::Color::Default, "the caption is lit");
}

/// A pane narrower than the picture shows the half blocks, and the picture again once it is wide enough.
#[test]
fn a_pane_too_narrow_shows_half_blocks() {
    let (mut s, buf) = screen(80, 24);
    show(&mut s, "cap");
    paint(&mut s, &buf);
    assert!(placed(&shown(&buf, 80, 24), 0));
    s.resize(Size::new(73, 24));
    paint(&mut s, &buf);
    let p = shown(&buf, 73, 24);
    assert_eq!(p.screen().cell(0, 2).unwrap().contents(), "▀");
    s.resize(Size::new(74, 24));
    let out = paint(&mut s, &buf);
    assert!(placed(&shown(&buf, 74, 24), 0));
    assert!(sent(&out).is_empty(), "the terminal has it still");
}

/// Past the cap the oldest picture is deleted and its block, already drawn, turns into half blocks where
/// it is; one that comes and goes between two frames is never sent.
#[test]
fn past_the_cap_the_oldest_picture_is_half_blocks() {
    let (mut s, buf) = screen(80, 200);
    let first = show(&mut s, "0");
    paint(&mut s, &buf);
    let rest: Vec<u32> = (0..=IMAGE_CAP)
        .map(|i| show(&mut s, &i.to_string()))
        .collect();
    let out = paint(&mut s, &buf);
    assert!(out.contains(&delete_seq(first)));
    assert_eq!(out.matches("a=d").count(), 1, "only what was sent");
    assert_eq!(sent(&out), rest[1..]);
    let p = shown(&buf, 80, 200);
    let live: Vec<bool> = (0..)
        .step_by(ROWS + 1)
        .take(IMAGE_CAP + 2)
        .map(|y| placed(&p, y))
        .collect();
    assert_eq!(live[..2], [false, false]);
    assert_eq!(live[2..], [true; IMAGE_CAP]);
}

/// `/new` lets every picture go; the blocks stay on the screen as half blocks.
#[test]
fn dropping_the_images_deletes_them_all() {
    let (mut s, buf) = screen(80, 24);
    let ids = [show(&mut s, "one"), show(&mut s, "two")];
    paint(&mut s, &buf);
    s.image(ImageOp::Clear);
    let out = paint(&mut s, &buf);
    for id in ids {
        assert!(out.contains(&delete_seq(id)));
    }
    assert!(
        !shown(&buf, 80, 24)
            .screen()
            .contents()
            .contains('\u{10EEEE}')
    );
    assert!(!paint(&mut s, &buf).contains("\x1b_G"), "once");
}

/// Where the terminal draws no pictures not one graphics byte is written.
#[test]
fn without_graphics_the_picture_is_half_blocks() {
    let (mut s, buf) = screen(80, 24);
    let (block, picture) = draw(WIDE_PNG, 72, 14, "cap".to_owned(), Graphics::None).unwrap();
    assert!(picture.is_none());
    s.push(vec![Block::laid(block)]);
    let out = paint(&mut s, &buf);
    assert!(!out.contains("\x1b_G") && !out.contains('\u{10EEEE}'));
    assert_eq!(out.matches('▀').count(), COLS * ROWS);
}
