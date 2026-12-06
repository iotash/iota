//! A laid-out line and what a COPY needs to know about it (copy-joins, owner 2026-12-06): how it
//! joins the line before it, how many of its columns are drawn decoration rather than text, and —
//! on a table's lines — which grid cell each column span belongs to.
//!
//! A layout (a markdown block, the user block) knows where it broke a line and what it drew around
//! the text; by the time a row reaches the screen that is gone. So the layout says it, line by line,
//! and the screen's own wrap ([`screen_wrap`]) adds its segments the same way. The copy
//! (`ui::render::selection::text`) reads nothing else.

use crate::text::ansi::{ansi_width, wrap_ansi};

/// How a display line joins the one before it in a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Join {
    /// A line of its own: the copy starts a new line.
    #[default]
    Start,
    /// A soft wrap that ate the space it broke at: joined with exactly one space, the
    /// continuation's leading blanks (a hanging indent) dropped.
    Space,
    /// A break mid-word or in CJK, or a hard wrap that kept its blank at the head of the next row:
    /// appended verbatim.
    Glue,
}

/// One cell's span on one display line of a table: display columns `[from, to)` — the cell's
/// area, its padding included, its border and margins not — of which the last `pad` are padding;
/// the cell's place in the grid (`row` counts the rows drawn, the header `0`); and how this piece
/// joins the cell's piece on the line before (`Start`: a new `<br>` line of the cell).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// The first display column of the cell's area.
    pub from: usize,
    /// One past its last.
    pub to: usize,
    /// The padding columns at its end.
    pub pad: usize,
    /// The cell's row among the rows drawn (the header `0`).
    pub row: usize,
    /// Its column.
    pub col: usize,
    /// How this piece joins the cell's piece on the line before.
    pub join: Join,
}

/// What a copy reads off a display line besides its text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyMap {
    /// How it joins the line before.
    pub join: Join,
    /// Display columns of drawn decoration at its start (a quote's bar, the user block's bar and
    /// gutter, a list's hanging indent): never copied.
    pub skip: usize,
    /// Display columns of padding at its end (a padded row): never copied.
    pub pad: usize,
    /// On every line of a table — empty on a border — the cells it shows; `None` elsewhere.
    pub cells: Option<Vec<Cell>>,
    /// A row drawn for spacing alone (a loose list's blank between items): it copies nothing and
    /// is never lit.
    pub omit: bool,
    /// On a list item's rows: which item, and how it copies in markdown form.
    pub item: Option<Item>,
}

/// A list item's row, for a copy that reaches two or more items of its list — which then copies
/// in markdown form: the marker rewritten, two spaces of indent per level relative to the
/// shallowest item of that list copied (copy-joins round 3, copy-list-prefix; owner 2026-12-06).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Which list of its block it belongs to — a quote may hold several, and each decides its form
    /// alone.
    pub list: usize,
    /// The item's number among its list's items, nested ones included.
    pub n: usize,
    /// Two spaces per level: the indent its first line is written with in markdown form.
    pub indent: usize,
    /// The marker it copies with in markdown form, its space included (`- `, `3. `, `- [ ] `).
    pub marker: String,
    /// How far past `indent` a later paragraph of it is written in markdown form: the marker's
    /// width without a task box (`- ` 2, `10. ` 4) — a markdown list item's continuation indent.
    pub hang: usize,
    /// Which of the item's rows this is.
    pub row: Row,
}

/// Where in its item a list row is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// The first row, where the marker is drawn.
    Head(Head),
    /// A row the first paragraph wrapped onto.
    Lead,
    /// A row of a later paragraph (a loose item's), or the blank before it.
    Body,
}

/// An item's first row: where its text starts (the drawn marker in the columns before, from
/// `skip` on) and the alignment pad before the marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// The pad that right-aligns its marker among its list's (` 9.` beside `10.`), right before
    /// the marker: alignment, not content — never copied, never lit, in either form.
    pub pad: usize,
    /// The column the item's text starts at.
    pub text: usize,
}

/// A display line: its text (SGR and all) and its [`CopyMap`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// What is drawn.
    pub text: String,
    /// What a copy reads off it.
    pub copy: CopyMap,
}

impl Line {
    /// A line of its own with nothing drawn around it.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            copy: CopyMap::default(),
        }
    }

    /// `text` joining the line before by `join`, its first `skip` columns decoration.
    pub fn joined(text: impl Into<String>, join: Join, skip: usize) -> Self {
        Self {
            text: text.into(),
            copy: CopyMap {
                join,
                skip,
                ..CopyMap::default()
            },
        }
    }

    /// The line drawn behind `lead`, `cols` columns wide: its cells move right by `cols`; the lead
    /// is decoration when `deco` says so, or when the line already starts with decoration (what
    /// stands before decoration is decoration too) — otherwise it is text and copies.
    #[must_use]
    pub fn behind(mut self, lead: &str, cols: usize, deco: bool) -> Self {
        self.text.insert_str(0, lead);
        if deco || self.copy.skip > 0 {
            self.copy.skip += cols;
        }
        if let Some(cells) = &mut self.copy.cells {
            for c in cells {
                c.from += cols;
                c.to += cols;
            }
        }
        if let Some(Item {
            row: Row::Head(head),
            ..
        }) = &mut self.copy.item
        {
            head.text += cols;
        }
        self
    }
}

impl From<String> for Line {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

/// The lines' texts.
pub fn texts(lines: impl IntoIterator<Item = Line>) -> Vec<String> {
    lines.into_iter().map(|l| l.text).collect()
}

/// The SCREEN's wrap of `line` at `width` (`wrap_ansi`, SGR carried across the break): the line
/// itself when it fits; else its segments, the first joining as the line did, the rest `Glue` (a
/// hard wrap keeps every blank). The skip, the padding and the cells go to the segments that hold
/// their columns.
pub fn screen_wrap(line: Line, width: usize) -> Vec<Line> {
    let total = ansi_width(&line.text);
    if width == 0 || total <= width {
        return vec![line];
    }
    let pad_from = total - line.copy.pad.min(total);
    let mut off = 0;
    wrap_ansi(&line.text, width)
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let (a, b) = (off, off + ansi_width(&text));
            off = b;
            let cells = line.copy.cells.as_ref().map(|cells| {
                cells
                    .iter()
                    .filter_map(|c| {
                        let (from, to) = (c.from.max(a), c.to.min(b));
                        (from < to).then(|| Cell {
                            from: from - a,
                            to: to - a,
                            pad: to.saturating_sub((c.to - c.pad).max(from)),
                            row: c.row,
                            col: c.col,
                            join: if from == c.from { c.join } else { Join::Glue },
                        })
                    })
                    .collect()
            });
            let item = line.copy.item.clone().map(|mut it| {
                if i > 0 && matches!(it.row, Row::Head(_)) {
                    it.row = Row::Lead;
                }
                it
            });
            Line {
                text,
                copy: CopyMap {
                    join: if i == 0 { line.copy.join } else { Join::Glue },
                    skip: line.copy.skip.min(b).saturating_sub(a),
                    pad: b.saturating_sub(pad_from.max(a)),
                    cells,
                    omit: line.copy.omit,
                    item,
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Cell, Join, Line, screen_wrap};

    /// A line that fits is itself; a wrapped one's segments glue, the decoration on the segments
    /// that hold it.
    #[test]
    fn the_screens_wrap_glues_its_segments_and_keeps_the_decoration_where_it_is() {
        let mut l = Line::joined("│ abcdefgh  ", Join::Space, 2);
        l.copy.pad = 2;
        assert_eq!(screen_wrap(l.clone(), 12), [l.clone()]);
        let segs = screen_wrap(l, 5);
        let got: Vec<_> = segs
            .iter()
            .map(|s| (s.text.as_str(), s.copy.join, s.copy.skip, s.copy.pad))
            .collect();
        assert_eq!(
            got,
            [
                ("│ abc", Join::Space, 2, 0),
                ("defgh", Join::Glue, 0, 0),
                ("  ", Join::Glue, 0, 2),
            ]
        );
    }

    /// A cell the wrap cuts is on both segments, moved to each one's columns.
    #[test]
    fn the_screens_wrap_cuts_a_cell_across_its_segments() {
        let mut l = Line::new("│ ab   │");
        l.copy.cells = Some(vec![Cell {
            from: 2,
            to: 7,
            pad: 3,
            row: 0,
            col: 0,
            join: Join::Start,
        }]);
        let segs = screen_wrap(l, 4);
        let cells: Vec<_> = segs.iter().map(|s| s.copy.cells.clone().unwrap()).collect();
        assert_eq!(cells[0][0].from, 2);
        assert_eq!(
            (cells[0][0].to, cells[0][0].pad, cells[0][0].join),
            (4, 0, Join::Start)
        );
        assert_eq!(
            (cells[1][0].from, cells[1][0].to, cells[1][0].pad),
            (0, 3, 3)
        );
        assert_eq!(cells[1][0].join, Join::Glue);
    }
}
