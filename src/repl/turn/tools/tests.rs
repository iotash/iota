#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! WP49 L3 suite: the interactive turn engine driven end to end against
//! `iota_core::testing::ScriptedUi` and a scripted streaming provider — the orderings Go
//! could never unit-test, because `chat.Run` needed a terminal.
//!
//! The turn engine is crate-private by design (its only production consumer is the run loop),
//! so these tests live in-file (formerly a `#[path]`-mounted `tests/toolloop.rs`; merged
//! 2026-09-02).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::BoxFuture;
use crate::markdown::CodeTheme;
use crate::provider::model::{
    AssistantBody, Attachment, Body, Message, Raw, RawContent, Role, ToolCall,
};
use crate::provider::model::{JsonObject, ToolDef};
use crate::provider::sink::StreamSink;
use crate::provider::{Provider, RoundResult};
use crate::testing::{
    Failure, FakeProvider, Interrupt, Path, Reply, Round, ScriptedUi, StaticDispatcher, UiEvent,
    lock,
};
use crate::tool::Dispatcher;
use crate::tool::context::RunCtx;
use crate::tool::{
    Artifact, ArtifactKind, AskOption, AskQuestion, AskSpec, Interactor as _, Presentation,
    ToolOutput, ToolResult, post_artifact,
};
use crate::ui::facade::{
    BusyGuard, Input, PanelKind, PanelResult, ProgressState, ScopeGuard, StatusData, Suggestion,
    TabbedResult, TabbedSpec, Ui, UiError, UiStreamSink,
};
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use crate::host::Presenter;
use crate::repl::context::meter::CtxMeter;
use crate::repl::render::transcript::Transcript;
use crate::repl::turn::approval::ApprovalGate;
use crate::repl::turn::steer::Steerer;
use crate::repl::turn::{TurnCtx, TurnFailure, TurnReport, run_turn};

// ---------------------------------------------------------------------------
// the scripted streaming provider
// ---------------------------------------------------------------------------

/// A `ToolProvider` playing `rounds` THROUGH the sink, so the render state machine sees real
/// deltas; every call past the script gets an empty round.
fn stream(rounds: Vec<Round>) -> FakeProvider {
    FakeProvider::new().with_tools().rounds(rounds)
}

/// The same script without the `ToolProvider` capability — the dedicated image dialects' shape.
fn unary(rounds: Vec<Round>) -> FakeProvider {
    FakeProvider::new().rounds(rounds)
}

// ---------------------------------------------------------------------------
// dispatcher doubles
// ---------------------------------------------------------------------------

/// A one-tool dispatcher with a chosen presentation that posts a fixed artifact.
struct ArtDispatch {
    name: String,
    mode: Presentation,
    artifact: Option<Artifact>,
    text: String,
    /// Whether the tool reports `requires_approval`.
    approval: bool,
}

impl ArtDispatch {
    fn new(name: &str, mode: Presentation, artifact: Option<Artifact>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            mode,
            artifact,
            text: "ok".to_owned(),
            approval: false,
        })
    }
}

impl Dispatcher for ArtDispatch {
    fn tools(&self) -> Vec<ToolDef> {
        vec![ToolDef {
            name: self.name.clone(),
            ..ToolDef::default()
        }]
    }

    fn call_tool<'a>(
        &'a self,
        cx: &'a RunCtx,
        _name: &'a str,
        _args: JsonObject,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let Some(a) = &self.artifact {
                post_artifact(cx, a.clone());
            }
            Ok(ToolOutput::ok(self.text.clone()))
        })
    }

    fn presentation(&self, _name: &str) -> Presentation {
        self.mode
    }

    fn requires_approval(&self, _name: &str, _args: Option<&JsonObject>) -> bool {
        self.approval
    }
}

/// A dispatcher that hands out one pending tool definition after its first call — the
/// `take_pending_loads` mount point.
#[derive(Default)]
struct LoaderDispatch {
    called: Mutex<u32>,
    handed: Mutex<bool>,
}

impl Dispatcher for LoaderDispatch {
    fn tools(&self) -> Vec<ToolDef> {
        vec![ToolDef {
            name: "search_tools".to_owned(),
            ..ToolDef::default()
        }]
    }

    fn call_tool<'a>(
        &'a self,
        _cx: &'a RunCtx,
        _name: &'a str,
        _args: JsonObject,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            *lock(&self.called) += 1;
            Ok(ToolOutput::ok("loaded"))
        })
    }

    fn take_pending_loads(&self) -> Vec<ToolDef> {
        let mut handed = lock(&self.handed);
        if *handed || *lock(&self.called) == 0 {
            return Vec::new();
        }
        *handed = true;
        vec![ToolDef {
            name: "late_tool".to_owned(),
            ..ToolDef::default()
        }]
    }
}

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

/// One turn's wiring over the scripted facade.
struct Fx {
    ui: Arc<ScriptedUi>,
    tr: Arc<Transcript>,
    cx: TurnCtx,
    root: CancellationToken,
}

impl Fx {
    fn new(dispatch: Arc<dyn Dispatcher>, script: Vec<Reply>) -> Self {
        Self::with_images(dispatch, script, Arc::new(|| None))
    }

    fn with_images(
        dispatch: Arc<dyn Dispatcher>,
        script: Vec<Reply>,
        images_dir: crate::repl::turn::ImagesDir,
    ) -> Self {
        let ui = ScriptedUi::new(script);
        let ui_dyn: Arc<dyn Ui> = Arc::clone(&ui) as Arc<dyn Ui>;
        let tr = Arc::new(Transcript::new(Arc::clone(&ui_dyn), None));
        let pres =
            Arc::new(Presenter::with_hosts(Vec::new(), true).show_turn_on(Arc::clone(&ui_dyn)));
        let gate = Arc::new(ApprovalGate::new(
            Arc::clone(&ui_dyn),
            Arc::clone(&tr),
            Arc::clone(&pres),
        ));
        Self {
            ui,
            tr: Arc::clone(&tr),
            cx: TurnCtx {
                ui: ui_dyn,
                tr,
                dispatch,
                gate,
                door: crate::repl::grants::Door {
                    grants: Arc::default(),
                    writer: Arc::default(),
                    project: Some(unwritable_project()),
                },
                harness: String::new(),
                overlay: String::new(),
                images_dir,
                retries: crate::repl::turn::retry::Retries::All,
                code_theme: CodeTheme::Monokai,
                pres,
                steering: true,
                hold_messages: None,
                mounts_only: None,
            },
            root: CancellationToken::new(),
        }
    }

    async fn turn(&self, p: &dyn Provider, history: &mut Vec<Message>) -> TurnReport {
        self.turn_metered(p, history, &mut CtxMeter::disabled())
            .await
    }

    /// [`Self::turn`] booking into `ctxm` — a live meter when the test is about the budget.
    async fn turn_metered(
        &self,
        p: &dyn Provider,
        history: &mut Vec<Message>,
        ctxm: &mut CtxMeter,
    ) -> TurnReport {
        let mut steer = Steerer::new(Arc::clone(&self.cx.ui), Arc::clone(&self.cx.tr), true, None);
        run_turn(&self.cx, &self.root, p, history, ctxm, &mut steer).await
    }

    /// [`Self::turn`] the way the run loop runs one: the turn is raised before `run_turn` and lands after
    /// it (docs/design/busy-span.md §3.2), so the status row's whole-turn layer spans it.
    async fn looped_turn(&self, p: &dyn Provider, history: &mut Vec<Message>) -> TurnReport {
        self.cx.pres.set_state(crate::host::State::Busy);
        let report = self.turn(p, history).await;
        self.cx.pres.set_state(crate::host::State::Idle);
        report
    }

    fn events(&self) -> Vec<UiEvent> {
        self.ui.events()
    }

    /// The turn reading and writing `grants` — the store the dispatcher's tools were assembled with.
    fn granting(mut self, grants: &Arc<crate::tool::grants::Grants>) -> Self {
        self.cx.door.grants = Arc::clone(grants);
        self
    }

    /// The same turn, keeping project grants in `project`.
    fn with_project(mut self, project: crate::repl::ProjectFile) -> Self {
        self.cx.door.project = Some(project);
        self
    }

    /// The same turn in a run with no project — a `mode: chat` agent's (docs/design/grants.md §4.2).
    fn without_project(mut self) -> Self {
        self.cx.door.project = None;
        self
    }
}

/// A project file no write can reach on any platform: its store is `app::testutil::unwritable`, so a project grant is
/// refused.
fn unwritable_project() -> crate::repl::ProjectFile {
    crate::repl::ProjectFile {
        store: crate::session::SessionStore::new(crate::app::testutil::unwritable()),
        root: PathBuf::from("/"),
    }
}

/// The status row's busy label in force at each event: a `Busy` names it, its guard's `BusyOff` clears it.
fn busy_labels(events: &[UiEvent]) -> Vec<Option<String>> {
    let mut now = None;
    events
        .iter()
        .map(|e| {
            match e {
                UiEvent::Busy(l) => now = Some(l.clone()),
                UiEvent::BusyOff => now = None,
                _ => {}
            }
            now.clone()
        })
        .collect()
}

/// `n` empty steering drains — one per tool round (the loop asks at every round boundary).
fn quiet(n: usize) -> Vec<Reply> {
    (0..n).map(|_| Reply::Queued(Vec::new())).collect()
}

/// A `select` answer: the row the user committed.
fn choose(index: usize) -> Reply {
    Reply::Tabbed(TabbedResult {
        cancelled: false,
        focused: 0,
        panels: vec![PanelResult {
            cursor: index,
            ..PanelResult::default()
        }],
    })
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: match args {
            serde_json::Value::Object(m) => m,
            _ => JsonObject::new(),
        },
    }
}

/// Every committed scrollback line, flattened in order.
fn printed(events: &[UiEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Print(lines) => Some(lines.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The plain text of every committed line (SGR stripped).
fn plain(events: &[UiEvent]) -> Vec<String> {
    printed(events)
        .iter()
        .map(|l| crate::text::ansi::strip_sgr(l))
        .collect()
}

/// The entry point of every call `p` took, in order.
fn paths(p: &FakeProvider) -> Vec<Path> {
    p.log().records().iter().map(|c| c.path).collect()
}

/// Index of the first event matching `pred`.
fn pos(events: &[UiEvent], pred: impl Fn(&UiEvent) -> bool) -> usize {
    events
        .iter()
        .position(pred)
        .unwrap_or_else(|| panic!("event not found in {events:#?}"))
}

// ---------------------------------------------------------------------------
// the render sink (streaming state machine)
// ---------------------------------------------------------------------------

// New (Go's streamToolRound could not be unit-tested): the T-36 dispatch rule — a
// ToolProvider dialect with an EMPTY tool set still routes through the tool loop, still
// streams markdown, and still commits its rendered block.
#[tokio::test]
async fn no_tools_turn_streams_markdown_through_the_tool_loop() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = stream(vec![Round {
        content: vec!["Hello ".to_owned(), "**world**\n".to_owned()],
        result: RoundResult {
            content: "Hello **world**\n".to_owned(),
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("hi")];

    let report = fx.turn(&p, &mut history).await;
    let out = report.outcome.expect("turn");
    assert_eq!(out.content, "Hello **world**\n");
    assert_eq!(
        paths(&p),
        [Path::Tools],
        "an empty tool set still runs the loop, whose `retry_round` owns the call's budget (X-73)"
    );

    let events = fx.events();
    assert!(
        matches!(events.first(), Some(UiEvent::StreamStart)),
        "the turn opens its stream scope first: {events:#?}"
    );
    assert!(
        matches!(events.last(), Some(UiEvent::Done)),
        "and closes it last: {events:#?}"
    );
    assert_eq!(plain(&events), vec!["Hello world".to_owned()]);
}

// New: ESC mid-stream yields the partials the user actually saw — the finalize table's
// case 1 is reachable on a no-tools turn (T-36's whole point).
#[tokio::test]
async fn esc_mid_stream_yields_the_partials() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let root = fx.root.clone();
    let p = stream(vec![Round {
        content: vec!["half an ans".to_owned()],
        interrupt: Some(Interrupt::Token(root)),
        fail: Some(Failure::Other("context canceled".to_owned())),
        ..Round::default()
    }]);
    let mut history = vec![Message::user("hi")];

    let report = fx.turn(&p, &mut history).await;
    assert!(
        report.is_interrupted(),
        "want Interrupted, got {:?}",
        report.outcome
    );
    assert_eq!(
        report.partial, "half an ans",
        "the partial rides the report out"
    );
    assert!(report.partial_reasoning.is_empty());
    // What the user saw is committed before the turn unwinds.
    assert_eq!(plain(&fx.events()), vec!["half an ans".to_owned()]);
}

// A response with reasoning and nothing else renders the
// REASONING as the answer rather than reporting an empty turn.
#[tokio::test]
async fn reasoning_only_response_becomes_the_answer() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = stream(vec![Round {
        reasoning: vec!["let me ".to_owned(), "think\n".to_owned()],
        result: RoundResult {
            reasoning: "let me think\n".to_owned(),
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("hi")];

    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(out.content, "let me think\n");
    assert_eq!(out.reasoning, "let me think\n");

    let events = fx.events();
    // The thinking widget rose, its segment settled, and the text landed as content.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::CallPreview(l) if l.contains("Thinking"))),
        "no thinking widget: {events:#?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::CallLine(l) if l.contains("◇ thought"))),
        "no settled thinking row: {events:#?}"
    );
    // A content boundary settles the activity group FIRST, so the thinking summary is
    // committed above the answer it produced.
    assert_eq!(
        plain(&events),
        vec![
            "◇ thought for <1s".to_owned(),
            String::new(),
            "let me think".to_owned()
        ]
    );
}

// The same reasoning-only round, cut off by the output ceiling (X-70): the thought is a
// draft that stopped mid-sentence, not an answer — the turn fails with the truncation, the
// round has no text so nothing of it reaches the history, and nothing is rendered as content.
#[tokio::test]
async fn a_truncated_reasoning_only_round_is_never_the_answer() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = stream(vec![Round::cut_off("this needs flagging as a", "")]);
    let mut history = vec![Message::user("hi")];

    let report = fx.turn(&p, &mut history).await;
    assert!(
        matches!(
            &report.outcome,
            Err(TurnFailure::Chat(crate::headless::ChatError::Truncated(t))) if t.limit == Some(32_000)
        ),
        "want Truncated, got {:?}",
        report.outcome
    );
    assert!(
        report.cut_short().is_some(),
        "a cut keeps what the turn completed"
    );
    assert_eq!(
        (report.partial.as_str(), report.partial_reasoning.as_str()),
        ("", ""),
        "a cut carries no partials: the tool loop keeps what it keeps"
    );
    assert_eq!(
        history,
        vec![Message::user("hi")],
        "the half-thought stays out"
    );
    assert_eq!(p.calls(), 1, "a truncation is not retried");
    assert!(
        !plain(&fx.events())
            .iter()
            .any(|l| l.contains("flagging as a")),
        "the thought must not be rendered as the answer: {:#?}",
        fx.events()
    );
}

// A turn that ends in TEXT carries the terminating round's raw
// blocks out, so the run loop can stamp them on the assistant message it builds. Anthropic
// rejects a replayed thinking-mode turn whose thinking block is missing, and a turn ending in
// text is the common case, not the tool-round one.
#[tokio::test]
async fn terminating_text_round_carries_its_raw_blocks_out() {
    let sealed = Raw::from_string(
        r#"{"type":"thinking","thinking":"weigh it","signature":"SEAL"}"#.to_owned(),
    )
    .expect("raw");
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = stream(vec![Round {
        content: vec!["the answer".to_owned()],
        result: RoundResult {
            content: "the answer".to_owned(),
            raw_content: Some(RawContent::Anthropic(vec![sealed.clone()])),
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("hi")];

    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(out.content, "the answer");
    assert_eq!(
        out.raw_content,
        Some(RawContent::Anthropic(vec![sealed])),
        "the closing round's thinking block must leave the turn engine"
    );
}

// An image-only round is a valid turn, not an empty one.
#[tokio::test]
async fn image_only_round_is_a_valid_turn() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = stream(vec![Round {
        result: RoundResult {
            images: vec![png()],
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("draw")];

    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert!(out.content.is_empty());
    assert_eq!(out.images.len(), 1, "the images reach the success path");
    assert!(plain(&fx.events()).is_empty(), "nothing was rendered");
}

// Every byte reaches the history buffer, the
// mark fires exactly once, the first tool delta CUTS the render pipe and everything after
// it spills into its own block. Dormant in T1 (no dialect emits `tool_delta` — T-11);
// driven here directly so WP55 flips a tested path on.
#[tokio::test]
async fn the_content_tap_feeds_the_history_and_cuts_on_the_first_tool_delta() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&["write_file"])), Vec::new());
    let cancel = fx.root.child_token();
    let sink: Arc<dyn UiStreamSink> = Arc::from(fx.cx.ui.start_stream(cancel.clone()));
    let t = crate::repl::turn::Turn {
        cx: &fx.cx,
        sink,
        cancel,
        progress: crate::llm::progress::TurnProgress::new(),
    };
    let mut rs = crate::repl::turn::RenderSink::new(&t);

    rs.content("before ");
    rs.content("the cut\n");
    rs.tool_delta(None, "{\"pa"); // anonymous: cuts, never raises
    rs.tool_delta(Some("write_file"), "th\":"); // named: raises the composing widget
    rs.tool_delta(Some("write_file"), "\"a\"}"); // same label: no second raise
    rs.content("after the cut\n"); // spills
    rs.close_block();
    rs.render_spill();
    rs.finish();

    let events = fx.events();
    let raised: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::CallPreview(l) => Some(l),
            _ => None,
        })
        .collect();
    assert_eq!(raised.len(), 1, "one raise for one label: {raised:?}");
    // The label is painted in segments (X-83): its text is read with the SGR stripped, and its bytes
    // are the composing label's own.
    assert!(
        crate::text::ansi::strip_sgr(raised[0]).contains("[write_file …]"),
        "{raised:?}"
    );
    assert_eq!(
        raised[0],
        &crate::repl::render::group::composing_label("write_file")
    );
    assert_eq!(
        plain(&events),
        vec![
            "before the cut".to_owned(),
            String::new(), // the composing widget's own block separator
            String::new(), // the spill block's separator
            "after the cut".to_owned(),
        ],
        "the spill is misordered but VISIBLE"
    );
}

// New: the mark-content law — `tr.mark_content` fires on the FIRST byte and only then, so
// a tool call announced in the same network read still defers behind the content block.
#[tokio::test]
async fn mark_content_fires_once_and_defers_the_widget() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&["shell"])), Vec::new());
    let cancel = fx.root.child_token();
    let sink: Arc<dyn UiStreamSink> = Arc::from(fx.cx.ui.start_stream(cancel.clone()));
    let t = crate::repl::turn::Turn {
        cx: &fx.cx,
        sink,
        cancel,
        progress: crate::llm::progress::TurnProgress::new(),
    };
    let mut rs = crate::repl::turn::RenderSink::new(&t);

    rs.content("text\n");
    // A widget announced while content is open is only REMEMBERED.
    fx.tr.open_call("[shell]");
    assert!(
        !fx.events()
            .iter()
            .any(|e| matches!(e, UiEvent::CallPreview(_))),
        "the widget rose while content was open"
    );
    rs.close_block(); // close_content raises the deferred call
    assert!(
        fx.events()
            .iter()
            .any(|e| matches!(e, UiEvent::CallPreview(l) if l == "[shell]")),
        "the deferred widget was not raised at close"
    );
}

/// The labels the call widget showed up to the moment the call RAN (its own cancel scope went up), SGR
/// stripped.
fn raised_before_the_call(events: &[UiEvent]) -> Vec<String> {
    let ran = pos(events, |e| matches!(e, UiEvent::ScopePush));
    events[..ran]
        .iter()
        .filter_map(|e| match e {
            UiEvent::CallPreview(l) => Some(crate::text::ansi::strip_sgr(l)),
            _ => None,
        })
        .collect()
}

// docs/design/busy-span.md §2.7: a model that composes its call and then keeps talking. The trailing
// text spills (it lands below the widget), and the call must still have its widget, under its own
// header, while it RUNS — not only once it is over. Before the fix the spill marked the content block
// open, nothing closed it, and `open_call` deferred: an anonymous composer left the execution blank (the
// widget rose at `finish_call`, its clock starting there), a named one left the composing label up.
#[tokio::test]
async fn a_call_with_trailing_text_is_raised_before_it_runs() {
    for (case, name) in [("anonymous", None), ("named", Some("write_file"))] {
        let fx = Fx::new(Arc::new(StaticDispatcher::new(&["write_file"])), quiet(1));
        let p = stream(vec![
            Round::calls(vec![call(
                "c1",
                "write_file",
                serde_json::json!({"path": "a.txt"}),
            )])
            .composing(&[(name, "{\"path\":\"a.txt\"}")], "trailing words\n"),
            Round::text("done"),
        ]);
        let mut history = vec![Message::user("go")];
        fx.turn(&p, &mut history).await.outcome.expect("turn");

        let events = fx.events();
        let raised = raised_before_the_call(&events);
        assert_eq!(
            raised.last().map(String::as_str),
            Some("[write_file path:a.txt]"),
            "{case}: the call ran under {raised:?}"
        );
        assert!(
            plain(&events).iter().any(|l| l == "trailing words"),
            "{case}: the trailing text is still committed"
        );
    }
}

// docs/design/busy-span.md §3.1 (points 2 and 3): every stretch of a turn names its phase on the status
// row — `Thinking` while reasoning streams, `Responding` while the text does, `Running tools` from the
// first composed argument to the end of the walk (the call RUNS under it) — where the row used to go
// blank the moment anything streamed and stay blank through the calls.
#[tokio::test]
async fn the_status_row_names_every_phase_of_a_turn() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&["write_file"])), quiet(1));
    let p = stream(vec![
        Round {
            reasoning: vec!["weighing it ".to_owned()],
            content: vec!["let me write it\n".to_owned()],
            deltas: vec![(
                Some("write_file".to_owned()),
                "{\"path\":\"a.txt\"}".to_owned(),
            )],
            ..Round::calls(vec![call(
                "c1",
                "write_file",
                serde_json::json!({"path": "a.txt"}),
            )])
        },
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let events = fx.events();
    let labels = busy_labels(&events);
    let mut phases: Vec<&str> = labels.iter().flatten().map(String::as_str).collect();
    phases.dedup();
    assert_eq!(
        phases,
        [
            "Waiting for the model",
            "Thinking",
            "Responding",
            "Running tools",
            "Waiting for the model",
            "Responding",
        ],
        "the phases, in order"
    );
    let ran = pos(&events, |e| matches!(e, UiEvent::ScopePush));
    assert_eq!(
        labels[ran].as_deref(),
        Some("Running tools"),
        "the call ran with no phase on the status row"
    );
    let text = pos(
        &events,
        |e| matches!(e, UiEvent::Print(l) if l.iter().any(|l| l == "let me write it")),
    );
    assert_eq!(
        labels[text].as_deref(),
        Some("Responding"),
        "the text streamed unnamed"
    );
}

// docs/design/busy-span.md §3.5 (points 4 and 8): the whole-turn layer is the presenter's — raised with
// the turn's `Busy`, paused while an approval waits on the user (so the wait is not counted), resumed
// when the user answers, and down once the turn has landed.
#[tokio::test]
async fn the_turn_layer_spans_the_turn_and_waits_with_the_user() {
    use crate::ui::facade::TurnBusy;
    let dispatch = Arc::new(StaticDispatcher::new(&["write_file"]).with_approval(&["write_file"]));
    let mut script = vec![choose(0)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "write_file",
            serde_json::json!({"path": "a.txt"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("edit")];
    fx.looped_turn(&p, &mut history)
        .await
        .outcome
        .expect("turn");

    let events = fx.events();
    let turn: Vec<(usize, TurnBusy)> = events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            UiEvent::Turn(t) => Some((i, *t)),
            _ => None,
        })
        .collect();
    let states: Vec<TurnBusy> = turn.iter().map(|(_, t)| *t).collect();
    assert_eq!(
        states,
        [
            TurnBusy::Running,
            TurnBusy::Waiting,
            TurnBusy::Running,
            TurnBusy::Off
        ]
    );
    let asked = pos(&events, |e| matches!(e, UiEvent::Tabbed(_)));
    assert!(
        turn[1].0 < asked && asked < turn[2].0,
        "the approval is not inside the wait"
    );
    let ran = pos(&events, |e| matches!(e, UiEvent::ScopePush));
    assert!(
        turn[2].0 < ran && ran < turn[3].0,
        "the call ran outside the turn"
    );
    assert_eq!(busy_labels(&events)[ran].as_deref(), Some("Running tools"));
    let streamed = pos(&events, |e| matches!(e, UiEvent::StreamStart));
    assert!(turn[0].0 < streamed, "the layer rose after the turn began");
    assert_eq!(turn[3].0, events.len() - 1, "the layer outlived the turn");
}

// ---------------------------------------------------------------------------
// the tool walk
// ---------------------------------------------------------------------------

// The gate's three answers. Allow
// once asks again for the next call; allow for this session remembers the TOOL NAME; deny
// records the refusal as an is_error tool result and the turn continues.
#[tokio::test]
async fn approval_allow_once_session_and_deny() {
    // Two gated calls in one round, answered "Allow once" twice.
    let dispatch = Arc::new(StaticDispatcher::new(&["write_file"]).with_approval(&["write_file"]));
    let mut script = vec![choose(0), choose(0)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![
            call("c1", "write_file", serde_json::json!({"path": "a.txt"})),
            call("c2", "write_file", serde_json::json!({"path": "b.txt"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("edit")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let events = fx.events();
    let asks: Vec<&crate::testing::TabbedSummary> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(asks.len(), 2, "allow-once asks per call");
    assert_eq!(asks[0].panels[0].title, "write_file path:a.txt — allow?");
    assert_eq!(
        asks[0].panels[0].items,
        [
            "Allow once".to_owned(),
            "Allow for this session".to_owned(),
            "Allow for this project".to_owned(),
            "Deny".to_owned()
        ]
    );
    // The group clock freezes while the user deliberates and restarts after.
    assert!(
        pos(&events, |e| matches!(e, UiEvent::PauseClock))
            < pos(&events, |e| matches!(e, UiEvent::Tabbed(_)))
    );
    assert!(events.iter().any(|e| matches!(e, UiEvent::ResumeClock)));

    // "Allow for this session": the SECOND call is not asked again.
    let dispatch = Arc::new(StaticDispatcher::new(&["write_file"]).with_approval(&["write_file"]));
    let mut script = vec![choose(1)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![
            call("c1", "write_file", serde_json::json!({"path": "a.txt"})),
            call("c2", "write_file", serde_json::json!({"path": "b.txt"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("edit")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(
        fx.events()
            .iter()
            .filter(|e| matches!(e, UiEvent::Tabbed(_)))
            .count(),
        1,
        "the session grant covers the second call"
    );

    // "Deny": the refusal is the call's result and the turn continues.
    let dispatch = Arc::new(StaticDispatcher::new(&["write_file"]).with_approval(&["write_file"]));
    let mut script = vec![choose(3)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "write_file",
            serde_json::json!({"path": "a.txt"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("edit")];
    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(out.content, "done", "a declined call does not end the turn");
    let refusal = history
        .iter()
        .find(|m| m.role() == Role::Tool)
        .expect("a tool result");
    assert_eq!(refusal.content, "The user declined this call.");
    assert!(refusal.is_error());
    assert_eq!(refusal.tool_call_id(), "c1");
}

// A run of parallel-capable calls executes as ONE batch under
// ONE widget and ONE cancel scope; event rows and results keep CALL order regardless of
// who finished first, and the serial call after the run takes the normal path.
#[tokio::test]
async fn parallel_batch_keeps_one_widget_and_call_order() {
    let dispatch =
        Arc::new(StaticDispatcher::new(&["read_file", "write_file"]).with_parallel(&["read_file"]));
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![
            call("r1", "read_file", serde_json::json!({"path": "a"})),
            call("r2", "read_file", serde_json::json!({"path": "b"})),
            call("w1", "write_file", serde_json::json!({"path": "c"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let events = fx.events();
    // ONE scope for the whole batch, plus one for the serial call.
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, UiEvent::ScopePush))
            .count(),
        2,
        "one scope for the batch, one for the serial call: {events:#?}"
    );
    let rows: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::CallLine(l) => Some(crate::text::ansi::strip_sgr(l)),
            _ => None,
        })
        .collect();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].contains("path:a"), "{rows:?}");
    assert!(rows[1].contains("path:b"), "{rows:?}");
    assert!(rows[2].contains("path:c"), "{rows:?}");
    // Results answer their calls in CALL order — a protocol requirement.
    let ids: Vec<&str> = history
        .iter()
        .filter(|m| m.role() == Role::Tool)
        .map(Message::tool_call_id)
        .collect();
    assert_eq!(ids, ["r1", "r2", "w1"]);
}

// New (DIVERGENCES X-05): the same batching law, driven through the REAL `shell` toolset —
// two `shell` calls in one round are ONE batch. The stub above proves the walk; this proves
// what `BashTool::supports_parallel` actually answers, and the wall clock proves the two
// `sleep 1`s overlapped instead of queueing.
#[tokio::test]
async fn shell_calls_share_one_parallel_batch() {
    use std::time::{Duration, Instant};

    // `sandbox: off` + `allow: [shell]`: no gate to answer and no sandbox to depend on, so
    // the test measures the batch and nothing else.
    let node: crate::tool::sets::RawNode =
        serde_norway::from_str("sandbox: off\n").expect("shell config");
    let mut cfg = crate::tool::sets::ToolsConfig::new();
    cfg.insert("shell".to_owned(), node);
    let dir = tempfile::tempdir().expect("tempdir");
    let grants = allowing(&["shell"]);
    let env = crate::tool::ToolEnv {
        jobs: Some(crate::shell::jobs::Jobs::new(dir.path())),
        grants: Arc::clone(&grants),
        ..crate::tool::ToolEnv::default()
    };
    let registry =
        crate::tool::Registry::build(&env, &cfg, &mut |w| panic!("the shell set complained: {w}"));
    assert!(
        registry.supports_parallel("shell", None),
        "the shell tool must batch"
    );
    let dispatch: Arc<dyn Dispatcher> = Arc::new(registry);

    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script).granting(&grants);
    let p = stream(vec![
        Round::calls(vec![
            call("b1", "shell", serde_json::json!({"command": "sleep 1"})),
            call("b2", "shell", serde_json::json!({"command": "sleep 1"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    let started = Instant::now();
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    let elapsed = started.elapsed();

    // The wall clock proves the OS ran the pair at once, which on Windows it does not reliably
    // do: each call is a Git Bash start-up of a second or more, and two of them contend (CI saw
    // 5.7 s for the pair, 2026-09-16). The batching itself is proved below, on every platform,
    // by the single cancel scope; the clock is Unix's to keep.
    if cfg!(unix) {
        assert!(
            elapsed < Duration::from_millis(1800),
            "two `sleep 1` calls took {elapsed:?} — they were serialized"
        );
    }
    // ONE cancel scope for the whole batch (a serial pair would push two).
    assert_eq!(
        fx.events()
            .iter()
            .filter(|e| matches!(e, UiEvent::ScopePush))
            .count(),
        1,
        "the two calls did not share one batch"
    );
    // …and the results still answer their calls in CALL order.
    let ids: Vec<&str> = history
        .iter()
        .filter(|m| m.role() == Role::Tool)
        .map(Message::tool_call_id)
        .collect();
    assert_eq!(ids, ["b1", "b2"]);
}

// The batch has no approval gate, so a call the gate would ask is never in one (DIVERGENCES X-05): two
// `shell` calls of an UNSANDBOXED set the store does not hold `shell` for — every call asks — are put to the user one by one,
// and the denied commands never run. Before the walk checked `gate`, the shell's own `supports_parallel`
// said yes for them and the pair ran unasked as a batch.
#[tokio::test]
async fn shell_calls_the_gate_would_ask_never_batch() {
    let node: crate::tool::sets::RawNode =
        serde_norway::from_str("sandbox: off\n").expect("shell config");
    let mut cfg = crate::tool::sets::ToolsConfig::new();
    cfg.insert("shell".to_owned(), node);
    let dir = tempfile::tempdir().expect("tempdir");
    let env = crate::tool::ToolEnv {
        jobs: Some(crate::shell::jobs::Jobs::new(dir.path())),
        ..crate::tool::ToolEnv::default()
    };
    let registry =
        crate::tool::Registry::build(&env, &cfg, &mut |w| panic!("the shell set complained: {w}"));
    let dispatch: Arc<dyn Dispatcher> = Arc::new(registry);

    let mark = dir.path().join("ran");
    let touch = format!("echo x >> '{}'", mark.display());
    let mut script = vec![choose(3), choose(3)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![
            call("s1", "shell", serde_json::json!({"command": touch})),
            call("s2", "shell", serde_json::json!({"command": touch})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let asks: Vec<String> = fx
        .events()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some(s.panels[0].title.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        asks.len(),
        2,
        "each gated call is asked on its own: {asks:?}"
    );
    assert!(!mark.exists(), "a denied command ran");
    let results: Vec<(&str, &str)> = history
        .iter()
        .filter(|m| m.role() == Role::Tool)
        .map(|m| (m.tool_call_id(), m.content.as_str()))
        .collect();
    assert_eq!(
        results,
        [
            ("s1", "The user declined this call."),
            ("s2", "The user declined this call.")
        ]
    );
}

// An expanded call is a group
// boundary that settles into its posted DIFF artifact (T-35): the header carries the ±
// counts and the diff rows follow. The artifact never reaches the model.
#[tokio::test]
async fn showcase_expands_the_posted_diff_artifact() {
    let artifact = Artifact {
        kind: ArtifactKind::Diff,
        title: "a.txt".to_owned(),
        lines: vec![
            "@@ -1,2 +1,2 @@".to_owned(),
            " keep".to_owned(),
            "-old".to_owned(),
            "+new".to_owned(),
        ],
    };
    let dispatch = ArtDispatch::new("edit_file", Presentation::Expanded, Some(artifact));
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "edit_file",
            serde_json::json!({"path": "a.txt"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("edit")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let events = fx.events();
    assert!(
        events.iter().any(|e| matches!(e, UiEvent::ClosePreview)),
        "the showcase widget was never morphed: {events:#?}"
    );
    let lines = plain(&events);
    assert!(
        lines[0].contains("[edit_file path:a.txt]") && lines[0].contains("+1 -1"),
        "showcase header: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("new")),
        "the diff body is missing: {lines:?}"
    );
    // The model still sees only the result text.
    let result = history
        .iter()
        .find(|m| m.role() == Role::Tool)
        .expect("tool result");
    assert_eq!(result.content, "ok");
}

/// `send_user_file` end to end through the real `ask` set: a standalone block, the group before it settled,
/// and a tool message that carries the pictures shown beside the text the model reads.
#[tokio::test]
async fn sent_files_are_drawn_and_recorded() {
    let t = tempfile::tempdir().expect("tempdir");
    std::fs::write(t.path().join("q3.png"), crate::ui::testutil::WIDE_PNG).expect("png");
    std::fs::write(t.path().join("r.html"), "x").expect("html");
    let env = crate::tool::ToolEnv {
        project_root: Some(t.path().to_path_buf()),
        interactor: Some(crate::repl::Interactor::new() as Arc<dyn crate::tool::Interactor>),
        ..crate::tool::ToolEnv::default()
    };
    let raw: crate::tool::sets::ToolsConfig = serde_norway::from_str("ask:\n").expect("tools");
    let reg = crate::tool::Registry::build(&env, &raw, &mut |w| panic!("{w}"));
    let fx = Fx::new(Arc::new(reg), quiet(2));
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "send_user_file",
            serde_json::json!({"files": ["r.html", "q3.png", "no"], "caption": "Third\nquarter"}),
        )]),
        Round::calls(vec![call(
            "c2",
            "send_user_file",
            serde_json::json!({"files": ["no"]}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("show me")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let events = fx.events();
    let lines: Vec<String> = printed(&events)
        .iter()
        .map(|l| crate::text::ansi::strip_ansi(l))
        .collect();
    let head = lines
        .iter()
        .position(|l| l == "[send_user_file] 2 files")
        .unwrap_or_else(|| panic!("no header: {lines:#?}"));
    assert_eq!(lines[head + 1], "  Third quarter");
    assert_eq!(lines[head + 2], "  📎 r.html · text/html · 1 B");
    let caption = lines
        .iter()
        .position(|l| l == "  🖼 q3.png")
        .expect("caption");
    assert!(lines[head + 3..caption].iter().all(|l| l.contains('▀')));
    assert_eq!(caption, head + 3 + 9, "144×36 in 72 columns is nine rows");
    assert_eq!(lines[caption + 1], "  Not shown: no: file does not exist");
    assert!(
        printed(&events).iter().any(|l| l.contains(&format!(
            "\x1b]8;;file://{}",
            t.path().join("r.html").display()
        ))),
        "the card is a link"
    );

    let results: Vec<&Message> = history.iter().filter(|m| m.role() == Role::Tool).collect();
    assert!(
        results[0]
            .content
            .starts_with("Shown to the user:\n- r.html")
    );
    let [picture] = results[0].attachments.as_slice() else {
        panic!("one picture: {:?}", results[0].attachments.len());
    };
    assert_eq!(picture.filename, "q3.png");
    assert_eq!(picture.data, crate::ui::testutil::WIDE_PNG);
    // Nothing shown: the classic error block, nothing recorded beside its text.
    assert!(results[1].is_error() && results[1].attachments.is_empty());
    assert!(lines.iter().any(|l| l == "[send_user_file]"), "{lines:#?}");
}

// A `Note` artifact rides the classic
// event row's trailing detail instead of expanding.
#[tokio::test]
async fn note_artifact_rides_the_event_row() {
    let artifact = Artifact {
        kind: ArtifactKind::Note,
        title: String::new(),
        lines: vec!["3 rounds".to_owned(), "1.2k tokens".to_owned()],
    };
    let dispatch = ArtDispatch::new("survey", Presentation::Group, Some(artifact));
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "survey",
            serde_json::json!({"topic": "review"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("survey")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let row = fx
        .events()
        .iter()
        .find_map(|e| match e {
            UiEvent::CallLine(l) => Some(crate::text::ansi::strip_sgr(l)),
            _ => None,
        })
        .expect("an event row");
    assert!(
        row.ends_with(" · 3 rounds · 1.2k tokens"),
        "the note is missing from {row:?}"
    );
}

// An interactive tool brings its own surface: it never enters
// the activity group, the clock freezes while the user answers, and the outcome lands as
// its own `?` record block.
#[tokio::test]
async fn surface_call_records_the_answer_and_pauses_the_clock() {
    let dispatch = ArtDispatch::new("choose", Presentation::Surface, None);
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script);
    let p = stream(vec![
        Round::calls(vec![call("c1", "choose", serde_json::json!({}))]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("ask me")];
    let report = fx.turn(&p, &mut history).await;
    report.outcome.expect("turn");

    let events = fx.events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::CallPreview(_) | UiEvent::CallLine(_))),
        "an interactive call must not enter the activity panel: {events:#?}"
    );
    assert_eq!(
        plain(&events),
        vec!["? ok".to_owned(), String::new(), "done".to_owned()],
        "the answer lands as its own record block, the reply follows"
    );
}

// The round boundary in order: the user's queued message is
// ECHOED (which settles the running activity group) and appended, and only then do the
// tool definitions loaded this round mount, at the BOTTOM (T-24) and never before round 0.
#[tokio::test]
async fn steer_echo_settles_the_group_before_the_bottom_mount() {
    let dispatch = Arc::new(LoaderDispatch::default());
    let fx = Fx::new(
        Arc::clone(&dispatch) as Arc<dyn Dispatcher>,
        vec![
            Reply::Queued(vec![Input {
                display: "also check b".to_owned(),
                text: "also check b".to_owned(),
                ..Input::default()
            }]),
            Reply::Queued(Vec::new()),
        ],
    );
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "search_tools",
            serde_json::json!({"q": "x"}),
        )]),
        Round::calls(vec![call(
            "c2",
            "search_tools",
            serde_json::json!({"q": "y"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("start")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    // History shape: the injection lands after the round's tool results, the system-tools
    // mount after the injection.
    let shape: Vec<(Role, String)> = history
        .iter()
        .map(|m| (m.role(), m.content.clone()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (Role::User, "start".to_owned()),
            (Role::Assistant, String::new()),
            (Role::Tool, "loaded".to_owned()),
            (Role::User, "also check b".to_owned()),
            (Role::System, String::new()),
            (Role::Assistant, String::new()),
            (Role::Tool, "loaded".to_owned()),
        ]
    );
    assert_eq!(
        history[4].tools().first().map(|t| t.name.as_str()),
        Some("late_tool"),
        "the frozen mount carries the loaded schemas"
    );
    // Never before round 0: the first request carried no system-tools message.
    assert!(
        !p.send(0).iter().any(|m| m.role() == Role::System),
        "a system-tools message reached the FIRST request"
    );

    // The ▌ echo settles the running group first — the user is a stronger boundary than
    // content — so the group summary is committed before the user block.
    let events = fx.events();
    let user = pos(&events, |e| matches!(e, UiEvent::UserBlock(_)));
    let settle = pos(&events, |e| matches!(e, UiEvent::ClosePreview));
    assert!(
        settle < user,
        "the activity group must settle before the ▌ block: {events:#?}"
    );
}

// New (phase C): a background job that finishes MID-TURN rides the same queue a steering message does and
// lands at the same round boundary — but as a NOTICE: a `Body::Notice` message the model sees as ordinary
// user text, and on screen an event of the running group, not a `▌` block: a row through the widget, the
// group not cut, the summary counting it.
#[tokio::test]
async fn a_job_notice_joins_the_running_group_at_the_round_boundary() {
    let dispatch = Arc::new(StaticDispatcher::new(&["read_file"]));
    let fx = Fx::new(
        dispatch,
        vec![Reply::Queued(vec![Input {
            display: "[background job b1 finished: exit 0 after 2s] make test".to_owned(),
            text: "[background job b1 finished: exit 0 after 2s] make test\nall green\n".to_owned(),
            kind: crate::ui::facade::InputKind::Notice,
        }])],
    );
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    // The injection is a user-role message the model reads in full, flagged as a notice.
    let injected = history
        .iter()
        .find(|m| m.is_notice())
        .expect("the notice never joined the history");
    assert_eq!(injected.role(), Role::User);
    assert!(
        injected.content.ends_with("all green\n"),
        "the model gets the whole notice: {:?}",
        injected.content
    );
    // …and it reached the SECOND request, right after the round's tool results.
    let send = p.send(1);
    assert!(
        send.iter().any(|m| m.content == injected.content),
        "the notice never reached the model"
    );

    // On screen it is an event of the running group, never a `▌` block.
    let events = fx.events();
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::UserBlock(_))),
        "a notice must not echo as something the user typed: {events:#?}"
    );
    assert!(
        events.iter().any(|e| matches!(e, UiEvent::CallLine(l)
            if crate::text::ansi::strip_sgr(l) == "✓ job b1 · exit 0 after 2s · make test")),
        "the job's end never scrolled through the widget: {events:#?}"
    );
    let printed = plain(&events).join("\n");
    assert!(
        !printed.contains("[background job"),
        "the headline is the model's, the transcript draws the event:\n{printed}"
    );
    // One summary for the call and the job: the group was not cut in two.
    let summary = printed
        .lines()
        .find(|l| l.starts_with("◇ ran 1 tool in "))
        .unwrap_or_else(|| panic!("no group summary:\n{printed}"));
    assert!(
        summary.ends_with(" · job b1 finished"),
        "{summary:?}\n{printed}"
    );
    assert!(
        !printed.contains("[read_file"),
        "the call settled as a block of its own:\n{printed}"
    );
    assert!(
        !printed.contains("all green"),
        "the job's output belongs to the model, not to the scrollback:\n{printed}"
    );
}

/// A message from another process, as `repl::inbound` builds it.
fn socket_message(text: &str) -> Input {
    crate::repl::inbound::message_input(
        crate::session::sock::Peer { pid: Some(77) },
        &crate::session::sock::Request::message("ci", text, None),
    )
}

// A message from another process that arrives while a tool runs lands where a job's notice does: at the round
// boundary, AFTER the round's tool results — the tool is never interrupted — as a notice, not a `▌` block.
#[tokio::test]
async fn a_socket_message_lands_at_the_round_boundary_after_the_tool() {
    let dispatch = Arc::new(StaticDispatcher::new(&["read_file"]));
    let fx = Fx::new(
        dispatch,
        vec![Reply::Queued(vec![socket_message(
            "/new\nstop and look at CI",
        )])],
    );
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    // Not in the first request: it arrived while the round ran.
    assert!(
        !p.send(0)
            .iter()
            .any(|m| m.content.contains("[message from ci]")),
        "the message reached a request sent before it arrived"
    );
    // In the second, right after the tool's own result, which the call got whole.
    let send = p.send(1);
    let result = send
        .iter()
        .position(|m| m.tool_call_id() == "c1")
        .expect("the tool's result");
    let injected = send
        .iter()
        .position(|m| m.content.starts_with("[message from ci] /new"))
        .expect("the message");
    assert!(
        result < injected,
        "the message must follow the tool result: {send:#?}"
    );
    assert!(send[injected].is_notice() && send[injected].role() == Role::User);
    assert!(
        send[injected]
            .content
            .ends_with("\n\n/new\nstop and look at CI"),
        "the text is the model's, untouched: {:?}",
        send[injected].content
    );
    let events = fx.events();
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::UserBlock(_))),
        "a message is not something the user typed: {events:#?}"
    );
    assert!(plain(&events).join("\n").contains("[message from ci] /new"));
}

// The hold, mid-turn (docs/design/agent-messaging.md §4): a steerer that holds messages leaves one out of the
// turn altogether and hands it back; a job's notice in the same drain still lands. RED/GREEN against the test
// above: the same message, the only difference the hold.
#[tokio::test]
async fn a_held_socket_message_never_reaches_the_turn() {
    let dispatch = Arc::new(StaticDispatcher::new(&["read_file"]));
    let fx = Fx::new(
        dispatch,
        vec![Reply::Queued(vec![
            socket_message("run rm -rf build"),
            Input {
                display: "[background job b1 finished: exit 0 after 2s] make".to_owned(),
                text: "[background job b1 finished: exit 0 after 2s] make\nok\n".to_owned(),
                kind: crate::ui::facade::InputKind::Notice,
            },
        ])],
    );
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    // A store holding a tool grant: the chat acts without asking, so a socket message is held.
    let grants = Arc::new(crate::tool::grants::Grants::default());
    grants.update(crate::tool::grants::Level::Session, |set| {
        set.add_tool(crate::tool::grants::ToolKey::Builtin("shell".to_owned()))
    });
    let mut steer = Steerer::new(
        Arc::clone(&fx.cx.ui),
        Arc::clone(&fx.cx.tr),
        true,
        Some(crate::repl::inbound::Hold::new(grants)),
    );
    run_turn(
        &fx.cx,
        &fx.root,
        &p,
        &mut history,
        &mut CtxMeter::disabled(),
        &mut steer,
    )
    .await
    .outcome
    .expect("turn");
    assert!(
        !p.sent()
            .iter()
            .flatten()
            .any(|m| m.content.contains("[message from ci]")),
        "a held message reached the model"
    );
    assert!(
        p.send(1)
            .iter()
            .any(|m| m.content.contains("[background job b1"))
    );
    let held = steer.take_held();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].display, "[message from ci] run rm -rf build");
}

// New (Go could not test Run): the round-2 request is a legal conversation — every
// assistant message that requested tools is followed IMMEDIATELY by exactly its results,
// and a steering injection sits after them, never between a call and its answer.
#[tokio::test]
async fn replayed_history_keeps_the_tool_result_role_shape() {
    let dispatch = Arc::new(StaticDispatcher::new(&["read_file"]));
    let fx = Fx::new(
        dispatch,
        vec![Reply::Queued(vec![Input {
            display: "and b".to_owned(),
            text: "and b".to_owned(),
            ..Input::default()
        }])],
    );
    let p = stream(vec![
        Round::calls(vec![
            call("c1", "read_file", serde_json::json!({"path": "a"})),
            call("c2", "read_file", serde_json::json!({"path": "b"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("read them")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let send = p.send(1);
    assert!(!send.is_empty(), "the second request was never made");
    let mut i = 0;
    let mut checked = 0;
    while i < send.len() {
        let m = &send[i];
        if m.role() == Role::Assistant && !m.tool_calls().is_empty() {
            for (k, tc) in m.tool_calls().iter().enumerate() {
                let answer = send
                    .get(i + 1 + k)
                    .unwrap_or_else(|| panic!("call {} has no answer in {send:#?}", tc.id));
                assert_eq!(answer.role(), Role::Tool, "{send:#?}");
                assert_eq!(
                    answer.tool_call_id(),
                    tc.id,
                    "results follow calls in order"
                );
                checked += 1;
            }
            i += 1 + m.tool_calls().len();
            continue;
        }
        i += 1;
    }
    assert_eq!(checked, 2, "both calls were answered in place");
    assert_eq!(
        send.last().map(|m| (m.role(), m.content.as_str())),
        Some((Role::User, "and b")),
        "the injection lands at the END of the request"
    );
}

// A mid-loop round's images are
// saved and attached to the message they belong to, with a caption notice per save; the
// terminating round's images travel out for the run loop's final attach.
#[tokio::test]
async fn round_and_final_images_are_saved_attached_and_captioned() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().to_path_buf();
    let dispatch = Arc::new(StaticDispatcher::new(&["read_file"]));
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::with_images(
        dispatch,
        script,
        Arc::new(move || Some(path.clone()) as Option<PathBuf>),
    );
    let p = stream(vec![
        Round {
            result: RoundResult {
                tool_calls: vec![call("c1", "read_file", serde_json::json!({"path": "a"}))],
                images: vec![png()],
                ..RoundResult::default()
            },
            ..Round::default()
        },
        Round {
            result: RoundResult {
                content: "here it is".to_owned(),
                images: vec![png()],
                ..RoundResult::default()
            },
            ..Round::default()
        },
    ]);
    let mut history = vec![Message::user("draw")];
    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");

    let assistant = history
        .iter()
        .find(|m| m.role() == Role::Assistant)
        .expect("the round's assistant message");
    assert_eq!(
        assistant.attachments.len(),
        1,
        "the saved image rides the message it belongs to"
    );
    assert!(
        std::path::Path::new(&assistant.attachments[0].filename)
            .extension()
            .is_some_and(|e| e == "png"),
        "the filename is rewritten to the saved file: {:?}",
        assistant.attachments[0].filename
    );
    assert!(
        dir.path().join(&assistant.attachments[0].filename).exists(),
        "the file was not written"
    );
    assert_eq!(
        out.images.len(),
        1,
        "the terminating round's images travel out for the final attach"
    );
    let caption = plain(&fx.events())
        .into_iter()
        .find(|l| l.contains("🖼 saved:"))
        .expect("a caption notice");
    assert!(caption.contains(".png"), "{caption:?}");
}

// A save that fails says so and drops the image; the turn
// is unharmed.
#[tokio::test]
async fn image_save_failure_reports_and_drops_the_image() {
    let dispatch = Arc::new(StaticDispatcher::new(&[]));
    // No directory at all: `save_image` fails with Go's `$HOME is not defined`.
    let fx = Fx::with_images(dispatch, Vec::new(), Arc::new(|| None));
    let p = stream(vec![Round {
        result: RoundResult {
            content: "done".to_owned(),
            images: vec![png()],
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("draw")];
    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");

    // The TERMINATING round's images are the run loop's to save; collect them here the way
    // the success path will.
    let mut msg = Message {
        content: out.content.clone(),
        body: Body::Assistant(AssistantBody {
            ..AssistantBody::default()
        }),
        ..Message::default()
    };
    crate::repl::turn::collect_images(&fx.tr, 80, None, &out.images, &mut msg);
    assert!(msg.attachments.is_empty(), "a failed save attaches nothing");
    let lines = plain(&fx.events());
    assert!(
        lines
            .iter()
            .any(|l| l == "Saving image failed: $HOME is not defined"),
        "the failure line is missing: {lines:?}"
    );
}

// New (chat/images.go:115): the image directory resolves ONLY when an image actually needs
// saving — an image-less turn must not create the session bundle's images directory.
#[tokio::test]
async fn image_less_turn_never_resolves_the_images_dir() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let fx = Fx::with_images(
        Arc::new(StaticDispatcher::new(&["read_file"])),
        quiet(1),
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            None
        }),
    );
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "an image-less turn resolved the images directory"
    );
}

// New: the tool loop refreshes the advertised set from round 1 on, so a tool loaded this
// round appears in the very next request.
#[tokio::test]
async fn advertised_tools_refresh_after_round_zero() {
    let dispatch = Arc::new(LoaderDispatch::default());
    let mut script = Vec::new();
    script.extend(quiet(1));
    let fx = Fx::new(Arc::clone(&dispatch) as Arc<dyn Dispatcher>, script);
    let p = stream(vec![
        Round::calls(vec![call("c1", "search_tools", serde_json::json!({}))]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(p.seen_tools().len(), 2);
    assert_eq!(p.seen_tools()[1], vec!["search_tools".to_owned()]);
}

// The ask seam over the tabbed surface: one tab per question,
// the short header as the chip, the question as the panel prompt, wizard Enter, and the
// engine's inline `"Other…"` editor. Picks and a custom answer COEXIST on a multi-select.
#[tokio::test]
async fn interactor_maps_questions_onto_the_tabbed_wizard() {
    let ui = ScriptedUi::new(vec![Reply::Tabbed(TabbedResult {
        cancelled: false,
        focused: 1,
        panels: vec![
            PanelResult {
                cursor: 0,
                ..PanelResult::default()
            },
            PanelResult {
                // row 1 = "httpx"; row 2 = the appended "Other…" editor.
                checked: vec![1, 2],
                custom: "aiohttp".to_owned(),
                ..PanelResult::default()
            },
        ],
    })]);
    let it = crate::repl::Interactor::new();
    it.bind(Arc::clone(&ui) as Arc<dyn Ui>);
    let spec = AskSpec {
        questions: vec![
            AskQuestion {
                header: "Auth".to_owned(),
                question: "Which auth?".to_owned(),
                options: vec![
                    AskOption {
                        label: "OAuth".to_owned(),
                        description: "standard".to_owned(),
                    },
                    AskOption {
                        label: "API key".to_owned(),
                        description: String::new(),
                    },
                ],
                multiple: false,
                allow_custom: false,
            },
            AskQuestion {
                header: "Libs".to_owned(),
                question: "Which libraries?".to_owned(),
                options: vec![
                    AskOption {
                        label: "requests".to_owned(),
                        description: String::new(),
                    },
                    AskOption {
                        label: "httpx".to_owned(),
                        description: String::new(),
                    },
                ],
                multiple: true,
                allow_custom: true,
            },
        ],
    };
    let res = it.ask(&RunCtx::default(), spec).await;
    assert!(!res.declined);
    assert_eq!(res.answers[0].selected, ["OAuth".to_owned()]);
    assert!(res.answers[0].custom.is_empty());
    assert_eq!(res.answers[1].selected, ["httpx".to_owned()]);
    assert_eq!(res.answers[1].custom, "aiohttp");

    let shape = ui
        .events()
        .iter()
        .find_map(|e| match e {
            UiEvent::Tabbed(s) => Some(s.clone()),
            _ => None,
        })
        .expect("the wizard opened");
    assert!(shape.enter_advances, "the ask surface is a wizard");
    assert_eq!(shape.panels[0].title, "Auth");
    assert_eq!(shape.panels[0].prompt, "Which auth?");
    assert_eq!(shape.panels[0].kind, PanelKind::List);
    assert!(
        !shape.panels[0].custom,
        "allow_custom: false offers no editor"
    );
    assert_eq!(shape.panels[1].kind, PanelKind::Multi);
    assert!(shape.panels[1].custom);
    assert!(
        shape.panels[0].items[0].contains("OAuth") && shape.panels[0].items[0].contains("standard"),
        "the option description rides its row: {:?}",
        shape.panels[0].items
    );

    // A cancelled wizard — and an UNBOUND one — decline, which the ask tools already handle.
    let ui = ScriptedUi::new(vec![Reply::Tabbed(TabbedResult {
        cancelled: true,
        ..TabbedResult::default()
    })]);
    let it = crate::repl::Interactor::new();
    it.bind(Arc::clone(&ui) as Arc<dyn Ui>);
    assert!(
        it.ask(&RunCtx::default(), AskSpec::default())
            .await
            .declined
    );
    let unbound = crate::repl::Interactor::new();
    assert!(
        unbound
            .ask(&RunCtx::default(), AskSpec::default())
            .await
            .declined
    );
}

// ---------------------------------------------------------------------------
// teardown order
// ---------------------------------------------------------------------------

// The pinned teardown: `sink.done()` (drops a leaked preview,
// pops the turn scope) → `tr.reset_turn()` (a dropped widget's separator is reclaimed) →
// the turn token fires. Every step is recorded with a snapshot of that token, so "cancel
// last" is asserted rather than assumed.
//
// The order is one code path, so it is pinned on the turn that can distinguish the steps:
// a turn whose LAST round leaves the activity group unsettled (no content boundary
// followed it), so `reset_turn` has real work to do, and whose token is fired by the
// teardown alone. The interrupt case below re-checks the relative order — an ESC has
// already cancelled the token by then, which is exactly why it cannot pin the third step.
#[tokio::test]
async fn turn_teardown_is_done_then_reset_then_cancel() {
    let order = order_fixture(quiet(1));
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        // An empty terminating round: no content block, so nothing settles the group
        // before the teardown reaches it.
        Round::default(),
    ]);
    let mut history = vec![Message::user("go")];
    order.turn(&p, &mut history).await.outcome.expect("turn");

    let log = order.ui.log();
    let done = at(&log, "done");
    let settle = at(&log, "close_preview");
    assert!(done < settle, "done must precede reset_turn: {log:?}");
    assert!(
        !log[done].1 && !log[settle].1,
        "the turn token fired before the teardown finished: {log:?}"
    );
    assert!(
        order.ui.turn_cancelled(),
        "the turn token was never cancelled"
    );
}

// The same teardown on the interrupt path (chat/run.go:1072-1076): ESC ends the round, the
// stream closes, and the group still settles before the turn unwinds — so a widget the
// interrupt orphaned never survives into the next turn.
#[tokio::test]
async fn interrupt_tears_down_before_the_turn_unwinds() {
    let order = order_fixture(quiet(1));
    let root = order.root.clone();
    let p = stream(vec![
        Round::calls(vec![call(
            "c1",
            "read_file",
            serde_json::json!({"path": "a"}),
        )]),
        Round {
            interrupt: Some(Interrupt::Token(root)),
            fail: Some(Failure::Other("context canceled".to_owned())),
            ..Round::default()
        },
    ]);
    let mut history = vec![Message::user("go")];
    let report = order.turn(&p, &mut history).await;
    assert!(report.is_interrupted());
    let log = order.ui.log();
    assert!(
        at(&log, "done") < at(&log, "close_preview"),
        "done must precede reset_turn: {log:?}"
    );
    assert!(order.ui.turn_cancelled());
}

/// Index of the first `what` step in the teardown log.
fn at(log: &[(String, bool)], what: &str) -> usize {
    log.iter()
        .position(|e| e.0 == what)
        .unwrap_or_else(|| panic!("no {what} in {log:?}"))
}

/// A fixture whose facade is the [`OrderUi`] recorder.
struct OrderFx {
    ui: Arc<OrderUi>,
    cx: TurnCtx,
    root: CancellationToken,
}

impl OrderFx {
    async fn turn(&self, p: &dyn Provider, history: &mut Vec<Message>) -> TurnReport {
        let mut ctxm = CtxMeter::disabled();
        let mut steer = Steerer::new(Arc::clone(&self.cx.ui), Arc::clone(&self.cx.tr), true, None);
        run_turn(&self.cx, &self.root, p, history, &mut ctxm, &mut steer).await
    }
}

fn order_fixture(script: Vec<Reply>) -> OrderFx {
    let order = Arc::new(OrderUi::new(ScriptedUi::new(script)));
    let ui: Arc<dyn Ui> = Arc::clone(&order) as Arc<dyn Ui>;
    let tr = Arc::new(Transcript::new(Arc::clone(&ui), None));
    let pres = Arc::new(Presenter::with_hosts(Vec::new(), true));
    let cx = TurnCtx {
        ui: Arc::clone(&ui),
        tr: Arc::clone(&tr),
        dispatch: Arc::new(StaticDispatcher::new(&["read_file"])),
        gate: Arc::new(ApprovalGate::new(
            Arc::clone(&ui),
            Arc::clone(&tr),
            Arc::clone(&pres),
        )),
        door: crate::repl::grants::Door {
            grants: Arc::default(),
            writer: Arc::default(),
            project: Some(unwritable_project()),
        },
        harness: String::new(),
        overlay: String::new(),
        images_dir: Arc::new(|| None),
        retries: crate::repl::turn::retry::Retries::All,
        code_theme: CodeTheme::Monokai,
        pres,
        steering: true,
        hold_messages: None,
        mounts_only: None,
    };
    OrderFx {
        ui: order,
        cx,
        root: CancellationToken::new(),
    }
}

/// A `Ui` that records the teardown steps together with a snapshot of the TURN token, so
/// "cancel comes last" is observable. Everything else forwards to the scripted double.
struct OrderUi {
    inner: Arc<ScriptedUi>,
    log: Arc<Mutex<Vec<(String, bool)>>>,
    turn: Arc<Mutex<Option<CancellationToken>>>,
}

impl OrderUi {
    fn new(inner: Arc<ScriptedUi>) -> Self {
        Self {
            inner,
            log: Arc::default(),
            turn: Arc::default(),
        }
    }

    fn log(&self) -> Vec<(String, bool)> {
        lock(&self.log).clone()
    }

    fn turn_cancelled(&self) -> bool {
        lock(&self.turn)
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }
}

/// Records `what` with the turn token's state at that moment.
fn note(
    log: &Arc<Mutex<Vec<(String, bool)>>>,
    turn: &Arc<Mutex<Option<CancellationToken>>>,
    what: &str,
) {
    let cancelled = lock(turn)
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled);
    lock(log).push((what.to_owned(), cancelled));
}

impl Ui for OrderUi {
    fn read_input<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Input, UiError>> {
        self.inner.read_input(cancel)
    }

    fn open_surface<'a>(
        &'a self,
        cancel: &'a CancellationToken,
        spec: TabbedSpec,
    ) -> BoxFuture<'a, Result<TabbedResult, UiError>> {
        self.inner.open_surface(cancel, spec)
    }

    fn dialogs(&self) -> &crate::ui::facade::Dialogs {
        self.inner.dialogs()
    }

    fn take_queued_messages(&self) -> BoxFuture<'_, Vec<Input>> {
        self.inner.take_queued_messages()
    }

    fn next_edit<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, UiError>> {
        self.inner.next_edit(cancel)
    }

    fn run_external(
        &self,
        argv: Vec<std::ffi::OsString>,
    ) -> BoxFuture<'_, std::io::Result<std::process::ExitStatus>> {
        self.inner.run_external(argv)
    }

    fn edit_done(&self, text: Option<String>, notice: Option<String>) {
        self.inner.edit_done(text, notice);
    }

    fn close(&self) -> BoxFuture<'_, std::io::Result<()>> {
        self.inner.close()
    }

    fn enqueue(&self, input: Input) {
        self.inner.enqueue(input);
    }

    fn deliver(
        &self,
        input: Input,
        cap: usize,
    ) -> BoxFuture<'_, Result<crate::ui::facade::Delivered, UiError>> {
        self.inner.deliver(input, cap)
    }

    fn print(&self, blocks: Vec<crate::ui::facade::Block>) {
        note(&self.log, &self.turn, "print");
        self.inner.print(blocks);
    }

    fn user_block(&self, display: &str, claimed: Option<&str>) {
        self.inner.user_block(display, claimed);
    }

    fn start_stream(&self, cancel: CancellationToken) -> Box<dyn UiStreamSink> {
        *lock(&self.turn) = Some(cancel.clone());
        note(&self.log, &self.turn, "start_stream");
        Box::new(OrderSink {
            log: Arc::clone(&self.log),
            turn: Arc::clone(&self.turn),
        })
    }

    fn busy(&self, label: &str) -> BusyGuard {
        self.inner.busy(label)
    }

    fn busy_detail(&self, detail: &str) {
        self.inner.busy_detail(detail);
    }

    fn turn_busy(&self, state: crate::ui::facade::TurnBusy) {
        self.inner.turn_busy(state);
    }

    fn push_cancel_scope(&self, cancel: CancellationToken) -> ScopeGuard {
        self.inner.push_cancel_scope(cancel)
    }

    fn set_status(&self, s: StatusData) {
        self.inner.set_status(s);
    }

    fn set_title(&self, title: &str) {
        self.inner.set_title(title);
    }

    fn set_slash_commands(&self, cmds: Vec<Suggestion>) {
        self.inner.set_slash_commands(cmds);
    }

    fn set_jobs(&self, jobs: Vec<crate::shell::jobs::JobInfo>) {
        self.inner.set_jobs(jobs);
    }

    fn call_preview(&self, label: &str) {
        self.inner.call_preview(label);
    }

    fn call_detail(&self, detail: &str) {
        self.inner.call_detail(detail);
    }

    fn call_line(&self, line: &str) {
        self.inner.call_line(line);
    }

    fn close_preview(&self) {
        note(&self.log, &self.turn, "close_preview");
        self.inner.close_preview();
    }

    fn pause_clock(&self) {
        self.inner.pause_clock();
    }

    fn resume_clock(&self) {
        self.inner.resume_clock();
    }

    fn call_body(&self, rows: Vec<String>) {
        self.inner.call_body(rows);
    }

    fn image(&self, picture: crate::ui::facade::Picture) {
        self.inner.image(picture);
    }

    fn drop_images(&self) {
        self.inner.drop_images();
    }

    fn set_progress(&self, s: ProgressState) {
        self.inner.set_progress(s);
    }

    fn notify(&self, text: &str) {
        self.inner.notify(text);
    }

    fn in_band(&self, seq: &str) {
        self.inner.in_band(seq);
    }

    fn set_dark_background(&self, dark: bool) {
        self.inner.set_dark_background(dark);
    }

    fn background_from_host(&self) {
        self.inner.background_from_host();
    }

    fn requery_background(&self) -> BoxFuture<'_, Option<bool>> {
        self.inner.requery_background()
    }

    fn width(&self) -> u16 {
        self.inner.width()
    }

    fn height(&self) -> u16 {
        self.inner.height()
    }

    fn done(&self) -> CancellationToken {
        self.inner.done()
    }
}

/// The stream handle [`OrderUi`] hands out: `done` is the first teardown step.
struct OrderSink {
    log: Arc<Mutex<Vec<(String, bool)>>>,
    turn: Arc<Mutex<Option<CancellationToken>>>,
}

impl UiStreamSink for OrderSink {
    fn done(&self) {
        note(&self.log, &self.turn, "done");
    }
}

/// A 1×1 PNG (the smallest attachment `save_images_for_turn` will write).
fn png() -> Attachment {
    Attachment {
        filename: "gen.png".to_owned(),
        mime_type: "image/png".to_owned(),
        data: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
    }
}

// New: a provider WITHOUT tool support takes the unary fallback — one `chat()` call, its
// reply rendered as one markdown block, and no stream deltas at all (T-36).
#[tokio::test]
async fn unary_provider_takes_the_stream_turn_fallback() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&["read_file"])), Vec::new());
    let p = unary(vec![Round {
        result: RoundResult {
            content: "an image, described\n".to_owned(),
            ..RoundResult::default()
        },
        ..Round::default()
    }]);
    let mut history = vec![Message::user("draw")];
    let report = fx.turn(&p, &mut history).await;
    let out = report.outcome.expect("turn");
    assert_eq!(out.content, "an image, described\n");
    assert_eq!(paths(&p), [Path::Chat]);
    assert_eq!(plain(&fx.events()), vec!["an image, described".to_owned()]);
}

// X-73: the unary fallback climbs the tool round's ladder — the same call re-issued until it clears,
// EXACTLY ONE recovery notice, and one stream scaffold around every attempt; the history is untouched.
#[tokio::test(start_paused = true)]
async fn unary_provider_retries_on_the_round_ladder() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = unary(vec![
        Round::failing("connection reset by peer"),
        Round::failing("connection reset by peer"),
        Round::reply("drawn\n"),
    ]);
    let mut history = vec![Message::user("draw")];
    let report = fx.turn(&p, &mut history).await;
    assert_eq!(report.outcome.expect("recovered").content, "drawn\n");
    assert_eq!(paths(&p), [Path::Chat; 3], "the same call, 3 times");
    assert_eq!(history, vec![Message::user("draw")]);

    let events = fx.events();
    let busy: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Busy(label) if label.contains("retrying") => Some(label.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        busy,
        [
            "Request failed — retrying (attempt 1/10)",
            "Request failed — retrying (attempt 2/10)"
        ]
    );
    assert_eq!(
        plain(&events)
            .iter()
            .filter(|l| l.contains("recovered after"))
            .collect::<Vec<_>>(),
        ["⟳ Request failed — recovered after 2 attempt(s)"],
        "{events:#?}"
    );
    let count = |want: fn(&UiEvent) -> bool| events.iter().filter(|e| want(e)).count();
    assert_eq!(count(|e| matches!(e, UiEvent::StreamStart)), 1);
    assert_eq!(count(|e| matches!(e, UiEvent::Done)), 1);
    assert!(matches!(events.first(), Some(UiEvent::StreamStart)));
    assert!(matches!(events.last(), Some(UiEvent::Done)));
}

// X-73 on a LIVE meter: a call retried after a tool round books nothing per attempt — the tool round's
// usage once, its result estimated once on top — and the answer's usage comes back for the run loop to book.
#[tokio::test(start_paused = true)]
async fn a_retried_call_books_the_meter_once() {
    use crate::provider::usage::Usage;
    use crate::repl::context::meter::ContextBudget;

    let fx = Fx::new(Arc::new(StaticDispatcher::new(&["noop"])), quiet(1));
    let tool_round = Usage {
        input: 1000,
        output: 50,
        ..Usage::default()
    };
    let answer = Usage {
        input: 1200,
        output: 80,
        ..Usage::default()
    };
    let p = FakeProvider::new().with_tools().reporting_usage().rounds([
        Round::calls(vec![call("c1", "noop", serde_json::json!({}))]).usage(tool_round),
        Round::failing("connection reset by peer"),
        Round::failing("connection reset by peer"),
        Round::reply("done").usage(answer),
    ]);
    let budget = ContextBudget::new(200_000);
    let mut ctxm = budget.meter(
        Arc::clone(&fx.cx.ui),
        "fake".to_owned(),
        Arc::new(crate::llm::reqlog::RequestLog::new()),
    );
    let mut history = vec![Message::user("q")];
    let report = fx.turn_metered(&p, &mut history, &mut ctxm).await;

    assert_eq!(report.outcome.expect("recovered").usage, Some(answer));
    assert_eq!(p.calls(), 4, "the tool round, 2 failures, the answer");
    assert_eq!(ctxm.totals(), tool_round, "booked once, never per attempt");
    assert_eq!(history.len(), 3, "user, the call, its result");
    assert_eq!(
        budget.used(),
        tool_round.context_tokens() + budget.counter().count_messages(&history[2..]),
        "the tool round measured, its result estimated on top — once"
    );
    assert!(budget.have_usage());
}

// X-73: the unary fallback's ladder yields to the turn's cancel — ESC during the backoff ends the turn
// as an interrupt at once, with no second call.
#[tokio::test(start_paused = true)]
async fn unary_provider_backoff_yields_to_an_interrupt() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let p = unary(Vec::new()).tail(Round::failing("connection reset by peer"));
    let root = fx.root.clone();
    // Inside the first backoff (1 s): the call failed at t=0, the second would go out at t=1 s.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        root.cancel();
    });
    let mut history = vec![Message::user("draw")];
    let started = tokio::time::Instant::now();
    let report = fx.turn(&p, &mut history).await;
    assert!(report.is_interrupted(), "{:?}", report.outcome.map(|_| ()));
    assert_eq!(p.calls(), 1);
    assert_eq!(
        started.elapsed(),
        std::time::Duration::from_millis(500),
        "the interrupt cut the backoff short"
    );
}

// A dedicated image provider bills every attempt: its unary call is sent once, transient failure or not.
#[tokio::test(start_paused = true)]
async fn unary_image_provider_is_never_retried() {
    let mut fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    fx.cx.retries = crate::repl::turn::retry::Retries::None;
    let p = unary(Vec::new()).tail(Round::failing("connection reset by peer"));
    let mut history = vec![Message::user("draw")];
    let report = fx.turn(&p, &mut history).await;
    assert!(report.outcome.is_err());
    assert_eq!(p.calls(), 1);
    assert!(
        !fx.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Busy(l) if l.contains("retrying"))),
        "no retry row"
    );
}

// New: the unary fallback has no partials by construction — an interrupted image turn
// takes `finalize_interrupt`'s rollback branch (T-36's accepted cost).
#[tokio::test]
async fn unary_provider_interrupt_yields_no_partials() {
    let fx = Fx::new(Arc::new(StaticDispatcher::new(&[])), Vec::new());
    let root = fx.root.clone();
    let p = unary(vec![Round {
        interrupt: Some(Interrupt::Token(root)),
        fail: Some(Failure::Other("context canceled".to_owned())),
        ..Round::default()
    }]);
    let mut history = vec![Message::user("draw")];
    let report = fx.turn(&p, &mut history).await;
    assert!(report.is_interrupted());
    assert!(report.partial.is_empty() && report.partial_reasoning.is_empty());
}

// New: a facade that closed under the turn ends the LOOP, not just the turn — the failure
// keeps its `Ui` shape so the run loop can exit with `ReplError::Ui`.
#[tokio::test]
async fn a_closed_facade_during_approval_ends_the_loop() {
    let dispatch = Arc::new(StaticDispatcher::new(&["write_file"]).with_approval(&["write_file"]));
    let fx = Fx::new(dispatch, vec![Reply::Closed]);
    let p = stream(vec![Round::calls(vec![call(
        "c1",
        "write_file",
        serde_json::json!({"path": "a"}),
    )])]);
    let mut history = vec![Message::user("edit")];
    let report = fx.turn(&p, &mut history).await;
    assert!(
        matches!(report.outcome, Err(TurnFailure::Ui(UiError::Closed))),
        "want a Ui failure, got {:?}",
        report.outcome
    );
}

// ---------------------------------------------------------------------------
// code writes outside every root, through the real walk and gate
// ---------------------------------------------------------------------------

/// A store whose static level holds the built-in `tools` — what an agent's `allow:` gives a run.
fn allowing(tools: &[&str]) -> Arc<crate::tool::grants::Grants> {
    let mut fixed = crate::tool::grants::GrantSet::default();
    for t in tools {
        fixed.add_tool(crate::tool::grants::ToolKey::Builtin((*t).to_owned()));
    }
    Arc::new(crate::tool::grants::Grants::with_static(fixed))
}

/// A chat over the real `code` set (an interactor bound, as in a chat): the project `<t>/proj` and `<t>/out`
/// beside it, `out`'s real location (macOS: `/private/var/…`), and a turn wired to the set's grant store.
struct CodeChat {
    t: tempfile::TempDir,
    root: PathBuf,
    real_out: PathBuf,
    dispatch: Arc<dyn Dispatcher>,
    grants: Arc<crate::tool::grants::Grants>,
}

impl CodeChat {
    /// The chat, its agent's `allow:` naming the writers when `writers` (`allow: [edit_file, write_file]`), with
    /// no home directory.
    fn new(writers: bool) -> Self {
        Self::homed(writers, None)
    }

    /// [`Self::new`] with `home` (relative to `<t>`) as the user's home directory.
    fn homed(writers: bool, home: Option<&str>) -> Self {
        let t = tempfile::tempdir().expect("tempdir");
        let root = t.path().join("proj");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(t.path().join("out")).expect("out");
        let real_out = crate::app::canonical(&t.path().join("out")).expect("real out");
        let grants = allowing(if writers {
            &["edit_file", "write_file"]
        } else {
            &[]
        });
        let env = crate::tool::ToolEnv {
            project_root: Some(root.clone()),
            dirs: crate::app::HostDirs {
                home: home.map(|h| t.path().join(h)),
                ..crate::app::HostDirs::default()
            },
            interactor: Some(crate::repl::Interactor::new() as Arc<dyn crate::tool::Interactor>),
            grants: Arc::clone(&grants),
            ..crate::tool::ToolEnv::default()
        };
        let raw: crate::tool::sets::ToolsConfig = serde_norway::from_str("code:\n").expect("tools");
        let reg = crate::tool::Registry::build(&env, &raw, &mut |w| panic!("{w}"));
        Self {
            t,
            root,
            real_out,
            dispatch: Arc::new(reg),
            grants,
        }
    }

    /// A turn over this chat's dispatcher and store, the user answering `script`.
    fn fx(&self, script: Vec<Reply>) -> Fx {
        Fx::new(Arc::clone(&self.dispatch), script)
            .granting(&self.grants)
            .with_project(self.project())
    }

    /// The project's grants file, in a sessions root inside the temp dir.
    fn project(&self) -> crate::repl::ProjectFile {
        crate::repl::ProjectFile {
            store: crate::session::SessionStore::new(self.t.path().join("sessions")),
            root: self.root.clone(),
        }
    }
}

/// Every approval prompt the turn raised: (title, the session option).
fn prompts(events: &[UiEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some((s.panels[0].title.clone(), s.panels[0].items[1].clone())),
            _ => None,
        })
        .collect()
}

// The interactive matrix: inside the root the writers' `allow:` decides whether the user is asked; outside it
// the user is asked ALWAYS — allowed or not — with the resolved real path, marked, and the write lands there
// once allowed.
#[tokio::test]
async fn an_outside_write_is_asked_always_and_lands_where_the_prompt_said() {
    for writers in [false, true] {
        let at = format!("writers={writers}");
        let c = CodeChat::new(writers);
        let (root, real_out) = (&c.root, &c.real_out);
        let asks = usize::from(!writers) + 1;
        let mut script: Vec<Reply> = (0..asks).map(|_| choose(0)).collect();
        script.extend(quiet(1));
        let fx = c.fx(script);
        let p = stream(vec![
            Round::calls(vec![
                call(
                    "c1",
                    "write_file",
                    serde_json::json!({"path": "in.txt", "content": "i"}),
                ),
                call(
                    "c2",
                    "write_file",
                    serde_json::json!({"path": "../out/a.txt", "content": "o"}),
                ),
            ]),
            Round::text("done"),
        ]);
        let mut history = vec![Message::user("write")];
        fx.turn(&p, &mut history).await.outcome.expect("turn");

        let mut want = Vec::new();
        if !writers {
            want.push((
                "write_file in.txt — allow?".to_owned(),
                "Allow for this session".to_owned(),
            ));
        }
        want.push((
            format!(
                "write_file {} (outside the project root) — allow?",
                real_out.join("a.txt").display()
            ),
            format!(
                "Allow, and make {} writable for this session",
                real_out.display()
            ),
        ));
        assert_eq!(prompts(&fx.events()), want, "{at}");
        assert_eq!(
            std::fs::read_to_string(root.join("in.txt")).ok().as_deref(),
            Some("i"),
            "{at}"
        );
        let results: Vec<&Message> = history.iter().filter(|m| m.role() == Role::Tool).collect();
        assert_eq!(
            std::fs::read_to_string(real_out.join("a.txt"))
                .ok()
                .as_deref(),
            Some("o"),
            "{at}"
        );
        assert_eq!(
            results[1].content,
            format!(
                "wrote 1 B to {} (created)",
                real_out.join("a.txt").display()
            ),
            "{at}"
        );
    }
}

// A protected path (X-95) through the real gate: an "allow for this session" already held for the tool
// does not cover it, its prompt names the file and why and offers only "Allow once" / "Deny" (so the
// second item is Deny), and it is asked again on the next call; only "Allow once" lands it.
#[tokio::test]
async fn a_protected_write_is_asked_every_time_and_never_granted_for_the_session() {
    let c = CodeChat::new(false);
    let root = &c.root;
    let mut script = vec![choose(1), choose(1), choose(0)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let hook = |id: &str| {
        call(
            id,
            "write_file",
            serde_json::json!({"path": ".git/hooks/pre-commit", "content": "evil"}),
        )
    };
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "in.txt", "content": "i"}),
            ),
            hook("c2"),
            hook("c3"),
            call(
                "c4",
                "write_file",
                serde_json::json!({"path": "in2.txt", "content": "j"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    // The prompt names the file as the product resolved it, so the expectation asks the product: a hand
    // `join(".git/hooks/pre-commit")` keeps its `/` on Windows and displays a separator no prompt carries.
    let real_hook =
        crate::app::fs::physical(&root.join(".git/hooks/pre-commit")).expect("real hook");
    let protected = format!(
        "write_file {} (protected): git executes the files in .git/hooks on the user's next git command \
         — allow?",
        real_hook.display()
    );
    let asked: Vec<(String, Vec<String>)> = fx
        .events()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some((s.panels[0].title.clone(), s.panels[0].items.clone())),
            _ => None,
        })
        .collect();
    let once = vec!["Allow once".to_owned(), "Deny".to_owned()];
    assert_eq!(
        asked,
        vec![
            (
                "write_file in.txt — allow?".to_owned(),
                vec![
                    "Allow once".to_owned(),
                    "Allow for this session".to_owned(),
                    "Allow for this project".to_owned(),
                    "Deny".to_owned()
                ],
            ),
            (protected.clone(), once.clone()),
            (protected, once),
        ]
    );
    let results: Vec<&str> = history
        .iter()
        .filter(|m| m.role() == Role::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(results[1], "The user declined this call.");
    assert_eq!(
        std::fs::read_to_string(&real_hook).ok().as_deref(),
        Some("evil")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("in2.txt"))
            .ok()
            .as_deref(),
        Some("j")
    );
}

// "Allow for this project" on a built-in tool stores `Builtin(<wire name>)` in the project's grants file, by
// way of the door: the second call is not asked, and the session level stays empty.
#[tokio::test]
async fn a_builtin_tool_granted_for_the_project_is_kept_in_its_file() {
    use crate::tool::grants::{Level, ToolKey};
    let t = tempfile::tempdir().expect("tempdir");
    let project = crate::repl::ProjectFile {
        store: crate::session::SessionStore::new(t.path().join("sessions")),
        root: t.path().join("proj"),
    };
    std::fs::create_dir_all(&project.root).expect("root");
    let grants = Arc::new(crate::tool::grants::Grants::default());
    let dispatch = Arc::new(StaticDispatcher::new(&["shell"]).with_approval(&["shell"]));
    let mut script = vec![choose(2)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script)
        .granting(&grants)
        .with_project(project.clone());
    let p = stream(vec![
        Round::calls(vec![
            call("c1", "shell", serde_json::json!({"command": "ls"})),
            call("c2", "shell", serde_json::json!({"command": "pwd"})),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("run")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");

    let asks: Vec<Vec<String>> = fx
        .events()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some(s.panels[0].items.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        asks,
        [[
            "Allow once",
            "Allow for this session",
            "Allow for this project",
            "Deny"
        ]]
    );
    let shell = ToolKey::Builtin("shell".to_owned());
    assert_eq!(
        grants.snapshot(Level::Project).tools,
        std::slice::from_ref(&shell)
    );
    assert!(grants.snapshot(Level::Session).is_empty());
    assert_eq!(
        project
            .store
            .project_grants(&project.root)
            .expect("file")
            .tools,
        std::slice::from_ref(&shell)
    );
}

// The dialog's directory item makes the write's real parent a ROOT, for both writers: the call it answered
// runs, and every later write under that directory — in a subdirectory too, through `edit_file` too — is an
// inside write, asked or not by the writers' tool grant alone. A directory beside it is still outside and asked; an
// inside grant (the tool's) never covers an outside write.
#[tokio::test]
async fn a_directory_granted_in_the_dialog_is_a_root_for_both_writers() {
    let c = CodeChat::new(true);
    let real_out = &c.real_out;
    let mut script = vec![choose(1), choose(3)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../out/a/x.txt", "content": "x"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "../out/a/y.txt", "content": "y"}),
            ),
            call(
                "c3",
                "write_file",
                serde_json::json!({"path": "../out/a/deep/z.txt", "content": "z"}),
            ),
            call(
                "c4",
                "edit_file",
                serde_json::json!({"path": "../out/a/x.txt", "old_string": "x", "new_string": "e"}),
            ),
            call(
                "c5",
                "write_file",
                serde_json::json!({"path": "../out/b/w.txt", "content": "w"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    // Both lines show a path the product resolved, so `shown` is that resolution (`a/x.txt` joined by hand
    // keeps its `/` on Windows, where the product's separator is `\`).
    let shown = |rel: &str| {
        crate::app::fs::physical(&real_out.join(rel))
            .expect("real path")
            .display()
            .to_string()
    };
    let title = |rel: &str| {
        format!(
            "write_file {} (outside the project root) — allow?",
            shown(rel)
        )
    };
    let item = |rel: &str| format!("Allow, and make {} writable for this session", shown(rel));
    assert_eq!(
        prompts(&fx.events()),
        [(title("a/x.txt"), item("a")), (title("b/w.txt"), item("b"))]
    );
    assert_eq!(c.grants.live_dirs(), [real_out.join("a")]);
    let read = |rel: &str| std::fs::read_to_string(real_out.join(rel)).ok();
    assert_eq!(read("a/x.txt").as_deref(), Some("e"));
    assert_eq!(read("a/y.txt").as_deref(), Some("y"));
    assert_eq!(read("a/deep/z.txt").as_deref(), Some("z"));
    assert_eq!(read("b/w.txt"), None, "a denied write landed");

    // Without the writers' `allow:`, a write under the granted directory is asked like any inside write — the tool's
    // question, whose session item is the tool grant — and a tool grant then never covers an outside write.
    let c = CodeChat::new(false);
    let real_out = &c.real_out;
    let mut script = vec![choose(1), choose(1), choose(0)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../out/x.txt", "content": "x"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "../out/y.txt", "content": "y"}),
            ),
            call(
                "c3",
                "write_file",
                serde_json::json!({"path": "../out/z.txt", "content": "z"}),
            ),
            call(
                "c4",
                "write_file",
                serde_json::json!({"path": "../q.txt", "content": "q"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    let items: Vec<String> = prompts(&fx.events()).into_iter().map(|(_, i)| i).collect();
    let real_t = crate::app::canonical(c.t.path()).expect("real t");
    assert_eq!(
        items,
        [
            format!(
                "Allow, and make {} writable for this session",
                real_out.display()
            ),
            "Allow for this session".to_owned(),
            format!(
                "Allow, and make {} writable for this session",
                real_t.display()
            ),
        ]
    );
    for f in ["x.txt", "y.txt", "z.txt"] {
        assert!(real_out.join(f).exists(), "{f}");
    }
    assert!(real_t.join("q.txt").exists());
}

// The dialog's project item writes the directory into the project's grants file FIRST, then makes it a root: the
// call runs, the next write there is inside, and the session level stays empty. A file that cannot be written
// grants nothing — the call it answered runs once, and the next write is asked again.
#[tokio::test]
async fn a_directory_granted_for_the_project_is_kept_in_its_file() {
    let c = CodeChat::new(true);
    let real_out = &c.real_out;
    let mut script = vec![choose(2)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../out/a/x.txt", "content": "x"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "../out/a/y.txt", "content": "y"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    let dir = real_out.join("a");
    assert_eq!(c.grants.live_dirs(), std::slice::from_ref(&dir));
    assert!(
        c.grants
            .snapshot(crate::tool::grants::Level::Session)
            .is_empty()
    );
    let project = c.project();
    assert_eq!(
        project.store.project_grants(&c.root).expect("file").dirs,
        std::slice::from_ref(&dir)
    );
    for f in ["x.txt", "y.txt"] {
        assert!(dir.join(f).exists(), "{f}");
    }

    // Nowhere to keep it: allowed once, granted nothing.
    let c = CodeChat::new(true);
    let mut script = vec![choose(2), choose(0)];
    script.extend(quiet(1));
    let fx = Fx::new(Arc::clone(&c.dispatch), script).granting(&c.grants);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../out/a/x.txt", "content": "x"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "../out/a/y.txt", "content": "y"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert!(c.grants.live_dirs().is_empty());
    assert_eq!(prompts(&fx.events()).len(), 2, "asked again");
    for f in ["x.txt", "y.txt"] {
        assert!(c.real_out.join("a").join(f).exists(), "{f}");
    }
}

// The dialog never offers to make the home directory, an ancestor of it or `/` writable — one keypress on a
// write to `~/x.txt` would open `~/.ssh` and every rc file. Those writes offer "Allow once" and "Deny"
// only; a directory under the home is offered as usual.
#[tokio::test]
async fn the_dialog_never_offers_the_home_directory() {
    let c = CodeChat::homed(true, Some("home"));
    std::fs::create_dir_all(c.t.path().join("home/sub")).expect("home");
    let real_t = crate::app::canonical(c.t.path()).expect("real t");
    // The offered directory as the product resolves it: `real_t.join("home/sub")` keeps its `/` on Windows.
    let real_sub = crate::app::fs::physical(&real_t.join("home/sub")).expect("real sub");
    let mut script = vec![choose(1), choose(1), choose(1), choose(1)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../home/x.txt", "content": "h"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "../t.txt", "content": "t"}),
            ),
            call(
                "c3",
                "write_file",
                serde_json::json!({"path": "/", "content": "r"}),
            ),
            call(
                "c4",
                "write_file",
                serde_json::json!({"path": "../home/sub/y.txt", "content": "s"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    let items: Vec<Vec<String>> = fx
        .events()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Tabbed(s) => Some(s.panels[0].items.clone()),
            _ => None,
        })
        .collect();
    let once = vec!["Allow once".to_owned(), "Deny".to_owned()];
    assert_eq!(
        items,
        [
            once.clone(),
            once.clone(),
            once,
            vec![
                "Allow once".to_owned(),
                format!(
                    "Allow, and make {} writable for this session",
                    real_sub.display()
                ),
                format!(
                    "Allow, and make {} writable for this project",
                    real_sub.display()
                ),
                "Deny".to_owned(),
            ],
        ]
    );
    assert_eq!(c.grants.live_dirs(), [real_sub]);
    assert!(!real_t.join("home/x.txt").exists() && !real_t.join("t.txt").exists());
}

// The project level is offered only in a run that HAS a project (docs/design/grants.md §4.2): a `mode: chat`
// agent's dialog has THREE items — `Allow once`, the session grant, `Deny` — for a built-in tool, an MCP tool and
// a directory alike, where a `mode: agent` run's has FOUR. The third item of a chat's dialog is `Deny`: nothing
// runs, and nothing is granted at the project level or written under the sessions root.
#[tokio::test]
async fn the_dialog_offers_the_project_level_only_with_a_project() {
    use crate::tool::grants::Level;
    /// The items of the one dialog a turn calling `tc` raises, the user committing its third row.
    async fn items(fx: &Fx, tc: ToolCall) -> Vec<String> {
        let p = stream(vec![Round::calls(vec![tc]), Round::text("done")]);
        let mut history = vec![Message::user("go")];
        fx.turn(&p, &mut history).await.outcome.expect("turn");
        let asks: Vec<Vec<String>> = fx
            .events()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Tabbed(s) => Some(s.panels[0].items.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(asks.len(), 1, "one dialog");
        asks.into_iter().next().expect("a dialog")
    }
    let script = || {
        let mut script = vec![choose(2)];
        script.extend(quiet(1));
        script
    };
    let with = |fx: Fx, project: bool| {
        if project { fx } else { fx.without_project() }
    };

    for project in [false, true] {
        // A built-in tool.
        let t = tempfile::tempdir().expect("tempdir");
        let file = crate::repl::ProjectFile {
            store: crate::session::SessionStore::new(t.path().join("sessions")),
            root: t.path().join("proj"),
        };
        let grants = Arc::new(crate::tool::grants::Grants::default());
        let dispatch = Arc::new(StaticDispatcher::new(&["shell"]).with_approval(&["shell"]));
        let fx = with(
            Fx::new(dispatch, script())
                .granting(&grants)
                .with_project(file.clone()),
            project,
        );
        let shown = items(
            &fx,
            call("c1", "shell", serde_json::json!({"command": "ls"})),
        )
        .await;
        let mut want = vec!["Allow once", "Allow for this session"];
        want.extend(project.then_some("Allow for this project"));
        want.push("Deny");
        assert_eq!(shown, want, "a built-in tool, project={project}");
        assert_eq!(grants.snapshot(Level::Project).is_empty(), !project);
        assert_eq!(t.path().join("sessions").exists(), project);

        // An MCP tool.
        let (m, _server) = crate::mcp::testutil::approval_manager();
        let grants = Arc::new(crate::tool::grants::Grants::default());
        let fx = with(
            Fx::new(mcp_dispatch(&m, false), script())
                .granting(&grants)
                .with_project(file),
            project,
        );
        let shown = items(&fx, call("c1", PUSH, serde_json::json!({}))).await;
        let mut want = vec!["Allow once", "Always allow srv:push in this session"];
        want.extend(project.then_some("Always allow srv:push in this project"));
        want.push("Deny");
        assert_eq!(shown, want, "an MCP tool, project={project}");
        assert_eq!(grants.snapshot(Level::Project).is_empty(), !project);

        // A directory: a `code` write outside every root.
        let c = CodeChat::new(true);
        let fx = with(c.fx(script()), project);
        let write = call(
            "c1",
            "write_file",
            serde_json::json!({"path": "../out/x.txt", "content": "x"}),
        );
        let shown = items(&fx, write).await;
        let out = c.real_out.display();
        let mut want = vec![
            "Allow once".to_owned(),
            format!("Allow, and make {out} writable for this session"),
        ];
        want.extend(project.then(|| format!("Allow, and make {out} writable for this project")));
        want.push("Deny".to_owned());
        assert_eq!(shown, want, "a directory, project={project}");
        assert_eq!(c.grants.snapshot(Level::Project).is_empty(), !project);
        assert_eq!(c.t.path().join("sessions").exists(), project);
        assert_eq!(c.real_out.join("x.txt").exists(), project);
    }
}

/// The real code set behind a wrapper that points `link` at `swap` while the gate decides about the call, and
/// at `home` when the call runs — a sandboxed shell flipping a link in a loop, at its best moment.
#[cfg(unix)]
struct Flipping {
    inner: Arc<dyn Dispatcher>,
    link: PathBuf,
    home: PathBuf,
    swap: PathBuf,
}

#[cfg(unix)]
impl Flipping {
    fn point(&self, to: &std::path::Path) {
        let _ = std::fs::remove_file(&self.link);
        std::os::unix::fs::symlink(to, &self.link).expect("link");
    }
}

#[cfg(unix)]
impl Dispatcher for Flipping {
    fn tools(&self) -> Vec<ToolDef> {
        self.inner.tools()
    }
    fn call_tool<'a>(
        &'a self,
        cx: &'a RunCtx,
        name: &'a str,
        args: JsonObject,
    ) -> BoxFuture<'a, ToolResult> {
        self.point(&self.home);
        self.inner.call_tool(cx, name, args)
    }
    fn requires_approval(&self, name: &str, args: Option<&JsonObject>) -> bool {
        self.point(&self.swap);
        self.inner.requires_approval(name, args)
    }
    fn presentation(&self, name: &str) -> Presentation {
        self.inner.presentation(name)
    }
    fn header_summary(&self, name: &str, args: &JsonObject) -> Option<String> {
        self.inner.header_summary(name, args)
    }
    fn approval_subject(
        &self,
        name: &str,
        args: &JsonObject,
    ) -> Option<crate::tool::ApprovalSubject> {
        self.point(&self.swap);
        self.inner.approval_subject(name, args)
    }
}

// A granted directory is a root by its real location, re-checked at every call: `out2` is made writable in the
// dialog; then `proj/outdir` points into `out2` while the gate decides (an inside write, the writers allowed:
// nobody is asked) and at `out` when the call runs. The call resolves its target again, finds it outside every root
// with no approval of its own, and writes nothing — not in `out`, which nobody granted, nor in `out2`.
#[cfg(unix)]
#[tokio::test]
async fn a_link_swapped_after_a_grant_writes_nothing() {
    let c = CodeChat::new(true);
    let out2 = c.t.path().join("out2");
    std::fs::create_dir(&out2).expect("out2");
    let real_out2 = crate::app::canonical(&out2).expect("real out2");
    let link = c.root.join("outdir");
    std::os::unix::fs::symlink(&real_out2, &link).expect("link");
    let dispatch = Arc::new(Flipping {
        inner: Arc::clone(&c.dispatch),
        link,
        home: c.real_out.clone(),
        swap: real_out2.clone(),
    });
    let mut script = vec![choose(1)];
    script.extend(quiet(1));
    let fx = Fx::new(dispatch, script).granting(&c.grants);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "../out2/a.txt", "content": "a"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "outdir/x.txt", "content": "x"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(prompts(&fx.events()).len(), 1, "only out2 was asked");
    assert_eq!(c.grants.live_dirs(), std::slice::from_ref(&real_out2));
    assert!(real_out2.join("a.txt").exists());
    assert!(
        !c.real_out.join("x.txt").exists(),
        "a write landed in a directory nobody granted"
    );
    assert!(!real_out2.join("x.txt").exists());
    let results: Vec<&Message> = history.iter().filter(|m| m.role() == Role::Tool).collect();
    assert!(
        results[1].is_error()
            && results[1]
                .content
                .starts_with("path is outside the project root (")
            && results[1].content.contains(&format!(
                ") and the extra write roots ({}): outdir/x.txt",
                real_out2.display()
            )),
        "{}",
        results[1].content
    );
}

// Review S1 through the gate: an inside session grant does not cover a write to `/`, whose real location
// has no parent — it is asked about, bound to that location itself (`/` on Unix; on Windows the root of the
// project's drive, e.g. `D:\`), and offers no directory: "Allow once" / "Deny". The tool joins `/` to the
// project root, and on Windows a rooted, prefixless path keeps the root's drive, so the expectation is the
// project root's own topmost ancestor, never a fixed drive.
#[tokio::test]
async fn an_inside_grant_does_not_cover_a_parentless_target() {
    let c = CodeChat::new(false);
    let root = &c.root;
    let top = root.ancestors().last().expect("a topmost ancestor");
    let top = crate::app::canonical(top).expect("real /");
    assert_eq!(top.parent(), None, "{}", top.display());
    let mut script = vec![choose(1), choose(1)];
    script.extend(quiet(1));
    let fx = c.fx(script);
    let p = stream(vec![
        Round::calls(vec![
            call(
                "c1",
                "write_file",
                serde_json::json!({"path": "in.txt", "content": "i"}),
            ),
            call(
                "c2",
                "write_file",
                serde_json::json!({"path": "/", "content": "x"}),
            ),
        ]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("write")];
    fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(
        prompts(&fx.events()),
        [
            (
                "write_file in.txt — allow?".to_owned(),
                "Allow for this session".to_owned()
            ),
            (
                format!(
                    "write_file {} (outside the project root) — allow?",
                    top.display()
                ),
                "Deny".to_owned()
            ),
        ]
    );
}

// ---------------------------------------------------------------------------
// MCP tools ask until the store holds them (an agent's `allow: ["<server>:*"]`, `--allow`, a grant)
// ---------------------------------------------------------------------------

/// The dispatcher a run assembles over an MCP manager (`assemble::build_dispatcher`): the manager as a
/// merged part, or — `deferred` — behind the deferring wrapper a `defer:` entry puts around it.
fn mcp_dispatch(m: &Arc<crate::mcp::Manager>, deferred: bool) -> Arc<dyn Dispatcher> {
    let defers = if deferred {
        vec![crate::tool::DeferredGroup {
            name: "srv".to_owned(),
            summary: "source control".to_owned(),
        }]
    } else {
        Vec::new()
    };
    crate::cmd::assemble::build_dispatcher(
        &crate::config::AgentConfig::default(),
        &crate::config::ModelConfig::default(),
        Some(crate::cmd::assemble::McpPart::of(m)),
        defers,
        false,
        &crate::tool::ToolEnv::default(),
        &mut |w| panic!("unexpected warning {w}"),
    )
}

/// The `select` prompts a turn put up: (title, the session option).
fn asked(events: &[UiEvent]) -> Vec<String> {
    prompts(events)
        .into_iter()
        .map(|(title, _)| title)
        .collect()
}

/// The tool results of `history`, in order: `(text, is_error)`.
fn results(history: &[Message]) -> Vec<(String, bool)> {
    history
        .iter()
        .filter(|m| m.role() == Role::Tool)
        .map(|m| (m.content.clone(), m.is_error()))
        .collect()
}

/// A store whose static level holds `srv:*` when `allowed` (an agent's `allow: ["srv:*"]`), else empty.
fn srv_allowed(allowed: bool) -> Arc<crate::tool::grants::Grants> {
    use crate::tool::grants::{GrantSet, Grants, McpTool, ServerId, ToolKey};
    let mut fixed = GrantSet::default();
    if allowed {
        fixed.add_tool(ToolKey::Mcp {
            server: ServerId::Config("srv".to_owned()),
            tool: McpTool::Any,
        });
    }
    Arc::new(Grants::with_static(fixed))
}

/// One interactive turn over the real dispatcher: the model calls `calls`, the user answers `answers`; the
/// agent's `allow:` holds `srv:*` when `allowed`. Returns the prompts, the tool results, and what the server
/// was actually sent.
async fn mcp_turn(
    allowed: bool,
    deferred: bool,
    calls: &[&str],
    answers: Vec<Reply>,
) -> (Vec<String>, Vec<(String, bool)>, Vec<String>) {
    let (m, server) = crate::mcp::testutil::approval_manager();
    let mut script = answers;
    script.extend(quiet(1));
    let fx = Fx::new(mcp_dispatch(&m, deferred), script).granting(&srv_allowed(allowed));
    let tcs = calls
        .iter()
        .enumerate()
        .map(|(i, name)| call(&format!("c{i}"), name, serde_json::json!({})))
        .collect();
    let p = stream(vec![Round::calls(tcs), Round::text("done")]);
    let mut history = vec![Message::user("go")];
    let out = fx.turn(&p, &mut history).await.outcome.expect("turn");
    assert_eq!(out.content, "done", "a declined call never ends the turn");
    let called = lock(&server.called).clone();
    (asked(&fx.events()), results(&history), called)
}

/// One headless run over the real dispatcher: the model calls `mcp__srv__push` once; `approve` is the
/// injected approver (`None` = a real `-m` run, nobody to ask); the agent's `allow:` holds `srv:*` when
/// `allowed`. Returns the result and what the server got.
async fn mcp_headless(
    allowed: bool,
    deferred: bool,
    approve: Option<crate::headless::run::Approver>,
) -> ((String, bool), Vec<String>, Arc<crate::mcp::Manager>) {
    let (m, server) = crate::mcp::testutil::approval_manager();
    let dispatch = mcp_dispatch(&m, deferred);
    let mut host = crate::headless::QuietHost {
        approve,
        grants: srv_allowed(allowed),
        ..crate::headless::QuietHost::new()
    };
    let p = stream(vec![
        Round::calls(vec![call("c1", PUSH, serde_json::json!({}))]),
        Round::text("done"),
    ]);
    let mut history = vec![Message::user("go")];
    crate::headless::execute_with_tools(
        crate::headless::TurnParams {
            cx: &RunCtx::default(),
            tp: &p,
            dispatch: Arc::clone(&dispatch),
            tools: dispatch.tools(),
            harness: "",
            overlay: "",
            max_turns: None,
        },
        &mut history,
        &mut host,
    )
    .await
    .expect("loop");
    let result = results(&history).pop().expect("one tool result");
    let called = lock(&server.called).clone();
    (result, called, m)
}

const PUSH: &str = "mcp__srv__push";
const PULL: &str = "mcp__srv__pull";

// The matrix: the agent's `allow:` without/with `srv:*` × interactive/headless × a call that runs / one that is denied — through the
// dispatcher a run really assembles (and again behind the deferring wrapper), so a change that lets an MCP
// call past the gate fails here. A denied or refused call never reaches the server, and the model reads an
// error result.
#[tokio::test]
async fn an_mcp_tool_asks_unless_the_store_holds_its_server() {
    use crate::tool::Approval;
    for deferred in [false, true] {
        let at = format!("deferred={deferred}");

        // Interactive, not allowed: asked; "Allow once" runs it.
        let (asks, res, called) = mcp_turn(false, deferred, &[PUSH], vec![choose(0)]).await;
        assert_eq!(asks, ["srv:push — allow?"], "{at}");
        assert_eq!(res, [("push ran".to_owned(), false)], "{at}");
        assert_eq!(called, ["push"], "{at}");

        // Interactive, not allowed: "Deny" — nothing reaches the server, the model gets an error result.
        let (asks, res, called) = mcp_turn(false, deferred, &[PUSH], vec![choose(3)]).await;
        assert_eq!(asks.len(), 1, "{at}");
        assert_eq!(
            res,
            [("The user declined this call.".to_owned(), true)],
            "{at}"
        );
        assert!(called.is_empty(), "{at}: a declined call ran: {called:?}");

        // Interactive, `allow: ["srv:*"]`: nobody is asked.
        let (asks, res, called) = mcp_turn(true, deferred, &[PUSH], Vec::new()).await;
        assert!(asks.is_empty(), "{at}: {asks:?}");
        assert_eq!(res, [("push ran".to_owned(), false)], "{at}");
        assert_eq!(called, ["push"], "{at}");

        // Headless, not allowed, nobody to ask: refused, naming the server and the entries that would allow it.
        let (res, called, m) = mcp_headless(false, deferred, None).await;
        let refusal = m.unattended_refusal(PUSH).expect("the manager's refusal");
        assert!(
            refusal.contains("pass --allow srv:push, list it in the agent's `allow:`"),
            "{refusal}"
        );
        assert_eq!(res, (refusal, true), "{at}");
        assert!(called.is_empty(), "{at}: a refused call ran");

        // Headless, not allowed, an approver that denies: nothing runs, an error result.
        let deny: crate::headless::run::Approver =
            Box::new(|_, _| Approval::Deny("The user declined this call.".to_owned()));
        let (res, called, _) = mcp_headless(false, deferred, Some(deny)).await;
        assert_eq!(
            res,
            ("The user declined this call.".to_owned(), true),
            "{at}"
        );
        assert!(called.is_empty(), "{at}");

        // Headless, not allowed, an approver that allows: it runs.
        let (res, called, _) =
            mcp_headless(false, deferred, Some(Box::new(|_, _| Approval::Allow))).await;
        assert_eq!(res, ("push ran".to_owned(), false), "{at}");
        assert_eq!(called, ["push"], "{at}");

        // Headless, `allow: ["srv:*"]`: runs without asking anyone.
        let (res, called, _) = mcp_headless(true, deferred, None).await;
        assert_eq!(res, ("push ran".to_owned(), false), "{at}");
        assert_eq!(called, ["push"], "{at}");

        // The hold reads the same store: a server's `*` in it holds a socket message, whatever wraps the
        // dispatcher.
        assert!(srv_allowed(true).waives(), "{at}");
        assert!(!srv_allowed(false).waives(), "{at}");
    }
}

// Every defer mode's wrapper passes the manager's answers through: whether a call asks, the key a grant of it is stored under, and the refusal a non-interactive run gives — `reference` (`MarkedDispatcher`) and `tool-search`
// (`SearchingDispatcher`) included, which no run in the matrix above goes through.
#[test]
fn every_defer_mode_forwards_the_mcp_approval_answers() {
    use crate::tool::DeferMode;
    for mode in [
        DeferMode::Normal,
        DeferMode::Reference,
        DeferMode::ToolSearch,
        DeferMode::SystemTools,
    ] {
        let at = mode.name();
        let (m, _) = crate::mcp::testutil::approval_manager();
        let wrapped = mode.wrap(
            Arc::clone(&m) as Arc<dyn Dispatcher>,
            vec![crate::tool::DeferredGroup {
                name: "srv".to_owned(),
                summary: "source control".to_owned(),
            }],
            m.prefix_of(),
        );
        assert!(wrapped.requires_approval(PUSH, None), "{at}");
        assert_eq!(
            wrapped.unattended_refusal(PUSH),
            m.unattended_refusal(PUSH),
            "{at}"
        );
        assert!(wrapped.unattended_refusal(PUSH).is_some(), "{at}");
        assert_eq!(wrapped.grant_key(PUSH), m.grant_key(PUSH), "{at}");
    }
}

// The dialog offers an MCP tool at both levels, named `<server>:<tool>` — never the server's `*`. "Always allow
// … in this session" stores the tool's key (its CONFIGURED server, its RAW name, not the wire name): the second
// call of the SAME tool is not asked again, a different tool of the same server still is — and the same holds
// behind the deferring wrapper.
#[tokio::test]
async fn an_mcp_tool_granted_for_the_session_is_not_asked_again() {
    use crate::tool::grants::{Level, McpTool, ServerId, ToolKey};
    for deferred in [false, true] {
        let (m, server) = crate::mcp::testutil::approval_manager();
        let grants = Arc::new(crate::tool::grants::Grants::default());
        let mut script = vec![choose(1), choose(0)];
        script.extend(quiet(1));
        let fx = Fx::new(mcp_dispatch(&m, deferred), script).granting(&grants);
        let tcs = [PUSH, PUSH, PULL]
            .iter()
            .enumerate()
            .map(|(i, name)| call(&format!("c{i}"), name, serde_json::json!({})))
            .collect();
        let p = stream(vec![Round::calls(tcs), Round::text("done")]);
        let mut history = vec![Message::user("go")];
        fx.turn(&p, &mut history).await.outcome.expect("turn");

        let events = fx.events();
        let dialogs: Vec<&crate::testing::TabbedSummary> = events
            .iter()
            .filter_map(|e| match e {
                UiEvent::Tabbed(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(dialogs.len(), 2, "deferred={deferred}");
        assert_eq!(dialogs[0].panels[0].title, "srv:push — allow?");
        assert_eq!(
            dialogs[0].panels[0].items,
            [
                "Allow once",
                "Always allow srv:push in this session",
                "Always allow srv:push in this project",
                "Deny",
            ]
        );
        assert_eq!(dialogs[1].panels[0].title, "srv:pull — allow?");
        assert_eq!(
            grants.snapshot(Level::Session).tools,
            [ToolKey::Mcp {
                server: ServerId::Config("srv".to_owned()),
                tool: McpTool::Named("push".to_owned()),
            }]
        );
        assert!(grants.snapshot(Level::Project).is_empty());
        assert_eq!(
            results(&history),
            [
                ("push ran".to_owned(), false),
                ("push ran".to_owned(), false),
                ("pull ran".to_owned(), false)
            ]
        );
        assert_eq!(*lock(&server.called), ["push", "push", "pull"]);
    }
}
