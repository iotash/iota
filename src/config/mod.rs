//! The YAML config model: `~/.iota.yaml|yml` merged under `./.iota.yaml|yml` (or `-c <file>` alone), decoded
//! with `serde_norway`, `${var}`-expanded at merge time and validated once at the end of [`Config::load`]. The
//! project file is merged only once trusted ([`trust`], DIVERGENCES X-94).
//!
//! THREE layers, each with one job (brain page `config-three-layers`):
//!
//! - `providers` — the endpoint: `type`/`key`/`url`, and nothing else;
//! - `models` — a provider reference plus the wire id, the model's own properties and the protocol
//!   its dialect decides (`defer_mode`, the image knobs), plus tunable defaults;
//! - `agents` — how a model is driven: the model a run starts on (`model:`), the ones `/model` and `-M`
//!   pick from (`choices:`), the prompt, the tools, the MCP subset and the session switches.
//!
//! Every key is checked against the layer it was written in BEFORE the document is decoded (`strict`), so a key
//! of another layer — or one that is simply misspelled — is an error naming its coordinate, never a silently
//! ignored line. Bool fields take the YAML 1.1 spellings through `crate::tool::yaml11` (DIVERGENCES I-01).

pub mod agent;
pub mod allow;
pub mod edit;
pub mod model;
pub mod params;
pub mod provider;
mod strict;
pub mod trust;
pub mod window;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::app::env::{Env, expand};
use crate::app::hyperlinks::LinkUrls;
use crate::app::{CONFIG_BASE, CONFIG_EXTS, HostDirs};
use crate::mcp::config::AuthMode;
use crate::provider::ProviderKind;
use crate::tool::DeferMode;

pub use agent::{AgentConfig, AgentMode};
pub use model::{BadModelRef, ModelConfig, ModelEntry, ModelRef};
pub use params::{Declared, ParamLayers, WindowDecl};
pub use provider::{ApiKey, Endpoint, ProviderConfig};

/// The `agents:` entry a run with no positional argument falls back to.
pub const DEFAULT_AGENT: &str = "default";

/// Which tier of the stack a config file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// `-c <file>`: named by the user, read alone.
    Explicit,
    /// `~/.iota.yaml|yml`: the user's own.
    Home,
    /// `./.iota.yaml|yml`: the repository's, merged only when admitted (`config::trust`).
    Project,
}

/// The decision [`Config::load`] puts the project file to: `(path, bytes, warn) -> merge it?`.
pub type Admit<'a> = &'a mut dyn FnMut(&Path, &[u8], &mut dyn FnMut(String)) -> bool;

/// A config file's bytes; `None` when it is missing (silently) or unreadable (with a warning).
fn read_config(path: &Path, warn: &mut dyn FnMut(String)) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(data) => Some(data),
        Err(e) => {
            // config.go:172-176: a missing file is silent; any other read failure is loud.
            if e.kind() != std::io::ErrorKind::NotFound {
                warn(format!("Warning: config {}: {e} (ignored)", path.display()));
            }
            None
        }
    }
}

/// One top-level `mcp_servers.<name>` entry (config.go `MCPServerConfig`).
///
/// It serialises as well as it decodes — `iota mcp add`/`remove` write the block back through
/// [`edit::rewrite_mcp_servers`] — and every field that is at its default is left out of the written entry,
/// so a stdio server never carries an empty `url:` and an HTTP one never an empty `args:`.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(default)]
pub struct McpServerConfig {
    /// stdio transport: the command to spawn.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// stdio transport: command arguments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// streamable-HTTP transport: the endpoint URL.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Extra environment for the child process.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Extra HTTP headers.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// `defer:` — the server's one-line tool summary; `Some` opts into deferred loading (blank = loud warning,
    /// not deferred), `None` = advertise fully.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defer: Option<String>,
    /// `auth:` — absent = `auto` (the server says whether it wants a login: a token file, else its 401),
    /// `oauth` forces the login, `none` forbids it.
    #[serde(skip_serializing_if = "AuthMode::is_auto")]
    pub auth: AuthMode,
    /// `client_id:` — an OAuth client registered with the authorization server out of band; absent = dynamic
    /// registration, else the Client ID Metadata Document.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    /// `client_secret:` — the secret paired with `client_id`, as a `${env:VAR}` reference.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    /// `redirect_port:` — the loopback port a pre-registered client's redirect URI was registered with
    /// (absent = 17801).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_port: Option<u16>,
    /// `tool_timeout_sec:` — seconds one tool call may go unanswered before it is given up (absent = 5
    /// minutes for an HTTP server, `crate::mcp::DEFAULT_HTTP_CALL_TIMEOUT`; 30 for a stdio one,
    /// `crate::mcp::DEFAULT_CALL_TIMEOUT`). Raise it for a tool that is meant to run longer. 0 is a setup error
    /// (`SetupError::ConfigToolTimeout`), not "no deadline": headless and bot runs have no ESC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_timeout_sec: Option<u64>,
}

/// ONE config document, exactly as it is written on disk. [`Config`] is what a stack of these merges into,
/// which is why the two shapes are separate types: a document is what ONE file said, a `Config` what the whole
/// stack means.
#[derive(serde::Deserialize, Debug, Default)]
#[serde(default)]
struct ConfigFile {
    /// `providers:` — endpoints.
    providers: BTreeMap<String, ProviderConfig>,
    /// `models:` — configured models, in the order the document declares them: an agent that writes no
    /// `choices:` offers every entry in that order, and a `BTreeMap` would have sorted it away.
    #[serde(deserialize_with = "ordered_models")]
    models: Vec<(String, ModelEntry)>,
    /// `agents:` — configured usages.
    agents: BTreeMap<String, AgentConfig>,
    /// `mcp_servers:` — the servers an agent may select.
    mcp_servers: BTreeMap<String, McpServerConfig>,
    /// `mouse:` — whether the full screen captures the mouse; absent leaves the stack's value as it is.
    #[serde(deserialize_with = "crate::tool::yaml11::deserialize_opt_bool")]
    mouse: Option<bool>,
    /// `link_urls:` — when a link's address is shown after its text; absent leaves the stack's value as it
    /// is.
    link_urls: Option<LinkUrls>,
    /// `editor:` — the command the composer's draft is edited with, as written (split by
    /// [`editor_argv`]); absent leaves the stack's value as it is.
    editor: Option<String>,
}

/// The merged, expanded and validated config.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// `providers:` — endpoints by name.
    pub providers: BTreeMap<String, ProviderConfig>,
    /// `models:` — configured models by name.
    pub models: BTreeMap<String, ModelConfig>,
    /// The names of `models`, in declaration order across the stack (first file first, an entry keeping
    /// the place it was first declared at even when a later file redefines it). It is what an agent
    /// without `choices:` or `model:` offers ([`choices_of`](Config::choices_of)); `models` itself stays a
    /// `BTreeMap` because every other lookup wants name order. Maintained by `merge_document`.
    pub model_order: Vec<String>,
    /// `agents:` — configured usages by name.
    pub agents: BTreeMap<String, AgentConfig>,
    /// `mcp_servers:` — the MCP servers an agent may select, by name.
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    /// `mouse:` — whether the full screen captures the mouse (the wheel scrolls the conversation, a click
    /// places the cursor or picks a row, a drag selects and copies); `false` requests no mouse reporting at
    /// all, so the terminal keeps its own selection. The last file of the stack that sets it wins; `None`
    /// when none does (on).
    pub mouse: Option<bool>,
    /// `link_urls:` — whether the full screen shows a link's address after its text in every terminal
    /// (`always`) or only where the text alone would not do (`auto`: `app::hyperlinks` and the markdown
    /// renderer decide). The last file of the stack that sets it wins; `None` when none does (`auto`).
    pub link_urls: Option<LinkUrls>,
    /// `editor:` — the program the composer's draft is edited in, split into argv the way a shell
    /// would (`code --wait` → `["code", "--wait"]`; the file name is appended when it runs). Written in
    /// the home file or the `-c` file only — it names a program to run and is the user's own choice,
    /// so a project file setting it is an error. The last file that sets it wins; `None` when none
    /// does.
    pub editor: Option<Vec<String>>,
}

/// What a positional name resolved to: one entry from each layer, defaults where the name reached no further.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolved {
    /// The name as typed.
    pub name: String,
    /// The `providers:` entry (or built-in type) the run talks to.
    pub provider_name: String,
    /// Its resolved TYPE string (`type:`, or the entry's own name).
    pub provider_type: String,
    /// The endpoint entry (default when the name is an unconfigured built-in type).
    pub provider: ProviderConfig,
    /// The model the run starts on (`agents.<name>.model`); `id` is `""` when the agent sets none — the run
    /// then starts in the picker, on the endpoint of the agent's first choice.
    pub model: ModelConfig,
    /// The agent driving it (default when the name reached no agent), with `choices` already the EFFECTIVE
    /// set — the agent's own, else its `model:` alone, else every `models:` entry ([`Config::choices_of`]).
    pub agent: AgentConfig,
    /// The `agents:` entry name, or `""` when the positional name reached no agent. It is what a session
    /// bundle records, so a resume can say whether the agent it ran under still exists.
    pub agent_name: String,
}

impl Resolved {
    /// The agent's override, else the model's default.
    pub fn effort(&self) -> &str {
        if self.agent.effort.is_empty() {
            &self.model.effort
        } else {
            &self.agent.effort
        }
    }

    /// The agent's override, else the model's default.
    pub fn temperature(&self) -> Option<f64> {
        self.agent.temperature.or(self.model.temperature)
    }

    /// The agent's override, else the model's default.
    pub fn top_p(&self) -> Option<f64> {
        self.agent.top_p.or(self.model.top_p)
    }

    /// The agent's override, else the model's default.
    pub fn max_tokens(&self) -> Option<u32> {
        self.agent.max_tokens.or(self.model.max_tokens)
    }

    /// The `context_window:` this run declares — the agent's override, else the model's own — as it was
    /// WRITTEN; `None` when neither layer wrote one. Parsing it is the caller's (see [`WindowDecl`]).
    pub fn window_decl(&self) -> Option<WindowDecl<'_>> {
        Declared::window_decl(&self.agent, &self.model)
    }

    /// The four layered declarations this run resolved to, with [`window_decl`](Resolved::window_decl)
    /// already parsed. What a new session evaluates at startup, and what the `/model` switch re-evaluates
    /// against another model (brain page `model-param-layering`).
    pub fn declared(&self, window: Option<u64>) -> Declared {
        Declared::of(&self.agent, &self.model, window)
    }

    /// Points the run at another provider, keeping the model entry it already carries.
    pub fn move_to_provider(&mut self, cfg: &Config, name: &str) {
        let endpoint = cfg.provider(name);
        name.clone_into(&mut self.provider_name);
        endpoint.kind.clone_into(&mut self.provider_type);
        self.provider = endpoint.config.clone();
        name.clone_into(&mut self.model.provider);
    }

    /// The endpoint this run talks to, in the borrowed shape [`Config::provider`] hands out.
    pub fn endpoint(&self) -> Endpoint<'_> {
        Endpoint {
            kind: &self.provider_type,
            config: &self.provider,
        }
    }

    /// Whether `provider_name`/`id` is inside the agent's choices ([`Config::choices_cover`]).
    pub fn covers(&self, cfg: &Config, provider_name: &str, id: &str) -> bool {
        cfg.choices_cover(&self.agent.choices, provider_name, id)
    }
}

impl Config {
    /// Loads every file [`sources`](Config::sources) names, each merged over the previous, then validates the
    /// result once.
    ///
    /// The project file is merged only when `admit` says so, and from the very bytes `admit` was shown
    /// (`admit(path, bytes, warn)`): the trust gate (`config::trust`) decides on what is loaded, not on a
    /// second read. The home file and `-c <file>` are the user's own and are never put to it.
    ///
    /// A missing file is silent and an UNREADABLE one is a warning that drops it, because neither says
    /// anything about what the user meant. A file that parses but says something wrong — a key of another
    /// layer, an unknown toolset, a reference that points nowhere — FAILS the load: it is a mistake with an
    /// obvious fix, and a run that quietly ignored it would do the wrong thing silently.
    ///
    /// Warnings (full text, with prefix): `Warning: config {path}: {err} (ignored)` (read error other than
    /// not-found), `Warning: config {path}: {err} (file ignored)` (YAML syntax error).
    pub fn load(
        explicit: Option<&Path>,
        env: &Env,
        admit: Admit<'_>,
        warn: &mut dyn FnMut(String),
    ) -> Result<Config, ConfigError> {
        let mut cfg = Config::default();
        for (path, layer) in Self::layers(explicit, &env.dirs) {
            let Some(data) = read_config(&path, warn) else {
                continue;
            };
            if layer == Layer::Project && !admit(&path, &data, warn) {
                continue;
            }
            cfg.merge_bytes(&path, &data, layer, env, warn)?;
        }
        cfg.validate(env, warn)?;
        Ok(cfg)
    }

    /// The files this invocation reads, in merge order: `-c <file>` alone, else the global
    /// `~/.iota.yaml|yml` followed by the project-local `./.iota.yaml|yml` (config.go:122-134). A missing home
    /// or working directory silently skips that tier; an explicit path is returned whether or not it exists,
    /// which is what `iota config path` reports.
    pub fn sources(explicit: Option<&Path>, dirs: &HostDirs) -> Vec<PathBuf> {
        Self::layers(explicit, dirs)
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    /// [`sources`](Config::sources), each with the layer it is. The working directory's file is the home
    /// file itself when iota runs in the home directory, and is then not a project file.
    pub fn layers(explicit: Option<&Path>, dirs: &HostDirs) -> Vec<(PathBuf, Layer)> {
        if let Some(path) = explicit {
            return vec![(path.to_path_buf(), Layer::Explicit)];
        }
        let home = dirs.home.as_deref().and_then(Self::find_config_file);
        let project = dirs.cwd.as_deref().and_then(Self::find_config_file);
        let mut out = Vec::new();
        if let Some(home) = &home {
            out.push((home.clone(), Layer::Home));
        }
        if let Some(project) = project {
            let is_home =
                home.as_deref().and_then(crate::app::canonical) == crate::app::canonical(&project);
            let layer = if is_home { Layer::Home } else { Layer::Project };
            out.push((project, layer));
        }
        out
    }

    /// The user's own config file, the one a setting chosen in the TUI is written into: the `-c <file>`
    /// when one was given, else the existing `~/.iota.yaml|yml`, else a new `~/.iota.yaml`; never the
    /// project file. `None` without a home.
    pub fn user_file(explicit: Option<&Path>, dirs: &HostDirs) -> Option<PathBuf> {
        if let Some(path) = explicit {
            return Some(path.to_path_buf());
        }
        let home = dirs.home.as_deref()?;
        Some(
            Self::find_config_file(home)
                .unwrap_or_else(|| home.join(format!("{CONFIG_BASE}{}", CONFIG_EXTS[0]))),
        )
    }

    /// The project file of this invocation — the working directory's `.iota.yaml|yml` when it is not the home
    /// file — and `None` under `-c`, which reads no project file.
    pub fn project_file(explicit: Option<&Path>, dirs: &HostDirs) -> Option<PathBuf> {
        Self::layers(explicit, dirs)
            .into_iter()
            .find_map(|(path, layer)| (layer == Layer::Project).then_some(path))
    }

    /// ONE document, decoded → expanded → validated. `load` without the file discovery, and the entry point
    /// every test that has its config as a string uses.
    pub fn parse(
        data: &[u8],
        env: &Env,
        warn: &mut dyn FnMut(String),
    ) -> Result<Config, ConfigError> {
        let mut cfg = Config::default();
        cfg.merge_document(decode(data)?, env)?;
        cfg.validate(env, warn)?;
        Ok(cfg)
    }

    /// One file's bytes, merged over what is already here (whole entry at a time, by name); expands `key`/
    /// `url`/`system_file` ONCE. See [`load`](Config::load) for which failures warn and which abort.
    fn merge_bytes(
        &mut self,
        path: &Path,
        data: &[u8],
        layer: Layer,
        env: &Env,
        warn: &mut dyn FnMut(String),
    ) -> Result<(), ConfigError> {
        let merged = decode(data).and_then(|file| {
            if layer == Layer::Project && file.editor.is_some() {
                return Err(ConfigError::Key {
                    at: EDITOR.to_owned(),
                    message: "a project file cannot set the editor — it names a program to run; set it in ~/.iota.yaml or the -c file".to_owned(),
                });
            }
            self.merge_document(file, env)
        });
        match merged {
            Ok(()) => {}
            // config.go:178-185: a file that is not YAML at all is dropped with a warning saying why — there
            // is no coordinate to report and nothing to act on but the parser's own message.
            Err(ConfigError::Parse(e)) => warn(format!(
                "Warning: config {}: {e} (file ignored)",
                path.display()
            )),
            // Everything else names a key or a reference the user wrote, so it fails the load with the file
            // it was written in.
            Err(e) => {
                return Err(ConfigError::File {
                    path: path.display().to_string(),
                    source: Box::new(e),
                });
            }
        }
        Ok(())
    }

    /// Merges one decoded document over what is already here.
    fn merge_document(&mut self, file: ConfigFile, env: &Env) -> Result<(), ConfigError> {
        for (name, mut entry) in file.providers {
            entry.key = expand_owned(entry.key, env);
            entry.url = expand_owned(entry.url, env);
            self.providers.insert(name, entry);
        }
        for (name, entry) in file.models {
            if !self.model_order.contains(&name) {
                self.model_order.push(name.clone());
            }
            self.models.insert(name.clone(), entry.into_config(&name)?);
        }
        for (name, mut agent_cfg) in file.agents {
            agent_cfg.system_file = expand_owned(agent_cfg.system_file, env);
            self.agents.insert(name, agent_cfg);
        }
        for (name, server_cfg) in file.mcp_servers {
            self.mcp_servers.insert(name, server_cfg);
        }
        if file.mouse.is_some() {
            self.mouse = file.mouse;
        }
        if file.link_urls.is_some() {
            self.link_urls = file.link_urls;
        }
        if let Some(editor) = &file.editor {
            self.editor = Some(editor_argv(editor)?);
        }
        Ok(())
    }

    /// The cross-layer rules, checked once: every reference resolves, and every `defer_mode` applies to the
    /// dialect of the provider its model points at (that mismatch used to be a runtime warning that silently
    /// downgraded to `normal`).
    fn validate(&self, env: &Env, warn: &mut dyn FnMut(String)) -> Result<(), ConfigError> {
        for (name, m) in &self.models {
            let provider_name = m.provider_or(name);
            if !self.knows_provider(provider_name) {
                return Err(ConfigError::Model(
                    name.clone(),
                    format!("unknown provider {provider_name:?}"),
                ));
            }
            if m.defer_mode.is_empty() {
                continue;
            }
            let Some(mode) = DeferMode::from_name(&m.defer_mode) else {
                warn(format!(
                    "Warning: config models.{name}: unknown defer_mode {:?} (using {})",
                    m.defer_mode,
                    DeferMode::DEFAULT.name()
                ));
                continue;
            };
            // An unknown `type:` has its own error at construction; there is no dialect to judge against here.
            let Ok(kind) = self.provider(provider_name).kind.parse::<ProviderKind>() else {
                continue;
            };
            if !mode.supports(kind) {
                return Err(ConfigError::DeferMode {
                    model: name.clone(),
                    mode: m.defer_mode.clone(),
                    kind,
                });
            }
        }
        // OAuth is a login against an HTTP endpoint; a stdio server has no such thing, so `auth: oauth` on
        // one is refused where it is written rather than ignored at connect time. The client keys describe
        // that login, so they belong to an HTTP server the login is not forbidden on (`auth: none`).
        for (name, s) in &self.mcp_servers {
            if s.auth == AuthMode::Oauth && s.url.is_empty() {
                return Err(ConfigError::McpServer(
                    name.clone(),
                    "auth: oauth needs a url (a stdio server has nothing to log in to)".to_owned(),
                ));
            }
            let has_client_keys = !(s.client_id.is_empty()
                && s.client_secret.is_empty()
                && s.redirect_port.is_none());
            if has_client_keys && s.url.is_empty() {
                return Err(ConfigError::McpServer(
                    name.clone(),
                    "client_id/client_secret/redirect_port describe an OAuth login, and a stdio server has nothing to log in to"
                        .to_owned(),
                ));
            }
            if has_client_keys && s.auth == AuthMode::None {
                return Err(ConfigError::McpServer(
                    name.clone(),
                    "client_id/client_secret/redirect_port describe an OAuth login, which `auth: none` rules out"
                        .to_owned(),
                ));
            }
            if !s.client_secret.is_empty() && s.client_id.is_empty() {
                return Err(ConfigError::McpServer(
                    name.clone(),
                    "client_secret needs a client_id".to_owned(),
                ));
            }
            if s.redirect_port.is_some() && s.client_id.is_empty() {
                return Err(ConfigError::McpServer(
                    name.clone(),
                    "redirect_port needs a client_id (only a pre-registered client has a fixed redirect URI)"
                        .to_owned(),
                ));
            }
        }
        for (name, a) in &self.agents {
            // A bot's name is its directory under `~/.iota/bots` (bot-mode.md §1.1), and a bot's session is
            // never ephemeral (§2.2).
            if a.mode.is_bot() {
                if !crate::session::valid_bot_name(name) {
                    return Err(ConfigError::Agent(
                        name.clone(),
                        "a bot's name must match ^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$ (it names ~/.iota/bots/<name>)"
                            .to_owned(),
                    ));
                }
                if a.no_save {
                    return Err(ConfigError::Agent(
                        name.clone(),
                        "no_save contradicts mode: bot".to_owned(),
                    ));
                }
            }
            // `model:` names ONE model. A wildcard is the set the picker opens on, and leaving `model:` unset
            // is how a run asks for the picker — so the wildcard is refused with the spelling that does that.
            if let Some(r) = &a.model {
                if r.is_wildcard() {
                    return Err(ConfigError::Key {
                        at: format!("agents.{name}.model"),
                        message: format!(
                            "\"{r}\" is a wildcard — put it in choices: and leave model: unset to start in the picker"
                        ),
                    });
                }
                self.check_ref(name, "model", r)?;
            }
            for r in &a.choices {
                self.check_ref(name, "choices", r)?;
            }
            for (i, entry) in a.allow.iter().enumerate() {
                self.read_allow(a, entry, &[], env.home())
                    .map_err(|message| ConfigError::Key {
                        at: format!("agents.{name}.allow[{i}]"),
                        message,
                    })?;
            }
            // The choices are advice about what is good here, not a whitelist (decision of 2026-09-10, the
            // rule `-M` follows): a `model:` outside them is a warning, and the run starts on it anyway. Only
            // a WRITTEN `choices:` can leave it out — unwritten, they are the `model:` itself.
            if let Some(model) = a.model.as_ref().and_then(|r| self.model_of(r))
                && !self.choices_cover(&self.choices_of(a), &model.provider, &model.id)
            {
                warn(format!(
                    "Warning: config agents.{name}.model: {}:{} is not in choices (using it anyway)",
                    model.provider, model.id
                ));
            }
        }
        Ok(())
    }

    /// The `mcp_servers:` names `agent` loads: its own list, else every top-level entry.
    pub fn servers_of(&self, agent: &AgentConfig) -> Vec<String> {
        agent
            .mcp_servers
            .clone()
            .unwrap_or_else(|| self.mcp_servers.keys().cloned().collect())
    }

    /// One `allow:` target of `agent` (docs/design/config-allow.md §3.3), read against the servers it loads
    /// and, for a `--allow` value (§3.4), the run's `--mcp` specs `flags` (trimmed; a config entry has none):
    /// its grammar ([`allow::parse`]), then whether it names something this agent has — a `~` the `home`
    /// expands, a built-in of an enabled set, a server it loads or a flag starts. Every agent's entries are read
    /// at the load, so a mistake in one nobody ran today is still found; what needs the run's filesystem is the
    /// assembly's.
    pub(crate) fn read_allow(
        &self,
        agent: &AgentConfig,
        entry: &str,
        flags: &[String],
        home: Option<&Path>,
    ) -> Result<allow::Entry, String> {
        let servers = self.servers_of(agent);
        let named: Vec<String> = servers.iter().chain(flags).cloned().collect();
        let read = allow::parse(entry, &named)?;
        match &read {
            allow::Entry::Dir(dir) => {
                if (dir == "~" || dir.starts_with("~/"))
                    && home.is_none_or(|h| h.as_os_str().is_empty())
                {
                    return Err("\"~\" needs a home directory, and this run has none".to_owned());
                }
            }
            allow::Entry::Builtin(tool) => {
                let set = crate::tool::builtins::set_of(tool);
                let node = agent.tools.get(set);
                if node.is_none_or(crate::tool::yaml11::is_false_scalar) {
                    return Err(format!(
                        "{tool} is not one of this agent's tools (tools.{set} is not enabled)"
                    ));
                }
                if set == "code" && crate::tool::builtins::code::read_only(node) {
                    return Err(format!(
                        "{tool} is not one of this agent's tools (tools.code.read_only leaves the writers out)"
                    ));
                }
            }
            allow::Entry::Mcp { server, .. }
                if !servers.contains(server) && !flags.contains(server) =>
            {
                if !self.mcp_servers.contains_key(server) {
                    let entries: Vec<&str> = self.mcp_servers.keys().map(String::as_str).collect();
                    let entries = if entries.is_empty() {
                        "there are none".to_owned()
                    } else {
                        format!("entries: {}", entries.join(", "))
                    };
                    return Err(format!(
                        "no mcp_servers entry named \"{server}\" ({entries})"
                    ));
                }
                let loads = if servers.is_empty() {
                    "it loads none".to_owned()
                } else {
                    format!("it loads: {}", servers.join(", "))
                };
                return Err(format!(
                    "\"{server}\" is not one of this agent's mcp_servers ({loads})"
                ));
            }
            allow::Entry::Mcp { .. } => {}
        }
        Ok(read)
    }

    /// One reference written under `agents.<name>.<key>` points at something the config knows.
    fn check_ref(&self, agent: &str, key: &str, r: &ModelRef) -> Result<(), ConfigError> {
        match r {
            ModelRef::Entry(entry) if !self.models.contains_key(entry) => Err(ConfigError::Agent(
                agent.to_owned(),
                format!("{key}: unknown model {entry:?}"),
            )),
            ModelRef::Inline { provider, .. } | ModelRef::All { provider }
                if !self.knows_provider(provider) =>
            {
                Err(ConfigError::Agent(
                    agent.to_owned(),
                    format!("{key}: unknown provider {provider:?}"),
                ))
            }
            _ => Ok(()),
        }
    }

    /// What `/model` and `-M` pick from for `agent`: its `choices:` when it writes any; else its `model:`
    /// alone, the one model it named; else — an agent that names nothing starts in the picker — every
    /// `models:` entry in declaration order. The default is the narrowest set the agent ASKED for (another
    /// agent's models are not this one's), and never an implied `provider:*`, because a wildcard is a
    /// network question and a default should cost nothing to answer.
    pub fn choices_of(&self, agent: &AgentConfig) -> Vec<ModelRef> {
        if !agent.choices.is_empty() {
            return agent.choices.clone();
        }
        if let Some(model) = &agent.model {
            return vec![model.clone()];
        }
        self.model_order
            .iter()
            .cloned()
            .map(ModelRef::Entry)
            .collect()
    }

    /// Whether `provider_name`/`id` is inside `choices`. A `provider:*` entry covers every id that provider
    /// serves, and a bare entry name covers the model it points at.
    pub fn choices_cover(&self, choices: &[ModelRef], provider_name: &str, id: &str) -> bool {
        choices.iter().any(|r| match r {
            ModelRef::Entry(name) => self
                .models
                .get(name)
                .is_some_and(|m| m.provider_or(name) == provider_name && m.id == id),
            ModelRef::Inline { provider, id: want } => provider == provider_name && want == id,
            ModelRef::All { provider } => provider == provider_name,
        })
    }

    /// Whether `name` is a configured provider or a built-in type.
    pub fn knows_provider(&self, name: &str) -> bool {
        self.providers.contains_key(name) || ProviderKind::is_known(name)
    }

    /// `<dir>/.iota.yaml` then `<dir>/.iota.yml`; first that exists (metadata Ok).
    pub fn find_config_file(dir: &Path) -> Option<PathBuf> {
        CONFIG_EXTS
            .iter()
            .map(|ext| dir.join(format!("{CONFIG_BASE}{ext}")))
            .find(|p| std::fs::metadata(p).is_ok())
    }

    /// The endpoint a provider name reaches: the `providers:` entry and the TYPE behind it (`type:`, else the
    /// name), or — for a name no entry declares — the built-in type of that name over a default entry.
    pub fn provider<'a>(&'a self, name: &'a str) -> Endpoint<'a> {
        static UNCONFIGURED: ProviderConfig = ProviderConfig {
            kind: String::new(),
            key: String::new(),
            url: String::new(),
        };
        match self.providers.get(name) {
            Some(config) => Endpoint {
                kind: config.kind_or(name),
                config,
            },
            None => Endpoint {
                kind: name,
                config: &UNCONFIGURED,
            },
        }
    }

    /// The agent a bare `iota` runs: [`DEFAULT_AGENT`], when the config declares it.
    ///
    /// The fallback is deliberately `agents:` only: a `models.default` or a `providers.default` says which
    /// model or endpoint it is, never how to drive one, so there is one entry point and not three.
    pub fn default_agent(&self) -> Option<&str> {
        self.agents
            .contains_key(DEFAULT_AGENT)
            .then_some(DEFAULT_AGENT)
    }

    /// What `iota run <name>` resolves: the `agents:` entry alone, with the model it defaults to and the
    /// endpoint that model rides on. `None` = no such agent.
    ///
    /// It used to fall through to `models:`, `providers:` and finally a built-in provider type, so one name
    /// could mean four things and a collision silently changed what ran. An agent is now the ONLY thing a run
    /// can name (brain page `cli-surface-agent-first`); the other two layers are reached through it.
    pub fn resolve_agent(&self, name: &str) -> Option<Resolved> {
        let mut agent_cfg = self.agents.get(name)?.clone();
        agent_cfg.choices = self.choices_of(&agent_cfg);
        let model = match &agent_cfg.model {
            Some(r) => self.model_of(r).unwrap_or_default(),
            // No `model:` — the run starts in the picker. The FIRST choice decides which endpoint the run
            // starts on (its provider, no id, none of its knobs: the picker's
            // pick evaluates them against the model it names), exactly as a `provider:*` at the head of the
            // old candidate list did.
            None => agent_cfg
                .choices
                .first()
                .and_then(|r| self.model_of(r))
                .map(|m| ModelConfig {
                    provider: m.provider,
                    ..ModelConfig::default()
                })
                .unwrap_or_default(),
        };
        let mut resolved = self.finish(name, model, agent_cfg);
        name.clone_into(&mut resolved.agent_name);
        Some(resolved)
    }

    /// The model a reference names: a `models:` entry, an inline `provider:id`, or the provider alone for a
    /// `provider:*` wildcard (which leaves `id` empty — that IS "ask the picker").
    pub fn model_of(&self, r: &ModelRef) -> Option<ModelConfig> {
        match r {
            ModelRef::Entry(name) => self.models.get(name).map(|m| {
                let mut m = m.clone();
                m.anchor_provider(name);
                m
            }),
            ModelRef::Inline { provider, id } => Some(ModelConfig {
                provider: provider.clone(),
                id: id.clone(),
                ..ModelConfig::default()
            }),
            ModelRef::All { provider } => Some(ModelConfig {
                provider: provider.clone(),
                ..ModelConfig::default()
            }),
        }
    }

    /// Fills the endpoint half of a [`Resolved`] from whatever provider the model landed on.
    fn finish(&self, name: &str, model: ModelConfig, agent: AgentConfig) -> Resolved {
        let provider_name = if model.provider.is_empty() {
            name.to_owned()
        } else {
            model.provider.clone()
        };
        let endpoint = self.provider(&provider_name);
        let provider_type = endpoint.kind.to_owned();
        let provider = endpoint.config.clone();
        Resolved {
            name: name.to_owned(),
            provider_name,
            provider_type,
            provider,
            model,
            agent,
            agent_name: String::new(),
        }
    }

    /// Every agent a run may name, in config order (`BTreeMap` = sorted): the `unknown agent` hint and
    /// `iota list agents`.
    pub fn agent_names(&self) -> Vec<String> {
        self.agents.keys().cloned().collect()
    }

    /// `None` → all; `Some([])` → empty; names → subset; unknown → `Err(UnknownMcpServer)`.
    pub fn mcp_servers_for(
        &self,
        agent_cfg: &AgentConfig,
    ) -> Result<BTreeMap<String, McpServerConfig>, ConfigError> {
        let Some(names) = &agent_cfg.mcp_servers else {
            return Ok(self.mcp_servers.clone());
        };
        names
            .iter()
            .map(|name| {
                self.mcp_servers
                    .get(name)
                    .map(|server_cfg| (name.clone(), server_cfg.clone()))
                    .ok_or_else(|| ConfigError::UnknownMcpServer(name.clone()))
            })
            .collect()
    }
}

/// The `models:` map of one document as a LIST, in the order it is written: serde's map decode into a
/// `BTreeMap` would sort the entries by name, and an agent without `choices:` offers them as declared.
fn ordered_models<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<(String, ModelEntry)>, D::Error> {
    struct OrderedModels;

    impl<'de> serde::de::Visitor<'de> for OrderedModels {
        type Value = Vec<(String, ModelEntry)>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of model entries")
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some(entry) = map.next_entry::<String, ModelEntry>()? {
                out.push(entry);
            }
            Ok(out)
        }
    }

    d.deserialize_any(OrderedModels)
}

/// ONE document, decoded: YAML syntax first ([`ConfigError::Parse`]), then the key audit, which is what makes
/// a misplaced or misspelled key an error naming its coordinate rather than a line nothing reads.
///
/// The bytes are parsed twice — once as a [`serde_norway::Value`] for the audit, once into the typed shape —
/// because only the raw form knows which ENTRY a key was written in, and only the typed decode reports a
/// field's type error with the line it is on. Config files are small; the clarity is worth the second pass.
fn decode(data: &[u8]) -> Result<ConfigFile, ConfigError> {
    let doc: serde_norway::Value =
        serde_norway::from_slice(data).map_err(|e| ConfigError::Parse(e.to_string()))?;
    strict::audit(&doc)?;
    serde_norway::from_slice(data).map_err(|e| ConfigError::Parse(e.to_string()))
}

/// The top-level `editor:` key.
pub(crate) const EDITOR: &str = "editor";

/// An `editor:` value as argv, split the way a shell would (quotes group, no expansion — the
/// program is run without a shell). Nothing to run (empty, blanks only) and unbalanced quotes are
/// mistakes with an obvious fix, so they fail the load rather than read as unset.
fn editor_argv(value: &str) -> Result<Vec<String>, ConfigError> {
    let fail = |message: &str| ConfigError::Key {
        at: EDITOR.to_owned(),
        message: message.to_owned(),
    };
    match shlex::split(value) {
        None => Err(fail(&format!("unbalanced quotes in {value:?}"))),
        Some(argv) if argv.is_empty() => Err(fail(
            "names no command — write the program to run, e.g. `vim` or `code --wait`",
        )),
        Some(argv) => Ok(argv),
    }
}

/// Whether ONE document is one a load accepts on its own: the YAML, the key audit, the typed decode
/// and the `editor:` value — what [`edit::write_editor`] checks before and after it writes.
pub(crate) fn check_document(data: &[u8]) -> Result<(), ConfigError> {
    let file = decode(data)?;
    file.editor.as_deref().map(editor_argv).transpose()?;
    Ok(())
}

/// The `mcp_servers:` entries of ONE document, decoded under the same audit as a load — what
/// [`edit::read_mcp_servers`] reads before it rewrites the block.
pub(crate) fn decode_mcp_servers(
    data: &[u8],
) -> Result<BTreeMap<String, McpServerConfig>, ConfigError> {
    decode(data).map(|file| file.mcp_servers)
}

/// `expand` on an owned string, allocating only when a `${…}` was substituted.
fn expand_owned(s: String, env: &Env) -> String {
    match expand(&s, env) {
        std::borrow::Cow::Borrowed(_) => s,
        std::borrow::Cow::Owned(expanded) => expanded,
    }
}

/// Config-level failures that abort a run.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A failure that belongs to ONE file of the stack, prefixed with the file it was written in (the
    /// cross-layer validation at the end of the load has no single file to name and stays unwrapped).
    #[error("config {path}: {source}")]
    File {
        /// The file as it was found.
        path: String,
        /// What is wrong inside it.
        #[source]
        source: Box<ConfigError>,
    },
    /// A key that does not belong where it was written — another layer's, retired, or unknown — or one
    /// whose value its layer cannot take (`agents.<name>.model` given a wildcard). `at` is the config
    /// coordinate (`agents.coder.tools.delegate`).
    #[error("{at}: {message}")]
    Key {
        /// The coordinate the key was written at.
        at: String,
        /// Which layer owns it, what replaced it, or what to write instead.
        message: String,
    },
    /// The document could not be decoded (only [`Config::parse`] surfaces this; `load` warns and drops the
    /// file instead).
    #[error("{0}")]
    Parse(String),
    /// `system_file:` could not be read (a silently empty system prompt is worse than failing loudly).
    #[error("system_file: {0}")]
    SystemFile(#[source] std::io::Error),
    /// An agent's `mcp_servers:` names a server the top-level map does not define.
    #[error("mcp_servers: {0:?} is not defined under the top-level mcp_servers")]
    UnknownMcpServer(String),
    /// A `models:` entry is malformed or points nowhere.
    #[error("models.{0}: {1}")]
    Model(String, String),
    /// An `agents:` entry is malformed or points nowhere.
    #[error("agents.{0}: {1}")]
    Agent(String, String),
    /// An `mcp_servers:` entry asks for something its transport cannot do.
    #[error("mcp_servers.{0}: {1}")]
    McpServer(String, String),
    /// A `defer_mode:` that the dialect of its model's provider cannot speak. It used to warn at runtime and
    /// silently fall back to `normal`; a protocol the provider does not implement is a configuration
    /// mistake, so it is refused where it is written.
    #[error(
        "models.{model}: defer_mode {mode:?} does not apply to provider type {kind} (see docs/design/tool-defer.md)"
    )]
    DeferMode {
        /// The `models:` entry.
        model: String,
        /// The mode as written.
        mode: String,
        /// The dialect it landed on.
        kind: ProviderKind,
    },
}
