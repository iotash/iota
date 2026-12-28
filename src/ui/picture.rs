//! A picture in the conversation: its block, and what a terminal that draws pictures itself is sent.
//!
//! `draw` makes both from an image's bytes. The [`Picture`] is registered with the screen
//! ([`Ui::image`](crate::ui::facade::Ui::image)) BEFORE its [`ImageBlock`] is printed; the screen holds the
//! last few registered and their blocks show placeholders for as long as it does. Every other block — half
//! blocks from the start, its picture dropped, a pane too narrow for it, what is written to the main
//! screen's history — is the half-block rows. Both take the same cells, so a block that goes from one to the
//! other moves nothing.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use crate::app::graphics::Graphics;
use crate::headless::images::{IMAGE_INDENT_COLS, IMAGE_MAX_COLS, IMAGE_MAX_ROWS};
use crate::imgterm::{self, Frame, ImgtermError};
use crate::text::line::Line;
use crate::ui::block::Layout;

const _: () = assert!(
    IMAGE_MAX_COLS <= imgterm::MAX_PLACED && IMAGE_MAX_ROWS <= imgterm::MAX_PLACED,
    "every cell of the largest picture can be named"
);

/// A picture for the terminal to draw.
pub struct Picture {
    /// Its id in the terminal: 24 bits, never 0.
    pub(crate) id: u32,
    /// Its PNG.
    pub(crate) png: Vec<u8>,
    /// The columns it is placed on.
    pub(crate) cols: usize,
    /// The rows it is placed on.
    pub(crate) rows: usize,
    /// Whether the screen holds it: its block shows placeholders while it does.
    pub(crate) live: Arc<AtomicBool>,
}

impl Picture {
    /// `frame`, decoded from `data`, placed inside `max_cols × max_rows` cells; `None` when half blocks
    /// show all of it already, or it cannot be encoded.
    fn of(data: &[u8], frame: &Frame, max_cols: usize, max_rows: usize) -> Option<Self> {
        let (cols, rows) = imgterm::placement(frame, max_cols, max_rows)?;
        Some(Self {
            id: next_id(),
            png: imgterm::png(data, frame).ok()?,
            cols,
            rows,
            live: Arc::default(),
        })
    }
}

/// A fresh id: counted from a random start, since the programs of one terminal share its ids.
fn next_id() -> u32 {
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| AtomicU32::new(rand::random()));
    loop {
        let id = next.fetch_add(1, Ordering::Relaxed) & 0x00FF_FFFF;
        if id != 0 {
            return id;
        }
    }
}

/// An image block: the picture's rows, then its caption, all behind one indent.
pub struct ImageBlock {
    /// The half-block rows.
    half: Vec<String>,
    /// The placeholder rows, when the terminal draws the picture.
    placed: Option<Placed>,
    /// The caption, styled.
    caption: String,
}

struct Placed {
    rows: Vec<String>,
    cols: usize,
    /// [`Picture::live`].
    live: Arc<AtomicBool>,
}

impl ImageBlock {
    /// The block of the half-block rows `half` over `caption`.
    pub(crate) fn half(half: Vec<String>, caption: String) -> Self {
        Self {
            half,
            placed: None,
            caption,
        }
    }

    /// `picture` over the caption. A copy reads the caption alone: the picture's rows are no text.
    fn over_caption(&self, picture: &[String]) -> Vec<Line> {
        let indent = " ".repeat(IMAGE_INDENT_COLS);
        let indented =
            |text: &String| Line::new(text.clone()).behind(&indent, IMAGE_INDENT_COLS, true);
        let mut lines: Vec<Line> = picture.iter().map(indented).collect();
        for line in &mut lines {
            line.copy.omit = true;
        }
        lines.push(indented(&self.caption));
        lines
    }
}

impl Layout for ImageBlock {
    fn lines(&self, width: usize) -> Vec<Line> {
        let placed = self
            .placed
            .as_ref()
            .filter(|p| width >= IMAGE_INDENT_COLS + p.cols && p.live.load(Ordering::Relaxed));
        self.over_caption(placed.map_or(&self.half, |p| &p.rows))
    }

    /// The half blocks: the main screen is never sent the picture.
    fn written(&self) -> Option<Vec<Line>> {
        Some(self.over_caption(&self.half))
    }
}

/// The image `data` drawn inside `max_cols × max_rows` cells over `caption` (styled): its block and, when
/// `graphics` can show more of it than half blocks do, the picture to register before the block is printed.
///
/// # Errors
/// [`ImgtermError`] when `data` does not decode; callers fall back to just naming the file.
pub(crate) fn draw(
    data: &[u8],
    max_cols: usize,
    max_rows: usize,
    caption: String,
    graphics: Graphics,
) -> Result<(ImageBlock, Option<Picture>), ImgtermError> {
    let frame = imgterm::decode(data)?;
    let mut block = ImageBlock::half(imgterm::render_frame(&frame, max_cols, max_rows), caption);
    let picture = match graphics {
        Graphics::Kitty => Picture::of(data, &frame, max_cols, max_rows),
        Graphics::None => None,
    };
    block.placed = picture.as_ref().map(|p| Placed {
        rows: imgterm::placeholder_rows(p.id, p.cols, p.rows),
        cols: p.cols,
        live: Arc::clone(&p.live),
    });
    Ok((block, picture))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::{Graphics, Layout as _, Ordering, draw, next_id};
    use crate::text::line::texts;
    use crate::ui::testutil::WIDE_PNG;

    #[test]
    fn a_block_shows_placeholders_only_while_its_picture_is_live_and_fits() {
        let (block, picture) =
            draw(WIDE_PNG, 72, 14, "cap".to_owned(), Graphics::Kitty).expect("decodes");
        let picture = picture.expect("wider than its box");
        assert_eq!((picture.cols, picture.rows), (72, 9));
        let placed = |width| texts(block.lines(width))[0].contains('\u{10EEEE}');
        let half = texts(block.written().expect("a picture writes half blocks"));
        assert!(half[0].contains('▀'));
        assert_eq!(texts(block.lines(80)), half, "nobody holds it yet");
        picture.live.store(true, Ordering::Relaxed);
        assert!(placed(74) && !placed(73), "the indent and 72 columns");
        assert_eq!(texts(block.written().unwrap()), half, "live or not");
        assert_eq!(block.lines(80).len(), half.len(), "the same height");
        picture.live.store(false, Ordering::Relaxed);
        assert!(!placed(80));
    }

    #[test]
    fn half_blocks_are_all_there_is_without_graphics_or_for_a_small_picture() {
        let (_, none) = draw(WIDE_PNG, 72, 14, String::new(), Graphics::None).expect("decodes");
        assert!(none.is_none());
        let small = include_bytes!("../../tests/fixtures/images/rb-2x2.png");
        let (_, none) = draw(small, 72, 14, String::new(), Graphics::Kitty).expect("decodes");
        assert!(none.is_none(), "2×2 is one row of half blocks, whole");
        assert!(draw(b"no image", 72, 14, String::new(), Graphics::Kitty).is_err());
    }

    #[test]
    fn ids_are_distinct_and_fit_a_color() {
        let ids: std::collections::BTreeSet<u32> = (0..100).map(|_| next_id()).collect();
        assert_eq!(ids.len(), 100);
        assert!(ids.iter().all(|id| (1..1 << 24).contains(id)));
    }
}
