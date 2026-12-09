//! The Program Resume Protocol (OSC 7577, docs/design/program-resume.md) through the PUBLIC entry point
//! (`iota::repl::run`), over the reporter the interactive command builds (`iota::testing::program_resume`)
//! and the scripted facade, whose `in_band` calls are the bytes the loop would write.
//!
//! What is pinned: without `OSC7577_TOKEN` nothing at all; with it, one report once the session is on disk
//! (a fresh one with its first saved turn, a resumed one at once), naming `iota resume <id>` and the
//! session's directory; `/new` reports the new id once its bundle exists; the user's quit withdraws; a
//! hang-up (the run's root token cancelled, the facade closed) writes nothing more.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use iota::app::env::Env;
use iota::host::Presenter;
use iota::llm::reqlog::RequestLog;
use iota::provider::ProviderKind;
use iota::repl::{McpHooks, RunParams, SessionCtx};
use iota::session::{NewSession, SessionStore, SessionWriter};
use iota::testing::{FakeProvider, Reply, Round, ScriptedUi, StaticDispatcher, UiEvent};
use iota::tool::Dispatcher;
use iota::ui::facade::{Input, Ui};
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "a-test-token-of-22-chars-or-more";

struct Fixture {
    ui: Arc<ScriptedUi>,
    tmp: tempfile::TempDir,
    store: SessionStore,
    cancel: CancellationToken,
}

impl Fixture {
    fn new(script: Vec<Reply>) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(tmp.path().join("sessions"));
        Self {
            ui: ScriptedUi::new(script),
            tmp,
            store,
            cancel: CancellationToken::new(),
        }
    }

    /// Where the sessions say they started.
    fn cwd(&self) -> PathBuf {
        self.tmp.path().join("work dir")
    }

    fn writer(&self) -> SessionWriter {
        self.store
            .create(NewSession {
                provider: String::new(),
                cwd: self.cwd().to_string_lossy().into_owned(),
                ..NewSession::new(ProviderKind::OpenAi, "gpt-4o")
            })
            .expect("create writer")
    }

    /// The run, over the hosts the interactive command builds for `env` (the ANSI fallback left out: its
    /// events are not what is asserted), shown on the scripted facade as the live presenter is.
    async fn run(&self, env: &Env, writer: SessionWriter) {
        let pres = Presenter::with_hosts(
            iota::testing::program_resume(env).into_iter().collect(),
            true,
        )
        .show_turn_on(Arc::clone(&self.ui) as Arc<dyn Ui>);
        let params = RunParams {
            ui: Arc::clone(&self.ui) as Arc<dyn Ui>,
            provider: Box::new(
                FakeProvider::new()
                    .with_model("gpt-4o")
                    .tail(Round::reply("an answer")),
            ),
            title_provider: None,
            system: String::new(),
            harness: iota::agents::harness::HarnessInputs::default(),
            imported_history: Vec::new(),
            dispatch: Arc::new(StaticDispatcher::new(&[])) as Arc<dyn Dispatcher>,
            grants: Arc::default(),
            footing: iota::testing::footing(&self.store, ""),
            jobs: iota::shell::jobs::Jobs::new(Path::new("")),
            mcp: McpHooks::default(),
            session: SessionCtx {
                writer: Some(writer),
                store: self.store.clone(),
                new_session: None,
                scope: None,
                bot: false,
                notices: Vec::new(),
                recorded_notices: Vec::new(),
                memory: None,
            },
            params: iota::session::LayeredParams::default(),
            layers: iota::cmd::ParamLayers::default(),
            catalog: iota::repl::ModelCatalog::default(),
            endpoints: None,
            // `/new` mints its bundle in the agent's directory, as the run made its own.
            agent: iota::headless::AgentOptions {
                cwd: Some(self.cwd()),
                ..iota::headless::AgentOptions::default()
            },
            dark_background: true,
            editor: iota::repl::EditorSetup::default(),
            root_cancel: self.cancel.clone(),
            reqlog: Arc::new(RequestLog::new()),
            pres: Arc::new(pres),
            messaging: None,
        };
        iota::repl::run(params).await.expect("run");
    }

    /// Every in-band write, in order.
    fn written(&self) -> Vec<String> {
        self.ui
            .events()
            .into_iter()
            .filter_map(|e| match e {
                UiEvent::InBand(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    /// Every session id on disk.
    fn ids(&self) -> Vec<String> {
        self.store
            .list(None)
            .expect("list")
            .into_iter()
            .map(|i| i.id)
            .collect()
    }
}

fn input(s: &str) -> Reply {
    Reply::Input(Input {
        display: s.to_owned(),
        text: s.to_owned(),
        ..Input::default()
    })
}

fn token() -> Env {
    Env::fixed(&[("OSC7577_TOKEN", TOKEN)])
}

/// A report's decoded `argv` and `cwd`, or `None` for a withdrawal. Panics on anything but a framed
/// OSC 7577 body ending in a 64-hex `mac`, or one carrying the token.
fn decode(seq: &str) -> Option<(Vec<String>, Option<String>)> {
    assert!(!seq.contains(TOKEN), "the token was written: {seq:?}");
    let body = seq
        .strip_prefix("\x1b]7577;")
        .and_then(|s| s.strip_suffix("\x1b\\"))
        .unwrap_or_else(|| panic!("not an OSC 7577 report: {seq:?}"));
    let (rest, mac) = body.rsplit_once(":mac=").expect("mac last");
    assert_eq!(mac.len(), 64, "{seq:?}");
    let b64 = base64::engine::general_purpose::STANDARD;
    let text = |v: &str| String::from_utf8(b64.decode(v).unwrap()).unwrap();
    let mut argv = None;
    let mut cwd = None;
    for (k, v) in rest.split(':').filter_map(|p| p.split_once('=')) {
        match k {
            "argv" => argv = Some(v.split(',').map(text).collect()),
            "cwd" => cwd = Some(text(v)),
            "clear" => assert_eq!(v, "1"),
            _ => {}
        }
    }
    argv.map(|a| (a, cwd))
}

fn resume(id: &str) -> Vec<String> {
    vec!["iota".to_owned(), "resume".to_owned(), id.to_owned()]
}

/// Without the token the same run — a turn, `/new`, a turn, a quit — writes not one byte in band.
#[tokio::test]
async fn without_the_token_nothing_is_written() {
    let f = Fixture::new(vec![
        input("q"),
        input("/new"),
        input("again"),
        Reply::Interrupted,
    ]);
    f.run(&Env::default(), f.writer()).await;
    assert_eq!(
        f.ui.events()
            .iter()
            .filter(|e| matches!(e, UiEvent::InBand(_)))
            .count(),
        0
    );
}

/// A fresh session reports once its first turn is saved, carrying its id and directory; `/new` reports
/// the new id once ITS first turn is; the quit withdraws. Three writes, in that order.
#[tokio::test]
async fn a_report_per_session_then_the_quit_withdraws() {
    let f = Fixture::new(vec![
        input("q"),
        input("again"), // the same id: nothing more
        input("/new"),
        input("after new"),
        Reply::Interrupted,
    ]);
    let first = f.writer();
    let old = first.id().to_owned();
    f.run(&token(), first).await;
    let new: Vec<String> = f.ids().into_iter().filter(|i| *i != old).collect();
    assert_eq!(new.len(), 1, "{new:?}");
    let cwd = Some(f.cwd().to_string_lossy().into_owned());
    let w = f.written();
    let got: Vec<_> = w.iter().map(|s| decode(s)).collect();
    assert_eq!(
        got,
        vec![
            Some((resume(&old), cwd.clone())),
            Some((resume(&new[0]), cwd)),
            None
        ]
    );
}

/// A resumed session is on disk already: it reports before any turn.
#[tokio::test]
async fn a_resumed_session_reports_at_once() {
    let f = Fixture::new(vec![Reply::Interrupted]);
    let mut w = f.writer();
    w.append_messages(&[iota::provider::model::Message::user("before")])
        .expect("append");
    let id = w.id().to_owned();
    drop(w);
    let (resumed, _) = f.store.resume(&id, ProviderKind::OpenAi).expect("resume");
    f.run(&token(), resumed).await;
    let got: Vec<_> = f.written().iter().map(|s| decode(s)).collect();
    assert_eq!(
        got,
        vec![
            Some((resume(&id), Some(f.cwd().to_string_lossy().into_owned()))),
            None
        ]
    );
}

/// A hang-up is no quit: after the report, nothing more is written — whether the signal's cancel of the
/// run's root token reaches the loop first (then the facade closes), or the closed facade does.
#[tokio::test]
async fn a_hang_up_writes_nothing_more() {
    for signalled in [true, false] {
        let f = Fixture::new(Vec::new());
        let cancel = f.cancel.clone();
        let mut script = vec![input("q")];
        if signalled {
            script.push(Reply::Pause(Arc::new(move || cancel.cancel())));
        }
        script.push(Reply::Closed);
        let f = Fixture {
            ui: ScriptedUi::new(script),
            ..f
        };
        let w = f.writer();
        let id = w.id().to_owned();
        f.run(&token(), w).await;
        let got: Vec<_> = f.written().iter().map(|s| decode(s)).collect();
        let cwd = Some(f.cwd().to_string_lossy().into_owned());
        assert_eq!(
            got,
            vec![Some((resume(&id), cwd))],
            "signalled: {signalled}"
        );
    }
}

/// A fresh session that never saves a turn is not on disk, and `iota resume` could not open it: no
/// report, and so no withdrawal either.
#[tokio::test]
async fn a_session_never_saved_reports_nothing() {
    let f = Fixture::new(vec![Reply::Interrupted]);
    f.run(&token(), f.writer()).await;
    assert_eq!(f.written(), Vec::<String>::new());
}
