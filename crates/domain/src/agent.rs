//! What the daemon knows about each installed agent CLI: is it there, is it logged in, and which
//! account would a run bill. Bring your own subscription: nothing here ever holds a credential, only
//! the non-secret identity a CLI reports about itself.

use serde::{Deserialize, Serialize};

use crate::{AgentAccountId, UnixMillis};

/// What a run of an agent CLI would be billed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// A login to a paid plan (Claude Max, ChatGPT, a Google account).
    Subscription,
    /// An API key in the environment. Its presence decides this; it beats a login.
    ApiKey,
    Unknown,
}

impl CredentialKind {
    /// The stored and wire form (`subscription`, `api_key`, `unknown`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::ApiKey => "api_key",
            Self::Unknown => "unknown",
        }
    }
}

/// The `external_account_id` of an API-key account: a key has no identity OT may read.
pub const API_KEY_ACCOUNT_ID: &str = "api_key";

/// One account a run bills, shaped as an `agent_accounts` row: unique on
/// (`provider`, `external_account_id`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountIdentity {
    /// The driver id (`claude`, `codex`, `antigravity`, `cursor`, `grok`, `opencode`, `copilot`, `pi`,
    /// `goose`, `cline`, `hermes`).
    pub provider: String,
    /// Stable per account: `<orgId>:<email>` for Claude, the account id for Codex, the active
    /// email for Antigravity, [`API_KEY_ACCOUNT_ID`] for an API key.
    pub external_account_id: String,
    pub credential_kind: CredentialKind,
    pub email: Option<String>,
    pub org_id: Option<String>,
    pub org_name: Option<String>,
    /// The subscription plan (`pro`, `max`, `team`), when the CLI reports it.
    pub plan: Option<String>,
}

/// A stored account: an `agent_accounts` row. What a chat turn or a plan-run task session was
/// billed to, as the apps read it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountRecord {
    pub id: AgentAccountId,
    pub provider: String,
    pub external_account_id: String,
    pub credential_kind: CredentialKind,
    pub email: Option<String>,
    pub org_id: Option<String>,
    pub org_name: Option<String>,
    pub plan: Option<String>,
    pub first_seen_at: UnixMillis,
    pub last_seen_at: UnixMillis,
}

impl AgentAccountRecord {
    /// The account as one line for a thread or run: `Claude Max: you@org`,
    /// `Codex (ChatGPT Plus): you@org`, or `API key` for a key (which has no identity to show).
    /// The plan and the email or organisation are left out when the CLI never reported them.
    #[must_use]
    pub fn label(&self) -> String {
        if self.credential_kind == CredentialKind::ApiKey {
            return "API key".to_owned();
        }
        let product = provider_name(&self.provider);
        let plan = self
            .plan
            .as_deref()
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .map(capitalized);
        let head = match (self.provider.as_str(), plan) {
            ("claude", Some(plan)) => format!("{product} {plan}"),
            ("codex", Some(plan)) => format!("{product} (ChatGPT {plan})"),
            (_, Some(plan)) => format!("{product} ({plan})"),
            (_, None) => product,
        };
        let who = [self.email.as_deref(), self.org_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|text| !text.is_empty());
        match who {
            Some(who) => format!("{head}: {who}"),
            None => head,
        }
    }
}

fn provider_name(provider: &str) -> String {
    match provider {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "grok" => "Grok".to_owned(),
        "opencode" => "OpenCode".to_owned(),
        "copilot" => "GitHub Copilot".to_owned(),
        "pi" => "Pi".to_owned(),
        "goose" => "Goose".to_owned(),
        "cline" => "Cline".to_owned(),
        "hermes" => "Hermes".to_owned(),
        other => capitalized(other),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Why no account is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnattributedReason {
    NotLoggedIn,
    /// The probe could not run or its output was unreadable (including a CLI that is not
    /// installed).
    ProbeFailed,
    /// The driver has no way to tell.
    Unsupported,
}

/// The account a run would bill, or why it is unknown.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentAccount {
    Identified(AgentAccountIdentity),
    Unattributed { reason: UnattributedReason },
}

impl AgentAccount {
    #[must_use]
    pub const fn unattributed(reason: UnattributedReason) -> Self {
        Self::Unattributed { reason }
    }

    #[must_use]
    pub const fn identity(&self) -> Option<&AgentAccountIdentity> {
        match self {
            Self::Identified(identity) => Some(identity),
            Self::Unattributed { .. } => None,
        }
    }

    /// The login status this account implies: an identified account is logged in (or has a key),
    /// `not_logged_in` is not, and anything else is unknown.
    #[must_use]
    pub const fn login(&self) -> LoginStatus {
        match self {
            Self::Identified(_) => LoginStatus::Authenticated,
            Self::Unattributed {
                reason: UnattributedReason::NotLoggedIn,
            } => LoginStatus::Unauthenticated,
            Self::Unattributed { .. } => LoginStatus::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginStatus {
    Authenticated,
    Unauthenticated,
    Unknown,
}

/// One registered agent driver, as `agents.list` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    /// The driver id, such as `codex`.
    pub id: String,
    /// What to show, such as `Codex`.
    pub name: String,
    pub installed: bool,
    /// Where the CLI was found.
    pub path: Option<String>,
    /// The first line of its `--version`.
    pub version: Option<String>,
    pub login: LoginStatus,
    pub account: AgentAccount,
    /// The variable that names the executable to run instead (`OT_CODEX_BIN`), for a fix line.
    pub override_env: Option<String>,
    /// How to install the CLI: the vendor's page and the commands. Declared by the driver, so an
    /// older daemon (or a driver with nothing to say) leaves it `None`.
    #[serde(default)]
    pub install: Option<AgentInstall>,
    /// Why a run on it cannot start although its CLI is installed, when the driver knows:
    /// the local models endpoint is not configured, does not answer or serves no models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// How the CLI at [`Self::path`] was installed, from where its real path leads. `None` for a
    /// driver with no CLI or one that is not installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_method: Option<AgentInstallMethod>,
    /// The command that updates it for that method (`claude update`, `brew upgrade --cask
    /// claude-code`). `None` when apex does not know one: update it the way it was installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_command: Option<String>,
    /// The newest version, when cheaply knowable (the npm registry or Homebrew); `None` is
    /// "unknown", and an update is still offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
}

/// How an agent CLI got onto this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentInstallKind {
    /// A Homebrew formula (its Cellar).
    Homebrew,
    /// A Homebrew cask (its Caskroom).
    HomebrewCask,
    /// A global `npm install -g`.
    Npm,
    Pnpm,
    Bun,
    /// The vendor's own installer, which keeps the CLI in a folder of its own.
    Native,
    Pipx,
    Cargo,
    /// None of the above.
    Unknown,
}

/// [`AgentInstallKind`] with the package or formula name the path gave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInstallMethod {
    pub kind: AgentInstallKind,
    /// The formula, cask, npm package or pipx app, when the path names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

impl AgentInstallMethod {
    /// A few words for a row: "Homebrew", "npm", "Its own installer".
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self.kind {
            AgentInstallKind::Homebrew => "Homebrew",
            AgentInstallKind::HomebrewCask => "Homebrew cask",
            AgentInstallKind::Npm => "npm",
            AgentInstallKind::Pnpm => "pnpm",
            AgentInstallKind::Bun => "Bun",
            AgentInstallKind::Native => "its own installer",
            AgentInstallKind::Pipx => "pipx",
            AgentInstallKind::Cargo => "cargo",
            AgentInstallKind::Unknown => "an unknown method",
        }
    }
}

/// What `agents.update` did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdateResult {
    pub id: String,
    /// The command exited 0.
    pub ok: bool,
    /// The command that ran.
    pub command: String,
    /// The last lines it printed (stdout and stderr, in order).
    pub output: String,
    pub version_before: Option<String>,
    pub version_after: Option<String>,
}

/// How to install an agent CLI, as structured data both UIs and `ot doctor` draw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInstall {
    /// The vendor's official install or docs page (https).
    pub url: String,
    /// Shell commands that install it, each a complete alternative (curl script, brew, npm).
    pub commands: Vec<String>,
}

impl AgentStatus {
    /// What to do about an agent that is not installed, derived from [`Self::install`].
    #[must_use]
    pub fn install_fix(&self) -> String {
        let how = match &self.install {
            Some(install) if !install.commands.is_empty() => {
                let commands: Vec<String> = install
                    .commands
                    .iter()
                    .map(|command| format!("`{command}`"))
                    .collect();
                format!("install {} ({})", self.name, commands.join(" or "))
            }
            Some(install) => format!("install {} ({})", self.name, install.url),
            None => "install it".to_owned(),
        };
        match &self.override_env {
            Some(var) => format!("not installed: {how}, or set {var} to its path"),
            None => format!("not installed: {how}"),
        }
    }

    /// What to do about an agent that is installed but not logged in.
    #[must_use]
    pub fn login_fix(id: &str) -> &'static str {
        match id {
            "claude" => "not logged in: run `claude auth login` (or `claude /login`)",
            "codex" => "not logged in: run `codex login`",
            "antigravity" => "not logged in: run `agy` and sign in",
            "cursor" => "not logged in: run `cursor-agent login`",
            "grok" => "not logged in: run `grok login`",
            "opencode" => {
                "no provider: run `opencode auth login`, or use an `opencode/…` free model"
            }
            "copilot" => "not logged in: run `copilot login`",
            "pi" => "not logged in: run `pi auth login <provider>`",
            "goose" => "no provider: run `goose configure`",
            "cline" => "not logged in: run `cline auth`",
            "hermes" => "no provider: run `hermes setup`",
            _ => "not logged in: sign in with its CLI",
        }
    }

    /// Why a run on this agent cannot start, in the words `ot doctor` uses for the fix: only a
    /// missing CLI or a confirmed logout blocks. A login status that could not be read
    /// (`unknown`) never does, since a failed probe must not fail a run.
    #[must_use]
    pub fn blocker(&self) -> Option<String> {
        if !self.installed {
            return Some(format!("{} is {}", self.id, self.install_fix()));
        }
        if let Some(reason) = &self.unavailable {
            return Some(format!("{} is unavailable: {reason}", self.id));
        }
        (self.login == LoginStatus::Unauthenticated)
            .then(|| format!("{} is {}", self.id, Self::login_fix(&self.id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(provider: &str, kind: CredentialKind) -> AgentAccountRecord {
        AgentAccountRecord {
            id: AgentAccountId::new_v7(),
            provider: provider.to_owned(),
            external_account_id: "x".to_owned(),
            credential_kind: kind,
            email: None,
            org_id: None,
            org_name: None,
            plan: None,
            first_seen_at: UnixMillis(1),
            last_seen_at: UnixMillis(2),
        }
    }

    #[test]
    fn labels_name_the_plan_and_who_pays() {
        let claude = AgentAccountRecord {
            email: Some("you@org.com".to_owned()),
            plan: Some("max".to_owned()),
            ..record("claude", CredentialKind::Subscription)
        };
        assert_eq!(claude.label(), "Claude Max: you@org.com");
        let codex = AgentAccountRecord {
            email: Some("you@org.com".to_owned()),
            plan: Some("plus".to_owned()),
            ..record("codex", CredentialKind::Subscription)
        };
        assert_eq!(codex.label(), "Codex (ChatGPT Plus): you@org.com");
    }

    #[test]
    fn labels_fall_back_to_what_is_known() {
        assert_eq!(
            record("codex", CredentialKind::Subscription).label(),
            "Codex"
        );
        let team = AgentAccountRecord {
            org_name: Some("Example Org".to_owned()),
            plan: Some("team".to_owned()),
            ..record("claude", CredentialKind::Subscription)
        };
        assert_eq!(team.label(), "Claude Team: Example Org");
        let google = AgentAccountRecord {
            email: Some("me@example.com".to_owned()),
            ..record("antigravity", CredentialKind::Subscription)
        };
        assert_eq!(google.label(), "Antigravity: me@example.com");
    }

    #[test]
    fn a_key_is_labelled_as_one_whatever_else_is_known() {
        let key = AgentAccountRecord {
            email: Some("you@org.com".to_owned()),
            ..record("claude", CredentialKind::ApiKey)
        };
        assert_eq!(key.label(), "API key");
    }

    fn status(installed: bool, login: LoginStatus) -> AgentStatus {
        AgentStatus {
            id: "codex".to_owned(),
            name: "Codex".to_owned(),
            installed,
            path: None,
            version: None,
            login,
            account: AgentAccount::unattributed(UnattributedReason::ProbeFailed),
            override_env: Some("OT_CODEX_BIN".to_owned()),
            install: Some(AgentInstall {
                url: "https://example.com/codex".to_owned(),
                commands: vec!["npm i -g @openai/codex".to_owned()],
            }),
            unavailable: None,
            install_method: None,
            update_command: None,
            latest_version: None,
        }
    }

    #[test]
    fn only_a_missing_cli_or_a_confirmed_logout_blocks_a_run() {
        let missing = status(false, LoginStatus::Unknown)
            .blocker()
            .unwrap_or_default();
        assert!(
            missing.starts_with("codex is not installed: install Codex (`npm i -g @openai/codex`)"),
            "{missing}"
        );
        assert!(
            missing.ends_with("or set OT_CODEX_BIN to its path"),
            "{missing}"
        );
        assert_eq!(
            status(true, LoginStatus::Unauthenticated)
                .blocker()
                .as_deref(),
            Some("codex is not logged in: run `codex login`")
        );
        assert_eq!(status(true, LoginStatus::Unknown).blocker(), None);
        assert_eq!(status(true, LoginStatus::Authenticated).blocker(), None);
    }
}
