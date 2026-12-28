//! Image rendering for the terminal. First, half blocks (internal/imgterm/imgterm.go): a decoded picture
//! is scaled to fit `max_cols × max_rows` cells (two pixels per cell, upper half `▀` in the
//! foreground colour, lower half in the background colour) with Go's integer geometry verbatim
//! (spec `images.md` §3.1, CONTRACTS §3.1).
//!
//! Every returned line carries its own SGR state and ends reset — the shape the chat transcript,
//! the resume echo and the edit picker all demand of committed rows.
//!
//! Second, for a terminal that draws pictures itself (`app::graphics`): the cells a picture is placed on
//! ([`placement`], the same box as the half blocks'), the text that shows it there ([`placeholder_rows`],
//! the Kitty graphics protocol's Unicode placeholders) and the PNG the terminal is sent ([`png`]).
//!
//! This is the ONLY module allowed to name the `image` crate (ci.sh grep; ARCHITECTURE §1.2):
//! every other module sees a [`Frame`].

use std::fmt;
use std::fmt::Write as _;

use image::ImageEncoder as _;
use image::imageops::FilterType;

/// The upper half block every cell is drawn with (imgterm.go:22).
pub const UPPER_HALF: &str = "▀";

/// The character a terminal with Kitty placeholders draws a piece of an image on.
const PLACEHOLDER: char = '\u{10EEEE}';

/// What says which row, and which column, of the image a placeholder shows: combining characters, `n` being
/// the `n`th (the head of kitty's `rowcolumn-diacritics.txt`, as many as a picture is ever wide).
const DIACRITICS: [char; 72] = [
    '\u{305}', '\u{30D}', '\u{30E}', '\u{310}', '\u{312}', '\u{33D}', '\u{33E}', '\u{33F}',
    '\u{346}', '\u{34A}', '\u{34B}', '\u{34C}', '\u{350}', '\u{351}', '\u{352}', '\u{357}',
    '\u{35B}', '\u{363}', '\u{364}', '\u{365}', '\u{366}', '\u{367}', '\u{368}', '\u{369}',
    '\u{36A}', '\u{36B}', '\u{36C}', '\u{36D}', '\u{36E}', '\u{36F}', '\u{483}', '\u{484}',
    '\u{485}', '\u{486}', '\u{487}', '\u{592}', '\u{593}', '\u{594}', '\u{595}', '\u{597}',
    '\u{598}', '\u{599}', '\u{59C}', '\u{59D}', '\u{59E}', '\u{59F}', '\u{5A0}', '\u{5A1}',
    '\u{5A8}', '\u{5A9}', '\u{5AB}', '\u{5AC}', '\u{5AF}', '\u{5C4}', '\u{610}', '\u{611}',
    '\u{612}', '\u{613}', '\u{614}', '\u{615}', '\u{616}', '\u{617}', '\u{657}', '\u{658}',
    '\u{659}', '\u{65A}', '\u{65B}', '\u{65D}', '\u{65E}', '\u{6D6}', '\u{6D7}', '\u{6D8}',
];

/// The most rows, and columns, a picture can be placed on.
pub const MAX_PLACED: usize = DIACRITICS.len();

/// The longest side, in pixels, of a picture a terminal is sent: twice what the largest box holds on a
/// high-density screen, and 8 MB in the terminal's memory at most.
const MAX_SENT_PX: u32 = 1440;

/// A decode failure: `decode image: {reason}` (imgterm.go:34).
#[derive(Debug)]
pub struct ImgtermError(String);

impl fmt::Display for ImgtermError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "decode image: {}", self.0)
    }
}

impl std::error::Error for ImgtermError {}

/// A decoded RGBA picture — the crate's only `image::` type, sealed here so the edit picker's
/// cache and the replay echo never name the crate.
pub struct Frame(image::RgbaImage);

impl Frame {
    /// `(width, height)` in pixels.
    pub fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (w, h) = self.dimensions();
        write!(f, "Frame({w}×{h})")
    }
}

/// Decodes `data` (png/jpeg/gif/webp — the four formats Go registers) into a [`Frame`].
///
/// # Errors
/// [`ImgtermError`] when the bytes are not one of the four supported formats, or are truncated.
pub fn decode(data: &[u8]) -> Result<Frame, ImgtermError> {
    match image::load_from_memory(data) {
        Ok(img) => Ok(Frame(img.to_rgba8())),
        Err(e) => Err(ImgtermError(e.to_string())),
    }
}

/// [`decode`] then [`render_frame`] (imgterm.go:31 `Render`).
///
/// The tighter of the two constraints wins — a generated image must never take over the screen —
/// and pictures already smaller than the budget render 1:1 (never upscaled).
///
/// # Errors
/// [`ImgtermError`] when `data` does not decode; callers fall back to just naming the file.
pub fn render(data: &[u8], max_cols: usize, max_rows: usize) -> Result<Vec<String>, ImgtermError> {
    Ok(render_frame(&decode(data)?, max_cols, max_rows))
}

/// Renders `img` into at most `max_cols × max_rows` cells of half blocks, one SGR-coloured row
/// per line, every line ending `\x1b[0m` (imgterm.go:40-90).
///
/// A zero-sized picture renders nothing.
#[must_use]
pub fn render_frame(img: &Frame, max_cols: usize, max_rows: usize) -> Vec<String> {
    let max_cols = max_cols.max(1);
    let max_rows = max_rows.max(1);
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return Vec::new();
    }
    let (w, h) = fit(src_w, src_h, max_cols, max_rows);
    let scaled = image::imageops::resize(&img.0, w, h, FilterType::Triangle);

    let mut lines = Vec::with_capacity(h.div_ceil(2) as usize);
    let mut b = String::new();
    let mut y = 0;
    while y < h {
        b.clear();
        for x in 0..w {
            let (tr, tg, tb) = blend_on_black(*scaled.get_pixel(x, y));
            if y + 1 < h {
                let (br, bg, bb) = blend_on_black(*scaled.get_pixel(x, y + 1));
                let _ = write!(
                    b,
                    "\x1b[38;2;{tr};{tg};{tb}m\x1b[48;2;{br};{bg};{bb}m{UPPER_HALF}"
                );
            } else {
                // Odd final row: only the top half is image; the bottom keeps the terminal's
                // own background.
                let _ = write!(b, "\x1b[49m\x1b[38;2;{tr};{tg};{tb}m{UPPER_HALF}");
            }
        }
        b.push_str("\x1b[0m");
        lines.push(b.clone());
        y += 2;
    }
    lines
}

/// The (columns, rows) `img` is placed on inside `max_cols × max_rows` cells — those [`render_frame`] draws
/// it on. `None` for a picture the half blocks show whole, pixel for pixel, or an empty one: sending it
/// gains nothing.
#[must_use]
pub fn placement(img: &Frame, max_cols: usize, max_rows: usize) -> Option<(usize, usize)> {
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let (w, h) = fit(src_w, src_h, max_cols.max(1), max_rows.max(1));
    ((w, h) != (src_w, src_h)).then_some((w as usize, h.div_ceil(2) as usize))
}

/// The rows of text that show image `id` (24 bits: it is the foreground color) on `cols × rows` cells, each
/// at most [`MAX_PLACED`]. Every cell names its row and its column: the screen rewrites single cells, so
/// none may lean on its left neighbour for them.
#[must_use]
pub fn placeholder_rows(id: u32, cols: usize, rows: usize) -> Vec<String> {
    let [_, r, g, b] = id.to_be_bytes();
    DIACRITICS
        .iter()
        .take(rows)
        .map(|row| {
            let mut line = format!("\x1b[38;2;{r};{g};{b}m");
            for col in DIACRITICS.iter().take(cols) {
                line.extend([PLACEHOLDER, *row, *col]);
            }
            line.push_str("\x1b[39m");
            line
        })
        .collect()
}

/// The PNG of `img`, decoded from `data`, for a terminal: `data` itself when it is one no longer than
/// 1440 pixels on either side, else `img` encoded, scaled down to that.
///
/// # Errors
/// [`ImgtermError`] when the encoder fails.
pub fn png(data: &[u8], img: &Frame) -> Result<Vec<u8>, ImgtermError> {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= MAX_SENT_PX && image::guess_format(data).is_ok_and(|f| f == image::ImageFormat::Png)
    {
        return Ok(data.to_vec());
    }
    let scaled;
    let pixels = if long > MAX_SENT_PX {
        let side = |s: u32| {
            let px = u64::from(s) * u64::from(MAX_SENT_PX) / u64::from(long);
            u32::try_from(px).unwrap_or(MAX_SENT_PX).max(1)
        };
        scaled = image::imageops::resize(&img.0, side(w), side(h), FilterType::Triangle);
        &scaled
    } else {
        &img.0
    };
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            pixels,
            pixels.width(),
            pixels.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| ImgtermError(e.to_string()))?;
    Ok(out)
}

/// Go's integer geometry (imgterm.go:41-62) verbatim: the pixel box a source of `src_w × src_h`
/// occupies inside `max_cols` columns and `max_rows` cell rows (one cell = two pixel rows).
fn fit(src_w: u32, src_h: u32, max_cols: usize, max_rows: usize) -> (u32, u32) {
    let src_w = u64::from(src_w);
    let src_h = u64::from(src_h);
    let max_px_h = (max_rows as u64).saturating_mul(2);
    let mut w = src_w.min(max_cols as u64);
    let mut h = (src_h * w + src_w / 2) / src_w;
    if h > max_px_h {
        // Height-bound: shrink the width to keep the aspect.
        h = max_px_h;
        w = (src_w * h + src_h / 2) / src_h;
        if w < 1 {
            w = 1;
        }
    }
    if h < 1 {
        h = 1;
    }
    // `w ≤ src_w` and `h ≤ max(2·max_rows, 1)` — both fit a u32 by construction, but the
    // saturating cast keeps the function total for absurd budgets.
    (
        u32::try_from(w).unwrap_or(u32::MAX),
        u32::try_from(h).unwrap_or(u32::MAX),
    )
}

/// Composites a pixel over BLACK — terminals have no alpha channel, and dark blends degrade most
/// gracefully across light and dark themes (imgterm.go:93-98).
///
/// Go read the scaled `image.RGBA`'s PREMULTIPLIED samples and dropped the alpha; the `image`
/// crate stores straight alpha, so the multiply happens here (`c·a/255`).
fn blend_on_black(px: image::Rgba<u8>) -> (u8, u8, u8) {
    let a = u32::from(px.0[3]);
    let mul = |c: u8| u8::try_from(u32::from(c) * a / 255).unwrap_or(u8::MAX);
    (mul(px.0[0]), mul(px.0[1]), mul(px.0[2]))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    //! `internal/imgterm/imgterm_test.go`: the half-block cell shape, the two size caps and the
    //! odd-row fallback. Fixtures are encoded in-process (the Go test's `encode` helper).

    use super::{
        MAX_PLACED, MAX_SENT_PX, UPPER_HALF, decode, placeholder_rows, placement, png, render,
    };
    use crate::text::ansi::ansi_width;

    /// Go `encode` (`imgterm_test.go:13`): a PNG built from explicit pixels.
    fn encode(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba(px(x, y)));
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(&img, w, h, image::ExtendedColorType::Rgba8)
            .expect("png encode");
        buf
    }

    use image::ImageEncoder as _;

    // Go: internal/imgterm/imgterm_test.go:30 TestRenderHalfBlocks — a 2×2 image renders as ONE
    // line of two half-block cells, each cell's fg the top pixel and bg the bottom pixel, the
    // line reset-terminated.
    #[test]
    fn test_render_half_blocks() {
        let data = encode(2, 2, |_, y| {
            if y == 0 {
                [255, 0, 0, 255] // top row red
            } else {
                [0, 0, 255, 255] // bottom row blue
            }
        });
        let lines = render(&data, 80, 24).expect("decode");
        assert_eq!(lines.len(), 1, "lines = {lines:?}, want 1");
        let want =
            "\x1b[38;2;255;0;0m\x1b[48;2;0;0;255m▀\x1b[38;2;255;0;0m\x1b[48;2;0;0;255m▀\x1b[0m";
        assert_eq!(lines[0], want);
    }

    // Go: internal/imgterm/imgterm_test.go:51 TestRenderScalesToMaxCols — wide images downscale
    // to `max_cols` with the aspect kept; rows = ceil(h/2), every line self-contained.
    #[test]
    fn test_render_scales_to_max_cols() {
        let data = encode(200, 100, |_, _| [9, 9, 9, 255]);
        let lines = render(&data, 40, 24).expect("decode");
        assert_eq!(lines.len(), 10, "100 · 40/200 = 20 px tall → 10 cell rows");
        for (i, ln) in lines.iter().enumerate() {
            assert!(ln.ends_with("\x1b[0m"), "line {i} not reset-terminated");
        }
    }

    // Go: internal/imgterm/imgterm_test.go:69 TestRenderOddHeight — an odd final pixel row paints
    // only foregrounds, leaving the terminal's own background below.
    #[test]
    fn test_render_odd_height() {
        let data = encode(1, 3, |_, _| [1, 2, 3, 255]);
        let lines = render(&data, 80, 24).expect("decode");
        assert_eq!(lines.len(), 2, "rows = {lines:?}, want 2");
        assert!(
            lines[1].contains("\x1b[49m") && !lines[1].contains("\x1b[48;2"),
            "odd row must keep the terminal background: {:?}",
            lines[1]
        );
    }

    // Go: internal/imgterm/imgterm_test.go:83 TestRenderBadData — undecodable bytes are an error
    // whose Display is Go's `decode image: %w`.
    #[test]
    fn test_render_bad_data() {
        let err = render(b"not an image", 80, 24).expect_err("want a decode error");
        assert!(err.to_string().starts_with("decode image: "), "err = {err}");
    }

    // Go: internal/imgterm/imgterm_test.go:91 TestRenderHeightCap — a tall image is height-bound:
    // rows never exceed `max_rows` and the width shrinks to keep the aspect.
    #[test]
    fn test_render_height_cap() {
        let data = encode(100, 400, |_, _| [5, 5, 5, 255]);
        let lines = render(&data, 72, 14).expect("decode");
        assert!(lines.len() <= 14, "rows = {}, want ≤ 14", lines.len());
        // 28 px tall → width 100·28/400 = 7 cells.
        assert_eq!(lines[0].matches(UPPER_HALF).count(), 7);
    }

    /// New (no Go twin — Go's `image.Decode` cannot produce a zero-sized picture through the
    /// same path): a budget below one cell still renders exactly one cell row.
    #[test]
    fn zero_budget_clamps_to_one_cell() {
        let data = encode(4, 4, |_, _| [0, 0, 0, 255]);
        let lines = render(&data, 0, 0).expect("decode");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].matches(UPPER_HALF).count(), 1);
    }

    /// New: alpha composites over black (`c·a/255`), the Go premultiplied read's twin.
    #[test]
    fn alpha_blends_over_black() {
        let data = encode(1, 2, |_, _| [255, 255, 255, 0]);
        let lines = render(&data, 80, 24).expect("decode");
        assert_eq!(
            lines[0], "\x1b[38;2;0;0;0m\x1b[48;2;0;0;0m▀\x1b[0m",
            "a fully transparent picture blends to black"
        );
    }

    /// A placed picture takes exactly the cells its half blocks take, so one can stand in for the other;
    /// a picture the half blocks show pixel for pixel is not placed.
    #[test]
    fn a_placement_is_the_half_blocks_box() {
        for (w, h) in [(200, 100), (100, 400), (1024, 1024), (73, 1), (30, 29)] {
            let data = encode(w, h, |_, _| [7, 7, 7, 255]);
            let half = render(&data, 72, 14).expect("decode");
            let (cols, rows) =
                placement(&decode(&data).expect("decode"), 72, 14).expect("it is scaled down");
            assert_eq!(rows, half.len(), "{w}×{h}");
            assert_eq!(cols, ansi_width(&half[0]), "{w}×{h}");
        }
        for (w, h) in [(2, 2), (72, 28)] {
            let small = decode(&encode(w, h, |_, _| [7, 7, 7, 255])).expect("decode");
            assert_eq!(placement(&small, 72, 14), None, "{w}×{h} is 1:1 already");
        }
    }

    /// Every cell carries the id's color, the placeholder and both of its diacritics, one column wide.
    #[test]
    fn placeholder_rows_name_the_row_and_the_column_on_every_cell() {
        assert_eq!(
            placeholder_rows(0x01_02_03, 2, 2),
            [
                "\x1b[38;2;1;2;3m\u{10EEEE}\u{305}\u{305}\u{10EEEE}\u{305}\u{30D}\x1b[39m",
                "\x1b[38;2;1;2;3m\u{10EEEE}\u{30D}\u{305}\u{10EEEE}\u{30D}\u{30D}\x1b[39m",
            ]
        );
        let full = placeholder_rows(9, MAX_PLACED, MAX_PLACED);
        assert_eq!(full.len(), MAX_PLACED);
        for row in full {
            assert_eq!(ansi_width(&row), MAX_PLACED, "one column per cell");
        }
    }

    /// A PNG goes as it is; another format is encoded; one too large is scaled down, its aspect kept.
    #[test]
    fn png_passes_a_png_and_encodes_the_rest() {
        let small = encode(100, 50, |x, _| [u8::try_from(x).unwrap(), 0, 0, 255]);
        let frame = decode(&small).expect("decode");
        assert_eq!(png(&small, &frame).expect("png"), small);

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .write_image(&[200; 40 * 30 * 3], 40, 30, image::ExtendedColorType::Rgb8)
            .expect("jpeg encode");
        let sent = png(&jpeg, &decode(&jpeg).expect("decode")).expect("png");
        assert!(sent.starts_with(b"\x89PNG"));
        assert_eq!(decode(&sent).expect("decode").dimensions(), (40, 30));

        let large = encode(MAX_SENT_PX * 2, 100, |_, _| [1, 2, 3, 255]);
        let sent = png(&large, &decode(&large).expect("decode")).expect("png");
        assert_eq!(
            decode(&sent).expect("decode").dimensions(),
            (MAX_SENT_PX, 50)
        );
    }
}
