//! Integration tests of the interactive chat loop over the scripted `Ui` facade (chat/run.go and friends) — one binary per area (docs/MERGE-PLAN.md §2).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

// The shared fixtures this binary uses (`tests/common/`): the stand-in herdr the host anchors are
// asserted against, and the mock MCP endpoint `/allow` addresses by its URL. Mounted at the root because `#[path]` inside an inline module resolves through
// a directory that does not exist.
#[path = "../common/herdr_mock.rs"]
mod common_herdr;
#[path = "../common/oauth_mock.rs"]
mod common_oauth;

mod common {
    #[cfg(unix)]
    pub(crate) use crate::common_herdr::HerdrMock;
    pub(crate) use crate::common_oauth as oauth_mock;
}

mod artifact;
mod bot_flush;
mod bot_longrun;
mod commands;
mod compact;
mod debug;
mod edit;
mod export;
mod file;
mod host;
mod images;
// Spawns real background children through `Jobs`; its command lines are POSIX, so each test that runs one
// asks `jobs::skip_unless_posix` first (see `tests/tool/main.rs`).
mod jobs;
// A real Unix socket: the chat's (`session::sock`), which only Unix has.
#[cfg(unix)]
mod messaging;
mod new_session;
mod program_resume;
mod rate_limit;
mod settings;
mod skills;
mod stall;
mod tokens;
mod toolfmt;
