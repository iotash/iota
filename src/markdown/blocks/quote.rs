//! The quote block: its line recognizers and buffering state ([`QuoteBlock`],
//! markdown.go:993-1006) and the renderQuote twin (markdown.go:1057-1090) — the inner lines are
//! a mini-document rendered recursively through a CHILD `Writer` at width−2 (lists,
//! headings, tables, code, math, and nested quotes inside a quote reuse the full
//! pipeline), then every visual row is fronted by the cyan `│` bar with one column of
//! padding; overlong plain paragraphs soft-wrap at the pinned width while the child's
//! already-fitted tables/code pass through un-rewrapped; under no-color the bar glyph
//! is still drawn, colorless (`TUI_DESIGN` §7).

use std::sync::{Arc, Mutex};

use crate::markdown::Sink;
use crate::markdown::blocks::table::word_wrap_ansi;
use crate::markdown::fragment::{Fragment, Source};
use crate::markdown::style::Style;
use crate::markdown::{RenderOptions, Writer};
use crate::sync::lock;
use crate::text::ansi::ansi_width;
use crate::text::line::Line;

/// The terminal columns the quote frame adds around its text: the left border glyph
/// (1) plus one column of padding (markdown.go quoteBorderCols).
pub(crate) const QUOTE_BORDER_COLS: usize = 2;

/// isQuoteLine twin: the trimmed form is exactly `">"` or starts with `"> "`.
pub(crate) fn is_quote_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == ">" || trimmed.starts_with("> ")
}

/// stripQuoteMarker twin: removes exactly ONE leading `"> "` (or a bare `">"`).
pub(crate) fn strip_quote_marker(line: &str) -> &str {
    let trimmed = line.trim();
    if trimmed == ">" {
        return "";
    }
    trimmed.strip_prefix("> ").unwrap_or(trimmed)
}

/// A quote block: the inner lines with their `> ` markers stripped (markdown.go:993-1006).
pub(crate) struct QuoteBlock {
    body: Vec<String>,
}

impl QuoteBlock {
    /// A block opened by its first quote line.
    pub(crate) fn open(line: &str) -> Self {
        let mut quote = Self { body: Vec::new() };
        quote.append(line);
        quote
    }

    pub(crate) fn append(&mut self, line: &str) {
        self.body.push(strip_quote_marker(line).to_owned());
    }

    /// The marker-stripped inner lines so far as the block's source (`None`: an empty body
    /// renders nothing). The bar and the inner document are laid out at every width
    /// ([`render_quote`]).
    pub(crate) fn fragment(&self, opts: RenderOptions) -> Option<Fragment> {
        if self.body.is_empty() {
            return None;
        }
        Some(Fragment::new(Source::Quote(self.body.clone()), opts))
    }
}

/// The child sink capturing the recursive mini-document render: its text rows as lines of their
/// own, its blocks as the lines they lay out (their joins, decoration and cells kept for a copy).
/// `Arc<Mutex<_>>` rather than `Rc<RefCell<_>>` only because `Sink` is `Send`
/// (DEVIATIONS3 `[WP49]`); the child render is single-threaded and never contends.
struct BufSink {
    out: Arc<Mutex<Vec<Line>>>,
    width: usize,
    /// The lists kept so far: a child block's lists are numbered after them, so each list of the
    /// quote keeps its own identity ([`Item::list`](crate::text::line::Item::list)).
    lists: usize,
}

impl Sink for BufSink {
    /// The Writer writes whole rows, each ending in `\n`.
    fn write(&mut self, rendered: &str) {
        let rendered = rendered.strip_suffix('\n').unwrap_or(rendered);
        lock(&self.out).extend(rendered.split('\n').map(Line::new));
    }

    fn write_block(&mut self, block: Fragment) {
        let mut lines = block.laid(self.width);
        let base = self.lists;
        for item in lines.iter_mut().filter_map(|l| l.copy.item.as_mut()) {
            item.list += base;
            self.lists = self.lists.max(item.list + 1);
        }
        lock(&self.out).extend(lines);
    }

    fn width(&self) -> usize {
        self.width
    }
}

/// renderQuote twin (markdown.go:1064-1090). The child renders at
/// `inner = width − QUOTE_BORDER_COLS` (min 3) so nested blocks fit inside the frame;
/// the whole content then renders behind the bar with the style width pinned to
/// `width − 1` (min 3 — the content area including the one-column left padding,
/// excluding the border glyph), so text wraps at width−2 and the `│` bar is drawn on
/// EVERY visual row. The child already laid out tables/code to at most `inner`
/// columns, so those rows never exceed the pin and pass through intact — only
/// overlong paragraphs (which the child leaves unwrapped) soft-wrap. Rows pad to the
/// pinned width, the lipgloss block shape.
///
/// For a copy (copy-joins) the bar and its padding column are decoration on every row (a nested
/// quote's two bars four columns), the row's padding too; a paragraph's wrap joins as the wrap
/// says.
pub(crate) fn render_quote(body: &[String], width: usize, opts: RenderOptions) -> Vec<Line> {
    let inner = width
        .saturating_sub(QUOTE_BORDER_COLS)
        .max(QUOTE_BORDER_COLS + 1);
    let out = Arc::new(Mutex::new(Vec::new()));
    let mut child = Writer::new(
        Box::new(BufSink {
            out: Arc::clone(&out),
            width: inner,
            lists: 0,
        }),
        opts,
    );
    child.write(format!("{}\n", body.join("\n")).as_bytes());
    child.flush();
    drop(child);

    let mut content = std::mem::take(&mut *lock(&out));
    while content.last().is_some_and(|l| l.text.is_empty()) {
        content.pop();
    }
    if content.is_empty() {
        content.push(Line::new(String::new())); // an all-blank body still renders one bar row
    }
    let pin = width.saturating_sub(1).max(QUOTE_BORDER_COLS + 1);
    let text_w = pin - 1; // minus the left padding column: text wraps at width−2
    let bar = Style::default().fg(6).render("│", opts.color);
    let lead = format!("{bar} ");

    let mut rows: Vec<Line> = Vec::new();
    for line in content {
        let wrapped: Vec<Line> = if ansi_width(&line.text) > text_w {
            let mut pieces = word_wrap_ansi(&line.text, text_w);
            if let Some(first) = pieces.first_mut() {
                first.copy.join = line.copy.join;
                first.copy.skip = line.copy.skip;
                first.copy.item.clone_from(&line.copy.item);
            }
            pieces
        } else {
            vec![line]
        };
        for mut v in wrapped {
            let pad = text_w.saturating_sub(ansi_width(&v.text));
            v.text.push_str(&" ".repeat(pad));
            v.copy.pad += pad;
            rows.push(v.behind(&lead, QUOTE_BORDER_COLS, true));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{is_quote_line, strip_quote_marker};

    // Go: internal/markdown/markdown.go:993-1006 quote line shapes.
    #[test]
    fn quote_marker_pins() {
        assert!(is_quote_line("> x"));
        assert!(is_quote_line("  >"));
        assert!(!is_quote_line(">x"));
        assert_eq!(strip_quote_marker(">"), "");
        assert_eq!(strip_quote_marker("> quoted"), "quoted");
        assert_eq!(strip_quote_marker("  > q"), "q");
    }
}
