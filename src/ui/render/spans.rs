//! `ansi_to_spans` — the ONE ANSI→ratatui parser (T-05).
//!
//! The region stores committed lines as raw pre-styled ANSI strings end-to-end (the
//! byte-exact-strings bar; the clip/wrap/re-emit theme law). This module converts them
//! at exactly two boundaries: the conversation viewport's visible rows and the frame rows. Coverage:
//! SGR 0/1/2/3/4/7/21–24/27/39/49, named colors 30–37/90–97 (+ their 40–47/100–107
//! backgrounds), 256-color 38;5/48;5 and truecolor 38;2/48;2 — round-trip pinned by the
//! WP44 goldens.
//!
//! OSC sequences are passed OVER zero-width: their text renders, the escapes contribute
//! nothing, and parsing never desyncs. An OSC 8 hyperlink is kept beside the line ([`Row`]'s
//! `links`: the display columns its text is drawn on and its URL) — a ratatui cell has no place
//! for one — and the screen writes it back around those cells (`render::links`).
//!
//! This boundary is also where the frame honours `NO_COLOR` (DIVERGENCES X-28): under
//! [`crate::app::color::ColorMode::Off`] a parsed foreground or background never reaches the
//! cell, while bold/faint/italic/underline/reverse do. Everything the terminal receives —
//! the frame rows, the committed scrollback, the surfaces — passes through here, so one
//! gate covers the whole frame side, and `ui::theme` stays what it is: the palette, not
//! the decision to use it. Crossterm has a `NO_COLOR` gate of its own, but it fires
//! INSIDE a `\x1b[…m` it has already opened, so every suppressed color used to arrive as
//! a bare `\x1b[m` — a full reset — and the attributes around it were lost.

use std::sync::Arc;

use ratatui::buffer::CellWidth as _;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::text::ansi::{escape_len_at, link_url};

/// Accumulated SGR state between escape sequences.
#[derive(Clone, Copy, Default)]
struct SgrState {
    fg: Option<Color>,
    bg: Option<Color>,
    mods: Modifier,
}

impl SgrState {
    /// The ratatui style for a span emitted under this state; with `color` off the
    /// foreground and background stay out of it and only the modifiers reach the cell.
    fn style(self, color: bool) -> Style {
        let mut st = Style::new();
        if color {
            if let Some(fg) = self.fg {
                st = st.fg(fg);
            }
            if let Some(bg) = self.bg {
                st = st.bg(bg);
            }
        }
        st.add_modifier(self.mods)
    }

    /// Applies one SGR parameter list (the bytes between `\x1b[` and `m`).
    fn apply(&mut self, params: &str) {
        let ps: Vec<u16> = params
            .split(';')
            .map(|p| {
                if p.is_empty() {
                    0
                } else {
                    p.parse().unwrap_or(0)
                }
            })
            .collect();
        let mut i = 0;
        while i < ps.len() {
            match ps[i] {
                0 => *self = Self::default(),
                1 => self.mods |= Modifier::BOLD,
                2 => self.mods |= Modifier::DIM,
                3 => self.mods |= Modifier::ITALIC,
                4 => self.mods |= Modifier::UNDERLINED,
                7 => self.mods |= Modifier::REVERSED,
                // 21 doubles as "bold off" in the wrap/carry pipeline; 22 is the
                // canonical normal-intensity reset (bold AND faint off).
                21 | 22 => self.mods &= !(Modifier::BOLD | Modifier::DIM),
                23 => self.mods &= !Modifier::ITALIC,
                24 => self.mods &= !Modifier::UNDERLINED,
                27 => self.mods &= !Modifier::REVERSED,
                30..=37 => self.fg = Some(named(ps[i] - 30, false)),
                39 => self.fg = None,
                40..=47 => self.bg = Some(named(ps[i] - 40, false)),
                49 => self.bg = None,
                90..=97 => self.fg = Some(named(ps[i] - 90, true)),
                100..=107 => self.bg = Some(named(ps[i] - 100, true)),
                38 | 48 => {
                    let (color, consumed) = extended(&ps[i + 1..]);
                    if let Some(c) = color {
                        if ps[i] == 38 {
                            self.fg = Some(c);
                        } else {
                            self.bg = Some(c);
                        }
                    }
                    i += consumed;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// The 8 named colors, base (30–37) or bright (90–97), in SGR order.
fn named(idx: u16, bright: bool) -> Color {
    if bright {
        match idx {
            0 => Color::DarkGray,
            1 => Color::LightRed,
            2 => Color::LightGreen,
            3 => Color::LightYellow,
            4 => Color::LightBlue,
            5 => Color::LightMagenta,
            6 => Color::LightCyan,
            _ => Color::White,
        }
    } else {
        match idx {
            0 => Color::Black,
            1 => Color::Red,
            2 => Color::Green,
            3 => Color::Yellow,
            4 => Color::Blue,
            5 => Color::Magenta,
            6 => Color::Cyan,
            _ => Color::Gray,
        }
    }
}

/// Parses the extended-color tail after a 38/48: `5;N` (indexed) or `2;R;G;B`
/// (truecolor). Returns the color and how many parameters were consumed.
fn extended(rest: &[u16]) -> (Option<Color>, usize) {
    match rest.first() {
        Some(5) => {
            let c = rest
                .get(1)
                .map(|n| Color::Indexed(u8::try_from(*n).unwrap_or(u8::MAX)));
            (c, 2)
        }
        Some(2) => {
            let c = match (rest.get(1), rest.get(2), rest.get(3)) {
                (Some(r), Some(g), Some(b)) => Some(Color::Rgb(
                    u8::try_from(*r).unwrap_or(u8::MAX),
                    u8::try_from(*g).unwrap_or(u8::MAX),
                    u8::try_from(*b).unwrap_or(u8::MAX),
                )),
                _ => None,
            };
            (c, 4)
        }
        // Malformed tail: swallow everything so later params cannot misparse.
        _ => (None, rest.len()),
    }
}

/// One raw ANSI row as the screen draws it.
#[derive(Debug, Default)]
pub(crate) struct Row {
    /// The styled text.
    pub(crate) line: Line<'static>,
    /// The hyperlinks over it, left to right.
    pub(crate) links: Vec<Link>,
}

/// A hyperlink over a row: the display columns `[from, to)` its text is drawn on, and its URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) from: u16,
    pub(crate) to: u16,
    pub(crate) url: Arc<str>,
}

/// Parses one raw ANSI row into a styled [`Row`] under the process's color
/// decision ([`crate::app::color::enabled`]).
///
/// Only SGR sequences change the style and only OSC 8 the link; every other CSI and OSC is
/// skipped, and a bare two-byte escape is dropped. The text between escapes lands in spans
/// carrying the accumulated style.
pub(crate) fn ansi_to_spans(s: &str) -> Row {
    ansi_to_spans_with(s, crate::app::color::enabled())
}

/// [`ansi_to_spans`] with the color decision made explicit: `false` keeps every parsed
/// foreground and background out of the cells, and every hyperlink (the `NO_COLOR` frame).
pub(crate) fn ansi_to_spans_with(s: &str, color: bool) -> Row {
    let bytes = s.as_bytes();
    let mut spans: Vec<Span<'static>> = Vec::new();
    // Each span's URL, beside `spans`.
    let mut urls: Vec<Option<Arc<str>>> = Vec::new();
    let mut state = SgrState::default();
    let mut link: Option<Arc<str>> = None;
    let mut i = 0;
    while i < s.len() {
        let text = &s[i..i + s[i..].find('\x1b').unwrap_or(s.len() - i)];
        if !text.is_empty() {
            spans.push(Span::styled(text.to_owned(), state.style(color)));
            urls.push(link.clone());
            i += text.len();
            continue;
        }
        let n = escape_len_at(bytes, i);
        if n == 0 {
            // Another escape: ESC and one character.
            i += 1 + s[i + 1..].chars().next().map_or(0, char::len_utf8);
            continue;
        }
        let seq = &s[i..i + n];
        i += n;
        if let Some(params) = seq.strip_prefix("\x1b[").and_then(|p| p.strip_suffix('m')) {
            if params.bytes().all(|c| c.is_ascii_digit() || c == b';') {
                state.apply(params);
            }
        } else if color && let Some(url) = link_url(seq) {
            // A control character would end or escape the sequence the screen writes it in.
            let url: String = url.chars().filter(|c| !c.is_control()).collect();
            link = (!url.is_empty()).then(|| url.into());
        }
    }
    Row {
        links: links(&spans, urls),
        line: Line::from(spans),
    }
}

/// The columns each URL of `urls` (one entry per span) covers, neighbours of one URL joined —
/// measured on the graphemes and by the ruler ratatui places them with.
fn links(spans: &[Span<'_>], urls: Vec<Option<Arc<str>>>) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    if urls.iter().all(Option::is_none) {
        return out;
    }
    let mut to = 0u16;
    for (span, url) in spans.iter().zip(urls) {
        let from = to;
        for g in span.styled_graphemes(Style::default()) {
            to = to.saturating_add(g.symbol.cell_width());
        }
        let Some(url) = url.filter(|_| from < to) else {
            continue;
        };
        match out.last_mut() {
            Some(last) if last.to == from && last.url == url => last.to = to,
            _ => out.push(Link { from, to, url }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier, Style};

    use super::ansi_to_spans_with;

    fn spans(s: &str, color: bool) -> Vec<(String, Style)> {
        ansi_to_spans_with(s, color)
            .line
            .spans
            .into_iter()
            .map(|sp| (sp.content.into_owned(), sp.style))
            .collect()
    }

    /// The row every `NO_COLOR` frame assertion is about: a named color, a 256-color
    /// background, a truecolor foreground and three attributes in one line.
    const ROW: &str = "\x1b[36m❯ \x1b[0m\x1b[48;5;236mfield\x1b[0m \x1b[2;38;2;1;2;3mhint\x1b[0m \x1b[1;4;7mtab\x1b[0m";

    // X-28: with color off, no cell carries a foreground or a background — and every
    // attribute the same row carried is still there.
    #[test]
    fn no_color_keeps_attributes_and_drops_every_color() {
        let got = spans(ROW, false);
        for (text, style) in &got {
            assert_eq!(style.fg, None, "{text:?} kept a foreground");
            assert_eq!(style.bg, None, "{text:?} kept a background");
        }
        let hint = got.iter().find(|(t, _)| t == "hint").expect("hint span");
        assert!(hint.1.add_modifier.contains(Modifier::DIM));
        let tab = got.iter().find(|(t, _)| t == "tab").expect("tab span");
        assert!(tab.1.add_modifier.contains(Modifier::BOLD));
        assert!(tab.1.add_modifier.contains(Modifier::UNDERLINED));
        assert!(tab.1.add_modifier.contains(Modifier::REVERSED));
        // The text itself is untouched: the gate is on the style, never on the glyphs.
        let text: String = got.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(text, "❯ field hint tab");
    }

    // The same row with color on is the control: the colors the gate removes are there.
    #[test]
    fn color_on_carries_every_color() {
        let got = spans(ROW, true);
        assert_eq!(got[0].1.fg, Some(Color::Cyan));
        let field = got.iter().find(|(t, _)| t == "field").expect("field span");
        assert_eq!(field.1.bg, Some(Color::Indexed(236)));
        let hint = got.iter().find(|(t, _)| t == "hint").expect("hint span");
        assert_eq!(hint.1.fg, Some(Color::Rgb(1, 2, 3)));
        assert!(hint.1.add_modifier.contains(Modifier::DIM));
    }
    fn links(s: &str, color: bool) -> Vec<(u16, u16, String)> {
        ansi_to_spans_with(s, color)
            .links
            .into_iter()
            .map(|l| (l.from, l.to, l.url.to_string()))
            .collect()
    }

    /// T-05: a hyperlink is the columns its text is drawn on — across a style change inside it,
    /// with either terminator, over wide characters; two side by side stay two.
    #[test]
    fn a_hyperlink_is_kept_as_the_columns_it_covers() {
        let row = "a \x1b]8;;http://e/1\x1b\\b\x1b[1m中c\x1b[0m\x1b]8;;\x1b\\\x1b]8;id=x;http://e/2;y\x07文\x1b]8;;\x07 z";
        assert_eq!(
            links(row, true),
            [
                (2, 6, "http://e/1".to_owned()),
                (6, 8, "http://e/2;y".to_owned())
            ]
        );
        let text: String = spans(row, true).into_iter().map(|(t, _)| t).collect();
        assert_eq!(text, "a b中c文 z");
        assert_eq!(links(row, false), [], "NO_COLOR has no hyperlink");
    }

    /// A URL's control characters — C0, DEL and C1, whose U+009C ends an OSC in some terminals —
    /// never leave this boundary.
    #[test]
    fn a_urls_control_characters_are_dropped() {
        let row = "\x1b]8;;http://e/\x1bc\r\n\u{7f}\u{9c}x\x07t";
        assert_eq!(links(row, true), [(0, 1, "http://e/cx".to_owned())]);
        assert_eq!(links("\x1b]8;;\u{9c}\x07t", true), []);
    }
}
