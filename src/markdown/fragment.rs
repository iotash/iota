//! A buffering block once it has closed, kept as its SOURCE (tui-plan S7a): the five
//! width-dependent elements of a reply — a fenced code block, a table, a list, a quote, a display
//! formula — render from it at whatever width they are laid out at, so a terminal that changes
//! width re-lays each one out instead of wrapping the rows of another width.
//!
//! The [`crate::markdown::Writer`] builds one when a block flushes and hands it to its sink
//! ([`crate::markdown::Sink::write_block`]); a sink that only needs text writes
//! [`Fragment::render`] at its own width, the terminal's keeps the fragment.

use crate::markdown::RenderOptions;
use crate::markdown::blocks::code::indent_code;
use crate::markdown::blocks::list::{ListItem, render_list};
use crate::markdown::blocks::math::render_math;
use crate::markdown::blocks::quote::render_quote;
use crate::markdown::blocks::table::render_table;
use crate::text::line::{Line, texts};

/// What a fragment renders from.
pub(crate) enum Source {
    /// A fenced code block, already highlighted (the highlight does not depend on the width).
    Code(String),
    /// A table's parsed cells and its `|---|` row flags.
    Table {
        rows: Vec<Vec<String>>,
        seps: Vec<bool>,
    },
    /// A list's parsed items.
    List { items: Vec<ListItem>, loose: bool },
    /// A quote's inner lines, markers stripped (a mini-document).
    Quote(Vec<String>),
    /// A display formula's source.
    Math(String),
}

/// One closed buffering block: its source and the options it renders with.
pub struct Fragment {
    src: Source,
    opts: RenderOptions,
}

impl Fragment {
    pub(crate) const fn new(src: Source, opts: RenderOptions) -> Self {
        Self { src, opts }
    }

    /// The block laid out at `width` columns, every row it renders (trailing blank rows
    /// included), each with what a copy needs to know about it ([`Line`]).
    pub fn laid(&self, width: usize) -> Vec<Line> {
        let width = if width == 0 { 80 } else { width };
        match &self.src {
            Source::Code(code) => indent_code(code, width),
            Source::Table { rows, seps } => render_table(rows, seps, width, self.opts),
            Source::List { items, loose } => render_list(items, *loose, self.opts, width),
            Source::Quote(body) => render_quote(body, width, self.opts),
            Source::Math(src) => render_math(src, width),
        }
    }

    /// The block laid out at `width` columns, trailing newline included — exactly what the
    /// streaming renderer writes for it at that width.
    pub fn render(&self, width: usize) -> String {
        let mut out = texts(self.laid(width)).join("\n");
        out.push('\n');
        out
    }

    /// [`Fragment::laid`] without its trailing blank rows (a code block whose source ends in
    /// blank lines renders them as indent-only rows): a block carries no trailing blank, the
    /// transcript's latch law, which a laid-out block reaches as content and so cannot apply
    /// itself.
    pub fn lines(&self, width: usize) -> Vec<Line> {
        let mut rows = self.laid(width);
        while rows
            .last()
            .is_some_and(|r| crate::text::ansi::strip_sgr(&r.text).trim().is_empty())
        {
            rows.pop();
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use crate::markdown::blocks::code::CodeBlock;
    use crate::markdown::blocks::list::ListBlock;
    use crate::markdown::blocks::quote::QuoteBlock;
    use crate::markdown::blocks::table::TableBlock;
    use crate::markdown::{CodeTheme, RenderOptions};
    use crate::text::line::Join::{self, Glue, Space, Start};
    use crate::text::line::Line;
    use crate::text::line::Row;

    const PLAIN: RenderOptions = RenderOptions {
        color: false,
        code_theme: CodeTheme::Monokai,
        hide_link_urls: false,
    };

    /// Each line as (text, join, skip, pad).
    fn shape(lines: &[Line]) -> Vec<(&str, Join, usize, usize)> {
        lines
            .iter()
            .map(|l| (l.text.as_str(), l.copy.join, l.copy.skip, l.copy.pad))
            .collect()
    }

    /// A list item the layout wrapped: the bullet's row starts the line, the wrapped rows join it
    /// with a space and skip the hanging indent; a nested item's indent is decoration too (the
    /// nesting is copied as markdown, from its level), its own wrapped row skips both indents.
    /// Every row says its item; a first row its markdown marker and where its text starts.
    #[test]
    fn a_lists_rows_say_their_joins_and_their_indent() {
        let mut list = ListBlock::open("- a very long item that continues here");
        assert!(list.consume("  - nested item long enough"));
        assert!(list.consume("- short"));
        let lines = list.fragment(PLAIN).unwrap().lines(24);
        assert_eq!(
            shape(&lines),
            [
                ("• a very long item that", Start, 0, 0),
                ("  continues here", Space, 2, 0),
                ("  • nested item long", Start, 2, 0),
                ("    enough", Space, 4, 0),
                ("• short", Start, 0, 0),
            ]
        );
        let items: Vec<_> = lines
            .iter()
            .map(|l| {
                let it = l.copy.item.as_ref().unwrap();
                (
                    it.n,
                    it.indent,
                    it.marker.as_str(),
                    match &it.row {
                        Row::Head(h) => Some(h.text),
                        _ => None,
                    },
                )
            })
            .collect();
        assert_eq!(
            items,
            [
                (0, 0, "- ", Some(2)),
                (0, 0, "- ", None),
                (1, 2, "- ", Some(4)),
                (1, 2, "- ", None),
                (2, 0, "- ", Some(2)),
            ]
        );
    }

    /// A quote: the bar and its padding column are decoration on every row, a nested quote's
    /// two bars four columns; the padding is padding; the wrapped paragraph joins with a space.
    #[test]
    fn a_quotes_rows_skip_their_bars_and_their_padding() {
        let mut quote = QuoteBlock::open("> quoted words that wrap here");
        quote.append(">");
        quote.append("> > inner");
        let lines = quote.fragment(PLAIN).unwrap().lines(16);
        assert_eq!(
            shape(&lines),
            [
                ("│ quoted words  ", Start, 2, 2),
                ("│ that wrap here", Space, 2, 0),
                ("│               ", Start, 2, 14),
                ("│ │ inner       ", Start, 4, 7),
            ]
        );
    }

    /// A code block: its two-column margin is decoration on every row (owner 2026-12-06), a
    /// line's own indentation is text; a line the layout wrapped glues its rows on.
    #[test]
    fn a_code_blocks_margin_is_decoration_and_its_wrapped_line_glues() {
        let mut code = CodeBlock::new("", PLAIN);
        code.push("fn f() {");
        code.push("    let x = 1;");
        code.push("}");
        let lines = code.fragment(PLAIN).unwrap().lines(10);
        assert_eq!(
            shape(&lines),
            [
                ("  fn f() {", Start, 2, 0),
                ("      let ", Start, 2, 0),
                ("  x = 1;", Glue, 2, 0),
                ("  }", Start, 2, 0),
            ]
        );
    }

    /// A table: every line carries its cells (a border none), each cell's area, padding and
    /// place in the grid, a wrapped cell's second piece joining with a space and a `<br>` line
    /// starting anew.
    #[test]
    fn a_tables_lines_carry_their_cells() {
        let mut table = TableBlock::open("| a | b |");
        table.push("|---|---|");
        table.push("| one two | x<br>y |");
        let lines = table.fragment(PLAIN).unwrap().lines(14);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "┌─────┬─────┐",
                "│ a   │ b   │",
                "├─────┼─────┤",
                "│ one │ x   │",
                "│ two │ y   │",
                "└─────┴─────┘",
            ]
        );
        let cells = |i: usize| {
            lines[i]
                .copy
                .cells
                .clone()
                .unwrap()
                .iter()
                .map(|c| (c.from, c.to, c.pad, c.row, c.col, c.join))
                .collect::<Vec<_>>()
        };
        assert_eq!(cells(0), []);
        assert_eq!(cells(1), [(2, 5, 2, 0, 0, Start), (8, 11, 2, 0, 1, Start)]);
        assert_eq!(cells(3), [(2, 5, 0, 1, 0, Start), (8, 11, 2, 1, 1, Start)]);
        assert_eq!(cells(4), [(2, 5, 0, 1, 0, Space), (8, 11, 2, 1, 1, Start)]);
    }
}
