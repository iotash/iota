//! `/tools` — the live list of where the tools come from (docs/design/tools-command.md, DIVERGENCES X-79).
//!
//! ONE list, two levels, no new surface machinery: the first level is a `List` panel with one row per
//! source — `built in` (every tool iota ships with) and then each configured MCP server in config order —
//! naming it, counting its tools and saying how it stands; Enter opens that source's page, Esc closes. The
//! page is a `View` panel: the server's details (status and why, endpoint, transport, auth, tool names,
//! call deadline, its stderr) above its tools; Enter there reconnects the server (`Manager::reconnect`, in
//! the background — the page shows it happening) and, when that finds the server needs a login, logs in to it
//! (`Manager::login`, `iota mcp login`'s flow), Esc goes back to the list with the cursor on the row it
//! came from. Both levels re-render every 500 ms, so a background connect, a server going down and a
//! reconnect all show without reopening anything.
//!
//! Until 2026-10-15 this was two read-only tabs, Tools and MCP (chat/run.go:849-860, chat/chat.go:520-669),
//! and the MCP tab was the only place a server's state was read: there is still no `/mcp` (T-23, X-42).
//!
//! The server snapshot and the manager come through [`crate::repl::McpHooks`] when the command layer wired
//! them. Without them (a build with no MCP, and most tests in this crate) the list has only `built in`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use crate::mcp::config::AuthMode;
use crate::mcp::{Manager, ServerDetail, ServerState, ServerStatus};
use crate::repl::render::mcpreport::notice_line;
use crate::repl::render::styles::{bold, dim, green, red, yellow};
use crate::repl::render::transcript::Transcript;
use crate::repl::run::{AllowRows, Repl};
use crate::sync::lock;
use crate::text::human_duration;
use crate::tool::Dispatcher;
use crate::tool::{DeferState, DeferredToolStatus};
use crate::ui::facade::{Panel, Refreshed, TabbedSpec};

/// The refresh cadence of a live panel (chat/run.go:851 `RefreshEvery`).
const REFRESH_EVERY_MS: u64 = 500;

/// The first row's name.
pub(crate) const BUILT_IN: &str = "built in";

/// How many characters of a tool's description a page shows: one line of it, the rest is the model's.
const DESC_CHARS: usize = 100;

/// How many lines of a live stdio server's stderr its page shows (a failure's detail keeps its own, longer
/// tail).
const STDERR_PAGE_LINES: usize = 10;

/// One tool as a page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolRow {
    /// The tool's own name: a built-in's, or an MCP tool's RAW name (what its server calls it).
    name: String,
    /// Its description, on one line.
    desc: String,
    /// Its deferred-loading state, when it is in a deferred group.
    defer: Option<DeferState>,
    /// A deferred tool not advertised yet (no search has loaded it).
    hidden: bool,
}

/// Every tool, sorted by where it comes from: built in, or the server (index into the snapshot) that
/// registered it.
#[derive(Debug, Default)]
struct Inventory {
    built_in: Vec<ToolRow>,
    servers: BTreeMap<usize, Vec<ToolRow>>,
}

impl Inventory {
    /// Advertised tools first, in the dispatcher's order, then the deferred ones still hidden, sorted by name.
    /// A wire name a server's status registered is that server's; everything else is built in.
    fn of(dispatch: &dyn Dispatcher, servers: &[ServerStatus]) -> Self {
        let mut owner: HashMap<String, (usize, String)> = HashMap::new();
        for (i, srv) in servers.iter().enumerate() {
            for (wire, raw) in srv.wire_names().into_iter().zip(&srv.tools) {
                owner.insert(wire, (i, raw.clone()));
            }
        }
        let group_of: HashMap<&str, usize> = servers
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name.as_str(), i))
            .collect();
        let deferred: Vec<DeferredToolStatus> = dispatch.deferred_tools();
        let defer_state: HashMap<&str, DeferState> = deferred
            .iter()
            .map(|d| (d.name.as_str(), d.state))
            .collect();

        let mut inv = Self::default();
        let defs = dispatch.tools();
        let advertised: HashSet<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        for d in &defs {
            let defer = defer_state.get(d.name.as_str()).copied();
            match owner.get(&d.name) {
                Some((i, raw)) => inv.servers.entry(*i).or_default().push(ToolRow {
                    name: raw.clone(),
                    desc: d.description.replace('\n', " "),
                    defer,
                    hidden: false,
                }),
                None => inv.built_in.push(ToolRow {
                    name: crate::tool::fmt::display_tool_name(&d.name),
                    desc: d.description.replace('\n', " "),
                    defer,
                    hidden: false,
                }),
            }
        }
        let mut hidden: Vec<&DeferredToolStatus> = deferred
            .iter()
            .filter(|d| !advertised.contains(d.name.as_str()))
            .collect();
        hidden.sort_by(|a, b| a.name.cmp(&b.name));
        for d in hidden {
            let row = |name: String| ToolRow {
                name,
                desc: d.description.replace('\n', " "),
                defer: Some(d.state),
                hidden: true,
            };
            match (owner.get(&d.name), group_of.get(d.group.as_str())) {
                (Some((i, raw)), _) => inv.servers.entry(*i).or_default().push(row(raw.clone())),
                // A deferred group the snapshot names but whose wire name it did not compose (a server not
                // connected): the group decides.
                (None, Some(i)) => inv
                    .servers
                    .entry(*i)
                    .or_default()
                    .push(row(raw_of(&d.name))),
                (None, None) => inv
                    .built_in
                    .push(row(crate::tool::fmt::display_tool_name(&d.name))),
            }
        }
        inv
    }

    fn of_server(&self, i: usize) -> &[ToolRow] {
        self.servers.get(&i).map_or(&[], Vec::as_slice)
    }
}

/// The tool part of a wire name `mcp__<segment>__<tool>`; the name itself when it is not one.
fn raw_of(wire: &str) -> String {
    wire.strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
        .map_or_else(|| wire.to_owned(), |(_, tool)| tool.to_owned())
}

/// `N tool(s)`, and the deferred tally when the source has deferred tools.
fn count(tools: &[ToolRow]) -> String {
    let n = tools.len();
    let mut text = format!("{n} tool{}", if n == 1 { "" } else { "s" });
    let deferred = tools.iter().filter(|t| t.defer.is_some()).count();
    if deferred > 0 {
        let loaded = tools
            .iter()
            .filter(|t| t.defer.is_some() && !t.hidden)
            .count();
        let _ = write!(text, " · deferred ({loaded}/{deferred} loaded)");
    }
    text
}

// ---------------------------------------------------------------- level 1: the list

/// How a server stands, as the list says it: the state word (coloured), then — for one that failed, is
/// down or waits for a login — the summary of why, X-77's words (`crate::mcp::explain`).
pub(crate) fn status_word(srv: &ServerStatus) -> String {
    match &srv.state {
        ServerState::Connecting => dim("connecting…"),
        ServerState::Reconnecting { .. } => dim("reconnecting…"),
        ServerState::Connected { .. } => green("connected"),
        ServerState::Down { .. } => {
            let (summary, _) = srv.failure().unwrap_or_default();
            format!("{}{}", red("down"), dim(&format!(": {summary}")))
        }
        ServerState::Failed(_) => {
            let (summary, _) = srv.failure().unwrap_or_default();
            if srv.login_required {
                // "needs login" already says the first half of `not logged in: run …`; a rejected login's
                // sentence stands whole.
                let what = summary.strip_prefix("not logged in: ").unwrap_or(summary);
                format!("{}{}", yellow("needs login"), dim(&format!(": {what}")))
            } else {
                format!("{}{}", red("failed"), dim(&format!(": {summary}")))
            }
        }
    }
}

/// The first level: one row per source — `built in`, then every server in config order — as
/// `<name>  <tool count>  <status>`, columns aligned; one key per row (`built in`, `server:<i>`) so the
/// cursor follows a row across a refresh; and the prompt line above them.
pub(crate) fn overview(dispatch: &dyn Dispatcher, servers: &[ServerStatus]) -> Refreshed {
    let inv = Inventory::of(dispatch, servers);
    let mut names = vec![BUILT_IN.to_owned()];
    let mut counts = vec![count(&inv.built_in)];
    let mut statuses = vec![green("available")];
    let mut keys = vec![BUILT_IN.to_owned()];
    for (i, srv) in servers.iter().enumerate() {
        names.push(srv.name.clone());
        counts.push(match srv.state {
            ServerState::Connected { .. }
            | ServerState::Down { .. }
            | ServerState::Reconnecting { .. } => count(inv.of_server(i)),
            _ => "—".to_owned(),
        });
        statuses.push(status_word(srv));
        keys.push(format!("server:{i}"));
    }
    let name_w = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    let count_w = counts.iter().map(|c| c.chars().count()).max().unwrap_or(0);
    let rows = names
        .iter()
        .zip(&counts)
        .zip(&statuses)
        .map(|((name, count), status)| {
            let pad_n = " ".repeat(name_w - name.chars().count());
            let pad_c = " ".repeat(count_w - count.chars().count());
            format!("{}{pad_n}  {}{pad_c}  {status}", bold(name), dim(count))
        })
        .collect();
    let tools: usize = inv.built_in.len() + inv.servers.values().map(Vec::len).sum::<usize>();
    let prompt = format!(
        "{} MCP server{} · {tools} tool{} · Enter: open · Esc: close",
        servers.len(),
        if servers.len() == 1 { "" } else { "s" },
        if tools == 1 { "" } else { "s" },
    );
    Refreshed {
        rows,
        keys,
        prompt: Some(prompt),
    }
}

// ---------------------------------------------------------------- level 2: a source's page

/// `label` padded to the page's label column, then `value`.
fn field(label: &str, value: &str) -> String {
    format!("{}{value}", dim(&format!("{label:<14}")))
}

/// A description on one line, cut to [`DESC_CHARS`] with an ellipsis.
fn short(desc: &str) -> String {
    let flat = desc.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(DESC_CHARS) {
        Some((cut, _)) => format!("{}…", flat[..cut].trim_end()),
        None => flat,
    }
}

/// The tool list at the foot of a page: `tools (N)`, then one row per tool — name, the first
/// [`DESC_CHARS`] characters of its description, and the deferred state when it has one (a hidden one
/// dimmed whole).
fn tool_lines(tools: &[ToolRow]) -> Vec<String> {
    let mut lines = vec![bold(&format!("tools ({})", tools.len()))];
    if tools.is_empty() {
        lines.push(dim("  (none)"));
        return lines;
    }
    let w = tools
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(0);
    for t in tools {
        let pad = " ".repeat(w - t.name.chars().count());
        let state = t
            .defer
            .map(|s| format!("  [{}]", s.as_str()))
            .unwrap_or_default();
        let desc = short(&t.desc);
        if t.hidden {
            lines.push(dim(&format!("  {}{pad}  {desc}{state}", t.name)));
        } else {
            lines.push(format!(
                "  {}{pad}  {}{}",
                t.name,
                dim(&desc),
                yellow(&state)
            ));
        }
    }
    lines
}

/// How the server authenticates, and where its login stands when it has one. A stdio server has no login
/// to speak of: `none`, as `iota mcp list` says it.
fn auth_line(srv: &ServerStatus, stdio: bool) -> String {
    if stdio {
        return "none".to_owned();
    }
    let mode = match srv.auth {
        AuthMode::Auto => "auto",
        AuthMode::Oauth => "oauth",
        AuthMode::None => "none",
    };
    match srv.login {
        Some(login) => format!("{mode} · {}", login.as_str()),
        None => mode.to_owned(),
    }
}

/// What a server's page last drew of a failure — its status word (X-77's summary with it) and the
/// detail lines under `why` — kept by the page while the server is retried, so the page keeps its rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LastFailure {
    /// The status word as [`status_word`] drew it (`failed: …`, `down: …`, `needs login: …`).
    status: String,
    /// The detail lines of why.
    why: Vec<String>,
}

impl LastFailure {
    /// What the page remembers of `srv`'s failure, when it has one.
    pub(crate) fn of(srv: &ServerStatus) -> Option<Self> {
        let (_, why) = srv.failure()?;
        Some(Self {
            status: status_word(srv),
            why: why.iter().map(|l| (*l).to_owned()).collect(),
        })
    }

    /// The memory carried into the next draw of `srv`'s page: a landed state (connected, failed, down)
    /// takes over — its own failure or none — and a retry (connecting, reconnecting) keeps what was.
    pub(crate) fn carry(last: Option<Self>, srv: &ServerStatus) -> Option<Self> {
        match srv.state {
            ServerState::Connecting | ServerState::Reconnecting { .. } => last,
            _ => Self::of(srv),
        }
    }
}

/// A server's page: what it is and how it stands, then its tools. For a server that failed or is down,
/// the WHOLE text of why — the summary, then its detail lines (the cause chain, the stderr tail); for a
/// live stdio server, the last lines it wrote to stderr. While a server with a `last` failure is being
/// retried (connecting, reconnecting), that failure stays on the page, dimmed, under the current status —
/// `why (last attempt)` — so the page has the rows it had until the attempt lands.
pub(crate) fn server_page(
    dispatch: &dyn Dispatcher,
    servers: &[ServerStatus],
    i: usize,
    detail: Option<&ServerDetail>,
    last: Option<&LastFailure>,
) -> Vec<String> {
    let Some(srv) = servers.get(i) else {
        return vec![dim("No such server.")];
    };
    let inv = Inventory::of(dispatch, servers);
    let retried = last.filter(|_| {
        matches!(
            srv.state,
            ServerState::Connecting | ServerState::Reconnecting { .. }
        )
    });
    let status = match retried {
        Some(l) => format!(
            "{}{}",
            status_word(srv),
            dim(&format!(
                " · last: {}",
                crate::text::ansi::strip_sgr(&l.status)
            ))
        ),
        None => status_word(srv),
    };
    let mut lines = vec![field("status", &status)];
    lines.push(field("endpoint", &srv.endpoint));
    if let Some(d) = detail {
        lines.push(field("transport", if d.stdio { "stdio" } else { "http" }));
    }
    lines.push(field(
        "auth",
        &auth_line(srv, detail.is_some_and(|d| d.stdio)),
    ));
    let prefix = srv.wire_prefix();
    if !prefix.is_empty() {
        lines.push(field("tool names", &format!("{prefix}<tool>")));
    }
    if let Some(d) = detail {
        lines.push(field("call timeout", &human_duration(d.call_timeout)));
    }
    if let Some(l) = retried {
        if !l.why.is_empty() {
            lines.push(String::new());
            lines.push(dim("why (last attempt)"));
            lines.extend(l.why.iter().map(|w| dim(&format!("  {w}"))));
        }
    } else if let Some((_, why)) = srv.failure() {
        if !why.is_empty() {
            lines.push(String::new());
            lines.push(bold("why"));
            lines.extend(why.iter().map(|l| dim(&format!("  {l}"))));
        }
    } else if let Some(d) = detail.filter(|d| !d.stderr.trim().is_empty()) {
        let tail: Vec<&str> = d.stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        let skip = tail.len().saturating_sub(STDERR_PAGE_LINES);
        lines.push(String::new());
        lines.push(bold(&format!(
            "stderr (last {} line{})",
            tail.len() - skip,
            if tail.len() - skip == 1 { "" } else { "s" }
        )));
        lines.extend(tail[skip..].iter().map(|l| dim(&format!("  {l}"))));
    }
    lines.push(String::new());
    lines.extend(tool_lines(inv.of_server(i)));
    lines
}

/// The `built in` page: what these tools are — the ones iota ships with, no server behind them, so no
/// endpoint and nothing to reconnect — and the list.
pub(crate) fn built_in_page(dispatch: &dyn Dispatcher, servers: &[ServerStatus]) -> Vec<String> {
    let inv = Inventory::of(dispatch, servers);
    let mut lines = vec![
        field("status", &green("available")),
        field(
            "source",
            "the tools iota ships with — no server behind them, so nothing to reconnect",
        ),
        String::new(),
    ];
    lines.extend(tool_lines(&inv.built_in));
    lines
}

// ---------------------------------------------------------------- reconnecting

/// Where one server's reconnect stands, for its page's prompt line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reconnect {
    /// `Manager::reconnect` is running.
    Running,
    /// The server needs a login: `Manager::login` is running, which ends in a reconnect of its own.
    LoggingIn,
    /// It connected, with this many tools.
    Done(usize),
    /// It did not: the summary of why (X-77's words).
    Failed(String),
}

impl Reconnect {
    /// Whether it is still under way — Enter then starts nothing.
    fn busy(&self) -> bool {
        matches!(self, Self::Running | Self::LoggingIn)
    }
}

/// The reconnects of one `/tools`, by server index; the background task writes, the page's refresh reads.
type Reconnects = Arc<Mutex<HashMap<usize, Reconnect>>>;

/// The failure each server's page last drew, by server index ([`LastFailure`]); the page's refresh keeps it.
type LastFailures = Arc<Mutex<HashMap<usize, LastFailure>>>;

/// A server page's prompt line: the keys, and how the last reconnect from this `/tools` went.
pub(crate) fn page_prompt(can_reconnect: bool, reconnect: Option<&Reconnect>) -> String {
    match (can_reconnect, reconnect) {
        (false, _) => "Esc: back".to_owned(),
        (true, None) => "Enter: reconnect · Esc: back".to_owned(),
        (true, Some(Reconnect::Running)) => "Reconnecting… · Esc: back".to_owned(),
        (true, Some(Reconnect::LoggingIn)) => "Logging in… · Esc: back".to_owned(),
        (true, Some(Reconnect::Done(n))) => format!(
            "Reconnected · {n} tool{} · Enter: reconnect · Esc: back",
            if *n == 1 { "" } else { "s" }
        ),
        (true, Some(Reconnect::Failed(why))) => {
            format!("Reconnect failed: {why} · Enter: try again · Esc: back")
        }
    }
}

/// Reconnects server `i` in the background on `rt` — the page stays open and shows it (the page's Enter
/// action runs on the UI loop thread, outside the runtime) — and records the outcome,
/// in the transcript too: `MCP <name> reconnected · N tools`, or the startup notice's own line
/// (`⚠ MCP <name>: <summary> · details in /tools`). A reconnect that finds the server needs a login goes on to
/// log in to it ([`log_in`]), and the login's outcome is the reconnect's. One already under way is left to
/// finish. Its end is a server's status resolving: `rows` re-issues the `/allow` rows (docs/design/allow-completion.md §7).
fn start_reconnect(
    rt: &tokio::runtime::Handle,
    manager: &Arc<Manager>,
    servers: &[ServerStatus],
    i: usize,
    reconnects: &Reconnects,
    tr: &Arc<Transcript>,
    rows: AllowRows,
) {
    let Some(name) = servers.get(i).map(|s| s.name.clone()) else {
        return;
    };
    {
        let mut map = lock(reconnects);
        if map.get(&i).is_some_and(Reconnect::busy) {
            return;
        }
        map.insert(i, Reconnect::Running);
    }
    let manager = Arc::clone(manager);
    let reconnects = Arc::clone(reconnects);
    let tr = Arc::clone(tr);
    rt.spawn(async move {
        let mut landed = manager
            .reconnect(&name)
            .await
            .ok_or_else(|| format!("no MCP server named {name:?} in this run"));
        if landed
            .as_ref()
            .is_ok_and(|st| !st.connected() && st.login_required)
        {
            lock(&reconnects).insert(i, Reconnect::LoggingIn);
            landed = log_in(&manager, &name, &tr).await;
        }
        let (outcome, line) = match &landed {
            Ok(st) if st.connected() => (
                Reconnect::Done(st.tool_count),
                format!(
                    "MCP {name} reconnected · {} tool{}",
                    st.tool_count,
                    if st.tool_count == 1 { "" } else { "s" }
                ),
            ),
            Ok(st) => {
                let (summary, detail) = st.failure().unwrap_or_default();
                (
                    Reconnect::Failed(summary.to_owned()),
                    notice_line(&name, summary, !detail.is_empty()),
                )
            }
            Err(why) => (
                Reconnect::Failed(why.clone()),
                notice_line(&name, why, false),
            ),
        };
        // The page first: whoever reads the line finds the page saying the same.
        lock(&reconnects).insert(i, outcome);
        if landed.is_ok_and(|st| st.connected()) {
            tr.notice(&line);
        } else {
            tr.error(&line);
        }
        rows.issue();
    });
}

/// Logs in to server `name` (`Manager::login`: the browser, the loopback callback, the token store, a
/// reconnect), each step a notice as it comes — the URL on a row of its own, so it copies whole when the
/// browser cannot be started. Leaving the page does not cancel it: the flow's own deadline ends it. `Err` is
/// why there was no login, on one line.
async fn log_in(manager: &Manager, name: &str, tr: &Transcript) -> Result<ServerStatus, String> {
    let mut report = |step: String| {
        // Row by row: a style does not carry over a newline.
        tr.notice_lines(&step.split('\n').map(dim).collect::<Vec<_>>());
    };
    manager
        .login(name, &mut report, &CancellationToken::new())
        .await
        .map_err(|e| {
            let e = e.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("login failed: {e}")
        })
}

// ---------------------------------------------------------------- the command

/// Which row of the list a page belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    BuiltIn,
    Server(usize),
}

/// `/tools`: the list, and Enter on a row opens its page until Esc goes back to the list; Esc on the list
/// closes it. A facade failure ends the command.
pub(crate) async fn cmd_tools(repl: &Repl) {
    let hook = repl.handles.mcp.servers.clone();
    let snapshot = move || hook.as_ref().map(|f| f()).unwrap_or_default();
    let dispatch = Arc::clone(&repl.conv.dispatch);
    let manager = repl.handles.mcp.manager.clone();
    let reconnects: Reconnects = Arc::default();
    let last_failures: LastFailures = Arc::default();
    let rt = tokio::runtime::Handle::current();
    let mut cursor = 0;
    loop {
        let list = {
            let (dispatch, snapshot) = (Arc::clone(&dispatch), snapshot.clone());
            move || overview(&*dispatch, &snapshot())
        };
        let first = list();
        let panel = Panel::list("Tools", first.rows)
            .with_keys(first.keys)
            .with_cursor(cursor)
            .with_prompt(first.prompt.unwrap_or_default())
            .with_refresh(list);
        let spec = TabbedSpec {
            refresh_every_ms: REFRESH_EVERY_MS,
            panels: vec![panel],
            ..TabbedSpec::default()
        };
        let Ok(r) = repl.handles.ui.tabbed(&repl.handles.cancel, spec).await else {
            return;
        };
        if r.cancelled {
            return;
        }
        cursor = r.panels.first().map_or(0, |p| p.cursor);
        let source = match cursor {
            0 => Source::BuiltIn,
            n => Source::Server(n - 1),
        };
        // The page, until Esc (or Enter on `built in`, which has nothing to reconnect): on a server, Enter
        // reconnects it in place — the page stays up, its refresh shows the attempt.
        let page = {
            let (dispatch, snapshot) = (Arc::clone(&dispatch), snapshot.clone());
            let (manager, reconnects) = (manager.clone(), Arc::clone(&reconnects));
            let last_failures = Arc::clone(&last_failures);
            move || {
                let servers = snapshot();
                match source {
                    Source::BuiltIn => Refreshed {
                        rows: built_in_page(&*dispatch, &servers),
                        keys: Vec::new(),
                        prompt: Some(page_prompt(false, None)),
                    },
                    Source::Server(i) => {
                        let detail = manager.as_ref().and_then(|m| m.detail(i));
                        let mut memory = lock(&last_failures);
                        let kept = servers
                            .get(i)
                            .and_then(|srv| LastFailure::carry(memory.remove(&i), srv));
                        let rows =
                            server_page(&*dispatch, &servers, i, detail.as_ref(), kept.as_ref());
                        if let Some(kept) = kept {
                            memory.insert(i, kept);
                        }
                        drop(memory);
                        Refreshed {
                            rows,
                            keys: Vec::new(),
                            prompt: Some(page_prompt(manager.is_some(), lock(&reconnects).get(&i))),
                        }
                    }
                }
            }
        };
        let first = page();
        let title = match source {
            Source::BuiltIn => BUILT_IN.to_owned(),
            Source::Server(i) => snapshot()
                .get(i)
                .map_or_else(String::new, |s| s.name.clone()),
        };
        let mut panel = Panel::view(title, first.rows)
            .with_wrap(true)
            .with_prompt(first.prompt.unwrap_or_default())
            .with_refresh(page);
        if let (Source::Server(i), Some(manager)) = (source, &manager) {
            let (rt, manager, snapshot) = (rt.clone(), Arc::clone(manager), snapshot.clone());
            let (reconnects, tr, rows) = (
                Arc::clone(&reconnects),
                Arc::clone(&repl.handles.tr),
                repl.allow_rows(),
            );
            panel = panel.with_enter(move || {
                start_reconnect(
                    &rt,
                    &manager,
                    &snapshot(),
                    i,
                    &reconnects,
                    &tr,
                    rows.clone(),
                );
            });
        }
        let spec = TabbedSpec {
            refresh_every_ms: REFRESH_EVERY_MS,
            panels: vec![panel],
            ..TabbedSpec::default()
        };
        if repl
            .handles
            .ui
            .tabbed(&repl.handles.cancel, spec)
            .await
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use crate::BoxFuture;
    use crate::mcp::ServerDetail;
    use crate::mcp::config::AuthMode;
    use crate::provider::model::JsonObject;
    use crate::provider::model::ToolDef;
    use crate::text::ansi::strip_sgr;
    use crate::tool::context::RunCtx;
    use crate::tool::{ToolOutput, ToolResult};
    use pretty_assertions::assert_eq;

    use super::{DeferState, DeferredToolStatus, Dispatcher, Reconnect, ServerState, ServerStatus};

    /// Advertises `defs` and reports deferred state — the `/tools` view fixture.
    // Go: chat/toolstatus_test.go:13 deferStatusDispatcher
    pub(crate) struct DeferStatus {
        defs: Vec<ToolDef>,
        status: Vec<DeferredToolStatus>,
    }

    impl DeferStatus {
        pub(crate) fn new(
            defs: &[(&str, &str)],
            status: &[(&str, &str, &str, DeferState)],
        ) -> Self {
            Self {
                defs: defs
                    .iter()
                    .map(|(n, d)| ToolDef {
                        name: (*n).to_owned(),
                        description: (*d).to_owned(),
                        ..ToolDef::default()
                    })
                    .collect(),
                status: status
                    .iter()
                    .map(|(n, d, g, st)| DeferredToolStatus {
                        name: (*n).to_owned(),
                        description: (*d).to_owned(),
                        group: (*g).to_owned(),
                        state: *st,
                    })
                    .collect(),
            }
        }
    }

    impl Dispatcher for DeferStatus {
        fn tools(&self) -> Vec<ToolDef> {
            self.defs.clone()
        }
        fn call_tool<'a>(
            &'a self,
            _cx: &'a RunCtx,
            _name: &'a str,
            _args: JsonObject,
        ) -> BoxFuture<'a, ToolResult> {
            Box::pin(async { Ok(ToolOutput::ok("ok")) })
        }
        fn deferred_tools(&self) -> Vec<DeferredToolStatus> {
            self.status.clone()
        }
    }

    fn plain(lines: &[String]) -> Vec<String> {
        lines.iter().map(|l| strip_sgr(l)).collect()
    }

    fn server(name: &str, state: ServerState, tools: &[&str]) -> ServerStatus {
        ServerStatus {
            name: name.to_owned(),
            endpoint: format!("https://{name}.example/mcp"),
            tool_count: tools.len(),
            tools: tools.iter().map(|t| (*t).to_owned()).collect(),
            state,
            ..ServerStatus::default()
        }
    }

    fn connected(segment: &str) -> ServerState {
        ServerState::Connected {
            segment: segment.to_owned(),
        }
    }

    /// The four servers every list test reads: connected (with a deferred group), down, failed, waiting for
    /// a login — and one still connecting.
    fn fleet() -> (DeferStatus, Vec<ServerStatus>) {
        let d = DeferStatus::new(
            &[
                ("shell", "run a command"),
                ("read_file", "read a file"),
                ("mcp__seo__serp", "SERP lookup"),
                ("mcp__db__query", "run SQL"),
            ],
            &[
                ("mcp__seo__serp", "SERP lookup", "seo", DeferState::Loaded),
                (
                    "mcp__seo__keywords",
                    "keyword data",
                    "seo",
                    DeferState::Deferred,
                ),
            ],
        );
        let servers = vec![
            server("seo", connected("seo"), &["serp", "keywords"]),
            server(
                "db",
                ServerState::Down {
                    segment: "db".to_owned(),
                    reason: "exited (its last stderr line: \"killed\") — its tools will fail until it is \
                             reconnected from /tools\nstderr:\n  killed"
                        .to_owned(),
                },
                &["query"],
            ),
            server(
                "nb",
                ServerState::Failed(
                    "can't reach https://nb.example/mcp: connection refused — check the url, and that the \
                     server is running\nConnection refused (os error 61)"
                        .to_owned(),
                ),
                &[],
            ),
            ServerStatus {
                login_required: true,
                ..server(
                    "gh",
                    ServerState::Failed(crate::mcp::auth::not_logged_in("gh")),
                    &[],
                )
            },
            server("slow", ServerState::Connecting, &[]),
        ];
        (d, servers)
    }

    // X-40: a login the server rejected needs a login too, and says there was one.
    #[test]
    fn a_rejected_login_needs_a_login_and_says_why() {
        let srv = ServerStatus {
            login_required: true,
            ..server(
                "gh",
                ServerState::Failed(crate::mcp::auth::login_rejected("gh")),
                &[],
            )
        };
        assert_eq!(
            plain(&[super::status_word(&srv)]),
            vec![
                "needs login: the stored login was rejected by the server (expired or revoked) — run iota mcp \
                 login gh"
            ]
        );
    }

    // X-79: the first level — `built in` first, one row per server in config order, its tool count and how
    // it stands in X-77's words; keys that follow the rows across a refresh.
    #[test]
    fn the_list_names_every_source_its_count_and_how_it_stands() {
        let (d, servers) = fleet();
        let r = super::overview(&d, &servers);
        assert_eq!(
            plain(&r.rows),
            vec![
                "built in  2 tools                          available",
                "seo       2 tools · deferred (1/2 loaded)  connected",
                "db        1 tool                           down: exited (its last stderr line: \"killed\") — its \
                 tools will fail until it is reconnected from /tools",
                "nb        —                                failed: can't reach https://nb.example/mcp: connection \
                 refused — check the url, and that the server is running",
                "gh        —                                needs login: run iota mcp login gh",
                "slow      —                                connecting…",
            ]
        );
        assert_eq!(
            r.keys,
            vec![
                "built in", "server:0", "server:1", "server:2", "server:3", "server:4"
            ]
        );
        assert_eq!(
            r.prompt.as_deref(),
            Some("5 MCP servers · 5 tools · Enter: open · Esc: close")
        );
    }

    // X-79: a server being reconnected keeps its tools listed (the manager keeps them until the new connect
    // lands), so its row counts them and says `reconnecting…`; its page still names them.
    #[test]
    fn a_server_reconnecting_keeps_its_count_and_says_so() {
        let d = DeferStatus::new(&[("shell", "run"), ("mcp__fs__read", "read a file")], &[]);
        let servers = vec![server(
            "fs",
            ServerState::Reconnecting {
                segment: "fs".to_owned(),
            },
            &["read"],
        )];
        assert_eq!(
            plain(&super::overview(&d, &servers).rows),
            vec![
                "built in  1 tool  available",
                "fs        1 tool  reconnecting…",
            ]
        );
        let page = plain(&super::server_page(&d, &servers, 0, None, None));
        assert_eq!(page[0], "status        reconnecting…");
        assert!(
            page.contains(&"tool names    mcp__fs__<tool>".to_owned()),
            "{page:?}"
        );
        assert!(page.contains(&"tools (1)".to_owned()), "{page:?}");
    }

    #[test]
    fn with_no_server_the_list_is_built_in_alone() {
        let d = DeferStatus::new(&[("shell", "run")], &[]);
        let r = super::overview(&d, &[]);
        assert_eq!(plain(&r.rows), vec!["built in  1 tool  available"]);
        assert_eq!(
            r.prompt.as_deref(),
            Some("0 MCP servers · 1 tool · Enter: open · Esc: close")
        );
    }

    // X-79: a server's page — what it is and how it stands, the whole text of why, then its tools by their
    // own names, a hidden deferred one dimmed with its state.
    #[test]
    fn a_server_page_has_its_details_why_and_tools() {
        let (d, servers) = fleet();
        let detail = ServerDetail {
            stdio: false,
            call_timeout: Duration::from_mins(5),
            stderr: String::new(),
        };
        assert_eq!(
            plain(&super::server_page(&d, &servers, 1, Some(&detail), None)),
            vec![
                "status        down: exited (its last stderr line: \"killed\") — its tools will fail until it is \
                 reconnected from /tools",
                "endpoint      https://db.example/mcp",
                "transport     http",
                "auth          auto",
                "tool names    mcp__db__<tool>",
                "call timeout  5 minutes",
                "",
                "why",
                "  stderr:",
                "    killed",
                "",
                "tools (1)",
                "  query  run SQL",
            ]
        );
        let seo = plain(&super::server_page(&d, &servers, 0, None, None));
        assert_eq!(
            seo[seo.len() - 3..],
            [
                "tools (2)",
                "  serp      SERP lookup  [loaded]",
                "  keywords  keyword data  [deferred]",
            ]
        );
    }

    // A live stdio server's page shows the last lines it wrote to stderr.
    #[test]
    fn a_live_stdio_server_page_shows_its_stderr_tail() {
        let d = DeferStatus::new(&[("mcp__fs__read", "read")], &[]);
        let mut fs = server("fs", connected("fs"), &["read"]);
        fs.endpoint = "npx -y fs-server".to_owned();
        fs.auth = AuthMode::None;
        let stderr = (1..=12)
            .map(|n| format!("log {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let detail = ServerDetail {
            stdio: true,
            call_timeout: Duration::from_secs(90),
            stderr,
        };
        let page = plain(&super::server_page(&d, &[fs], 0, Some(&detail), None));
        assert_eq!(
            page[1..6],
            [
                "endpoint      npx -y fs-server",
                "transport     stdio",
                "auth          none",
                "tool names    mcp__fs__<tool>",
                "call timeout  90 seconds",
            ]
        );
        let at = page
            .iter()
            .position(|l| l == "stderr (last 10 lines)")
            .expect("the tail");
        assert_eq!(page[at + 1], "  log 3");
        assert_eq!(page[at + 10], "  log 12");
    }

    // X-79: `built in` has no endpoint and nothing to reconnect: its page says what these tools are and
    // lists them.
    #[test]
    fn the_built_in_page_lists_what_ships_with_iota() {
        let (d, servers) = fleet();
        assert_eq!(
            plain(&super::built_in_page(&d, &servers)),
            vec![
                "status        available",
                "source        the tools iota ships with — no server behind them, so nothing to reconnect",
                "",
                "tools (2)",
                "  shell      run a command",
                "  read_file  read a file",
            ]
        );
    }

    // A long description is one line on the page, cut with an ellipsis; the model still gets all of it.
    #[test]
    fn a_page_cuts_a_long_description_to_one_line() {
        let long = format!("Ask the user.\n{}", "word ".repeat(40));
        let cut = super::short(&long);
        assert_eq!(cut.chars().count(), 101, "{cut}");
        assert!(cut.starts_with("Ask the user. word") && cut.ends_with('…'));
        assert_eq!(super::short("short one"), "short one");
    }

    // X-79: the page's prompt line carries the reconnect — offered, running, and how it went (X-77's words).
    #[test]
    fn the_page_prompt_says_how_a_reconnect_stands() {
        use super::page_prompt;
        assert_eq!(page_prompt(false, None), "Esc: back");
        assert_eq!(page_prompt(true, None), "Enter: reconnect · Esc: back");
        assert_eq!(
            page_prompt(true, Some(&Reconnect::Running)),
            "Reconnecting… · Esc: back"
        );
        assert_eq!(
            page_prompt(true, Some(&Reconnect::LoggingIn)),
            "Logging in… · Esc: back"
        );
        assert_eq!(
            page_prompt(true, Some(&Reconnect::Done(3))),
            "Reconnected · 3 tools · Enter: reconnect · Esc: back"
        );
        assert_eq!(
            page_prompt(
                true,
                Some(&Reconnect::Failed(
                    "\"sh\" exited during startup: boom".to_owned()
                ))
            ),
            "Reconnect failed: \"sh\" exited during startup: boom · Enter: try again · Esc: back"
        );
        // Enter starts nothing while one is under way, its login included; once it has landed it does.
        for (state, busy) in [
            (Reconnect::Running, true),
            (Reconnect::LoggingIn, true),
            (Reconnect::Done(1), false),
            (Reconnect::Failed("boom".to_owned()), false),
        ] {
            assert_eq!(state.busy(), busy, "{state:?}");
        }
    }

    // X-79: Enter on a failed server's page retries it, and the state it goes to (connecting for one that
    // never had tools, reconnecting for one that was down) carries no failure. The page keeps the failure
    // it drew, dimmed, as the last attempt's — the SAME rows, so the dialog does not move — until the
    // attempt lands; a connected server's page remembers nothing.
    #[test]
    fn a_retried_server_keeps_its_last_failure_and_its_rows() {
        use super::{LastFailure, server_page};
        let (d, servers) = fleet();
        let detail = ServerDetail {
            stdio: false,
            call_timeout: Duration::from_mins(5),
            stderr: "a stale line".to_owned(),
        };
        for (i, retry) in [
            (2, ServerState::Connecting),
            (
                1,
                ServerState::Reconnecting {
                    segment: "db".to_owned(),
                },
            ),
        ] {
            let failed = plain(&server_page(&d, &servers, i, Some(&detail), None));
            let last = LastFailure::carry(None, &servers[i]);
            assert!(last.is_some(), "a failure is remembered");
            let mut retried = servers.clone();
            retried[i].state = retry;
            let last = LastFailure::carry(last, &retried[i]);
            let page = plain(&server_page(&d, &retried, i, Some(&detail), last.as_ref()));
            assert_eq!(page.len(), failed.len(), "{page:#?} vs {failed:#?}");
            let summary = failed[0].trim_start_matches("status").trim_start();
            assert!(
                page[0].ends_with(&format!(" · last: {summary}")),
                "{:?}",
                page[0]
            );
            let at = failed.iter().position(|l| l == "why").expect("why");
            assert_eq!(page[at], "why (last attempt)");
            assert_eq!(page[at + 1..], failed[at + 1..]);
            assert!(!page.contains(&"why".to_owned()));
        }

        // A landed attempt takes over: connected drops the memory, a new failure replaces it.
        let last = LastFailure::carry(None, &servers[2]);
        assert_eq!(LastFailure::carry(last.clone(), &servers[0]), None);
        assert_eq!(
            LastFailure::carry(last, &servers[3]),
            LastFailure::of(&servers[3])
        );
        let seo = plain(&server_page(&d, &servers, 0, None, None));
        assert!(
            !seo.iter()
                .any(|l| l.contains("last attempt") || l.contains("last:")),
            "{seo:?}"
        );
        // A remembered failure is not drawn on a page whose server has landed.
        let stale = LastFailure::of(&servers[2]);
        assert_eq!(
            plain(&server_page(&d, &servers, 0, None, stale.as_ref())),
            seo
        );
    }
}
