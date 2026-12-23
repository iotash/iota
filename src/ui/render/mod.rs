//! What the loop draws with (Phase 5 PR-14): the region (the call preview) and its snapshot, the
//! frame builder, the ANSI→span parser (the `NO_COLOR` gate), the theme, the turn's stream sink,
//! the region debugger, the in-app selection, and the screen's hyperlinks.

pub(crate) mod debug;
pub(crate) mod frame;
pub(crate) mod label;
pub(crate) mod links;
pub(crate) mod region;
pub(crate) mod selection;
pub(crate) mod sink;
pub(crate) mod spans;
pub(crate) mod theme;
pub(crate) mod widget;
