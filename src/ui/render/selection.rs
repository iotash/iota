//! In-app selection over the conversation (tui-plan S6, D3): what a drag or a double-click
//! selects, how it is drawn, and the text it copies.
//!
//! A point is a display cell of the BUFFER, not of the screen: a block number (blocks are numbered
//! as committed, so the cap dropping old ones moves nothing), a display line within that block, and
//! a display column. A selection can therefore run past the viewport — the drag scrolls it, and the
//! ends stay on their text while new output arrives.
//!
//! - **Drawn** as a fill on the screen's cells only — the cells a copy takes and no other
//!   ([`taken`], ONE rule for both: what is not copied is not selected): the cells keep their foreground
//!   and take the `theme::SELECTION_BG` background, their reverse dropped (a user block's cells
//!   read as the fill too); under `NO_COLOR` reverse video instead. The rows themselves are
//!   never touched, so a write-out (`Ctrl+O`, the exit) never carries a selection's styling.
//! - **Copied** as TEXT, not as the picture of the screen ([`text`]; copy-joins, owner 2026-12-06):
//!   SGR stripped; a line the screen or a layout wrapped joined back into one — with one space
//!   where the wrap ate one, verbatim where it broke a word ([`Join`]); the decoration a layout
//!   draws around its text — a quote's bar, the user block's bar and gutter, a list's hanging
//!   indent, a code block's margin, a padded row's padding — left out ([`CopyMap`]'s `skip` and `pad`); a table given
//!   back as a GFM pipe table of the cells touched, or one cell's text alone when only one is
//!   ([`Copy::table`]). Every other line — between blocks, and a block's own lines — separated by
//!   `\n`, trailing blanks trimmed.
//! - **A word** ([`word_bytes`], [`word_at`] its columns) is a run of letters, digits and the punctuation of paths, URLs and
//!   identifiers (`_-./~+:@\`), the way terminals double-click; a trailing `.`, `,` or `:` is a
//!   sentence's, not the word's.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::text::line::{Cell, CopyMap, Join, Line, Row};
use crate::text::width::{graphemes, str_width};

/// One display cell of the conversation buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Point {
    /// The block's number (`Conversation` numbers blocks as committed).
    pub(crate) row: u64,
    /// The display line within the block at the width it is drawn at.
    pub(crate) line: usize,
    /// The display column.
    pub(crate) col: usize,
}

impl Ord for Point {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.row, self.line, self.col).cmp(&(other.row, other.line, other.col))
    }
}

impl PartialOrd for Point {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A selection: where the press was and where the pointer is now. Either may come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) anchor: Point,
    pub(crate) head: Point,
}

impl Selection {
    /// The ends in document order, both inclusive.
    pub(crate) fn ordered(&self) -> (Point, Point) {
        if self.head < self.anchor {
            (self.head, self.anchor)
        } else {
            (self.anchor, self.head)
        }
    }

    /// The columns `[from, to)` it covers on display line `(row, line)`, whose text is `cols`
    /// wide — `None` when it covers none. A line wholly inside covers its text (one cell at least,
    /// so a selected blank line shows).
    pub(crate) fn span(&self, row: u64, line: usize, cols: usize) -> Option<(usize, usize)> {
        let (start, end) = self.ordered();
        let here = (row, line);
        if here < (start.row, start.line) || here > (end.row, end.line) {
            return None;
        }
        let from = if here == (start.row, start.line) {
            start.col
        } else {
            0
        };
        let to = if here == (end.row, end.line) {
            end.col + 1
        } else {
            cols.max(1)
        };
        (from < to).then_some((from, to))
    }
}

/// The text a selection copies. `lines_of(block)` is the plain (SGR-stripped) display lines of a
/// block at the width the selection was made at, each with what a copy reads off it, `None` once
/// the block is gone. Each block starts a line of its own; a run of a table's lines copies as the
/// table ([`Copy::table`]), a spacer row as nothing, every other line as [`Copy::line`] says. A
/// list of a block that the selection reaches two or more items of copies in markdown form
/// ([`lists`], [`prefix`]); a list it reaches one item of copies as drawn.
pub(crate) fn text(sel: &Selection, mut lines_of: impl FnMut(u64) -> Option<Vec<Line>>) -> String {
    let (start, end) = sel.ordered();
    let mut out = Copy::default();
    for row in start.row..=end.row {
        let Some(lines) = lines_of(row) else { continue };
        out.open = false;
        out.lists = lists(
            sel,
            row,
            lines.iter().map(|l| (&l.copy, str_width(&l.text))),
        );
        let mut i = 0;
        while i < lines.len() {
            if lines[i].copy.omit {
                i += 1;
                continue;
            }
            if lines[i].copy.cells.is_some() {
                let j = (i..lines.len())
                    .find(|&k| lines[k].copy.cells.is_none())
                    .unwrap_or(lines.len());
                out.table(sel, row, i, &lines[i..j]);
                i = j;
                continue;
            }
            if let Some((from, to)) = sel.span(row, i, str_width(&lines[i].text)) {
                out.line(&lines[i], from, to);
            }
            i += 1;
        }
    }
    let out: Vec<&str> = out.lines.iter().map(|l| l.trim_end()).collect();
    out.join("\n")
}

/// The lists of a block in markdown form — those the selection reaches two or more items of —
/// each with the least indent of its items reached (`Item::list` → least). Every list decides
/// alone: a block may hold one in markdown form and another as drawn (a quote with two lists).
pub(crate) type Lists = BTreeMap<usize, usize>;

/// The [`Lists`] of a block's `lines` (each with its width) for `sel`. The copy ([`text`]) and the
/// fill (`Screen::selected_cells`) both ask it of the whole block — rows scrolled out of view
/// included — so they agree on each list's form and on how far each item's prefix is indented.
pub(crate) fn lists<'a>(
    sel: &Selection,
    row: u64,
    lines: impl IntoIterator<Item = (&'a CopyMap, usize)>,
) -> Lists {
    let mut reached: BTreeMap<usize, (BTreeSet<usize>, usize)> = BTreeMap::new();
    for (i, (map, cols)) in lines.into_iter().enumerate() {
        if !map.omit
            && sel.span(row, i, cols).is_some()
            && let Some(item) = &map.item
        {
            let (items, least) = reached
                .entry(item.list)
                .or_insert((BTreeSet::new(), usize::MAX));
            items.insert(item.n);
            *least = (*least).min(item.indent);
        }
    }
    reached
        .into_iter()
        .filter(|(_, (items, _))| items.len() > 1)
        .map(|(list, (_, least))| (list, least))
        .collect()
}

/// What a list item's row is written with in front of its text in markdown form, and the columns
/// the fill lights for it — the ONE rule for the prefix, asked by [`Copy::line`] and [`taken`].
/// `opens`: the row opens a line of the copy (a `Start`, or the row the selection starts on).
/// - The first row: the indent less its list's least, then the marker. Lit: as many columns as
///   the indent written, right before the alignment pad (never lit), and the DRAWN marker's cells
///   (`☐ ` for a written `- [ ] `).
/// - A row the first paragraph wrapped onto, opening the copy: the same indent and marker — the
///   item's prefix completed, so the copy is still a list. Those columns are on the row above,
///   outside the selection, so they are not lit: the ONE exception to "what is not copied is not
///   selected" (here: what is copied is not all selected).
/// - A later paragraph's row opening a line: the indent less the least, then the marker's
///   continuation width ([`Item::hang`](crate::text::line::Item::hang)) in spaces — a later
///   paragraph of an item needs that indent to stay in it. Lit: as many columns, right before
///   the text.
fn prefix<'a>(copy: &'a CopyMap, lists: &Lists, opens: bool) -> Option<Prefix<'a>> {
    let item = copy.item.as_ref()?;
    let indent = item.indent.saturating_sub(*lists.get(&item.list)?);
    Some(match &item.row {
        Row::Head(head) => {
            let end = copy.skip.saturating_sub(head.pad);
            Prefix {
                spaces: indent,
                marker: &item.marker,
                lit: [(end.saturating_sub(indent), end), (copy.skip, head.text)],
            }
        }
        _ if !opens => return None,
        Row::Lead => Prefix {
            spaces: indent,
            marker: &item.marker,
            lit: [(0, 0); 2],
        },
        Row::Body => {
            let spaces = indent + item.hang;
            Prefix {
                spaces,
                marker: "",
                lit: [(copy.skip.saturating_sub(spaces), copy.skip), (0, 0)],
            }
        }
    })
}

/// A list item's row's [`prefix`]: the spaces and the marker written, the columns lit.
struct Prefix<'a> {
    spaces: usize,
    marker: &'a str,
    lit: [(usize, usize); 2],
}

/// A copy being built: its lines; whether the last one may still be joined onto; the block's
/// lists in markdown form ([`lists`]).
#[derive(Default)]
struct Copy {
    lines: Vec<String>,
    open: bool,
    lists: Lists,
}

impl Copy {
    /// Display columns `[from, to)` of `line`, less its decoration (`skip` at the start, `pad` at
    /// the end): a `Start` (or the first line taken) opens a line of the copy; a `Space` joins the
    /// last one with exactly one space, its own leading blanks (a hanging indent) dropped and the
    /// last one's trailing blanks (a padded row's) trimmed; a `Glue` is appended verbatim.
    ///
    /// In markdown form a list item's row that opens a line is written behind its [`prefix`]: a
    /// first row as its indent and markdown marker followed by the text selected on it, wherever
    /// on the row the span starts (before the marker, inside it or inside the text).
    fn line(&mut self, line: &Line, from: usize, to: usize) {
        let join = line.copy.join;
        let opens = !self.open || join == Join::Start;
        let pre = prefix(&line.copy, &self.lists, opens);
        let (a, b) = line_cols(&line.copy, str_width(&line.text), from, to, pre.is_some());
        let piece = slice_cols(&line.text, a, b);
        let last = match self.lines.last_mut() {
            Some(last) if self.open && join != Join::Start => last,
            _ => {
                let piece = if join == Join::Space {
                    piece.trim_start()
                } else {
                    &piece
                };
                self.lines.push(match pre {
                    Some(p) => format!("{}{}{piece}", " ".repeat(p.spaces), p.marker),
                    None => piece.to_owned(),
                });
                self.open = true;
                return;
            }
        };
        if join == Join::Space {
            let piece = piece.trim_start();
            if piece.is_empty() {
                return;
            }
            last.truncate(last.trim_end().len());
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(piece);
        } else {
            last.push_str(&piece);
        }
    }

    /// The lines `lines` of a table — display lines `first..` of block `row` — as the selection
    /// touches them: the selected text of every cell it reaches, each cell's pieces joined as the
    /// cell's wrap says and its `<br>` lines kept apart. One cell: its text alone, a line of the
    /// copy per `<br>` line. More: a GFM pipe table — the header row first (its cells empty where
    /// the selection did not reach them), the `|---|` rule, then the other rows touched, every
    /// column on each row, the cells not reached empty, a `|` in a cell written `\|` and its
    /// `<br>` lines rejoined with `<br>` — so the copy always parses as a table (Codex CLI's rule,
    /// `copy-table-research.md`). Borders are never copied.
    fn table(&mut self, sel: &Selection, row: u64, first: usize, lines: &[Line]) {
        let mut cells: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
        let mut cols = 0;
        for (k, line) in lines.iter().enumerate() {
            let spans = line.copy.cells.as_deref().unwrap_or_default();
            cols = spans.iter().map(|c| c.col + 1).fold(cols, usize::max);
            let Some((from, to)) = sel.span(row, first + k, str_width(&line.text)) else {
                continue;
            };
            for c in spans.iter().filter(|c| from < c.to && c.from < to) {
                let (a, b) = cell_cols(c, from, to);
                let piece = slice_cols(&line.text, a, b);
                let segs = cells.entry((c.row, c.col)).or_default();
                match (segs.last_mut(), c.join) {
                    (Some(seg), Join::Space) => {
                        let piece = piece.trim();
                        if !piece.is_empty() {
                            seg.truncate(seg.trim_end().len());
                            if !seg.is_empty() {
                                seg.push(' ');
                            }
                            seg.push_str(piece);
                        }
                    }
                    (Some(seg), Join::Glue) => seg.push_str(&piece),
                    _ => segs.push(piece),
                }
            }
        }
        self.open = false;
        if cells.len() <= 1 {
            for segs in cells.into_values() {
                for seg in segs {
                    self.lines.push(seg.trim().to_owned());
                }
            }
            return;
        }
        let cell = |r: usize, c: usize| {
            cells.get(&(r, c)).map_or_else(String::new, |segs| {
                segs.iter()
                    .map(|s| s.trim().replace('|', "\\|"))
                    .collect::<Vec<_>>()
                    .join("<br>")
            })
        };
        let row_of = |r: usize| {
            let cells: Vec<String> = (0..cols).map(|c| cell(r, c)).collect();
            format!("| {} |", cells.join(" | "))
        };
        self.lines.push(row_of(0));
        self.lines
            .push(format!("|{}|", vec!["---"; cols].join("|")));
        let rows: BTreeSet<usize> = cells.keys().map(|&(r, _)| r).filter(|&r| r > 0).collect();
        for r in rows {
            self.lines.push(row_of(r));
        }
    }
}

/// The columns of a display line `cols` wide that the selection's span `[from, to)` on it TAKES
/// — the ONE rule for what is copied and what is painted as selected (owner 2026-12-06: what is
/// not copied is not selected): off a table, the span less the line's decoration (`skip` at the
/// start, `pad` at the end); on a list item's row of a list in markdown form (`lists`) also its
/// [`prefix`]'s columns, `start` saying the selection starts on this row. On a first row as
/// drawn a marker is taken whole or not at all. On a table's line, the span within each cell's
/// text area (its padding, its borders and a border line's every column left out); on a spacer
/// row nothing. A blank line's one cell is taken, so a selected blank line shows.
pub(crate) fn taken(
    copy: &CopyMap,
    cols: usize,
    from: usize,
    to: usize,
    lists: &Lists,
    start: bool,
) -> Vec<(usize, usize)> {
    if copy.omit {
        return Vec::new();
    }
    match &copy.cells {
        Some(cells) => cells
            .iter()
            .map(|c| cell_cols(c, from, to))
            .filter(|(a, b)| a < b)
            .collect(),
        None if cols == 0 => (from < to).then_some((from, to)).into_iter().collect(),
        None => {
            let pre = prefix(copy, lists, start || copy.join == Join::Start);
            let (a, b) = line_cols(copy, cols, from, to, pre.is_some());
            pre.map(|p| p.lit)
                .into_iter()
                .flatten()
                .chain([(a, b)])
                .map(|(a, b)| (a, b.min(cols)))
                .filter(|(a, b)| a < b)
                .collect()
        }
    }
}

/// The span `[from, to)` on a line `cols` wide, less its decoration (empty when `from >= to`). On
/// a list item's first row the text taken starts at the item's text when the span starts inside
/// the marker as drawn (a marker whole or not at all), and always in markdown form, where the
/// marker is written whole apart from it.
fn line_cols(
    copy: &CopyMap,
    cols: usize,
    from: usize,
    to: usize,
    markdown: bool,
) -> (usize, usize) {
    let start = match copy.item.as_ref().map(|i| &i.row) {
        Some(Row::Head(head)) if markdown || from > copy.skip => from.max(head.text),
        _ => from.max(copy.skip),
    };
    (start, to.min(cols.saturating_sub(copy.pad)))
}

/// The span `[from, to)` within cell `c`'s text: its area less its padding.
fn cell_cols(c: &Cell, from: usize, to: usize) -> (usize, usize) {
    (from.max(c.from), to.min(c.to - c.pad))
}

/// The display lines `[first, last]` of the one line that display line `at` belongs to: back to
/// where it starts, on through the lines that join it (what a triple-click selects); `(0, 0)` for
/// no lines at all.
pub(crate) fn line_around(lines: &[Line], at: usize) -> (usize, usize) {
    if lines.is_empty() {
        return (0, 0);
    }
    let joins = |i: usize| lines[i].copy.join != Join::Start;
    let at = at.min(lines.len().saturating_sub(1));
    let first = (0..=at).rev().find(|&i| !joins(i)).unwrap_or(0);
    let last = (at + 1..lines.len())
        .take_while(|&i| joins(i))
        .last()
        .unwrap_or(at);
    (first, last)
}

/// The part of `plain` in display columns `[from, to)`: a wide glyph is in when its first
/// column is.
pub(crate) fn slice_cols(plain: &str, from: usize, to: usize) -> String {
    let mut col = 0;
    let mut out = String::new();
    for g in graphemes(plain) {
        if col >= to {
            break;
        }
        if col >= from {
            out.push_str(g);
        }
        col += str_width(g);
    }
    out
}

/// Punctuation a double-clicked word keeps: paths, URLs, identifiers.
const WORD_PUNCT: &str = "_-./~+:@\\";

/// Whether grapheme `g` belongs to a word: a letter, a digit or [`WORD_PUNCT`].
fn is_word(g: &str) -> bool {
    g.chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || WORD_PUNCT.contains(c))
}

/// The bytes `[from, to)` of the word holding the grapheme that starts at byte `at` of `text`, or
/// `None` when that grapheme is a blank or punctuation alone, or `at` is the end: the ONE word rule,
/// for the conversation's double-click ([`word_at`]) and the composer's.
pub(crate) fn word_bytes(text: &str, at: usize) -> Option<(usize, usize)> {
    let cells: Vec<(usize, &str)> = {
        let mut b = 0;
        graphemes(text)
            .map(|g| {
                let off = b;
                b += g.len();
                (off, g)
            })
            .collect()
    };
    let hit = cells.iter().position(|&(off, _)| off == at)?;
    if !is_word(cells[hit].1) {
        return None;
    }
    let mut first = hit;
    while first > 0 && is_word(cells[first - 1].1) {
        first -= 1;
    }
    let mut last = hit;
    while last + 1 < cells.len() && is_word(cells[last + 1].1) {
        last += 1;
    }
    while last > first && matches!(cells[last].1, "." | "," | ":") {
        last -= 1;
    }
    if !cells[first..=last]
        .iter()
        .any(|(_, g)| g.chars().any(char::is_alphanumeric))
    {
        return None;
    }
    Some((cells[first].0, cells[last].0 + cells[last].1.len()))
}

/// The display columns `[from, to]` of the word under column `col` of `plain`, or `None` when
/// `col` is on a blank, past the end, or on punctuation alone ([`word_bytes`]'s rule).
pub(crate) fn word_at(plain: &str, col: usize) -> Option<(usize, usize)> {
    // (column, byte, grapheme) of every cell.
    let cells: Vec<(usize, usize, &str)> = {
        let (mut c, mut b) = (0, 0);
        graphemes(plain)
            .map(|g| {
                let cell = (c, b, g);
                c += str_width(g);
                b += g.len();
                cell
            })
            .collect()
    };
    let hit = cells
        .iter()
        .rposition(|&(at, ..)| at <= col)
        .filter(|&i| col < cells[i].0 + str_width(cells[i].2).max(1))?;
    let (from, to) = word_bytes(plain, cells[hit].1)?;
    let first = cells.iter().find(|&&(_, b, _)| b == from)?;
    let last = cells.iter().rfind(|&&(_, b, _)| b < to)?;
    Some((first.0, last.0 + str_width(last.2).max(1) - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(row: u64, line: usize, col: usize) -> Point {
        Point { row, line, col }
    }

    fn sel(a: Point, b: Point) -> Selection {
        Selection { anchor: a, head: b }
    }

    /// A drag that goes backwards selects the same cells as the one that goes forwards.
    #[test]
    fn either_end_may_come_first() {
        let fwd = sel(pt(1, 0, 2), pt(3, 1, 4));
        let back = sel(pt(3, 1, 4), pt(1, 0, 2));
        assert_eq!(fwd.ordered(), back.ordered());
        assert_eq!(back.span(1, 0, 10), Some((2, 10)));
        assert_eq!(
            back.span(2, 0, 0),
            Some((0, 1)),
            "a blank line inside shows"
        );
        assert_eq!(back.span(3, 1, 10), Some((0, 5)));
        assert_eq!(back.span(3, 2, 10), None);
        assert_eq!(back.span(0, 0, 10), None);
    }

    /// `text` and `join` with `skip` columns of decoration.
    fn ln(text: &str, join: Join, skip: usize) -> Line {
        Line::joined(text, join, skip)
    }

    /// One block's lines, the copy of a selection from `(line, col)` to `(line, col)` over them.
    fn copy(block: &[Line], a: (usize, usize), b: (usize, usize)) -> String {
        let lines_of = |r: u64| (r == 0).then(|| block.to_vec());
        text(&sel(pt(0, a.0, a.1), pt(0, b.0, b.1)), lines_of)
    }

    /// The payload: plain text, each row's wrap joined back into its line, rows on their own lines,
    /// the ends cut at their columns, trailing blanks trimmed.
    #[test]
    fn the_copy_is_the_rows_plain_text_with_the_wraps_undone() {
        let rows = [
            vec!["alpha beta".to_owned()],
            vec!["a long line th".to_owned(), "at wrapped   ".to_owned()],
            vec![String::new()],
            vec!["gamma delta".to_owned()],
        ];
        // Every row here is one line the screen wrapped: its later segments glue on.
        let lines_of = |r: u64| {
            let segs = rows.get(usize::try_from(r).ok()?)?;
            Some(
                segs.iter()
                    .enumerate()
                    .map(|(i, l)| ln(l, if i > 0 { Join::Glue } else { Join::Start }, 0))
                    .collect(),
            )
        };
        let s = sel(pt(0, 0, 6), pt(3, 0, 4));
        assert_eq!(
            text(&s, lines_of),
            "beta\na long line that wrapped\n\ngamma"
        );
        // Within one line.
        let s = sel(pt(1, 0, 2), pt(1, 0, 5));
        assert_eq!(text(&s, lines_of), "long");
        // Across the wrap of one row.
        let s = sel(pt(1, 0, 12), pt(1, 1, 1));
        assert_eq!(text(&s, lines_of), "that");
        // A row gone (dropped by the cap) is skipped, the rest kept.
        let s = sel(pt(3, 0, 0), pt(5, 0, 3));
        assert_eq!(text(&s, lines_of), "gamma delta");
    }

    /// A `Space` join puts back exactly the one space the wrap ate — however many blanks pad the
    /// row before it or indent the row after it.
    #[test]
    fn a_space_join_inserts_exactly_one_space() {
        let block = [
            ln("a soft wrapped   ", Join::Start, 0),
            ln("   line", Join::Space, 0),
        ];
        assert_eq!(copy(&block, (0, 0), (1, 9)), "a soft wrapped line");
    }

    /// A `Glue` join appends the next row verbatim: a word the wrap cut is whole again, and a
    /// blank the hard wrap kept at either side of the break is kept once.
    #[test]
    fn a_glue_join_appends_verbatim() {
        let block = [
            ln("supercalifrag", Join::Start, 0),
            ln("ilistic and ", Join::Glue, 0),
            ln(" more", Join::Glue, 0),
        ];
        assert_eq!(
            copy(&block, (0, 0), (2, 9)),
            "supercalifragilistic and  more"
        );
    }

    /// A list item the layout wrapped copies as one line: the bullet stays, the continuation's
    /// hanging indent goes.
    #[test]
    fn a_list_continuations_indent_is_not_copied() {
        let block = [
            ln("• a very long item that", Join::Start, 0),
            ln("  continues here", Join::Space, 2),
            ln("• next", Join::Start, 0),
        ];
        assert_eq!(
            copy(&block, (0, 0), (2, 9)),
            "• a very long item that continues here\n• next"
        );
        // A selection starting on the continuation drops its indent too.
        assert_eq!(copy(&block, (1, 0), (1, 20)), "continues here");
    }

    /// The user block: its bar and gutter (columns 0 and 1) and its padding are never copied —
    /// a selection starting inside the bar still copies the text — and a row its wrap cut glues
    /// on; the tab row keeps its text without its two leading columns.
    #[test]
    fn the_user_blocks_bar_and_gutter_are_not_copied() {
        let mut tab = ln("  hc from:worker ", Join::Start, 2);
        tab.copy.pad = 0;
        let mut one = ln("▌ first line wra", Join::Start, 2);
        one.copy.pad = 0;
        let mut two = ln("▌ pped           ", Join::Glue, 2);
        two.copy.pad = 11;
        let mut three = ln("▌ 中文           ", Join::Start, 2);
        three.copy.pad = 11;
        let block = [tab, one, two, three];
        assert_eq!(
            copy(&block, (0, 0), (3, 20)),
            "hc from:worker\nfirst line wrapped\n中文"
        );
        assert_eq!(copy(&block, (1, 0), (1, 6)), "first");
        // A wide glyph the wrap pushed to the next row left a padded gap: the padding is not text.
        let mut gap = ln("▌ ab中 ", Join::Start, 2);
        gap.copy.pad = 1;
        let next = ln("▌ 文cd", Join::Glue, 2);
        assert_eq!(copy(&[gap, next], (0, 0), (1, 9)), "ab中文cd");
    }

    /// A quote's bar and its padding column are not copied, a nested quote's two bars neither, and
    /// the quote's wrapped paragraph is one line again.
    #[test]
    fn a_quotes_bars_are_not_copied() {
        let mut one = ln("│ quoted text that   ", Join::Start, 2);
        one.copy.pad = 3;
        let mut two = ln("│ wraps              ", Join::Space, 2);
        two.copy.pad = 14;
        let mut nested = ln("│ │ inner            ", Join::Start, 4);
        nested.copy.pad = 12;
        let block = [one, two, nested];
        assert_eq!(
            copy(&block, (0, 0), (2, 20)),
            "quoted text that wraps\ninner"
        );
    }

    /// A code line the SCREEN hard-wrapped (spaces at the break and all) rejoins byte for byte;
    /// the block's two-column margin is not copied, a code line's own indentation is.
    #[test]
    fn a_code_line_the_screen_wrapped_rejoins_byte_for_byte() {
        let code = "    let x = call(a,  b);";
        let margin = |t: &str| Line::new(t).behind("  ", 2, true);
        let mut block = vec![margin("fn f() {")];
        block.extend(crate::text::line::screen_wrap(margin(code), 9));
        block.push(margin("}"));
        assert!(block.len() > 4, "{block:?}");
        let last = block.len() - 1;
        assert_eq!(
            copy(&block, (0, 0), (last, 9)),
            format!("fn f() {{\n{code}\n}}")
        );
    }

    /// A real code block copies without its margin, with its own indentation.
    #[test]
    fn a_code_blocks_copy_has_no_margin() {
        let blocks = reply("```\nfn main() {\n    body();\n}\n```\n", 40);
        assert_eq!(whole(&blocks, 0, 40), "fn main() {\n    body();\n}");
    }

    /// A display-math block copies without its two-column margin, as a code block does; its rows
    /// keep their own alignment (every row loses the same two columns).
    #[test]
    fn a_math_blocks_copy_has_no_margin() {
        let blocks = reply("$$\n\\frac{a+b}{c}\n$$\n", 40);
        let rows: Vec<&str> = blocks[0].iter().map(|l| l.text.as_str()).collect();
        assert!(
            rows.len() > 1 && rows.iter().all(|r| r.starts_with("  ")),
            "{rows:?}"
        );
        let want: Vec<&str> = rows.iter().map(|r| r[2..].trim_end()).collect();
        assert_eq!(whole(&blocks, 0, 40), want.join("\n"));
    }

    /// A math row the SCREEN wraps keeps its margin as decoration on its first segment only, and
    /// copies back as the formula's row without it.
    #[test]
    fn a_math_row_the_screen_wrapped_keeps_its_margin_on_the_first_segment() {
        let rows = crate::markdown::blocks::math::render_math("x + y + z + w", 80);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let formula = rows[0].text[2..].to_owned();
        let block = crate::text::line::screen_wrap(rows[0].clone(), 6);
        assert!(block.len() > 2, "{block:?}");
        assert_eq!(block[0].copy.skip, 2);
        assert!(block[1..].iter().all(|l| l.copy.skip == 0), "{block:?}");
        let last = block.len() - 1;
        assert_eq!(copy(&block, (0, 0), (last, 6)), formula);
    }

    /// A selection that ends inside a continuation keeps the columns it covers there.
    #[test]
    fn a_selection_ending_inside_a_continuation_keeps_its_columns() {
        let block = [
            ln("• a very long item that", Join::Start, 0),
            ln("  continues here", Join::Space, 2),
        ];
        assert_eq!(
            copy(&block, (0, 2), (1, 10)),
            "a very long item that continues"
        );
        let glued = [ln("abcdef", Join::Start, 0), ln("ghij", Join::Glue, 0)];
        assert_eq!(copy(&glued, (0, 3), (1, 1)), "defgh");
    }

    /// Display columns, not bytes: a CJK glyph is two columns and is taken whole.
    #[test]
    fn columns_are_display_columns() {
        assert_eq!(slice_cols("中文ab", 2, 5), "文a");
        assert_eq!(
            slice_cols("中文ab", 1, 3),
            "文",
            "a glyph starting inside is in"
        );
        assert_eq!(slice_cols("abc", 5, 9), "");
    }

    /// A double-click's word: paths and URLs whole, a sentence's full stop left out, nothing on a
    /// blank.
    #[test]
    fn a_double_click_takes_the_word_under_it() {
        let line = "see src/ui/mod.rs:12. then https://x.dev/a?b ok";
        let word = |col| word_at(line, col).map(|(a, b)| slice_cols(line, a, b + 1));
        assert_eq!(word(1).as_deref(), Some("see"));
        assert_eq!(word(6).as_deref(), Some("src/ui/mod.rs:12"));
        assert_eq!(word(3), None, "a blank");
        assert_eq!(word(30).as_deref(), Some("https://x.dev/a"), "`?` ends it");
        assert_eq!(word(99), None, "past the end");
        assert_eq!(word_at("a -- b", 2), None, "punctuation alone");
        assert_eq!(word_at("中文 x", 3), Some((0, 3)), "a CJK run is one word");
    }

    /// A laid-out block is many lines (S7a review B1): its own lines copy apart, and only the lines
    /// that join one join it; a triple-click takes the line it lands on with them.
    #[test]
    fn a_laid_out_blocks_lines_copy_apart_and_only_joined_lines_join() {
        let block = vec![
            ln("  fn main() {", Join::Start, 0),
            ln("      a_call_the_screen", Join::Start, 0),
            ln("_wrapped();", Join::Glue, 0),
            ln("  }", Join::Start, 0),
        ];
        assert_eq!(
            copy(&block, (0, 0), (3, 9)),
            "  fn main() {\n      a_call_the_screen_wrapped();\n  }"
        );
        assert_eq!(super::line_around(&block, 2), (1, 2));
        assert_eq!(super::line_around(&block, 1), (1, 2));
        assert_eq!(super::line_around(&block, 3), (3, 3));
    }

    /// A markdown reply as the conversation holds it: a row per text line, a block per closed
    /// block, each block's display lines at `width` with every escape stripped (`plain_lines`).
    fn reply(md: &str, width: usize) -> Vec<Vec<Line>> {
        use std::sync::{Arc, Mutex};

        use crate::markdown::{CodeTheme, Fragment, RenderOptions, Sink, Writer};
        use crate::text::ansi::strip_ansi;
        use crate::ui::block::Block;

        struct Blocks(Arc<Mutex<Vec<Block>>>);
        impl Sink for Blocks {
            fn write(&mut self, rendered: &str) {
                let rows = rendered.strip_suffix('\n').unwrap_or(rendered);
                crate::sync::lock(&self.0).extend(rows.split('\n').map(Block::from));
            }
            fn write_block(&mut self, block: Fragment) {
                crate::sync::lock(&self.0).push(Block::laid(block));
            }
            fn width(&self) -> usize {
                0
            }
        }
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let opts = RenderOptions {
            color: true,
            code_theme: CodeTheme::Monokai,
            hide_link_urls: false,
        };
        let mut w = Writer::new(Box::new(Blocks(Arc::clone(&blocks))), opts);
        w.write(md.as_bytes());
        w.flush();
        drop(w);
        let blocks = std::mem::take(&mut *crate::sync::lock(&blocks));
        blocks
            .iter()
            .map(|b| {
                b.display(width)
                    .into_iter()
                    .map(|l| Line {
                        text: strip_ansi(&l.text),
                        copy: l.copy,
                    })
                    .collect()
            })
            .collect()
    }

    /// The copy of `blocks` from block `a`'s `(line, col)` to block `b`'s.
    fn copy_of(blocks: &[Vec<Line>], a: (u64, usize, usize), b: (u64, usize, usize)) -> String {
        let lines_of = |r: u64| blocks.get(usize::try_from(r).ok()?).cloned();
        text(&sel(pt(a.0, a.1, a.2), pt(b.0, b.1, b.2)), lines_of)
    }

    /// The whole of block `n` at `width`.
    fn whole(blocks: &[Vec<Line>], n: u64, width: usize) -> String {
        let last = blocks[usize::try_from(n).unwrap()].len() - 1;
        copy_of(blocks, (n, 0, 0), (n, last, width))
    }

    /// The display line of block `n` whose text contains `needle`, and the column it starts at.
    fn find(blocks: &[Vec<Line>], n: u64, needle: &str) -> (usize, usize) {
        let lines = &blocks[usize::try_from(n).unwrap()];
        let i = lines.iter().position(|l| l.text.contains(needle)).unwrap();
        let byte = lines[i].text.find(needle).unwrap();
        (i, str_width(&lines[i].text[..byte]))
    }

    const TABLE: &str = "| name | what it does |\n|---|---|\n| region | stages the rows a preview replaces |\n| conversation | holds every committed block |\n";

    /// The whole table copies as a GFM pipe table, its header and rule first — and the same at
    /// 80 columns and at 40, where its long cells wrap.
    #[test]
    fn a_whole_table_copies_as_a_pipe_table_at_any_width() {
        let want = "| name | what it does |\n|---|---|\n| region | stages the rows a preview replaces |\n| conversation | holds every committed block |";
        for width in [80, 40, 24] {
            let blocks = reply(TABLE, width);
            assert_eq!(blocks.len(), 1, "{width}");
            assert_eq!(whole(&blocks, 0, width), want, "{width}");
        }
        assert!(
            reply(TABLE, 24)[0].len() > reply(TABLE, 80)[0].len(),
            "the cells wrap at 24"
        );
    }

    /// Some rows: the header first though it was not selected (its cells empty), the rule, then
    /// the rows touched with every column, the cells the selection did not reach empty.
    #[test]
    fn some_rows_copy_under_an_empty_header() {
        let blocks = reply(TABLE, 80);
        let (a, ac) = find(&blocks, 0, "region");
        let (b, bc) = find(&blocks, 0, "holds");
        assert_eq!(
            copy_of(&blocks, (0, a, ac), (0, b, bc + 4)),
            "|  |  |\n|---|---|\n| region | stages the rows a preview replaces |\n| conversation | holds |"
        );
    }

    /// A selection inside one cell copies that cell's text alone — no pipes; a wrapped cell's
    /// rows joined back, at any width.
    #[test]
    fn one_cell_copies_its_text_alone() {
        for width in [80, 30] {
            let blocks = reply(TABLE, width);
            let (a, ac) = find(&blocks, 0, "stages");
            let (b, bc) = find(&blocks, 0, "replaces");
            assert_eq!(
                copy_of(&blocks, (0, a, ac), (0, b, bc + 7)),
                "stages the rows a preview replaces",
                "{width}"
            );
            assert_eq!(copy_of(&blocks, (0, a, ac + 1), (0, a, ac + 3)), "tag");
        }
    }

    /// A wrapped cell, a `<br>` cell and a cell holding `|`: the wrap joined with a space, the
    /// `<br>` lines rejoined with `<br>`, the pipe written `\|` — and the one cell alone keeps
    /// its `<br>` lines apart and its pipe bare.
    #[test]
    fn wrapped_br_and_pipe_cells_copy_as_markdown() {
        let md = "| k | v |\n|---|---|\n| wrap | a cell long enough to wrap |\n| br | one<br>two |\n| pipe | x \\| y |\n";
        let want = "| k | v |\n|---|---|\n| wrap | a cell long enough to wrap |\n| br | one<br>two |\n| pipe | x \\| y |";
        for width in [80, 20] {
            let blocks = reply(md, width);
            assert_eq!(whole(&blocks, 0, width), want, "{width}");
        }
        let blocks = reply(md, 80);
        let (a, ac) = find(&blocks, 0, "one");
        let (b, bc) = find(&blocks, 0, "two");
        assert_eq!(copy_of(&blocks, (0, a, ac), (0, b, bc + 2)), "one\ntwo");
        let (p, pc) = find(&blocks, 0, "x | y");
        assert_eq!(copy_of(&blocks, (0, p, pc), (0, p, pc + 4)), "x | y");
    }

    /// Prose → table → prose: the prose lines as they are, the table as a table, one `\n`
    /// between blocks; the table's borders nowhere.
    #[test]
    fn a_selection_through_a_table_copies_prose_then_table_then_prose() {
        let md = format!("before the table\n\n{TABLE}\nafter the table\n");
        let blocks = reply(&md, 80);
        let n = u64::try_from(blocks.len() - 1).unwrap();
        assert_eq!(
            copy_of(&blocks, (0, 0, 7), (n, 0, 4)),
            "the table\n\n| name | what it does |\n|---|---|\n| region | stages the rows a preview replaces |\n| conversation | holds every committed block |\n\nafter"
        );
    }

    /// The whole of block 0 of `md` at `width`.
    fn whole_list(md: &str, width: usize) -> String {
        whole(&reply(md, width), 0, width)
    }

    /// Display line `line` of block 0 of `md` at 40 columns, from column `from` to its end.
    fn from_col(md: &str, line: usize, from: usize) -> String {
        let blocks = reply(md, 40);
        copy_of(&blocks, (0, line, from), (0, line, 40))
    }

    /// Rule 1: two or more items copy in markdown form — `•` as `- `, a number as written, a task
    /// box as `- [ ]` / `- [x]`; one item alone copies as drawn (owner's revision).
    #[test]
    fn a_list_reaching_two_items_copies_its_markers_as_markdown() {
        let tight = "- alpha\n- beta\n- gamma\n";
        assert_eq!(whole_list(tight, 40), "- alpha\n- beta\n- gamma");
        assert_eq!(from_col(tight, 1, 0), "• beta", "one item alone: as drawn");
        assert_eq!(whole_list("3. three\n4. four\n", 40), "3. three\n4. four");
        assert_eq!(
            whole_list("- [ ] todo\n- [x] done\n", 40),
            "- [ ] todo\n- [x] done"
        );
        assert_eq!(from_col("- [x] done\n", 0, 0), "☑ done");
        // Two items: the first keeps its prefix even when starting inside its text.
        let blocks = reply(tight, 40);
        assert_eq!(copy_of(&blocks, (0, 0, 3), (0, 1, 40)), "- lpha\n- beta");
    }

    /// Rule 2: one `\n` between items, loose or tight — the spacer row copies nothing; a blank
    /// line only where an item has a second paragraph (it is source).
    #[test]
    fn a_loose_lists_spacer_rows_copy_nothing() {
        assert_eq!(
            whole_list("- alpha\n\n- beta\n\n- gamma\n", 40),
            "- alpha\n- beta\n- gamma"
        );
        assert_eq!(
            whole_list("- alpha\n\n  second paragraph\n- beta\n", 40),
            "- alpha\n\n  second paragraph\n- beta"
        );
    }

    /// Rule 3: a wrapped item is one line, its hanging indent dropped — in either form.
    #[test]
    fn a_wrapped_item_copies_as_one_line() {
        let md = "- a very long item that wraps under its bullet\n- b\n";
        let blocks = reply(md, 20);
        assert!(blocks[0].len() > 3, "it wraps at 20");
        assert_eq!(
            whole(&blocks, 0, 20),
            "- a very long item that wraps under its bullet\n- b"
        );
        let last = blocks[0].len() - 2;
        assert_eq!(
            copy_of(&blocks, (0, 0, 0), (0, last, 20)),
            "• a very long item that wraps under its bullet"
        );
    }

    /// Rule 4: nesting is two spaces per level relative to the shallowest item copied; only the
    /// inner item alone copies as drawn, without the indent it is drawn at.
    #[test]
    fn a_nested_list_copies_relative_to_its_shallowest_item() {
        let md = "- outer\n  - inner\n    - deepest\n- two\n";
        assert_eq!(
            whole_list(md, 40),
            "- outer\n  - inner\n    - deepest\n- two"
        );
        assert_eq!(
            from_col(md, 1, 0),
            "• inner",
            "the inner item alone: as drawn"
        );
        let blocks = reply(md, 40);
        assert_eq!(
            copy_of(&blocks, (0, 1, 0), (0, 2, 40)),
            "- inner\n  - deepest",
            "dedented to the shallowest item copied"
        );
        assert_eq!(
            copy_of(&blocks, (0, 1, 0), (0, 3, 40)),
            "  - inner\n    - deepest\n- two"
        );
    }

    /// A partial marker is completed in markdown form, dropped in as-drawn form.
    #[test]
    fn a_selection_starting_inside_a_marker_completes_only_a_markdown_prefix() {
        let md = "9. nine\n10. ten\n11. eleven\n";
        let blocks = reply(md, 40);
        assert_eq!(blocks[0][1].text, "10. ten");
        assert_eq!(
            copy_of(&blocks, (0, 1, 1), (0, 2, 40)),
            "10. ten\n11. eleven"
        );
        assert_eq!(
            from_col(md, 1, 1),
            "ten",
            "one item: the text after the marker"
        );
        assert_eq!(
            taken(&blocks[0][1].copy, 7, 1, 7, &Lists::new(), false),
            [(4, 7)]
        );
        assert_eq!(
            taken(&blocks[0][1].copy, 7, 0, 7, &Lists::new(), false),
            [(0, 7)]
        );
        // The alignment pad before ` 9.` is decoration: not taken.
        assert_eq!(
            taken(&blocks[0][0].copy, 7, 0, 7, &Lists::new(), false),
            [(1, 7)]
        );
    }

    /// No lines at all: the first line, never an index past the end.
    #[test]
    fn a_line_around_no_lines_is_the_first() {
        assert_eq!(super::line_around(&[], 0), (0, 0));
        assert_eq!(super::line_around(&[], 3), (0, 0));
    }
}
