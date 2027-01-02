//! The MCP servers section of Settings (OT plan c95247a4): the servers an agent run can call, which
//! ones are on, and where.
//!
//! **Where it lives.** Like the Worktrees section, this is a sub-model of the settings screen:
//! [`McpSettings`] is owned by `SettingsScreen`, its events travel as `settings::Event::Mcp`, and
//! its [`McpSettingsView`] is the `mcp` field of the `SettingsView`. A UI keeps no state beyond text
//! boxes it has not sent yet. The same model feeds the Repositories tab: a repository's screen shows
//! [`McpRepositoryView`], the servers effective for that repository with the same override
//! control, and sends the same [`McpInput::SetRepository`] (ADR-25).
//!
//! **The flows**, as in v1: a catalog of presets plus "Custom server" opens a connect form
//! ([`McpConnectForm`]: a name, then a preset's secrets, or a custom stdio or HTTP server with its
//! env vars or headers); "Your servers" lists what is configured and opens a manage panel per
//! instance (secrets, allowed tools, the global switch, per-repository overrides, remove).
//!
//! **Secrets are write-only.** A value is typed into a box, sent once ([`McpInput::SaveSecret`],
//! [`McpConnectForm::secrets`]) and never comes back: the view carries only the masked hint the
//! daemon keeps (`ghp_…a3F9`). Every type that can hold a value redacts it in `Debug`, so a log of
//! an intent or an effect never leaks one. The box clears itself once sent.
//!
//! **Saving.** Nothing is applied optimistically: a switch shows what the daemon last confirmed. A
//! write's answer replaces the instance in place; `Change::McpServersChanged` makes every client
//! (this one included) read the list again.
//!
//! **OAuth sign-in.** A server that signs in with OAuth (a preset that offers it, chosen on the
//! connect form, or one that offers nothing else) shows its sign-in state on its row and a sign-in
//! block in its manage panel ([`McpOAuthView`]). "Sign in" ([`McpInput::SignIn`]) asks the daemon,
//! which owns the whole flow, for the URL; the view then carries it once in
//! [`McpSettingsView::open_url`], which a UI opens in the default browser when its `id` changes.
//! The daemon finishes the sign-in when the browser comes back and records a change, so the row
//! turns "Connected" from the change event. A server without dynamic registration takes the
//! user's own client first ([`McpInput::SaveOAuthClient`]); its secret is write-only like any.
//!
//! **Offline** (ADR-16) and on a phone, every control is disabled with the reason. The daemon
//! refuses MCP writes from a phone anyway, and a phone can never start a sign-in.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use ot_client::domain::secret_reference::is_reference;
use ot_client::domain::{
    MCP_NAME_MAX, McpAuthMethod, McpField, McpInstanceId, McpName, McpOAuth, McpOAuthStatus,
    McpRuntime, McpScope, McpTransport, McpValue, Repository, RepositoryId, SkillVisibility,
    UnixMillis, check_allowed_tools,
};
use ot_client::{
    McpCatalogEntry, McpInstancePatch, McpInstanceState, McpOAuthStarted, McpSecretSaved,
    NewMcpInstance,
};

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::mcp_import::{McpImport, McpImportEvent, McpImportInput, McpImportView};
use crate::mcp_merge::{McpMerge, McpMergeEvent, McpMergeInput, McpMergeView};
use crate::skills_settings::{SkillsBlock, SkillsInput, SkillsRepositoryView, SkillsView};

/// The id of the section, for the UIs' scroll targets (`SettingsView::reveal`).
pub const ANCHOR: &str = "settings-mcp-servers";

/// Why nothing can be changed from a phone.
const READ_ONLY_REASON: &str = "MCP servers can only be changed from the Mac app";

/// A secret's value on its way to the daemon. Never shown: `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(String);

impl SecretText {
    fn new(value: &str) -> Self {
        Self(value.to_owned())
    }

    /// The value, for the call that saves it and nothing else.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretText(<hidden>)")
    }
}

/// A secret typed into a box: the field it is for (`env:NAME` or `header:Name`, as the view's
/// [`McpSecretFieldView::field`] says) and its value.
#[derive(Clone, PartialEq, Eq)]
pub struct McpSecretEntry {
    pub field: String,
    pub value: String,
}

impl fmt::Debug for McpSecretEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpSecretEntry")
            .field("field", &self.field)
            .field("value", &"<hidden>")
            .finish()
    }
}

/// One env var (stdio) or header (HTTP) of a custom server, as typed.
#[derive(Clone, PartialEq, Eq)]
pub struct McpEntryForm {
    pub key: String,
    pub value: String,
    /// Keep the value in the Keychain instead of the database.
    pub secret: bool,
}

impl fmt::Debug for McpEntryForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value: &dyn fmt::Debug = if self.secret {
            &"<hidden>"
        } else {
            &self.value
        };
        f.debug_struct("McpEntryForm")
            .field("key", &self.key)
            .field("value", value)
            .field("secret", &self.secret)
            .finish()
    }
}

/// The user's own OAuth client, as typed. The secret is never shown: `Debug` hides it. An empty
/// `client_id` clears the client (dynamic registration again); an empty secret is a public client.
#[derive(Clone, PartialEq, Eq)]
pub struct McpOAuthClientEntry {
    pub client_id: String,
    pub client_secret: String,
}

impl fmt::Debug for McpOAuthClientEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOAuthClientEntry")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<hidden>")
            .finish()
    }
}

/// The redirect URL a user registers their own OAuth client with.
pub const OAUTH_REDIRECT_URL: &str = "http://127.0.0.1/callback";

/// How a custom server is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTransportKind {
    /// A command the daemon runs; entries are environment variables.
    Stdio,
    /// A URL; entries are headers.
    Http,
}

/// The connect form, as submitted. For a preset only `preset_key`, `name` and `secrets` count; for
/// a custom server the rest does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConnectForm {
    /// The preset's key; `None` is a custom server.
    pub preset_key: Option<String>,
    /// Empty means the preset's key.
    pub name: String,
    pub kind: McpTransportKind,
    pub command: String,
    /// Separated by spaces or lines.
    pub args: String,
    pub url: String,
    pub entries: Vec<McpEntryForm>,
    /// Values typed for a preset's secret fields; an empty one is skipped (save it later).
    pub secrets: Vec<McpSecretEntry>,
    /// Sign in with OAuth instead of a static secret (then `secrets` are not sent). Forced on for
    /// a preset that offers only OAuth.
    pub oauth: bool,
    /// Add it for this repository only (OT plan 01a23a7f): off everywhere else. `None` turns it
    /// on for every repository.
    pub repository_id: Option<String>,
}

/// What the user can do in the section. A UI sends these through `Intent::Mcp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpInput {
    /// A preset's "Add", or "Custom server" (`None`): show the connect form.
    OpenConnect {
        preset_key: Option<String>,
    },
    CloseConnect,
    /// The connect form's "Add server".
    Connect {
        form: McpConnectForm,
    },
    /// A row's "Manage".
    OpenManage {
        instance_id: String,
    },
    CloseManage,
    /// The global switch.
    SetGlobal {
        instance_id: String,
        enabled: bool,
    },
    /// A repository's switch: `None` follows the global setting again.
    SetRepository {
        instance_id: String,
        repository_id: String,
        enabled: Option<bool>,
    },
    /// "Save" beside a secret field.
    SaveSecret {
        instance_id: String,
        secret: McpSecretEntry,
    },
    /// "Save" on the allowed tools: empty, or `*`, is every tool; else names separated by commas
    /// or lines.
    SaveAllowedTools {
        instance_id: String,
        tools: String,
    },
    /// "Remove": ask first.
    RemoveAsked {
        instance_id: String,
    },
    RemoveCancelled,
    RemoveConfirmed {
        instance_id: String,
    },
    /// "Sign in" (or "Sign in again") on an OAuth server.
    SignIn {
        instance_id: String,
    },
    /// "Sign out" on an OAuth server.
    SignOut {
        instance_id: String,
    },
    /// "Save client" on an OAuth server that takes the user's own client.
    SaveOAuthClient {
        instance_id: String,
        client: McpOAuthClientEntry,
    },
    /// The import list on a repository's screen (OT plan 01a23052).
    Import(McpImportInput),
    /// "Merge N duplicate servers" (OT plan 01a29ee7).
    Merge(McpMergeInput),
    /// A repository's own way to run a server (OT plan 01a23a7f): a URL for an HTTP server, a
    /// command line for a stdio one. `None`, or an empty text, runs it as everywhere else.
    SetRepositoryTransport {
        instance_id: String,
        repository_id: String,
        text: Option<String>,
    },
    /// The hidden skills block (OT plan 01a23a7f).
    Skills(SkillsInput),
}

/// A secret the daemon refused to save after its instance was added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSecretFailure {
    pub field: McpField,
    pub message: String,
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The screen was opened or refreshed.
    Opened,
    Input(McpInput),
    /// `mcp.list` and `mcp.catalog` arrived.
    Loaded {
        instances: Vec<McpInstanceState>,
        catalog: Vec<McpCatalogEntry>,
    },
    LoadFailed {
        failure: ClientFailure,
    },
    /// `entity.subscribeChanges` said an MCP server changed (any client's write).
    Changed,
    /// An enable, override or update was accepted.
    Written {
        state: McpInstanceState,
    },
    /// Any write was refused or failed.
    WriteFailed {
        failure: ClientFailure,
    },
    /// An instance was added, and the secrets typed with it saved or refused.
    Added {
        state: McpInstanceState,
        saved: Vec<McpSecretSaved>,
        failures: Vec<McpSecretFailure>,
    },
    AddFailed {
        failure: ClientFailure,
    },
    SecretSaved {
        instance_id: McpInstanceId,
        saved: McpSecretSaved,
    },
    SecretFailed {
        instance_id: McpInstanceId,
        field: McpField,
        failure: ClientFailure,
    },
    Removed {
        instance_id: McpInstanceId,
    },
    /// The daemon started a sign-in: open its URL.
    SignInStarted {
        instance_id: McpInstanceId,
        started: McpOAuthStarted,
    },
    SignInFailed {
        instance_id: McpInstanceId,
        failure: ClientFailure,
    },
    /// A repository's MCP config files were scanned, or servers imported from them.
    Import(McpImportEvent),
    /// Copies of one server were looked for, or merged.
    Merge(McpMergeEvent),
    /// `skills.list`, or a `skills.setHidden` answer: every skill's visibility.
    SkillsLoaded {
        skills: Vec<SkillVisibility>,
    },
    SkillsLoadFailed {
        failure: ClientFailure,
    },
    SkillsWriteFailed {
        failure: ClientFailure,
    },
    /// `entity.subscribeChanges` said the hidden skills changed.
    SkillsChanged,
}

// ----- views -----

/// A small coloured label: "needs uv".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpBadgeView {
    pub label: String,
    pub tone: Tone,
}

/// One configured server, ready to draw in "Your servers".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerRowView {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    /// "Built-in", the preset's name, or "Custom".
    pub kind_label: String,
    /// The URL's host, or the command: how the agent reaches it.
    pub transport: String,
    /// On for all repositories (a repository can still override it).
    pub enabled: bool,
    /// "On" or "Off", beside the switch.
    pub status_label: String,
    /// "needs uv": a runtime the preset needs and this machine lacks.
    pub badges: Vec<McpBadgeView>,
    /// "Needs a secret", while a secret field has no value saved.
    pub needs_secret: Option<String>,
    /// An OAuth server's state: "Connected", "Needs sign-in", "Not signed in".
    pub sign_in: Option<McpBadgeView>,
    /// "On in 1 repository, off in 2": what the overrides change. None without any.
    pub overrides_label: Option<String>,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    /// Whether the manage panel is open for this row.
    pub selected: bool,
}

/// A catalog entry, or "Custom server", ready to draw in "Add a server".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPresetView {
    /// The preset's key; `None` is the custom server.
    pub key: Option<String>,
    pub name: String,
    pub description: String,
    /// "Token in a header", "Secret in the environment"…
    pub auth_labels: Vec<String>,
    /// "needs uv".
    pub badges: Vec<McpBadgeView>,
    /// Only a link a UI may open.
    pub docs_url: Option<String>,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
}

/// One secret box of the connect form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSecretFieldView {
    /// What to send back in [`McpSecretEntry::field`].
    pub field: String,
    /// "Authorization header" or "DATABASE_URI environment variable".
    pub label: String,
    /// "Sent as “Bearer <your token>”."
    pub note: Option<String>,
}

/// The connect form, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConnectView {
    /// "Add GitHub" or "Add a custom server".
    pub title: String,
    pub preset_key: Option<String>,
    pub description: String,
    /// Where to get the credential, from the preset.
    pub notes: Option<String>,
    pub docs_url: Option<String>,
    pub auth_labels: Vec<String>,
    pub badges: Vec<McpBadgeView>,
    /// How the server is reached, for a preset: the host or command.
    pub transport: Option<String>,
    /// The name's default: the preset's key. Empty for a custom server.
    pub default_name: String,
    /// Names in use, for [`name_problem`] while typing.
    pub taken_names: Vec<String>,
    pub secret_fields: Vec<McpSecretFieldView>,
    /// The server can sign in with OAuth: show the choice (for a custom server, only with a URL).
    pub oauth_offered: bool,
    /// It signs in only with OAuth: no choice, no secret boxes.
    pub oauth_only: bool,
    /// What the choice starts as.
    pub oauth_default: bool,
    /// "Sign in with OAuth", the choice's label.
    pub oauth_label: String,
    /// What happens with OAuth chosen: "Add it, then sign in from Manage."
    pub oauth_note: Option<String>,
    /// Where the server is on: every repository first, then each repository by name. A UI sends
    /// the chosen one's `repository_id` in [`McpConnectForm::repository_id`].
    pub scope_label: String,
    pub scope_options: Vec<McpScopeOptionView>,
    /// How `${NAME}` references in a custom server's values are settled.
    pub reference_hint: Option<String>,
    /// "Add server".
    pub submit_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub busy: bool,
    /// What the daemon or the checks refused.
    pub error: Option<String>,
}

/// One choice of where a new server is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpScopeOptionView {
    /// `None`: every repository.
    pub repository_id: Option<String>,
    /// "All repositories", or a repository's name ("Only api").
    pub label: String,
}

/// A repository's own way to run a server (OT plan 01a23a7f).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpTransportOverrideView {
    /// "URL" or "Command".
    pub label: String,
    /// The repository's own URL or command line; empty when it runs as everywhere else.
    pub text: String,
    /// How it runs everywhere else, as the box's placeholder.
    pub placeholder: String,
    /// The repository has its own.
    pub overridden: bool,
    /// "Runs as everywhere else" or "Runs differently here".
    pub status_label: String,
    pub help: String,
    pub save_label: String,
    /// "Use the global setting".
    pub reset_label: String,
    pub can_change: bool,
}

/// A secret field of an instance, ready to draw. Its value is never here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSecretRowView {
    /// What to send back in [`McpSecretEntry::field`].
    pub field: String,
    pub label: String,
    /// The masked hint ("ghp_…a3F9"), or "Not set".
    pub status: String,
    pub saved: bool,
    /// "Sent as “Bearer <your token>”."
    pub note: Option<String>,
    pub error: Option<String>,
    pub can_save: bool,
}

/// The allowed-tools editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolsView {
    /// "All tools" or "3 tools".
    pub summary: String,
    pub all: bool,
    /// What the box starts with: empty for all tools, else one name per line.
    pub text: String,
    pub placeholder: String,
    pub help: String,
    pub error: Option<String>,
    pub can_save: bool,
}

/// One choice of a tri-state control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpChoiceView {
    /// What to send: `None` inherits, `Some(true)` is on, `Some(false)` is off.
    pub enabled: Option<bool>,
    /// "Inherit (On)", "On", "Off".
    pub label: String,
    pub selected: bool,
}

/// A repository's setting for a server: "Inherit (On) / On / Off".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpOverrideRowView {
    pub instance_id: String,
    pub repository_id: String,
    /// The repository's name in the manage panel, the server's name on a repository's screen.
    pub name: String,
    /// The server's kind on a repository's screen: "GitHub", "Custom".
    pub detail: Option<String>,
    /// Whether the server is on for this repository now.
    pub effective_on: bool,
    /// What Inherit would give: the global setting.
    pub inherited_on: bool,
    /// "On" or "Off".
    pub status_label: String,
    /// "Follows the global setting" or "Set for this repository".
    pub source_label: String,
    pub badges: Vec<McpBadgeView>,
    pub options: Vec<McpChoiceView>,
    pub can_change: bool,
    /// How it runs here, on a repository's screen; `None` in the manage panel and for the
    /// built-in server.
    pub transport: Option<McpTransportOverrideView>,
    /// The control's accessible name: "github in this repository".
    pub group_label: String,
}

/// An OAuth server's sign-in block in its manage panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpOAuthView {
    /// "Connected", "Needs sign-in", "Not signed in", "Waiting for the browser…".
    pub status_label: String,
    pub tone: Tone,
    /// Why it needs sign-in, when the token expires, or what to do next.
    pub detail: Option<String>,
    /// "Sign in", "Sign in again" or "Reconnect".
    pub sign_in_label: String,
    pub can_sign_in: bool,
    pub sign_in_disabled_reason: Option<String>,
    /// While the daemon waits for the browser: the URL again, to open by hand.
    pub waiting_url: Option<String>,
    pub can_sign_out: bool,
    /// The provider has no dynamic registration: the client boxes are needed, not optional.
    pub needs_own_client: bool,
    /// The user's own client id, or empty.
    pub client_id: String,
    /// The masked secret of the user's own client, when one is saved.
    pub client_secret_hint: Option<String>,
    /// "Register an OAuth app with the redirect URL http://127.0.0.1/callback…"
    pub client_note: String,
    pub can_save_client: bool,
    pub error: Option<String>,
}

/// A URL a UI opens in the default browser once: when `id` changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpOpenUrlView {
    pub id: u64,
    pub url: String,
}

/// The manage panel of one instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpManageView {
    pub instance_id: String,
    pub name: String,
    pub builtin: bool,
    pub kind_label: String,
    /// The whole command line, or the URL.
    pub transport: String,
    pub docs_url: Option<String>,
    pub notes: Option<String>,
    pub badges: Vec<McpBadgeView>,
    /// "On for all repositories".
    pub global_label: String,
    pub enabled: bool,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    /// An OAuth server's sign-in; `None` for one with static secrets.
    pub oauth: Option<McpOAuthView>,
    /// "Secrets are saved in the Keychain and never shown again."
    pub secrets_note: Option<String>,
    pub secrets: Vec<McpSecretRowView>,
    pub tools: McpToolsView,
    pub overrides_heading: String,
    pub overrides_note: String,
    pub overrides: Vec<McpOverrideRowView>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
    /// "Remove github? Its saved secrets are deleted too." while the user is being asked.
    pub remove_prompt: Option<String>,
    /// What went wrong that belongs to no field.
    pub error: Option<String>,
}

/// The MCP servers section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSettingsView {
    /// The section's id, a scroll target: [`ANCHOR`].
    pub anchor: String,
    /// One sentence on what MCP servers are.
    pub intro: String,
    pub loaded: bool,
    /// Offline or loading: what is shown may be out of date.
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    /// Shown instead of the lists when nothing is known.
    pub empty_message: Option<String>,
    /// A write is in flight.
    pub busy: bool,
    pub error: Option<String>,
    /// What just happened: "Added github."
    pub notice: Option<String>,
    /// "Your servers".
    pub servers_heading: String,
    pub servers: Vec<McpServerRowView>,
    /// "Add a server".
    pub add_heading: String,
    /// The presets by name, then "Custom server".
    pub presets: Vec<McpPresetView>,
    pub connect: Option<McpConnectView>,
    pub manage: Option<McpManageView>,
    /// A sign-in URL to open in the default browser, once per `id`.
    pub open_url: Option<McpOpenUrlView>,
    /// "Merge N duplicate servers", above the server list (OT plan 01a29ee7).
    pub merge: McpMergeView,
    /// The hidden skills block, under the servers (OT plan 01a23a7f).
    pub skills: SkillsView,
}

/// The MCP block of a repository's screen, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpRepositoryView {
    /// "MCP servers".
    pub heading: String,
    pub note: String,
    /// Every server with its setting for this repository.
    pub rows: Vec<McpOverrideRowView>,
    /// "4 on · 1 off": how many servers a run here can use; empty with no servers.
    pub summary: String,
    /// Servers that are on for this repository, inherited or set.
    pub on_count: u32,
    pub off_count: u32,
    /// Servers this repository sets itself (not Inherit).
    pub overridden_count: u32,
    /// The servers have arrived: until then a UI draws nothing.
    pub loaded: bool,
    pub empty_message: Option<String>,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    /// Importing the repository's own `.mcp.json` servers.
    pub import: McpImportView,
    /// "Merge N duplicate servers" in the card's header.
    pub merge: McpMergeView,
    /// The skills this repository hides or shows (OT plan 01a23a7f).
    pub skills: SkillsRepositoryView,
    /// The words of "Add a server by URL".
    pub add_by_url: McpAddByUrlView,
}

/// The words of the card's "Add a server by URL" disclosure and its two boxes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpAddByUrlView {
    /// The button that opens the boxes: "Add a server by URL".
    pub label: String,
    /// What assistive tech reads for the button while the boxes are open or closed.
    pub expanded_label: String,
    pub collapsed_label: String,
    pub name_label: String,
    pub name_placeholder: String,
    pub url_label: String,
    pub url_placeholder: String,
    /// The button that adds it: "Add server".
    pub submit_label: String,
}

impl McpAddByUrlView {
    fn new() -> Self {
        Self {
            label: "Add a server by URL".to_owned(),
            expanded_label: "Expanded".to_owned(),
            collapsed_label: "Collapsed".to_owned(),
            name_label: "Server name".to_owned(),
            name_placeholder: "Name, such as linear".to_owned(),
            url_label: "Server URL".to_owned(),
            url_placeholder: "https://mcp.example.com/mcp".to_owned(),
            submit_label: "Add server".to_owned(),
        }
    }
}

// ----- pure helpers -----

/// What is wrong with a server name, for the connect form's inline error. `taken` are the names in
/// use ([`McpConnectView::taken_names`]).
#[must_use]
pub fn name_problem(name: &str, taken: &[String]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        Some("Give it a name.".to_owned())
    } else if McpName::from_str(name).is_err() {
        Some(format!(
            "Use 1–{MCP_NAME_MAX} lower-case letters, digits and single hyphens, starting with a letter."
        ))
    } else if taken.iter().any(|t| t == name) {
        Some("That name is taken.".to_owned())
    } else {
        None
    }
}

/// `https://mcp.linear.app/mcp` → `mcp.linear.app`.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}

/// How the agent reaches a server, in a line: the host, or the command.
fn transport_summary(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Http { url, .. } => host_of(url).to_owned(),
        McpTransport::Stdio { command, args, .. } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .map(quote_word)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// One word of a command line, quoted the way a shell reads it back: bare when it has only safe
/// characters, otherwise in single quotes (a `'` inside written as `'\''`).
fn quote_word(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,~^".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// A command line split into words the way a shell does, without expanding anything: single
/// quotes keep everything literal, double quotes keep all but `\"`, `\\`, `\$` and `` \` ``, and a
/// backslash outside quotes keeps the next character.
fn split_words(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("Close the single quote.".to_owned()),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => {
                                word.push('\\');
                                word.push(c);
                            }
                            None => return Err("Close the double quote.".to_owned()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("Close the double quote.".to_owned()),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => word.get_or_insert_with(String::new).push(c),
                None => return Err("A backslash at the end has nothing to escape.".to_owned()),
            },
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

fn auth_label(method: McpAuthMethod) -> &'static str {
    match method {
        McpAuthMethod::None => "No credential",
        McpAuthMethod::StaticHeader => "Token in a header",
        McpAuthMethod::Env => "Secret in the environment",
        McpAuthMethod::OAuth => "OAuth sign-in",
    }
}

/// An OAuth server's state as a badge.
fn sign_in_badge(oauth: &McpOAuth) -> McpBadgeView {
    let (label, tone) = match oauth.status {
        McpOAuthStatus::Connected { .. } => ("Connected", Tone::Success),
        McpOAuthStatus::NeedsSignIn { .. } => ("Needs sign-in", Tone::Warning),
        McpOAuthStatus::SignedOut if !oauth.can_sign_in() => ("Needs a client", Tone::Warning),
        McpOAuthStatus::SignedOut => ("Not signed in", Tone::Neutral),
    };
    McpBadgeView {
        label: label.to_owned(),
        tone,
    }
}

fn runtime_badges(runtimes: &[McpRuntime]) -> Vec<McpBadgeView> {
    runtimes
        .iter()
        .map(|runtime| McpBadgeView {
            label: format!("needs {}", runtime.label()),
            tone: Tone::Warning,
        })
        .collect()
}

/// "Authorization header", "DATABASE_URI environment variable".
fn field_label(field: &McpField) -> String {
    match field {
        McpField::Header(name) => format!("{name} header"),
        McpField::Env(name) => format!("{name} environment variable"),
    }
}

/// A secret field's prefix, as a sentence.
fn prefix_note(prefix: Option<&str>) -> Option<String> {
    prefix
        .filter(|p| !p.is_empty())
        .map(|p| format!("Sent as “{p}<your token>”. Save only the token."))
}

/// The secret fields of a transport: the field, its prefix and its saved hint.
fn secret_fields(transport: &McpTransport) -> Vec<(McpField, Option<String>, Option<String>)> {
    transport
        .fields()
        .into_iter()
        .filter_map(|(field, value)| match value {
            McpValue::Secret { prefix, hint } => Some((field, prefix.clone(), hint.clone())),
            McpValue::Plain { .. } => None,
        })
        .collect()
}

fn state_override(state: &McpInstanceState, repository: RepositoryId) -> Option<bool> {
    state
        .repository_overrides
        .iter()
        .find(|o| o.repository_id == repository)
        .map(|o| o.enabled)
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// The tri-state choices for a switch whose global setting is `global` and own setting `current`.
fn choices(global: bool, current: Option<bool>) -> Vec<McpChoiceView> {
    vec![
        McpChoiceView {
            enabled: None,
            label: format!("Inherit ({})", on_off(global)),
            selected: current.is_none(),
        },
        McpChoiceView {
            enabled: Some(true),
            label: "On".to_owned(),
            selected: current == Some(true),
        },
        McpChoiceView {
            enabled: Some(false),
            label: "Off".to_owned(),
            selected: current == Some(false),
        },
    ]
}

/// The allowed-tools box's text as a list: empty or `*` is every tool. A pasted
/// `mcp__name__` prefix is dropped.
fn parse_tools(text: &str, name: &McpName) -> Vec<String> {
    let prefix = name.tool_prefix();
    let mut tools: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = part.trim();
        let part = part.strip_prefix(prefix.as_str()).unwrap_or(part);
        if !part.is_empty() && !tools.iter().any(|t| t == part) {
            tools.push(part.to_owned());
        }
    }
    if tools.is_empty() || tools.iter().any(|t| t == "*") {
        vec!["*".to_owned()]
    } else {
        tools
    }
}

/// What a connect form asks the daemon for.
struct Add {
    new: NewMcpInstance,
    secrets: Vec<(McpField, SecretText)>,
}

#[derive(Debug)]
struct ConnectState {
    preset_key: Option<String>,
    error: Option<String>,
}

/// A sign-in asked for: the URL once the daemon gave it, and the server as it was before, so the
/// daemon's write that ends it (connected, or needs sign-in) is noticed.
#[derive(Debug)]
struct PendingSignIn {
    url: Option<String>,
    status: McpOAuthStatus,
    updated_at: UnixMillis,
}

/// The MCP servers section's model.
#[derive(Debug)]
pub struct McpSettings {
    online: bool,
    /// Why nothing can be changed (this app is a phone).
    read_only: Option<String>,
    /// Asked for at least once: change events refresh only an opened section.
    opened: bool,
    loading: bool,
    instances: Option<Vec<McpInstanceState>>,
    presets: Vec<McpCatalogEntry>,
    repositories: Catalog,
    connect: Option<ConnectState>,
    manage: Option<McpInstanceId>,
    confirm_remove: Option<McpInstanceId>,
    in_flight: u32,
    error: Option<String>,
    notice: Option<String>,
    manage_error: Option<String>,
    tools_error: Option<String>,
    secret_errors: BTreeMap<(McpInstanceId, McpField), String>,
    /// Sign-ins under way.
    signing_in: BTreeMap<McpInstanceId, PendingSignIn>,
    sign_in_errors: BTreeMap<McpInstanceId, String>,
    /// The last URL to open, and how many have been asked for.
    open_url: Option<McpOpenUrlView>,
    /// A repository's `.mcp.json` import list.
    import: McpImport,
    /// Copies of one server (OT plan 01a29ee7).
    merge: McpMerge,
    /// The hidden skills.
    skills: SkillsBlock,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self::new()
    }
}

impl McpSettings {
    #[must_use]
    pub fn new() -> Self {
        Self {
            online: false,
            read_only: None,
            opened: false,
            loading: false,
            instances: None,
            presets: Vec::new(),
            repositories: Catalog::default(),
            connect: None,
            manage: None,
            confirm_remove: None,
            in_flight: 0,
            error: None,
            notice: None,
            manage_error: None,
            tools_error: None,
            secret_errors: BTreeMap::new(),
            signing_in: BTreeMap::new(),
            sign_in_errors: BTreeMap::new(),
            open_url: None,
            import: McpImport::default(),
            merge: McpMerge::default(),
            skills: SkillsBlock::default(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.in_flight = 0;
            self.merge.offline();
        }
    }

    /// This app cannot change MCP servers (it is a phone), or can.
    pub(crate) fn set_read_only(&mut self, reason: Option<String>) {
        self.read_only = reason.map(|_| READ_ONLY_REASON.to_owned());
    }

    /// The repositories changed: the override lists name them.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) {
        self.repositories = catalog.clone();
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                self.opened = true;
                self.load()
            }
            Event::Input(input) => self.input(input),
            Event::Loaded { instances, catalog } => {
                self.loading = false;
                self.error = None;
                self.presets = catalog;
                self.instances = Some(instances);
                self.forget_gone();
                self.settle_sign_ins();
                if self.import_allowed() {
                    self.merge.find()
                } else {
                    Vec::new()
                }
            }
            Event::LoadFailed { failure } => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::Changed => {
                let mut effects = if self.opened { self.load() } else { Vec::new() };
                if self.import_allowed() {
                    effects.extend(self.import.changed());
                }
                effects
            }
            Event::Import(event) => self.import.update(event),
            Event::Merge(event) => self.merge.update(event),
            Event::SkillsLoaded { skills } => {
                self.skills.loaded(skills);
                Vec::new()
            }
            Event::SkillsLoadFailed { failure } => {
                self.skills.load_failed(failure.display());
                Vec::new()
            }
            Event::SkillsWriteFailed { failure } => {
                self.skills.write_failed(failure.display());
                if failure.is_unreachable() || !self.online {
                    Vec::new()
                } else {
                    vec![Effect::LoadSkills]
                }
            }
            Event::SkillsChanged => {
                if self.opened && self.online {
                    vec![Effect::LoadSkills]
                } else {
                    Vec::new()
                }
            }
            Event::Written { state } => {
                self.finish_write();
                self.error = None;
                self.manage_error = None;
                self.tools_error = None;
                self.sign_in_errors.remove(&state.instance.id);
                self.put(state);
                self.settle_sign_ins();
                Vec::new()
            }
            Event::SignInStarted {
                instance_id,
                started,
            } => {
                self.finish_write();
                self.sign_in_errors.remove(&instance_id);
                if let Some(pending) = self.signing_in.get_mut(&instance_id) {
                    pending.url = Some(started.authorize_url.clone());
                }
                let id = self.open_url.as_ref().map_or(1, |open| open.id + 1);
                self.open_url = Some(McpOpenUrlView {
                    id,
                    url: started.authorize_url,
                });
                Vec::new()
            }
            Event::SignInFailed {
                instance_id,
                failure,
            } => {
                self.finish_write();
                self.signing_in.remove(&instance_id);
                if let Some(message) = failure.display() {
                    self.sign_in_errors.insert(instance_id, message);
                }
                Vec::new()
            }
            Event::WriteFailed { failure } => {
                self.finish_write();
                let message = failure.display();
                if self.manage.is_some() {
                    self.manage_error = message;
                } else {
                    self.error = message;
                }
                self.confirm_remove = None;
                // What is on screen may be out of date.
                if failure.is_unreachable() {
                    Vec::new()
                } else {
                    self.load()
                }
            }
            Event::Added {
                state,
                saved,
                failures,
            } => {
                self.finish_write();
                let id = state.instance.id;
                let name = state.instance.name.to_string();
                self.put(state);
                for saved in saved {
                    self.apply_hint(id, &saved);
                }
                self.connect = None;
                self.error = None;
                let signs_in = self
                    .find(id)
                    .is_some_and(|s| s.instance.auth.oauth().is_some());
                if signs_in && failures.is_empty() {
                    // The sign-in button is in the manage panel.
                    self.manage = Some(id);
                    self.notice = Some(format!("Added {name}. Sign in to use it."));
                } else if failures.is_empty() {
                    self.notice = Some(format!("Added {name}."));
                } else {
                    for failure in &failures {
                        self.secret_errors
                            .insert((id, failure.field.clone()), failure.message.clone());
                    }
                    self.manage = Some(id);
                    self.manage_error = Some(format!(
                        "Added {name}, but not every secret was saved. Try the ones below again."
                    ));
                }
                Vec::new()
            }
            Event::AddFailed { failure } => {
                self.finish_write();
                if let Some(connect) = &mut self.connect {
                    connect.error = failure.display();
                }
                Vec::new()
            }
            Event::SecretSaved { instance_id, saved } => {
                self.finish_write();
                self.secret_errors
                    .remove(&(instance_id, saved.field.clone()));
                self.apply_hint(instance_id, &saved);
                self.notice = Some(format!("Saved {}.", field_label(&saved.field)));
                Vec::new()
            }
            Event::SecretFailed {
                instance_id,
                field,
                failure,
            } => {
                self.finish_write();
                if let Some(message) = failure.display() {
                    self.secret_errors.insert((instance_id, field), message);
                }
                Vec::new()
            }
            Event::Removed { instance_id } => {
                self.finish_write();
                let name = self.find(instance_id).map(|s| s.instance.name.to_string());
                if let Some(list) = &mut self.instances {
                    list.retain(|s| s.instance.id != instance_id);
                }
                self.forget_gone();
                self.notice = name.map(|name| format!("Removed {name}."));
                Vec::new()
            }
        }
    }

    // ----- state -----

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadMcpServers, Effect::LoadSkills]
    }

    /// The repository screen opened: make sure the servers are known.
    pub(crate) fn opened_for_repository(&mut self, repository: RepositoryId) -> Vec<Effect> {
        self.opened = true;
        let mut effects = self.load();
        if self.import_allowed() {
            effects.extend(self.import.opened(repository));
        }
        effects
    }

    /// Scanning reads the Mac's files: never from a phone, never offline.
    fn import_allowed(&self) -> bool {
        self.online && self.read_only.is_none()
    }

    fn finish_write(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    fn begin_write(&mut self) {
        self.in_flight += 1;
        self.error = None;
        self.notice = None;
        self.manage_error = None;
    }

    fn find(&self, id: McpInstanceId) -> Option<&McpInstanceState> {
        self.instances
            .as_ref()?
            .iter()
            .find(|state| state.instance.id == id)
    }

    fn find_text(&self, id: &str) -> Option<&McpInstanceState> {
        self.find(id.parse().ok()?)
    }

    fn put(&mut self, state: McpInstanceState) {
        let list = self.instances.get_or_insert_with(Vec::new);
        match list.iter_mut().find(|s| s.instance.id == state.instance.id) {
            Some(slot) => *slot = state,
            None => list.push(state),
        }
        // The built-in server first, then by name: the order `mcp.list` answers in.
        list.sort_by(|a, b| {
            (!a.instance.builtin, a.instance.name.as_str())
                .cmp(&(!b.instance.builtin, b.instance.name.as_str()))
        });
    }

    /// A sign-in is over once the daemon wrote the server after it began (connected, or failed
    /// and needing sign-in).
    fn settle_sign_ins(&mut self) {
        let Some(list) = &self.instances else {
            return;
        };
        self.signing_in.retain(|id, pending| {
            list.iter().find(|s| s.instance.id == *id).is_some_and(|s| {
                s.instance.updated_at == pending.updated_at
                    && s.instance.auth.oauth().map(|o| &o.status) == Some(&pending.status)
            })
        });
    }

    fn apply_hint(&mut self, id: McpInstanceId, saved: &McpSecretSaved) {
        let Some(list) = &mut self.instances else {
            return;
        };
        if let Some(state) = list.iter_mut().find(|s| s.instance.id == id)
            && let Some(McpValue::Secret { hint, .. }) =
                state.instance.transport.field_mut(&saved.field)
        {
            *hint = Some(saved.hint.clone());
        }
    }

    /// Drop what pointed at an instance that no longer exists.
    fn forget_gone(&mut self) {
        let known: Vec<McpInstanceId> = self
            .instances
            .iter()
            .flatten()
            .map(|s| s.instance.id)
            .collect();
        if self.manage.is_some_and(|id| !known.contains(&id)) {
            self.manage = None;
            self.manage_error = None;
            self.tools_error = None;
        }
        if self.confirm_remove.is_some_and(|id| !known.contains(&id)) {
            self.confirm_remove = None;
        }
        self.secret_errors.retain(|(id, _), _| known.contains(id));
        self.signing_in.retain(|id, _| known.contains(id));
        self.sign_in_errors.retain(|id, _| known.contains(id));
    }

    fn preset(&self, key: &str) -> Option<&McpCatalogEntry> {
        self.presets.iter().find(|entry| entry.preset.key == key)
    }

    fn taken_names(&self) -> Vec<String> {
        self.instances
            .iter()
            .flatten()
            .map(|s| s.instance.name.to_string())
            .collect()
    }

    fn loaded(&self) -> bool {
        self.instances.is_some()
    }

    /// Every skill someone set the visibility of; empty until it was read.
    pub(crate) fn skill_visibility(&self) -> &[SkillVisibility] {
        self.skills.visibility().unwrap_or_default()
    }

    /// Why a skill's visibility cannot be changed now, when so.
    pub(crate) fn skills_block(&self) -> Option<String> {
        self.block()
    }

    /// Why nothing can be changed now, when so.
    fn block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if let Some(reason) = &self.read_only {
            Some(reason.clone())
        } else if !self.loaded() {
            Some("Loading MCP servers…".to_owned())
        } else {
            None
        }
    }

    // ----- input -----

    fn input(&mut self, input: McpInput) -> Vec<Effect> {
        match input {
            McpInput::Merge(input) => {
                let blocked = !self.import_allowed();
                return self.merge.input(input, blocked);
            }
            McpInput::Import(input) => {
                let blocked = !self.import_allowed();
                return self.import.input(input, blocked);
            }
            McpInput::CloseConnect => {
                self.connect = None;
                return Vec::new();
            }
            McpInput::OpenManage { instance_id } => {
                if let Some(state) = self.find_text(&instance_id) {
                    self.manage = Some(state.instance.id);
                    self.manage_error = None;
                    self.tools_error = None;
                    self.confirm_remove = None;
                }
                return Vec::new();
            }
            McpInput::CloseManage => {
                self.manage = None;
                self.confirm_remove = None;
                self.manage_error = None;
                self.tools_error = None;
                return Vec::new();
            }
            McpInput::RemoveCancelled => {
                self.confirm_remove = None;
                return Vec::new();
            }
            McpInput::Skills(input) => {
                if self.block().is_some() {
                    return Vec::new();
                }
                return self.skills.input(input);
            }
            _ => {}
        }
        if self.block().is_some() {
            return Vec::new();
        }
        match input {
            McpInput::OpenConnect { preset_key } => {
                if preset_key
                    .as_deref()
                    .is_none_or(|k| self.preset(k).is_some())
                {
                    self.connect = Some(ConnectState {
                        preset_key,
                        error: None,
                    });
                    self.notice = None;
                }
                Vec::new()
            }
            McpInput::Connect { form } => self.connect_submitted(&form),
            McpInput::SetGlobal {
                instance_id,
                enabled,
            } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                if state.enabled_globally == enabled {
                    return Vec::new();
                }
                let instance = state.instance.id;
                self.begin_write();
                vec![Effect::SetMcpEnabled {
                    instance,
                    scope: McpScope::Global,
                    enabled: Some(enabled),
                }]
            }
            McpInput::SetRepository {
                instance_id,
                repository_id,
                enabled,
            } => {
                let (Some(state), Ok(repository)) = (
                    self.find_text(&instance_id),
                    repository_id.parse::<RepositoryId>(),
                ) else {
                    return Vec::new();
                };
                if state_override(state, repository) == enabled {
                    return Vec::new();
                }
                let instance = state.instance.id;
                self.begin_write();
                vec![Effect::SetMcpEnabled {
                    instance,
                    scope: McpScope::Repository(repository),
                    enabled,
                }]
            }
            McpInput::SetRepositoryTransport {
                instance_id,
                repository_id,
                text,
            } => self.set_repository_transport(&instance_id, &repository_id, text.as_deref()),
            McpInput::SaveSecret {
                instance_id,
                secret,
            } => self.save_secret(&instance_id, &secret),
            McpInput::SaveAllowedTools { instance_id, tools } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                let instance = state.instance.id;
                let tools = parse_tools(&tools, &state.instance.name);
                if let Err(err) = check_allowed_tools(&tools) {
                    self.tools_error = Some(err.to_string());
                    return Vec::new();
                }
                let unchanged = tools == state.instance.allowed_tools;
                self.tools_error = None;
                if unchanged {
                    return Vec::new();
                }
                self.begin_write();
                vec![Effect::UpdateMcpServer {
                    instance,
                    patch: McpInstancePatch {
                        allowed_tools: Some(tools),
                        ..McpInstancePatch::default()
                    },
                }]
            }
            McpInput::RemoveAsked { instance_id } => {
                if let Some(state) = self.find_text(&instance_id)
                    && !state.instance.builtin
                {
                    self.confirm_remove = Some(state.instance.id);
                }
                Vec::new()
            }
            McpInput::RemoveConfirmed { instance_id } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                let instance = state.instance.id;
                if state.instance.builtin || self.confirm_remove != Some(instance) {
                    return Vec::new();
                }
                self.confirm_remove = None;
                self.begin_write();
                vec![Effect::RemoveMcpServer { instance }]
            }
            McpInput::SignIn { instance_id } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                let instance = state.instance.id;
                let Some(oauth) = state.instance.auth.oauth().filter(|o| o.can_sign_in()) else {
                    return Vec::new();
                };
                let pending = PendingSignIn {
                    url: None,
                    status: oauth.status.clone(),
                    updated_at: state.instance.updated_at,
                };
                self.signing_in.insert(instance, pending);
                self.sign_in_errors.remove(&instance);
                self.begin_write();
                vec![Effect::StartMcpSignIn { instance }]
            }
            McpInput::SignOut { instance_id } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                if state.instance.auth.oauth().is_none() {
                    return Vec::new();
                }
                let instance = state.instance.id;
                self.signing_in.remove(&instance);
                self.begin_write();
                vec![Effect::SignOutMcp { instance }]
            }
            // Handled before the block check: it has its own.
            McpInput::Import(_) | McpInput::Merge(_) | McpInput::Skills(_) => Vec::new(),
            McpInput::SaveOAuthClient {
                instance_id,
                client,
            } => {
                let Some(state) = self.find_text(&instance_id) else {
                    return Vec::new();
                };
                if state.instance.auth.oauth().is_none() {
                    return Vec::new();
                }
                let instance = state.instance.id;
                let client_id = client.client_id.trim();
                let secret = client.client_secret.trim();
                if client_id.is_empty() && !secret.is_empty() {
                    self.sign_in_errors
                        .insert(instance, "Type the client ID too.".to_owned());
                    return Vec::new();
                }
                self.sign_in_errors.remove(&instance);
                self.begin_write();
                vec![Effect::SaveMcpOAuthClient {
                    instance,
                    client_id: (!client_id.is_empty()).then(|| client_id.to_owned()),
                    client_secret: (!secret.is_empty()).then(|| SecretText::new(secret)),
                }]
            }
            McpInput::CloseConnect
            | McpInput::OpenManage { .. }
            | McpInput::CloseManage
            | McpInput::RemoveCancelled => Vec::new(),
        }
    }

    /// A repository's own URL or command line for a server, or the server's own again.
    fn set_repository_transport(
        &mut self,
        instance_id: &str,
        repository_id: &str,
        text: Option<&str>,
    ) -> Vec<Effect> {
        let (Some(state), Ok(repository)) = (
            self.find_text(instance_id),
            repository_id.parse::<RepositoryId>(),
        ) else {
            return Vec::new();
        };
        if state.instance.builtin {
            return Vec::new();
        }
        let instance = state.instance.id;
        let current = repository_transport(state, repository);
        let text = text.map(str::trim).filter(|t| !t.is_empty());
        let transport = match text {
            None => None,
            Some(text) => match override_transport(&state.instance.transport, text) {
                Ok(transport) => Some(transport),
                Err(message) => {
                    self.error = Some(message);
                    return Vec::new();
                }
            },
        };
        if transport.as_ref() == current {
            return Vec::new();
        }
        if let Some(transport) = &transport
            && let Err(err) = transport.check()
        {
            self.error = Some(err.to_string());
            return Vec::new();
        }
        self.error = None;
        self.begin_write();
        vec![Effect::SetMcpRepositoryTransport {
            instance,
            repository,
            transport,
        }]
    }

    fn save_secret(&mut self, instance_id: &str, secret: &McpSecretEntry) -> Vec<Effect> {
        let Some(state) = self.find_text(instance_id) else {
            return Vec::new();
        };
        let instance = state.instance.id;
        let Ok(field) = McpField::from_str(&secret.field) else {
            return Vec::new();
        };
        if !secret_fields(&state.instance.transport)
            .iter()
            .any(|(f, _, _)| *f == field)
        {
            return Vec::new();
        }
        let value = secret.value.trim();
        if value.is_empty() {
            self.secret_errors
                .insert((instance, field), "Type the value to save.".to_owned());
            return Vec::new();
        }
        self.secret_errors.remove(&(instance, field.clone()));
        let value = SecretText::new(value);
        self.begin_write();
        vec![Effect::SaveMcpSecret {
            instance,
            field,
            value,
        }]
    }

    fn connect_submitted(&mut self, form: &McpConnectForm) -> Vec<Effect> {
        if self.connect.is_none() {
            return Vec::new();
        }
        match self.build_add(form) {
            Ok(Add { new, secrets }) => {
                if let Some(connect) = &mut self.connect {
                    connect.error = None;
                }
                self.begin_write();
                vec![Effect::AddMcpServer { new, secrets }]
            }
            Err(message) => {
                if let Some(connect) = &mut self.connect {
                    connect.error = Some(message);
                }
                Vec::new()
            }
        }
    }

    /// The daemon's call for a connect form, or what is wrong with it.
    fn build_add(&self, form: &McpConnectForm) -> Result<Add, String> {
        let preset = match &form.preset_key {
            Some(key) => Some(
                self.preset(key)
                    .ok_or_else(|| "That server is not in the catalog.".to_owned())?,
            ),
            None => None,
        };
        let typed = form.name.trim();
        let name = if typed.is_empty() {
            form.preset_key.as_deref().unwrap_or_default()
        } else {
            typed
        };
        if let Some(problem) = name_problem(name, &self.taken_names()) {
            return Err(problem);
        }
        let name = McpName::from_str(name).map_err(|err| err.to_string())?;
        let for_repository = match form.repository_id.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(id) => Some(
                id.parse::<RepositoryId>()
                    .ok()
                    .filter(|id| self.repositories.repository(*id).is_some())
                    .ok_or_else(|| "That repository is not known.".to_owned())?,
            ),
        };
        let Some(entry) = preset else {
            if form.oauth && form.kind == McpTransportKind::Stdio {
                return Err("OAuth sign-in works only for a server with a URL.".to_owned());
            }
            let (transport, secrets) = custom_transport(form)?;
            transport.check().map_err(|err| err.to_string())?;
            return Ok(Add {
                new: NewMcpInstance {
                    name: Some(name),
                    preset_key: None,
                    transport: Some(transport),
                    allowed_tools: None,
                    enable_globally: for_repository.is_none(),
                    enable_for_repository: for_repository,
                    oauth: form.oauth,
                },
                secrets,
            });
        };
        let oauth = entry.preset.oauth_only() || (form.oauth && entry.preset.oauth.is_some());
        if oauth {
            return Ok(Add {
                new: NewMcpInstance {
                    name: Some(name),
                    preset_key: Some(entry.preset.key.clone()),
                    transport: None,
                    allowed_tools: None,
                    enable_globally: for_repository.is_none(),
                    enable_for_repository: for_repository,
                    oauth: true,
                },
                secrets: Vec::new(),
            });
        }
        let fields = secret_fields(&entry.preset.transport);
        let mut secrets = Vec::new();
        for typed in &form.secrets {
            let value = typed.value.trim();
            if value.is_empty() {
                continue;
            }
            let field = McpField::from_str(&typed.field).map_err(|err| err.to_string())?;
            if !fields.iter().any(|(f, _, _)| *f == field) {
                return Err(format!("{} is not a secret of this server.", typed.field));
            }
            secrets.push((field, SecretText::new(value)));
        }
        Ok(Add {
            new: NewMcpInstance {
                name: Some(name),
                preset_key: Some(entry.preset.key.clone()),
                transport: None,
                allowed_tools: None,
                enable_globally: for_repository.is_none(),
                enable_for_repository: for_repository,
                oauth: false,
            },
            secrets,
        })
    }

    // ----- views -----

    fn kind_label(&self, state: &McpInstanceState) -> String {
        if state.instance.builtin {
            return "Built-in".to_owned();
        }
        match &state.instance.preset_key {
            Some(key) => self
                .preset(key)
                .map_or_else(|| key.clone(), |entry| entry.preset.name.clone()),
            None => "Custom".to_owned(),
        }
    }

    fn row(&self, state: &McpInstanceState) -> McpServerRowView {
        let instance = &state.instance;
        let block = self.block();
        let needs_secret = secret_fields(&instance.transport)
            .iter()
            .any(|(_, _, hint)| hint.is_none())
            .then(|| "Needs a secret".to_owned());
        McpServerRowView {
            id: instance.id.to_string(),
            name: instance.name.to_string(),
            builtin: instance.builtin,
            kind_label: self.kind_label(state),
            transport: transport_summary(&instance.transport),
            enabled: state.enabled_globally,
            status_label: on_off(state.enabled_globally).to_owned(),
            badges: runtime_badges(&state.missing_runtimes),
            needs_secret,
            sign_in: instance.auth.oauth().map(sign_in_badge),
            overrides_label: overrides_label(state),
            can_toggle: block.is_none(),
            toggle_disabled_reason: block,
            selected: self.manage == Some(instance.id),
        }
    }

    fn preset_view(&self, entry: &McpCatalogEntry) -> McpPresetView {
        let preset = &entry.preset;
        let block = self.block();
        McpPresetView {
            key: Some(preset.key.clone()),
            name: preset.name.clone(),
            description: preset.description.clone(),
            auth_labels: preset
                .auth_methods
                .iter()
                .map(|m| auth_label(*m).to_owned())
                .collect(),
            badges: runtime_badges(&entry.missing_runtimes),
            docs_url: safe_link(&preset.docs_url),
            can_add: block.is_none(),
            add_disabled_reason: block,
        }
    }

    fn custom_view(&self) -> McpPresetView {
        let block = self.block();
        McpPresetView {
            key: None,
            name: "Custom server".to_owned(),
            description: "Any server you run yourself: a command on this Mac, or a URL.".to_owned(),
            auth_labels: Vec::new(),
            badges: Vec::new(),
            docs_url: None,
            can_add: block.is_none(),
            add_disabled_reason: block,
        }
    }

    fn connect_view(&self, connect: &ConnectState) -> McpConnectView {
        let block = self.block();
        let taken_names = self.taken_names();
        let submit_label = "Add server".to_owned();
        let busy = self.in_flight > 0;
        let entry = connect.preset_key.as_deref().and_then(|k| self.preset(k));
        let Some(entry) = entry else {
            return McpConnectView {
                title: "Add a custom server".to_owned(),
                preset_key: None,
                description: "Run a command on this Mac that speaks MCP over stdin and stdout, or point at a URL that speaks it over HTTP.".to_owned(),
                notes: None,
                docs_url: None,
                auth_labels: Vec::new(),
                badges: Vec::new(),
                transport: None,
                default_name: String::new(),
                taken_names,
                secret_fields: Vec::new(),
                oauth_offered: true,
                oauth_only: false,
                oauth_default: false,
                oauth_label: "Sign in with OAuth".to_owned(),
                oauth_note: Some(
                    "For a server with a URL that supports the MCP sign-in. Add it, then sign in \
                     from Manage."
                        .to_owned(),
                ),
                scope_label: "Turn it on for".to_owned(),
                scope_options: self.scope_options(),
                reference_hint: Some(REFERENCE_HINT.to_owned()),
                submit_label,
                can_submit: block.is_none() && !busy,
                submit_disabled_reason: block,
                busy,
                error: connect.error.clone(),
            };
        };
        let preset = &entry.preset;
        let oauth_note = preset.oauth.as_ref().map(|oauth| {
            if oauth.needs_own_client {
                format!(
                    "{} has no automatic client registration: after adding it, save the client \
                     ID (and secret) of an OAuth app you register with the redirect URL \
                     {OAUTH_REDIRECT_URL}, then sign in from Manage.",
                    preset.name
                )
            } else {
                "Add it, then sign in from Manage. No token to copy.".to_owned()
            }
        });
        McpConnectView {
            title: format!("Add {}", preset.name),
            preset_key: Some(preset.key.clone()),
            description: preset.description.clone(),
            notes: preset.notes.clone(),
            docs_url: safe_link(&preset.docs_url),
            auth_labels: preset
                .auth_methods
                .iter()
                .map(|m| auth_label(*m).to_owned())
                .collect(),
            badges: runtime_badges(&entry.missing_runtimes),
            transport: Some(transport_summary(&preset.transport)),
            default_name: preset.key.clone(),
            taken_names,
            secret_fields: secret_fields(&preset.transport)
                .into_iter()
                .map(|(field, prefix, _)| McpSecretFieldView {
                    field: field.to_string(),
                    label: field_label(&field),
                    note: prefix_note(prefix.as_deref()),
                })
                .collect(),
            oauth_offered: preset.oauth.is_some(),
            oauth_only: preset.oauth_only(),
            // OAuth by default where it needs no setup.
            oauth_default: preset.oauth.as_ref().is_some_and(|o| !o.needs_own_client),
            oauth_label: "Sign in with OAuth".to_owned(),
            oauth_note,
            scope_label: "Turn it on for".to_owned(),
            scope_options: self.scope_options(),
            reference_hint: None,
            submit_label,
            can_submit: block.is_none() && !busy,
            submit_disabled_reason: block,
            busy,
            error: connect.error.clone(),
        }
    }

    /// Every repository, then each repository by name: where a new server is on.
    fn scope_options(&self) -> Vec<McpScopeOptionView> {
        let mut repositories: Vec<&Repository> = self.repositories.repositories().iter().collect();
        repositories.sort_by_key(|r| r.name.to_lowercase());
        std::iter::once(McpScopeOptionView {
            repository_id: None,
            label: "All repositories".to_owned(),
        })
        .chain(repositories.into_iter().map(|r| McpScopeOptionView {
            repository_id: Some(r.id.to_string()),
            label: format!("Only {}", r.name),
        }))
        .collect()
    }

    /// How a server runs in one repository, for its row on that repository's screen.
    fn transport_override(
        &self,
        state: &McpInstanceState,
        repository: RepositoryId,
    ) -> Option<McpTransportOverrideView> {
        if state.instance.builtin {
            return None;
        }
        let own = repository_transport(state, repository);
        let (label, help) = match state.instance.transport {
            McpTransport::Http { .. } => (
                "URL",
                "A different URL for this repository, like a staging server. Its headers and \
                 sign-in stay the server's own.",
            ),
            McpTransport::Stdio { .. } => (
                "Command",
                "A different command line for this repository. Its environment and saved \
                 secrets stay the server's own; use ${NAME} for anything else.",
            ),
        };
        Some(McpTransportOverrideView {
            label: label.to_owned(),
            text: own.map(transport_text).unwrap_or_default(),
            placeholder: transport_text(&state.instance.transport),
            overridden: own.is_some(),
            status_label: if own.is_some() {
                "Runs differently here".to_owned()
            } else {
                "Runs as everywhere else".to_owned()
            },
            help: help.to_owned(),
            save_label: "Save".to_owned(),
            reset_label: "Use the global setting".to_owned(),
            can_change: self.block().is_none(),
        })
    }

    /// One repository's row for an instance.
    fn override_row(
        &self,
        state: &McpInstanceState,
        repository: &Repository,
        by_server: bool,
    ) -> McpOverrideRowView {
        let current = state_override(state, repository.id);
        let effective = current.unwrap_or(state.enabled_globally);
        McpOverrideRowView {
            instance_id: state.instance.id.to_string(),
            repository_id: repository.id.to_string(),
            name: if by_server {
                state.instance.name.to_string()
            } else {
                repository.name.clone()
            },
            detail: by_server.then(|| self.kind_label(state)),
            effective_on: effective,
            inherited_on: state.enabled_globally,
            status_label: on_off(effective).to_owned(),
            source_label: if current.is_some() {
                "Set for this repository".to_owned()
            } else {
                "Follows the global setting".to_owned()
            },
            badges: if by_server {
                runtime_badges(&state.missing_runtimes)
            } else {
                Vec::new()
            },
            options: choices(state.enabled_globally, current),
            can_change: self.block().is_none(),
            transport: if by_server {
                self.transport_override(state, repository.id)
            } else {
                None
            },
            group_label: format!(
                "{} in this repository",
                if by_server {
                    state.instance.name.to_string()
                } else {
                    repository.name.clone()
                }
            ),
        }
    }

    fn manage_view(&self, id: McpInstanceId) -> Option<McpManageView> {
        let state = self.find(id)?;
        let instance = &state.instance;
        let block = self.block();
        let preset = instance.preset_key.as_deref().and_then(|k| self.preset(k));
        let secrets: Vec<McpSecretRowView> = secret_fields(&instance.transport)
            .into_iter()
            .map(|(field, prefix, hint)| McpSecretRowView {
                field: field.to_string(),
                label: field_label(&field),
                status: hint.clone().unwrap_or_else(|| "Not set".to_owned()),
                saved: hint.is_some(),
                note: prefix_note(prefix.as_deref()),
                error: self.secret_errors.get(&(id, field)).cloned(),
                can_save: block.is_none(),
            })
            .collect();
        let all = instance.allowed_tools.iter().any(|t| t == "*");
        let tools = McpToolsView {
            summary: if all {
                "All tools".to_owned()
            } else {
                crate::common::count_of(instance.allowed_tools.len() as u32, "tool", "tools")
            },
            all,
            text: if all {
                String::new()
            } else {
                instance.allowed_tools.join("\n")
            },
            placeholder: "All tools. Or list names, one per line.".to_owned(),
            help: "Names without the mcp__ prefix. A tool left out is denied in an unattended run."
                .to_owned(),
            error: self.tools_error.clone(),
            can_save: block.is_none(),
        };
        let overrides = self
            .repositories
            .repositories()
            .iter()
            .filter(|r| r.archived_at.is_none())
            .map(|r| self.override_row(state, r, false))
            .collect();
        let remove_disabled_reason = if instance.builtin {
            Some("The built-in server can be turned off, not removed.".to_owned())
        } else {
            block.clone()
        };
        let oauth = instance
            .auth
            .oauth()
            .map(|oauth| self.oauth_view(id, oauth, block.as_ref()));
        Some(McpManageView {
            instance_id: id.to_string(),
            name: instance.name.to_string(),
            builtin: instance.builtin,
            kind_label: self.kind_label(state),
            transport: transport_summary(&instance.transport),
            docs_url: preset.and_then(|e| safe_link(&e.preset.docs_url)),
            notes: preset.and_then(|e| e.preset.notes.clone()),
            badges: runtime_badges(&state.missing_runtimes),
            global_label: "On for all repositories".to_owned(),
            enabled: state.enabled_globally,
            can_toggle: block.is_none(),
            toggle_disabled_reason: block,
            oauth,
            secrets_note: (!secrets.is_empty()).then(|| {
                "Secrets are saved in the Keychain and only a masked hint is shown again. A 1Password reference is shown as it is."
                    .to_owned()
            }),
            secrets,
            tools,
            overrides_heading: "Repositories".to_owned(),
            overrides_note: "A repository can turn this server on or off for itself. Inherit follows the setting above.".to_owned(),
            overrides,
            can_remove: remove_disabled_reason.is_none(),
            remove_disabled_reason,
            remove_prompt: (self.confirm_remove == Some(id)).then(|| {
                format!(
                    "Remove {}? Its saved secrets are deleted too.",
                    instance.name
                )
            }),
            error: self.manage_error.clone(),
        })
    }

    #[must_use]
    pub fn view(&self) -> McpSettingsView {
        let list = self.instances.as_deref().unwrap_or_default();
        let empty_message = if self.loaded() {
            None
        } else if !self.online {
            Some("Connect to the daemon to see MCP servers.".to_owned())
        } else {
            Some("Loading MCP servers…".to_owned())
        };
        let mut presets: Vec<McpPresetView> =
            self.presets.iter().map(|e| self.preset_view(e)).collect();
        presets.sort_by_key(|p| p.name.to_lowercase());
        presets.push(self.custom_view());
        McpSettingsView {
            anchor: ANCHOR.to_owned(),
            intro: "Servers that give agent runs more tools, like GitHub or a database. Turn one on for every repository, or only for some.".to_owned(),
            loaded: self.loaded(),
            stale: !self.online,
            can_change: self.block().is_none(),
            disabled_reason: self.block(),
            empty_message,
            busy: self.in_flight > 0,
            error: self.error.clone(),
            notice: self.notice.clone(),
            servers_heading: "Your servers".to_owned(),
            servers: list.iter().map(|s| self.row(s)).collect(),
            add_heading: "Add a server".to_owned(),
            presets,
            connect: self.connect.as_ref().map(|c| self.connect_view(c)),
            manage: self.manage.and_then(|id| self.manage_view(id)),
            open_url: self.open_url.clone(),
            merge: self.merge.view(!self.import_allowed()),
            skills: self.skills.view(&self.repositories, self.block()),
        }
    }

    fn oauth_view(
        &self,
        id: McpInstanceId,
        oauth: &McpOAuth,
        block: Option<&String>,
    ) -> McpOAuthView {
        let pending = self.signing_in.get(&id);
        let waiting = pending.and_then(|p| p.url.clone());
        let badge = sign_in_badge(oauth);
        let (status_label, tone) = if pending.is_some() {
            ("Waiting for the browser…".to_owned(), Tone::Active)
        } else {
            (badge.label, badge.tone)
        };
        let detail = if pending.is_some() {
            Some("Finish signing in in your browser. This page updates by itself.".to_owned())
        } else {
            match &oauth.status {
                McpOAuthStatus::NeedsSignIn { reason } => Some(reason.clone()),
                McpOAuthStatus::Connected { .. } => Some(
                    "Runs send its token, kept in the Keychain and refreshed before each run."
                        .to_owned(),
                ),
                McpOAuthStatus::SignedOut if !oauth.can_sign_in() => {
                    Some("Save your own client below first.".to_owned())
                }
                McpOAuthStatus::SignedOut => None,
            }
        };
        let sign_in_label = match oauth.status {
            McpOAuthStatus::Connected { .. } => "Reconnect",
            McpOAuthStatus::NeedsSignIn { .. } => "Sign in again",
            McpOAuthStatus::SignedOut => "Sign in",
        }
        .to_owned();
        let sign_in_disabled_reason = block.cloned().or_else(|| {
            (!oauth.can_sign_in())
                .then(|| "Save the client ID of your own OAuth app first.".to_owned())
        });
        let own = oauth.own_client.as_ref();
        McpOAuthView {
            status_label,
            tone,
            detail,
            sign_in_label,
            can_sign_in: sign_in_disabled_reason.is_none() && self.in_flight == 0,
            sign_in_disabled_reason,
            waiting_url: waiting,
            can_sign_out: block.is_none() && !matches!(oauth.status, McpOAuthStatus::SignedOut),
            needs_own_client: oauth.needs_own_client,
            client_id: own.map(|c| c.client_id.clone()).unwrap_or_default(),
            client_secret_hint: own.and_then(|c| c.secret_hint.clone()),
            client_note: if oauth.needs_own_client {
                format!(
                    "This provider has no automatic client registration. Register an OAuth app \
                     with the redirect URL {OAUTH_REDIRECT_URL} and save its client ID and \
                     secret here. The secret is kept in the Keychain."
                )
            } else {
                format!(
                    "Optional: use your own OAuth app (redirect URL {OAUTH_REDIRECT_URL}) \
                     instead of registering one automatically."
                )
            },
            can_save_client: block.is_none(),
            error: self.sign_in_errors.get(&id).cloned(),
        }
    }

    /// The block of a repository's screen: every server and its setting for `repository`.
    #[must_use]
    pub fn repository_view(&self, repository: RepositoryId) -> McpRepositoryView {
        let block = self.block();
        let Some(list) = &self.instances else {
            return McpRepositoryView {
                error: self.error.clone(),
                skills: self.skills.repository_view(repository, block),
                ..McpRepositoryView::default()
            };
        };
        let rows: Vec<McpOverrideRowView> = match self.repositories.repository(repository) {
            Some(repo) => list
                .iter()
                .map(|state| self.override_row(state, repo, true))
                .collect(),
            None => Vec::new(),
        };
        let on_count = rows.iter().filter(|r| r.effective_on).count() as u32;
        let off_count = rows.len() as u32 - on_count;
        let overridden_count = rows
            .iter()
            .filter(|r| r.options.iter().any(|o| o.selected && o.enabled.is_some()))
            .count() as u32;
        McpRepositoryView {
            summary: servers_summary(on_count, off_count),
            on_count,
            off_count,
            overridden_count,
            import: self
                .import
                .view(repository, !self.import_allowed()),
            merge: self.merge.view(!self.import_allowed()),
            add_by_url: McpAddByUrlView::new(),
            heading: "MCP servers".to_owned(),
            note: "Which servers a run in this repository can use. Inherit follows the setting in Settings.".to_owned(),
            empty_message: rows.is_empty().then(|| "No MCP servers yet.".to_owned()),
            rows,
            loaded: true,
            skills: self.skills.repository_view(repository, block.clone()),
            can_change: block.is_none(),
            disabled_reason: block,
            error: self.error.clone(),
        }
    }
}

/// "4 on · 1 off"; a zero part is left out, and no servers is empty.
fn servers_summary(on: u32, off: u32) -> String {
    [(on, "on"), (off, "off")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"))
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// "On in 1 repository, off in 2", or none without an override.
fn overrides_label(state: &McpInstanceState) -> Option<String> {
    let on = state
        .repository_overrides
        .iter()
        .filter(|o| o.enabled)
        .count();
    let off = state.repository_overrides.len() - on;
    let part = |n: usize, word: &str| {
        (n > 0).then(|| {
            format!(
                "{word} in {}",
                crate::common::count_of(n as u32, "repository", "repositories")
            )
        })
    };
    let parts: Vec<String> = [part(on, "On"), part(off, "off")]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| {
        let mut text = parts.join(", ");
        // "off in 2" reads as a clause after a comma; as the first part it gets a capital.
        if let Some(first) = text.get(..1) {
            text = first.to_uppercase() + &text[1..];
        }
        text
    })
}

/// How `${NAME}` references in a custom server's values are settled at each run's start.
const REFERENCE_HINT: &str = "A value may say ${NAME} or ${NAME:-default}. Each run settles it \
    when it starts: from this server's own variable of that name, then the daemon's environment, \
    then the default. A server with a name that settles to nothing is left out of the run.";

/// A repository's own transport for a server, when it has one.
fn repository_transport(
    state: &McpInstanceState,
    repository: RepositoryId,
) -> Option<&McpTransport> {
    state
        .repository_transports
        .iter()
        .find(|t| t.repository_id == repository)
        .map(|t| &t.transport)
}

/// A transport as one line: the URL, or the command and its arguments.
fn transport_text(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Http { url, .. } => url.clone(),
        McpTransport::Stdio { command, args, .. } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .map(quote_word)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// A repository's transport from its box: the server's own with a new URL, or a new command line
/// with the server's own environment.
fn override_transport(global: &McpTransport, text: &str) -> Result<McpTransport, String> {
    match global {
        McpTransport::Http { headers, .. } => Ok(McpTransport::Http {
            url: text.to_owned(),
            headers: headers.clone(),
        }),
        McpTransport::Stdio { env, .. } => {
            let mut words = split_words(text)?.into_iter();
            let command = words
                .next()
                .ok_or_else(|| "Type the command to run.".to_owned())?;
            Ok(McpTransport::Stdio {
                command,
                args: words.collect(),
                env: env.clone(),
            })
        }
    }
}

/// A link only when a UI may open it.
fn safe_link(url: &str) -> Option<String> {
    crate::markdown::is_safe_link(url).then(|| url.to_owned())
}

/// A custom server's transport from the form, and the secret values typed for it.
fn custom_transport(
    form: &McpConnectForm,
) -> Result<(McpTransport, Vec<(McpField, SecretText)>), String> {
    let mut values: BTreeMap<String, McpValue> = BTreeMap::new();
    let mut secrets = Vec::new();
    for entry in &form.entries {
        let key = entry.key.trim();
        if key.is_empty() {
            continue;
        }
        if values.contains_key(key) {
            return Err(format!("{key} is listed twice."));
        }
        let value = entry.value.trim();
        // A reference is read only where a secret is, so in a plain value it would be sent as it is.
        if entry.secret || is_reference(value) {
            values.insert(key.to_owned(), McpValue::secret(None));
            if !value.is_empty() {
                let field = match form.kind {
                    McpTransportKind::Stdio => McpField::Env(key.to_owned()),
                    McpTransportKind::Http => McpField::Header(key.to_owned()),
                };
                secrets.push((field, SecretText::new(value)));
            }
        } else {
            values.insert(key.to_owned(), McpValue::plain(value));
        }
    }
    let transport = match form.kind {
        McpTransportKind::Stdio => McpTransport::Stdio {
            command: form.command.trim().to_owned(),
            args: form.args.split_whitespace().map(str::to_owned).collect(),
            env: values,
        },
        McpTransportKind::Http => McpTransport::Http {
            url: form.url.trim().to_owned(),
            headers: values,
        },
    };
    Ok((transport, secrets))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use ot_client::domain::{Repository, SkillScope, UnixMillis};
    use ot_client::{McpRepositoryOverride, NewMcpInstance};

    use super::*;
    use crate::client::FailureKind;
    use crate::memory::MemoryDaemon;

    /// A model wired to an in-memory daemon: `run` performs the MCP effects against it, as the
    /// driver would, and feeds the answers back.
    struct Rig {
        daemon: MemoryDaemon,
        model: McpSettings,
        asked: Vec<Effect>,
        apex: RepositoryId,
        ot: RepositoryId,
    }

    fn repository(id: RepositoryId, name: &str) -> Repository {
        Repository {
            id,
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn preset_form(key: &str, secrets: &[(&str, &str)]) -> McpConnectForm {
        McpConnectForm {
            preset_key: Some(key.to_owned()),
            name: String::new(),
            kind: McpTransportKind::Http,
            command: String::new(),
            args: String::new(),
            url: String::new(),
            entries: Vec::new(),
            secrets: secrets
                .iter()
                .map(|(field, value)| McpSecretEntry {
                    field: (*field).to_owned(),
                    value: (*value).to_owned(),
                })
                .collect(),
            oauth: false,
            repository_id: None,
        }
    }

    fn custom_form(kind: McpTransportKind) -> McpConnectForm {
        McpConnectForm {
            preset_key: None,
            name: "tools".to_owned(),
            kind,
            ..preset_form("x", &[])
        }
    }

    impl Rig {
        /// Online and opened, with two repositories and the daemon's built-in server.
        fn new() -> Self {
            let daemon = MemoryDaemon::empty();
            let apex = daemon.add_repository("apex", None);
            let ot = daemon.add_repository("ot", None);
            let mut catalog = Catalog::default();
            catalog.update(crate::catalog::Event::Loaded {
                projects: Vec::new(),
                repositories: vec![repository(apex, "apex"), repository(ot, "ot")],
            });
            let mut model = McpSettings::new();
            model.set_online(true);
            model.set_catalog(&catalog);
            let mut rig = Self {
                daemon,
                model,
                asked: Vec::new(),
                apex,
                ot,
            };
            rig.event(Event::Opened);
            rig.asked.clear();
            rig
        }

        fn event(&mut self, event: Event) {
            let effects = self.model.update(event);
            self.run(effects);
        }

        fn input(&mut self, input: McpInput) {
            self.event(Event::Input(input));
        }

        /// Add a preset on the daemon, as another client would, and read the list again.
        fn add_on_daemon(&mut self, key: &str) -> McpInstanceId {
            let state = self
                .daemon
                .mcp_add_now(NewMcpInstance {
                    preset_key: Some(key.to_owned()),
                    ..NewMcpInstance::default()
                })
                .expect("the preset is in the catalog");
            self.event(Event::Changed);
            // Setup, not what the model asked for.
            self.asked.clear();
            state.instance.id
        }

        fn run(&mut self, effects: Vec<Effect>) {
            let mut queue = VecDeque::from(effects);
            while let Some(effect) = queue.pop_front() {
                if effect == Effect::Persist {
                    continue;
                }
                self.asked.push(effect.clone());
                let event = match effect {
                    Effect::LoadMcpServers => Event::Loaded {
                        instances: self.daemon.mcp_list_now(),
                        catalog: self.daemon.mcp_catalog_now(),
                    },
                    Effect::LoadSkills => Event::SkillsLoaded {
                        skills: self.daemon.skills_now(),
                    },
                    Effect::SetSkillHidden {
                        name,
                        scope,
                        hidden,
                    } => match self.daemon.skills_set_hidden_now(name, scope, hidden) {
                        Ok(skills) => Event::SkillsLoaded { skills },
                        Err(failure) => Event::SkillsWriteFailed { failure },
                    },
                    Effect::SetMcpRepositoryTransport {
                        instance,
                        repository,
                        transport,
                    } => match self.daemon.mcp_set_repository_transport_now(
                        instance.into(),
                        repository,
                        transport,
                    ) {
                        Ok(state) => Event::Written { state },
                        Err(failure) => Event::WriteFailed { failure },
                    },
                    Effect::SetMcpEnabled {
                        instance,
                        scope,
                        enabled,
                    } => match self
                        .daemon
                        .mcp_set_enabled_now(instance.into(), scope, enabled)
                    {
                        Ok(state) => Event::Written { state },
                        Err(failure) => Event::WriteFailed { failure },
                    },
                    Effect::UpdateMcpServer { instance, patch } => {
                        match self.daemon.mcp_update_now(instance.into(), patch) {
                            Ok(state) => Event::Written { state },
                            Err(failure) => Event::WriteFailed { failure },
                        }
                    }
                    Effect::RemoveMcpServer { instance } => {
                        match self.daemon.mcp_remove_now(instance.into()) {
                            Ok(()) => Event::Removed {
                                instance_id: instance,
                            },
                            Err(failure) => Event::WriteFailed { failure },
                        }
                    }
                    Effect::SaveMcpSecret {
                        instance,
                        field,
                        value,
                    } => match self.daemon.mcp_set_secret_now(
                        instance.into(),
                        field.clone(),
                        value.expose(),
                    ) {
                        Ok(saved) => Event::SecretSaved {
                            instance_id: instance,
                            saved,
                        },
                        Err(failure) => Event::SecretFailed {
                            instance_id: instance,
                            field,
                            failure,
                        },
                    },
                    Effect::AddMcpServer { new, secrets } => match self.daemon.mcp_add_now(new) {
                        Ok(state) => {
                            let id = state.instance.id;
                            let mut saved = Vec::new();
                            let mut failures = Vec::new();
                            for (field, value) in secrets {
                                match self.daemon.mcp_set_secret_now(
                                    id.into(),
                                    field.clone(),
                                    value.expose(),
                                ) {
                                    Ok(done) => saved.push(done),
                                    Err(failure) => failures.push(McpSecretFailure {
                                        field,
                                        message: failure.message,
                                    }),
                                }
                            }
                            Event::Added {
                                state,
                                saved,
                                failures,
                            }
                        }
                        Err(failure) => Event::AddFailed { failure },
                    },
                    Effect::StartMcpSignIn { instance } => {
                        match self.daemon.mcp_oauth_start_now(instance.into()) {
                            Ok(started) => Event::SignInStarted {
                                instance_id: instance,
                                started,
                            },
                            Err(failure) => Event::SignInFailed {
                                instance_id: instance,
                                failure,
                            },
                        }
                    }
                    Effect::SignOutMcp { instance } => {
                        match self.daemon.mcp_oauth_sign_out_now(instance.into()) {
                            Ok(state) => Event::Written { state },
                            Err(failure) => Event::WriteFailed { failure },
                        }
                    }
                    Effect::SaveMcpOAuthClient {
                        instance,
                        client_id,
                        client_secret,
                    } => match self.daemon.mcp_oauth_client_now(
                        instance.into(),
                        client_id,
                        client_secret.as_ref().map(SecretText::expose),
                    ) {
                        Ok(state) => Event::Written { state },
                        Err(failure) => Event::WriteFailed { failure },
                    },
                    Effect::FindMcpDuplicates => Event::Merge(McpMergeEvent::Found {
                        found: ot_client::McpDuplicates::default(),
                    }),
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.model.update(event));
            }
        }

        fn take_asked(&mut self) -> Vec<Effect> {
            std::mem::take(&mut self.asked)
        }

        fn view(&self) -> McpSettingsView {
            self.model.view()
        }

        fn server(&self, name: &str) -> McpServerRowView {
            self.view()
                .servers
                .into_iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("no server {name}"))
        }
    }

    #[test]
    fn opening_reads_the_servers_and_the_built_in_one_comes_first_with_a_toggle_only() {
        let mut rig = Rig::new();
        rig.add_on_daemon("github");
        rig.add_on_daemon("linear");
        let view = rig.view();
        assert!(view.loaded);
        assert_eq!(
            view.servers
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["openthrottle", "github", "linear"]
        );
        let builtin = &view.servers[0];
        assert!(builtin.builtin);
        assert_eq!(builtin.kind_label, "Built-in");
        assert!(builtin.enabled && builtin.can_toggle);
        // Its panel has a toggle and no way to remove it.
        rig.input(McpInput::OpenManage {
            instance_id: builtin.id.clone(),
        });
        let manage = rig.view().manage.expect("the panel is open");
        assert!(manage.secrets.is_empty());
        assert!(!manage.can_remove);
        assert!(manage.remove_disabled_reason.is_some());
        // The catalog lists the presets by name and ends with "Custom server".
        let presets = rig.view().presets;
        assert_eq!(presets.last().map(|p| p.key.clone()), Some(None));
        assert!(presets.iter().any(|p| p.key.as_deref() == Some("github")));
    }

    #[test]
    fn enabling_and_disabling_a_server_globally_asks_the_daemon_and_shows_its_answer() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        assert!(!rig.server("linear").enabled);
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        assert_eq!(
            rig.take_asked(),
            [Effect::SetMcpEnabled {
                instance: id,
                scope: McpScope::Global,
                enabled: Some(true),
            }]
        );
        assert!(rig.server("linear").enabled);
        assert_eq!(rig.server("linear").status_label, "On");
        // Already on: nothing to ask.
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: false,
        });
        assert!(!rig.server("linear").enabled);
        // The built-in server can be turned off too.
        let builtin = rig.server("openthrottle");
        rig.input(McpInput::SetGlobal {
            instance_id: builtin.id,
            enabled: false,
        });
        assert!(!rig.server("openthrottle").enabled);
    }

    #[test]
    fn a_repository_override_is_set_and_cleared_and_inherit_names_the_global_state() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        rig.take_asked();
        rig.input(McpInput::OpenManage {
            instance_id: id.to_string(),
        });
        let rows = rig.view().manage.expect("open").overrides;
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["apex", "ot"]
        );
        let apex = &rows[0];
        assert_eq!(
            apex.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["Inherit (On)", "On", "Off"]
        );
        assert!(apex.options[0].selected && apex.effective_on);
        assert_eq!(apex.source_label, "Follows the global setting");

        // Off for apex, while on everywhere else.
        rig.input(McpInput::SetRepository {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            enabled: Some(false),
        });
        assert_eq!(
            rig.take_asked(),
            [Effect::SetMcpEnabled {
                instance: id,
                scope: McpScope::Repository(rig.apex),
                enabled: Some(false),
            }]
        );
        let rows = rig.view().manage.expect("open").overrides;
        assert!(rows[0].options[2].selected && !rows[0].effective_on);
        assert_eq!(rows[0].source_label, "Set for this repository");
        assert!(rows[1].effective_on, "ot still follows the global setting");
        assert_eq!(
            rig.server("linear").overrides_label.as_deref(),
            Some("Off in 1 repository")
        );

        // The repository's own screen shows the same, and sends the same input.
        let block = rig.model.repository_view(rig.apex);
        let linear = block.rows.iter().find(|r| r.name == "linear").expect("row");
        assert!(!linear.effective_on);
        assert_eq!(linear.detail.as_deref(), Some("Linear"));
        // Three choices: Inherit names what it would give (the global On), then On and Off; the
        // summary counts what is on and off here, and what the repository sets itself.
        assert!(linear.inherited_on);
        assert_eq!(
            linear
                .options
                .iter()
                .map(|o| (o.label.as_str(), o.enabled, o.selected))
                .collect::<Vec<_>>(),
            [
                ("Inherit (On)", None, false),
                ("On", Some(true), false),
                ("Off", Some(false), true),
            ]
        );
        assert_eq!(block.overridden_count, 1);
        assert_eq!(block.off_count, 1);
        assert_eq!(block.on_count, block.rows.len() as u32 - 1);
        assert_eq!(block.summary, format!("{} on \u{b7} 1 off", block.on_count));

        // Setting what it already is asks nothing; Inherit clears the override.
        rig.input(McpInput::SetRepository {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            enabled: Some(false),
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SetRepository {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            enabled: None,
        });
        assert_eq!(
            rig.take_asked(),
            [Effect::SetMcpEnabled {
                instance: id,
                scope: McpScope::Repository(rig.apex),
                enabled: None,
            }]
        );
        assert!(rig.view().manage.expect("open").overrides[0].options[0].selected);
        assert_eq!(rig.server("linear").overrides_label, None);
    }

    #[test]
    fn the_servers_summary_leaves_out_a_zero_part() {
        assert_eq!(servers_summary(4, 1), "4 on \u{b7} 1 off");
        assert_eq!(servers_summary(2, 0), "2 on");
        assert_eq!(servers_summary(0, 3), "3 off");
        assert_eq!(servers_summary(0, 0), "");
    }

    #[test]
    fn an_override_can_turn_a_server_on_that_is_off_everywhere() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("postgres");
        rig.input(McpInput::SetRepository {
            instance_id: id.to_string(),
            repository_id: rig.ot.to_string(),
            enabled: Some(true),
        });
        let block = rig.model.repository_view(rig.ot);
        let postgres = block
            .rows
            .iter()
            .find(|r| r.name == "postgres")
            .expect("row");
        assert!(postgres.effective_on);
        assert_eq!(postgres.options[0].label, "Inherit (Off)");
        assert!(!rig.server("postgres").enabled);
        assert_eq!(
            rig.server("postgres").overrides_label.as_deref(),
            Some("On in 1 repository")
        );
    }

    #[test]
    fn removing_asks_first_and_never_removes_the_built_in_server() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        let builtin = rig.server("openthrottle").id;
        // Confirming without being asked does nothing.
        rig.input(McpInput::RemoveConfirmed {
            instance_id: id.to_string(),
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::OpenManage {
            instance_id: id.to_string(),
        });
        rig.input(McpInput::RemoveAsked {
            instance_id: id.to_string(),
        });
        let prompt = rig.view().manage.expect("open").remove_prompt;
        assert_eq!(
            prompt.as_deref(),
            Some("Remove linear? Its saved secrets are deleted too.")
        );
        // Cancelling puts the question away.
        rig.input(McpInput::RemoveCancelled);
        assert_eq!(rig.view().manage.expect("open").remove_prompt, None);
        rig.input(McpInput::RemoveAsked {
            instance_id: id.to_string(),
        });
        rig.input(McpInput::RemoveConfirmed {
            instance_id: id.to_string(),
        });
        assert_eq!(rig.take_asked(), [Effect::RemoveMcpServer { instance: id }]);
        let view = rig.view();
        assert!(view.servers.iter().all(|s| s.name != "linear"));
        assert!(view.manage.is_none(), "the panel closes with its server");
        assert_eq!(view.notice.as_deref(), Some("Removed linear."));
        assert!(
            rig.daemon
                .mcp_list_now()
                .iter()
                .all(|s| s.instance.name.as_str() != "linear")
        );

        // The built-in server is never asked about, so never removed.
        rig.input(McpInput::RemoveAsked {
            instance_id: builtin.clone(),
        });
        rig.input(McpInput::RemoveConfirmed {
            instance_id: builtin,
        });
        assert!(rig.take_asked().is_empty());
        assert!(rig.server("openthrottle").builtin);
    }

    #[test]
    fn adding_a_preset_saves_the_typed_secret_and_only_its_hint_comes_back() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect {
            preset_key: Some("github".to_owned()),
        });
        let connect = rig.view().connect.expect("the form is open");
        assert_eq!(connect.title, "Add GitHub");
        assert_eq!(connect.default_name, "github");
        assert_eq!(connect.transport.as_deref(), Some("api.githubcopilot.com"));
        assert_eq!(connect.secret_fields.len(), 1);
        let field = connect.secret_fields[0].field.clone();
        assert_eq!(field, "header:Authorization");
        assert!(
            connect.secret_fields[0]
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Bearer "))
        );

        let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123a3F9";
        rig.input(McpInput::Connect {
            form: preset_form("github", &[(&field, secret)]),
        });
        let asked = rig.take_asked();
        assert_eq!(asked.len(), 1);
        assert!(matches!(&asked[0], Effect::AddMcpServer { new, secrets }
            if new.name.as_ref().map(McpName::as_str) == Some("github") && secrets.len() == 1));
        assert!(
            !format!("{asked:?}").contains("abcdefghijkl"),
            "an effect's Debug hides the secret"
        );
        let view = rig.view();
        assert!(view.connect.is_none(), "the form closes");
        assert_eq!(view.notice.as_deref(), Some("Added github."));
        let row = rig.server("github");
        assert!(row.enabled);
        assert_eq!(row.needs_secret, None);
        let manage_id = row.id;
        rig.input(McpInput::OpenManage {
            instance_id: manage_id,
        });
        let secrets = rig.view().manage.expect("open").secrets;
        assert_eq!(secrets.len(), 1);
        assert!(secrets[0].saved);
        assert_eq!(secrets[0].status, "ghp_…a3F9");
        assert!(!format!("{:?}", rig.view()).contains("abcdefghijkl"));
    }

    #[test]
    fn a_server_without_a_saved_secret_says_so_and_a_missing_runtime_is_a_badge() {
        let mut rig = Rig::new();
        rig.daemon.set_missing_runtimes(vec![McpRuntime::Uv]);
        rig.add_on_daemon("linear");
        rig.add_on_daemon("postgres");
        assert_eq!(
            rig.server("linear").needs_secret.as_deref(),
            Some("Needs a secret")
        );
        assert_eq!(rig.server("openthrottle").needs_secret, None);
        let postgres = rig.server("postgres");
        assert_eq!(
            postgres.badges,
            [McpBadgeView {
                label: "needs uv".to_owned(),
                tone: Tone::Warning
            }]
        );
        assert_eq!(
            postgres.transport,
            "uvx postgres-mcp@0.3.0 --access-mode=restricted"
        );
        assert!(rig.server("linear").badges.is_empty());
        let catalog = rig.view().presets;
        let preset = catalog
            .iter()
            .find(|p| p.key.as_deref() == Some("postgres"))
            .expect("postgres");
        assert_eq!(preset.badges[0].label, "needs uv");
        assert_eq!(preset.auth_labels, ["Secret in the environment"]);
    }

    #[test]
    fn a_name_that_is_not_a_slug_or_is_taken_is_refused_before_asking_the_daemon() {
        let mut rig = Rig::new();
        rig.add_on_daemon("linear");
        rig.input(McpInput::OpenConnect {
            preset_key: Some("github".to_owned()),
        });
        for (name, expect) in [("My GitHub", "Use 1–48"), ("linear", "That name is taken.")] {
            let mut form = preset_form("github", &[]);
            form.name = name.to_owned();
            rig.input(McpInput::Connect { form });
            assert!(rig.take_asked().is_empty(), "{name} is refused client-side");
            let error = rig.view().connect.expect("open").error.expect("an error");
            assert!(error.starts_with(expect), "{error}");
        }
        // The inline check a UI runs while typing says the same.
        let taken = rig.view().connect.expect("open").taken_names;
        assert_eq!(name_problem("", &taken).as_deref(), Some("Give it a name."));
        assert_eq!(name_problem("ok-name", &taken), None);
        assert!(name_problem("-bad", &taken).is_some());
        assert!(name_problem("linear", &taken).is_some());
        // A name the daemon would refuse after all (added elsewhere meanwhile) shows its reason.
        let mut form = preset_form("github", &[]);
        form.name = "gh".to_owned();
        rig.daemon
            .mcp_add_now(NewMcpInstance {
                name: McpName::from_str("gh").ok(),
                preset_key: Some("github".to_owned()),
                ..NewMcpInstance::default()
            })
            .expect("added");
        rig.input(McpInput::Connect { form });
        assert!(rig.view().connect.expect("still open").error.is_some());
    }

    #[test]
    fn a_custom_http_server_keeps_a_secret_header_out_of_its_config_and_saves_it_aside() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect { preset_key: None });
        assert_eq!(
            rig.view().connect.expect("open").title,
            "Add a custom server"
        );
        let mut form = custom_form(McpTransportKind::Http);
        form.url = "https://tools.example.com/mcp".to_owned();
        form.entries = vec![
            McpEntryForm {
                key: "X-Team".to_owned(),
                value: "platform".to_owned(),
                secret: false,
            },
            McpEntryForm {
                key: "Authorization".to_owned(),
                value: "Bearer sk-live-0123456789abcdef".to_owned(),
                secret: true,
            },
        ];
        rig.input(McpInput::Connect { form });
        let asked = rig.take_asked();
        assert!(!format!("{asked:?}").contains("sk-live"));
        let row = rig.server("tools");
        assert_eq!(row.kind_label, "Custom");
        assert_eq!(row.transport, "tools.example.com");
        assert_eq!(row.needs_secret, None, "the secret was saved with it");
        let stored = rig
            .daemon
            .mcp_list_now()
            .into_iter()
            .find(|s| s.instance.name.as_str() == "tools")
            .expect("stored");
        let McpTransport::Http { headers, .. } = &stored.instance.transport else {
            panic!("http");
        };
        assert_eq!(headers["X-Team"], McpValue::plain("platform"));
        assert!(matches!(
            &headers["Authorization"],
            McpValue::Secret { hint: Some(_), .. }
        ));
    }

    #[test]
    fn a_custom_server_is_checked_before_asking() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect { preset_key: None });
        // No command.
        rig.input(McpInput::Connect {
            form: custom_form(McpTransportKind::Stdio),
        });
        assert!(rig.take_asked().is_empty());
        assert!(
            rig.view()
                .connect
                .expect("open")
                .error
                .expect("error")
                .contains("command")
        );
        // A bad URL.
        let mut form = custom_form(McpTransportKind::Http);
        form.url = "ftp://nope".to_owned();
        rig.input(McpInput::Connect { form });
        assert!(rig.take_asked().is_empty());
        // A bad env name.
        let mut form = custom_form(McpTransportKind::Stdio);
        form.command = "node".to_owned();
        form.args = "server.js --stdio".to_owned();
        form.entries = vec![McpEntryForm {
            key: "not valid".to_owned(),
            value: "1".to_owned(),
            secret: false,
        }];
        rig.input(McpInput::Connect { form: form.clone() });
        assert!(rig.take_asked().is_empty());
        form.entries[0].key = "API_URL".to_owned();
        rig.input(McpInput::Connect { form });
        assert_eq!(rig.take_asked().len(), 1);
        assert_eq!(rig.server("tools").transport, "node server.js --stdio");
    }

    #[test]
    fn a_secret_is_saved_by_itself_and_an_empty_one_is_not_sent() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        let secret = |value: &str| McpSecretEntry {
            field: "header:Authorization".to_owned(),
            value: value.to_owned(),
        };
        rig.input(McpInput::OpenManage {
            instance_id: id.to_string(),
        });
        rig.input(McpInput::SaveSecret {
            instance_id: id.to_string(),
            secret: secret("   "),
        });
        assert!(rig.take_asked().is_empty());
        let row = &rig.view().manage.expect("open").secrets[0];
        assert_eq!(row.status, "Not set");
        assert_eq!(row.error.as_deref(), Some("Type the value to save."));
        // A field the instance does not have is ignored.
        rig.input(McpInput::SaveSecret {
            instance_id: id.to_string(),
            secret: McpSecretEntry {
                field: "env:NOPE".to_owned(),
                value: "x".to_owned(),
            },
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SaveSecret {
            instance_id: id.to_string(),
            secret: secret("  lin_api_0123456789abcdefXYZ1\n"),
        });
        let asked = rig.take_asked();
        assert_eq!(asked.len(), 1);
        assert!(!format!("{asked:?}").contains("lin_api"));
        let row = &rig.view().manage.expect("open").secrets[0];
        assert!(row.saved && row.error.is_none());
        assert_eq!(row.status, "lin_…XYZ1");
        assert_eq!(rig.server("linear").needs_secret, None);
    }

    #[test]
    fn allowed_tools_are_all_or_a_checked_list() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        rig.input(McpInput::OpenManage {
            instance_id: id.to_string(),
        });
        let tools = rig.view().manage.expect("open").tools;
        assert!(tools.all);
        assert_eq!(tools.summary, "All tools");
        // Saving "all" again changes nothing.
        rig.input(McpInput::SaveAllowedTools {
            instance_id: id.to_string(),
            tools: String::new(),
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SaveAllowedTools {
            instance_id: id.to_string(),
            tools: "search_issues, mcp__linear__get_issue\nsearch_issues".to_owned(),
        });
        assert_eq!(rig.take_asked().len(), 1);
        let tools = rig.view().manage.expect("open").tools;
        assert!(!tools.all);
        assert_eq!(tools.summary, "2 tools");
        assert_eq!(tools.text, "search_issues\nget_issue");
        // A bad name is shown, not sent.
        rig.input(McpInput::SaveAllowedTools {
            instance_id: id.to_string(),
            tools: "bad!name".to_owned(),
        });
        assert!(rig.take_asked().is_empty());
        assert!(rig.view().manage.expect("open").tools.error.is_some());
        rig.input(McpInput::SaveAllowedTools {
            instance_id: id.to_string(),
            tools: "*".to_owned(),
        });
        assert!(rig.view().manage.expect("open").tools.all);
    }

    #[test]
    fn a_refused_write_shows_the_daemons_reason_and_reads_the_list_again() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        rig.input(McpInput::OpenManage {
            instance_id: id.to_string(),
        });
        // Removed elsewhere meanwhile: the write is refused as not found.
        rig.daemon.mcp_remove_now(id.into()).expect("removed");
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        let asked = rig.take_asked();
        assert!(asked.contains(&Effect::LoadMcpServers), "{asked:?}");
        let view = rig.view();
        assert!(view.servers.iter().all(|s| s.name != "linear"));
        assert!(view.manage.is_none());
        // The error was the open panel's; with it gone the page itself stays clean.
        let again = rig.model.update(Event::WriteFailed {
            failure: ClientFailure::new(FailureKind::Invalid, "the name is taken"),
        });
        assert_eq!(again, [Effect::LoadMcpServers, Effect::LoadSkills]);
        assert_eq!(rig.view().error.as_deref(), Some("the name is taken"));
    }

    #[test]
    fn nothing_can_be_changed_offline_or_from_a_phone() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        rig.model.set_read_only(Some("phone".to_owned()));
        let view = rig.view();
        assert!(!view.can_change);
        assert_eq!(view.disabled_reason.as_deref(), Some(READ_ONLY_REASON));
        assert!(view.servers.iter().all(|s| !s.can_toggle));
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        rig.input(McpInput::OpenConnect { preset_key: None });
        assert!(rig.take_asked().is_empty());
        assert!(rig.view().connect.is_none());
        rig.model.set_read_only(None);
        rig.model.set_online(false);
        let view = rig.view();
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(view.stale && view.loaded, "the last list stays on screen");
        rig.input(McpInput::SetGlobal {
            instance_id: id.to_string(),
            enabled: true,
        });
        assert!(rig.take_asked().is_empty());
        assert_eq!(
            rig.model
                .repository_view(rig.apex)
                .disabled_reason
                .as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn an_oauth_server_is_added_without_a_secret_and_signed_in_from_manage() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect {
            preset_key: Some("linear".to_owned()),
        });
        let connect = rig.view().connect.expect("the form is open");
        assert!(connect.oauth_offered && connect.oauth_default && !connect.oauth_only);
        rig.input(McpInput::Connect {
            form: McpConnectForm {
                oauth: true,
                ..preset_form("linear", &[("header:Authorization", "lin_api_ignored")])
            },
        });
        let asked = rig.take_asked();
        assert!(
            matches!(&asked[0], Effect::AddMcpServer { new, secrets }
                if new.oauth && secrets.is_empty()),
            "{asked:?}"
        );
        let row = rig.server("linear");
        assert_eq!(row.needs_secret, None, "no static secret to save");
        assert_eq!(
            row.sign_in.map(|b| b.label).as_deref(),
            Some("Not signed in")
        );
        let manage = rig.view().manage.expect("adding opens the panel");
        let oauth = manage.oauth.expect("a sign-in block");
        assert_eq!(oauth.sign_in_label, "Sign in");
        assert!(oauth.can_sign_in && !oauth.can_sign_out && !oauth.needs_own_client);
        assert!(manage.secrets.is_empty());

        // Sign in: the daemon answers with the URL, which the view hands over once.
        rig.input(McpInput::SignIn {
            instance_id: manage.instance_id.clone(),
        });
        assert!(matches!(
            rig.take_asked()[..],
            [Effect::StartMcpSignIn { .. }]
        ));
        let view = rig.view();
        let open = view.open_url.expect("a URL to open");
        assert_eq!(open.id, 1);
        assert!(open.url.starts_with("https://example.com/oauth/authorize"));
        let waiting = view.manage.and_then(|m| m.oauth).expect("oauth");
        assert_eq!(waiting.status_label, "Waiting for the browser…");
        assert_eq!(waiting.waiting_url.as_deref(), Some(open.url.as_str()));

        // The daemon's change event shows it connected.
        rig.event(Event::Changed);
        let connected = rig.view().manage.and_then(|m| m.oauth).expect("oauth");
        assert_eq!(connected.status_label, "Connected");
        assert_eq!(connected.sign_in_label, "Reconnect");
        assert!(connected.waiting_url.is_none() && connected.can_sign_out);
        assert_eq!(
            rig.server("linear").sign_in.map(|b| b.tone),
            Some(Tone::Success)
        );
        rig.input(McpInput::SignOut {
            instance_id: manage.instance_id,
        });
        assert_eq!(
            rig.server("linear").sign_in.map(|b| b.label).as_deref(),
            Some("Not signed in")
        );
    }

    #[test]
    fn a_server_without_registration_takes_the_users_own_client_first() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect {
            preset_key: Some("slack".to_owned()),
        });
        let connect = rig.view().connect.expect("the form is open");
        assert!(connect.oauth_only && connect.secret_fields.is_empty());
        assert!(
            connect
                .oauth_note
                .is_some_and(|n| n.contains(OAUTH_REDIRECT_URL))
        );
        rig.input(McpInput::Connect {
            form: preset_form("slack", &[]),
        });
        let id = rig.view().manage.expect("panel").instance_id;
        let oauth = rig.view().manage.and_then(|m| m.oauth).expect("oauth");
        assert!(oauth.needs_own_client && !oauth.can_sign_in);
        assert!(oauth.sign_in_disabled_reason.is_some());
        assert_eq!(
            rig.server("slack").sign_in.map(|b| b.label).as_deref(),
            Some("Needs a client")
        );
        rig.take_asked();
        rig.input(McpInput::SignIn {
            instance_id: id.clone(),
        });
        assert!(rig.take_asked().is_empty(), "no client, no sign-in");

        // A secret without an id is refused before asking; the secret never prints.
        let entry = McpOAuthClientEntry {
            client_id: String::new(),
            client_secret: "xoxs-secret-value".to_owned(),
        };
        assert!(!format!("{entry:?}").contains("xoxs"));
        rig.input(McpInput::SaveOAuthClient {
            instance_id: id.clone(),
            client: entry,
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SaveOAuthClient {
            instance_id: id.clone(),
            client: McpOAuthClientEntry {
                client_id: " 123.456 ".to_owned(),
                client_secret: "xoxs-secret-value-0123".to_owned(),
            },
        });
        let asked = rig.take_asked();
        assert!(
            matches!(&asked[0], Effect::SaveMcpOAuthClient { client_id: Some(c), client_secret: Some(_), .. } if c == "123.456"),
            "{asked:?}"
        );
        assert!(!format!("{asked:?}").contains("xoxs"));
        let oauth = rig.view().manage.and_then(|m| m.oauth).expect("oauth");
        assert_eq!(oauth.client_id, "123.456");
        assert_eq!(oauth.client_secret_hint.as_deref(), Some("xoxs…0123"));
        assert!(oauth.can_sign_in);
    }

    #[test]
    fn a_phone_cannot_start_a_sign_in() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect {
            preset_key: Some("notion".to_owned()),
        });
        rig.input(McpInput::Connect {
            form: McpConnectForm {
                oauth: true,
                ..preset_form("notion", &[])
            },
        });
        let id = rig.view().manage.expect("panel").instance_id;
        rig.take_asked();
        rig.model.set_read_only(Some("phone".to_owned()));
        let oauth = rig.view().manage.and_then(|m| m.oauth).expect("oauth");
        assert!(!oauth.can_sign_in);
        assert_eq!(
            oauth.sign_in_disabled_reason.as_deref(),
            Some(READ_ONLY_REASON)
        );
        rig.input(McpInput::SignIn { instance_id: id });
        assert!(rig.take_asked().is_empty());
    }

    #[test]
    fn a_change_event_reads_the_list_again_only_once_the_section_was_opened() {
        let mut model = McpSettings::new();
        model.set_online(true);
        assert!(model.update(Event::Changed).is_empty());
        let repository = RepositoryId::new_v7();
        // A repository's screen also scans its `.mcp.json`, once at a time.
        assert_eq!(
            model.opened_for_repository(repository),
            [
                Effect::LoadMcpServers,
                Effect::LoadSkills,
                Effect::ScanMcpImport { repository }
            ]
        );
        assert_eq!(
            model.update(Event::Changed),
            [Effect::LoadMcpServers, Effect::LoadSkills]
        );
        assert_eq!(
            model.update(Event::Opened),
            [Effect::LoadMcpServers, Effect::LoadSkills]
        );
        model.set_online(false);
        assert!(model.update(Event::Changed).is_empty());
        let view = model.view();
        assert!(!view.loaded);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("Connect to the daemon to see MCP servers.")
        );
    }

    #[test]
    fn hosts_and_commands_summarise_how_a_server_is_reached() {
        assert_eq!(host_of("https://mcp.linear.app/mcp"), "mcp.linear.app");
        assert_eq!(host_of("http://127.0.0.1:3845/mcp?x=1"), "127.0.0.1:3845");
        assert_eq!(host_of("https://mcp.stripe.com"), "mcp.stripe.com");
        let overrides = |states: &[bool]| McpInstanceState {
            repository_overrides: states
                .iter()
                .map(|enabled| McpRepositoryOverride {
                    repository_id: RepositoryId::new_v7(),
                    enabled: *enabled,
                })
                .collect(),
            ..Rig::new().daemon.mcp_list_now().remove(0)
        };
        assert_eq!(overrides_label(&overrides(&[])), None);
        assert_eq!(
            overrides_label(&overrides(&[true, false, false])).as_deref(),
            Some("On in 1 repository, off in 2 repositories")
        );
    }

    #[test]
    fn a_repository_runs_a_server_at_its_own_url_and_can_go_back() {
        let mut rig = Rig::new();
        let id = rig.add_on_daemon("linear");
        rig.take_asked();
        let row = |rig: &Rig| {
            rig.model
                .repository_view(rig.apex)
                .rows
                .into_iter()
                .find(|r| r.name == "linear")
                .expect("linear's row")
        };
        let transport = row(&rig)
            .transport
            .expect("a custom server can run differently");
        assert_eq!(transport.label, "URL");
        assert!(!transport.overridden && transport.text.is_empty());
        assert!(transport.placeholder.starts_with("https://"));

        rig.input(McpInput::SetRepositoryTransport {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            text: Some("https://staging.example.com/mcp".to_owned()),
        });
        assert!(matches!(
            rig.take_asked().as_slice(),
            [Effect::SetMcpRepositoryTransport { repository, transport: Some(_), .. }]
                if *repository == rig.apex
        ));
        let transport = row(&rig).transport.expect("still there");
        assert!(transport.overridden);
        assert_eq!(transport.text, "https://staging.example.com/mcp");
        assert_eq!(transport.status_label, "Runs differently here");
        let ot = rig
            .model
            .repository_view(rig.ot)
            .rows
            .into_iter()
            .find(|r| r.name == "linear")
            .and_then(|r| r.transport)
            .expect("ot's row");
        assert!(!ot.overridden, "only apex runs it differently");

        // The same text again asks nothing; an empty one goes back.
        rig.input(McpInput::SetRepositoryTransport {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            text: Some("https://staging.example.com/mcp".to_owned()),
        });
        assert!(rig.take_asked().is_empty());
        rig.input(McpInput::SetRepositoryTransport {
            instance_id: id.to_string(),
            repository_id: rig.apex.to_string(),
            text: Some("  ".to_owned()),
        });
        assert_eq!(
            rig.take_asked(),
            [Effect::SetMcpRepositoryTransport {
                instance: id,
                repository: rig.apex,
                transport: None,
            }]
        );
        assert!(!row(&rig).transport.expect("row").overridden);
    }

    #[test]
    fn the_built_in_server_has_no_transport_box() {
        let rig = Rig::new();
        let view = rig.model.repository_view(rig.apex);
        let builtin = view.rows.first().expect("the built-in server");
        assert!(builtin.transport.is_none());
    }

    #[test]
    fn a_server_can_be_added_for_one_repository_only() {
        let mut rig = Rig::new();
        rig.input(McpInput::OpenConnect { preset_key: None });
        let connect = rig.view().connect.expect("the form is open");
        assert_eq!(
            connect
                .scope_options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["All repositories", "Only apex", "Only ot"]
        );
        assert!(
            connect
                .reference_hint
                .as_deref()
                .is_some_and(|hint| hint.contains("${NAME:-default}"))
        );
        rig.input(McpInput::Connect {
            form: McpConnectForm {
                kind: McpTransportKind::Stdio,
                command: "uvx".to_owned(),
                args: "tools-mcp".to_owned(),
                repository_id: Some(rig.apex.to_string()),
                ..custom_form(McpTransportKind::Stdio)
            },
        });
        let asked = rig.take_asked();
        let Some(Effect::AddMcpServer { new, .. }) = asked.first() else {
            panic!("expected an add, got {asked:?}");
        };
        assert!(!new.enable_globally);
        assert_eq!(new.enable_for_repository, Some(rig.apex));
        let rows = rig.model.repository_view(rig.apex).rows;
        assert!(rows.iter().any(|r| r.name == "tools" && r.effective_on));
        let rows = rig.model.repository_view(rig.ot).rows;
        assert!(rows.iter().any(|r| r.name == "tools" && !r.effective_on));
    }

    #[test]
    fn the_repository_card_carries_the_add_by_url_words_and_names_each_control() {
        let mut rig = Rig::new();
        rig.add_on_daemon("linear");
        let block = rig.model.repository_view(rig.apex);
        let add = &block.add_by_url;
        assert_eq!(add.label, "Add a server by URL");
        assert_eq!(
            (add.name_label.as_str(), add.name_placeholder.as_str()),
            ("Server name", "Name, such as linear")
        );
        assert_eq!(add.url_label, "Server URL");
        assert_eq!(add.submit_label, "Add server");
        assert_eq!(
            (add.expanded_label.as_str(), add.collapsed_label.as_str()),
            ("Expanded", "Collapsed")
        );
        let linear = block.rows.iter().find(|r| r.name == "linear").expect("row");
        assert_eq!(linear.group_label, "linear in this repository");
    }

    #[test]
    fn skills_are_hidden_in_settings_and_shown_again_for_one_repository() {
        let mut rig = Rig::new();
        let skills = rig.view().skills;
        assert_eq!(skills.empty_message.as_deref(), Some("No skill is hidden."));

        rig.input(McpInput::Skills(SkillsInput::Hide {
            name: "Not A Skill".to_owned(),
        }));
        assert!(rig.take_asked().is_empty());
        assert!(rig.view().skills.error.is_some());

        rig.input(McpInput::Skills(SkillsInput::Hide {
            name: "deploy".to_owned(),
        }));
        assert!(matches!(
            rig.take_asked().as_slice(),
            [Effect::SetSkillHidden {
                scope: SkillScope::Global,
                hidden: Some(true),
                ..
            }]
        ));
        let skills = rig.view().skills;
        assert_eq!(skills.rows.len(), 1);
        assert_eq!(skills.rows[0].name, "deploy");
        assert!(skills.error.is_none());

        // apex shows it again; ot follows Settings.
        let row = rig.model.repository_view(rig.apex).skills.rows;
        assert!(row[0].hidden && row[0].options[0].selected);
        assert_eq!(row[0].options[0].label, "Follow Settings (hidden)");
        rig.input(McpInput::Skills(SkillsInput::SetRepository {
            name: "deploy".to_owned(),
            repository_id: rig.apex.to_string(),
            hidden: Some(false),
        }));
        rig.take_asked();
        let row = rig.model.repository_view(rig.apex).skills.rows;
        assert!(!row[0].hidden);
        assert_eq!(row[0].source_label, "Set for this repository");
        assert!(rig.model.repository_view(rig.ot).skills.rows[0].hidden);
        assert_eq!(
            rig.view().skills.rows[0].detail.as_deref(),
            Some("Shown in apex")
        );

        // Showing it in Settings leaves apex's own choice.
        rig.input(McpInput::Skills(SkillsInput::Show {
            name: "deploy".to_owned(),
        }));
        rig.take_asked();
        assert!(rig.view().skills.rows.is_empty());
        let row = rig.model.repository_view(rig.apex).skills.rows;
        assert_eq!(row.len(), 1, "apex still says shown");
        assert!(rig.model.repository_view(rig.ot).skills.rows.is_empty());
    }

    #[test]
    fn a_command_line_splits_on_quotes_and_backslashes() {
        let words =
            split_words(r#"  "/Applications/My App/server" --name 'a b' it\'s "say \"hi\"" '' "#);
        assert_eq!(
            words,
            Ok(vec![
                "/Applications/My App/server".to_owned(),
                "--name".to_owned(),
                "a b".to_owned(),
                "it's".to_owned(),
                r#"say "hi""#.to_owned(),
                String::new(),
            ])
        );
        assert_eq!(
            split_words("npx 'open"),
            Err("Close the single quote.".to_owned())
        );
        assert_eq!(
            split_words(r#"npx "open"#),
            Err("Close the double quote.".to_owned())
        );
        assert!(split_words("npx \\").is_err());
        assert_eq!(split_words("   "), Ok(Vec::new()));
    }

    #[test]
    fn a_command_line_round_trips_through_its_text() {
        let global = McpTransport::Stdio {
            command: "npx".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        let transport = McpTransport::Stdio {
            command: "/Users/me/My Tools/server".to_owned(),
            args: vec![
                "--flag=1".to_owned(),
                "it's here".to_owned(),
                String::new(),
                r#"a\b"c"#.to_owned(),
            ],
            env: BTreeMap::new(),
        };
        let text = transport_text(&transport);
        assert_eq!(
            text,
            r#"'/Users/me/My Tools/server' --flag=1 'it'\''s here' '' 'a\b"c'"#
        );
        assert_eq!(override_transport(&global, &text), Ok(transport));
        assert_eq!(
            override_transport(&global, "  "),
            Err("Type the command to run.".to_owned())
        );
    }
}
