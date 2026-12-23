//! Which cells of the screen are hyperlinks, and to where: the one map a frame's OSC 8 is written
//! from (`Out::draw`) and the mouse is hit-tested against (`Screen::link_at`).
//!
//! A ratatui cell has no field for a link. Its way to carry one — the whole escape in the cell's
//! symbol under `CellDiffOption::ForcedWidth` — repeats the URL in every cell, in memory and on the
//! wire, and gives up the width ratatui measures. So the links lie beside the buffer: the diff is
//! told which cells to write when only their link changed ([`Links::changed`]), and the backend
//! opens a link once per run of cells.

use std::collections::HashMap;
use std::sync::Arc;

use super::spans::Link;

/// The hyperlinked cells of a screen, by (column, row).
#[derive(Debug, Default)]
pub(crate) struct Links(HashMap<(u16, u16), Arc<str>>);

impl Links {
    /// Adds the links of the row drawn at `y` on a screen `width` columns wide.
    pub(crate) fn add(&mut self, y: u16, links: &[Link], width: u16) {
        for l in links {
            for x in l.from..l.to.min(width) {
                self.0.insert((x, y), Arc::clone(&l.url));
            }
        }
    }

    /// The URL of the cell at (`x`, `y`).
    pub(crate) fn at(&self, x: u16, y: u16) -> Option<&Arc<str>> {
        self.0.get(&(x, y))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The cells whose link is not the one they had in `was`: gained, lost or another.
    pub(crate) fn changed(&self, was: &Self) -> Vec<(u16, u16)> {
        let differs = |at: &&(u16, u16)| self.0.get(*at) != was.0.get(*at);
        let lost = was.0.keys().filter(|at| !self.0.contains_key(*at));
        self.0.keys().filter(differs).chain(lost).copied().collect()
    }

    /// The links after the top `rows` rows scrolled up by `n`, blank rows coming in below them.
    pub(crate) fn scroll_up(&mut self, n: u16, rows: u16) {
        self.0 = std::mem::take(&mut self.0)
            .into_iter()
            .filter_map(|((x, y), url)| {
                let y = if y < rows { y.checked_sub(n)? } else { y };
                Some(((x, y), url))
            })
            .collect();
    }
}
