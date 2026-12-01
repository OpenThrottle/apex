//! The agent CLIs, as every screen that picks one sees them (`agents.list`): whether each is
//! installed and logged in, and the account a run on it would bill. The composer's driver picker,
//! a plan's run configuration and settings all read the same list, so a driver that cannot run is
//! disabled the same way, with the same one-line fix, everywhere.
//!
//! A driver is unusable when its CLI is not installed or its login is confirmed gone. A login
//! status that could not be read (`unknown`) never disables a driver: a failed probe must not stop
//! a run.

use ot_client::domain::{
    AgentAccount, AgentAccountId, AgentAccountRecord, AgentStatus, DriverCapabilities, LoginStatus,
    UnattributedReason, UnixMillis,
};

use crate::common::Tone;

/// What can happen to the agent list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `agents.list` and `chat.capabilities` arrived.
    Loaded {
        agents: Vec<AgentStatus>,
        capabilities: Vec<DriverCapabilities>,
    },
    /// Either call failed; `None` when the daemon is simply unreachable.
    Failed { message: Option<String> },
}

/// One driver in a picker.
#[derive(Clone, Debug, PartialEq)]
pub struct DriverChoiceView {
    pub id: String,
    pub name: String,
    pub selected: bool,
    /// It can be chosen: its CLI is installed and not known to be logged out.
    pub can_select: bool,
    /// Why not, with the fix: "Codex is not logged in: run `codex login`".
    pub disabled_reason: Option<String>,
}

/// One agent CLI in settings.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRowView {
    pub id: String,
    pub name: String,
    pub installed: bool,
    /// The first line of `--version`.
    pub version: Option<String>,
    /// Where the CLI was found.
    pub path: Option<String>,
    /// "Ready", "Not installed", "Not logged in" or "Login unknown".
    pub status_label: String,
    pub tone: Tone,
    /// What a run would bill, as one line: "Claude Max: you@org", "API key".
    pub account: Option<String>,
    /// The account's plan, when the CLI reports it ("Max").
    pub plan: Option<String>,
    pub email: Option<String>,
    /// Why there is no account, when there is none ("Not logged in", "The CLI did not say").
    pub account_note: Option<String>,
    /// What to do about it, when the CLI cannot run: the install or login line.
    pub fix: Option<String>,
}

/// The one-line fix for an agent that cannot run: how to install it, or how to log in. `None`
/// for a usable one (an unknown login included).
#[must_use]
pub fn fix_line(agent: &AgentStatus) -> Option<String> {
    if !agent.installed {
        return Some(agent.install_fix());
    }
    (agent.login == LoginStatus::Unauthenticated)
        .then(|| AgentStatus::login_fix(&agent.id).to_owned())
}

/// Why `driver` cannot be used, in a sentence ("Codex is not installed: …"); `None` when it can,
/// or when the daemon did not list it (nothing is known against it).
#[must_use]
pub fn unusable_reason(agents: &[AgentStatus], driver: &str) -> Option<String> {
    let agent = agents.iter().find(|a| a.id == driver)?;
    fix_line(agent).map(|fix| format!("{} is {fix}", agent.name))
}

/// The drivers the daemon registers, each marked with whether it can run.
#[must_use]
pub fn driver_choices(
    capabilities: &[DriverCapabilities],
    agents: &[AgentStatus],
    selected: &str,
) -> Vec<DriverChoiceView> {
    capabilities
        .iter()
        .map(|caps| {
            let disabled_reason = unusable_reason(agents, &caps.id);
            DriverChoiceView {
                id: caps.id.clone(),
                name: caps.name.clone(),
                selected: caps.id == selected,
                can_select: disabled_reason.is_none(),
                disabled_reason,
            }
        })
        .collect()
}

fn account_record(agent: &AgentStatus) -> Option<AgentAccountRecord> {
    let identity = agent.account.identity()?;
    Some(AgentAccountRecord {
        id: AgentAccountId::new_v7(),
        provider: identity.provider.clone(),
        external_account_id: identity.external_account_id.clone(),
        credential_kind: identity.credential_kind,
        email: identity.email.clone(),
        org_id: identity.org_id.clone(),
        org_name: identity.org_name.clone(),
        plan: identity.plan.clone(),
        first_seen_at: UnixMillis(0),
        last_seen_at: UnixMillis(0),
    })
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Settings' rows, in the order the daemon lists them.
#[must_use]
pub fn rows(agents: &[AgentStatus]) -> Vec<AgentRowView> {
    agents
        .iter()
        .map(|agent| {
            let (status_label, tone) = if !agent.installed {
                ("Not installed", Tone::Danger)
            } else {
                match agent.login {
                    LoginStatus::Authenticated => ("Ready", Tone::Success),
                    LoginStatus::Unauthenticated => ("Not logged in", Tone::Danger),
                    LoginStatus::Unknown => ("Login unknown", Tone::Neutral),
                }
            };
            let record = account_record(agent);
            let identity = agent.account.identity();
            let account_note = match &agent.account {
                AgentAccount::Identified(_) => None,
                AgentAccount::Unattributed { reason } => Some(
                    match reason {
                        UnattributedReason::NotLoggedIn => "Not logged in",
                        UnattributedReason::ProbeFailed => "The account could not be read",
                        UnattributedReason::Unsupported => "This CLI does not report an account",
                    }
                    .to_owned(),
                ),
            };
            AgentRowView {
                id: agent.id.clone(),
                name: agent.name.clone(),
                installed: agent.installed,
                version: agent.version.clone(),
                path: agent.path.clone(),
                status_label: status_label.to_owned(),
                tone,
                account: record.as_ref().map(AgentAccountRecord::label),
                plan: identity
                    .and_then(|i| i.plan.as_deref())
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(capitalized),
                email: identity.and_then(|i| i.email.clone()),
                account_note: account_note.filter(|_| agent.installed),
                fix: fix_line(agent),
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{AgentAccountIdentity, CredentialKind};

    use super::*;

    pub(crate) fn status(id: &str, installed: bool, login: LoginStatus) -> AgentStatus {
        AgentStatus {
            id: id.to_owned(),
            name: capitalized(id),
            installed,
            path: installed.then(|| format!("/bin/{id}")),
            version: installed.then(|| "1.0".to_owned()),
            login,
            account: match login {
                LoginStatus::Authenticated => AgentAccount::Identified(AgentAccountIdentity {
                    provider: id.to_owned(),
                    external_account_id: "x".to_owned(),
                    credential_kind: CredentialKind::Subscription,
                    email: Some("you@example.com".to_owned()),
                    org_id: None,
                    org_name: None,
                    plan: Some("max".to_owned()),
                }),
                LoginStatus::Unauthenticated => {
                    AgentAccount::unattributed(UnattributedReason::NotLoggedIn)
                }
                LoginStatus::Unknown => AgentAccount::unattributed(UnattributedReason::ProbeFailed),
            },
            override_env: None,
        }
    }

    #[test]
    fn a_missing_cli_or_a_confirmed_logout_is_unusable_with_its_fix_but_unknown_is_not() {
        let agents = [
            status("claude", true, LoginStatus::Authenticated),
            status("codex", false, LoginStatus::Unknown),
            status("antigravity", true, LoginStatus::Unauthenticated),
            status("other", true, LoginStatus::Unknown),
        ];
        assert_eq!(unusable_reason(&agents, "claude"), None);
        assert_eq!(unusable_reason(&agents, "other"), None, "unknown is usable");
        assert_eq!(unusable_reason(&agents, "unlisted"), None);
        assert_eq!(
            unusable_reason(&agents, "codex").as_deref(),
            Some(
                "Codex is not installed: install Codex (`npm i -g @openai/codex` or `brew install codex`)"
            )
        );
        assert_eq!(
            unusable_reason(&agents, "antigravity").as_deref(),
            Some("Antigravity is not logged in: run `agy` and sign in")
        );
    }

    #[test]
    fn the_rows_say_version_state_and_the_billed_account() {
        let agents = [
            status("claude", true, LoginStatus::Authenticated),
            status("codex", false, LoginStatus::Unknown),
            status("antigravity", true, LoginStatus::Unauthenticated),
        ];
        let rows = rows(&agents);
        assert_eq!(rows[0].status_label, "Ready");
        assert_eq!(rows[0].version.as_deref(), Some("1.0"));
        assert_eq!(
            rows[0].account.as_deref(),
            Some("Claude Max: you@example.com")
        );
        assert_eq!(rows[0].plan.as_deref(), Some("Max"));
        assert_eq!(rows[0].email.as_deref(), Some("you@example.com"));
        assert_eq!(rows[0].fix, None);
        assert_eq!(rows[1].status_label, "Not installed");
        assert!(
            rows[1]
                .fix
                .as_deref()
                .is_some_and(|f| f.starts_with("not installed"))
        );
        assert_eq!(rows[1].account_note, None, "no CLI, no account to explain");
        assert_eq!(rows[2].status_label, "Not logged in");
        assert_eq!(rows[2].account_note.as_deref(), Some("Not logged in"));
        assert!(rows[2].fix.as_deref().is_some_and(|f| f.contains("agy")));
    }
}
