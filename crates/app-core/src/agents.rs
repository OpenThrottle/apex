//! The agent CLIs, as every screen that picks one sees them (`agents.list`): whether each is
//! installed and logged in, and the account a run on it would bill. The composer's driver picker,
//! a plan's run configuration and settings all read the same list, so a driver that cannot run is
//! disabled the same way, with the same one-line fix, everywhere.
//!
//! A driver is unusable when its CLI is not installed or its login is confirmed gone. A login
//! status that could not be read (`unknown`) never disables a driver: a failed probe must not stop
//! a run.

use ot_client::domain::{
    AgentAccount, AgentAccountId, AgentAccountRecord, AgentInstallKind, AgentInstallMethod,
    AgentStatus, AgentsOff, DriverCapabilities, LoginStatus, RepositoryId, UnattributedReason,
    UnixMillis,
};
use ot_client::{PathInfo, PathSource, ShellFailure};

use crate::common::Tone;
use crate::session_commands::driver_label;

/// What can happen to the agent list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `agents.list` and `chat.capabilities` arrived.
    Loaded {
        agents: Vec<AgentStatus>,
        capabilities: Vec<DriverCapabilities>,
        /// `path.get`, read alongside; `None` when it could not be read (the note keeps what it had).
        path: Option<PathInfo>,
    },
    /// Either call failed; `None` when the daemon is simply unreachable.
    Failed { message: Option<String> },
}

/// One driver in a picker.
#[derive(Clone, Debug, PartialEq)]
pub struct DriverChoiceView {
    pub id: String,
    pub name: String,
    /// What a picker's option says: the name, or a few words when it cannot run ("Local models
    /// unavailable", "Codex not installed"), whose fix is `disabled_reason`, for a tooltip.
    pub label: String,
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
    /// What to do about it, when the CLI cannot run: the login line, or for a missing CLI whose
    /// install is in [`Self::install`], only the override hint.
    pub fix: Option<String>,
    /// How to install the CLI: set only on a "Not installed" row.
    pub install: Option<AgentInstallView>,
    /// Set on an installed agent whose own subagents get no threads of their own.
    pub subagents_note: Option<String>,
    /// How it was installed, in a few words: "Homebrew", "npm", "its own installer".
    pub install_method: Option<String>,
    /// The newest version, when the daemon could read it.
    pub latest_version: Option<String>,
    /// One line on where it stands: "Update available: 2.1.9", "Up to date", or the command
    /// that updates it. `None` when nothing is known.
    pub update_line: Option<String>,
    /// The command the Update button runs.
    pub update_command: Option<String>,
    /// Said where there is no Update button: how to update it, "Update it the way you installed
    /// it."
    pub update_note: Option<String>,
    /// The Update button is shown (the agent is installed and apex knows its command).
    pub can_update: bool,
    /// It can be pressed now.
    pub update_enabled: bool,
    /// Why not, for a tooltip.
    pub update_disabled_reason: Option<String>,
    /// This agent is being updated now.
    pub updating: bool,
}

/// What Settings › Agents says of a driver without `native_subagents`.
const NO_SUBAGENT_THREADS: &str = "Its own subagents get no threads of their own: whatever it \
                                   reports of their work shows in the parent's timeline.";

/// Install help for a missing agent CLI. Every string is final copy: both UIs draw it as is, open
/// `url` in the browser from the link and put a command on the clipboard from its Copy button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentInstallView {
    /// The link's text: "Install…".
    pub link_label: String,
    /// The vendor's install page (https).
    pub url: String,
    /// The Copy button's text: "Copy".
    pub copy_label: String,
    /// Each install command, one per line, as it is copied.
    pub commands: Vec<String>,
    /// What to do after installing: "Installed it? Refresh below."
    pub refresh_hint: String,
}

/// The install help for `agent`, when it is missing and its driver says how to install it.
fn install_view(agent: &AgentStatus) -> Option<AgentInstallView> {
    let install = agent.install.as_ref().filter(|_| !agent.installed)?;
    Some(AgentInstallView {
        link_label: "Install…".to_owned(),
        url: install.url.clone(),
        copy_label: "Copy".to_owned(),
        commands: install.commands.clone(),
        refresh_hint: "Installed it? Refresh below.".to_owned(),
    })
}

/// Why agents may be missing, shown muted in Settings › Agents when the daemon's PATH did not come
/// from the user's login shell. Every string is final copy: both UIs draw it as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentPathNoteView {
    /// Where PATH came from and why: "Agents are looked up on a fallback PATH (static): /bin/zsh
    /// took 10.0s and was stopped."
    pub summary: String,
    /// The shell's own error, when it adds to the summary.
    pub shell_error: Option<String>,
    /// What to do about it.
    pub hint: String,
    /// "Still asking your shell; agents appear when it answers." while the daemon retries.
    pub retry: Option<String>,
}

/// The note for `path`, or `None` when the login shell answered. `inherited` (an `otd` started
/// without `--resolve-path`, as in dev runs) is treated like the login shell: the PATH is the one
/// the developer started the daemon with, and there is no lookup that failed.
#[must_use]
pub fn path_note(path: &PathInfo) -> Option<AgentPathNoteView> {
    let source = match path.source {
        PathSource::Inherited | PathSource::LoginShell | PathSource::System => return None,
        PathSource::LastGood => "the PATH your shell gave last time (last_good)",
        PathSource::Static => "a fallback PATH (static)",
    };
    let shell = path.shell.as_deref().unwrap_or("Your shell");
    let reason = match path.shell_failure {
        Some(ShellFailure::TimedOut) => Some(match path.shell_ms {
            Some(ms) => format!(
                "{shell} took {}.{}s and was stopped",
                ms / 1000,
                ms % 1000 / 100
            ),
            None => format!("{shell} did not answer in time"),
        }),
        Some(ShellFailure::Failed) => Some(format!("{shell} exited with an error")),
        Some(ShellFailure::NoPath) => Some(format!("{shell} did not print a PATH")),
        Some(ShellFailure::NoShell) => Some("no login shell is set".to_owned()),
        Some(ShellFailure::Unsupported) => Some(format!("{shell} is not zsh, bash or fish")),
        Some(ShellFailure::Spawn) => Some(format!("{shell} could not be started")),
        None => None,
    };
    let error = path
        .shell_error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty());
    let summary = match (&reason, error) {
        (Some(reason), _) => format!("Agents are looked up on {source}: {reason}."),
        (None, Some(error)) => format!("Agents are looked up on {source}: {error}."),
        (None, None) => format!("Agents are looked up on {source}."),
    };
    // A timeout's log line says what the summary already does.
    let shell_error = match (&reason, error, path.shell_failure) {
        (Some(_), Some(error), Some(failure)) if failure != ShellFailure::TimedOut => {
            Some(error.to_owned())
        }
        _ => None,
    };
    Some(AgentPathNoteView {
        summary,
        shell_error,
        hint: "Run `ot path add <dir>` with the folder your CLIs are in, or Refresh.".to_owned(),
        retry: path
            .retry_pending
            .then(|| "Still asking your shell; agents appear when it answers.".to_owned()),
    })
}

/// The one-line fix for an agent that cannot run: how to install it, how to log in, or why it is
/// unavailable (the local endpoint does not answer). `None` for a usable one (an unknown login included).
#[must_use]
pub fn fix_line(agent: &AgentStatus) -> Option<String> {
    if !agent.installed {
        return Some(agent.install_fix());
    }
    if let Some(reason) = &agent.unavailable {
        return Some(format!("unavailable: {reason}"));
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

/// Why `driver` cannot start work in `repositories` (none: work in none): it is switched off
/// there, or its CLI cannot run. With what to do about it.
#[must_use]
pub(crate) fn blocked_reason(
    agents: &[AgentStatus],
    off: &AgentsOff,
    repositories: &[RepositoryId],
    capabilities: &[DriverCapabilities],
    driver: &str,
) -> Option<String> {
    off.of(repositories, driver)
        .map(|off| {
            let caps = capabilities.iter().find(|c| c.id == driver);
            off.refusal(caps.map_or_else(|| driver_label(driver), |c| c.name.as_str()))
        })
        .or_else(|| unusable_reason(agents, driver))
}

/// A few words for a driver that cannot run, short enough for a picker's option: "Codex not
/// installed", "Local models unavailable", "Cursor not logged in". `None` when it can run, or the
/// daemon did not list it.
#[must_use]
pub fn unusable_label(agents: &[AgentStatus], driver: &str) -> Option<String> {
    let agent = agents.iter().find(|a| a.id == driver)?;
    let state = if !agent.installed {
        "not installed"
    } else if agent.unavailable.is_some() {
        "unavailable"
    } else if agent.login == LoginStatus::Unauthenticated {
        "not logged in"
    } else {
        return None;
    };
    Some(format!("{} {state}", agent.name))
}

/// The drivers the daemon registers, each marked with whether it can run. One that is switched
/// off in `repositories` is left out, unless it is the selected one.
#[must_use]
pub fn driver_choices(
    capabilities: &[DriverCapabilities],
    agents: &[AgentStatus],
    off: &AgentsOff,
    repositories: &[RepositoryId],
    selected: &str,
) -> Vec<DriverChoiceView> {
    let is_off = |id: &str| off.of(repositories, id).is_some();
    capabilities
        .iter()
        .filter(|caps| caps.id == selected || !is_off(&caps.id))
        .map(|caps| {
            let disabled_reason = blocked_reason(agents, off, repositories, capabilities, &caps.id);
            DriverChoiceView {
                id: caps.id.clone(),
                name: caps.name.clone(),
                label: if is_off(&caps.id) {
                    format!("{} turned off", caps.name)
                } else {
                    unusable_label(agents, &caps.id).unwrap_or_else(|| caps.name.clone())
                },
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

/// `text` with its first letter in upper case.
pub(crate) fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The version number in a `--version` line: the first word that starts with digits and has a dot
/// (`2.1.9 (Claude Code)` and `codex-cli 0.5.0` give `2.1.9` and `0.5.0`), without a leading `v`.
#[must_use]
pub(crate) fn version_number(line: Option<&str>) -> Option<String> {
    line?
        .split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.contains('.') && word.starts_with(|c: char| c.is_ascii_digit()))
        .map(|word| {
            word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_owned()
        })
}

/// Settings' rows, in the order the daemon lists them. A driver `capabilities` does not list (not
/// loaded yet) gets no subagent note.
#[must_use]
pub fn rows(
    agents: &[AgentStatus],
    capabilities: &[DriverCapabilities],
    updating: Option<&str>,
    online: bool,
) -> Vec<AgentRowView> {
    agents
        .iter()
        .map(|agent| {
            let (status_label, tone) = if !agent.installed {
                ("Not installed", Tone::Danger)
            } else if agent.unavailable.is_some() {
                ("Unavailable", Tone::Danger)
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
            let install = install_view(agent);
            let is_updating = updating == Some(agent.id.as_str());
            let can_update = agent.installed && agent.update_command.is_some();
            let update_disabled_reason = if !online {
                Some("Offline".to_owned())
            } else if updating.is_some() {
                Some(if is_updating {
                    "Updating…".to_owned()
                } else {
                    "Another agent is updating".to_owned()
                })
            } else {
                None
            };
            let update_note = (agent.installed && agent.update_command.is_none()).then(|| {
                match agent.install_method.as_ref().map(AgentInstallMethod::label) {
                    Some(how)
                        if agent
                            .install_method
                            .as_ref()
                            .is_some_and(|m| m.kind != AgentInstallKind::Unknown) =>
                    {
                        format!("Installed with {how}. Update it the way you installed it.")
                    }
                    _ => "Update it the way you installed it.".to_owned(),
                }
            });
            let update_line = agent.installed.then(|| {
                match (
                    version_number(agent.version.as_deref()),
                    &agent.latest_version,
                ) {
                    (Some(have), Some(latest)) if have == *latest => "Up to date".to_owned(),
                    (_, Some(latest)) => format!("Update available: {latest}"),
                    _ => agent
                        .update_command
                        .as_ref()
                        .map_or_else(String::new, |c| format!("Updates with `{c}`")),
                }
            });
            // The install block carries the how; what is left is the override.
            let fix = match (&install, &agent.override_env) {
                (Some(_), Some(var)) => {
                    Some(format!("Installed elsewhere? Set {var} to its path."))
                }
                (Some(_), None) => None,
                (None, _) => fix_line(agent),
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
                fix,
                install,
                subagents_note: capabilities
                    .iter()
                    .find(|c| c.id == agent.id)
                    .filter(|c| agent.installed && !c.native_subagents)
                    .map(|_| NO_SUBAGENT_THREADS.to_owned()),
                install_method: agent
                    .install_method
                    .as_ref()
                    .filter(|_| agent.installed)
                    .map(|m| capitalized(m.label())),
                latest_version: agent.latest_version.clone(),
                update_line: update_line.filter(|line| !line.is_empty()),
                update_command: agent.update_command.clone(),
                update_note,
                can_update,
                update_enabled: can_update && update_disabled_reason.is_none(),
                update_disabled_reason: update_disabled_reason.filter(|_| can_update),
                updating: is_updating,
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{AgentAccountIdentity, AgentInstall, CredentialKind};

    use super::*;

    fn path(source: PathSource) -> PathInfo {
        PathInfo {
            effective: "/usr/bin:/bin".to_owned(),
            source,
            shell: Some("/bin/zsh".to_owned()),
            ..PathInfo::default()
        }
    }

    #[test]
    fn a_login_shell_or_inherited_path_has_no_note() {
        assert_eq!(path_note(&path(PathSource::LoginShell)), None);
        assert_eq!(path_note(&path(PathSource::Inherited)), None);
    }

    #[test]
    fn a_static_path_says_why_and_what_to_do() {
        let note = path_note(&PathInfo {
            shell_failure: Some(ShellFailure::TimedOut),
            shell_ms: Some(10_000),
            shell_error: Some("/bin/zsh did not answer within 10s".to_owned()),
            retry_pending: true,
            ..path(PathSource::Static)
        })
        .unwrap();
        assert_eq!(
            note.summary,
            "Agents are looked up on a fallback PATH (static): /bin/zsh took 10.0s and was stopped."
        );
        assert_eq!(
            note.shell_error, None,
            "the timeout is already in the summary"
        );
        assert_eq!(
            note.hint,
            "Run `ot path add <dir>` with the folder your CLIs are in, or Refresh."
        );
        assert_eq!(
            note.retry.as_deref(),
            Some("Still asking your shell; agents appear when it answers.")
        );
    }

    #[test]
    fn a_last_good_path_names_the_shell_error() {
        let note = path_note(&PathInfo {
            shell_failure: Some(ShellFailure::Failed),
            shell_error: Some("/bin/zsh exited with status 1".to_owned()),
            ..path(PathSource::LastGood)
        })
        .unwrap();
        assert_eq!(
            note.summary,
            "Agents are looked up on the PATH your shell gave last time (last_good): /bin/zsh exited with an error."
        );
        assert_eq!(
            note.shell_error.as_deref(),
            Some("/bin/zsh exited with status 1")
        );
        assert_eq!(note.retry, None);
    }

    #[test]
    fn a_missing_failure_falls_back_to_the_logged_error() {
        let bare = path_note(&PathInfo {
            shell: None,
            ..path(PathSource::Static)
        })
        .unwrap();
        assert_eq!(
            bare.summary,
            "Agents are looked up on a fallback PATH (static)."
        );
        let logged = path_note(&PathInfo {
            shell_error: Some("no shell".to_owned()),
            ..path(PathSource::Static)
        })
        .unwrap();
        assert_eq!(
            logged.summary,
            "Agents are looked up on a fallback PATH (static): no shell."
        );
    }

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
            install: Some(AgentInstall {
                url: format!("https://example.com/{id}"),
                commands: vec![format!("brew install {id}"), format!("npm i -g {id}")],
            }),
            unavailable: None,
            install_method: None,
            update_command: None,
            latest_version: None,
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
                "Codex is not installed: install Codex (`brew install codex` or `npm i -g codex`)"
            )
        );
        assert_eq!(
            unusable_reason(&agents, "antigravity").as_deref(),
            Some("Antigravity is not logged in: run `agy` and sign in")
        );
        let labels = ["claude", "codex", "antigravity", "other", "unlisted"]
            .map(|id| unusable_label(&agents, id));
        assert_eq!(
            labels,
            [
                None,
                Some("Codex not installed".to_owned()),
                Some("Antigravity not logged in".to_owned()),
                None,
                None
            ]
        );
    }

    #[test]
    fn an_installed_driver_that_is_unavailable_says_why_not_install_or_sign_in() {
        let mut local = status("local", true, LoginStatus::Unknown);
        local.name = "Local models".to_owned();
        local.unavailable = Some("nothing is listening at http://localhost:11434/v1".to_owned());
        let agents = [local];
        assert_eq!(
            unusable_reason(&agents, "local").as_deref(),
            Some("Local models is unavailable: nothing is listening at http://localhost:11434/v1")
        );
        assert_eq!(
            unusable_label(&agents, "local").as_deref(),
            Some("Local models unavailable"),
            "a picker's option is a few words; the reason is its tooltip"
        );
        let rows = rows(&agents, &[], None, true);
        assert_eq!(rows[0].status_label, "Unavailable");
        assert_eq!(rows[0].tone, Tone::Danger);
        assert!(
            rows[0]
                .fix
                .as_deref()
                .is_some_and(|f| f.starts_with("unavailable:"))
        );
    }

    #[test]
    fn version_numbers_come_out_of_each_clis_line() {
        assert_eq!(
            version_number(Some("2.1.9 (Claude Code)")).as_deref(),
            Some("2.1.9")
        );
        assert_eq!(
            version_number(Some("codex-cli 0.5.0")).as_deref(),
            Some("0.5.0")
        );
        assert_eq!(
            version_number(Some("opencode v2.4.1")).as_deref(),
            Some("2.4.1")
        );
        assert_eq!(version_number(Some("no number")), None);
        assert_eq!(version_number(None), None);
    }

    #[test]
    fn a_known_update_command_gets_a_button_and_an_unknown_method_gets_a_note() {
        use ot_client::domain::{AgentInstallKind, AgentInstallMethod};
        let mut claude = status("claude", true, LoginStatus::Authenticated);
        claude.version = Some("2.1.3 (Claude Code)".to_owned());
        claude.latest_version = Some("2.1.9".to_owned());
        claude.update_command = Some("claude update".to_owned());
        claude.install_method = Some(AgentInstallMethod {
            kind: AgentInstallKind::Native,
            package: None,
        });
        let mut codex = status("codex", true, LoginStatus::Authenticated);
        codex.install_method = Some(AgentInstallMethod {
            kind: AgentInstallKind::Unknown,
            package: None,
        });
        let rows = rows(&[claude.clone(), codex], &[], None, true);
        assert!(rows[0].can_update && rows[0].update_enabled);
        assert_eq!(
            rows[0].update_line.as_deref(),
            Some("Update available: 2.1.9")
        );
        assert_eq!(rows[0].install_method.as_deref(), Some("Its own installer"));
        assert!(!rows[1].can_update);
        assert_eq!(
            rows[1].update_note.as_deref(),
            Some("Update it the way you installed it.")
        );

        let rows = rows_updating(&claude);
        assert!(rows[0].updating && !rows[0].update_enabled);
        claude.version = Some("2.1.9 (Claude Code)".to_owned());
        let rows = super::rows(&[claude], &[], None, true);
        assert_eq!(rows[0].update_line.as_deref(), Some("Up to date"));
    }

    fn rows_updating(claude: &AgentStatus) -> Vec<AgentRowView> {
        super::rows(std::slice::from_ref(claude), &[], Some("claude"), true)
    }

    #[test]
    fn an_agent_without_subagent_threads_says_where_their_work_shows() {
        let agents = [
            status("claude", true, LoginStatus::Authenticated),
            status("codex", true, LoginStatus::Authenticated),
            status("pi", false, LoginStatus::Unknown),
        ];
        let caps = |id: &str, native_subagents| DriverCapabilities {
            id: id.to_owned(),
            name: id.to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents,
        };
        let rows = rows(
            &agents,
            &[
                caps("claude", true),
                caps("codex", false),
                caps("pi", false),
            ],
            None,
            true,
        );
        assert_eq!(rows[0].subagents_note, None);
        assert_eq!(rows[1].subagents_note.as_deref(), Some(NO_SUBAGENT_THREADS));
        assert_eq!(rows[2].subagents_note, None, "not installed");
    }

    #[test]
    fn the_rows_say_version_state_and_the_billed_account() {
        let agents = [
            status("claude", true, LoginStatus::Authenticated),
            status("codex", false, LoginStatus::Unknown),
            status("antigravity", true, LoginStatus::Unauthenticated),
        ];
        let rows = rows(&agents, &[], None, true);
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
        let install = rows[1].install.as_ref().expect("install help");
        assert_eq!(install.link_label, "Install…");
        assert_eq!(install.url, "https://example.com/codex");
        assert_eq!(
            install.commands,
            ["brew install codex", "npm i -g codex"].map(str::to_owned)
        );
        assert_eq!(rows[1].fix, None, "no override variable in this fixture");
        assert_eq!(rows[0].install, None);
        assert_eq!(
            rows[2].install, None,
            "only a missing CLI shows install help"
        );
        assert_eq!(rows[1].account_note, None, "no CLI, no account to explain");
        assert_eq!(rows[2].status_label, "Not logged in");
        assert_eq!(rows[2].account_note.as_deref(), Some("Not logged in"));
        assert!(rows[2].fix.as_deref().is_some_and(|f| f.contains("agy")));
    }
}
