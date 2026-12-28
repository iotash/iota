//! The terminal engine (internal/ui) — the ONLY module allowed to name ratatui/crossterm
//! (`TUI_CONTRACTS` §1.7; ci.sh grep gate over `src/ui/**`). Event-loop thread owning the full
//! screen (`Terminal<…>` + `Viewport::Fullscreen`, `runtime/screen.rs`); implements the [`facade::Ui`] trait,
//! which is the whole surface `crate::ui::repl` talks to. The spike warts W1–W10 are carried as named
//! constraints by the modules below (`TUI_DESIGN` §4).

pub mod block;
pub mod facade;
pub mod picture;

pub use render::debug::install_region_trace;
pub(crate) use runtime::handle::restore_terminal;

pub(crate) mod input;
pub(crate) mod render;
pub(crate) mod runtime;
pub(crate) mod surface;
#[cfg(test)]
pub(crate) mod testutil;

use std::sync::Arc;

use crate::ui::facade::{TabbedResult, TabbedSpec, Ui};

/// The most rows an interaction area takes — an open surface's panel with no `height` of its own,
/// the completion list — however tall the screen: 15, the old fixed View height. With
/// [`interaction_rows`]'s half-screen bound it reads as one rule: **an interaction area never
/// exceeds half the screen or 15 rows**; past that its content scrolls, and the conversation keeps
/// the rest of the screen.
pub(crate) const INTERACTION_MAX_ROWS: usize = 15;

/// The rows an interaction area may take on a `screen` rows tall terminal: the smaller of
/// [`INTERACTION_MAX_ROWS`] and half the screen, never below [`surface::tabbed::SURFACE_MIN_ROWS`]
/// (50 rows → 15, 24 → 12, 12 → 6, 8 → 5). The room the frame leaves can be smaller still; the
/// area takes the smaller of the two.
pub(crate) fn interaction_rows(screen: usize) -> usize {
    INTERACTION_MAX_ROWS
        .min(screen / 2)
        .max(usize::from(surface::tabbed::SURFACE_MIN_ROWS))
}

/// Construction options for [`Tui::start`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct TuiOptions {
    /// Whether the terminal background is dark (from [`detect_background`]).
    pub(crate) dark: bool,
    /// Whether the full screen captures the mouse (the config's `mouse:`, on unless it says `false`).
    pub(crate) mouse: bool,
}

/// The running interactive terminal UI (`TUI_CONTRACTS` §5). Owns the `"iota-tui"` loop
/// thread; [`Tui::handle`] is the facade every consumer talks through.
pub(crate) struct Tui {
    handle: Arc<runtime::handle::TuiHandle>,
}

impl Tui {
    /// Enables raw mode + bracketed paste, queries the initial size, spawns the
    /// `"iota-tui"` loop thread owning the full screen (`Viewport::Fullscreen`).
    pub(crate) fn start(opts: TuiOptions) -> std::io::Result<Tui> {
        runtime::handle::start(opts)
    }

    /// The facade handle (an `Arc` clone per consumer).
    pub(crate) fn handle(&self) -> Arc<dyn Ui> {
        Arc::clone(&self.handle) as Arc<dyn Ui>
    }
}

/// One-shot pre-REPL surface (ui.go RunSurface): short-lived raw mode + the full screen, the
/// surface pinned to its bottom, fully released before return. Caller: the `iota resume` picker.
pub(crate) fn run_surface(
    spec: TabbedSpec,
    dark: bool,
    mouse: bool,
) -> std::io::Result<TabbedResult> {
    runtime::oneshot::run_surface(spec, dark, mouse)
}

/// ONE OSC 11 round-trip on the tty (MUST run before any event loop); 100ms timeout;
/// default true (dark).
pub(crate) fn detect_background() -> bool {
    runtime::osc::detect_background()
}
