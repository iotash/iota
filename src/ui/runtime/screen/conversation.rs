//! The conversation buffer of the full screen: every committed block, its lines at the width the
//! screen has, and where the viewport is.
//!
//! - **Blocks** are what the app committed (`ui::block`): fixed rows, and blocks laid out from
//!   their source. A block's display lines at a width are computed when a draw first needs them at
//!   that width and cached with it — a row as wide as the screen or narrower is its own line and
//!   costs nothing; a wider one is wrapped by `wrap_ansi`; a laid-out block is rendered from its
//!   source. A width change therefore re-lays-out exactly the blocks a draw touches, and the rest
//!   when (if ever) the view reaches them.
//! - **The view** either follows the tail or is anchored on a BLOCK: the display line at the
//!   viewport's top is `(block, line within it)`. New output appends below and moves nothing; a
//!   resize keeps the anchored block at the top (its line clamped to its new height). Scrolling up
//!   leaves the tail; getting back to the bottom (scrolling down to it, or `Ctrl+End`) follows it
//!   again. Blocks committed while the view is anchored are counted for the `↓ N new lines` row.
//! - **A live block** (tui-plan S7b) is a block still being written — a streaming code block,
//!   table, list, quote or formula. Its first commit appends it; every later commit under the
//!   same id REPLACES it where it is: its display lines, its continuation marks and its search
//!   text are dropped and recomputed from the new source, the anchor (a block number and a line)
//!   stays on it, and it still counts as one block. Its closing commit is the last replacement. A
//!   write-out stops above a block still open, so each block is written once, whole.
//! - **The tail slot** is a block not committed: the running call's widget, laid out at the
//!   width of the draw like any block and set again on every frame it changes
//!   ([`Conversation::set_tail`]). It is always the last entry, numbered [`Conversation::pushed`]
//!   (the next block's number) — so an append lands above it and moves its number on — and it is
//!   drawn, marked, selected and copied like a block, but never written out, never searched,
//!   never counted by the cap or by `↓ N new lines`: only its height's change scrolls the tail
//!   (net of what new blocks add). Clearing it takes it away; a view anchored on it moves to the
//!   last committed block.
//! - **The cap**: past [`BLOCK_CAP`] blocks the oldest are dropped — each one whole — and a first
//!   row says so. The session log (`messages.jsonl`) holds everything; `/export` writes it out.
//!
//! Every walk is bounded by what it covers — a viewport's lines, a scroll step's lines — never by
//! the depth of the session.

use std::collections::VecDeque;

use crate::text::ansi::{ansi_width, strip_ansi, wrap_ansi};
use crate::text::line::{CopyMap, Line, texts};
use crate::ui::block::{Block, Live, LiveId};
use crate::ui::render::selection::{self, Lists, Selection};
use crate::ui::render::theme::{FAINT, RESET};
use crate::ui::surface::search::{highlight_line, match_ranges};

/// The most blocks the buffer keeps — each a row or a laid-out source, dropped whole past the cap
/// (M1: 100k rows +16 MB).
pub(crate) const BLOCK_CAP: usize = 200_000;

/// The row standing in for the blocks the cap dropped.
pub(crate) const TRIMMED: &str = "earlier output trimmed — /export has the full text";

/// What a block holds beyond itself once it has been laid out: its display lines at one width
/// (at least one: an empty layout holds its place as one blank line), what a copy reads off each
/// (`Block::display`'s [`CopyMap`]), and — a laid-out block's — its search text. Boxed, because
/// the commonest entry by far, a row that fits the screen, never needs any of it and so pays one
/// pointer, not the struct.
struct Cache {
    width: usize,
    lines: Vec<String>,
    copy: Vec<CopyMap>,
    /// A laid-out block's plain lines at the FIRST width it was laid out at, joined by `\n`, kept
    /// across re-layouts — what a search scans never depends on the width, so a resize lays
    /// nothing out for a search (a row's search text is the row itself: empty here).
    text: String,
}

/// One committed block and, once it needed them, its display lines (module docs). 40 bytes: a
/// row that fits carries its string and its width, nothing else.
struct Entry {
    block: Block,
    /// A row's display width (a laid-out block: 0, unused).
    cols: usize,
    cache: Option<Box<Cache>>,
}

impl Entry {
    fn new(block: Block) -> Self {
        let cols = if let Block::Row(t) = &block {
            ansi_width(t)
        } else {
            0
        };
        Self {
            block,
            cols,
            cache: None,
        }
    }

    /// Whether this is a row that fits `width`: its one line is its string, nothing is cached.
    fn fits(&self, width: usize) -> bool {
        matches!(self.block, Block::Row(_)) && self.cols <= width
    }

    /// The block's display lines at `width`: at least one — the one source of a block's height.
    fn lines(&mut self, width: usize) -> &[String] {
        self.fill(width);
        match (&self.block, &self.cache) {
            (Block::Row(t), _) if self.cols <= width => std::slice::from_ref(t),
            (_, Some(l)) => &l.lines,
            _ => &[],
        }
    }

    /// Lays the block out at `width` when what it holds is another width's (a row that fits needs
    /// nothing). An empty layout is one blank line. The first layout of a laid-out block keeps
    /// its search text.
    fn fill(&mut self, width: usize) {
        if self.fits(width) || self.cache.as_ref().is_some_and(|l| l.width == width) {
            return;
        }
        let mut display = self.block.display(width);
        if display.is_empty() {
            display.push(Line::default());
        }
        let (lines, copy): (Vec<String>, Vec<CopyMap>) =
            display.into_iter().map(|l| (l.text, l.copy)).unzip();
        if let Some(l) = &mut self.cache {
            l.width = width;
            l.lines = lines;
            l.copy = copy;
            return;
        }
        let text = if matches!(self.block, Block::Row(_)) {
            String::new()
        } else {
            strip_ansi(&lines.join("\n"))
        };
        self.cache = Some(Box::new(Cache {
            width,
            lines,
            copy,
            text,
        }));
    }

    /// The display lines at `width` with what a copy reads off each.
    fn copy_lines(&mut self, width: usize) -> Vec<Line> {
        self.fill(width);
        match (&self.block, &self.cache) {
            (Block::Row(t), _) if self.cols <= width => vec![Line::new(t.clone())],
            (_, Some(l)) => l
                .lines
                .iter()
                .zip(&l.copy)
                .map(|(text, copy)| Line {
                    text: text.clone(),
                    copy: copy.clone(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Its display lines' count ([`Entry::lines`]).
    fn height(&mut self, width: usize) -> usize {
        self.lines(width).len()
    }

    /// What a search scans: a row's text as written (its wrap does not split a match), a
    /// laid-out block's search text ([`Cache::text`]) — laid out at `width` only if it never was.
    fn search_text(&mut self, width: usize) -> &str {
        if !matches!(self.block, Block::Row(_)) && self.cache.is_none() {
            self.fill(width);
        }
        self.searched()
    }

    /// The search text as it stands (a laid-out block not yet laid out has none: `""`).
    fn searched(&self) -> &str {
        match (&self.block, &self.cache) {
            (Block::Row(t), _) => t,
            (_, Some(l)) => &l.text,
            (_, None) => "",
        }
    }

    /// The display line at `width` holding occurrence `k` of `query` (0 when there is none): in a
    /// row, by the byte the match starts at (a match its wrap splits is on the line its first byte
    /// is on); in a laid-out block, by counting the occurrences line by line.
    fn line_of(&mut self, k: usize, query: &str, width: usize) -> usize {
        if let Block::Row(t) = &self.block {
            let off = match_ranges(&strip_ansi(t), query)
                .get(k)
                .map_or(0, |r| r.0);
            let mut seen = 0;
            return self
                .lines(width)
                .iter()
                .position(|l| {
                    seen += strip_ansi(l).len();
                    off < seen
                })
                .unwrap_or(0);
        }
        let mut seen = 0;
        self.lines(width)
            .iter()
            .position(|l| {
                seen += match_ranges(&strip_ansi(l), query).len();
                k < seen
            })
            .unwrap_or(0)
    }
}

/// What a draw highlights while a search is on: every occurrence of `query`, and brighter the
/// one n/p is parked on (block number, which occurrence in it).
pub(crate) struct Highlight<'a> {
    pub(crate) query: &'a str,
    pub(crate) current: Option<(u64, usize)>,
}

/// A display line: a block and a line within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pos {
    pub(crate) row: usize,
    pub(crate) line: usize,
}

/// Where the viewport is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The viewport ends on the last line.
    Follow,
    /// The viewport's top line.
    At(Pos),
}

/// The buffer, its wrap cache and the view (module docs).
pub(crate) struct Conversation {
    rows: VecDeque<Entry>,
    cap: usize,
    /// Whether rows were dropped; `rows[0]` is then the [`TRIMMED`] row.
    trimmed: bool,
    view: View,
    /// Rows committed while the view is anchored.
    unseen: usize,
    /// Whether the tail slot showed new activity (a step row) while the view is anchored —
    /// what the way back says when nothing was committed ([`Conversation::note_activity`]).
    activity: bool,
    /// Rows committed since the last [`Conversation::take_fresh`].
    fresh: usize,
    /// Rows ever committed (a row's number, for [`Conversation::lines_after`]).
    pushed: u64,
    /// Whether the view is held where it is (a drag is selecting): it does not follow the tail
    /// even when it shows the last line, so new output never moves the text under the pointer.
    held: bool,
    /// The live block still open: its id and its number.
    live: Option<(LiveId, u64)>,
    /// The lowest block number replaced since [`Conversation::take_changed`] — what a search
    /// must scan again.
    changed: Option<u64>,
    /// A block replaced since the last [`Conversation::take_fresh`], with the height it had at
    /// the width it was last drawn at: how far its growth scrolls the tail.
    grew: Option<(u64, usize, usize)>,
    /// Whether the last entry of `rows` is the tail slot (module docs).
    tail: bool,
    /// The tail slot's height at the last [`Conversation::take_fresh`] and the width it had then
    /// (0 without one): what its growth is measured from.
    tail_seen: (usize, usize),
}

impl Conversation {
    pub(crate) fn new() -> Self {
        Self::with_cap(BLOCK_CAP)
    }

    pub(crate) fn with_cap(cap: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            cap: cap.max(2),
            trimmed: false,
            view: View::Follow,
            unseen: 0,
            activity: false,
            fresh: 0,
            pushed: 0,
            held: false,
            live: None,
            changed: None,
            grew: None,
            tail: false,
            tail_seen: (0, 0),
        }
    }

    /// The entries committed, the [`TRIMMED`] row among them: `rows` without the tail slot.
    fn committed(&self) -> usize {
        self.rows.len() - usize::from(self.tail)
    }

    /// Sets the tail slot (module docs): `Some` puts the block there, in place of the one there
    /// was; `None` takes it away — a view anchored on it then moves to the start of the last
    /// committed block (following the tail when there is none).
    pub(crate) fn set_tail(&mut self, block: Option<Block>) {
        match (block, self.tail) {
            (Some(b), true) => {
                if let Some(last) = self.rows.back_mut() {
                    *last = Entry::new(b);
                }
            }
            (Some(b), false) => {
                self.rows.push_back(Entry::new(b));
                self.tail = true;
            }
            (None, true) => {
                self.rows.pop_back();
                self.tail = false;
                let n = self.rows.len();
                if let View::At(p) = &mut self.view
                    && p.row >= n
                {
                    match n.checked_sub(1) {
                        Some(row) => *p = Pos { row, line: 0 },
                        None => self.view = View::Follow,
                    }
                }
            }
            (None, false) => {}
        }
    }

    /// Whether the tail slot holds a block.
    pub(crate) const fn has_tail(&self) -> bool {
        self.tail
    }

    /// The tail slot showed new activity — a step row, not its animation: noted while the view is
    /// anchored, forgotten where [`Conversation::unseen`] is.
    pub(crate) fn note_activity(&mut self) {
        if matches!(self.view, View::At(_)) {
            self.activity = true;
        }
    }

    /// Whether the tail slot showed new activity since the view left the tail.
    pub(crate) const fn activity(&self) -> bool {
        self.activity
    }

    /// Appends committed blocks — a live block committed again replaces itself instead (module
    /// docs); past the cap, drops the oldest, each whole (the anchor moves with its block, or to
    /// the top when its block was dropped).
    pub(crate) fn push(&mut self, blocks: Vec<Block>) {
        for block in blocks {
            match block {
                Block::Live(live) => self.grow(*live),
                other => self.append(other),
            }
        }
        self.trim();
    }

    /// One block more at the tail — above the tail slot, whose index (an anchor on it) moves on.
    fn append(&mut self, block: Block) {
        let at = self.committed();
        self.rows.insert(at, Entry::new(block));
        if let View::At(p) = &mut self.view
            && p.row >= at
        {
            p.row += 1;
        }
        self.fresh += 1;
        self.pushed += 1;
        if matches!(self.view, View::At(_)) {
            self.unseen += 1;
        }
    }

    /// A live block as it stands: replacing the one under its id while it is held, appended
    /// otherwise (its first commit, or the cap dropped it meanwhile).
    ///
    /// Invariant: at most one block is open at a time — the buffer remembers one (`live`). A
    /// turn has one markdown producer, so that holds; a second producer opening a block while the
    /// first's is open would make the first's next commit an append, a duplicate.
    fn grow(&mut self, Live { id, layout, open }: Live) {
        let block = Block::Laid(layout);
        let held = self
            .live
            .filter(|&(lid, _)| lid == id)
            .and_then(|(_, n)| Some((n, self.index_of(n)?)));
        let n = if let Some((n, i)) = held {
            let old = self.rows[i]
                .cache
                .as_ref()
                .map(|l| (l.lines.len(), l.width));
            if self.grew.is_none()
                && let Some((h, w)) = old
            {
                self.grew = Some((n, h, w));
            }
            self.rows[i] = Entry::new(block);
            self.changed = Some(self.changed.map_or(n, |c| c.min(n)));
            n
        } else {
            self.append(block);
            self.pushed - 1
        };
        self.live = open.then_some((id, n));
    }

    /// The lowest block number replaced since the last call, if any (a search scans from there
    /// again: a replaced block's text is new).
    pub(crate) fn take_changed(&mut self) -> Option<u64> {
        self.changed.take()
    }

    /// Past the cap, drops the oldest blocks, each whole.
    fn trim(&mut self) {
        if self.committed() <= self.cap {
            return;
        }
        if !self.trimmed {
            self.rows
                .push_front(Entry::new(Block::Row(format!("{FAINT}{TRIMMED}{RESET}"))));
            self.trimmed = true;
            if let View::At(p) = &mut self.view {
                p.row += 1;
            }
        }
        let excess = self.committed() - self.cap;
        self.rows.drain(1..=excess);
        if let View::At(p) = &mut self.view {
            *p = if p.row > excess {
                Pos {
                    row: p.row - excess,
                    line: p.line,
                }
            } else {
                Pos { row: 0, line: 0 }
            };
        }
    }

    /// The display lines (at `width`; [`Block::written`]'s where a block has its own for this) of
    /// the rows committed after the first `from`, oldest first, and the count to ask from next time (a dump writes each row once). Rows the cap
    /// dropped before they were asked for are stood in for by the [`TRIMMED`] row. Unless `whole`
    /// (the exit: nothing more will come), the lines stop above a live block still open — it is
    /// written once it has closed.
    pub(crate) fn lines_after(
        &mut self,
        from: u64,
        width: usize,
        whole: bool,
    ) -> (Vec<String>, u64) {
        let kept = u64::from(self.trimmed);
        let real = self.committed() as u64 - kept;
        let first = self.pushed - real;
        let start = if from < first {
            0
        } else {
            usize::try_from(kept + (from - first)).unwrap_or(usize::MAX)
        };
        let upto = match self.live {
            Some((_, n)) if !whole && n >= from => n,
            _ => self.pushed,
        };
        let end = self
            .index_of(upto)
            .unwrap_or(self.committed())
            .min(self.committed());
        let mut out = Vec::new();
        for row in self.rows.iter_mut().take(end).skip(start) {
            match row.block.written(width) {
                Some(lines) => out.extend(texts(lines)),
                None => out.extend(row.lines(width).iter().cloned()),
            }
        }
        (out, upto)
    }

    /// Has every block laid out again when it is next needed (its search text kept): a picture was
    /// let go, and its block's rows with it.
    pub(crate) fn relayout(&mut self) {
        for cache in self.rows.iter_mut().filter_map(|e| e.cache.as_mut()) {
            cache.width = usize::MAX;
        }
    }

    /// The number of the oldest row still held (rows are numbered as they are committed; the
    /// [`TRIMMED`] row has none).
    fn first_number(&self) -> u64 {
        self.pushed - (self.committed() as u64 - u64::from(self.trimmed))
    }

    /// Where row number `n` sits, if it is still held (the tail slot is number [`Self::pushed`]).
    fn index_of(&self, n: u64) -> Option<usize> {
        let first = self.first_number();
        (n >= first && (n < self.pushed || (self.tail && n == self.pushed)))
            .then(|| usize::try_from(n - first).ok())
            .flatten()
            .map(|i| i + usize::from(self.trimmed))
    }

    /// The number of the row at `index` (`None` for the [`TRIMMED`] row).
    fn number_of(&self, index: usize) -> Option<u64> {
        let kept = usize::from(self.trimmed);
        (index >= kept).then(|| self.first_number() + (index - kept) as u64)
    }

    /// The number of the oldest block still held (blocks are numbered as they are committed; the
    /// [`TRIMMED`] row has none).
    pub(crate) fn first_held(&self) -> u64 {
        self.first_number()
    }

    /// The blocks numbered `from` on, as (number, search text) — what a search scans (the tail
    /// slot is not one of them). A laid-out block's text is the one it got when it was first laid
    /// out, so this lays out only the blocks no draw ever reached (at `width`), once.
    pub(crate) fn texts_from(&mut self, from: u64, width: usize) -> Vec<(u64, &str)> {
        let first = self.first_number().max(from);
        let end = self.committed();
        let skip = self.index_of(first).unwrap_or(end).min(end);
        for e in self.rows.iter_mut().take(end).skip(skip) {
            e.search_text(width);
        }
        self.rows
            .iter()
            .take(end)
            .skip(skip)
            .zip(first..)
            .map(|(e, n)| (n, e.searched()))
            .collect()
    }

    /// The rows ever committed: the next row's number.
    pub(crate) const fn pushed(&self) -> u64 {
        self.pushed
    }

    /// Where the view is, by row number — what [`Conversation::restore`] takes back (`None`:
    /// following the tail).
    pub(crate) fn mark(&self) -> Option<(u64, usize)> {
        match self.view {
            View::Follow => None,
            View::At(p) => self.number_of(p.row).map(|n| (n, p.line)),
        }
    }

    /// Puts the view back where [`Conversation::mark`] found it (its row dropped meanwhile: the
    /// first row).
    pub(crate) fn restore(&mut self, mark: Option<(u64, usize)>, width: usize, h: usize) {
        match mark {
            None => self.go_bottom(),
            Some((n, line)) => {
                // A mark on a tail slot gone since: the last committed block.
                let row = self.index_of(n).unwrap_or(if n >= self.pushed {
                    self.committed().saturating_sub(1)
                } else {
                    0
                });
                self.view = View::At(Pos { row, line });
                self.follow_if_at_bottom(width, h);
            }
        }
    }

    /// Anchors the view so the display line holding occurrence `k` of `query` in block `n` is in
    /// the middle of the viewport. Only that block is laid out (at `width`).
    pub(crate) fn jump_to(&mut self, (n, k): (u64, usize), query: &str, width: usize, h: usize) {
        let Some(row) = self.index_of(n) else {
            return;
        };
        let line = self.rows[row].line_of(k, query, width);
        let top = self.up(Pos { row, line }, h / 2, width);
        self.anchor(top);
        self.follow_if_at_bottom(width, h);
    }

    /// The number of the last committed row the viewport shows (0 when that is the [`TRIMMED`]
    /// row); the tail slot shown counts as the last committed row.
    pub(crate) fn last_shown(&mut self, width: usize, h: usize) -> u64 {
        let Some(last) = self.committed().checked_sub(1) else {
            return 0;
        };
        let top = self.top_line(width, h);
        let bottom = self.down(top, h.saturating_sub(1), width);
        self.number_of(bottom.row.min(last)).unwrap_or(0)
    }

    /// Whether the view follows the tail.
    pub(crate) fn following(&self) -> bool {
        self.view == View::Follow
    }

    /// Rows committed since the view left the tail.
    pub(crate) const fn unseen(&self) -> usize {
        self.unseen
    }

    /// The display lines (at `width`) of the blocks committed since the last call, counted from
    /// the tail up to `limit + 1` at most: only a count under the viewport's height is used (one
    /// scroll of that many), so a big batch lays out the blocks a viewport shows, not all of them.
    /// A live block replaced since — when it was drawn at this width and is not one of the new
    /// blocks — adds what it grew by: its growth scrolls the tail like new lines. The tail slot
    /// adds its height's change since the last call at this width — the count is the NET growth,
    /// 0 when the slot shrank by as much as or more than the rest added.
    pub(crate) fn take_fresh(&mut self, width: usize, limit: usize) -> usize {
        let tail_now = match self.rows.back_mut() {
            Some(e) if self.tail => e.height(width),
            _ => 0,
        };
        let (seen_h, seen_w) = std::mem::replace(&mut self.tail_seen, (tail_now, width));
        let tail_was = if seen_w == width { seen_h } else { tail_now };
        let end = self.committed();
        let n = std::mem::take(&mut self.fresh).min(end);
        let mut lines = 0;
        if let Some((g, old, w)) = self.grew.take()
            && w == width
            && g + (n as u64) < self.pushed
            && let Some(i) = self.index_of(g)
        {
            lines += self.rows[i].height(width).saturating_sub(old);
        }
        for i in (end - n..end).rev() {
            lines += self.rows[i].height(width);
            if lines > limit {
                return lines;
            }
        }
        (lines + tail_now).saturating_sub(tail_was)
    }

    /// Scrolls `n` display lines toward the start (`h` is the viewport's height).
    pub(crate) fn scroll_up(&mut self, n: usize, width: usize, h: usize) {
        let top = self.top_line(width, h);
        let to = self.up(top, n, width);
        self.anchor(to);
        self.follow_if_at_bottom(width, h);
    }

    /// Scrolls `n` display lines toward the tail; reaching it follows it again.
    pub(crate) fn scroll_down(&mut self, n: usize, width: usize, h: usize) {
        let View::At(top) = self.view else {
            return;
        };
        // Never past the top of the last screenful: a held view does not fall back to following
        // there, and an anchor beyond it would show the tail's last lines alone.
        let to = self.down(top, n, width);
        let floor = self.bottom_top(width, h);
        let to = if (to.row, to.line) > (floor.row, floor.line) {
            floor
        } else {
            to
        };
        self.view = View::At(to);
        self.follow_if_at_bottom(width, h);
    }

    /// The first line of the session (`Ctrl+Home`).
    pub(crate) fn go_top(&mut self, width: usize, h: usize) {
        if !self.rows.is_empty() {
            self.anchor(Pos { row: 0, line: 0 });
            self.follow_if_at_bottom(width, h);
        }
    }

    /// Holds the view where it is — a following view anchors on its top line — until
    /// [`Conversation::release`]: what a drag selects stays under the pointer while output arrives.
    pub(crate) fn hold(&mut self, width: usize, h: usize) {
        if self.following() {
            let top = self.top_line(width, h);
            self.anchor(top);
        }
        self.held = true;
    }

    /// Lets a held view go: one that shows the last line follows the tail again at the next draw.
    pub(crate) fn release(&mut self) {
        self.held = false;
    }

    /// Whether the view is held ([`Conversation::hold`]).
    pub(crate) const fn held(&self) -> bool {
        self.held
    }

    /// The tail, followed again (`Ctrl+End`).
    pub(crate) fn go_bottom(&mut self) {
        self.view = View::Follow;
        self.unseen = 0;
        self.activity = false;
    }

    /// The viewport's lines, top to bottom: `h` of them, or fewer when the whole session is
    /// shorter than the viewport (it then starts at the screen's top). With a search on, every
    /// occurrence on a shown row is highlighted — on the row BEFORE it is wrapped, so a match split
    /// by a wrap is highlighted on both of its lines (`wrap_ansi` carries the SGR across).
    pub(crate) fn view_lines(
        &mut self,
        width: usize,
        h: usize,
        hl: Option<&Highlight<'_>>,
    ) -> Vec<String> {
        self.follow_if_at_bottom(width, h);
        let mut top = self.top_line(width, h);
        if let View::At(p) = &mut self.view {
            // A resize can leave the anchored line past its row's new height.
            p.line = p.line.min(self.rows[p.row].height(width) - 1);
            top = *p;
        }
        let mut out = Vec::with_capacity(h);
        let mut pos = top;
        while out.len() < h && pos.row < self.rows.len() {
            // The tail slot is not searched, so nothing in it is lit either.
            let lit = hl
                .filter(|_| pos.row < self.committed())
                .and_then(|hl| self.highlighted(pos.row, width, hl));
            let lines = match &lit {
                Some(lines) => lines.as_slice(),
                None => self.rows[pos.row].lines(width),
            };
            out.extend(
                lines[pos.line.min(lines.len())..]
                    .iter()
                    .take(h - out.len())
                    .cloned(),
            );
            pos = Pos {
                row: pos.row + 1,
                line: 0,
            };
        }
        out
    }

    /// Where each of the lines [`Conversation::view_lines`] returns comes from, in the same order:
    /// (row number, line within its wrap), `None` for the [`TRIMMED`] row. Called after it, so the
    /// anchor is already clamped.
    pub(crate) fn view_marks(&mut self, width: usize, h: usize) -> Vec<Option<(u64, usize)>> {
        let mut pos = self.top_line(width, h);
        let mut out = Vec::with_capacity(h);
        while out.len() < h && pos.row < self.rows.len() {
            let n = self.number_of(pos.row);
            let height = self.rows[pos.row].height(width);
            for line in pos.line.min(height)..height {
                if out.len() == h {
                    break;
                }
                out.push(n.map(|n| (n, line)));
            }
            pos = Pos {
                row: pos.row + 1,
                line: 0,
            };
        }
        out
    }

    /// Block number `n`'s display lines at `width`, every escape stripped — SGR and OSC 8
    /// hyperlinks alike (what a selection copies: the text the screen shows), each with what a
    /// copy reads off it ([`CopyMap`]: its join, its decoration, a table's cells); `None` once
    /// the cap has dropped it.
    pub(crate) fn plain_lines(&mut self, n: u64, width: usize) -> Option<Vec<Line>> {
        let i = self.index_of(n)?;
        Some(
            self.rows[i]
                .copy_lines(width)
                .into_iter()
                .map(|l| Line {
                    text: strip_ansi(&l.text),
                    copy: l.copy,
                })
                .collect(),
        )
    }

    /// The lists of block `n`, as laid out at `width`, that `sel` reaches two or more items of
    /// ([`selection::lists`]: markdown form) — asked of the whole block, so the fill agrees with
    /// the copy when the drag's first rows are scrolled out of view.
    pub(crate) fn lists(&self, sel: &Selection, n: u64, width: usize) -> Lists {
        let Some(cache) = self
            .index_of(n)
            .and_then(|i| self.rows.get(i)?.cache.as_ref())
            .filter(|c| c.width == width)
        else {
            return Lists::new();
        };
        selection::lists(
            sel,
            n,
            cache
                .copy
                .iter()
                .zip(&cache.lines)
                .map(|(m, l)| (m, ansi_width(l))),
        )
    }

    /// What a copy reads off display line `line` of block `n` as laid out at `width`, when the
    /// block was laid out there (a row that fits has no map: it is all text, `None`).
    pub(crate) fn copy_map(&self, n: u64, line: usize, width: usize) -> Option<&CopyMap> {
        let entry = self.rows.get(self.index_of(n)?)?;
        entry
            .cache
            .as_ref()
            .filter(|c| c.width == width)?
            .copy
            .get(line)
    }

    /// Block `index`'s lines at `width` with the search's matches highlighted, or `None` when it
    /// has none (the cached lines serve then). A row is highlighted BEFORE it is wrapped, so a
    /// match its wrap splits is lit on both lines; a laid-out block line by line, its occurrences
    /// counted in order to find the current one.
    fn highlighted(
        &mut self,
        index: usize,
        width: usize,
        hl: &Highlight<'_>,
    ) -> Option<Vec<String>> {
        let n = self.number_of(index);
        let cur = hl.current.and_then(|(cn, k)| (Some(cn) == n).then_some(k));
        let entry = &mut self.rows[index];
        if let Block::Row(text) = &entry.block {
            let ranges = match_ranges(&strip_ansi(text), hl.query);
            if ranges.is_empty() {
                return None;
            }
            let off = cur.and_then(|k| ranges.get(k)).map(|r| r.0);
            let lit = highlight_line(text, hl.query, off);
            return Some(if entry.cols > width {
                wrap_ansi(&lit, width)
            } else {
                vec![lit]
            });
        }
        let mut seen = 0;
        let mut any = false;
        let mut out = Vec::new();
        for line in entry.lines(width) {
            let ranges = match_ranges(&strip_ansi(line), hl.query);
            if ranges.is_empty() {
                out.push(line.clone());
                continue;
            }
            any = true;
            let here = cur
                .and_then(|k| k.checked_sub(seen))
                .and_then(|i| ranges.get(i))
                .map(|r| r.0);
            out.push(highlight_line(line, hl.query, here));
            seen += ranges.len();
        }
        any.then_some(out)
    }

    /// Anchors the view at `top`, leaving the tail.
    fn anchor(&mut self, top: Pos) {
        if self.following() {
            self.unseen = 0;
            self.activity = false;
        }
        self.view = View::At(top);
    }

    /// An anchored view that shows the last line follows the tail again.
    fn follow_if_at_bottom(&mut self, width: usize, h: usize) {
        if self.held {
            return;
        }
        if let View::At(top) = self.view
            && self.lines_from(top, width, h) <= h
        {
            self.go_bottom();
        }
    }

    /// The line at the viewport's top: the anchor, or `h` lines up from the end.
    fn top_line(&mut self, width: usize, h: usize) -> Pos {
        match self.view {
            View::At(p) => p,
            View::Follow => self.bottom_top(width, h),
        }
    }

    /// The top line of the last screenful: `h` lines up from the end.
    fn bottom_top(&mut self, width: usize, h: usize) -> Pos {
        match self.rows.len().checked_sub(1) {
            None => Pos { row: 0, line: 0 },
            Some(last) => {
                let end = Pos {
                    row: last,
                    line: self.rows[last].height(width) - 1,
                };
                self.up(end, h.saturating_sub(1), width)
            }
        }
    }

    /// The lines from `p` to the end, counted up to `limit + 1`.
    fn lines_from(&mut self, p: Pos, width: usize, limit: usize) -> usize {
        let mut n = 0;
        let mut row = p.row;
        let mut skip = p.line;
        while row < self.rows.len() && n <= limit {
            n += self.rows[row].height(width).saturating_sub(skip);
            skip = 0;
            row += 1;
        }
        n
    }

    /// `n` lines up from `p`, stopping at the first line.
    fn up(&mut self, mut p: Pos, mut n: usize, width: usize) -> Pos {
        while n > 0 {
            if p.line >= n {
                p.line -= n;
                break;
            }
            if p.row == 0 {
                p.line = 0;
                break;
            }
            n -= p.line + 1;
            p.row -= 1;
            p.line = self.rows[p.row].height(width) - 1;
        }
        p
    }

    /// `n` lines down from `p`, stopping at the last line.
    fn down(&mut self, mut p: Pos, mut n: usize, width: usize) -> Pos {
        while n > 0 && p.row < self.rows.len() {
            let last = self.rows[p.row].height(width) - 1;
            let left = last - p.line.min(last);
            if left >= n {
                p.line += n;
                break;
            }
            if p.row + 1 == self.rows.len() {
                p.line += left;
                break;
            }
            n -= left + 1;
            p.row += 1;
            p.line = 0;
        }
        p
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod relayout_tests;

#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tail_tests;
