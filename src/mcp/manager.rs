//! The MCP manager (mcp/manager.go:65-474): 30 s connect fan-out with a deterministic config-order merge, the live
//! namespaced tool view, call routing and close. Implements `crate::tool::Dispatcher`. With it, the two things
//! only it produces: the wire-name composition (`mcp__<segment>__<tool>`, manager.go:82-155) and the per-server
//! status snapshot (manager.go:32-55) that `servers()` reports and the hosts print.
//!
//! Lock discipline: `state` is a `std::sync::RwLock` that is never held across an `.await` — `call_tool` clones the
//! `Session` `Arc` and drops the guard before calling; `close` takes the sessions out under the write lock and closes
//! them outside it.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};

use crate::BoxFuture;
use crate::app::env::ChildEnv;
use crate::app::env::Env;
use crate::mcp::auth::LoginState;
use crate::mcp::config::{AuthMode, ServerConfig, endpoint_of, expand_server_config};
use crate::provider::model::{JsonObject, ToolDef};
use crate::sync::{read, write};
use crate::text::truncate_to_char_boundary;
use crate::tool::context::RunCtx;
use crate::tool::error::ToolError;
use crate::tool::grants::{McpTool, ServerId, ToolKey};
use crate::tool::{Dispatcher, Owner, PrefixOf, ToolOutput, ToolResult};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::mcp::error::McpError;
use crate::mcp::transport::{CLOSE_TIMEOUT, Session, connect_one};
use crate::text::human_duration;

/// Default per-server connect deadline (handshake + `tools/list`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Default deadline of one `tools/call` to a stdio server (an entry's `tool_timeout_sec` overrides it). A BACKSTOP
/// for a server that stopped answering without closing the connection — a wrapper still holding the pipe after
/// the real server died (docs/design/mcp-child-death-research.md §2.6) — not a speed limit: 30 minutes is three
/// times Gemini CLI's 10 and six times Codex's 300 s, so a long build or crawl is not cut off, while a headless
/// run or a bot, which have no ESC, still get their turn back (X-78).
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_mins(30);

/// Default deadline of one `tools/call` to an HTTP server (an entry's `tool_timeout_sec` overrides it): Codex's
/// 300 s, a hard limit that progress does not extend (X-78).
pub const DEFAULT_HTTP_CALL_TIMEOUT: Duration = Duration::from_secs(300);

/// How long one `tools/call` to this server may go unanswered: its `tool_timeout_sec`, else the default of its
/// transport — [`DEFAULT_HTTP_CALL_TIMEOUT`] with a `url`, [`DEFAULT_CALL_TIMEOUT`] for a stdio server.
pub(crate) fn call_timeout(cfg: &ServerConfig) -> Duration {
    let default = if cfg.url.is_empty() {
        DEFAULT_CALL_TIMEOUT
    } else {
        DEFAULT_HTTP_CALL_TIMEOUT
    };
    cfg.tool_timeout_sec.map_or(default, Duration::from_secs)
}

/// Default cap on the captured stderr of a stdio server (64 KiB, DIVERGENCES I-05).
pub const DEFAULT_STDERR_CAP: usize = 64 * 1024;

/// The failure text of a connect the run's cancellation abandoned.
const CONNECT_INTERRUPTED: &str = "interrupted while connecting";

/// `clientInfo.name` sent in the `initialize` handshake.
pub(crate) const CLIENT_NAME: &str = "iota";

/// `clientInfo.version` sent in the `initialize` handshake: the release, the same constant `--version`
/// prints (`app::VERSION`) — until 2026-09-15 this was a literal `"1.0.0"` that every server was told
/// regardless of the release.
pub(crate) const CLIENT_VERSION: &str = crate::app::VERSION;

// ---- wire names (mcp/manager.go:82-155): `mcp__<segment>__<tool>` with sanitisation, a 64-byte cap and a
// sha256 disambiguation suffix. Pure functions.

/// Maximum length of a wire tool name.
pub const WIRE_NAME_MAX_LEN: usize = 64;

/// Prefix of every MCP wire tool name.
pub(crate) const WIRE_NAME_PREFIX: &str = "mcp__";

/// Segment used when sanitisation leaves nothing.
pub(crate) const EMPTY_SEGMENT: &str = "srv";

/// Length of the disambiguation suffix: `'_'` plus 8 lowercase hex digits (4 bytes of sha256).
const SUFFIX_LEN: usize = 9;

/// Lowercase hex alphabet of the disambiguation suffix (Go `hex.EncodeToString`).
const HEX: [u8; 16] = *b"0123456789abcdef";

/// `[A-Za-z0-9]` kept; any other char (one per Unicode scalar) → `'_'` with runs collapsed; trim `'_'`; empty →
/// `"srv"`.
pub fn sanitize_name_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_underscore = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            prev_underscore = false;
            out.push(c);
        } else {
            if prev_underscore {
                continue;
            }
            prev_underscore = true;
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        EMPTY_SEGMENT.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `base = "mcp__" + segment + "__"`; `wire = base + sanitize(tool)`; if `wire == base + tool && len <= 64` → `wire`;
/// else `suffix = "_" + lowercase hex of sha256(base + RAW tool)[..4]`; if `len(wire) + 9 > 64` → `wire[..55]`;
/// `wire + suffix`.
pub(crate) fn compose_wire_name(segment: &str, tool: &str) -> String {
    let base = format!("{WIRE_NAME_PREFIX}{segment}__");
    let raw = format!("{base}{tool}");
    let mut wire = format!("{base}{}", sanitize_name_segment(tool));
    if wire == raw && wire.len() <= WIRE_NAME_MAX_LEN {
        return wire;
    }
    let digest = Sha256::digest(raw.as_bytes());
    let mut suffix = String::with_capacity(SUFFIX_LEN);
    suffix.push('_');
    for byte in &digest[..4] {
        suffix.push(char::from(HEX[usize::from(byte >> 4)]));
        suffix.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    if wire.len() + suffix.len() > WIRE_NAME_MAX_LEN {
        // Go slices bytes; the sanitised wire is ASCII for every sanitised segment, so the boundary-safe cut is the
        // same cut — it only differs (and avoids a panic) for an unsanitised non-ASCII segment.
        let cut = truncate_to_char_boundary(&wire, WIRE_NAME_MAX_LEN - suffix.len()).len();
        wire.truncate(cut);
    }
    wire.push_str(&suffix);
    wire
}

/// `compose_wire_name(sanitize_name_segment(server), tool)`.
pub fn wire_tool_name(server: &str, tool: &str) -> String {
    compose_wire_name(&sanitize_name_segment(server), tool)
}

// ---- the per-server status (mcp/manager.go:32-55): what `Manager::servers()` reports and what the host prints
// as `Warning: mcp server <name>: <err>` — and, per skipped duplicate, `Warning: mcp server <name>: duplicate
// wire tool name <wire>, skipping` (DIVERGENCES X-29).

/// Where one configured server is. Until 2026-09-15 this was `pending: bool` + `connected: bool` +
/// `err: Option<String>`, four combinations of which meant nothing (phase5-plan §1 5c).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServerState {
    /// Connect still in flight (from `Manager::new` until the result is merged).
    #[default]
    Connecting,
    /// Handshake and `tools/list` succeeded.
    Connected {
        /// Sanitised, de-duplicated name segment of its wire names (`assign_segment`).
        segment: String,
    },
    /// The connect failed: the `McpError` text.
    Failed(String),
    /// It connected, then a call found the connection gone — the server exited (X-78). Its tools stay
    /// listed and keep their wire names (`segment`); calls to them fail with a sentence that says so. Also
    /// reached without a call: a snapshot ([`Manager::servers`]) that finds the connection closed takes the
    /// same step, and so does a [`Manager::reconnect`] that fails for a server that had tools. Only a
    /// reconnect that works leaves this state — `/tools` offers one on the server's page.
    Down {
        /// The segment its wire names were registered under.
        segment: String,
        /// Why: `crate::mcp::explain::exited`'s text (the summary, then the tail of its stderr), or — after a
        /// reconnect that failed — that failure's text.
        reason: String,
    },
    /// A [`Manager::reconnect`] is running for a server that had tools (connected or down): the old session
    /// is closed, its tools stay listed under their wire names (`segment`) until the new connect lands, and a
    /// call meanwhile is told so. A server with no tools reconnects through `Connecting`.
    Reconnecting {
        /// The segment its wire names were registered under.
        segment: String,
    },
}

/// The status of one configured MCP server, index-aligned with the manager's configs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerStatus {
    /// Configured server name.
    pub name: String,
    /// `endpoint_of(expanded config)`: the URL, or the command line.
    pub endpoint: String,
    /// Connecting, connected or failed.
    pub state: ServerState,
    /// Number of tools advertised by the server.
    pub tool_count: usize,
    /// Raw (un-namespaced) tool names.
    pub tools: Vec<String>,
    /// Wire names the merge SKIPPED because an earlier tool already registered them (the first registration
    /// wins, manager.go:303-335). A server listing the same tool twice is the realistic way to get one; the host
    /// turns each into a user-visible warning (DIVERGENCES X-29).
    pub duplicates: Vec<String>,
    /// How the server is authenticated, as the run applies it ([`ServerConfig::effective_auth`]): `oauth`,
    /// `none`, or `auto` — discovered.
    pub auth: AuthMode,
    /// Whether the server itself asked for a login: a connect the handshake answered 401/403, a stored login
    /// it rejected, or a logout that took its token away. What makes an `auto` server with no token file show
    /// a login state (`not logged in`) instead of none at all.
    pub login_required: bool,
    /// Where the server's tokens stand, read off the store when the snapshot is taken: always for an `oauth`
    /// server; for an `auto` one when a token file says (`logged in`, `expired`) or the server asked
    /// (`login_required` → `not logged in`); `None` for a `none` server and an `auto` one nobody has heard
    /// from.
    pub login: Option<LoginState>,
}

impl ServerStatus {
    /// Handshake and `tools/list` succeeded.
    pub fn connected(&self) -> bool {
        matches!(self.state, ServerState::Connected { .. })
    }

    /// The failure text, when the connect failed or the server went down: the summary line, then the detail
    /// lines.
    pub fn error(&self) -> Option<&str> {
        match &self.state {
            ServerState::Failed(err) | ServerState::Down { reason: err, .. } => Some(err),
            _ => None,
        }
    }

    /// The failure's summary — what happened and what to do, the one line a notice prints — and its detail
    /// lines (the cause chain, a stdio server's stderr), which only the outlets with room show
    /// (`crate::mcp::explain`). `None` unless the connect failed.
    pub fn failure(&self) -> Option<(&str, Vec<&str>)> {
        self.error().map(crate::mcp::explain::split)
    }

    /// The wire-name segment; `""` unless connected (or down, or reconnecting: its tools keep their names).
    pub fn segment(&self) -> &str {
        match &self.state {
            ServerState::Connected { segment }
            | ServerState::Down { segment, .. }
            | ServerState::Reconnecting { segment } => segment,
            _ => "",
        }
    }

    /// The wire names the raw `tools` registered under, in the same order — the
    /// `wire name → server` oracle `/tools` sorts the tools by. Empty unless connected, down or reconnecting
    /// (a down server's tools stay listed, X-78).
    pub fn wire_names(&self) -> Vec<String> {
        let segment = self.segment();
        if segment.is_empty() {
            return Vec::new();
        }
        self.tools
            .iter()
            .map(|raw| compose_wire_name(segment, raw))
            .collect()
    }

    /// `"mcp__<segment>__"` when connected, down or reconnecting, else `""`.
    pub fn wire_prefix(&self) -> String {
        match self.segment() {
            "" => String::new(),
            segment => format!("{WIRE_NAME_PREFIX}{segment}__"),
        }
    }

    /// The NON-FATAL warnings a host prints for this server, one line per skipped duplicate and without any
    /// prefix — the connect failure is `err`, reported on its own. Both outlets print exactly these lines:
    /// `Warning: mcp server <name>: <line>` on the headless stderr, `⚠ MCP <name>: <line>` in the transcript.
    pub fn warnings(&self) -> Vec<String> {
        self.duplicates
            .iter()
            .map(|wire| format!("duplicate wire tool name {wire}, skipping"))
            .collect()
    }
}

/// What [`Manager::detail`] reports of one server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerDetail {
    /// A stdio (command) server, else an HTTP one.
    pub stdio: bool,
    /// How long one of its calls may go unanswered (`tool_timeout_sec`, else its transport's default).
    pub call_timeout: Duration,
    /// What a stdio server has written to stderr so far (the kept tail); empty for HTTP or no session.
    pub stderr: String,
}

/// Construction-time knobs of a `Manager`.
#[derive(Clone)]
pub struct ManagerOptions {
    /// Per-server connect deadline; `Elapsed` → `McpError::Timeout(connect_timeout)`.
    pub connect_timeout: Duration,
    /// HTTP client shared by every streamable-HTTP transport (built AFTER the TLS provider is installed).
    pub http: reqwest::Client,
    /// `clientInfo` of the `initialize` handshake.
    pub client_info: rmcp::model::Implementation,
    /// Cap on the captured stderr of a stdio server.
    pub stderr_cap: usize,
    /// The environment every config is expanded with (`expand_server_config`) before connecting.
    pub env: Env,
    /// What every stdio server is spawned without — the hosts' knowledge (`crate::host::child_env`); empty
    /// unless the command sets it.
    pub child_env: ChildEnv,
    /// Whether this run has a project level (`cmd::project_file`, docs/design/grants.md §4.2) — what
    /// [`unattended_refusal`](crate::tool::Dispatcher::unattended_refusal) may advise: `/allow … project` only
    /// where it can work. False unless the command says so.
    pub project: bool,
}

impl ManagerOptions {
    /// 30 s connect timeout, `iota/<CARGO_PKG_VERSION>` client info, 64 KiB stderr cap.
    pub fn new(http: reqwest::Client, env: Env) -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            http,
            client_info: rmcp::model::Implementation::new(CLIENT_NAME, CLIENT_VERSION),
            stderr_cap: DEFAULT_STDERR_CAP,
            env,
            child_env: ChildEnv::default(),
            project: false,
        }
    }
}

/// Connects to the configured servers, namespaces their tools and routes calls.
pub struct Manager {
    /// Server configs in CONFIG order (config-file servers sorted by name, then `--mcp` flags).
    configs: Vec<ServerConfig>,
    /// Construction-time knobs.
    opts: ManagerOptions,
    /// Mutable view; never held across an `.await`.
    state: RwLock<State>,
    /// Where a server that goes down mid-session is announced: the channel
    /// [`connect_background`](Self::connect_background) returned, kept open for the life of the manager
    /// (X-78) — however the startup went, since a server that failed it can be reconnected from `/tools` and
    /// go down later. `None` in a headless run, whose only reader of a failure is the model.
    notices: std::sync::Mutex<Option<tokio::sync::mpsc::Sender<ServerStatus>>>,
}

/// The manager's mutable view.
#[derive(Default)]
pub(crate) struct State {
    /// Live sessions; `None` once closed. Indexed by `ToolTarget::session`.
    pub(crate) sessions: Vec<Option<Arc<dyn Session>>>,
    /// Namespaced tool definitions in merge order.
    pub(crate) tools: Vec<ToolDef>,
    /// Wire name → owning session + raw name.
    pub(crate) tool_index: HashMap<String, ToolTarget>,
    /// Segments already assigned (collision → `{base}_{n}` from n = 2).
    pub(crate) segments: HashSet<String>,
    /// Statuses index-aligned with the configs.
    pub(crate) servers: Vec<ServerStatus>,
    /// Config index → `sessions` index, for every server that is connected; what a reconnect detaches.
    pub(crate) session_of: HashMap<usize, usize>,
    /// Wire prefix by server name, filled at merge — the FIRST connected server of a name, as the status
    /// scan it replaced answered (`prefix_of`).
    pub(crate) prefix_by_name: HashMap<String, String>,
}

impl State {
    /// manager.go:274-285 — reserves the sanitised name, or the first free `{base}_{n}` from n = 2.
    fn assign_segment(&mut self, name: &str) -> String {
        let base = sanitize_name_segment(name);
        let mut seg = base.clone();
        let mut n = 2;
        while self.segments.contains(&seg) {
            seg = format!("{base}_{n}");
            n += 1;
        }
        self.segments.insert(seg.clone());
        seg
    }
}

/// Where a wire tool name routes.
pub(crate) struct ToolTarget {
    /// Index into `State::sessions`.
    pub(crate) session: usize,
    /// Index into the configs (and `State::servers`) of the server that owns it — what a call that finds the
    /// connection gone marks down.
    pub(crate) config: usize,
    /// The configured name of the server that owns it — what a failed call's text names.
    pub(crate) server: String,
    /// The raw (un-namespaced) tool name the server expects.
    pub(crate) raw: String,
}

/// Outcome of one server's connect attempt, merged by `Manager::merge_result`.
pub enum ServerResult {
    /// The connect failed; `status.state` is the `Failed` text.
    Failed(ServerStatus),
    /// The handshake and `tools/list` succeeded.
    Connected {
        /// Status with its tools; the `Connected` state (and its segment) is assigned at merge time.
        status: ServerStatus,
        /// The live connection.
        session: Arc<dyn Session>,
        /// Raw tool definitions (`name` un-namespaced, `deferred: false`).
        tools: Vec<ToolDef>,
    },
}

impl Manager {
    /// Does NOT connect. Seeds `servers[i] = {name, endpoint: endpoint_of(expanded), Connecting}` index-aligned
    /// with `configs`.
    pub fn new(configs: Vec<ServerConfig>, opts: ManagerOptions) -> Arc<Manager> {
        let servers = configs
            .iter()
            .map(|cfg| ServerStatus {
                name: cfg.name.clone(),
                endpoint: endpoint_of(&expand_server_config(cfg, &opts.env)),
                auth: cfg.effective_auth(),
                ..ServerStatus::default()
            })
            .collect();
        Arc::new(Self {
            configs,
            opts,
            state: RwLock::new(State {
                servers,
                ..State::default()
            }),
            notices: std::sync::Mutex::new(None),
        })
    }

    /// Headless entry (Go `ConnectWait`): `JoinSet` fan-out, per-server `timeout(connect_timeout, connect_one)`;
    /// results merged in CONFIG index order; returns the resolved statuses (index-aligned).
    pub async fn connect_all(self: &Arc<Self>, cancel: &CancellationToken) -> Vec<ServerStatus> {
        let mut set = JoinSet::new();
        let mut task_index = HashMap::with_capacity(self.configs.len());
        for i in 0..self.configs.len() {
            let this = Arc::clone(self);
            let cancel = cancel.clone();
            let handle = set.spawn(async move { (i, this.connect_indexed(i, &cancel).await) });
            task_index.insert(handle.id(), i);
        }

        let mut results: Vec<Option<ServerResult>> = self.configs.iter().map(|_| None).collect();
        while let Some(joined) = set.join_next().await {
            // A connect task that panicked or was aborted is one more kind of connect failure; `task_index` maps its
            // id back to the config slot.
            let resolved = match joined {
                Ok((i, r)) => Some((i, r)),
                Err(e) => task_index.get(&e.id()).map(|&i| {
                    (
                        i,
                        ServerResult::Failed(
                            self.failed_status(i, &McpError::Connect(e.to_string())),
                        ),
                    )
                }),
            };
            if let Some((i, r)) = resolved
                && let Some(slot) = results.get_mut(i)
            {
                *slot = Some(r);
            }
        }
        for (i, r) in results.into_iter().enumerate() {
            let r = r.unwrap_or_else(|| {
                ServerResult::Failed(
                    self.failed_status(i, &McpError::Connect("task vanished".to_owned())),
                )
            });
            self.merge_result(i, r);
        }
        self.servers()
    }

    /// Interactive entry (Go `Connect`, manager.go:197-208): starts every server's connect concurrently, one
    /// task each, and returns IMMEDIATELY so a cold `npx` server overlaps the model/session selection instead of
    /// blocking it. Each result is merged the moment it lands — its tools join the live set at once — and the
    /// resolved status is sent on the returned receiver (an empty config list closes it before the caller can
    /// poll).
    ///
    /// The channel is buffered to twice the server count, so neither a connect task nor a server going down
    /// ever waits on a late consumer; the binary maps the statuses to `crate::repl::McpEvent` and the loop
    /// reports the failures once the transcript exists (`TUI_DESIGN` §8.2.7). The manager keeps a sender for
    /// as long as it lives: a server that goes down mid-session is announced on the same channel, once
    /// (X-78) — including one that failed at startup and was reconnected from `/tools` since. So the channel
    /// closes when the manager is dropped (at once when there is no server). Until 2026-10-16 the sender was
    /// let go when every startup connect failed, and such a server's death went unannounced.
    pub fn connect_background(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> tokio::sync::mpsc::Receiver<ServerStatus> {
        let (tx, rx) = tokio::sync::mpsc::channel(2 * self.configs.len().max(1));
        if !self.configs.is_empty() {
            *crate::sync::lock(&self.notices) = Some(tx.clone());
        }
        for i in 0..self.configs.len() {
            let this = Arc::clone(self);
            let cancel = cancel.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = this.connect_indexed(i, &cancel).await;
                let status = this.merge_result(i, result);
                // A receiver dropped before every server resolved is not an error: the run moved on.
                let _ = tx.send(status).await;
            });
        }
        rx
    }

    /// manager.go:244-252 — one server's attempt under the deadline and the run token, as a `ServerResult`.
    async fn connect_indexed(&self, i: usize, cancel: &CancellationToken) -> ServerResult {
        let Some(cfg) = self.configs.get(i) else {
            return ServerResult::Failed(
                self.failed_status(i, &McpError::Connect("no such server".to_owned())),
            );
        };
        let attempt = tokio::time::timeout(self.opts.connect_timeout, connect_one(cfg, &self.opts));
        let outcome = tokio::select! {
            r = attempt => r,
            () = cancel.cancelled() => {
                return ServerResult::Failed(self.failed_status(i, &McpError::Connect(CONNECT_INTERRUPTED.to_owned())));
            }
        };
        match outcome {
            Ok(Ok((session, tools))) => {
                let mut status = self.seed_status(i);
                status.tool_count = tools.len();
                status.tools = tools.iter().map(|t| t.name.clone()).collect();
                ServerResult::Connected {
                    status,
                    session,
                    tools,
                }
            }
            Ok(Err(e)) => ServerResult::Failed(self.failed_status(i, &e)),
            Err(_elapsed) => ServerResult::Failed(self.failed_status(
                i,
                &McpError::Timeout(crate::mcp::explain::timeout(
                    &expand_server_config(cfg, &self.opts.env),
                    &human_duration(self.opts.connect_timeout),
                )),
            )),
        }
    }

    /// `{name, endpoint, auth}` of server `i` as seeded by `new` (state `Connecting`, no tools).
    fn seed_status(&self, i: usize) -> ServerStatus {
        let st = read(&self.state);
        st.servers
            .get(i)
            .map(|s| ServerStatus {
                name: s.name.clone(),
                endpoint: s.endpoint.clone(),
                auth: s.auth,
                ..ServerStatus::default()
            })
            .unwrap_or_default()
    }

    /// The seeded status of server `i`, `Failed` with the error text; a `NotLoggedIn` or a `LoginRejected` is
    /// the server asking for a login, which the status remembers.
    fn failed_status(&self, i: usize, err: &McpError) -> ServerStatus {
        let mut status = self.seed_status(i);
        status.state = ServerState::Failed(err.to_string());
        status.login_required =
            matches!(err, McpError::NotLoggedIn(_) | McpError::LoginRejected(_));
        status
    }

    /// Snapshot of every server's status (index-aligned with the configs). A server's `login` is read off
    /// its token file here, so a live view (`/tools`, on its 500 ms refresh) sees a login or
    /// logout as it happens: an `oauth` server always has one; an `auto` server has one when the file says
    /// so, or — with no usable file — when the server asked for a login (`login_required`); a `none` server
    /// never.
    ///
    /// A connected server whose connection has closed — a stdio server killed while nobody was calling it — is
    /// marked down first (`mark_down_now`), so the snapshot never shows a dead server
    /// as connected (X-78; Codex checks `is_transport_closed` on its status queries the same way).
    pub fn servers(&self) -> Vec<ServerStatus> {
        let gone: Vec<(usize, Arc<dyn Session>)> = {
            let st = read(&self.state);
            st.session_of
                .iter()
                .filter(|(i, _)| st.servers.get(**i).is_some_and(ServerStatus::connected))
                .filter_map(|(i, s)| st.sessions.get(*s).cloned().flatten().map(|s| (*i, s)))
                .filter(|(_, s)| s.is_closed())
                .collect()
        };
        for (i, session) in gone {
            self.mark_down_now(i, &session.stderr_snapshot());
        }
        let mut servers = read(&self.state).servers.clone();
        for (status, cfg) in servers.iter_mut().zip(&self.configs) {
            let stored = || {
                self.token_store(cfg)
                    .map_or(LoginState::NotLoggedIn, |store| store.status())
            };
            status.login = match status.auth {
                AuthMode::Oauth => Some(stored()),
                AuthMode::Auto => match stored() {
                    LoginState::NotLoggedIn if !status.login_required => None,
                    state => Some(state),
                },
                AuthMode::None => None,
            };
        }
        servers
    }

    /// The token store of a server (`None` without a home directory).
    fn token_store(&self, cfg: &ServerConfig) -> Option<crate::mcp::auth::TokenStore> {
        let expanded = expand_server_config(cfg, &self.opts.env);
        crate::mcp::auth::TokenStore::for_server(&self.opts.env.dirs, &cfg.name, &expanded.url)
    }

    /// The config index of the FIRST server called `name`.
    fn index_of(&self, name: &str) -> Option<usize> {
        self.configs.iter().position(|c| c.name == name)
    }

    /// What `/tools` shows on server `i`'s page beyond its status: how it is reached, its call deadline, and —
    /// for a stdio server with a live session — what it has written to stderr so far (the kept tail).
    /// `None` = no such server.
    pub fn detail(&self, i: usize) -> Option<ServerDetail> {
        let cfg = self.configs.get(i)?;
        let stderr = {
            let st = read(&self.state);
            st.session_of
                .get(&i)
                .and_then(|s| st.sessions.get(*s).cloned().flatten())
        }
        .map(|session| session.stderr_snapshot())
        .unwrap_or_default();
        Some(ServerDetail {
            stdio: cfg.url.is_empty(),
            call_timeout: call_timeout(cfg),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }

    /// The config of the server called `name`, as declared (not expanded).
    pub fn config_of(&self, name: &str) -> Option<&ServerConfig> {
        self.index_of(name).and_then(|i| self.configs.get(i))
    }

    /// Connects server `name` again — after a login, a death, or a failure the user has since fixed — under
    /// the same deadline as the first attempt. The old session is closed first (one copy of the server at a
    /// time); its tools stay listed meanwhile (`Reconnecting`). Then, by outcome:
    ///
    /// - it connects: the old tools, index entries, segment and prefix are taken out and the new ones
    ///   merged as any connect is — `Connected`, normally under the same segment;
    /// - it fails, and the server had tools (it was connected or down): `Down`, with this failure's text as
    ///   the reason and the tools, wire names and prefix exactly as they were — the tool array does not
    ///   change under the model (X-78: a dead server's tools are not taken out);
    /// - it fails, and the server had none (it failed at startup, or waits for a login): `Failed`, as at
    ///   startup.
    ///
    /// `None` = no such server.
    pub async fn reconnect(&self, name: &str) -> Option<ServerStatus> {
        let i = self.index_of(name)?;
        let (old, before) = {
            let mut st = write(&self.state);
            let old = st
                .session_of
                .get(&i)
                .copied()
                .and_then(|s| st.sessions.get_mut(s).and_then(Option::take));
            let slot = st.servers.get_mut(i)?;
            let before = slot.clone();
            match before.segment() {
                "" => {
                    slot.state = ServerState::Connecting;
                    slot.tools.clear();
                    slot.tool_count = 0;
                    slot.duplicates.clear();
                }
                segment => {
                    slot.state = ServerState::Reconnecting {
                        segment: segment.to_owned(),
                    };
                }
            }
            (old, before)
        };
        if let Some(session) = old {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
        }
        let result = self.connect_indexed(i, &CancellationToken::new()).await;
        match result {
            ServerResult::Failed(failed) if !before.segment().is_empty() => {
                let mut st = write(&self.state);
                let slot = st.servers.get_mut(i)?;
                *slot = ServerStatus {
                    state: ServerState::Down {
                        segment: before.segment().to_owned(),
                        reason: failed.error().unwrap_or_default().to_owned(),
                    },
                    login_required: failed.login_required,
                    ..before
                };
                Some(slot.clone())
            }
            result => {
                self.detach(i).await;
                Some(self.merge_result(i, result))
            }
        }
    }

    /// Takes server `i` out of the live set: its session (closed outside the lock), its tools and their index
    /// entries, its segment and its prefix. A server that was never connected has nothing to take.
    async fn detach(&self, i: usize) {
        let session = {
            let mut st = write(&self.state);
            let Some(session_idx) = st.session_of.remove(&i) else {
                return;
            };
            let session = st.sessions.get_mut(session_idx).and_then(Option::take);
            let removed: HashSet<String> = st
                .tool_index
                .iter()
                .filter(|(_, t)| t.session == session_idx)
                .map(|(wire, _)| wire.clone())
                .collect();
            st.tool_index.retain(|wire, _| !removed.contains(wire));
            st.tools.retain(|t| !removed.contains(&t.name));
            let owned = st
                .servers
                .get(i)
                .map(|status| (status.segment().to_owned(), status.name.clone()));
            if let Some((segment, name)) = owned {
                if !segment.is_empty() {
                    st.segments.remove(&segment);
                }
                st.prefix_by_name.remove(&name);
            }
            session
        };
        if let Some(session) = session {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await;
        }
    }

    /// `iota mcp login`'s flow for server `name`, driven from inside a run — the in-session entry, kept for the
    /// config toolset (brain page `config-tools`) now that the chat has no `/mcp login` (X-42): the browser,
    /// the loopback callback, the store — then [`reconnect`](Self::reconnect). `report` receives the flow's
    /// steps (the URL to open) as lines. `Err` is the text to show; `Ok` is the reconnected status.
    pub async fn login(
        &self,
        name: &str,
        report: &mut dyn FnMut(String),
        cancel: &CancellationToken,
    ) -> Result<ServerStatus, String> {
        let cfg = self
            .config_of(name)
            .ok_or_else(|| format!("no MCP server named {name:?} in this run"))?;
        if let Some(reason) = cfg.login_refusal() {
            return Err(format!("{name} {reason}"));
        }
        let expanded = expand_server_config(cfg, &self.opts.env);
        let store = self
            .token_store(cfg)
            .ok_or_else(|| "no home directory to keep the token in".to_owned())?;
        // Boxed: the flow's future (a manager, a session, the listener) is large, and this one sits inside
        // the REPL loop's — `clippy::large_futures` keeps that one under its cap.
        let outcome = Box::pin(crate::mcp::auth::login(
            crate::mcp::auth::LoginRequest {
                name,
                url: &expanded.url,
                http: self.opts.http.clone(),
                store,
                browser: crate::mcp::auth::Browser::Open(self.opts.env.clone()),
                paste: None,
                cancel,
                client_id: Some(expanded.client_id.clone()).filter(|s| !s.is_empty()),
                client_secret: Some(expanded.client_secret.clone()).filter(|s| !s.is_empty()),
                redirect_port: expanded.redirect_port,
            },
            &mut |step| {
                if let Some(line) = crate::mcp::auth::step_line(&step) {
                    report(line);
                }
            },
        ))
        .await
        .map_err(|e| e.to_string())?;
        report(crate::mcp::auth::logged_in_line(name, &outcome));
        self.reconnect(name)
            .await
            .ok_or_else(|| format!("no MCP server named {name:?} in this run"))
    }

    /// `iota mcp logout`'s flow for server `name` from a run: the tokens are forgotten (revoked when the
    /// server allows), and the server's live session — which still holds the token — is taken down and left
    /// in the "not logged in" state (an `auto` server keeps showing that state: it had a login, so it asks
    /// for one). `Ok(text)` is the line to show.
    pub async fn logout(&self, name: &str) -> Result<String, String> {
        let i = self
            .index_of(name)
            .ok_or_else(|| format!("no MCP server named {name:?} in this run"))?;
        let cfg = &self.configs[i];
        if let Some(reason) = cfg.login_refusal() {
            return Err(format!("{name} {reason}"));
        }
        let store = self
            .token_store(cfg)
            .ok_or_else(|| "no home directory to keep the token in".to_owned())?;
        let had = crate::mcp::auth::logout(&self.opts.http, &store)
            .await
            .map_err(|e| format!("logout {name}: {e}"))?;
        self.detach(i).await;
        {
            let mut st = write(&self.state);
            if let Some(slot) = st.servers.get_mut(i) {
                slot.state = ServerState::Failed(crate::mcp::auth::not_logged_in(name));
                slot.login_required = true;
                slot.tools.clear();
                slot.tool_count = 0;
                slot.duplicates.clear();
            }
        }
        Ok(if had {
            format!("logged out of {name} (forgot {})", store.path().display())
        } else {
            format!("not logged in to {name} (nothing to forget)")
        })
    }

    /// Server `i` was found gone by a call: `Connected` becomes `Down` — its tools and wire names stay, its
    /// error is `explain::exited`'s text with the tail of its stderr — and the change is announced once on the
    /// notice channel, where the chat's reporter prints `⚠ MCP <name>: <summary> · details in /tools` (X-78).
    /// A server already down, or never connected, is left as it is: two calls that fail together announce it
    /// once.
    async fn mark_down(&self, i: usize, session: &dyn Session) {
        // Read the stderr BEFORE taking the lock: the wait for the pipe's EOF is an `.await`.
        let stderr = session.stderr_tail().await;
        self.mark_down_now(i, &stderr);
    }

    /// [`mark_down`](Self::mark_down) with the stderr already read — what a snapshot does, which cannot wait.
    fn mark_down_now(&self, i: usize, stderr: &[u8]) {
        let Some(cfg) = self.configs.get(i) else {
            return;
        };
        let reason =
            crate::mcp::explain::exited(&expand_server_config(cfg, &self.opts.env), stderr)
                .into_text();
        let announced = {
            let mut st = write(&self.state);
            let Some(slot) = st.servers.get_mut(i) else {
                return;
            };
            let ServerState::Connected { segment } = &slot.state else {
                return;
            };
            slot.state = ServerState::Down {
                segment: segment.clone(),
                reason,
            };
            slot.clone()
        };
        let sender = crate::sync::lock(&self.notices).clone();
        if let Some(tx) = sender {
            // Buffered for every server twice over: a full channel is a reporter long gone, not a wait.
            let _ = tx.try_send(announced);
        }
    }

    /// The sentence a call to server `i` gets once it is down.
    fn down_call(&self, i: usize) -> String {
        self.configs.get(i).map_or_else(
            || McpError::Disconnected.to_string(),
            crate::mcp::explain::down_call,
        )
    }

    /// `crate::tool::PrefixOf` — one lookup in the name → prefix table `merge_result` fills (`""` for a name
    /// no connected server has); queried lazily per call. Until 2026-09-15 every call scanned `servers()`.
    pub fn prefix_of(self: &Arc<Self>) -> PrefixOf {
        let manager = Arc::clone(self);
        Arc::new(move |name: &str| {
            let st = read(&manager.state);
            st.prefix_by_name.get(name).cloned().unwrap_or_default()
        })
    }

    /// Takes the sessions under the write lock (leaving `None`), clears the tool index, then closes each outside the
    /// lock with `timeout(10 s, ..)`. Idempotent.
    pub async fn close(&self) {
        let sessions: Vec<Arc<dyn Session>> = {
            let mut st = write(&self.state);
            st.tool_index.clear();
            st.tools.clear();
            st.sessions.iter_mut().filter_map(Option::take).collect()
        };
        futures::future::join_all(
            sessions
                .iter()
                .map(|s| tokio::time::timeout(CLOSE_TIMEOUT, s.close())),
        )
        .await;
    }

    /// manager.go:303-335 — the test seam. `Failed` → `servers[idx] = status`; `Connected` → session index =
    /// position among connected; `segment = assign_segment(name)` (`sanitize_name_segment`, then `{base}_{n}`
    /// from n = 2); for each tool: `wire = compose_wire_name(&segment, raw)`; duplicate → skipped (first wins)
    /// and recorded in `status.duplicates` for the host to warn about; else push + index; `servers[idx] =
    /// status`, now `Connected { segment }`. Returns the merged status, which is what
    /// [`connect_background`](Self::connect_background) publishes.
    ///
    /// The duplicate used to be a `tracing::warn!` — which no subscriber received and which `release_max_level_off`
    /// compiled out of the shipped binary, so no user ever saw it (DIVERGENCES X-29). Warnings meant for the user
    /// travel in the status now; `tracing` is the developer's diagnostic channel (`IOTA_LOG`).
    pub(crate) fn merge_result(&self, idx: usize, r: ServerResult) -> ServerStatus {
        let mut st = write(&self.state);
        let status = match r {
            ServerResult::Failed(status) => status,
            ServerResult::Connected {
                mut status,
                session,
                tools,
            } => {
                let session_idx = st.sessions.len();
                st.sessions.push(Some(session));
                st.session_of.insert(idx, session_idx);
                let segment = st.assign_segment(&status.name);
                for td in tools {
                    let raw = td.name;
                    let wire = compose_wire_name(&segment, &raw);
                    if st.tool_index.contains_key(&wire) {
                        status.duplicates.push(wire);
                        continue;
                    }
                    st.tools.push(ToolDef {
                        name: wire.clone(),
                        ..td
                    });
                    st.tool_index.insert(
                        wire,
                        ToolTarget {
                            session: session_idx,
                            config: idx,
                            server: status.name.clone(),
                            raw,
                        },
                    );
                }
                status.state = ServerState::Connected { segment };
                st.prefix_by_name
                    .entry(status.name.clone())
                    .or_insert_with(|| status.wire_prefix());
                status
            }
        };
        if let Some(slot) = st.servers.get_mut(idx) {
            slot.clone_from(&status);
        }
        status
    }
}

/// Why a call is answered without calling: the server's state.
enum Unavailable {
    Down,
    Reconnecting,
}

impl Manager {
    /// The config of the server that owns wire name `name`, and the tool's raw name; `None` when no server
    /// routes it.
    fn server_of(&self, name: &str) -> Option<(&ServerConfig, String)> {
        let (config, raw) = {
            let st = read(&self.state);
            let t = st.tool_index.get(name)?;
            (t.config, t.raw.clone())
        };
        Some((self.configs.get(config)?, raw))
    }

    /// The servers called `name` that are connected now: each one's identity in a grant and its tools — raw name and description, in the server's order — what `/allow
    /// <server>:<tool>` resolves against and its completion rows show. More than one only for `--mcp` servers
    /// sharing an `argv[0]` (or one beside an entry of that name).
    pub fn connected_named(&self, name: &str) -> Vec<ConnectedServer> {
        let st = read(&self.state);
        st.servers
            .iter()
            .zip(&self.configs)
            .enumerate()
            .filter(|(_, (status, cfg))| status.connected() && cfg.name == name)
            .map(|(i, (status, cfg))| {
                // The descriptions are the merged definitions' (a duplicate the merge skipped has none).
                let described: HashMap<&str, &str> = st
                    .tools
                    .iter()
                    .filter_map(|td| {
                        let t = st.tool_index.get(&td.name)?;
                        (t.config == i).then_some((t.raw.as_str(), td.description.as_str()))
                    })
                    .collect();
                ConnectedServer {
                    id: server_id(cfg),
                    tools: status
                        .tools
                        .iter()
                        .map(|raw| ConnectedTool {
                            name: raw.clone(),
                            description: described
                                .get(raw.as_str())
                                .map_or_else(String::new, |d| (*d).to_owned()),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    /// The names of the servers connected now, each once, in config order.
    pub fn connected_names(&self) -> Vec<String> {
        let st = read(&self.state);
        let mut names: Vec<String> = Vec::new();
        for (status, cfg) in st.servers.iter().zip(&self.configs) {
            if status.connected() && !names.contains(&cfg.name) {
                names.push(cfg.name.clone());
            }
        }
        names
    }
}

/// One connected server as `/allow` sees it ([`Manager::connected_named`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedServer {
    /// Its identity in a grant.
    pub id: ServerId,
    /// Its tools, in the server's order.
    pub tools: Vec<ConnectedTool>,
}

/// One tool of a [`ConnectedServer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedTool {
    /// Its raw (un-namespaced) name.
    pub name: String,
    /// Its description, as the server wrote it.
    pub description: String,
}

/// A server's identity in a grant: an entry's CONFIGURED name, or a `--mcp` server's whole flag value — never
/// the wire segment, which is sanitized and suffixed by connect order (docs/design/mcp-tool-naming.md).
pub fn server_id(cfg: &ServerConfig) -> ServerId {
    cfg.flag
        .clone()
        .map_or_else(|| ServerId::Config(cfg.name.clone()), ServerId::Flag)
}

/// `word` as one POSIX shell word: in single quotes, a `'` inside written `'\''`.
fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl Owner for Manager {
    /// One `tool_index` lookup under the read lock — never a `tools()` clone. Empty after `close`, like
    /// the index.
    fn owns(&self, name: &str) -> bool {
        read(&self.state).tool_index.contains_key(name)
    }
}

impl Dispatcher for Manager {
    /// Clone of the namespaced tool list under the read lock.
    fn tools(&self) -> Vec<ToolDef> {
        read(&self.state).tools.clone()
    }

    fn as_owner(&self) -> Option<&dyn Owner> {
        Some(self)
    }

    /// Every call of a server's tool is of a kind that asks — whatever the tool's name, description or
    /// annotations claim (nothing about it is read as proof that it is safe); whether it does is the grant
    /// store's to say, at any level (an agent's `allow:`, `--allow`, the session, the project). Per tool, not
    /// per call: a grant ([`grant_key`](Dispatcher::grant_key)) covers the tool or its server. A name this
    /// manager does not route (the deferring wrapper's `search_tools`, a closed manager) asks nothing.
    fn requires_approval(&self, name: &str, _args: Option<&JsonObject>) -> bool {
        self.server_of(name).is_some()
    }

    /// The server's identity ([`server_id`]) and the tool's raw name; a name this manager does not route is
    /// keyed as a built-in, as the default.
    fn grant_key(&self, name: &str) -> ToolKey {
        self.server_of(name).map_or_else(
            || ToolKey::Builtin(name.to_owned()),
            |(cfg, raw)| ToolKey::Mcp {
                server: server_id(cfg),
                tool: McpTool::Named(raw),
            },
        )
    }

    /// The tool's server and what would let its calls run here (the outside-write refusal's shape): `--allow
    /// <server>:<tool>` — a `--mcp` server's whole spec, quoted — and, for an entry, the agent's `allow:`; in a
    /// run with a project ([`ManagerOptions::project`]), also a project grant made from a chat, which a later
    /// unattended run inherits. A run without one is never told to relay `/allow … project`: it is refused there.
    fn unattended_refusal(&self, name: &str) -> Option<String> {
        let (cfg, raw) = self.server_of(name)?;
        let server = &cfg.name;
        let mut ways = vec![match &cfg.flag {
            Some(spec) => format!("pass --allow {}", single_quoted(&format!("{spec}:{raw}"))),
            None => format!("pass --allow {server}:{raw}"),
        }];
        if cfg.flag.is_none() {
            ways.push("list it in the agent's `allow:`".to_owned());
        }
        if self.opts.project {
            ways.push(format!(
                "allow it for the project from a chat (/allow {server}:{raw} project)"
            ));
        }
        let last = ways.pop().unwrap_or_default();
        let ways = if ways.is_empty() {
            last
        } else {
            format!("{}, or {last}", ways.join(", "))
        };
        Some(format!(
            "{name} was not executed: the tools of MCP server \"{server}\" need the user's approval, which \
             this non-interactive run cannot ask for; {ways}."
        ))
    }

    /// Looks up the target, clones the `Session` `Arc`, DROPS the lock, then calls. Unknown or closed →
    /// `ToolError::UnknownTool`; `McpError` → `ToolError::Transport`, its text led by `MCP server "<name>": `
    /// so the model and the transcript know whose call failed; cancelled → `ToolError::Cancelled`. A server
    /// that is down is not called at all, and a call that finds the connection gone marks it down
    /// (`mark_down`): both answer `explain::down_call`'s sentence (X-78). No other
    /// capability.
    fn call_tool<'a>(
        &'a self,
        cx: &'a RunCtx,
        name: &'a str,
        args: JsonObject,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            // A server that is down or reconnecting has no session to call (a down one may still hold its
            // dead one): its state answers.
            let target = {
                let st = read(&self.state);
                st.tool_index.get(name).and_then(|t| {
                    let unavailable = st.servers.get(t.config).and_then(|s| match s.state {
                        ServerState::Down { .. } => Some(Unavailable::Down),
                        ServerState::Reconnecting { .. } => Some(Unavailable::Reconnecting),
                        _ => None,
                    });
                    let session = st.sessions.get(t.session).cloned().flatten();
                    (unavailable.is_some() || session.is_some()).then(|| {
                        (
                            session,
                            t.raw.clone(),
                            t.server.clone(),
                            t.config,
                            unavailable,
                        )
                    })
                })
            };
            let Some((session, raw, server, config, unavailable)) = target else {
                return Err(ToolError::UnknownTool(name.to_owned()));
            };
            if cx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let failed = |reason: String| {
                Err(ToolError::Transport(Box::new(McpError::Call(format!(
                    "MCP server \"{server}\": {reason}"
                )))))
            };
            let session = match (unavailable, session) {
                (Some(Unavailable::Down), _) => return failed(self.down_call(config)),
                (Some(Unavailable::Reconnecting), _) => {
                    return failed(crate::mcp::explain::reconnecting_call().to_owned());
                }
                (None, Some(session)) => session,
                (None, None) => return Err(ToolError::UnknownTool(name.to_owned())),
            };
            match session.call_tool(&cx.cancel, &raw, args).await {
                Ok((text, is_error)) => Ok(ToolOutput { text, is_error }),
                Err(_) if cx.cancel.is_cancelled() => Err(ToolError::Cancelled),
                Err(McpError::Disconnected) => {
                    self.mark_down(config, &*session).await;
                    failed(self.down_call(config))
                }
                Err(e) => failed(e.to_string()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use crate::provider::model::{JsonObject, ToolDef};
    use crate::tool::Dispatcher;
    use crate::tool::context::RunCtx;
    use crate::tool::error::ToolError;
    use pretty_assertions::assert_eq;
    use tokio_util::sync::CancellationToken;

    use super::{Manager, ServerResult, ServerState, ServerStatus};
    use crate::mcp::config::ServerConfig;
    use crate::mcp::testutil::{EchoSession, echo_server, options};
    use crate::mcp::transport::Session;

    /// A manager over `n` pending stdio configs named `names[i]` (never connected; the tests drive `merge_result`).
    fn manager(names: &[&str]) -> Arc<Manager> {
        let configs = names
            .iter()
            .map(|name| ServerConfig {
                name: (*name).to_owned(),
                command: "true".to_owned(),
                ..ServerConfig::default()
            })
            .collect();
        Manager::new(configs, options())
    }

    /// X-78: 5 minutes for an HTTP server, 30 for a stdio one, `tool_timeout_sec` over either — read through
    /// [`Manager::detail`], whose value `/tools` shows.
    #[test]
    fn the_call_deadline_goes_by_the_transport_unless_the_entry_sets_it() {
        let http = ServerConfig {
            url: "https://mcp.example/mcp".to_owned(),
            ..ServerConfig::default()
        };
        let stdio = ServerConfig {
            command: "true".to_owned(),
            ..ServerConfig::default()
        };
        for (cfg, secs, shown) in [
            (&http, None, "5 minutes"),
            (&stdio, None, "30 minutes"),
            (&http, Some(3600), "1 hour"),
            (&stdio, Some(90), "90 seconds"),
        ] {
            let cfg = ServerConfig {
                tool_timeout_sec: secs,
                ..cfg.clone()
            };
            let m = Manager::new(vec![cfg], options());
            let detail = m.detail(0).expect("the server");
            assert_eq!(crate::text::human_duration(detail.call_timeout), shown);
        }
    }

    fn connected(name: &str, session: Arc<dyn Session>, tools: Vec<ToolDef>) -> ServerResult {
        ServerResult::Connected {
            status: ServerStatus {
                name: name.to_owned(),
                tool_count: tools.len(),
                tools: tools.iter().map(|t| t.name.clone()).collect(),
                ..ServerStatus::default()
            },
            session,
            tools,
        }
    }

    fn echo_def(description: &str) -> ToolDef {
        ToolDef {
            name: "echo".to_owned(),
            description: description.to_owned(),
            input_schema: None,
            deferred: false,
        }
    }

    async fn call(m: &Manager, wire: &str) -> Result<(String, bool), ToolError> {
        let cx = RunCtx::new(CancellationToken::new());
        m.call_tool(&cx, wire, JsonObject::new())
            .await
            .map(|o| (o.text, o.is_error))
    }

    /// Every tool of a server is of a kind that asks, whatever the call's arguments, and the store alone decides
    /// whether it does: nothing held asks; a `<server>:<tool>` at any level runs that tool and no other; a
    /// `<server>:*` runs every one. A name the manager does not route asks nothing (the deferring wrapper's
    /// `search_tools` reaches it). A `--mcp` server asks the same way.
    #[test]
    fn every_tool_of_a_server_asks_until_the_store_holds_it() {
        use crate::mcp::testutil::approval_manager;
        use crate::tool::approval::{Gate, gate};
        use crate::tool::grants::{GrantSet, Grants, Level, McpTool, ServerId, ToolKey};
        let args = JsonObject::new();
        let (m, _) = approval_manager();
        let key = |tool: McpTool| ToolKey::Mcp {
            server: ServerId::Config("srv".to_owned()),
            tool,
        };
        let runs =
            |grants: &Grants, wire: &str| matches!(gate(&*m, grants, wire, &args), Gate::Run);

        for wire in ["mcp__srv__push", "mcp__srv__pull"] {
            assert!(m.requires_approval(wire, None), "{wire}");
            assert!(m.requires_approval(wire, Some(&args)), "{wire}");
            assert_eq!(m.approval_subject(wire, &args), None, "a tool-wide grant");
            assert!(!runs(&Grants::default(), wire), "nothing held: {wire}");
        }
        assert!(!m.requires_approval("search_tools", Some(&args)));
        assert!(!m.requires_approval("mcp__other__push", None));
        assert!(
            !m.supports_parallel("mcp__srv__push", Some(&args)),
            "never batched past the gate"
        );
        assert_eq!(m.unattended_refusal("search_tools"), None);

        // One tool, from the config (the static level): that tool runs, its sibling still asks.
        let mut one = GrantSet::default();
        one.add_tool(key(McpTool::Named("push".to_owned())));
        let statics = Grants::with_static(one);
        assert!(runs(&statics, "mcp__srv__push"));
        assert!(!runs(&statics, "mcp__srv__pull"));

        // The server's `*`, from the config: every tool runs.
        let mut every = GrantSet::default();
        every.add_tool(key(McpTool::Any));
        let statics = Grants::with_static(every);
        assert!(runs(&statics, "mcp__srv__push"));
        assert!(runs(&statics, "mcp__srv__pull"));

        // The live levels answer the same way.
        for level in [Level::Session, Level::Project] {
            let live = Grants::default();
            live.update(level, |set| set.add_tool(key(McpTool::Any)));
            assert!(runs(&live, "mcp__srv__pull"), "{level:?}");
        }

        // A `--mcp` server asks too (its refusal: `the_unattended_refusal_names_a_project_grant_only_with_a_project`).
        let flag = crate::mcp::config::parse_mcp_flag("https://mcp.example.com/mcp").expect("flag");
        let (flagged, _) = crate::mcp::testutil::approval_manager_for(flag, true);
        let wire = super::wire_tool_name("https://mcp.example.com/mcp", "push");
        assert!(flagged.requires_approval(&wire, None));
    }

    /// The unattended refusal names what would let the call run HERE (§8 of docs/design/config-allow.md):
    /// `--allow <server>:<tool>` (a `--mcp` server's whole spec, quoted as one shell word), the agent's `allow:`
    /// (an entry only — a `--mcp` server is in no config) and, only in a run with a project, the project grant a
    /// chat can make — a run without one (`mode: chat`, a root at or above the home directory) refuses
    /// `/allow … project`.
    #[test]
    fn the_unattended_refusal_names_a_project_grant_only_with_a_project() {
        use crate::mcp::testutil::approval_manager_for;
        let entry = crate::mcp::config::ServerConfig {
            name: "srv".to_owned(),
            command: "srv-bin".to_owned(),
            ..crate::mcp::config::ServerConfig::default()
        };
        let flag = crate::mcp::config::parse_mcp_flag("https://mcp.example.com/mcp").expect("flag");
        let flag_wire = super::wire_tool_name("https://mcp.example.com/mcp", "push");
        let spaced = crate::mcp::config::parse_mcp_flag("npx -y it's-srv").expect("flag");
        let spaced_wire = super::wire_tool_name("npx", "push");

        let refusal = |cfg: &crate::mcp::config::ServerConfig, project: bool, wire: &str| {
            let (m, _) = approval_manager_for(cfg.clone(), project);
            m.unattended_refusal(wire).expect("a refusal")
        };
        assert_eq!(
            refusal(&entry, true, "mcp__srv__push"),
            "mcp__srv__push was not executed: the tools of MCP server \"srv\" need the user's approval, which \
             this non-interactive run cannot ask for; pass --allow srv:push, list it in the agent's `allow:`, \
             or allow it for the project from a chat (/allow srv:push project)."
        );
        assert_eq!(
            refusal(&entry, false, "mcp__srv__push"),
            "mcp__srv__push was not executed: the tools of MCP server \"srv\" need the user's approval, which \
             this non-interactive run cannot ask for; pass --allow srv:push, or list it in the agent's `allow:`."
        );
        assert_eq!(
            refusal(&flag, true, &flag_wire),
            format!(
                "{flag_wire} was not executed: the tools of MCP server \"https://mcp.example.com/mcp\" need the \
                 user's approval, which this non-interactive run cannot ask for; pass --allow \
                 'https://mcp.example.com/mcp:push', or allow it for the project from a chat \
                 (/allow https://mcp.example.com/mcp:push project)."
            )
        );
        assert_eq!(
            refusal(&flag, false, &flag_wire),
            format!(
                "{flag_wire} was not executed: the tools of MCP server \"https://mcp.example.com/mcp\" need the \
                 user's approval, which this non-interactive run cannot ask for; pass --allow \
                 'https://mcp.example.com/mcp:push'."
            )
        );
        assert_eq!(
            refusal(&spaced, false, &spaced_wire),
            format!(
                "{spaced_wire} was not executed: the tools of MCP server \"npx\" need the user's approval, which \
                 this non-interactive run cannot ask for; pass --allow 'npx -y it'\\''s-srv:push'."
            )
        );
    }

    /// A grant names the server by its CONFIGURED name and the tool by the name the server gave it — never
    /// the wire name, whose segment is sanitized (`my-srv` → `my_srv`) and suffixed by connect order (`_2`),
    /// and whose tool part is sanitized and hashed. Two entries whose segments collide keep their own keys; a name nothing routes is a built-in's.
    #[test]
    fn the_grant_key_is_the_configured_name_and_the_raw_tool() {
        use crate::tool::grants::{McpTool, ServerId, ToolKey};

        let m = manager(&["my-srv", "my_srv"]);
        for (i, name) in ["my-srv", "my_srv"].into_iter().enumerate() {
            let tools = vec![ToolDef {
                name: "Get-Item".to_owned(),
                ..ToolDef::default()
            }];
            let session = Arc::new(EchoSession {
                id: name.to_owned(),
            });
            m.merge_result(i, connected(name, session, tools));
        }
        let wires: Vec<String> = m.tools().into_iter().map(|t| t.name).collect();
        assert_eq!(
            wires,
            [
                "mcp__my_srv__Get_Item_9280fd82",
                "mcp__my_srv_2__Get_Item_19a5d85c"
            ]
        );
        let key = |server: &str| ToolKey::Mcp {
            server: ServerId::Config(server.to_owned()),
            tool: McpTool::Named("Get-Item".to_owned()),
        };
        assert_eq!(m.grant_key(&wires[0]), key("my-srv"));
        assert_eq!(m.grant_key(&wires[1]), key("my_srv"));
        assert_eq!(
            m.grant_key("search_tools"),
            ToolKey::Builtin("search_tools".to_owned())
        );
    }

    /// A `--mcp` server is keyed by the flag's whole value: its name is only `argv[0]`, which two different
    /// servers started by `npx` share — and a grant to one must not approve the other.
    #[test]
    fn a_flag_server_is_keyed_by_its_spec() {
        use crate::tool::grants::{McpTool, ServerId, ToolKey};

        for spec in ["npx -y @acme/mcp", "npx -y @other/mcp"] {
            let cfg = crate::mcp::config::parse_mcp_flag(&format!("  {spec} ")).expect("flag");
            assert_eq!(cfg.name, "npx");
            let (m, _) = crate::mcp::testutil::approval_manager_for(cfg, true);
            assert_eq!(
                m.grant_key("mcp__npx__push"),
                ToolKey::Mcp {
                    server: ServerId::Flag(spec.to_owned()),
                    tool: McpTool::Named("push".to_owned()),
                }
            );
            let found = m.connected_named("npx");
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, ServerId::Flag(spec.to_owned()));
            let names: Vec<&str> = found[0].tools.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, ["push", "pull"]);
        }
    }

    // Go: mcp/manager_test.go:204
    #[tokio::test]
    async fn test_manager_routes_same_tool_name_across_servers() {
        let ids = ["alpha", "beta"];
        let m = manager(&ids);
        for (i, id) in ids.iter().enumerate() {
            m.merge_result(
                i,
                connected(
                    id,
                    echo_server(id).await,
                    vec![echo_def("echo back the server id")],
                ),
            );
        }

        // Both tools survive registration under distinct wire names.
        let defs = m.tools();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["mcp__alpha__echo", "mcp__beta__echo"]);
        // ServerStatus keeps raw names and carries the assigned segment.
        for s in m.servers() {
            assert_eq!(
                s.tools,
                vec!["echo"],
                "server {} should list raw tool names",
                s.name
            );
            assert_eq!(s.segment(), s.name, "server {}: assigned segment", s.name);
            assert!(s.connected());
        }

        // Each wire name reaches its own server, which sees the raw name "echo".
        for (wire, want) in [
            ("mcp__alpha__echo", "alpha:echo"),
            ("mcp__beta__echo", "beta:echo"),
        ] {
            let (text, is_err) = call(&m, wire).await.expect("call_tool");
            assert!(!is_err, "CallTool({wire}) isErr");
            assert_eq!(text, want, "CallTool({wire})");
        }

        // The raw name is not registered — only wire names are dispatchable.
        let err = call(&m, "echo").await.expect_err("raw name");
        assert!(
            matches!(err, ToolError::UnknownTool(ref n) if n == "echo"),
            "{err}"
        );
        assert_eq!(err.to_string(), "unknown tool: echo");
        m.close().await;
    }

    // Go: mcp/manager_test.go:261
    #[tokio::test]
    async fn test_manager_duplicate_server_names() {
        let ids = ["first", "second"];
        let m = manager(&["npx", "npx"]);
        for (i, id) in ids.iter().enumerate() {
            m.merge_result(
                i,
                connected("npx", echo_server(id).await, vec![echo_def("")]),
            );
        }

        let defs = m.tools();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["mcp__npx__echo", "mcp__npx_2__echo"]);
        let servers = m.servers();
        assert_eq!(servers[0].segment(), "npx");
        assert_eq!(servers[1].segment(), "npx_2");

        for (wire, want) in [
            ("mcp__npx__echo", "first:echo"),
            ("mcp__npx_2__echo", "second:echo"),
        ] {
            let (text, is_err) = call(&m, wire).await.expect("call_tool");
            assert!(!is_err, "CallTool({wire}) isErr");
            assert_eq!(text, want, "CallTool({wire})");
        }
        m.close().await;
    }

    // Go: mcp/manager_test.go:305
    #[tokio::test]
    async fn test_manager_sanitize_colliding_server_names() {
        let names = ["my-server", "my_server"];
        let m = manager(&names);
        for (i, name) in names.iter().enumerate() {
            m.merge_result(
                i,
                connected(name, echo_server(name).await, vec![echo_def("")]),
            );
        }

        let defs = m.tools();
        let got: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(got, vec!["mcp__my_server__echo", "mcp__my_server_2__echo"]);
        m.close().await;
    }

    // Go: mcp/manager_test.go:333 — the skipped duplicate travels in the status (X-29), not in a log line.
    #[test]
    fn test_manager_skips_duplicate_wire_name() {
        let m = manager(&["srv"]);
        let session: Arc<dyn Session> = Arc::new(EchoSession {
            id: "srv".to_owned(),
        });
        let merged = m.merge_result(
            0,
            connected("srv", session, vec![echo_def("first"), echo_def("second")]),
        );

        let defs = m.tools();
        assert_eq!(defs.len(), 1, "duplicate should be skipped: {defs:?}");
        assert_eq!(defs[0].name, "mcp__srv__echo");
        assert_eq!(defs[0].description, "first", "the first registration wins");
        assert_eq!(merged.duplicates, vec!["mcp__srv__echo"]);
        assert_eq!(
            merged.warnings(),
            vec!["duplicate wire tool name mcp__srv__echo, skipping"]
        );
        // The status still counts every listed tool (Go parity), and the published snapshot is the merged one.
        let s = &m.servers()[0];
        assert_eq!(s, &merged);
        assert_eq!(s.tool_count, 2);
        assert_eq!(s.tools, vec!["echo", "echo"]);
    }

    // Go: mcp/manager_test.go:367
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_manager_concurrent_merge_and_read() {
        const N: usize = 8;
        let names: Vec<String> = (0..N).map(|i| format!("srv{i}")).collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let m = manager(&name_refs);

        let stop = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        for _ in 0..4 {
            let m = Arc::clone(&m);
            let stop = Arc::clone(&stop);
            readers.push(tokio::spawn(async move {
                let cx = RunCtx::new(CancellationToken::new());
                while !stop.load(Ordering::Relaxed) {
                    let _ = m.tools();
                    let _ = m.servers();
                    let _ = m.call_tool(&cx, "mcp__srv0__echo", JsonObject::new()).await;
                    tokio::task::yield_now().await;
                }
            }));
        }

        let mut mergers = Vec::new();
        for (i, id) in names.iter().enumerate() {
            let m = Arc::clone(&m);
            let id = id.clone();
            mergers.push(tokio::spawn(async move {
                let session = echo_server(&id).await;
                m.merge_result(i, connected(&id, session, vec![echo_def("")]));
            }));
        }
        for h in mergers {
            h.await.expect("merger");
        }
        stop.store(true, Ordering::Relaxed);
        for h in readers {
            h.await.expect("reader");
        }

        // All servers resolved to connected with their tool registered.
        assert_eq!(m.tools().len(), N, "Tools() after all merges");
        for s in m.servers() {
            assert!(s.connected(), "server {}: {:?}", s.name, s.state);
        }
        let (text, _) = call(&m, "mcp__srv0__echo")
            .await
            .expect("call after merges");
        assert_eq!(text, "srv0:echo");
        m.close().await;
    }

    // DIVERGENCES D-05: after `close()` the index is cleared, so a call is `unknown tool`, never a panic.
    #[tokio::test]
    async fn call_tool_after_close_is_unknown_tool() {
        let m = manager(&["alpha"]);
        m.merge_result(
            0,
            connected("alpha", echo_server("alpha").await, vec![echo_def("")]),
        );
        let (text, _) = call(&m, "mcp__alpha__echo").await.expect("before close");
        assert_eq!(text, "alpha:echo");

        m.close().await;
        assert!(m.tools().is_empty(), "tools() is empty after close");
        let err = call(&m, "mcp__alpha__echo").await.expect_err("after close");
        assert_eq!(err.to_string(), "unknown tool: mcp__alpha__echo");
        // The status is untouched by close; a second close is a no-op.
        assert!(m.servers()[0].connected());
        m.close().await;
    }

    // A cancelled run token short-circuits to `ToolError::Cancelled` before the session is reached.
    #[tokio::test]
    async fn call_tool_with_cancelled_token_is_cancelled() {
        let m = manager(&["alpha"]);
        let session: Arc<dyn Session> = Arc::new(EchoSession {
            id: "alpha".to_owned(),
        });
        m.merge_result(0, connected("alpha", session, vec![echo_def("")]));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cx = RunCtx::new(cancel);
        let err = m
            .call_tool(&cx, "mcp__alpha__echo", JsonObject::new())
            .await
            .expect_err("cancelled");
        assert!(matches!(err, ToolError::Cancelled), "{err}");
        assert_eq!(err.to_string(), "interrupted");
    }

    // `Manager::new` seeds one `Connecting` status per config with the expanded endpoint (manager.go:171-188).
    #[test]
    fn new_seeds_pending_statuses_in_config_order() {
        let m = Manager::new(
            vec![
                ServerConfig {
                    name: "fs".to_owned(),
                    command: "npx".to_owned(),
                    args: vec!["-y".to_owned(), "srv".to_owned()],
                    ..ServerConfig::default()
                },
                ServerConfig {
                    name: "https://x/mcp".to_owned(),
                    url: "https://x/mcp".to_owned(),
                    ..ServerConfig::default()
                },
            ],
            options(),
        );
        let servers = m.servers();
        assert_eq!(
            servers,
            vec![
                ServerStatus {
                    name: "fs".to_owned(),
                    endpoint: "npx -y srv".to_owned(),
                    state: ServerState::Connecting,
                    ..ServerStatus::default()
                },
                ServerStatus {
                    name: "https://x/mcp".to_owned(),
                    endpoint: "https://x/mcp".to_owned(),
                    state: ServerState::Connecting,
                    ..ServerStatus::default()
                },
            ]
        );
        assert!(m.tools().is_empty());
        // prefix_of answers "" until the server is connected.
        let prefix_of = m.prefix_of();
        assert_eq!(prefix_of("fs"), "");
        assert_eq!(prefix_of("nope"), "");
        let session: Arc<dyn Session> = Arc::new(EchoSession {
            id: "fs".to_owned(),
        });
        m.merge_result(0, connected("fs", session, vec![echo_def("")]));
        assert_eq!(prefix_of("fs"), "mcp__fs__");
        assert_eq!(prefix_of("https://x/mcp"), "");
        // A failed merge records the error text.
        m.merge_result(
            1,
            ServerResult::Failed(ServerStatus {
                name: "https://x/mcp".to_owned(),
                endpoint: "https://x/mcp".to_owned(),
                state: ServerState::Failed("connect failed: nope".to_owned()),
                ..ServerStatus::default()
            }),
        );
        let s = &m.servers()[1];
        assert_eq!(s.error(), Some("connect failed: nope"));
        assert!(!s.connected());
        assert_eq!(s.segment(), "");
    }

    /// `connect_background` publishes EVERY server's resolved status — the shape `iota_repl`'s MCP reporter task
    /// drains (WP51) — and keeps the channel open while the manager lives, even when every server failed: one
    /// reconnected from `/tools` can still go down and be announced (X-78). The manager gone, it closes. The
    /// servers here connect to `true`, which exits before the handshake, so both resolve as failures without
    /// touching the network.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_background_forwards_every_status_and_stays_open_while_the_manager_lives() {
        let m = manager(&["alpha", "beta"]);
        let mut rx = m.connect_background(&CancellationToken::new());
        let mut names = Vec::new();
        for _ in 0..2 {
            let status = rx.recv().await.expect("a status per server");
            assert!(
                status.error().is_some(),
                "{} did not resolve as a failure: {:?}",
                status.name,
                status.state
            );
            names.push(status.name);
        }
        names.sort();
        assert_eq!(names, vec!["alpha".to_owned(), "beta".to_owned()]);
        // The merge happened under the lock, so the snapshot agrees with what the channel published.
        assert!(m.servers().iter().all(|s| s.error().is_some()));
        // Every server failed, and the channel is still open: drained, not closed.
        assert_eq!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        );
        drop(m);
        let closed = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
        assert_eq!(closed, Ok(None), "closed once the manager is gone");
    }

    /// No configured server: the receiver is closed from the start, so the reporter task ends immediately
    /// instead of parking for the life of the chat.
    #[tokio::test]
    async fn connect_background_with_no_servers_closes_at_once() {
        let m = manager(&[]);
        let mut rx = m.connect_background(&CancellationToken::new());
        assert!(rx.recv().await.is_none());
    }

    /// A session whose server is gone: every call is `Disconnected`, and its stderr ends in a traceback.
    struct GoneSession;

    impl Session for GoneSession {
        fn call_tool<'a>(
            &'a self,
            _cancel: &'a CancellationToken,
            _raw: &'a str,
            _args: JsonObject,
        ) -> crate::BoxFuture<'a, Result<(String, bool), crate::mcp::error::McpError>> {
            Box::pin(std::future::ready(Err(
                crate::mcp::error::McpError::Disconnected,
            )))
        }

        fn stderr_tail(&self) -> crate::BoxFuture<'_, Vec<u8>> {
            Box::pin(std::future::ready(
                b"serving\nTraceback (most recent call last):\nRuntimeError: database connection lost\n"
                    .to_vec(),
            ))
        }

        fn close(&self) -> crate::BoxFuture<'_, ()> {
            Box::pin(std::future::ready(()))
        }
    }

    // X-78: the first call that finds the connection gone marks the server down — the status says so, with the
    // last stderr line in its summary and the tail under it — and announces it ONCE; the tools stay listed
    // under their wire names, and every call answers the same actionable sentence without touching the
    // session again.
    #[tokio::test]
    async fn a_call_that_finds_the_server_gone_marks_it_down_once() {
        let m = manager(&["alpha"]);
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        *crate::sync::lock(&m.notices) = Some(tx);
        m.merge_result(
            0,
            connected("alpha", Arc::new(GoneSession), vec![echo_def("")]),
        );
        assert!(m.servers()[0].connected());

        let want = "MCP server \"alpha\": it has exited — its tools won't work until it is reconnected, \
                    which the user can do from /tools";
        for _ in 0..2 {
            let err = call(&m, "mcp__alpha__echo").await.expect_err("gone");
            assert_eq!(err.to_string(), want);
        }

        let status = &m.servers()[0];
        assert!(
            matches!(status.state, ServerState::Down { .. }),
            "{status:?}"
        );
        assert!(!status.connected());
        assert_eq!(
            status.failure(),
            Some((
                "exited (its last stderr line: \"RuntimeError: database connection lost\") — its tools will \
                 fail until it is reconnected from /tools",
                vec![
                    "stderr:",
                    "  serving",
                    "  Traceback (most recent call last):",
                    "  RuntimeError: database connection lost",
                ]
            ))
        );
        // Not taken out: the tools, their wire names and the prefix all stay.
        assert_eq!(
            m.tools()
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            vec!["mcp__alpha__echo"]
        );
        assert_eq!(status.wire_names(), vec!["mcp__alpha__echo"]);
        assert_eq!(status.segment(), "alpha");

        // Announced once, for two failed calls.
        let announced = rx.try_recv().expect("one notice");
        assert_eq!(announced, *status);
        assert!(rx.try_recv().is_err(), "a second notice");
    }
}
