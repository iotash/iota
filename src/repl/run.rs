//! `RunParams` + the interactive REPL loop (chat.Run port; `TUI_CONTRACTS` §7,
//! `TUI_DESIGN` §8.3).
//!
//! The loop is deliberately IMPERATIVE and deliberately outside `crate::ui`: it talks to the
//! terminal only through the [`Ui`](crate::ui::facade::Ui) facade, and everything below the facade (the frame
//! engine, the composer, the surfaces) knows nothing about chat. Its shape is Go's, in
//! Go's order:
//!
//! 1. the banner — the card: the mark and the version, the mode and the directory — then the
//!    resume echo OR one blank line, so exactly one blank separates the environment from
//!    the first transcript block;
//! 2. the pre-loop interactions: the `-S` system prompt (only with no imported history)
//!    and the startup model pick (ESC defers — the first message re-prompts);
//! 3. `read_input` → the dispatch chain in Go's FIXED order → the message path.
//!
//! After the facade is up NOTHING may write to the terminal except through it — no
//! spinner, no raw OSC, no `println!`. The banner Go printed to plain stdout therefore
//! goes through `Ui::print` here (a block laid out at the width of every draw); the order is the same.
//!
//! The host presenter (T3) is told what the loop is doing at Go's anchors — `Idle` while
//! waiting for input, `Busy` from `start_stream`, `NeedsInput` around approvals and
//! interactive tools, `Error` + a `Failed` ping on a failed turn, `Idle` + a `Done` ping on a
//! landed reply — and is closed on every exit path before the facade is.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::agents::Overlay;
use crate::agents::memory::Snapshot;
use crate::agents::skills::Skill;
use crate::host::{Event, Kind, Presenter, State};
use crate::llm::reqlog::RequestLog;
use crate::markdown::CodeTheme;
use crate::provider::model::{AssistantBody, Body, Message};
use crate::session::{SessionError, SessionWriter};
use crate::sync::lock;
use crate::ui::facade::{Block, Input, InputKind, StatusData, UiError};
use tokio_util::sync::CancellationToken;

use crate::config::AgentMode;
use crate::repl::ReplError;
use crate::repl::bot::{Action as BotAction, Event as BotEvent};
use crate::repl::commands::edit::EditOutcome;
use crate::repl::commands::skills::SkillsOutcome;
use crate::repl::commands::{
    CmdFlags, CommandTable, SkillEntry, allow, debug, edit, export, file, jobs, match_cmd, model,
    new, save, session, skills, status, tools,
};
use crate::repl::context::meter::{ContextBudget, CtxMeter};
use crate::repl::noticegate::{self, NoticeGate, Outcome as GateOutcome};
use crate::repl::render::banner::{Banner, BannerFacts, overlay_warnings};
use crate::repl::render::mcpreport::report_mcp_failures;
use crate::repl::render::replay::{echo_rounds, resume_echo};
use crate::repl::render::transcript::{Transcript, notify_digest};
use crate::repl::state::{BotState, Conversation, SessionSlot, UiHandles};
use crate::repl::title::{
    SessionTitle, TITLE_TIMEOUT, WriterSlot, generate_title_text, status_model_label, window_title,
};
use crate::repl::turn::approval::ApprovalGate;
use crate::repl::turn::interrupt::{InterruptDecision, finalize_interrupt};
use crate::repl::turn::retry::{Retries, rate_limit};
use crate::repl::turn::{TurnCtx, TurnEngine, TurnFailure, TurnReport, collect_images};

/// The `Done` ping of an image-only reply (chat/run.go:1105).
const IMAGE_READY: &str = "Image ready";

/// A finished background job as ONE input: `display` is the headline the transcript prints, `text` is the
/// headline plus the job's output — what the model reads. The split is exactly `Input`'s own (the echo is
/// bounded, the send is not).
pub(crate) fn job_notice(done: &crate::shell::jobs::JobDone) -> crate::ui::facade::Input {
    crate::ui::facade::Input {
        display: crate::shell::jobs::notice_headline(done),
        text: crate::shell::jobs::notice_text(done),
        kind: crate::ui::facade::InputKind::Notice,
    }
}

/// One MCP server's terminal connect status (what the connect reporter drains).
pub struct McpEvent {
    /// Server name.
    pub name: String,
    /// The failure, when the connect failed.
    pub error: Option<String>,
    /// Non-fatal warnings a connected server merged with (`ServerStatus::warnings`: a skipped duplicate wire
    /// name), each relayed as one dim `⚠ MCP <name>: …` notice (DIVERGENCES X-29).
    pub warnings: Vec<String>,
}

/// MCP display hooks handed in by the binary.
#[derive(Default)]
pub struct McpHooks {
    /// The live server snapshot, re-read on every refresh tick. `None` = a build with no
    /// MCP at all, which renders the "No MCP servers configured." tab and every tool as a
    /// built-in.
    pub servers: Option<Arc<dyn Fn() -> Vec<crate::mcp::ServerStatus> + Send + Sync>>,
    /// Terminal connect statuses (the MCP reporter task drains it).
    pub events: Option<tokio::sync::mpsc::Receiver<McpEvent>>,
    /// The manager itself: the in-session entry to `Manager::login`/`logout`/`reconnect` (a reconnect changes
    /// the live tool set, which only the manager can do). A server's `/tools` page reconnects it and logs in
    /// to it (X-79); the config toolset (brain page `config-tools`) is to call it too. `None` = no servers in this run.
    pub manager: Option<Arc<crate::mcp::Manager>>,
}

/// Mints the session writer on demand (/save). `Some` = the chat STARTED ephemeral.
pub type SessionFactory =
    Box<dyn FnMut() -> Result<crate::session::SessionWriter, crate::session::SessionError> + Send>;

/// What the chat runs on when it moves to another endpoint: everything that names the endpoint it is on,
/// built the way the run built its own at startup.
pub struct Endpoint {
    /// The conversation provider, tuned with what its `models:` entry declares.
    pub provider: Box<dyn crate::provider::Provider>,
    /// Its title-pass twin (`None` for a dedicated image provider).
    pub title_provider: Option<Box<dyn crate::provider::Provider>>,
    /// The declarations a `/model` switch re-evaluates against, looked up on this endpoint.
    pub layers: crate::config::ParamLayers,
    /// What `/model` offers, with this endpoint as the one the session is on.
    pub catalog: crate::repl::ModelCatalog,
}

/// Builds the [`Endpoint`] that `provider:id` names, exactly as `-M provider:id` would have built the run's own:
/// the binary owns the config, the environment and the transport, which the loop never sees. Warnings (a
/// knob the dialect cannot take) go to the closure; an `Err` is the line to show, and nothing has changed.
pub type EndpointFactory =
    Box<dyn Fn(&str, &str, &mut dyn FnMut(String)) -> Result<Endpoint, String> + Send>;

/// Session wiring of one interactive run.
pub struct SessionCtx {
    /// The live writer (None while ephemeral).
    pub writer: Option<crate::session::SessionWriter>,
    /// The store (listing, resume, delete).
    pub store: crate::session::SessionStore,
    /// Mints the writer late (/save); `Some` = started ephemeral.
    pub new_session: Option<SessionFactory>,
    /// Agent-mode project bucket for /session (mode-isolated listing).
    pub scope: Option<PathBuf>,
    /// The writer is a bot's session (docs/design/bot-mode.md §2.2): `/session` is not registered, the
    /// title pass never runs (the bundle is named after the bot), and the meta is stamped with the
    /// parameters the chat actually starts under even when the bundle was resumed — for a bot the config,
    /// not the session, is what they come from.
    pub bot: bool,
    /// Dim lines the transcript opens with, after the banner and the resume echo — what the wiring
    /// learned about the session that the model's user should see (a bot's pointer that never saved, a
    /// system prompt taken over from the config).
    pub notices: Vec<String>,
    /// What the model must be told at startup, not only the user (bot-mode.md §2.5: a resumed bot's time
    /// away and a changed project — across a restart its only sense of either). Each is shown as a dim line
    /// AND recorded as a notice message into the history and the log, like a memory write (§3.7).
    pub recorded_notices: Vec<String>,
    /// A bot's memory (bot-mode.md §3.4, §3.7): the loop injects its snapshot as the last part of every
    /// send's overlay and records what the `remember` tool announced during a turn as notice messages once
    /// the turn is over. `None` outside a bot's session.
    pub memory: Option<crate::agents::memory::BotMemory>,
}

/// Everything `run()` needs (`TUI_CONTRACTS` §7).
pub struct RunParams {
    /// The facade.
    pub ui: Arc<dyn crate::ui::facade::Ui>,
    /// The conversation provider.
    pub provider: Box<dyn crate::provider::Provider>,
    /// The SECOND provider instance for the async title pass (None for image providers).
    pub title_provider: Option<Box<dyn crate::provider::Provider>>,
    /// The system prompt.
    pub system: String,
    /// The built-in harness prompt's inputs (`agents::harness`): the loop composes the text once the presenter
    /// is here — the hosts add their facts to `<environment>` — and again on the first send of a new day
    /// (docs/design/bot-mode.md §2.5). It goes ahead of `system` on every send and never into the history; an
    /// agent without tools composes `""`.
    pub harness: crate::agents::harness::HarnessInputs,
    /// Resumed/imported history.
    pub imported_history: Vec<crate::provider::model::Message>,
    /// The tool dispatcher.
    pub dispatch: Arc<dyn crate::tool::Dispatcher>,
    /// The run's grant store — the one the dispatcher's tools were assembled with (`ToolEnv::grants`), so a
    /// directory the user grants in the dialog is a root the writers read at their next call.
    pub grants: Arc<crate::tool::grants::Grants>,
    /// What the grant doors stand on, resolved once at assembly beside the project load: the project's grants
    /// file (keyed by `ToolEnv::root`) and the static write roots by where they were declared.
    pub footing: crate::repl::grants::Footing,
    /// The run's background-job registry: the loop installs the delivery sink on it and kills whatever is
    /// still running on the way out.
    pub jobs: Arc<crate::shell::jobs::Jobs>,
    /// MCP glue.
    pub mcp: McpHooks,
    /// Session wiring.
    pub session: SessionCtx,
    /// The four layered parameters the chat starts under, each with the source that put it there: the
    /// startup evaluation, or a resumed bundle's own record (brain page `model-param-layering`). The VALUES
    /// of the three tunables must already be on the provider — the loop reads them back from it — and the
    /// window is what the budget is built over (`0` → the `128_000` default).
    pub params: crate::session::LayeredParams,
    /// The config declarations a `/model` model switch re-evaluates those four against.
    pub layers: crate::config::ParamLayers,
    /// The agent's choices, as `/model` offers them (`repl::catalog`).
    pub catalog: crate::repl::ModelCatalog,
    /// Builds another endpoint for the chat to move to (`None`: it never moves — a bot, whose config owns
    /// its model, or a test that does not need one).
    pub endpoints: Option<EndpointFactory>,
    /// Agent-mode options.
    pub agent: crate::headless::AgentOptions,
    /// Whether the terminal's background is dark, as the ONE pre-loop OSC-11 probe answered
    /// it. The detected background must reach the code theme and the diff shades, and the
    /// loop never probes the terminal itself.
    pub dark_background: bool,
    /// What Ctrl+G runs and where it writes the draft (`repl::editor`).
    pub editor: crate::repl::EditorSetup,
    /// The SIGTERM path (root cancellation).
    pub root_cancel: CancellationToken,
    /// The `/debug` request log shared with the title provider (root.go:128,410).
    pub reqlog: Arc<RequestLog>,
    /// The host presenter (run.go:139 `host.NewPresenter(host.SystemEnv(), host.NewANSI(u),
    /// notify)`).
    pub pres: Arc<Presenter>,
    /// The chat's socket, bound by the command (`repl::inbound`, docs/design/agent-messaging.md): the loop
    /// serves it, links it from the bundle it writes into, and removes both on the way out. `None`: no other
    /// process can reach this chat.
    pub messaging: Option<crate::repl::Messaging>,
}

/// The loop's mutable state — Go's `Run` stack, made addressable so the command handlers
/// can live in their own files instead of one 900-line function — in its three parts
/// (`crate::repl::state`).
pub(crate) struct Repl {
    /// What is being said, to which model, under which parameters.
    pub(crate) conv: Conversation,
    /// The bundle it is persisted into, and the name it carries.
    pub(crate) session: SessionSlot,
    /// The facade, the transcript, the presenter and the run's shared handles.
    pub(crate) handles: UiHandles,
    /// Whether a finished job's notice may open a turn of its own, and the ones put aside (X-84).
    pub(crate) notices: NoticeGate,
}

impl Repl {
    /// Publishes the status row (chat/run.go:148-165 `pushStatus`). The provider type
    /// stands in for the model until one is chosen; `debug` mirrors the request log's
    /// recording state (the `/debug on` segment).
    ///
    /// A LIVE meter owns the row: it repaints the token half from inside a streaming turn,
    /// where this method cannot reach, so it is handed the model label and publishes both
    /// halves itself (reading the SAME log for the `debug` segment). A disabled meter owns
    /// nothing and says so, and the model goes out alone — the shape of every
    /// non-token-accounting provider.
    pub(crate) fn push_status(&self) {
        let model = status_model_label(
            self.conv.provider.model(),
            self.conv.provider.kind().as_str(),
        );
        if self.conv.ctxm.publish_status(&model) {
            return;
        }
        self.handles.ui.set_status(StatusData {
            model,
            debug: self.handles.reqlog.verbose(),
            ..StatusData::default()
        });
    }

    /// Appends whatever the bundle has not seen (chat/run.go:221-229 `persistTurn`).
    ///
    /// A failure warns and does NOT advance the watermark, so the next successful persist
    /// carries the backlog — which is also how `/save` flushes a whole ephemeral chat in
    /// one append. A batch that reached the log with only its meta rewrite failing is
    /// saved: it warns and advances.
    ///
    /// `false`: a backlog is left that the log does not have. An ephemeral chat has none.
    pub(crate) fn persist_turn(&mut self) -> bool {
        let mut slot = lock(&self.session.writer);
        let Some(w) = slot.as_mut() else { return true };
        if self.session.persisted >= self.conv.history.len() {
            return true;
        }
        let res = w.append_messages(&self.conv.history[self.session.persisted..]);
        drop(slot);
        let saved = matches!(res, Ok(()) | Err(SessionError::MetaNotSaved(_)));
        if saved {
            self.session.persisted = self.conv.history.len();
            self.follow_socket();
            self.report_resume();
        }
        if let Err(e) = res {
            self.handles
                .tr
                .error(&format!("Warning: failed to save session: {e}"));
        }
        saved
    }

    /// Records the memory writes the turn just made (bot-mode.md §3.7 item 1): one dim line and one notice
    /// message each, a remove's included, persisted at once so the log says when what was written. The queue
    /// is drained, so a write is recorded exactly once. Returns how many lines they saved — adds and replaces
    /// only: a remove saved nothing, and a flush that only removed must tell the summary pass so (§3.6.2
    /// item 3), not "saved 1 line".
    pub(crate) fn record_memory_writes(&mut self) -> u32 {
        let Some(log) = &self.session.memory_writes else {
            return 0;
        };
        let written = log.take();
        let saved = written.iter().filter(|w| w.saved).count();
        self.record_notices(written.into_iter().map(|w| w.notice).collect());
        u32::try_from(saved).unwrap_or(u32::MAX)
    }

    /// Tells the model, not only the user: each line is shown dim and joins the history as a notice
    /// message, persisted at once so the log says when it was said. Nothing for no lines.
    pub(crate) fn record_notices(&mut self, notices: Vec<String>) {
        if notices.is_empty() {
            return;
        }
        for notice in notices {
            self.handles.tr.notice(&notice);
            self.conv.history.push(Message::notice(notice));
        }
        self.persist_turn();
    }

    /// Whether a model has replied in this session — a fact of the session, not of the view: a compaction can
    /// leave no assistant message in `history`, and the bundle's log ([`SessionWriter::replied`]) still says
    /// so.
    pub(crate) fn replied(&self) -> bool {
        has_reply(&self.conv.history)
            || lock(&self.session.writer)
                .as_ref()
                .is_some_and(SessionWriter::replied)
    }

    /// Tells the hosts which session the chat persists into — the live writer's id and bundle
    /// directory. Called wherever the writer is settled: at start-up, after `/save` mints one, after
    /// `/session` swaps it and after `/new` starts another. Nothing is said for an ephemeral chat.
    pub(crate) fn report_session(&self) {
        if let Some(w) = lock(&self.session.writer).as_ref() {
            self.handles.pres.set_session(w.id(), w.dir());
        }
        self.follow_socket();
        self.report_resume();
    }

    /// Tells the terminal how to bring the chat back (OSC 7577, docs/design/program-resume.md):
    /// `iota resume <id>` in the directory the session records, once its bundle is on disk — a resumed
    /// session at once, a fresh one with its first saved turn ([`Self::persist_turn`]). Nothing for an
    /// ephemeral chat, and nothing for a bot's session, which `iota resume` does not open.
    pub(crate) fn report_resume(&self) {
        if self.conv.bot.is_some() {
            return;
        }
        if let Some(w) = lock(&self.session.writer).as_ref().filter(|w| w.on_disk()) {
            let cwd = &w.meta().cwd;
            self.handles
                .pres
                .set_resumable(w.id(), (!cwd.is_empty()).then(|| std::path::Path::new(cwd)));
        }
    }

    /// Points the chat's socket link at the bundle it writes into, once that bundle is on disk (`/save` and a
    /// fresh start materialise it with the first persisted turn); an ephemeral chat has none.
    pub(crate) fn follow_socket(&self) {
        let Some(served) = &self.handles.inbound else {
            return;
        };
        let dir = lock(&self.session.writer)
            .as_ref()
            .map(|w| w.dir().to_owned())
            .filter(|d| d.join(crate::session::META_FILE).exists());
        if let Err(e) = served.follow(dir.as_deref()) {
            self.handles.tr.notice(&format!(
                "⚠ Other processes cannot message this session: {e}"
            ));
        }
    }
}

/// The project a bot's memory block is cut to: the agent root's directory name (bot-mode.md §3.2), `None`
/// outside agent mode.
fn memory_project(agent: &crate::headless::AgentOptions) -> Option<String> {
    agent
        .enabled
        .then(|| agent.root.file_name())
        .flatten()
        .map(|n| n.to_string_lossy().into_owned())
}

/// The overlay's parts in send order, a blank line between them; an empty part is left out.
fn join_overlay(agent: String, memory: String) -> String {
    match (agent.is_empty(), memory.is_empty()) {
        (_, true) => agent,
        (true, false) => memory,
        (false, false) => format!("{agent}\n\n{memory}"),
    }
}

/// Whether `history` holds a model's reply.
pub(crate) fn has_reply(history: &[Message]) -> bool {
    history
        .iter()
        .any(|m| m.role() == crate::provider::model::Role::Assistant)
}

/// The completion table's view of the discovered skills (completion.go:63-73).
fn skill_entries(skills: &[Skill]) -> Vec<SkillEntry> {
    skills
        .iter()
        .map(|s| SkillEntry {
            name: s.name.clone(),
            description: s.description.clone(),
        })
        .collect()
}

/// The code theme of a background tone.
fn code_theme_of(dark: bool) -> CodeTheme {
    if dark {
        CodeTheme::Monokai
    } else {
        CodeTheme::Github
    }
}

/// The interactive REPL (chat.Run port). After `Tui::start` NOTHING may write to the
/// terminal except through `ui`.
///
/// The binary owns everything around this call: the pre-loop background probe, the title
/// stack push/pop, `Tui::start`, binding the `Interactor` to the live facade,
/// `ui.close()` and the MCP manager's shutdown (`TUI_DESIGN` §8.4). A turn error never
/// exits — it prints and the loop continues; only a closed facade or a fatal store failure
/// ends the run. The host presenter is closed here on every exit path, before the facade
/// (Go's defer order: `pres.Close()` runs before `u.Close()`).
pub async fn run(params: RunParams) -> Result<(), ReplError> {
    let RunParams {
        ui,
        mut provider,
        title_provider,
        system,
        harness,
        imported_history,
        dispatch,
        grants,
        footing,
        jobs,
        mcp,
        session,
        params,
        layers,
        catalog,
        endpoints,
        agent,
        dark_background,
        editor,
        root_cancel,
        reqlog,
        pres,
        messaging,
    } = params;
    let crate::repl::SessionCtx {
        writer,
        store,
        new_session,
        scope,
        bot,
        notices,
        recorded_notices,
        memory,
    } = session;

    // ---- capability probes (chat/run.go:53-55) ----
    // Token accounting (the meter, /compact, the auto-offer) exists only for a provider
    // that reports usage.
    let token_aware = provider.reports_usage();
    // A dedicated image provider bills per attempt (a relay 5xx can arrive AFTER a charged
    // generation), so its turns are never auto-retried — and it is what registers
    // `/edit`/`/redo` (the SAME bool, so the table and the chain cannot drift).
    let image_provider = provider.as_image_gen_tunable().is_some();

    // The code theme and the diff shades follow the terminal the binary probed BEFORE the
    // event loop claimed stdin (chat/theme.go `applyCodeTheme`); a host that knows better
    // re-answers between turns.
    let dark = dark_background;

    let overlay = agent.enabled.then(|| {
        let root = agent.root.as_path();
        let cwd = agent.cwd.as_deref().unwrap_or(root);
        Overlay::new(root, cwd, agent.home.as_deref())
    });
    // A bot's memory is read once here (bot-mode.md §3.4's first refresh moment); its writes are recorded
    // through the log the tool shares.
    let memory_writes = memory.as_ref().map(|m| m.writes().clone());
    let bot_state = memory.map(|m| BotState {
        name: m.name().to_owned(),
        memory: Snapshot::load(m),
        flush: crate::repl::bot::Flush::default(),
        tool_tokens: crate::repl::context::tokens::TokenCounter::new()
            .count_tools(&dispatch.tools()),
    });

    // ---- history seeding (chat/run.go:67-79) ----
    let resumed = !imported_history.is_empty();
    let history = if resumed {
        imported_history
    } else if system.is_empty() {
        Vec::new()
    } else {
        vec![Message::system(system)]
    };
    let persisted = if resumed { history.len() } else { 0 };
    // The harness, now that the hosts it names in `<environment>` are known; the day and the live grants it
    // was composed with are what each turn compares against (`refresh_harness`).
    let harness_day = harness.today();
    let harness_roots = grants.roots();
    let harness_text = harness.compose(&harness_day, pres.environment(), &harness_roots);
    let mut budget = ContextBudget::new(params.context_window.value);
    if bot_state.is_some() {
        // A bot compacts with a larger reserve: the flush turn, and maybe a user turn, come first (§3.6.1).
        budget.set_bot_reserve();
    }
    // The live meter exists only for a provider whose usage it can settle against
    // (chat/run.go:161-164); everything else keeps Go's nil meter, whose methods are all
    // no-ops — which is why every `ctxm.…` call below is unconditional (T-10).
    let mut ctxm = if token_aware {
        budget.meter(
            Arc::clone(&ui),
            status_model_label(provider.model(), provider.kind().as_str()),
            Arc::clone(&reqlog),
        )
    } else {
        CtxMeter::disabled()
    };
    // A resumed bot is seeded once its loop state is assembled (below): its overhead needs the memory copy,
    // and its measurement the writer.
    if !history.is_empty() && bot_state.is_none() {
        budget.update(&history);
    }
    let writer: WriterSlot = Arc::new(Mutex::new(writer));
    // A bundle this run CREATED must be told what the chat is running under (below, once the loop state is
    // assembled); one it RESUMED already says.
    let mut fresh_bundle = false;
    {
        let mut slot = lock(&writer);
        if let Some(w) = slot.as_mut() {
            // A resumed session's cumulative ↑/↓ figures are what its own log adds up to.
            ctxm.seed_totals(w.usage());
            fresh_bundle = !w.on_disk() || bot;
        }
    }

    // chat/run.go:140-146 `setActiveCommands(agent, save, compact, image)` + the skill rows.
    let mut table = CommandTable::new(CmdFlags {
        save: new_session.is_some(),
        compact: token_aware && ctxm.is_enabled(),
        agent: overlay.is_some(),
        image: image_provider,
        jobs: false,
        bot,
    });
    if let Some(o) = overlay.as_ref() {
        table.set_skills(skill_entries(o.skills()));
    }
    let table = Arc::new(Mutex::new(table));
    // The thinking meter counts with the chat's ONE tokenizer (Go handed `newTranscript`
    // the budget's own counter).
    let estimator: Option<crate::repl::render::transcript::TokenEstimator> = {
        let counter = budget.counter();
        Some(Box::new(move |s: &str| counter.count(s)))
    };
    let tr = Arc::new(Transcript::new(Arc::clone(&ui), estimator));
    tr.set_dark(dark);
    // A host that answers for the background is the one source of it: the UI loop is told once
    // not to ask the terminal (its focus check could flip the frame against the host's answer).
    if pres.knows_background() {
        ui.background_from_host();
    }
    tr.set_claimed_element(pres.message_element());
    // `/debug on` keeps activity groups expanded: the transcript reads the log live.
    {
        let log = Arc::clone(&reqlog);
        tr.set_verbose(Some(Box::new(move || log.verbose())));
    }

    // A bot has an agent's overlay; what tells it apart is its session. The banner and `/status`
    // both read this one value.
    let mode = if bot {
        AgentMode::Bot
    } else if overlay.is_some() {
        AgentMode::Agent
    } else {
        AgentMode::Chat
    };

    // ---- the banner, then EITHER the resume echo OR one blank (chat/run.go:86-116) ----
    // Exactly one blank separates the environment from the first transcript block: an echo
    // ends with its own round separator, so it is not followed by another.
    {
        let session_id = lock(&writer).as_ref().map(|w| w.id().to_owned());
        // The directory the chat runs in: the project root in agent mode, else the cwd.
        let dir = if overlay.is_some() {
            agent.root.clone()
        } else {
            agent
                .cwd
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default()
        };
        let mut blocks = vec![Block::laid(Banner::new(&BannerFacts {
            mode,
            session_id: session_id.as_deref(),
            ephemeral: new_session.is_some(),
            resumed,
            dir: &dir,
            home: agent.home.as_deref(),
            host: pres.detected_host(),
        }))];
        blocks.extend(Block::rows(overlay_warnings(overlay.as_ref())));
        ui.print(blocks);
    }
    ui.print(vec![Block::Row(String::new())]);
    if resumed {
        let msgs = resume_echo(&history);
        if !msgs.is_empty() {
            let d = Arc::clone(&dispatch);
            let img_dir = lock(&writer).as_ref().map(SessionWriter::images_path);
            let replay = echo_rounds(
                msgs,
                |n| d.presentation(n) == crate::tool::Presentation::Surface,
                usize::from(ui.width()),
                img_dir.as_deref(),
                &footing.root,
                pres.message_element(),
            );
            for picture in replay.pictures {
                ui.image(picture);
            }
            ui.print(replay.blocks);
        }
    }
    for notice in &notices {
        tr.notice(notice);
    }
    if let Some(warn) = bot_state.as_ref().and_then(|b| b.memory.warning()) {
        tr.notice(&format!("⚠ {warn}"));
    }

    let titler = Arc::new(SessionTitle::new(
        Arc::clone(&writer),
        {
            let ui = Arc::clone(&ui);
            Box::new(move |name: &str| ui.set_title(&window_title(name)))
        },
        // A bot's bundle is named after the bot from the start (§2.2): nothing is seeded over that name.
        resumed || bot,
    ));
    ui.set_title(&window_title(&titler.current()));
    ui.set_slash_commands(lock(&table).active());

    let gate = Arc::new(ApprovalGate::new(
        Arc::clone(&ui),
        Arc::clone(&tr),
        Arc::clone(&pres),
    ));
    let images_dir: crate::repl::turn::ImagesDir = {
        let slot = Arc::clone(&writer);
        let no_bundle = store.images_dir().map(std::path::Path::to_path_buf);
        Arc::new(move || match lock(&slot).as_mut() {
            Some(writer) => writer.images_dir(),
            // `no_save:` / `--no-save`: nothing to keep a session in, but the picture is paid for.
            None => no_bundle.clone(),
        })
    };
    let title_provider = title_provider.map(|p| Arc::new(tokio::sync::Mutex::new(p)));
    // The hold's trigger is a tool grant in the store, at any level, asked per message.
    let inbound_hold = crate::repl::inbound::Hold::new(Arc::clone(&grants));
    let mut repl = Repl {
        conv: Conversation {
            provider,
            dispatch: Arc::clone(&dispatch),
            history,
            pending: Vec::new(),
            budget,
            ctxm,
            param_sources: params.sources(),
            layers,
            catalog,
            endpoints,
            compact_declined: 0,
            harness: harness_text,
            harness_day,
            harness_roots,
            harness_inputs: harness,
            overlay,
            agent,
            mode,
            bot: bot_state,
            image_provider,
        },
        session: SessionSlot {
            writer: Arc::clone(&writer),
            store,
            scope,
            new_session,
            persisted,
            titler: Arc::clone(&titler),
            title_provider,
            title_task: None,
            images_dir,
            memory_writes,
        },
        handles: UiHandles {
            ui: Arc::clone(&ui),
            tr: Arc::clone(&tr),
            pres: Arc::clone(&pres),
            reqlog: Arc::clone(&reqlog),
            table,
            gate: Arc::clone(&gate),
            grants,
            footing,
            mcp,
            dark,
            cancel: root_cancel.clone(),
            jobs: Arc::clone(&jobs),
            inbound: messaging.map(|m| {
                crate::repl::inbound::Served::start(
                    m,
                    Arc::clone(&ui),
                    Arc::clone(&pres),
                    inbound_hold,
                )
            }),
        },
        notices: NoticeGate::default(),
    };
    // What a resumed bot's model is told before anything else is said (bot-mode.md §2.5).
    repl.record_notices(recorded_notices);
    if repl.conv.bot.is_some() {
        repl.price_bot_overhead();
        if resumed {
            // What the last run's meter held (§4.1): the last answer's measurement, the rest estimated on
            // top — and a flush that run had queued is owed again.
            let measured = lock(&writer).as_ref().and_then(SessionWriter::measured);
            let history = std::mem::take(&mut repl.conv.history);
            repl.conv.budget.seed_resumed(&history, measured);
            repl.conv.history = history;
            let over = repl
                .conv
                .budget
                .should_offer_compact(0, repl.conv.compact_declined);
            if let Some(bot) = repl.conv.bot.as_mut() {
                let actions = bot.flush.step(BotEvent::Resumed { over });
                bot_perform(&mut repl, actions, Vec::new(), "").await;
            }
        } else {
            let history = std::mem::take(&mut repl.conv.history);
            repl.conv.budget.reseed(&history);
            repl.conv.history = history;
        }
    }
    repl.push_status();
    // The loop is up and waiting: the hosts hear `Idle` NOW, not at the first turn — a herdr pane
    // is listed from here — and then which session it writes into (herdr keys its records on it).
    // Announced in that order: a host learns the chat exists before it learns what it saves.
    repl.handles.pres.set_state(State::Idle);
    repl.report_session();

    // Where the chat runs, under what and from where each value came, into a bundle this run created
    // ([`moved_now`](crate::repl::liveparams::moved_now)). Only a fresh bundle: a resumed one already says what
    // it was running under, and where it says nothing the evaluated value lives in memory until something
    // changes it — rewriting its meta on the way in would restate a config the user may be about to edit.
    if fresh_bundle {
        let moved = crate::repl::liveparams::moved_now(&mut repl);
        if let Some(w) = lock(&repl.session.writer).as_mut() {
            let _ = w.move_to(&moved);
        }
    }

    // A finished job becomes the next input: the facade serves it to a parked `read_input` at once (an idle
    // loop wakes and answers it) or queues it behind what is already typed ahead, and `Steerer::drain` takes
    // it at the next round boundary when a turn is running. ONE delivery path, no second queue.
    {
        let ui_sink = Arc::clone(&ui);
        repl.handles.jobs.set_sink(Some(Box::new(move |done| {
            ui_sink.enqueue(job_notice(&done));
        })));
    }
    // The running set is what `/jobs` hangs off: the watch hears every change, in the registry's order — a
    // call that yielded, a `background: true` start, a job gone (with the job, when it ended: its notice is
    // the next thing delivered) — and flips the row, re-issuing the table the `/save` way when the flag
    // actually moved. The one-table law holds because the same flag gates the dispatch arm below.
    {
        let ui_watch = Arc::clone(&ui);
        let table_watch = Arc::clone(&repl.handles.table);
        let pres_watch = Arc::clone(&repl.handles.pres);
        repl.handles.jobs.set_watch(Some(Box::new(move |set, end| {
            let any = !set.is_empty();
            // An idle chat with a job running is Busy to the host, and so is one owed an ended
            // job's notice (`host` module doc): the end is a fact, not a drop in the count.
            match end {
                Some(_) => pres_watch.job_ended(set.len()),
                None => pres_watch.set_jobs(set.len()),
            }
            // The status row's job segment follows the same set (and ticks while it is non-empty).
            ui_watch.set_jobs(set);
            let mut table = lock(&table_watch);
            if table.set_jobs(any) {
                ui_watch.set_slash_commands(table.active());
            }
        })));
    }

    // Ctrl+G's edit waiter: parked for the whole run, it ends with the facade.
    tokio::spawn(crate::repl::editor::serve(
        Arc::clone(&ui),
        Arc::clone(&tr),
        editor,
        root_cancel.clone(),
    ));

    if let Some(events) = repl.handles.mcp.events.take() {
        let rows = repl.allow_rows();
        tokio::spawn(report_mcp_failures(
            events,
            Arc::clone(&tr),
            ui.done(),
            move || {
                rows.issue();
                rows.unexposed()
            },
        ));
    }

    // ---- pre-loop interactions, INSIDE the facade (chat/run.go:349-371) ----
    // Go also offered to type a system prompt here, behind `-S`. That flag is gone: it described
    // configuration one keystroke at a time, and an `agents:` entry carries a prompt permanently (brain page
    // `cli-surface-agent-first`).
    if repl.conv.provider.model().is_empty() {
        // v1 offered the pick at startup; ESC defers — the first message re-prompts.
        model::ensure_model(&mut repl, &root_cancel).await;
        repl.push_status();
    }

    // ---- the main loop ----
    // Every exit path breaks out with its outcome so the presenter is closed exactly once
    // below (Go's `defer pres.Close()`).
    let outcome: Result<(), ReplError> = 'main: loop {
        // Every return to the prompt — the first one is the chat's start — brings the `/allow` rows up to date:
        // a grant or a revoke by `/allow` or the dialog, `/new`, `/session` and `/save` all land before it.
        repl.issue_allow_rows();
        // A typed `/exit` is an idle Ctrl+D spelled out: it ends the input right here, down the same break.
        let next = next_input(&mut repl, &root_cancel).await;
        let (input, released) = match next {
            Ok((input, released)) if !is_exit(&input) => (input, released),
            // ErrInterrupted (idle Ctrl+C / Ctrl+D), ErrClosed, shutdown, or `/exit`. A landed name is
            // already written; an unfinished title pass is given up — the placeholder stands
            // rather than the exit waiting on a model that may never answer.
            ended => {
                repl.session.abort_title();
                // The user's own ending — an idle Ctrl+C or Ctrl+D, `/exit` — withdraws the resume report
                // (docs/design/program-resume.md); a closed facade (the terminal hung up) or a signal's
                // wind-down (SIGHUP, SIGTERM) leaves it for the terminal that restarts.
                if matches!(ended, Ok(_) | Err(UiError::Interrupted)) && !root_cancel.is_cancelled()
                {
                    repl.handles.pres.quit();
                }
                break Ok(());
            }
        };
        // A host notice (a finished background job) answers the same `read_input` a typed line does — that
        // is what wakes an idle loop — but it is not something the user said: it skips the echo, and the
        // dispatch chain below is inert for it anyway (its text can never be a slash command).
        let notice = input.kind.is_notice();
        // A message from another process rides the notice path; it owes the host no job (`repl::inbound`).
        let message = input.kind == InputKind::Message;
        let line = input.text.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        #[cfg(debug_assertions)]
        test_panic(&line);
        // A bot's memory-flush notice (bot-mode.md §3.6.1) runs as the flush turn — unless the compaction it
        // was queued for already happened (a message typed ahead of it compacted first): then it is dropped,
        // neither sent nor persisted.
        let flush =
            input.kind == InputKind::Notice && crate::repl::bot::is_flush_notice(&input.text);
        if flush && !bot_notice_arrived(&mut repl).await {
            continue;
        }
        // A job's notice behind an interrupt or a rate limit opens no turn: it waits, and says so (X-84). Not the
        // flush notice — the loop's own, best-effort — and not one the gate itself just let out. Not a message
        // from another process either: it is asked for, not automatic work, and goes the way a typed line does
        // (X-85) — a bot has no user to speak and let it out.
        let job_notice = notice && !flush && !message;
        if job_notice && !released && repl.notices.holds(tokio::time::Instant::now()) {
            put_notice_aside(&mut repl, input);
            continue;
        }
        // Whatever the input is, the loop is awake for the user now (run.go:381).
        repl.handles.pres.set_state(State::Idle);
        // A flush notice is the loop's own, not a job's, and a message another process's: neither ever held the
        // host. One the gate let out was settled when it was put aside.
        if job_notice && !released {
            // The notice's turn holds the host from here (`host` module doc).
            repl.handles.pres.notice_taken();
        }

        // A chat whose toolsets waive approval asks the user before a message from outside reaches the model
        // (`repl::inbound`, the hold): whoever can write the socket must not be able to make it act unasked.
        let held = message && repl.handles.inbound.as_ref().is_some_and(|s| s.holds());
        if held && !admit_held_message(&repl, &input.display).await {
            continue;
        }

        // ---- the dispatch chain, in Go's fixed order; first match wins ----
        // The input EXPANSIONS (`/edit`, `/redo`, `/skills <name>`) rewrite `content` and
        // fall through into the message path; the echo still shows what was typed.
        let mut content = line.clone();
        // A notice never reaches the dispatch chain: it is not something the user typed, and its
        // text (a `[background job …]` headline) could not be a command anyway.
        if !notice {
            // /file heads Go's chain (chat/run.go:390): the path form attaches immediately,
            // the bare form opens the Attached/Add surface (WP54, T-12).
            if let Some(arg) = match_cmd(&line, "/file") {
                file::cmd_file(&mut repl, arg).await;
                continue;
            }
            // /edit and /redo exist only on a dedicated image provider (run.go:450-516).
            if lock(&repl.handles.table).image_enabled()
                && let Some(arg) = match_cmd(&line, "/edit")
            {
                match edit::cmd_edit(&mut repl, arg).await {
                    EditOutcome::Continue => continue,
                    EditOutcome::Send(c) => content = c,
                }
            }
            if lock(&repl.handles.table).image_enabled()
                && let Some(arg) = match_cmd(&line, "/redo")
            {
                match edit::cmd_redo(&mut repl, arg) {
                    EditOutcome::Continue => continue,
                    EditOutcome::Send(c) => content = c,
                }
            }
            if match_cmd(&line, "/model").is_some() {
                let target = |r: &Repl| {
                    (
                        r.conv.catalog.session_provider().to_owned(),
                        r.conv.provider.kind(),
                        r.conv.provider.model().to_owned(),
                    )
                };
                let was = target(&repl);
                model::cmd_model(&mut repl).await;
                // Another endpoint or model may not share the limit: a rate-limit hold tries at once, on it
                // (X-84). The configured provider counts, not just the dialect and the id — two accounts can
                // serve the same model over the same API.
                if target(&repl) != was {
                    repl.notices.model_switched(tokio::time::Instant::now());
                }
                repl.push_status();
                continue;
            }
            if lock(&repl.handles.table).session_enabled() && match_cmd(&line, "/session").is_some()
            {
                session::cmd_session(&mut repl).await;
                continue;
            }
            // /new, and /clear for the muscle memory of other agents — matched, never listed
            // (docs/design/new-session-command.md §3.1). A bot answers it with a refusal rather than sending
            // it to the model (§3.3).
            if let Some(arg) = match_cmd(&line, "/new").or_else(|| match_cmd(&line, "/clear")) {
                new::cmd_new(&mut repl, arg).await;
                continue;
            }
            // /compact sits between /session and /export in Go's chain, and exists only while
            // the meter is live — the same gate its table row hangs off, so it can never be
            // advertised without dispatching (chat/run.go:797-802).
            if repl.conv.ctxm.is_enabled()
                && let Some(hint) = match_cmd(&line, "/compact")
            {
                crate::repl::commands::compact::compact_now(&mut repl, hint, true).await;
                continue;
            }
            if let Some(arg) = match_cmd(&line, "/export") {
                export::cmd_export(&mut repl, arg).await;
                continue;
            }
            if lock(&repl.handles.table).save_enabled()
                && let Some(arg) = match_cmd(&line, "/save")
            {
                save::cmd_save(&mut repl, arg);
                continue;
            }
            if match_cmd(&line, "/tools").is_some() {
                tools::cmd_tools(&repl).await;
                continue;
            }
            // /allow: typed only — a socket message is a notice and never gets here (X-111).
            if let Some(arg) = match_cmd(&line, "/allow") {
                allow::cmd_allow(&repl, arg).await;
                continue;
            }
            if let Some(arg) = match_cmd(&line, "/debug") {
                debug::cmd_debug(&mut repl, arg).await;
                continue;
            }
            // /jobs exists while a background job runs — the same flag as its table row, read at the
            // moment of typing, so a job that ended a second ago leaves the text to the model.
            if lock(&repl.handles.table).jobs_enabled() && match_cmd(&line, "/jobs").is_some() {
                jobs::cmd_jobs(&repl).await;
                continue;
            }
            // /skills exists only in agent mode (run.go:923-937); the same gate as its rows.
            if repl.conv.overlay.is_some()
                && lock(&repl.handles.table).agent_enabled()
                && let Some(arg) = match_cmd(&line, "/skills")
            {
                match skills::cmd_skills(&mut repl, arg).await {
                    SkillsOutcome::Continue => continue,
                    SkillsOutcome::Send(c) => content = c,
                }
            }
            if match_cmd(&line, "/status").is_some() {
                status::cmd_status(&mut repl).await;
                continue;
            }
        }

        // ---- the message path (chat/run.go:958-998) ----
        // Every notice put aside goes with this turn, ahead of its input, in the order the jobs ended (X-84): a
        // typed message carries them, and a probe is the newest of them with the rest ahead of it.
        let ahead = if flush {
            Vec::new()
        } else {
            repl.notices.take_held()
        };
        // Each is an event of one activity group, so the held headlines come back as one line (`◇ 2 jobs
        // finished`), which the `▌` block below settles above itself.
        for n in &ahead {
            repl.handles.tr.job_end(&n.display);
        }
        // The ▌ echo comes FIRST, so what the user typed is on screen even if the model
        // pick below fails. A job's notice is an event of the group the turn it wakes runs in — its
        // output belongs to the model, not to the scrollback (the file is there for whoever wants all of
        // it) — and the flush notice or a message from another process prints its ONE line.
        if job_notice {
            repl.handles.tr.job_end(&input.display);
        } else if notice {
            // A held message already showed its headline when it asked.
            if !held {
                repl.handles.tr.notice(&input.display);
            }
        } else {
            repl.handles.tr.user_input(&input);
        }
        if repl.conv.provider.model().is_empty() {
            let cancel = repl.handles.cancel.clone();
            if !model::ensure_model(&mut repl, &cancel).await {
                // Nothing was sent: the notices it would have carried, its own last, wait for the next input.
                let mut back = ahead;
                if job_notice {
                    back.push(input.clone());
                }
                repl.notices.put_back(back);
                // The job ends raised the group's widget for a turn that will not run: it settles here.
                repl.handles.tr.reset_turn();
                // No turn runs, so none reports the state that settles the host: a notice taken above no
                // longer holds it `Busy`, and only a report recomputes that (`Presenter::notice_taken`).
                repl.handles.pres.set_state(State::Idle);
                continue;
            }
        }
        // The turn starts HERE, not in `run_turn` (docs/design/busy-span.md §3.2, point 1): the input is
        // going to the model, and what comes before the request — a day roll, the compaction offer, the
        // title, the host's background answer (up to a second under cmux) — is already the turn's. The host
        // hears it and the status row's whole-turn layer rises with it (`host` module doc).
        repl.handles.pres.set_state(State::Busy);
        refresh_harness(&mut repl).await;

        // The auto-compaction offer runs on the message about to be sent, BEFORE it joins
        // the history: what it asks about is the projected occupancy, and compacting after
        // the append would summarize the very message being sent (chat/run.go:979-989).
        // The flush notice alone skips it: the flush turn runs over the threshold by design, and the
        // compaction follows it at once.
        // It prices the whole batch the turn sends: the held notices it carries as well as the input (X-84).
        if !flush {
            let batch: Vec<&str> = ahead
                .iter()
                .map(|n| n.text.as_str())
                .chain(std::iter::once(content.as_str()))
                .collect();
            crate::repl::commands::compact::offer_before_send(&mut repl, &batch).await;
        }
        // The overlay is read AFTER the offer: a compaction there refreshes a bot's memory copy, and this
        // send must carry the refreshed block — composed before, it would carry the old one and the next send
        // would change the system segment again (two cache misses where one was meant, bot-mode.md §3.4).
        let send_overlay = repl.refresh_overlay();

        // Where the turn starts: a rollback takes the notices it carried with it.
        let turn_base = repl.conv.history.len();
        for n in &ahead {
            repl.conv.history.push(Message::notice(n.text.clone()));
        }
        repl.conv.history.push(Message {
            content,
            attachments: std::mem::take(&mut repl.conv.pending),
            body: if notice { Body::Notice } else { Body::User },
        });
        let hist0 = repl.conv.history.len();
        // What the gate gets back when this turn is undone: the notices it carried, its own input last.
        let mut carried = ahead;
        if job_notice {
            carried.push(input.clone());
        }
        // Name the session NOW — before the turn, which may spend minutes in tool calls.
        repl.title_now();
        let turn_snap = repl.conv.budget.snap();

        // The code theme is refreshed BETWEEN turns (chat/run.go:1007 `applyCodeTheme`): a
        // host that knows the background tone re-shades the code blocks, the diff shades
        // and the composer; a theme flip never lands inside a streaming block.
        // (chat/theme.go `applyCodeTheme`: the hosts are asked per turn — the cmux RPC child runs
        // under its own deadline; `None` = no host knows.) Then the terminal itself is asked
        // again, through the UI loop (X-108): the OS may have switched its appearance since the
        // last turn. A terminal that does not answer keeps the pre-loop probe's answer.
        // The ask costs the turn's start one terminal round trip — a few milliseconds, and the
        // 100 ms reply deadline once, on a terminal that does not answer; after that nothing.
        let known = match pres.dark_background().await {
            Some(known) => Some(known),
            None => ui.requery_background().await,
        };
        if let Some(known) = known {
            repl.handles.dark = known;
            repl.handles.tr.set_dark(known);
            ui.set_dark_background(known);
        }
        let mut engine = TurnEngine::new(repl.turn_ctx(send_overlay, flush), root_cancel.clone());
        let outcome = match engine.run(&mut repl.conv, hist0 - turn_base).await {
            Ok(report) => report,
            Err(ui_err) => break 'main Err(ReplError::Ui(ui_err)),
        };
        // Notices steered in mid-turn go back after the carried ones when a 429 rolls the turn back; their host
        // debt was settled when they were taken, so they are handed back without settling it again (X-84).
        carried.extend(engine.take_injected());
        // Held messages go back on the queue now — the idle loop asks about each before the model reads it;
        // the flush notices are the bot's machine's to put back (`after_bot_turn`).
        let (messages, held): (Vec<_>, Vec<_>) = engine
            .take_held()
            .into_iter()
            .partition(|input| input.kind == InputKind::Message);
        for input in messages {
            ui.enqueue(input);
        }
        let mut landed = false;

        let interrupted = outcome.is_interrupted();
        let cut_short = outcome.cut_short();
        let TurnReport {
            outcome: turn_result,
            partial,
            partial_reasoning,
        } = outcome;
        match turn_result {
            Err(_) if interrupted => {
                let saved = interrupt_turn(
                    &mut repl,
                    turn_base,
                    hist0 - 1,
                    &partial,
                    &partial_reasoning,
                );
                // ESC stops automatic work until the user speaks (X-84); a turn undone whole gives its notices
                // back — they wait for that message rather than vanish.
                if !flush {
                    repl.notices
                        .settle(GateOutcome::Interrupted, tokio::time::Instant::now());
                    if !saved {
                        repl.notices.put_back(std::mem::take(&mut carried));
                    }
                }
                // A turn the interrupt kept is in the history and the log like any other, and its usage
                // counts toward the threshold: it lands (fable M2), or crossing the threshold with it would
                // skip the flush. An interrupted flush turn is still one that did not finish.
                landed = saved && !flush;
                // The user did the interrupting: back to idle, no ping (run.go:1070-1074).
                repl.handles.pres.set_state(State::Idle);
            }
            Err(failure) => {
                // A `Ui` failure broke out above; classifying one costs nothing and keeps
                // this total.
                let mut report = match &failure {
                    TurnFailure::Chat(c) => crate::repl::errors::describe_error(c),
                    TurnFailure::Ui(u) => crate::repl::errors::ErrorReport::request_failed(u),
                };
                // A 429 the ladder could not clear holds automatic work (X-84); any other failure lifts a hold.
                // An automatic turn refused again under a hold already said all this once: it leaves one dim
                // line, no second block and no second ping.
                let limit = match &failure {
                    TurnFailure::Chat(c) => rate_limit(c),
                    TurnFailure::Ui(_) => None,
                };
                let quiet = limit.is_some() && job_notice && repl.notices.rate_limited();
                if !flush {
                    let outcome = limit.map_or(GateOutcome::Failed, |l| GateOutcome::RateLimited {
                        retry_after: l.retry_after,
                        // A message from another process is not the probe: it leaves the schedule as a typed
                        // line does (X-85).
                        typed: !job_notice,
                    });
                    repl.notices.settle(outcome, tokio::time::Instant::now());
                    // The hint promises an automatic try only when there is something to try with: notices held
                    // already, or the ones this rollback hands back.
                    if limit.is_some()
                        && let Some(next) = repl.notices.next_try()
                    {
                        let waiting = repl.notices.held_len() + carried.len();
                        report.hint = crate::repl::errors::rate_limit_hint(
                            &noticegate::clock_at(next),
                            waiting > 0,
                        );
                    }
                }
                // The host hears about the failure BEFORE the red block lands (run.go:1076-1080). A failed
                // flush is not the host's business: it is best-effort, and the compaction runs anyway.
                if flush {
                    // The turn is over all the same: the status row's turn layer must not outlive it.
                    repl.handles.pres.set_state(State::Idle);
                } else {
                    repl.handles.pres.set_state(State::Error);
                    if !quiet {
                        repl.handles.pres.notify(Event {
                            kind: Kind::Failed,
                            text: report.headline.clone(),
                        });
                    }
                }
                if !quiet {
                    repl.handles
                        .tr
                        .error_block(&report.headline, &report.lines());
                }
                // A stall, a truncation or a failure after text keeps what the turn completed; anything else — or
                // a cut with nothing to keep — rolls the turn back WITH its user message, and
                // the name derived from it, so a title pass still in flight could only land a
                // name `unseed` already discards. A kept cut lands like a kept interrupt (fable M2).
                if let Some(notice) = cut_short
                    && keep_cut_short_turn(
                        &mut repl,
                        hist0 - 1,
                        &partial,
                        &partial_reasoning,
                        notice,
                    )
                {
                    landed = !flush;
                } else {
                    // A rate limit gives back the notices the rollback takes: they wait for the next try.
                    if limit.is_some() && !flush {
                        repl.notices.put_back(std::mem::take(&mut carried));
                    }
                    repl.conv.history.truncate(turn_base);
                    if repl.session.titler.unseed(&repl.conv.history) {
                        repl.session.abort_title();
                    }
                    repl.conv.ctxm.reset();
                    repl.conv.budget.restore(turn_snap);
                    repl.push_status();
                }
                if quiet && let Some(next) = repl.notices.next_try() {
                    repl.handles.tr.notice(&noticegate::still_limited_line(
                        &report.headline,
                        repl.notices.held_len(),
                        &noticegate::clock_at(next),
                    ));
                }
            }
            Ok(out) => {
                if !flush {
                    repl.notices
                        .settle(GateOutcome::Answered, tokio::time::Instant::now());
                }
                let mut amsg = Message::assistant_body(
                    out.content,
                    AssistantBody {
                        reasoning: out.reasoning,
                        // The final round's cost rides its own message (chat/run.go:1093), so
                        // a resumed session recomputes exactly what the live figures showed.
                        usage: out.usage,
                        // And its raw blocks (chat/run.go:1092-1099): a thinking block must go
                        // back on every later request that replays this turn, and a turn ending
                        // in text is the common case, not the tool-round one.
                        raw_content: out.raw_content,
                        ..AssistantBody::default()
                    },
                );
                repl.conv.ctxm.record(Some(&mut amsg));
                collect_images(
                    &repl.handles.tr,
                    usize::from(ui.width()),
                    (repl.session.images_dir)().as_deref(),
                    &out.images,
                    &mut amsg,
                );
                // The ping's text (run.go:1100-1106): the reply's first line, or `Image ready`
                // for an image-only reply — decided AFTER `collect_images` attached them.
                let digest = if amsg.content.is_empty() && !amsg.attachments.is_empty() {
                    IMAGE_READY.to_owned()
                } else {
                    notify_digest(&amsg.content)
                };
                repl.conv.history.push(amsg);
                repl.persist_turn();
                repl.conv.ctxm.reset();
                let history = std::mem::take(&mut repl.conv.history);
                repl.conv.budget.update(&history);
                repl.conv.history = history;
                repl.push_status();
                repl.handles.pres.set_state(State::Idle);
                // The flush turn is the loop talking to itself: no `Done` ping (bot-mode.md §4.3).
                if !flush {
                    repl.handles.pres.notify(Event {
                        kind: Kind::Done,
                        text: digest,
                    });
                }
                landed = true;
            }
        }
        // Whatever became of the turn, a memory write it made is on disk: it is recorded now.
        let memory_writes = repl.record_memory_writes();
        after_bot_turn(&mut repl, flush, landed, memory_writes, held).await;
    };
    // The loop is over: a background job has no one left to report to, and `background` never promised to
    // outlive iota. `kill_all` is synchronous `killpg`, so nothing depends on a task being polled again.
    repl.handles.jobs.kill_all();
    // No other process may reach a chat that is gone: the socket and the bundle's link to it are removed.
    if let Some(served) = &repl.handles.inbound {
        served.close().await;
    }
    // Go's `defer pres.Close()`: the hosts are cleared before the facade goes down.
    repl.handles.pres.close().await;
    outcome
}

/// The hold (`repl::inbound`): a message from another process, in a chat whose tools run without asking,
/// waits for the user. The chat is `NeedsInput` meanwhile — the host is pinged, and the socket refuses further
/// messages as `blocked`. `true`: the user let the model read it; otherwise it is dropped with one dim line.
async fn admit_held_message(repl: &Repl, headline: &str) -> bool {
    let h = &repl.handles;
    h.tr.notice(headline);
    h.pres.set_state(State::NeedsInput);
    h.pres.notify(Event {
        kind: Kind::NeedsInput,
        text: "A message from another process is waiting".to_owned(),
    });
    let read = h
        .ui
        .confirm(
            &h.cancel,
            "Another process sent this chat a message, and its tools run without asking. Let the model read it?",
            "Let the model read it",
            "Discard it",
        )
        .await
        .unwrap_or(false);
    h.pres.set_state(State::Idle);
    if !read {
        h.tr.notice("Message discarded: the model never saw it.");
    }
    read
}

/// The `/allow` completion rows' issuer (docs/design/allow-completion.md §7): everything [`allow::grantable`]
/// reads, and the table it goes out with. Its three moments: the chat's start and every return to the prompt
/// (the loop), and a server's status resolving — a background connect finishing or a server going down (the MCP
/// reporter's drain), a `/tools` reconnect ending.
#[derive(Clone)]
pub(crate) struct AllowRows {
    door: crate::repl::grants::Door,
    dispatch: Arc<dyn crate::tool::Dispatcher>,
    servers: Option<Arc<crate::mcp::Manager>>,
    table: Arc<Mutex<CommandTable>>,
    ui: Arc<dyn crate::ui::facade::Ui>,
    /// The agent's `agents:` name, the coordinate of [`Self::unexposed`]'s warnings.
    agent: String,
    /// What [`Self::unexposed`] has said already: each entry warns once.
    warned: Arc<Mutex<Vec<(String, String)>>>,
}

impl AllowRows {
    /// The warnings, each said once, for the `allow:` entries naming a tool a connected server does not expose
    /// (docs/design/config-allow.md §3.3): `⚠ agents.<name>.allow: server "github" has no tool "serch_issues"`.
    /// Asked on the MCP status path, when a server's tool list resolves.
    pub(crate) fn unexposed(&self) -> Vec<String> {
        let Some(servers) = &self.servers else {
            return Vec::new();
        };
        let mut warned = lock(&self.warned);
        allow::unexposed(&self.door.grants, servers)
            .into_iter()
            .filter(|found| {
                let new = !warned.contains(found);
                if new {
                    warned.push(found.clone());
                }
                new
            })
            .map(|(server, tool)| {
                format!(
                    "⚠ agents.{}.allow: server \"{server}\" has no tool \"{tool}\"",
                    self.agent
                )
            })
            .collect()
    }

    /// Recomputes the rows and re-issues the table when they changed. Both under the table's lock, so two
    /// tasks issuing at once cannot leave the older rows standing.
    pub(crate) fn issue(&self) {
        let mut table = lock(&self.table);
        let rows = allow::grantable(&self.door, &*self.dispatch, self.servers.as_deref());
        if table.set_allow(rows) {
            self.ui.set_slash_commands(table.active());
        }
    }
}

impl Repl {
    /// Recomputes the `/allow` completion rows and re-issues the command table when they changed
    /// (docs/design/allow-completion.md §7): per prompt, not per key.
    fn issue_allow_rows(&self) {
        self.allow_rows().issue();
    }

    /// What recomputes the `/allow` rows from outside the loop: the MCP reporter and a `/tools` reconnect, when a
    /// server's status resolves.
    pub(crate) fn allow_rows(&self) -> AllowRows {
        AllowRows {
            door: self.door(),
            dispatch: Arc::clone(&self.conv.dispatch),
            servers: self.handles.mcp.manager.clone(),
            table: Arc::clone(&self.handles.table),
            ui: Arc::clone(&self.handles.ui),
            agent: self.handles.footing.agent.clone(),
            warned: Arc::default(),
        }
    }

    /// The grants' door-side service over this chat's store, bundle slot and project file (if it has one).
    pub(crate) fn door(&self) -> crate::repl::grants::Door {
        crate::repl::grants::Door {
            grants: Arc::clone(&self.handles.grants),
            writer: Arc::clone(&self.session.writer),
            project: self.handles.footing.project.clone(),
        }
    }

    /// The turn's context for one message (chat/run.go:1007-1012): the shared handles plus
    /// the harness and the overlay this message composed.
    /// A bot's flush turn (`flush`) sees the memory set alone and takes no steering (bot-mode.md §3.6.1).
    fn turn_ctx(&self, overlay: String, flush: bool) -> TurnCtx {
        const MEMORY_ONLY: &[&str] = &[crate::tool::builtins::memory::REMEMBER];
        let dispatch = if flush {
            crate::tool::only(Arc::clone(&self.conv.dispatch), MEMORY_ONLY)
        } else {
            Arc::clone(&self.conv.dispatch)
        };
        TurnCtx {
            ui: Arc::clone(&self.handles.ui),
            tr: Arc::clone(&self.handles.tr),
            dispatch,
            gate: Arc::clone(&self.handles.gate),
            door: self.door(),
            harness: self.conv.harness.clone(),
            overlay,
            images_dir: Arc::clone(&self.session.images_dir),
            // A flush turn is the loop's own and never reads the notice gate (X-84).
            retries: if self.conv.image_provider {
                Retries::None
            } else if !flush && self.notices.rate_limited() {
                Retries::NoRateLimit
            } else {
                Retries::All
            },
            code_theme: code_theme_of(self.handles.dark),
            pres: Arc::clone(&self.handles.pres),
            steering: !flush,
            hold_messages: self.handles.inbound.as_ref().map(|s| s.hold().clone()),
            mounts_only: flush.then_some(MEMORY_ONLY),
        }
    }

    /// Re-prices a bot's overhead — its memory block, as the next send will carry it, and its tool definitions
    /// — for the budget's local counts (`ContextBudget::set_overhead`). Called at startup and whenever the
    /// memory copy changes. Nothing outside a bot's session.
    pub(crate) fn price_bot_overhead(&mut self) {
        let project = memory_project(&self.conv.agent);
        let Some(bot) = self.conv.bot.as_ref() else {
            return;
        };
        let block = bot.memory.block(project.as_deref());
        let tokens = self.conv.budget.counter().count(&block) + bot.tool_tokens;
        self.conv.budget.set_overhead(tokens);
    }

    /// Re-probes the agent-mode overlay for this message; the notices fire ONLY on a real
    /// change (chat/run.go:965-976; the D-27 lift, T-37). Returns the overlay text to send:
    /// the AGENTS.md chain and the skills catalog, then a bot's `<memory>` block — last, as the
    /// part that changes most often (bot-mode.md §3.4); `""` when there is none of them.
    fn refresh_overlay(&mut self) -> String {
        let content = self.refresh_agent_overlay();
        let project = memory_project(&self.conv.agent);
        let Some(bot) = self.conv.bot.as_mut() else {
            return content;
        };
        // The fourth refresh moment: an edit from outside this process, picked up before the send. The other
        // three are startup (`run`), a successful compaction and the harness's day-change re-composition
        // (`refresh_harness`) — the flush machine's `RefreshMemory`, which calls `bot.memory.reload()`.
        if bot.memory.refresh() {
            self.handles.tr.notice("MEMORY.md reloaded");
            if let Some(warn) = bot.memory.warning() {
                self.handles.tr.notice(&format!("⚠ {warn}"));
            }
            self.price_bot_overhead();
        }
        let Some(bot) = self.conv.bot.as_ref() else {
            return content;
        };
        join_overlay(content, bot.memory.block(project.as_deref()))
    }

    /// The agent-mode half of [`Self::refresh_overlay`]: `""` outside agent mode.
    fn refresh_agent_overlay(&mut self) -> String {
        let Some(o) = self.conv.overlay.as_mut() else {
            return String::new();
        };
        let (agents_changed, skills_changed) = o.refresh();
        if agents_changed {
            self.handles
                .tr
                .notice(&format!("AGENTS.md reloaded ({} files)", o.file_count()));
        }
        if skills_changed {
            // A changed catalog re-derives the completion table: the per-skill rows are
            // rebuilt and the table re-issued (completion.go:63-73, run.go:971).
            {
                let mut table = lock(&self.handles.table);
                table.set_skills(skill_entries(o.skills()));
                self.handles.ui.set_slash_commands(table.active());
            }
            self.handles
                .tr
                .notice(&format!("Skills reloaded ({} skill(s))", o.skill_count()));
            for warn in o.warnings() {
                self.handles.tr.notice(&format!("⚠ {warn}"));
            }
        }
        o.content()
    }

    /// Seeds the session's name and fires the async model pass (chat/run.go:222-251
    /// `titleNow`).
    ///
    /// The placeholder lands SYNCHRONOUSLY; the model pass runs while the turn streams, on
    /// the title provider (the conversation's is mid-call, and its per-call state is not
    /// safe for a concurrent request). No title provider leaves the placeholder standing.
    fn title_now(&mut self) {
        let Some((first_user, generation)) = self.session.titler.seed(&self.conv.history) else {
            return;
        };
        let Some(tp) = self.session.title_provider.as_ref().map(Arc::clone) else {
            return;
        };
        let model = self.conv.provider.model().to_owned();
        // The ceiling the chat runs under rides along like the model (X-68): the title instance is built
        // from the endpoint alone, untuned, and an endpoint that only accepts a lower `max_tokens:` than the
        // dialect's default would refuse every title. Only the ceiling: the title keeps its own effort.
        let ceiling = self
            .conv
            .provider
            .as_max_tokens_tunable()
            .map(|t| t.max_tokens());
        let titler = Arc::clone(&self.session.titler);
        let cancel = self.handles.cancel.child_token();
        self.session.title_task = Some(tokio::spawn(async move {
            let mut guard = tp.lock().await;
            guard.set_model(model);
            if let Some(ceiling) = ceiling
                && let Some(t) = guard.as_max_tokens_tunable()
            {
                t.set_max_tokens(ceiling);
            }
            let name = tokio::time::timeout(
                TITLE_TIMEOUT,
                generate_title_text(&cancel, &**guard, &first_user),
            )
            .await
            .unwrap_or_default();
            drop(guard);
            titler.land(generation, &name);
        }));
    }
}

/// A bot's bookkeeping once a turn is over (bot-mode.md §3.6.1); nothing outside a bot's session. The flush
/// machine decides (`repl::bot`), [`bot_perform`] does: after the flush turn the compaction runs at once; after
/// any other turn that landed at the (snoozed) threshold the flush notice is queued; flush notices the turn's
/// steering took off the queue go back on it while one is still owed.
async fn after_bot_turn(
    repl: &mut Repl,
    flush: bool,
    landed: bool,
    writes: u32,
    held: Vec<crate::ui::facade::Input>,
) {
    let over = repl
        .conv
        .budget
        .should_offer_compact(0, repl.conv.compact_declined);
    let Some(bot) = repl.conv.bot.as_mut() else {
        return;
    };
    let actions = bot.flush.step(BotEvent::TurnEnded {
        flush,
        landed,
        writes,
        over,
    });
    bot_perform(repl, actions, held, "").await;
}

/// Before every turn: the harness says today's `date:` and the write roots in force now. On the first turn of a
/// new day (bot-mode.md §2.5), or the first after the live directory grants changed — a directory granted in the
/// last turn's dialog, a session switch, a grant gone stale — the harness is re-composed: the system segment
/// changes, so the prompt cache misses once per change, never per turn. A bot's memory copy is refreshed in the
/// same breath as a new day (§3.4's third moment), so the two changes cost one miss, not two.
async fn refresh_harness(repl: &mut Repl) {
    let today = repl.conv.harness_inputs.today();
    let roots = repl.handles.grants.roots();
    let new_day = today != repl.conv.harness_day;
    if !new_day && roots == repl.conv.harness_roots {
        return;
    }
    repl.conv.harness =
        repl.conv
            .harness_inputs
            .compose(&today, repl.handles.pres.environment(), &roots);
    repl.conv.harness_day = today;
    repl.conv.harness_roots = roots;
    if !new_day {
        return;
    }
    let Some(bot) = repl.conv.bot.as_mut() else {
        return;
    };
    let actions = bot.flush.step(BotEvent::DayChanged);
    bot_perform(repl, actions, Vec::new(), "").await;
}

/// A flush notice is the next input. `true`: run it as the flush turn. `false`: drop it — the compaction it
/// was queued for already happened, or this is not a bot's session at all.
async fn bot_notice_arrived(repl: &mut Repl) -> bool {
    let Some(bot) = repl.conv.bot.as_mut() else {
        return false;
    };
    let actions = bot.flush.step(BotEvent::NoticeArrived);
    bot_perform(repl, actions, Vec::new(), "").await
}

/// Carries out, in order, what a bot's flush machine answered (`repl::bot`, bot-mode.md §3.6.1, §4.1): the
/// machine decides, this only does. `held` are the flush notices a turn's steering took off the queue
/// ([`BotAction::Requeue`] puts them back); `error` is a failed compaction's text ([`BotAction::Alarm`] names
/// it). `false`: the input at hand is dropped ([`BotAction::DropNotice`]). Nothing outside a bot's session.
pub(crate) async fn bot_perform(
    repl: &mut Repl,
    actions: Vec<BotAction>,
    mut held: Vec<crate::ui::facade::Input>,
    error: &str,
) -> bool {
    let mut keep = true;
    for action in actions {
        match action {
            BotAction::QueueFlush => {
                let Some(bot) = repl.conv.bot.as_ref() else {
                    continue;
                };
                let consolidate = crate::agents::memory::soft_warning(bot.memory.current().len);
                repl.handles.ui.enqueue(crate::ui::facade::Input {
                    display: crate::repl::bot::FLUSH_HEADLINE.to_owned(),
                    text: crate::repl::bot::flush_notice(consolidate.as_deref()),
                    kind: InputKind::Notice,
                });
            }
            BotAction::Requeue => {
                for input in std::mem::take(&mut held) {
                    repl.handles.ui.enqueue(input);
                }
            }
            BotAction::DropNotice => keep = false,
            // Boxed: a compaction's outcome comes back through here.
            BotAction::Compact => {
                Box::pin(crate::repl::commands::compact::compact_now(repl, "", false)).await;
            }
            BotAction::RefreshMemory => {
                let Some(bot) = repl.conv.bot.as_mut() else {
                    continue;
                };
                bot.memory.reload();
                if let Some(warn) = bot.memory.warning() {
                    repl.handles.tr.notice(&format!("⚠ {warn}"));
                }
                repl.price_bot_overhead();
            }
            BotAction::Alarm => {
                let Some(bot) = repl.conv.bot.as_ref() else {
                    continue;
                };
                let text = format!("bot {}: compaction failing — {error}", bot.name);
                repl.handles.pres.set_state(State::Error);
                repl.handles.pres.notify(Event {
                    kind: Kind::Failed,
                    text,
                });
            }
            // The next attempt — and the next flush — waits for the usage to grow by 5% of the window.
            BotAction::Snooze => repl.conv.compact_declined = repl.conv.budget.used(),
        }
    }
    keep
}

/// The panic test hook (debug builds only — a release binary cannot be made to panic from outside):
/// typing the value of `IOTA_TEST_PANIC` panics the run right here, so the L4 suite can prove that the
/// panic hook hands the terminal back before the panic is reported (tui-plan S4). Nothing else in the
/// tree can panic under the lint wall.
#[cfg(debug_assertions)]
fn test_panic(line: &str) {
    assert!(
        std::env::var_os("IOTA_TEST_PANIC").is_none_or(|v| v != line),
        "IOTA_TEST_PANIC: the test hook asked for a panic"
    );
}

/// Whether the user typed `/exit` (with or without an argument, as `/status` takes one). Never a notice or a
/// message from another process: those skip the dispatch chain, and no socket may quit the chat.
fn is_exit(input: &Input) -> bool {
    !input.kind.is_notice() && match_cmd(input.text.trim(), "/exit").is_some()
}

/// The next input for the loop, and whether the notice gate let it out (`true`: a held notice, the probe of a
/// rate-limit hold — DIVERGENCES X-84). The facade's error when the session ends (`Interrupted`: an idle
/// Ctrl+C / Ctrl+D; `Closed`; `Cancelled` with the run's root token cancelled).
///
/// The prompt is always read, even past the gate's deadline: anything already submitted or queued is served
/// by the read before the revoke behind it (the mailbox is FIFO), so a due probe never overtakes the user.
/// With notices held under a rate limit, a timer cancels the read's own child token at the deadline; the
/// facade's acknowledged revoke hands back any input that won that race, and only a read revoked with
/// nothing delivered (`UiError::Cancelled`) — the session still live — admits the probe. An idle Ctrl+C or a
/// closed facade answers with its own error and ends the session as before, whatever the timer did.
async fn next_input(repl: &mut Repl, root: &CancellationToken) -> Result<(Input, bool), UiError> {
    let ui = Arc::clone(&repl.handles.ui);
    loop {
        let deadline = repl.notices.deadline();
        let wait = root.child_token();
        let timer = deadline.map(|at| {
            let wait = wait.clone();
            tokio::spawn(async move {
                tokio::time::sleep_until(at).await;
                wait.cancel();
            })
        });
        let got = ui.read_input(&wait).await;
        if let Some(t) = timer {
            t.abort();
        }
        match got {
            Ok(input) => return Ok((input, false)),
            Err(UiError::Cancelled) if !root.is_cancelled() && !ui.done().is_cancelled() => {
                if deadline.is_none_or(|at| at > tokio::time::Instant::now()) {
                    continue;
                }
                // The newest is the probe's input; the rest go ahead of it, oldest first, at the message path.
                let mut held = repl.notices.take_held();
                let n = held.len();
                let Some(newest) = held.pop() else { continue };
                repl.handles.tr.notice(&noticegate::probe_line(n));
                repl.notices.put_back(held);
                return Ok((newest, true));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Puts a job's notice aside under the current hold: one dim line says what it waits for, and the host is
/// settled now — no turn follows to do it.
fn put_notice_aside(repl: &mut Repl, input: Input) {
    if let Some(hold) = repl.notices.hold() {
        repl.handles.tr.notice(&noticegate::held_line(
            &input.display,
            hold,
            noticegate::clock_at,
        ));
    }
    repl.notices.put_aside(input);
    repl.handles.pres.notice_held();
}

/// Applies the three-state interrupt table and its bookkeeping (chat/run.go:281-307
/// `interruptTurn`).
///
/// The user did the interrupting, so this is not an error path: no red block, no
/// notification. A discarded turn hands its attachments BACK — cancelling a send must not
/// silently strip the file the user attached — and gives the session name back with them.
///
/// `true` when the turn was kept (and saved), `false` when it was discarded whole.
fn interrupt_turn(
    repl: &mut Repl,
    base: usize,
    watermark: usize,
    partial: &str,
    partial_reasoning: &str,
) -> bool {
    let InterruptDecision {
        mut history,
        persist,
        dropped_attachments: dropped,
    } = finalize_interrupt(
        std::mem::take(&mut repl.conv.history),
        watermark,
        partial,
        partial_reasoning,
    );
    // The notices the turn carried ahead of its input sit between `base` and `watermark`: a discarded turn
    // takes them with it (the caller gives them back to the gate).
    if !persist {
        history.truncate(base);
    }
    repl.conv.history = history;
    // Calls the interrupt left unanswered are answered now, before the turn is saved and before any notice
    // follows it: behind a notice they would sit mid-history, where no reload can repair them — and the
    // next send carries this history too.
    if persist {
        crate::session::repair_tail(&mut repl.conv.history);
    }
    repl.handles.tr.notice("Interrupted.");
    if !dropped.is_empty() {
        let n = dropped.len();
        let mut kept = dropped;
        kept.append(&mut repl.conv.pending);
        repl.conv.pending = kept;
        repl.handles
            .tr
            .notice(&format!("{n} attachment(s) kept for your next message."));
    }
    if persist {
        // The title pass keeps running: the message it names survives, and nothing waits on
        // it (`SessionSlot::abort_title`).
        repl.persist_turn();
    } else {
        // A discarded turn gives its name back, so its pass could only land a name nobody keeps:
        // it goes, and its request with it. A later turn's discard leaves the first message —
        // and a pass still naming the session after it — alone.
        if repl.session.titler.unseed(&repl.conv.history) {
            repl.session.abort_title();
        }
    }
    rebudget_kept_turn(repl, watermark, persist);
    persist
}

/// Keeps what a turn cut short completed — a stall (`LlmError::StreamIdle`, the stream idle
/// bound), a truncation (`ChatError::Truncated`, X-69) or a failure after the round's text
/// (`ChatError::AfterOutput`, X-82) — the interrupt table's kept branches,
/// under the error the caller already showed: the completed tool rounds stay (their side
/// effects happened, and a history without them would have the model run them again), and a
/// stall's or a failure's partial text lands as an assistant message marked cut short. A truncation has no
/// partial: its round RETURNED, and the tool loop already kept its text the same way, with the
/// round's raw blocks and cost.
/// Returns `false`, touching nothing, when there is nothing to keep — the plain rollback then
/// runs. The cut stays an error (red block, `State::Error`, no retry); only the bookkeeping
/// follows ESC's — all of it: unanswered calls answered before the save, the rounds' measured
/// usage kept for a bot's threshold, and the caller counts the turn as landed. `notice` says
/// what was kept ([`TurnReport::cut_short`](crate::repl::turn::TurnReport::cut_short)).
fn keep_cut_short_turn(
    repl: &mut Repl,
    watermark: usize,
    partial: &str,
    partial_reasoning: &str,
    notice: &str,
) -> bool {
    let InterruptDecision {
        history, persist, ..
    } = finalize_interrupt(
        repl.conv.history.clone(),
        watermark,
        partial,
        partial_reasoning,
    );
    if !persist {
        return false;
    }
    repl.conv.history = history;
    crate::session::repair_tail(&mut repl.conv.history);
    repl.handles.tr.notice(notice);
    repl.persist_turn();
    rebudget_kept_turn(repl, watermark, true);
    true
}

/// Re-derives the budget and the status row from the history a cut-short turn left; `persist`
/// says whether the turn was kept, `watermark` where it starts.
fn rebudget_kept_turn(repl: &mut Repl, watermark: usize, persist: bool) {
    repl.conv.ctxm.reset();
    let history = std::mem::take(&mut repl.conv.history);
    // A kept turn keeps what its rounds measured: a bot's threshold check reads it (fable M2).
    if persist {
        repl.conv.budget.update_kept(&history, watermark);
    } else {
        repl.conv.budget.update(&history);
    }
    repl.conv.history = history;
    repl.push_status();
}
