//! Third-party MCP servers (OT plan c95247a4): named instances, where they are enabled, the
//! built-in preset catalog and the driver-neutral set a run resolves to.
//!
//! A secret's value never appears in any type here. An instance stores, for each secret env var or
//! header, only a [`McpValue::Secret`] marker carrying a masked hint once a value is saved; the
//! value itself lives in the daemon's secret store under [`secret_ref`].

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{McpInstanceId, RepositoryId, UnixMillis};

/// The name of the built-in OpenThrottle instance, which runs `ot-mcp` (OT plan c95247a4).
pub const BUILTIN_MCP_NAME: &str = "openthrottle";

/// The longest instance name accepted.
pub const MCP_NAME_MAX: usize = 48;

/// Why a value was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum McpValueError {
    #[error(
        "{0:?} is not a valid MCP server name: use 1–{MCP_NAME_MAX} lower-case letters, digits \
         and single hyphens, starting with a letter"
    )]
    Name(String),
    #[error("{0:?} is not an http or https URL with a host")]
    Url(String),
    #[error("{0:?} is not a valid tool name: use `*` or letters, digits, `_` and `-`")]
    Tool(String),
    #[error("{0:?} is not a valid environment variable name")]
    EnvName(String),
    #[error("{0:?} is not a valid HTTP header name")]
    HeaderName(String),
    #[error("the command is empty")]
    Command,
    #[error("no preset is called {0:?}")]
    Preset(String),
    #[error("OAuth sign-in works only for an HTTP MCP server")]
    OAuthTransport,
}

/// An instance's name: a slug, unique, and the key its tools appear under (`mcp__<name>__*`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct McpName(String);

impl McpName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The prefix every tool of this server has in an agent run, without the tool part.
    #[must_use]
    pub fn tool_prefix(&self) -> String {
        format!("mcp__{}__", self.0)
    }
}

impl FromStr for McpName {
    type Err = McpValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let ok = !s.is_empty()
            && s.len() <= MCP_NAME_MAX
            && s.starts_with(|c: char| c.is_ascii_lowercase())
            && !s.ends_with('-')
            && !s.contains("--")
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(McpValueError::Name(s.to_owned()))
        }
    }
}

impl TryFrom<String> for McpName {
    type Error = McpValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<McpName> for String {
    fn from(name: McpName) -> Self {
        name.0
    }
}

impl fmt::Display for McpName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One env var or header value of an instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpValue {
    /// Stored as it is, in the database and the run's config.
    Plain { value: String },
    /// Kept in the secret store. `prefix` is sent before it (`Bearer `), so the user saves only the
    /// token. `hint` is the masked value ([`mask_secret`]) once one is saved, `None` until then.
    #[serde(rename_all = "camelCase")]
    Secret {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
}

impl McpValue {
    /// A plain value.
    #[must_use]
    pub fn plain(value: impl Into<String>) -> Self {
        Self::Plain {
            value: value.into(),
        }
    }

    /// A secret with no value saved yet.
    #[must_use]
    pub fn secret(prefix: Option<&str>) -> Self {
        Self::Secret {
            prefix: prefix.map(str::to_owned),
            hint: None,
        }
    }

    /// Whether this is a secret.
    #[must_use]
    pub const fn is_secret(&self) -> bool {
        matches!(self, Self::Secret { .. })
    }
}

/// How the agent reaches the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpTransport {
    /// A child process speaking MCP over stdin and stdout.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, McpValue>,
    },
    /// A remote server over streamable HTTP.
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, McpValue>,
    },
}

impl McpTransport {
    /// Check the URL, command, env var names and header names.
    ///
    /// # Errors
    /// The first value that is not valid.
    pub fn check(&self) -> Result<(), McpValueError> {
        match self {
            Self::Stdio { command, env, .. } => {
                if command.trim().is_empty() {
                    return Err(McpValueError::Command);
                }
                env.keys().try_for_each(|key| check_env_name(key))
            }
            Self::Http { url, headers } => {
                check_url(url)?;
                headers.keys().try_for_each(|key| check_header_name(key))
            }
        }
    }

    /// Every env var or header, with the field that names it.
    #[must_use]
    pub fn fields(&self) -> Vec<(McpField, &McpValue)> {
        match self {
            Self::Stdio { env, .. } => env
                .iter()
                .map(|(key, value)| (McpField::Env(key.clone()), value))
                .collect(),
            Self::Http { headers, .. } => headers
                .iter()
                .map(|(key, value)| (McpField::Header(key.clone()), value))
                .collect(),
        }
    }

    /// The value of one field, when the transport has it.
    #[must_use]
    pub fn field_mut(&mut self, field: &McpField) -> Option<&mut McpValue> {
        match (self, field) {
            (Self::Stdio { env, .. }, McpField::Env(key)) => env.get_mut(key),
            (Self::Http { headers, .. }, McpField::Header(key)) => headers.get_mut(key),
            _ => None,
        }
    }

    /// Carry saved secret hints over from `old` to the same secret fields here, so editing an
    /// instance does not forget which secrets it has.
    pub fn keep_hints_from(&mut self, old: &Self) {
        for (field, value) in old.fields() {
            if let McpValue::Secret {
                hint: Some(saved), ..
            } = value
                && let Some(McpValue::Secret { hint, .. }) = self.field_mut(&field)
                && hint.is_none()
            {
                *hint = Some(saved.clone());
            }
        }
    }
}

/// One env var (stdio) or header (HTTP) of an instance: what a secret is saved against.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "camelCase")]
pub enum McpField {
    Env(String),
    Header(String),
}

impl fmt::Display for McpField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(name) => write!(f, "env:{name}"),
            Self::Header(name) => write!(f, "header:{name}"),
        }
    }
}

/// `env:NAME` or `header:Name`; a bare name is taken as either, by the caller's transport.
impl FromStr for McpField {
    type Err = McpValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(name) = s.strip_prefix("env:") {
            check_env_name(name)?;
            Ok(Self::Env(name.to_owned()))
        } else if let Some(name) = s.strip_prefix("header:") {
            check_header_name(name)?;
            Ok(Self::Header(name.to_owned()))
        } else {
            Err(McpValueError::EnvName(s.to_owned()))
        }
    }
}

/// Where the secret store keeps a field's value for an instance. Stable for the instance's life
/// (it is keyed by id, not name, so a rename keeps its secrets).
#[must_use]
pub fn secret_ref(instance: McpInstanceId, field: &McpField) -> String {
    format!("mcp/{instance}/{field}")
}

/// The masked form of a secret shown after it is saved: its first and last four characters
/// (`ghp_…a3F9`), or only `…` and the last two for a short one, so a hint never gives away more
/// than a quarter of the value.
#[must_use]
pub fn mask_secret(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() >= 16 {
        let head: String = chars.iter().take(4).collect();
        let tail: String = chars.iter().skip(chars.len() - 4).collect();
        format!("{head}…{tail}")
    } else if chars.len() >= 8 {
        let tail: String = chars.iter().skip(chars.len() - 2).collect();
        format!("…{tail}")
    } else {
        "…".to_owned()
    }
}

/// A configured MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstance {
    pub id: McpInstanceId,
    pub name: McpName,
    /// The preset it was made from; `None` for a custom instance.
    pub preset_key: Option<String>,
    pub transport: McpTransport,
    /// How it authenticates: the transport's own secrets, or an OAuth sign-in.
    #[serde(default)]
    pub auth: McpAuth,
    /// Tools the agent may call without asking: `*` for all, or tool names without the
    /// `mcp__<name>__` prefix. A tool left out is denied in a headless run.
    pub allowed_tools: Vec<String>,
    /// The built-in OpenThrottle instance: it can be disabled, never removed or renamed.
    pub builtin: bool,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// The default allowed-tools list: every tool.
#[must_use]
pub fn default_allowed_tools() -> Vec<String> {
    vec!["*".to_owned()]
}

/// Check an allowed-tools list.
///
/// # Errors
/// The first entry that is neither `*` nor a tool name.
pub fn check_allowed_tools(tools: &[String]) -> Result<(), McpValueError> {
    tools.iter().try_for_each(|tool| {
        let ok = tool == "*"
            || (!tool.is_empty()
                && tool
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        if ok {
            Ok(())
        } else {
            Err(McpValueError::Tool(tool.clone()))
        }
    })
}

/// Where an enablement applies: everywhere, or one repository (every checkout of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum McpScope {
    Global,
    Repository(RepositoryId),
}

/// Whether an instance is on for a repository: the repository's override when it has one,
/// otherwise the global setting. An unregistered checkout passes `None` and gets the global one.
#[must_use]
pub fn effective_enabled(global: bool, repository_override: Option<bool>) -> bool {
    repository_override.unwrap_or(global)
}

/// Something a server needs installed on the user's machine. apex never installs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpRuntime {
    Uv,
    Docker,
    Npx,
}

impl McpRuntime {
    /// The program looked for on `PATH`.
    #[must_use]
    pub const fn program(self) -> &'static str {
        match self {
            Self::Uv => "uvx",
            Self::Docker => "docker",
            Self::Npx => "npx",
        }
    }

    /// The name shown in "needs …".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Uv => "uv",
            Self::Docker => "Docker",
            Self::Npx => "Node (npx)",
        }
    }
}

/// How a preset's server can authenticate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpAuthMethod {
    /// No credential.
    None,
    /// A token sent in a header.
    StaticHeader,
    /// A value in the server's environment (a stdio server).
    Env,
    /// An OAuth sign-in run by `otd`.
    OAuth,
}

/// How an instance authenticates (OT plan c95247a4). Existing rows are [`McpAuth::Static`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpAuth {
    /// Whatever the transport's own env vars and headers carry: a saved secret, or nothing.
    #[default]
    Static,
    /// An OAuth sign-in run by `otd`; a run sends `Authorization: Bearer <access token>`.
    #[serde(rename = "oauth")]
    OAuth(Box<McpOAuth>),
}

impl McpAuth {
    /// The OAuth state, when the instance signs in.
    #[must_use]
    pub const fn oauth(&self) -> Option<&McpOAuth> {
        match self {
            Self::Static => None,
            Self::OAuth(oauth) => Some(oauth),
        }
    }

    /// The OAuth state, mutably.
    pub const fn oauth_mut(&mut self) -> Option<&mut McpOAuth> {
        match self {
            Self::Static => None,
            Self::OAuth(oauth) => Some(oauth),
        }
    }
}

/// An OAuth instance's non-secret state. Tokens and client secrets are never here: they live in
/// the secret store under [`oauth_secret_ref`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuth {
    /// A client the user registered with the provider themselves; `None` registers one
    /// dynamically (RFC 7591) at each sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_client: Option<McpOwnClient>,
    /// The provider has no dynamic registration, so sign-in needs [`Self::own_client`].
    #[serde(default)]
    pub needs_own_client: bool,
    /// Extra authorize-request parameters the provider needs (Google's `access_type=offline`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub authorize_params: BTreeMap<String, String>,
    /// The scope to ask for; `None` asks for what the server's metadata suggests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub status: McpOAuthStatus,
    /// What the last sign-in used, for refreshing; `None` before the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<McpOAuthSession>,
}

impl McpOAuth {
    /// A new, signed-out state.
    #[must_use]
    pub fn new(needs_own_client: bool) -> Self {
        Self {
            needs_own_client,
            ..Self::default()
        }
    }

    /// Whether a sign-in can start: a client is known or can be registered.
    #[must_use]
    pub const fn can_sign_in(&self) -> bool {
        !self.needs_own_client || self.own_client.is_some()
    }
}

/// A client the user registered with the provider (bring your own client).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOwnClient {
    pub client_id: String,
    /// The masked client secret once one is saved; a public client has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_hint: Option<String>,
}

/// Where an OAuth instance stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpOAuthStatus {
    /// Never signed in.
    #[default]
    SignedOut,
    /// Tokens are saved. `expires_at` is the access token's, when the server said.
    #[serde(rename_all = "camelCase")]
    Connected {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<UnixMillis>,
    },
    /// A refresh failed or the tokens are gone: runs skip it until the user signs in again.
    NeedsSignIn { reason: String },
}

/// How the client authenticates at the token endpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpTokenAuth {
    /// A public client: `client_id` in the body, no secret.
    #[default]
    None,
    /// `client_secret_basic`.
    Basic,
    /// `client_secret_post`.
    Post,
}

/// What a sign-in found and used, kept to refresh with. Nothing here is secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthSession {
    pub issuer: String,
    pub token_endpoint: String,
    /// The client the tokens were issued to: the user's own or a registered one.
    pub client_id: String,
    pub token_auth: McpTokenAuth,
    /// The RFC 8707 resource the tokens are for: the MCP server.
    pub resource: String,
}

/// An OAuth secret of an instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpOAuthSecret {
    AccessToken,
    RefreshToken,
    /// The secret of the client in [`McpOAuthSession::client_id`] (own or registered).
    ClientSecret,
}

impl McpOAuthSecret {
    /// Every OAuth secret, for deleting them all.
    pub const ALL: [Self; 3] = [Self::AccessToken, Self::RefreshToken, Self::ClientSecret];

    const fn key(self) -> &'static str {
        match self {
            Self::AccessToken => "access_token",
            Self::RefreshToken => "refresh_token",
            Self::ClientSecret => "client_secret",
        }
    }
}

/// Where the secret store keeps an OAuth secret of an instance: `mcp/<id>/oauth:<which>`.
#[must_use]
pub fn oauth_secret_ref(instance: McpInstanceId, which: McpOAuthSecret) -> String {
    format!("mcp/{instance}/oauth:{}", which.key())
}

/// The header an OAuth instance's access token is sent in.
pub const OAUTH_HEADER: &str = "Authorization";

/// How long before its expiry an access token is refreshed: a run that starts with less left
/// could see it expire mid-run.
pub const OAUTH_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

/// Whether a connected instance's access token should be refreshed before a run at `now`:
/// it expires within [`OAUTH_REFRESH_MARGIN_MS`]. A token with no known expiry is used as is.
#[must_use]
pub fn oauth_needs_refresh(status: &McpOAuthStatus, now: UnixMillis) -> bool {
    match status {
        McpOAuthStatus::Connected {
            expires_at: Some(expires_at),
        } => expires_at.0 - now.0 <= OAUTH_REFRESH_MARGIN_MS,
        _ => false,
    }
}

/// What a preset says about signing in to it with OAuth.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPresetOAuth {
    /// The provider has no dynamic client registration: the user brings a client id (and
    /// secret) they registered, with `http://127.0.0.1/callback` as its redirect URL.
    #[serde(default)]
    pub needs_own_client: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub authorize_params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl McpPresetOAuth {
    /// A new instance's OAuth state from this preset.
    #[must_use]
    pub fn instance_state(&self) -> McpOAuth {
        McpOAuth {
            authorize_params: self.authorize_params.clone(),
            scope: self.scope.clone(),
            ..McpOAuth::new(self.needs_own_client)
        }
    }
}

/// Check that `auth` fits `transport`: OAuth only over HTTP.
///
/// # Errors
/// [`McpValueError::OAuthTransport`] for an OAuth stdio server.
pub fn check_auth(auth: &McpAuth, transport: &McpTransport) -> Result<(), McpValueError> {
    match (auth, transport) {
        (McpAuth::OAuth(_), McpTransport::Stdio { .. }) => Err(McpValueError::OAuthTransport),
        _ => Ok(()),
    }
}

/// A catalog entry: a template that fills in a new instance, plus what to tell the user about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPreset {
    /// Unique; also the default instance name.
    pub key: String,
    pub name: String,
    pub description: String,
    pub docs_url: String,
    /// A generic icon name the apps map to an image.
    pub icon: String,
    pub transport: McpTransport,
    pub auth_methods: Vec<McpAuthMethod>,
    /// How to sign in with OAuth, when [`Self::auth_methods`] has [`McpAuthMethod::OAuth`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpPresetOAuth>,
    pub runtimes: Vec<McpRuntime>,
    /// Setup notes: where to get the credential, which plans have it, alternative endpoints.
    pub notes: Option<String>,
}

impl McpPreset {
    /// Also offer OAuth sign-in, as `oauth` says.
    #[must_use]
    pub fn with_oauth(mut self, oauth: McpPresetOAuth) -> Self {
        if !self.auth_methods.contains(&McpAuthMethod::OAuth) {
            self.auth_methods.push(McpAuthMethod::OAuth);
        }
        self.oauth = Some(oauth);
        self
    }

    /// Whether only OAuth is offered.
    #[must_use]
    pub fn oauth_only(&self) -> bool {
        self.auth_methods == [McpAuthMethod::OAuth]
    }

    /// The transport and auth of a new instance from this preset. With `oauth` (and an OAuth
    /// preset) its secret headers are dropped: the access token is sent instead.
    ///
    /// # Errors
    /// [`McpValueError::OAuthTransport`] when OAuth is asked of a preset without it.
    pub fn template(&self, oauth: bool) -> Result<(McpTransport, McpAuth), McpValueError> {
        match (&self.oauth, oauth) {
            (Some(preset_oauth), true) => {
                let mut transport = self.transport.clone();
                if let McpTransport::Http { headers, .. } = &mut transport {
                    headers.retain(|_, value| !value.is_secret());
                }
                Ok((
                    transport,
                    McpAuth::OAuth(Box::new(preset_oauth.instance_state())),
                ))
            }
            (None, true) => Err(McpValueError::OAuthTransport),
            (_, false) => Ok((self.transport.clone(), McpAuth::Static)),
        }
    }
}

fn http_preset(
    key: &str,
    name: &str,
    description: &str,
    docs_url: &str,
    url: &str,
    auth: Option<(&str, Option<&str>)>,
    notes: &str,
) -> McpPreset {
    let headers = auth
        .map(|(header, prefix)| BTreeMap::from([(header.to_owned(), McpValue::secret(prefix))]))
        .unwrap_or_default();
    McpPreset {
        key: key.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        docs_url: docs_url.to_owned(),
        icon: key.to_owned(),
        transport: McpTransport::Http {
            url: url.to_owned(),
            headers,
        },
        auth_methods: vec![if auth.is_some() {
            McpAuthMethod::StaticHeader
        } else {
            McpAuthMethod::None
        }],
        oauth: None,
        runtimes: Vec::new(),
        notes: Some(notes.to_owned()),
    }
}

/// An HTTP preset whose only credential is an OAuth sign-in.
fn oauth_preset(
    key: &str,
    name: &str,
    description: &str,
    docs_url: &str,
    url: &str,
    oauth: McpPresetOAuth,
    notes: &str,
) -> McpPreset {
    McpPreset {
        auth_methods: Vec::new(),
        ..http_preset(key, name, description, docs_url, url, None, notes)
    }
    .with_oauth(oauth)
}

/// OAuth with dynamic client registration: nothing to set up beforehand.
fn dynamic_oauth() -> McpPresetOAuth {
    McpPresetOAuth::default()
}

/// OAuth with a client the user registers with the provider.
fn own_client_oauth() -> McpPresetOAuth {
    McpPresetOAuth {
        needs_own_client: true,
        ..McpPresetOAuth::default()
    }
}

/// The Postgres MCP Pro release the preset runs. The project's last release (0.3.0, May 2025) is
/// pinned so a run never picks up an unreviewed one.
pub const POSTGRES_MCP_PACKAGE: &str = "postgres-mcp@0.3.0";

/// The built-in catalog, sorted by key (OT plan c95247a4). OAuth sign-in is offered beside a
/// static credential where the server takes both; Slack and Google Drive take only OAuth, with a
/// client the user registers. Figma's remote server waits for Client ID Metadata Documents.
#[must_use]
pub fn mcp_presets() -> Vec<McpPreset> {
    vec![
        http_preset(
            "atlassian",
            "Atlassian",
            "Jira and Confluence: search, read and update issues and pages.",
            "https://support.atlassian.com/atlassian-rovo-mcp-server/",
            "https://mcp.atlassian.com/v2/mcp",
            Some(("Authorization", Some("Bearer "))),
            "Use a service-account API key as the Bearer token. For a personal API token, change \
             the prefix to `Basic ` and save base64(`email:token`). A site admin must enable the \
             MCP server first. Or sign in with OAuth instead.",
        )
        .with_oauth(dynamic_oauth()),
        http_preset(
            "figma-desktop",
            "Figma (desktop)",
            "Design context from the open Figma file, served by the Figma desktop app.",
            "https://help.figma.com/hc/en-us/articles/32132100833559",
            "http://127.0.0.1:3845/mcp",
            None,
            "The Figma desktop app must be running with its MCP server turned on (Preferences → \
             Enable Dev Mode MCP Server).",
        ),
        http_preset(
            "github",
            "GitHub",
            "Repositories, issues, pull requests and Actions.",
            "https://github.com/github/github-mcp-server",
            "https://api.githubcopilot.com/mcp/",
            Some(("Authorization", Some("Bearer "))),
            "Save a personal access token. Narrow it with the token's own scopes. Or sign in with \
             OAuth: GitHub has no dynamic registration, so register a GitHub OAuth app with the \
             callback URL http://127.0.0.1/callback and save its client ID and secret first.",
        )
        .with_oauth(own_client_oauth()),
        oauth_preset(
            "google-drive",
            "Google Drive",
            "Search and read Drive files, Docs, Sheets and Slides.",
            "https://developers.google.com/workspace/drive/api/guides/configure-mcp-server",
            "https://drivemcp.googleapis.com/mcp/v1",
            McpPresetOAuth {
                needs_own_client: true,
                // Without these Google issues no refresh token, and every hour needs a sign-in.
                authorize_params: BTreeMap::from([
                    ("access_type".to_owned(), "offline".to_owned()),
                    ("prompt".to_owned(), "consent".to_owned()),
                ]),
                scope: None,
            },
            "Sign in with OAuth using your own Google Cloud client: configure the OAuth consent \
             screen, create an OAuth client ID of type Desktop app, enable the Drive MCP API, \
             and save the client ID and secret here.",
        ),
        http_preset(
            "linear",
            "Linear",
            "Issues, projects and cycles.",
            "https://linear.app/docs/mcp",
            "https://mcp.linear.app/mcp",
            Some(("Authorization", Some("Bearer "))),
            "Save a personal API key (Settings → Security & access). For read-only access, change \
             the URL to https://mcp.linear.app/mcp/readonly. Or sign in with OAuth instead.",
        )
        .with_oauth(dynamic_oauth()),
        http_preset(
            "notion",
            "Notion",
            "Search, read and write pages and databases.",
            "https://developers.notion.com/docs/mcp",
            "https://mcp.notion.com/mcp",
            Some(("Authorization", Some("Bearer "))),
            "Sign in with OAuth, or save a Notion MCP token (Business and Enterprise plans).",
        )
        .with_oauth(dynamic_oauth()),
        McpPreset {
            key: "postgres".to_owned(),
            name: "Postgres".to_owned(),
            description: "Query a Postgres database and inspect its schema and health (Postgres \
                          MCP Pro, read-only)."
                .to_owned(),
            docs_url: "https://github.com/crystaldba/postgres-mcp".to_owned(),
            icon: "postgres".to_owned(),
            transport: McpTransport::Stdio {
                command: "uvx".to_owned(),
                args: vec![
                    POSTGRES_MCP_PACKAGE.to_owned(),
                    "--access-mode=restricted".to_owned(),
                ],
                env: BTreeMap::from([("DATABASE_URI".to_owned(), McpValue::secret(None))]),
            },
            auth_methods: vec![McpAuthMethod::Env],
            oauth: None,
            runtimes: vec![McpRuntime::Uv],
            notes: Some(
                "Save the connection string (postgresql://user:pass@host:5432/db). Add one \
                 instance per database. `--access-mode=restricted` keeps it read-only; change it \
                 to `unrestricted` to allow writes."
                    .to_owned(),
            ),
        },
        http_preset(
            "sentry",
            "Sentry",
            "Issues, events and performance data.",
            "https://docs.sentry.io/product/sentry-mcp/",
            "https://mcp.sentry.dev/mcp",
            Some(("Authorization", Some("Sentry-Bearer "))),
            "Sign in with OAuth, or save a user auth token (sent as `Authorization: \
             Sentry-Bearer <token>`).",
        )
        .with_oauth(dynamic_oauth()),
        oauth_preset(
            "slack",
            "Slack",
            "Search and read messages, channels and canvases, and send messages.",
            "https://docs.slack.dev/ai/slack-mcp-server/",
            "https://mcp.slack.com/mcp",
            own_client_oauth(),
            "Sign in with OAuth using your own Slack app (an internal app of your workspace): \
             add http://127.0.0.1/callback as a redirect URL under OAuth & Permissions, and save \
             the app's client ID and secret here.",
        ),
        http_preset(
            "stripe",
            "Stripe",
            "Customers, payments, subscriptions and the Stripe docs.",
            "https://docs.stripe.com/mcp",
            "https://mcp.stripe.com",
            Some(("Authorization", Some("Bearer "))),
            "Sign in with OAuth, or save an agent API key (from 2027-01-11 Stripe accepts only \
             agent keys here).",
        )
        .with_oauth(dynamic_oauth()),
    ]
}

/// The preset with this key.
///
/// # Errors
/// [`McpValueError::Preset`] when there is none.
pub fn mcp_preset(key: &str) -> Result<McpPreset, McpValueError> {
    mcp_presets()
        .into_iter()
        .find(|preset| preset.key == key)
        .ok_or_else(|| McpValueError::Preset(key.to_owned()))
}

/// Check that `url` is an `http` or `https` URL with a host.
///
/// # Errors
/// [`McpValueError::Url`] otherwise.
pub fn check_url(url: &str) -> Result<(), McpValueError> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let host = rest
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .unwrap_or_default();
    let host_ok = !host.is_empty()
        && !host.starts_with(':')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if host_ok && !url.chars().any(char::is_whitespace) {
        Ok(())
    } else {
        Err(McpValueError::Url(url.to_owned()))
    }
}

/// The origin of an `http` or `https` URL: its scheme, its host in lower case and its port, the
/// scheme's default when it names none. `None` when [`check_url`] would refuse it.
fn url_origin(url: &str) -> Option<(&'static str, String, u16)> {
    check_url(url).ok()?;
    let (scheme, rest, default_port) = match url.strip_prefix("https://") {
        Some(rest) => ("https", rest, 443),
        None => ("http", url.strip_prefix("http://")?, 80),
    };
    let authority = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    // A bracketed IPv6 host keeps its colons; the port is what follows the closing bracket.
    let split_at = authority.rfind(']').unwrap_or(0);
    let (host, port) = match authority[split_at..].rfind(':') {
        Some(at) => {
            let (host, port) = authority.split_at(split_at + at);
            (host.to_owned(), port[1..].parse().ok()?)
        }
        None => (authority, default_port),
    };
    Some((scheme, host, port))
}

/// Whether two URLs share an origin (scheme, host and port), so a credential for one may go to
/// the other. False when either is not a valid URL.
#[must_use]
pub fn same_origin(a: &str, b: &str) -> bool {
    matches!((url_origin(a), url_origin(b)), (Some(a), Some(b)) if a == b)
}

fn check_env_name(name: &str) -> Result<(), McpValueError> {
    let ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(McpValueError::EnvName(name.to_owned()))
    }
}

fn check_header_name(name: &str) -> Result<(), McpValueError> {
    // RFC 9110 token characters.
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c));
    if ok {
        Ok(())
    } else {
        Err(McpValueError::HeaderName(name.to_owned()))
    }
}

/// How a resolved value reaches the agent: as it is, or through an env var of the agent process
/// that holds the secret (`${VAR}` in the config), so the value never appears in argv.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpResolvedValue {
    Plain {
        value: String,
    },
    #[serde(rename_all = "camelCase")]
    Secret {
        /// The env var the daemon sets on the agent process.
        var: String,
        /// Sent before the secret.
        prefix: Option<String>,
        /// Where the daemon reads the value from.
        secret_ref: String,
    },
}

/// The env var a secret field of an instance is passed in: `OT_MCP_<NAME>_<FIELD>`, upper case,
/// anything but letters and digits as `_`.
#[must_use]
pub fn secret_var(name: &McpName, field: &McpField) -> String {
    let field_name = match field {
        McpField::Env(name) | McpField::Header(name) => name,
    };
    format!("OT_MCP_{}_{}", name.as_str(), field_name)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// A server as a run gets it: driver-neutral, with secrets as references (ADR-20).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSpec {
    pub name: McpName,
    pub transport: McpResolvedTransport,
    pub allowed_tools: Vec<String>,
}

impl McpServerSpec {
    /// The permission rules that allow this server's tools without asking: `mcp__<name>` (every
    /// tool of the server, the form Claude Code documents for a whole server) for `*`, or
    /// `mcp__<name>__<tool>` per named tool.
    #[must_use]
    pub fn allowed_tool_patterns(&self) -> Vec<String> {
        let prefix = self.name.tool_prefix();
        if self.allowed_tools.iter().any(|tool| tool == "*") {
            vec![format!("mcp__{}", self.name)]
        } else {
            self.allowed_tools
                .iter()
                .map(|tool| format!("{prefix}{tool}"))
                .collect()
        }
    }

    /// Every secret the run must put in the agent's environment.
    #[must_use]
    pub fn secrets(&self) -> Vec<(&str, &str)> {
        let values = match &self.transport {
            McpResolvedTransport::Stdio { env, .. } => env.values(),
            McpResolvedTransport::Http { headers, .. } => headers.values(),
        };
        values
            .filter_map(|value| match value {
                McpResolvedValue::Secret {
                    var, secret_ref, ..
                } => Some((var.as_str(), secret_ref.as_str())),
                McpResolvedValue::Plain { .. } => None,
            })
            .collect()
    }
}

/// [`McpTransport`] with every secret replaced by the env var that carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpResolvedTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, McpResolvedValue>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, McpResolvedValue>,
    },
}

/// Why an enabled server was left out of a run. The run goes on without it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum McpSkipReason {
    /// A secret field has no value saved.
    MissingSecret { field: McpField },
    /// A secret field's saved value could not be read: 1Password is locked, or has no such item.
    SecretUnavailable { field: McpField, why: String },
    /// An OAuth server needs the user to sign in (again).
    NeedsSignIn,
    /// The command it runs, or a runtime it needs, is not on `PATH`.
    MissingRuntime { program: String },
    /// It references `${VAR}` (with no default) and the daemon's environment has no such
    /// variable (OT plan 01a23052).
    MissingEnv { var: String },
    /// Its settled text would name `${VAR}` that it did not ask for: a default or a plain value
    /// spliced into a reference to another server's secret or the daemon's own variables
    /// (OT plan 01a23a7f).
    UnsafeReference { var: String },
}

impl fmt::Display for McpSkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSecret { field } => write!(f, "no value is saved for {field}"),
            Self::SecretUnavailable { field, why } => {
                write!(f, "the value of {field} could not be read: {why}")
            }
            Self::NeedsSignIn => f.write_str("it needs you to sign in"),
            Self::MissingRuntime { program } => write!(f, "`{program}` is not installed"),
            Self::MissingEnv { var } => write!(f, "`{var}` is not set in the daemon's environment"),
            Self::UnsafeReference { var } => {
                write!(
                    f,
                    "its settled values would read `{var}`, which it may not use"
                )
            }
        }
    }
}

/// An enabled server left out of a run, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSkipped {
    pub name: McpName,
    pub reason: McpSkipReason,
}

impl McpSkipped {
    /// The warning a run shows.
    #[must_use]
    pub fn warning(&self) -> String {
        format!(
            "MCP server `{}` was left out of this run: {}.",
            self.name, self.reason
        )
    }
}

impl McpSkipped {
    /// The warnings a run shows, one line per reason: servers that share a reason go on one line,
    /// in the order their reason first appears. One server keeps [`Self::warning`]'s sentence.
    #[must_use]
    pub fn grouped_warnings(skipped: &[Self]) -> Vec<String> {
        Self::grouped(skipped)
            .into_iter()
            .map(|(reason, names)| match names.as_slice() {
                [one] => format!("MCP server `{one}` was left out of this run: {reason}."),
                _ => {
                    let list: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
                    format!(
                        "MCP servers {} were left out of this run: {reason}.",
                        list.join(", ")
                    )
                }
            })
            .collect()
    }

    /// The skipped servers by reason, in the order each reason first appears.
    #[must_use]
    pub fn grouped(skipped: &[Self]) -> Vec<(&McpSkipReason, Vec<&McpName>)> {
        let mut groups: Vec<(&McpSkipReason, Vec<&McpName>)> = Vec::new();
        for item in skipped {
            match groups
                .iter_mut()
                .find(|(reason, _)| **reason == item.reason)
            {
                Some((_, names)) => names.push(&item.name),
                None => groups.push((&item.reason, vec![&item.name])),
            }
        }
        groups
    }
}

/// The servers a run gets, and the enabled ones it cannot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResolution {
    pub included: Vec<McpServerSpec>,
    pub skipped: Vec<McpSkipped>,
}

/// Resolve one enabled instance for a run. `has_program` says whether a program is on `PATH`.
/// A missing secret or program skips the server rather than failing the run.
///
/// # Errors
/// The [`McpSkipped`] entry, when it cannot be included.
pub fn resolve_instance(
    instance: &McpInstance,
    runtimes: &[McpRuntime],
    has_program: impl Fn(&str) -> bool,
) -> Result<McpServerSpec, McpSkipped> {
    let skip = |reason| McpSkipped {
        name: instance.name.clone(),
        reason,
    };
    let resolve = |field: McpField, value: &McpValue| match value {
        McpValue::Plain { value } => Ok(McpResolvedValue::Plain {
            value: value.clone(),
        }),
        McpValue::Secret { hint: None, .. } => Err(skip(McpSkipReason::MissingSecret { field })),
        McpValue::Secret {
            prefix,
            hint: Some(_),
        } => Ok(McpResolvedValue::Secret {
            var: secret_var(&instance.name, &field),
            prefix: prefix.clone(),
            secret_ref: secret_ref(instance.id, &field),
        }),
    };
    for runtime in runtimes {
        if !has_program(runtime.program()) {
            return Err(skip(McpSkipReason::MissingRuntime {
                program: runtime.program().to_owned(),
            }));
        }
    }
    let transport = match &instance.transport {
        McpTransport::Stdio { command, args, env } => {
            if !has_program(command) {
                return Err(skip(McpSkipReason::MissingRuntime {
                    program: command.clone(),
                }));
            }
            McpResolvedTransport::Stdio {
                command: command.clone(),
                args: args.clone(),
                env: env
                    .iter()
                    .map(|(key, value)| {
                        Ok((key.clone(), resolve(McpField::Env(key.clone()), value)?))
                    })
                    .collect::<Result<_, _>>()?,
            }
        }
        McpTransport::Http { url, headers } => {
            let oauth = match &instance.auth {
                McpAuth::Static => None,
                McpAuth::OAuth(oauth) => match oauth.status {
                    McpOAuthStatus::Connected { .. } => Some(OAUTH_HEADER),
                    _ => return Err(skip(McpSkipReason::NeedsSignIn)),
                },
            };
            let mut resolved = headers
                .iter()
                // The access token replaces any configured header of the same name.
                .filter(|(key, _)| oauth.is_none_or(|header| !key.eq_ignore_ascii_case(header)))
                .map(|(key, value)| {
                    Ok((key.clone(), resolve(McpField::Header(key.clone()), value)?))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            if let Some(header) = oauth {
                resolved.insert(
                    header.to_owned(),
                    McpResolvedValue::Secret {
                        var: secret_var(&instance.name, &McpField::Header(header.to_owned())),
                        prefix: Some("Bearer ".to_owned()),
                        secret_ref: oauth_secret_ref(instance.id, McpOAuthSecret::AccessToken),
                    },
                );
            }
            McpResolvedTransport::Http {
                url: url.clone(),
                headers: resolved,
            }
        }
    };
    Ok(McpServerSpec {
        name: instance.name.clone(),
        transport,
        allowed_tools: instance.allowed_tools.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        let base = "https://mcp.linear.app/mcp";
        assert!(same_origin(base, "https://MCP.linear.app/staging?x=1"));
        assert!(same_origin(base, "https://mcp.linear.app:443"));
        assert!(same_origin("http://[::1]:8080/a", "http://[::1]:8080/b"));
        assert!(same_origin("http://[::1]/a", "http://[::1]:80/b"));
        assert!(!same_origin(base, "http://mcp.linear.app/mcp"));
        assert!(!same_origin(base, "https://mcp.linear.app:8443/mcp"));
        assert!(!same_origin(base, "https://evil.example.com/mcp"));
        assert!(!same_origin(
            base,
            "https://mcp.linear.app.evil.example.com/mcp"
        ));
        assert!(!same_origin("http://[::1]:8080/a", "http://[::1]:8081/a"));
        assert!(!same_origin(base, "not a url"));
        assert!(!same_origin(base, "https://mcp.linear.app:99999/mcp"));
    }

    #[test]
    fn catalog_keys_are_unique_sorted_and_named_like_instances()
    -> Result<(), Box<dyn std::error::Error>> {
        let presets = mcp_presets();
        assert_eq!(presets.len(), 10);
        let keys: Vec<&str> = presets.iter().map(|p| p.key.as_str()).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted, "the catalog is sorted by key");
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), keys.len());
        for preset in &presets {
            preset.key.parse::<McpName>()?;
            check_url(&preset.docs_url)?;
            preset.transport.check()?;
            assert!(!preset.auth_methods.is_empty(), "{}", preset.key);
        }
        Ok(())
    }

    #[test]
    fn oauth_is_offered_where_the_server_takes_it() -> Result<(), McpValueError> {
        for key in [
            "atlassian",
            "github",
            "google-drive",
            "linear",
            "notion",
            "sentry",
            "slack",
            "stripe",
        ] {
            let preset = mcp_preset(key)?;
            assert!(preset.auth_methods.contains(&McpAuthMethod::OAuth), "{key}");
            assert!(preset.oauth.is_some(), "{key}");
        }
        for key in ["figma-desktop", "postgres"] {
            assert!(mcp_preset(key)?.oauth.is_none(), "{key}");
        }
        // Bring-your-own-client where the provider has no dynamic registration.
        for key in ["github", "google-drive", "slack"] {
            assert!(
                mcp_preset(key)?.oauth.is_some_and(|o| o.needs_own_client),
                "{key}"
            );
        }
        for key in ["slack", "google-drive"] {
            assert!(mcp_preset(key)?.oauth_only(), "{key}");
        }
        assert!(mcp_preset("figma").is_err());
        Ok(())
    }

    #[test]
    fn an_oauth_template_drops_the_static_secret_header() -> Result<(), McpValueError> {
        let linear = mcp_preset("linear")?;
        let (transport, auth) = linear.template(true)?;
        assert_eq!(
            transport,
            McpTransport::Http {
                url: "https://mcp.linear.app/mcp".to_owned(),
                headers: BTreeMap::new(),
            }
        );
        assert!(matches!(auth, McpAuth::OAuth(ref o) if o.can_sign_in()));
        let (transport, auth) = linear.template(false)?;
        assert_eq!(transport, linear.transport);
        assert_eq!(auth, McpAuth::Static);
        assert!(mcp_preset("postgres")?.template(true).is_err());
        let (_, slack) = mcp_preset("slack")?.template(true)?;
        assert!(slack.oauth().is_some_and(|o| !o.can_sign_in()));
        Ok(())
    }

    #[test]
    fn a_token_is_refreshed_within_the_margin_of_its_expiry() {
        let now = UnixMillis(1_000_000_000);
        let at = |ms: i64| McpOAuthStatus::Connected {
            expires_at: Some(UnixMillis(now.0 + ms)),
        };
        assert!(oauth_needs_refresh(&at(-1), now), "expired");
        assert!(oauth_needs_refresh(&at(OAUTH_REFRESH_MARGIN_MS), now));
        assert!(!oauth_needs_refresh(&at(OAUTH_REFRESH_MARGIN_MS + 1), now));
        assert!(!oauth_needs_refresh(
            &McpOAuthStatus::Connected { expires_at: None },
            now
        ));
        assert!(!oauth_needs_refresh(&McpOAuthStatus::SignedOut, now));
    }

    #[test]
    fn oauth_secrets_have_their_own_refs() {
        let id = McpInstanceId::new_v7();
        assert_eq!(
            oauth_secret_ref(id, McpOAuthSecret::AccessToken),
            format!("mcp/{id}/oauth:access_token")
        );
        assert_ne!(
            oauth_secret_ref(id, McpOAuthSecret::RefreshToken),
            oauth_secret_ref(id, McpOAuthSecret::ClientSecret)
        );
    }

    #[test]
    fn a_connected_oauth_server_sends_its_access_token_as_a_bearer() -> Result<(), McpValueError> {
        let (transport, auth) = mcp_preset("linear")?.template(true)?;
        let mut linear = instance(transport)?;
        linear.auth = auth;
        let skipped = resolve_instance(&linear, &[], |_| true).err();
        assert_eq!(skipped.map(|s| s.reason), Some(McpSkipReason::NeedsSignIn));
        if let Some(oauth) = linear.auth.oauth_mut() {
            oauth.status = McpOAuthStatus::Connected { expires_at: None };
        }
        let spec = resolve_instance(&linear, &[], |_| true).map_err(|_| McpValueError::Command)?;
        let McpResolvedTransport::Http { headers, .. } = &spec.transport else {
            panic!("http");
        };
        assert_eq!(
            headers.get(OAUTH_HEADER),
            Some(&McpResolvedValue::Secret {
                var: "OT_MCP_GH_WORK_AUTHORIZATION".to_owned(),
                prefix: Some("Bearer ".to_owned()),
                secret_ref: oauth_secret_ref(linear.id, McpOAuthSecret::AccessToken),
            })
        );
        Ok(())
    }

    #[test]
    fn oauth_needs_an_http_server() {
        let stdio = McpTransport::Stdio {
            command: "x".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        assert!(check_auth(&McpAuth::OAuth(Box::default()), &stdio).is_err());
        assert!(check_auth(&McpAuth::Static, &stdio).is_ok());
    }

    #[test]
    fn auth_has_a_tagged_wire_form_and_defaults_to_static() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&McpAuth::OAuth(Box::new(McpOAuth::new(true))))?,
            r#"{"kind":"oauth","needsOwnClient":true,"status":{"kind":"signedOut"}}"#
        );
        let old: McpInstance = serde_json::from_value(serde_json::json!({
            "id": McpInstanceId::new_v7(), "name": "x", "presetKey": null,
            "transport": {"kind": "http", "url": "https://x.example/mcp"},
            "allowedTools": ["*"], "builtin": false, "createdAt": 0, "updatedAt": 0
        }))?;
        assert_eq!(old.auth, McpAuth::Static);
        Ok(())
    }

    #[test]
    fn sentry_sends_its_own_scheme() -> Result<(), McpValueError> {
        let McpTransport::Http { headers, .. } = mcp_preset("sentry")?.transport else {
            panic!("sentry is an HTTP preset");
        };
        assert_eq!(
            headers.get("Authorization"),
            Some(&McpValue::secret(Some("Sentry-Bearer ")))
        );
        Ok(())
    }

    #[test]
    fn names_are_slugs() {
        for good in ["github", "pg-work", "a1", "linear-2"] {
            assert!(good.parse::<McpName>().is_ok(), "{good}");
        }
        for bad in [
            "", "GitHub", "1pg", "pg_work", "pg--work", "pg-", "-pg", "a b", "mcp/x",
        ] {
            assert!(bad.parse::<McpName>().is_err(), "{bad}");
        }
        assert!("a".repeat(MCP_NAME_MAX + 1).parse::<McpName>().is_err());
    }

    #[test]
    fn names_deserialize_through_validation() {
        assert!(serde_json::from_str::<McpName>("\"Bad Name\"").is_err());
    }

    #[test]
    fn urls_need_http_and_a_host() {
        for good in [
            "https://mcp.linear.app/mcp",
            "http://127.0.0.1:3845/mcp",
            "https://mcp.stripe.com",
        ] {
            assert!(check_url(good).is_ok(), "{good}");
        }
        for bad in [
            "ftp://x",
            "https://",
            "mcp.linear.app",
            "https://a b",
            "http://:80",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn masking_shows_at_most_a_quarter() {
        assert_eq!(mask_secret("ghp_0123456789abcdefa3F9"), "ghp_…a3F9");
        assert_eq!(mask_secret("12345678"), "…78");
        assert_eq!(mask_secret("short"), "…");
    }

    #[test]
    fn a_repository_override_wins_over_global() {
        assert!(effective_enabled(true, None));
        assert!(!effective_enabled(true, Some(false)));
        assert!(effective_enabled(false, Some(true)));
        assert!(!effective_enabled(false, None));
    }

    fn instance(transport: McpTransport) -> Result<McpInstance, McpValueError> {
        Ok(McpInstance {
            id: McpInstanceId::new_v7(),
            name: "gh-work".parse()?,
            preset_key: Some("github".to_owned()),
            transport,
            auth: McpAuth::Static,
            allowed_tools: default_allowed_tools(),
            builtin: false,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        })
    }

    #[test]
    fn a_saved_secret_resolves_to_an_env_var_not_its_value() -> Result<(), McpValueError> {
        let mut github = instance(mcp_preset("github")?.transport)?;
        let field = McpField::Header("Authorization".to_owned());
        if let Some(McpValue::Secret { hint, .. }) = github.transport.field_mut(&field) {
            *hint = Some(mask_secret("ghp_0123456789abcdefa3F9"));
        }
        let spec = resolve_instance(&github, &[], |_| true).map_err(|_| McpValueError::Command)?;
        let McpResolvedTransport::Http { headers, .. } = &spec.transport else {
            panic!("http");
        };
        assert_eq!(
            headers.get("Authorization"),
            Some(&McpResolvedValue::Secret {
                var: "OT_MCP_GH_WORK_AUTHORIZATION".to_owned(),
                prefix: Some("Bearer ".to_owned()),
                secret_ref: secret_ref(github.id, &field),
            })
        );
        assert_eq!(spec.allowed_tool_patterns(), ["mcp__gh-work"]);
        assert_eq!(spec.secrets().len(), 1);
        Ok(())
    }

    #[test]
    fn a_missing_secret_or_program_skips_the_server() -> Result<(), McpValueError> {
        let github = instance(mcp_preset("github")?.transport)?;
        let skipped = resolve_instance(&github, &[], |_| true).err();
        assert_eq!(
            skipped.map(|s| s.reason),
            Some(McpSkipReason::MissingSecret {
                field: McpField::Header("Authorization".to_owned())
            })
        );
        let postgres = mcp_preset("postgres")?;
        let pg = instance(postgres.transport)?;
        let skipped = resolve_instance(&pg, &postgres.runtimes, |_| false).err();
        assert_eq!(
            skipped.map(|s| s.reason),
            Some(McpSkipReason::MissingRuntime {
                program: "uvx".to_owned()
            })
        );
        Ok(())
    }

    #[test]
    fn narrowed_tools_render_one_pattern_each() -> Result<(), McpValueError> {
        let mut linear = instance(McpTransport::Http {
            url: "https://mcp.linear.app/mcp".to_owned(),
            headers: BTreeMap::new(),
        })?;
        linear.allowed_tools = vec!["list_issues".to_owned(), "get_issue".to_owned()];
        check_allowed_tools(&linear.allowed_tools)?;
        let spec = resolve_instance(&linear, &[], |_| true).map_err(|_| McpValueError::Command)?;
        assert_eq!(
            spec.allowed_tool_patterns(),
            ["mcp__gh-work__list_issues", "mcp__gh-work__get_issue"]
        );
        assert!(check_allowed_tools(&["mcp__x__y z".to_owned()]).is_err());
        Ok(())
    }

    #[test]
    fn editing_keeps_saved_hints() -> Result<(), McpValueError> {
        let mut old = mcp_preset("linear")?.transport;
        let field = McpField::Header("Authorization".to_owned());
        if let Some(McpValue::Secret { hint, .. }) = old.field_mut(&field) {
            *hint = Some("…ab".to_owned());
        }
        let mut new = McpTransport::Http {
            url: "https://mcp.linear.app/mcp/readonly".to_owned(),
            headers: BTreeMap::from([(
                "Authorization".to_owned(),
                McpValue::secret(Some("Bearer ")),
            )]),
        };
        new.keep_hints_from(&old);
        assert_eq!(
            new.field_mut(&field),
            Some(&mut McpValue::Secret {
                prefix: Some("Bearer ".to_owned()),
                hint: Some("…ab".to_owned())
            })
        );
        Ok(())
    }

    #[test]
    fn fields_parse_from_their_display() -> Result<(), McpValueError> {
        for field in [
            McpField::Env("DATABASE_URI".to_owned()),
            McpField::Header("Authorization".to_owned()),
        ] {
            assert_eq!(field.to_string().parse::<McpField>()?, field);
        }
        assert!("DATABASE_URI".parse::<McpField>().is_err());
        Ok(())
    }

    #[test]
    fn values_have_a_tagged_wire_form() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&McpValue::secret(Some("Bearer ")))?,
            r#"{"kind":"secret","prefix":"Bearer "}"#
        );
        assert_eq!(
            serde_json::to_string(&McpScope::Global)?,
            r#"{"kind":"global"}"#
        );
        Ok(())
    }
}
