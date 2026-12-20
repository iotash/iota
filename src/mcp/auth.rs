//! MCP OAuth 2.1 (brain page `mcp-cli-and-oauth`): the file token store, the login and logout flows, and the
//! runtime manager the streamable-HTTP transport is wrapped in for a server that logs in — `auth: oauth`, or
//! the default `auto` once a token file exists for its name (`mcp::transport::connect_one`).
//!
//! The protocol is rmcp's `auth` module (discovery per RFC 9728 → RFC 8414, dynamic registration per RFC
//! 7591, the PKCE authorization code grant, the refreshing `AuthClient`); what is iota's here is where the
//! tokens live and how the browser round trip is driven:
//!
//! - `~/.iota/mcp/auth/<name>.json`, mode 0600, written atomically — one file per server, holding rmcp's
//!   `StoredCredentials` beside the endpoint and the authorization-server metadata it was issued under, so a
//!   run refreshes a token without a discovery round trip. A token never enters a config file. Every iota
//!   process shares the file, so a refresh holds the lock file beside it (`<name>.json.lock`).
//! - `login`: discovery → the client's identity, in this order: a `client_id` from the config (or
//!   `--client-id`), else dynamic registration (RFC 7591) when the server offers it, else iota's Client ID
//!   Metadata Document ([`CLIENT_METADATA_URL`]) when the server accepts one, else an error that names the
//!   ways out → the authorization URL, with the scopes the RESOURCE asks for (its 401 challenge, its
//!   protected-resource metadata; `offline_access` beside them when the authorization server lists it, so a
//!   refresh token comes back; none at all when the resource names none) and the RFC 8707 `resource` →
//!   the browser (`$BROWSER`, else the platform opener; printed either way) → a loopback listener on
//!   `127.0.0.1:<random>/callback` collects the code, a pasted redirect URL is the fallback, five minutes is
//!   the deadline → the code is exchanged and the store written. A pre-registered client's redirect URI
//!   must match what was registered, so its listener is on a FIXED port (`redirect_port`, else
//!   `DEFAULT_REDIRECT_PORT`); the other two identities get a random one.
//! - `logout`: the file is removed; the token is revoked when the server publishes a revocation endpoint,
//!   and a failure there is not an error — the file is gone either way.

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use rmcp::transport::auth::{
    AuthError, AuthorizationCallback, AuthorizationManager, AuthorizationMetadata,
    AuthorizationMetadataSource, CredentialRefreshGuard, CredentialStore, OAuthClientConfig,
    StoredCredentials, WWWAuthenticateParams,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::sync::CancellationToken;

use crate::app::HostDirs;
use crate::app::env::Env;

/// The directory under `~/.iota` that holds one token file per server.
pub const AUTH_DIR: &str = "mcp/auth";

/// How long `login` waits for the browser to come back.
pub const LOGIN_TIMEOUT: Duration = Duration::from_mins(5);

/// The `client_name` sent with a dynamic registration.
const CLIENT_NAME: &str = "iota";

/// The Client ID Metadata Document iota publishes (draft-ietf-oauth-client-id-metadata-document, SEP-991):
/// the client id an authorization server that registers nobody dynamically but accepts one is given. The
/// document names the loopback redirect (`http://127.0.0.1/callback`, any port per RFC 8252 §7.3) and
/// `token_endpoint_auth_method: none`.
pub const CLIENT_METADATA_URL: &str = "https://iota.sh/oauth/client.json";

/// The `MCP-Protocol-Version` a discovery probe of the endpoint carries.
const PROBE_PROTOCOL_VERSION: &str = "2024-11-05";

/// The path the loopback listener answers.
const CALLBACK_PATH: &str = "/callback";

/// Mode of a token file: the owner alone.
const TOKEN_FILE_MODE: u32 = 0o600;

/// How often a refresh asks again for the lock another process holds (for about one token request).
const REFRESH_LOCK_POLL: Duration = Duration::from_millis(50);

/// The `McpError::Connect`-level text of a server whose store holds no usable token; the CLI hint is part of
/// it so every outlet (headless stderr, the REPL notice, `/tools`) says what to do.
pub fn not_logged_in(name: &str) -> String {
    format!("not logged in: run iota mcp login {name}")
}

/// The text of a server whose stored refresh token the authorization server refused (`invalid_grant`). The
/// answer does not say whether the token expired or was revoked, so neither does this.
pub fn login_rejected(name: &str) -> String {
    format!(
        "the stored login was rejected by the server (expired or revoked) — run iota mcp login {name}"
    )
}

// ---------------------------------------------------------------- the file

/// What `~/.iota/mcp/auth/<name>.json` holds.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TokenFile {
    /// The MCP endpoint the tokens were issued for (as expanded at login).
    pub url: String,
    /// The authorization server's metadata at login: the token endpoint a refresh posts to, the revocation
    /// endpoint a logout uses, the issuer the credentials are bound to.
    pub metadata: AuthorizationMetadata,
    /// rmcp's own record: client id, the token response, the scopes, when it was received.
    pub credentials: StoredCredentials,
}

/// Where one server's tokens stand, as `iota mcp list` and `get` say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    /// No file, or a file with no token in it.
    NotLoggedIn,
    /// A token, and a refresh token to renew it with — or one that is still valid.
    LoggedIn,
    /// An access token past its lifetime with nothing to refresh it.
    Expired,
}

impl LoginState {
    /// The words the listings print.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotLoggedIn => "not logged in",
            Self::LoggedIn => "logged in",
            Self::Expired => "expired",
        }
    }
}

/// One server's token file. `Clone` because rmcp's manager takes the store by value and the flow keeps its
/// own handle to read the outcome back.
#[derive(Clone, Debug)]
pub struct TokenStore {
    path: PathBuf,
    /// What a `save` from rmcp — which hands over the credentials alone — is written beside.
    url: String,
    metadata: Arc<std::sync::Mutex<Option<AuthorizationMetadata>>>,
    /// Whether the server refused this store's refresh token. Kept here because rmcp turns the refusal into
    /// "authorization required" before the transport sees it, which is also what a missing token is.
    refresh_rejected: Arc<AtomicBool>,
}

impl TokenStore {
    /// `<home>/.iota/mcp/auth/<name>.json`; `None` without a home directory.
    pub fn for_server(dirs: &HostDirs, name: &str, url: &str) -> Option<Self> {
        let path = dirs.app_home()?.join(AUTH_DIR).join(format!("{name}.json"));
        Some(Self {
            path,
            url: url.to_owned(),
            metadata: Arc::new(std::sync::Mutex::new(None)),
            refresh_rejected: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The file's path (for the messages that name it).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file, decoded; `None` when it does not exist.
    pub fn load(&self) -> std::io::Result<Option<TokenFile>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let file: TokenFile = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        // A refresh writes the credentials alone; the metadata it posts to is the file's.
        *crate::sync::lock(&self.metadata) = Some(file.metadata.clone());
        Ok(Some(file))
    }

    /// Writes the file (mode 0600, atomically).
    pub fn save(&self, file: &TokenFile) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(file).map_err(std::io::Error::other)?;
        crate::app::fs::write_atomic(&self.path, &bytes, Some(TOKEN_FILE_MODE))
    }

    /// Removes the file; a file that is not there is not an error.
    pub fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Where the tokens stand, read off the file: the shape rmcp serialises (`token_response.expires_in`,
    /// `token_received_at`, `token_response.refresh_token`).
    pub fn status(&self) -> LoginState {
        let Ok(Some(file)) = self.load() else {
            return LoginState::NotLoggedIn;
        };
        login_state(&file.credentials)
    }

    /// Whether a refresh through this store (or a clone of it) was refused as `invalid_grant`.
    pub(crate) fn refresh_rejected(&self) -> bool {
        self.refresh_rejected.load(Ordering::Relaxed)
    }

    /// The exclusive lock a refresh holds, released when the returned file is dropped. Its own file, never
    /// removed: the token file is replaced by a rename on every save, and a lock on the old inode would hold
    /// nobody back. Polled rather than waited for, so a caller that gives up (the connect deadline, an exit)
    /// leaves no thread blocked behind it.
    async fn lock_refresh(&self) -> std::io::Result<std::fs::File> {
        let mut path = self.path.clone().into_os_string();
        path.push(".lock");
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(REFRESH_LOCK_POLL).await;
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
    }

    /// Remembers the metadata a later `save` from rmcp is written beside.
    fn set_metadata(&self, metadata: AuthorizationMetadata) {
        *crate::sync::lock(&self.metadata) = Some(metadata);
    }
}

/// [`LoginState`] of a credentials record: a refresh token keeps a session alive across expiry; without one
/// the access token's own lifetime decides.
fn login_state(credentials: &StoredCredentials) -> LoginState {
    let Ok(value) = serde_json::to_value(credentials) else {
        return LoginState::NotLoggedIn;
    };
    let Some(token) = value.get("token_response").filter(|t| !t.is_null()) else {
        return LoginState::NotLoggedIn;
    };
    if token.get("refresh_token").is_some_and(|r| !r.is_null()) {
        return LoginState::LoggedIn;
    }
    let expires_in = token.get("expires_in").and_then(serde_json::Value::as_u64);
    let received_at = value
        .get("token_received_at")
        .and_then(serde_json::Value::as_u64);
    match (expires_in, received_at) {
        (Some(expires_in), Some(received_at)) if now_epoch_secs() >= received_at + expires_in => {
            LoginState::Expired
        }
        _ => LoginState::LoggedIn,
    }
}

/// Seconds the access token has left, when the record says.
pub fn expires_in(credentials: &StoredCredentials) -> Option<Duration> {
    let value = serde_json::to_value(credentials).ok()?;
    let expires_in = value.get("token_response")?.get("expires_in")?.as_u64()?;
    let received_at = value.get("token_received_at")?.as_u64()?;
    Some(Duration::from_secs(
        (received_at + expires_in).saturating_sub(now_epoch_secs()),
    ))
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The desugared `#[async_trait]` shape rmcp declares the trait in (the crate that writes it for you is not
/// a dependency of this one, and five methods do not justify it).
type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AuthError>> + Send + 'a>>;

/// `credentials` with no empty scope in `granted_scopes`. A token response whose `scope` is `""` (Logto's,
/// for a grant with no resource scope) reaches rmcp as one empty scope, which it sends back on every
/// refresh — and Logto answers `invalid_scope: refresh token missing requested scope`. The store is the one
/// place both the login's save and the run's load pass through.
fn without_empty_scopes(mut credentials: StoredCredentials) -> StoredCredentials {
    credentials.granted_scopes.retain(|s| !s.trim().is_empty());
    credentials
}

impl CredentialStore for TokenStore {
    fn load<'life0, 'async_trait>(
        &'life0 self,
    ) -> StoreFuture<'async_trait, Option<StoredCredentials>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            TokenStore::load(self)
                .map(|file| file.map(|f| without_empty_scopes(f.credentials)))
                .map_err(|e| AuthError::InternalError(format!("token store: {e}")))
        })
    }

    fn save<'life0, 'async_trait>(
        &'life0 self,
        credentials: StoredCredentials,
    ) -> StoreFuture<'async_trait, ()>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let metadata = crate::sync::lock(&self.metadata).clone().ok_or_else(|| {
                AuthError::InternalError(
                    "token store: no authorization metadata to save under".to_owned(),
                )
            })?;
            TokenStore::save(
                self,
                &TokenFile {
                    url: self.url.clone(),
                    metadata,
                    credentials: without_empty_scopes(credentials),
                },
            )
            .map_err(|e| AuthError::InternalError(format!("token store: {e}")))
        })
    }

    fn clear<'life0, 'async_trait>(&'life0 self) -> StoreFuture<'async_trait, ()>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            TokenStore::clear(self)
                .map_err(|e| AuthError::InternalError(format!("token store: {e}")))
        })
    }

    fn on_refresh_token_rejected<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _credentials: &'life1 StoredCredentials,
    ) -> StoreFuture<'async_trait, ()>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.refresh_rejected.store(true, Ordering::Relaxed);
            Ok(())
        })
    }

    /// A refresh token is single-use where the server rotates it (Logto's: one presented twice revokes the
    /// whole grant), and every iota process reads the same file. rmcp holds this across load, exchange and
    /// save, so the next process loads the token this one saved.
    fn acquire_refresh_guard<'life0, 'async_trait>(
        &'life0 self,
    ) -> StoreFuture<'async_trait, Option<CredentialRefreshGuard>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.lock_refresh()
                .await
                .map(|file| Some(CredentialRefreshGuard::new(file)))
                .map_err(|e| AuthError::CredentialStoreError(format!("refresh lock: {e}")))
        })
    }
}

// ---------------------------------------------------------------- the runtime manager

/// The manager a run wraps its transport in: the cached metadata and the stored client id, no network until
/// the first request. `client_secret` is the config's (expanded), for a pre-registered confidential client —
/// the store never holds it. `Ok(None)` = nothing stored (the caller reports "not logged in").
pub async fn runtime_manager(
    http: reqwest::Client,
    store: TokenStore,
    client_secret: Option<&str>,
) -> Result<Option<AuthorizationManager>, AuthError> {
    let Some(file) = store
        .load()
        .map_err(|e| AuthError::InternalError(format!("token store: {e}")))?
    else {
        return Ok(None);
    };
    let mut manager = AuthorizationManager::new(file.url.as_str()).await?;
    manager.with_client(http)?;
    manager.set_metadata(file.metadata);
    manager.set_credential_store(store);
    if !manager.initialize_from_store().await? {
        return Ok(None);
    }
    if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
        // `initialize_from_store` configures the client id alone; a refresh by a confidential client
        // authenticates with its secret.
        manager.configure_client(
            OAuthClientConfig::new(file.credentials.client_id.clone(), file.url.as_str())
                .with_client_secret(secret),
        )?;
    }
    Ok(Some(manager))
}

// ---------------------------------------------------------------- the probe

/// How long [`probe`] gives the endpoint to answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// What one bare `initialize` at the endpoint said — the question `iota mcp add --url` asks once the entry
/// is written, before it decides whether to start the login (Codex's `mcp add` asks the same one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    /// 401 or 403: the server wants a credential the request did not carry. Its `WWW-Authenticate`
    /// challenge, parsed, when it sent one.
    NeedsLogin(Challenge),
    /// 2xx: the server answered a request with no credential at all.
    Open,
    /// Nothing that says either way: not reachable, no answer in time, or another status. The text says
    /// which, in a few words.
    Unknown(String),
}

/// The parts of a 401/403's `WWW-Authenticate` challenge a login goes on (RFC 9728 §5.1); both empty when
/// the server sent a bare status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Challenge {
    /// `resource_metadata="…"`: where the protected-resource metadata is, resolved against the endpoint.
    pub resource_metadata: Option<String>,
    /// `scope="…"`: what the resource asks for.
    pub scope: Option<String>,
}

/// One `initialize` POST at `url` with no credential — the streamable-HTTP shape (JSON in, JSON or an
/// event stream out, the protocol version in its header), ten seconds to answer. Never an error: a probe
/// that could not be made is [`Probe::Unknown`].
pub async fn probe(http: &reqwest::Client, url: &str) -> Probe {
    let Ok(base) = reqwest::Url::parse(url) else {
        return Probe::Unknown("not a URL".to_owned());
    };
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROBE_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": CLIENT_NAME, "version": env!("CARGO_PKG_VERSION")},
        },
    });
    let response = http
        .post(base.clone())
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .header("MCP-Protocol-Version", PROBE_PROTOCOL_VERSION)
        .json(&body)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await;
    match response {
        Ok(response) => {
            let challenges: Vec<String> = response
                .headers()
                .get_all(reqwest::header::WWW_AUTHENTICATE)
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_owned))
                .collect();
            classify(response.status(), &challenges, &base)
        }
        Err(e) => Probe::Unknown(probe_failure(&e)),
    }
}

/// [`Probe`] of a status and the challenges beside it: 401/403 is the ask, with the first challenge that
/// says anything; 2xx is an answer; the rest says nothing about a login.
fn classify(status: reqwest::StatusCode, challenges: &[String], base: &reqwest::Url) -> Probe {
    match status {
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            let challenge = challenges
                .iter()
                .map(|header| {
                    let params = WWWAuthenticateParams::parse(header, base);
                    Challenge {
                        resource_metadata: params.resource_metadata_url.map(String::from),
                        scope: params.scope,
                    }
                })
                .find(|c| *c != Challenge::default())
                .unwrap_or_default();
            Probe::NeedsLogin(challenge)
        }
        s if s.is_success() => Probe::Open,
        s => Probe::Unknown(format!("HTTP {s}")),
    }
}

/// A few words on why the request got no answer: the deadline, else the innermost cause (the OS's
/// `Connection refused (os error 61)`, the resolver's sentence) rather than reqwest's wrapper around it.
fn probe_failure(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return format!(
            "no answer within {}",
            crate::text::go_duration(PROBE_TIMEOUT)
        );
    }
    let mut cause: &dyn std::error::Error = e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

// ---------------------------------------------------------------- login

/// How the authorization URL reaches the user.
#[derive(Clone, Debug)]
pub enum Browser {
    /// `$BROWSER` when set, else the platform's opener (`open` / `xdg-open` / `start`).
    Open(Env),
    /// Print the URL only (`--no-browser`, or a build that knows it has no desktop).
    Print,
}

/// What `login` says as it goes; the caller prints it where its user looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginStep {
    /// The redirect URI the callback listener answers on — what a pre-registered client must have registered.
    Redirect(String),
    /// How the client identified itself: the id and where it came from.
    Identity {
        /// The client id sent to the authorization server.
        client_id: String,
        /// `pre-registered`, `dynamic registration` or `client id metadata document`.
        source: &'static str,
    },
    /// The authorization URL, for the user to open (or to copy when the browser cannot be opened).
    AuthUrl(String),
    /// The browser could not be started: the text, so the user opens the URL by hand.
    BrowserFailed(String),
    /// Waiting on the loopback listener (and on a pasted redirect URL when the caller offers one).
    Waiting {
        /// Whether the caller reads a pasted URL too.
        paste: bool,
    },
}

/// What a login needs.
pub struct LoginRequest<'a> {
    /// The server name (the token file's, and the messages').
    pub name: &'a str,
    /// The MCP endpoint, expanded.
    pub url: &'a str,
    /// The run's HTTP client (proxy, TLS).
    pub http: reqwest::Client,
    /// Where the tokens go.
    pub store: TokenStore,
    /// How the URL reaches the user.
    pub browser: Browser,
    /// A pasted redirect URL, when the caller can read one (`None` = the listener alone).
    pub paste: Option<Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>>,
    /// Cancels the wait.
    pub cancel: &'a CancellationToken,
    /// A client id registered out of band (the config's `client_id`, or `--client-id`): used as it is,
    /// before any registration.
    pub client_id: Option<String>,
    /// The secret paired with it, expanded from the config's `${env:VAR}`.
    pub client_secret: Option<String>,
    /// The loopback port a pre-registered client's redirect URI was registered with (`None` = the default);
    /// ignored without a `client_id`.
    pub redirect_port: Option<u16>,
}

/// A finished login.
#[derive(Debug)]
pub struct LoginOutcome {
    /// The access token's lifetime, when the server said.
    pub expires_in: Option<Duration>,
    /// The token file.
    pub path: PathBuf,
}

/// Why a login did not finish.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// The server gave no sign of wanting a login: no 401 challenge at the endpoint, no protected-resource
    /// metadata at the well-known locations, no authorization-server metadata either. (rmcp would fall back
    /// to endpoints synthesised from the URL; a login against those is a guess, so it stops here.)
    #[error(
        "{name} does not ask for a login (no 401 challenge, no protected resource metadata at {url})"
    )]
    NoMetadata {
        /// The server name.
        name: String,
        /// The endpoint, expanded.
        url: String,
    },
    /// No way to identify the client: nothing configured, no registration endpoint, no metadata-document
    /// support. The text names the ways out.
    #[error(
        "the authorization server offers no dynamic client registration and does not accept a client id metadata document, and no client id is configured: register a client with the server's operator and give it to iota — `iota mcp add <name> --url <url> --client-id <id> [--client-secret-env VAR]`, or `iota mcp login <name> --client-id <id>` for this login"
    )]
    NoClientIdentity,
    /// The browser did not come back in time.
    #[error("no callback within {}", crate::text::go_duration(*.0))]
    Timeout(Duration),
    /// The wait was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The callback carried an `error` instead of a code (RFC 6749 §4.1.2.1): the code, then the description
    /// and the URI when the server sent them — `access_denied — <description> (<uri>)` — and, for an
    /// `access_denied` with no description against a client id metadata document, the one thing that has been
    /// seen to cause it.
    #[error("the authorization server refused: {}{}", refusal_text(.error, .description.as_deref(), .uri.as_deref()), hint.map(|h| format!("; {h}")).unwrap_or_default())]
    Refused {
        /// The `error` code.
        error: String,
        /// `error_description`, when sent.
        description: Option<String>,
        /// `error_uri`, when sent.
        uri: Option<String>,
        /// What to try, when the shape of the refusal points somewhere.
        hint: Option<&'static str>,
    },
    /// A pre-registered client's fixed port is taken.
    #[error(
        "port {0} on 127.0.0.1 is in use, and a pre-registered client's redirect URI must match exactly: free it, or register another port and give it with --redirect-port"
    )]
    PortInUse(u16),
    /// The loopback listener could not be bound or read.
    #[error("loopback listener: {0}")]
    Listener(#[from] std::io::Error),
    /// rmcp's own failure text (discovery, registration, the exchange). Boxed: rmcp's `AuthError` carries
    /// URLs in some variants, and unboxed it would make every `Result` up to `CliError` large.
    #[error("{0}")]
    Auth(#[source] Box<AuthError>),
}

impl From<AuthError> for LoginError {
    fn from(e: AuthError) -> Self {
        Self::Auth(Box::new(e))
    }
}

/// The whole flow (module doc). The store is written by the exchange; the outcome reads it back.
pub async fn login(
    req: LoginRequest<'_>,
    report: &mut dyn FnMut(LoginStep),
) -> Result<LoginOutcome, LoginError> {
    let LoginRequest {
        name,
        url,
        http,
        store,
        browser,
        paste,
        cancel,
        client_id,
        client_secret,
        redirect_port,
    } = req;
    let mut manager = AuthorizationManager::new(url).await?;
    manager.with_client(http.clone())?;
    manager.set_credential_store(store.clone());
    let resolution = manager.resolve_metadata().await?;
    if resolution.source == AuthorizationMetadataSource::LegacyEndpointFallback {
        return Err(LoginError::NoMetadata {
            name: name.to_owned(),
            url: url.to_owned(),
        });
    }
    let metadata = resolution.metadata;
    store.set_metadata(metadata.clone());
    manager.set_metadata(metadata.clone());
    let scopes = login_scopes(&http, url, &metadata).await;
    let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();

    // A pre-registered client's redirect URI was registered with a port, so its listener is on that port;
    // the other identities tell the server the port they got.
    let client_id = client_id.filter(|id| !id.is_empty());
    let listener = match client_id {
        Some(_) => {
            let fixed = redirect_port.unwrap_or(crate::mcp::config::DEFAULT_REDIRECT_PORT);
            tokio::net::TcpListener::bind(("127.0.0.1", fixed))
                .await
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::AddrInUse => LoginError::PortInUse(fixed),
                    _ => LoginError::Listener(e),
                })?
        }
        None => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    report(LoginStep::Redirect(redirect_uri.clone()));
    // The client's identity, in order: what the config says, what the server registers, what it accepts.
    // (rmcp's `AuthorizationSession` puts the metadata document before registration and chooses the scopes
    // itself, so the steps are taken here, one manager call each.)
    let (client_id, source) = if let Some(id) = client_id {
        let mut config = OAuthClientConfig::new(id.clone(), redirect_uri.clone());
        if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
            config = config.with_client_secret(secret);
        }
        manager.configure_client(config)?;
        (id, "pre-registered")
    } else if metadata.registration_endpoint.is_some() {
        let registered = manager
            .register_client(CLIENT_NAME, &redirect_uri, &scope_refs)
            .await?;
        (registered.client_id, "dynamic registration")
    } else if accepts_metadata_document(&metadata) {
        manager.configure_client(OAuthClientConfig::new(
            CLIENT_METADATA_URL,
            redirect_uri.clone(),
        ))?;
        (
            CLIENT_METADATA_URL.to_owned(),
            "client id metadata document",
        )
    } else {
        return Err(LoginError::NoClientIdentity);
    };
    report(LoginStep::Identity { client_id, source });
    let auth_url = with_consent_prompt(&manager.get_authorization_url(&scope_refs).await?);
    report(LoginStep::AuthUrl(auth_url.clone()));
    if let Browser::Open(env) = &browser
        && let Err(e) = open_url(env, &auth_url)
    {
        report(LoginStep::BrowserFailed(e));
    }
    report(LoginStep::Waiting {
        paste: paste.is_some(),
    });

    let callback = wait_for_callback(&listener, port, name, source, paste, cancel).await?;
    let callback = AuthorizationCallback::from_redirect_url(&callback)?;
    manager
        .exchange_code_for_token_with_issuer(
            &callback.code,
            &callback.csrf_token,
            callback.issuer.as_deref(),
        )
        .await?;
    let expires_in = store
        .load()
        .ok()
        .flatten()
        .and_then(|f| expires_in(&f.credentials));
    Ok(LoginOutcome {
        expires_in,
        path: store.path().to_path_buf(),
    })
}

/// Appends each space-separated scope of `scope` that is not there yet (order kept).
fn push(scopes: &mut Vec<String>, scope: &str) {
    for s in scope.split_whitespace() {
        if !scopes.iter().any(|have| have == s) {
            scopes.push(s.to_owned());
        }
    }
}

/// `auth_url` with `prompt=consent` on it (OIDC Core §3.1.2.1), unless it names a prompt already.
///
/// Every login asks for the consent prompt, as Claude Code does: a Logto tenant answered a request without
/// it with a bare `access_denied` right after the consent page (namebeta, 2026-09-19 — the one parameter
/// that separated a refused login from a working one). Logto's reason, as namebeta found it: a third-party
/// client's consent page lists only the resource scopes the user's roles hold, and with none held the
/// consent path writes an EMPTY grant and passes, while a request that did not ask for the prompt is checked
/// against that grant and refused. A server that does not know the parameter ignores it (RFC 6749 §3.1).
/// rmcp's builder has no extra-parameter hook, so the URL it returns is edited; the state and the PKCE
/// verifier rmcp stored are keyed by the `state` value, which the edit keeps.
fn with_consent_prompt(auth_url: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(auth_url) else {
        return auth_url.to_owned();
    };
    if url.query_pairs().any(|(k, _)| k == "prompt") {
        return auth_url.to_owned();
    }
    url.query_pairs_mut().append_pair("prompt", "consent");
    url.into()
}

/// Whether the authorization server takes a URL as the client id (`client_id_metadata_document_supported`).
fn accepts_metadata_document(metadata: &AuthorizationMetadata) -> bool {
    metadata
        .additional_fields
        .get("client_id_metadata_document_supported")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// The scopes a login asks for: what the RESOURCE names — the `scope` of the endpoint's 401 challenge and the
/// `scopes_supported` of its protected-resource metadata (RFC 9728) — plus `offline_access` when the
/// authorization server lists it (RFC 8414 `scopes_supported`; an OIDC-flavoured server issues a refresh
/// token for it) — with or without resource scopes, since a refresh token is wanted either way and Logto
/// refuses a request that names no scope at all. Empty only when neither names one: the request then
/// carries no `scope` rather than everything the authorization server could grant.
async fn login_scopes(
    http: &reqwest::Client,
    url: &str,
    metadata: &AuthorizationMetadata,
) -> Vec<String> {
    let mut scopes: Vec<String> = Vec::new();
    let Ok(base) = reqwest::Url::parse(url) else {
        return Vec::new();
    };
    // The endpoint's own challenge: its `scope`, and where its metadata is.
    let mut metadata_url = None;
    if let Ok(response) = http
        .get(url)
        .header("MCP-Protocol-Version", PROBE_PROTOCOL_VERSION)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        && response.status() == reqwest::StatusCode::UNAUTHORIZED
    {
        for value in response
            .headers()
            .get_all(reqwest::header::WWW_AUTHENTICATE)
        {
            let Ok(header) = value.to_str() else { continue };
            let params = WWWAuthenticateParams::parse(header, &base);
            if let Some(scope) = &params.scope {
                push(&mut scopes, scope);
            }
            if metadata_url.is_none() {
                metadata_url = params.resource_metadata_url;
            }
        }
    }
    // The protected-resource metadata: the challenge's pointer, else the well-known locations.
    let mut candidates: Vec<reqwest::Url> = metadata_url.into_iter().collect();
    let path = base.path().trim_matches('/').to_owned();
    let well_known = if path.is_empty() {
        vec!["/.well-known/oauth-protected-resource".to_owned()]
    } else {
        vec![
            format!("/.well-known/oauth-protected-resource/{path}"),
            format!("/{path}/.well-known/oauth-protected-resource"),
            "/.well-known/oauth-protected-resource".to_owned(),
        ]
    };
    for p in well_known {
        let mut u = base.clone();
        u.set_query(None);
        u.set_fragment(None);
        u.set_path(&p);
        if !candidates.contains(&u) {
            candidates.push(u);
        }
    }
    for candidate in candidates {
        let Ok(response) = http
            .get(candidate)
            .timeout(Duration::from_secs(15))
            .send()
            .await
        else {
            continue;
        };
        if response.status() != reqwest::StatusCode::OK {
            continue;
        }
        let Ok(doc) = response.json::<serde_json::Value>().await else {
            continue;
        };
        if let Some(supported) = doc
            .get("scopes_supported")
            .and_then(serde_json::Value::as_array)
        {
            for s in supported.iter().filter_map(serde_json::Value::as_str) {
                push(&mut scopes, s);
            }
        }
        break;
    }
    // `offline_access` is the authorization server's business, not the resource's: a refresh token is wanted
    // whether or not the resource names a scope — and Logto refuses a request that names none at all
    // (namebeta, 2026-09-20, once its resource stopped naming any).
    if metadata
        .scopes_supported
        .as_ref()
        .is_some_and(|s| s.iter().any(|x| x == "offline_access"))
    {
        push(&mut scopes, "offline_access");
    }
    scopes
}

/// The line a [`LoginStep`] prints, the same in the CLI and the REPL; `None` for a step that says nothing on
/// its own (the wait is announced by the caller, which knows whether it reads a pasted URL).
pub fn step_line(step: &LoginStep) -> Option<String> {
    match step {
        LoginStep::Redirect(uri) => Some(format!("Redirect: {uri}")),
        LoginStep::Identity { client_id, source } => {
            Some(format!("Client: {client_id} ({source})"))
        }
        LoginStep::AuthUrl(url) => Some(format!("Open this URL to log in:\n  {url}")),
        LoginStep::BrowserFailed(e) => Some(format!("(the browser could not be started: {e})")),
        LoginStep::Waiting { .. } => None,
    }
}

/// The line a finished login prints.
pub fn logged_in_line(name: &str, outcome: &LoginOutcome) -> String {
    let lifetime = outcome
        .expires_in
        .map(|d| format!("; the token expires in {}", crate::text::go_duration(d)))
        .unwrap_or_default();
    format!(
        "Logged in to {name}{lifetime} (saved to {})",
        outcome.path.display()
    )
}

/// The redirect URL, from whichever source answers first: the loopback listener, the pasted line, the deadline,
/// the cancel token.
async fn wait_for_callback(
    listener: &tokio::net::TcpListener,
    port: u16,
    name: &str,
    source: &'static str,
    paste: Option<Pin<Box<dyn Future<Output = Option<String>> + Send + '_>>>,
    cancel: &CancellationToken,
) -> Result<String, LoginError> {
    let deadline = tokio::time::sleep(LOGIN_TIMEOUT);
    tokio::pin!(deadline);
    // A source that yields `None` (stdin at EOF) is out of the race, not the end of it.
    let mut paste = paste;
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                if let Some(url) = serve_callback(stream, port, name, source).await? {
                    return Ok(url);
                }
            }
            pasted = async { match paste.as_mut() { Some(p) => p.await, None => std::future::pending().await } } => {
                match pasted {
                    Some(line) if !line.trim().is_empty() => return Ok(line.trim().to_owned()),
                    _ => paste = None,
                }
            }
            () = &mut deadline => return Err(LoginError::Timeout(LOGIN_TIMEOUT)),
            () = cancel.cancelled() => return Err(LoginError::Cancelled),
        }
    }
}

/// One connection on the loopback listener: the request line's target is the redirect; anything but
/// `/callback` (a favicon probe) is answered 404 and ignored. Returns the full redirect URL to hand to rmcp,
/// or `Err(Refused)` when the server sent `error=` instead of a code.
async fn serve_callback(
    mut stream: tokio::net::TcpStream,
    port: u16,
    name: &str,
    source: &'static str,
) -> Result<Option<String>, LoginError> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    // The head alone: a browser's GET is well under the cap, and a client that sends more is not one.
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let target = head
        .lines()
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .unwrap_or_default()
        .to_owned();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    if path != CALLBACK_PATH {
        respond(&mut stream, "404 Not Found", "Not found.").await;
        return Ok(None);
    }
    if let Some(error) = query_param(query, "error") {
        let description = query_param(query, "error_description").filter(|d| !d.is_empty());
        let uri = query_param(query, "error_uri").filter(|u| !u.is_empty());
        // The whole callback, minus the code it does not carry anyway, on the developer's tap: a refusal
        // with no description leaves nothing else to go on (a `state` mismatch, an unexpected parameter).
        tracing::debug!("oauth callback refused: {}", without_param(query, "code"));
        let text = refusal_text(&error, description.as_deref(), uri.as_deref());
        respond(
            &mut stream,
            "400 Bad Request",
            &format!("Login failed: {text}"),
        )
        .await;
        // Seen on a Logto Cloud tenant: consent given, then `access_denied` with no reason. Once that was the
        // missing `prompt=consent` (sent since); what is left is a tenant that takes no URL-shaped client id
        // at all (Logto's "dynamic app" is off) — the way around is an application registered there.
        let hint = (error == "access_denied"
            && description.is_none()
            && source == "client id metadata document")
            .then_some(
                "the server gave no reason; if this is a Logto tenant, it may not accept a client id metadata document (its dynamic app setting is off) — ask its operator, or register iota as a third-party application there and add it with --client-id",
            );
        return Err(LoginError::Refused {
            error,
            description,
            uri,
            hint,
        });
    }
    respond(
        &mut stream,
        "200 OK",
        &format!("Logged in to {name}. You can close this window."),
    )
    .await;
    Ok(Some(format!("http://127.0.0.1:{port}{target}")))
}

/// One HTML page, then the connection closes. `text` is escaped: part of it can be the authorization
/// server's own `error_description`, and a page on localhost is still a page.
async fn respond(stream: &mut tokio::net::TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><title>iota</title><p>{}</p>",
        html_escape(text)
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// `&`, `<`, `>` and `"` as entities.
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// `<error> — <description> (<uri>)`, each part only when there is one.
fn refusal_text(error: &str, description: Option<&str>, uri: Option<&str>) -> String {
    let mut text = error.to_owned();
    if let Some(description) = description {
        text.push_str(" — ");
        text.push_str(description);
    }
    if let Some(uri) = uri {
        text.push_str(" (");
        text.push_str(uri);
        text.push(')');
    }
    text
}

/// `query` with every `key=` pair removed, otherwise verbatim (still encoded).
fn without_param(query: &str, key: &str) -> String {
    query
        .split('&')
        .filter(|pair| pair.split_once('=').map_or(*pair, |(k, _)| k) != key)
        .collect::<Vec<_>>()
        .join("&")
}

/// The decoded value of `key` in a query string.
fn query_param(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| percent_decode(v))
}

/// `%XX` and `+` of an `application/x-www-form-urlencoded` value.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = &value[i + 1..i + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Starts the user's browser on `url`: `$BROWSER` (a command line; the URL is appended) when set, else the
/// platform opener. The child is detached; only a spawn failure is reported.
pub fn open_url(env: &Env, url: &str) -> Result<(), String> {
    let (program, args): (String, Vec<String>) =
        match env.var("BROWSER").filter(|b| !b.trim().is_empty()) {
            Some(browser) => {
                let mut parts = browser.split_whitespace().map(str::to_owned);
                let program = parts.next().unwrap_or_default();
                (program, parts.collect())
            }
            None if cfg!(target_os = "macos") => ("open".to_owned(), Vec::new()),
            None if cfg!(windows) => (
                "cmd".to_owned(),
                vec!["/C".to_owned(), "start".to_owned(), String::new()],
            ),
            None => ("xdg-open".to_owned(), Vec::new()),
        };
    std::process::Command::new(&program)
        .args(&args)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start {program}: {e}"))
}

// ---------------------------------------------------------------- logout

/// Forgets the tokens: revokes the refresh token (else the access token) when the server publishes a
/// revocation endpoint — a failure there is ignored — and removes the file. `Ok(false)` = there was no file.
pub async fn logout(http: &reqwest::Client, store: &TokenStore) -> std::io::Result<bool> {
    let Some(file) = store.load()? else {
        return Ok(false);
    };
    if let Some(endpoint) = file
        .metadata
        .additional_fields
        .get("revocation_endpoint")
        .and_then(serde_json::Value::as_str)
        && let Some((token, hint)) = revocable_token(&file.credentials)
    {
        let body = form_encode(&[
            ("token", token.as_str()),
            ("token_type_hint", hint),
            ("client_id", file.credentials.client_id.as_str()),
        ]);
        let _ = http
            .post(endpoint)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
    }
    store.clear()?;
    Ok(true)
}

/// `application/x-www-form-urlencoded` of `pairs` (RFC 7009 takes a form body; reqwest's own encoder is a
/// feature this crate does not enable).
fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        form_escape(&mut out, k);
        out.push('=');
        form_escape(&mut out, v);
    }
    out
}

/// Unreserved characters as they are, a space as `+`, everything else `%XX`.
fn form_escape(out: &mut String, value: &str) {
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

/// The refresh token (which revokes the grant) when there is one, else the access token, with its hint.
fn revocable_token(credentials: &StoredCredentials) -> Option<(String, &'static str)> {
    let value = serde_json::to_value(credentials).ok()?;
    let token = value.get("token_response")?;
    if let Some(refresh) = token
        .get("refresh_token")
        .and_then(serde_json::Value::as_str)
    {
        return Some((refresh.to_owned(), "refresh_token"));
    }
    token
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .map(|access| (access.to_owned(), "access_token"))
}

#[cfg(test)]
mod tests {
    use super::{percent_decode, query_param};

    #[test]
    fn query_params_decode_the_form_encoding() {
        assert_eq!(
            super::form_encode(&[("token", "a b/c~"), ("hint", "x")]),
            "token=a+b%2Fc~&hint=x"
        );
        assert_eq!(
            query_param("code=a%2Fb+c&state=s", "code").as_deref(),
            Some("a/b c")
        );
        assert_eq!(query_param("code=x&state=s", "state").as_deref(), Some("s"));
        assert_eq!(query_param("code=x", "error"), None);
        assert_eq!(query_param("error", "error").as_deref(), Some(""));
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(
            super::html_escape("a <b> & \"c\""),
            "a &lt;b&gt; &amp; &quot;c&quot;"
        );
    }

    #[test]
    fn a_probe_is_read_off_the_status_and_the_challenge() {
        use super::{Challenge, Probe, classify};
        let base = reqwest::Url::parse("https://mcp.example/api/mcp").unwrap();
        let status = |code: u16| reqwest::StatusCode::from_u16(code).unwrap();
        // 401 with the challenge: the ask, and where the login starts from.
        assert_eq!(
            classify(
                status(401),
                &["Bearer resource_metadata=\"https://mcp.example/.well-known/oauth-protected-resource/api/mcp\", scope=\"mcp\"".to_owned()],
                &base
            ),
            Probe::NeedsLogin(Challenge {
                resource_metadata: Some(
                    "https://mcp.example/.well-known/oauth-protected-resource/api/mcp".to_owned()
                ),
                scope: Some("mcp".to_owned()),
            })
        );
        // A relative pointer is resolved against the endpoint; the first challenge that says anything wins.
        assert_eq!(
            classify(
                status(401),
                &[
                    "Basic realm=\"x\"".to_owned(),
                    "Bearer resource_metadata=\"/.well-known/oauth-protected-resource\"".to_owned()
                ],
                &base
            ),
            Probe::NeedsLogin(Challenge {
                resource_metadata: Some(
                    "https://mcp.example/.well-known/oauth-protected-resource".to_owned()
                ),
                scope: None,
            })
        );
        // A bare 403 is the ask too, with nothing to go on.
        assert_eq!(
            classify(status(403), &[], &base),
            Probe::NeedsLogin(Challenge::default())
        );
        // Any success is an open server.
        assert_eq!(classify(status(200), &[], &base), Probe::Open);
        assert_eq!(classify(status(202), &[], &base), Probe::Open);
        // Everything else says nothing about a login.
        assert_eq!(
            classify(status(404), &[], &base),
            Probe::Unknown("HTTP 404 Not Found".to_owned())
        );
        assert_eq!(
            classify(status(500), &[], &base),
            Probe::Unknown("HTTP 500 Internal Server Error".to_owned())
        );
        assert_eq!(
            classify(status(302), &[], &base),
            Probe::Unknown("HTTP 302 Found".to_owned())
        );
    }

    #[test]
    fn the_authorization_url_asks_for_the_consent_prompt() {
        use super::with_consent_prompt;
        assert_eq!(
            with_consent_prompt("https://as.example/auth?response_type=code&state=s%2Fx"),
            "https://as.example/auth?response_type=code&state=s%2Fx&prompt=consent"
        );
        // A prompt the builder named is kept as it is.
        assert_eq!(
            with_consent_prompt("https://as.example/auth?prompt=login&state=s"),
            "https://as.example/auth?prompt=login&state=s"
        );
        // Not a URL: handed back untouched rather than lost.
        assert_eq!(with_consent_prompt("not a url"), "not a url");
    }

    #[test]
    fn a_refusal_names_what_the_server_sent() {
        use super::{LoginError, refusal_text, without_param};
        assert_eq!(refusal_text("access_denied", None, None), "access_denied");
        assert_eq!(
            refusal_text("access_denied", Some("the user said no"), None),
            "access_denied — the user said no"
        );
        assert_eq!(
            refusal_text(
                "invalid_scope",
                None,
                Some("https://as.example/errors/scope")
            ),
            "invalid_scope (https://as.example/errors/scope)"
        );
        assert_eq!(
            LoginError::Refused {
                error: "access_denied".to_owned(),
                description: Some("the user said no".to_owned()),
                uri: Some("https://as.example/errors/denied".to_owned()),
                hint: None,
            }
            .to_string(),
            "the authorization server refused: access_denied — the user said no (https://as.example/errors/denied)"
        );
        assert_eq!(
            LoginError::Refused {
                error: "access_denied".to_owned(),
                description: None,
                uri: None,
                hint: Some("try the other door"),
            }
            .to_string(),
            "the authorization server refused: access_denied; try the other door"
        );
        assert_eq!(
            without_param("error=access_denied&code=secret&state=s&code=again", "code"),
            "error=access_denied&state=s"
        );
        assert_eq!(without_param("error", "code"), "error");
    }
}
