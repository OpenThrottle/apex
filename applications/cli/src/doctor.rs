//! `ot doctor`: what to ask a user to run first (ADR-21).

use std::path::Path;

use std::collections::BTreeMap;

use clap::Parser;
use ot_client::domain::{
    AgentAccount, AgentStatus, AutomationId, AutomationSpec, CredentialKind, ForgeKind,
    LoginStatus, UnattributedReason,
};
use ot_client::{
    AutomationWorktreeSummary, DaemonInfo, ForgeAuth, ForgeRow, OnePasswordStatus,
    OnePasswordTokenSource, OtApiClient, PathInfo, PathSource, Permission, PermissionState,
    PermissionStatus, ShellFailure, WebhookRelayGap, WebhookRelayStatus,
    summarize_automation_worktrees,
};
use serde::Serialize;
use serde_json::json;

use crate::cli_tools::{self, CliStatus, LinkState, LinkStatus};
use crate::daemon::{Where, probe};
use crate::mcp_register::{self, ClientStatus, McpStatus, State};
use crate::service;

#[derive(Debug, Parser)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// Machine-readable output: one JSON object with `ok`, `problems`, `warnings`, `socket` and
    /// `daemon` (the daemon's `system.info`, or null) and `agents` (`agents.list`: empty when the
    /// daemon is unreachable), `service` (which service manager runs `otd`), `forges` (one entry per forge: its `sourceControl.status` row and
    /// the number of repositories that use it), `cli` (`ot cli status`), `mcp` (`ot mcp
    /// status`), `automationWorktrees` (the worktrees automation runs left: counts and size, or
    /// null when the daemon cannot say) and `webhookRelay` (the relay, whether otd is connected,
    /// lost deliveries and the automations whose senders need a new URL, never the URL or secret
    /// itself; null when the daemon cannot say) and `onePassword` (`secrets.status`: how `op`
    /// signs in and what is wrong, never a token; null when the daemon cannot say); `git` and `gh` are inside `daemon`. `cli` and
    /// `mcp` are null when they could not be gathered.
    #[arg(long)]
    json: bool,
}

/// What is wrong, split by whether it fails the check.
#[derive(Debug, Default)]
struct Findings {
    problems: Vec<String>,
    warnings: Vec<String>,
}

/// Everything `findings` and the report look at besides `system.info`.
#[derive(Debug, Default)]
struct Gathered {
    agents: Vec<AgentStatus>,
    /// `ot cli status`; `None` when it could not be gathered.
    cli: Option<CliStatus>,
    /// `ot mcp status`; `None` when it could not be gathered.
    mcp: Option<McpStatus>,
    /// What runs `otd`; `None` without a home folder.
    service: Option<service::Detected>,
}

/// The embedding model `otd` searches with, and where its files come from.
const MODEL_NAME: &str = "nomic-embed-text-v1.5";
const MODEL_SOURCE: &str = "https://huggingface.co/nomic-ai/nomic-embed-text-v1.5";

/// The missing-model warning: what is missing, what it costs, and how to supply it. Nothing in
/// otd downloads it itself (`ot model fetch`); copying the files in by hand is the fallback.
fn model_missing(dir: &str) -> String {
    format!(
        "the embedding model ({MODEL_NAME}) is not in {dir}, so search is full-text only; run \
         `ot model fetch` to download it, or put onnx/model_quantized.onnx and tokenizer.json from \
         {MODEL_SOURCE} in that folder (keeping the onnx/ subfolder), or point OTD_MODEL_DIR at a \
         folder that has them, then restart otd"
    )
}

fn findings(info: Option<&DaemonInfo>, socket: &Path, gathered: &Gathered) -> Findings {
    let mut found = Findings::default();
    match info {
        Some(info) => daemon_findings(&mut found, info, socket, &gathered.agents),
        None => found
            .problems
            .push("the daemon is not reachable; start it with `ot daemon start`".to_owned()),
    }
    if let Some(cli) = &gathered.cli {
        cli_findings(&mut found, cli);
    }
    if let Some(mcp) = &gathered.mcp {
        mcp_findings(&mut found, mcp);
    }
    found
}

fn daemon_findings(found: &mut Findings, info: &DaemonInfo, socket: &Path, agents: &[AgentStatus]) {
    let own = ot_client::version::version();
    if info.version != own {
        found.warnings.push(format!(
            "ot is {own} but the running otd is {}; run `ot daemon stop` then `ot daemon start`, or reinstall so both match",
            info.version
        ));
    }
    if info.schema_version.is_none() {
        found
            .problems
            .push("no database migration is applied".to_owned());
    }
    match &info.log_dir {
        None => found
            .problems
            .push("the daemon is not writing log files".to_owned()),
        Some(dir) if !Path::new(dir).is_dir() => found
            .problems
            .push(format!("the log folder {dir} does not exist")),
        Some(_) => {}
    }
    // The socket's file permissions are the only authentication local clients have.
    if let Some(mode) = socket_mode(socket).filter(|mode| mode & 0o077 != 0) {
        found.problems.push(format!(
            "the socket {} is accessible to other users (mode {mode:o}); it should be 600",
            socket.display()
        ));
    }
    if info.phone_access.enabled && !info.paired_devices.supported {
        found.problems.push(format!(
            "phone access is on but the daemon is not listening: {}",
            info.phone_access
                .error
                .as_deref()
                .unwrap_or("the listener did not start")
        ));
    }
    if let Some(err) = secret_store_error(info) {
        found.warnings.push(format!(
            "otd cannot use a secret store, so sign-ins to MCP servers, trackers and forges, and API \
             keys, cannot be saved or read: {err}"
        ));
    }
    if !info.model.present {
        found.warnings.push(model_missing(&info.model.dir));
    }
    // Agents and `git` are found on the daemon's PATH, so a PATH that did not come from the login
    // shell is the first suspect for a missing one.
    if !matches!(
        info.path.source,
        PathSource::LoginShell | PathSource::System
    ) {
        let missing: Vec<&str> = agents
            .iter()
            .filter(|agent| !agent.installed)
            .map(|agent| agent.id.as_str())
            .collect();
        if !missing.is_empty() {
            found.warnings.push(format!(
                "the daemon's PATH is from {}, not your login shell{}, and {} not found: {}",
                info.path.source.as_str(),
                shell_cause(&info.path).map_or_else(String::new, |cause| format!(" ({cause})")),
                if let [one] = missing.as_slice() {
                    format!("the {one} CLI was")
                } else {
                    format!("these agent CLIs were ({})", missing.join(", "))
                },
                shell_fix(&info.path),
            ));
        }
    }
    if info.git.is_none() {
        found.problems.push(
            "git is not on the daemon's PATH; run `ot path add <dir>` or fix your shell profile, then restart the daemon"
                .to_owned(),
        );
    }
    if info.gh.is_none() {
        found.warnings.push(
            "gh is not on the daemon's PATH, so pull requests cannot be opened; run `ot path add <dir>` or fix your shell profile, then restart the daemon"
                .to_owned(),
        );
    }
}

/// A link that is not the bundled program is worth a warning. Nothing is said about a dev build,
/// or about a link that was never made (`ot cli install` is offered in Settings, D9).
fn secret_store_error(info: &DaemonInfo) -> Option<&str> {
    info.secret_store.as_ref()?.error.as_deref()
}

/// Where the daemon keeps secrets and whether it answers. Nothing is saved to find out.
fn secret_store_line(store: &ot_client::SecretStoreInfo) -> String {
    match &store.error {
        None => format!("{}, answers", store.name),
        Some(_) => format!("{}, not usable (see the warning)", store.name),
    }
}

fn cli_findings(found: &mut Findings, cli: &CliStatus) {
    // An alias or function breaks `ot` from a dev build as much as from the app's.
    for shadow in &cli.shell_shadows {
        found.warnings.push(shadow.message.clone());
    }
    if !cli.in_bundle {
        return;
    }
    for link in &cli.links {
        match link.state {
            LinkState::Stale | LinkState::Foreign | LinkState::File | LinkState::Other => {
                found.warnings.push(format!(
                    "{} is not the bundled {}; run `ot cli install --force`",
                    link.path, link.name
                ));
            }
            LinkState::Linked | LinkState::Missing => {}
        }
        if let Some(other) = &link.shadowed_by {
            found.warnings.push(format!(
                "{} is shadowed by {other}, which comes earlier on PATH",
                link.path
            ));
        } else if link.state == LinkState::Linked && !link.dir_on_path {
            found
                .warnings
                .push(format!("{} is not on the daemon's PATH", link.dir));
        }
    }
}

/// `not connected` is a warning (D12), `stale` a problem; not in a bundle nothing is judged (the
/// MCP lines say why). A first run, where no installed client is registered at all, gets one
/// summary warning instead of one per client.
fn mcp_findings(found: &mut Findings, mcp: &McpStatus) {
    if !mcp.in_bundle {
        return;
    }
    let first_run = mcp_register::is_first_run(mcp);
    if first_run {
        found.warnings.push(mcp_register::FIRST_RUN_HINT.to_owned());
    }
    for client in &mcp.clients {
        let name = client.client.name();
        match client.state {
            State::NotConnected if first_run => {}
            State::NotConnected => found.warnings.push(format!(
                "{name} is not connected to openthrottle-apex; run `ot mcp install --client {name}`"
            )),
            State::Stale => found.problems.push(format!(
                "{name} runs openthrottle-apex from a copy of the app that has moved ({}); run `ot mcp repair`",
                client.command.as_deref().unwrap_or("unknown path")
            )),
            State::Connected | State::Customised | State::ClientMissing => {}
        }
    }
}

/// `ot` and `ot-mcp`: where each is linked, or that it is not.
fn cli_lines(cli: &CliStatus) -> Vec<String> {
    let mut lines = link_lines(cli);
    lines.extend(cli.shell_shadows.iter().map(|shadow| {
        format!(
            "{:<7} shadowed by a shell {}{}",
            shadow.name,
            shadow.kind.as_str(),
            shadow
                .file
                .as_deref()
                .map(|file| format!(" in {file}"))
                .unwrap_or_default()
        )
    }));
    lines
}

fn link_lines(cli: &CliStatus) -> Vec<String> {
    if !cli.in_bundle {
        return vec![format!(
            "not running from an OpenThrottle.app bundle ({}); nothing to link",
            cli.bundle_dir
        )];
    }
    cli_tools::LINKED
        .iter()
        .map(|name| {
            let mine = |link: &&LinkStatus| link.name == *name;
            let state = cli
                .links
                .iter()
                .filter(mine)
                .find(|link| link.state != LinkState::Missing);
            let text = match state {
                None => format!(
                    "not linked (`ot cli install` puts it in {})",
                    cli.default_dir
                ),
                Some(link) => {
                    let what = match link.state {
                        LinkState::Linked => "the bundled one",
                        LinkState::Stale => "another OpenThrottle app's",
                        LinkState::Foreign | LinkState::File | LinkState::Other => {
                            "not the bundled one"
                        }
                        LinkState::Missing => "missing",
                    };
                    let shadow = link
                        .shadowed_by
                        .as_deref()
                        .map(|other| format!(", shadowed by {other}"))
                        .unwrap_or_default();
                    format!("{} is {what}{shadow}", link.path)
                }
            };
            format!("{name:<7} {text}")
        })
        .collect()
}

/// One line per client whose CLI is installed. Outside a bundle, where nothing is judged, a line
/// saying why, and the first-run next step since no warning will carry it.
fn mcp_lines(mcp: &McpStatus) -> Vec<String> {
    let note = if mcp.in_bundle {
        ""
    } else {
        " (not running from an app bundle)"
    };
    let mut lines: Vec<String> = mcp
        .clients
        .iter()
        .filter(|client| client.state != State::ClientMissing)
        .map(|client| mcp_line(client, note))
        .collect();
    if !mcp.in_bundle && !lines.is_empty() {
        lines.push(mcp_register::NOT_JUDGED.to_owned());
        if mcp_register::is_first_run(mcp) {
            lines.push(format!("next: {}", mcp_register::FIRST_RUN_HINT));
        }
    }
    lines
}

fn mcp_line(client: &ClientStatus, note: &str) -> String {
    let mut line = format!("{:<7} {}", client.client.name(), client.state.label());
    if let Some(command) = &client.command {
        line.push_str(&format!(" ({command})"));
    }
    if let Some(error) = &client.error {
        line.push_str(&format!(" [{error}]"));
    }
    line.push_str(note);
    line
}

/// Why the login shell gave no PATH, in a few words: `your shell (/bin/zsh) took 10.0s`.
fn shell_cause(path: &PathInfo) -> Option<String> {
    let shell = path.shell.as_deref().unwrap_or("your shell");
    Some(match path.shell_failure? {
        ShellFailure::TimedOut => format!(
            "{shell} took {} and was stopped",
            crate::path::seconds(path.shell_ms.unwrap_or_default())
        ),
        ShellFailure::Failed => format!("{shell} exited with an error"),
        ShellFailure::NoPath => format!("{shell} printed no PATH"),
        ShellFailure::NoShell => "SHELL is unset and your user has no login shell".to_owned(),
        ShellFailure::Unsupported => format!("{shell} is not zsh, bash or fish"),
        ShellFailure::Spawn => format!("{shell} could not be started"),
    })
}

/// The fix that matches [`shell_cause`].
fn shell_fix(path: &PathInfo) -> String {
    let add = "run `ot path add <dir>` with the folder the CLI is in";
    let cause = match path.shell_failure {
        Some(ShellFailure::TimedOut) => {
            format!("{add}, or slim your shell's rc files (nvm, pyenv and prompt themes are slow)")
        }
        Some(ShellFailure::Failed | ShellFailure::NoPath) => format!(
            "{add}, or make your rc files work without a terminal (`zsh -l -i -c 'echo $PATH' </dev/null`)"
        ),
        _ => format!("{add} or fix your shell profile"),
    };
    if path.retry_pending {
        format!("{cause}; the daemon keeps asking the shell and adopts its PATH when it answers")
    } else {
        format!("{cause}, then click Refresh in Settings → Agents")
    }
}

/// Where the daemon found `git` or `gh`.
fn tool_text(found: Option<&String>) -> &str {
    found.map_or("not found", String::as_str)
}

/// The PATH line: its source, and whether `extra_path` was put in front.
fn path_line(path: &PathInfo) -> String {
    format!(
        "from {}{} (`ot path show`)",
        path.source.as_str(),
        if path.extra_path_applied {
            ", extra_path applied"
        } else {
            ""
        }
    )
}

/// Screen Recording as `permissions.get` reports it, and whether some repository has an approved
/// verify list (`loopCommands.get`), asked only when the grant is missing. `None` when the daemon
/// cannot say.
async fn screen_recording(socket: &Path) -> Option<(PermissionState, bool)> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        let state = screen_recording_state(&client.permissions_get().await.ok()?)?;
        if state != PermissionState::NotGranted {
            return Some((state, false));
        }
        let mut verify = false;
        for repository in client.repository_list(None).await.ok()? {
            let commands = client.loop_commands_get(repository.id).await.ok()?;
            if commands.verify.is_some_and(|block| block.approved) {
                verify = true;
                break;
            }
        }
        Some((state, verify))
    };
    tokio::time::timeout(AGENTS_WAIT, call).await.ok().flatten()
}

fn screen_recording_state(statuses: &[PermissionStatus]) -> Option<PermissionState> {
    statuses
        .iter()
        .find(|status| status.permission == Permission::ScreenRecording)
        .map(|status| status.state)
}

/// The missing-grant warning (plan 01a26879, decision 8): only when Screen Recording is not
/// granted and a repository's approved verify list would want it. Granted and not applicable
/// (off macOS) say nothing; the loop refuses such a run by itself, so this is a warning.
fn screen_recording_finding(state: PermissionState, approved_verify: bool) -> Option<String> {
    (state == PermissionState::NotGranted && approved_verify).then(|| {
        format!(
            "Screen Recording is not granted to otd, and a repository has approved verify \
             commands, so a loop run cannot take its screenshots. To fix it: {}",
            ot_permissions::screen_recording_fix()
        )
    })
}

/// The daemon's agents (`agents.list`); empty when it cannot say. Never a failure of the check.
async fn agents(socket: &Path) -> Vec<AgentStatus> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        client.agents_list().await.ok()
    };
    // A probe may wait on a slow CLI (up to its own timeouts), so give it longer than a health call.
    tokio::time::timeout(AGENTS_WAIT, call)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// One forge's `sourceControl.status` row and how many repositories resolve to it.
#[derive(Debug)]
struct ForgeReport {
    row: ForgeRow,
    repositories: usize,
}

/// The forges (`sourceControl.status`) with the number of repositories each one serves, resolved
/// per repository by the daemon (`detectedKind`). Empty when the daemon cannot say.
async fn forges(socket: &Path) -> Vec<ForgeReport> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        let status = client.source_control_status(None, None, None).await.ok()?;
        let mut counts: BTreeMap<ForgeKind, usize> = BTreeMap::new();
        for repository in client.repository_list(None).await.ok()? {
            let one = client
                .source_control_status(Some(repository.id), None, None)
                .await
                .ok()?;
            if let Some(kind) = one.detected_kind {
                *counts.entry(kind).or_default() += 1;
            }
        }
        Some(
            status
                .forges
                .into_iter()
                .map(|row| ForgeReport {
                    repositories: counts.get(&row.kind).copied().unwrap_or(0),
                    row,
                })
                .collect(),
        )
    };
    tokio::time::timeout(AGENTS_WAIT, call)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// `(3 repositories)`, `(1 repository)` or `(no repositories)`.
fn repositories_note(count: usize) -> String {
    match count {
        0 => "(no repositories)".to_owned(),
        1 => "(1 repository)".to_owned(),
        n => format!("({n} repositories)"),
    }
}

/// One line per forge, marked `ok`, `warn` or `--`: `ok   GitHub: gh 2.60.1, signed in as octo (3
/// repositories)`. A forge that cannot be used but has repositories is a `warn`; one nobody uses
/// is only `--`. The second value is the warning to list, if any.
fn forge_line(report: &ForgeReport) -> (String, Option<String>) {
    let row = &report.row;
    let used = report.repositories > 0;
    let name = &row.display_name;
    let note = repositories_note(report.repositories);
    let (usable, text) = if !row.enabled.value {
        (false, "disabled in Source control settings".to_owned())
    } else if row.needs_credential {
        if row.credential_set {
            (true, "signed in with a saved login".to_owned())
        } else {
            (
                false,
                "no saved login: add one in Source control settings".to_owned(),
            )
        }
    } else if let Some(cli) = &row.cli {
        let version = row.version.as_deref().unwrap_or("version unknown");
        match (&row.authenticated, &row.account) {
            (ForgeAuth::Yes, Some(account)) => {
                (true, format!("{cli} {version}, signed in as {account}"))
            }
            (ForgeAuth::Yes, None) => (true, format!("{cli} {version}, signed in")),
            (ForgeAuth::No, _) => (
                false,
                format!(
                    "{cli} {version}, not authenticated: {}",
                    row.reason
                        .clone()
                        .unwrap_or_else(|| format!("run `{cli} auth login`"))
                ),
            ),
            (ForgeAuth::Unknown, _) => (
                false,
                format!("{cli} {version}, sign-in could not be checked"),
            ),
        }
    } else {
        (
            false,
            row.reason
                .clone()
                .unwrap_or_else(|| "not installed".to_owned()),
        )
    };
    let marker = match (usable, used) {
        (true, _) => "ok  ",
        (false, true) => "warn",
        (false, false) => "--  ",
    };
    let warning = (!usable && used).then(|| format!("{name}: {text} {note}"));
    (format!("{marker} {name}: {text} {note}"), warning)
}

const AGENTS_WAIT: std::time::Duration = std::time::Duration::from_secs(25);

fn worktrees_json(summary: AutomationWorktreeSummary) -> serde_json::Value {
    json!({
        "total": summary.total,
        "dirty": summary.dirty,
        "unpushed": summary.unpushed,
        "sizeBytes": summary.size_bytes,
        "sizeIsLowerBound": summary.size_is_lower_bound,
    })
}

/// The automation-run worktrees (`automation.worktrees` and `.worktreeSizes`); `None` when the
/// daemon cannot say. Never a failure of the check.
async fn automation_worktrees(socket: &Path) -> Option<AutomationWorktreeSummary> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        let worktrees = client.automation_worktrees(None).await.ok()?;
        let ids = worktrees.iter().map(|w| w.checkout_id).collect();
        let sizes = client
            .automation_worktree_sizes(ids)
            .await
            .unwrap_or_default();
        Some(summarize_automation_worktrees(&worktrees, &sizes))
    };
    tokio::time::timeout(AGENTS_WAIT, call).await.ok().flatten()
}

/// What `ot doctor` keeps of `webhookRelay.get`. A flagged automation's URL (which holds its
/// token) and secret are left behind here, so no output can print them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayReport {
    url: String,
    /// No webhook automation exists, so otd does not contact the relay.
    idle: bool,
    connected: bool,
    error: Option<String>,
    gap: Option<WebhookRelayGap>,
    /// Enabled automations that a webhook fires.
    webhook_automations: usize,
    sender_updates: Vec<SenderUpdate>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SenderUpdate {
    automation_id: AutomationId,
    name: String,
}

fn relay_report(status: WebhookRelayStatus, webhook_automations: usize) -> RelayReport {
    RelayReport {
        url: status.url,
        idle: status.idle,
        connected: status.connected,
        error: status.error,
        gap: status.gap,
        webhook_automations,
        sender_updates: status
            .sender_updates
            .into_iter()
            .map(|update| SenderUpdate {
                automation_id: update.automation_id,
                name: update.name,
            })
            .collect(),
    }
}

/// The relay (`webhookRelay.get`) and how many automations depend on it (`automation.list`); `None`
/// when the daemon cannot say. Never a failure of the check.
async fn webhook_relay(socket: &Path) -> Option<RelayReport> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        let status = client.webhook_relay_get().await.ok()?;
        let webhooks = client
            .automation_list()
            .await
            .ok()?
            .iter()
            .filter(|item| {
                item.automation.enabled && item.automation.draft.spec == AutomationSpec::Webhook
            })
            .count();
        Some(relay_report(status, webhooks))
    };
    tokio::time::timeout(AGENTS_WAIT, call).await.ok().flatten()
}

/// The database and the rest of the data (`storage.usage`); `None` when the daemon cannot say.
async fn storage_usage(socket: &Path) -> Option<ot_client::StorageUsage> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        client.storage_usage().await.ok()
    };
    tokio::time::timeout(AGENTS_WAIT, call).await.ok().flatten()
}

/// How otd reads 1Password references (`secrets.status`); `None` when the daemon cannot say.
async fn one_password(socket: &Path) -> Option<OnePasswordStatus> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        client.secrets_status().await.ok()
    };
    tokio::time::timeout(AGENTS_WAIT, call).await.ok().flatten()
}

/// `service account, token saved in the Keychain, op 2.30.3, 2 references`.
fn one_password_line(status: &OnePasswordStatus) -> String {
    let op = match (&status.op_version, status.op_installed) {
        (Some(version), _) => format!("op {version}"),
        (None, true) => "op found".to_owned(),
        (None, false) => "op not installed".to_owned(),
    };
    if !status.set_up {
        return format!("not set up ({op})");
    }
    let mode = status.mode.map_or("unclear", |mode| mode.name());
    let token = match status.token_source {
        Some(OnePasswordTokenSource::Saved) => ", token saved",
        Some(OnePasswordTokenSource::Environment) => ", token from otd's environment",
        None => "",
    };
    let references = match status.references {
        1 => "1 reference".to_owned(),
        n => format!("{n} references"),
    };
    format!("{mode}{token}, {op}, {references}")
}

/// What is wrong with 1Password: a setting that cannot work fails the check, a read that failed
/// (one reference may be wrong, or the app was locked) only warns.
fn one_password_findings(found: &mut Findings, status: &OnePasswordStatus) {
    if let Some(problem) = &status.problem {
        found
            .problems
            .push(format!("1Password references cannot be read: {problem}"));
    } else if let Some(failure) = &status.last_failure {
        found.warnings.push(format!(
            "the last 1Password read failed: {}",
            failure.message
        ));
    }
}

fn webhook_automations_note(count: usize) -> String {
    match count {
        0 => "no webhook automations".to_owned(),
        1 => "1 webhook automation".to_owned(),
        n => format!("{n} webhook automations"),
    }
}

/// `connected to https://…, 2 webhook automations`.
fn relay_line(relay: &RelayReport) -> String {
    let state = if relay.idle {
        format!("not in use ({})", relay.url)
    } else if relay.connected {
        format!("connected to {}", relay.url)
    } else {
        match &relay.error {
            Some(error) => format!("not connected to {}: {error}", relay.url),
            // `connected` turns true when the first long poll returns, up to 25 s in.
            None => format!("connecting to {}", relay.url),
        }
    };
    format!(
        "{state}, {}",
        webhook_automations_note(relay.webhook_automations)
    )
}

/// Warnings only. A relay that is unreachable matters only while a webhook automation
/// waits on it; lost deliveries and stale senders are told regardless.
fn relay_findings(relay: &RelayReport) -> Vec<String> {
    let mut warnings = Vec::new();
    if relay.webhook_automations > 0
        && !relay.connected
        && let Some(error) = &relay.error
    {
        let waiting = webhook_automations_note(relay.webhook_automations);
        warnings.push(format!(
            "otd is not connected to the webhook relay, which {waiting} depend on: {error}"
        ));
    }
    if let Some(gap) = &relay.gap {
        warnings.push(format!(
            "webhook deliveries were lost before otd pulled them ({} expired, {} dropped by a \
             full mailbox); dismiss this in Settings › Automations",
            gap.expired, gap.dropped
        ));
    }
    warnings.extend(relay.sender_updates.iter().map(|update| {
        format!(
            "automation \"{}\" has a new webhook URL and secret: open it in the app, give them to \
             its sender, then dismiss the notice",
            update.name
        )
    }));
    warnings
}

/// The free-page share of the database above which `ot doctor` suggests Reclaim.
const RECLAIM_SUGGEST_PERCENT: u64 = 25;

fn storage_line(usage: &ot_client::StorageUsage) -> String {
    format!(
        "database {} + WAL {}, {}% free, attachments {}",
        bytes(usage.database_bytes),
        bytes(usage.wal_bytes),
        usage.free_percent(),
        bytes(usage.attachment_bytes)
    )
}

fn storage_warning(usage: &ot_client::StorageUsage) -> Option<String> {
    (usage.free_percent() > RECLAIM_SUGGEST_PERCENT).then(|| {
        format!(
            "database: {}% of {} is free space; run `ot storage reclaim` (or Reclaim in Settings › Storage) to shrink it",
            usage.free_percent(),
            bytes(usage.database_bytes)
        )
    })
}

/// `none`, or `5 worktrees, 120.0 MB, 1 with uncommitted changes, 2 unpushed`.
fn worktree_line(summary: &AutomationWorktreeSummary) -> String {
    if summary.total == 0 {
        return "none".to_owned();
    }
    let noun = if summary.total == 1 {
        "worktree"
    } else {
        "worktrees"
    };
    let size = if summary.size_is_lower_bound {
        format!("at least {}", bytes(summary.size_bytes))
    } else {
        bytes(summary.size_bytes)
    };
    let mut line = format!("{} {noun}, {size}", summary.total);
    if summary.dirty > 0 {
        line.push_str(&format!(", {} with uncommitted changes", summary.dirty));
    }
    if summary.unpushed > 0 {
        line.push_str(&format!(", {} with unpushed commits", summary.unpushed));
    }
    if summary.dirty == 0 && summary.unpushed == 0 {
        line.push_str(", all clean");
    }
    line
}

/// One line per agent: `claude  2.1.0  logged in (subscription, max)`, or the fix.
fn agent_line(agent: &AgentStatus) -> String {
    let name = &agent.id;
    if !agent.installed {
        return format!("{name:<12}{}", agent.install_fix());
    }
    let version = agent.version.as_deref().unwrap_or("version unknown");
    let state = match (&agent.account, agent.login) {
        (AgentAccount::Identified(who), _) => {
            let kind = match who.credential_kind {
                CredentialKind::Subscription => "subscription",
                CredentialKind::ApiKey => "API key from the environment",
                CredentialKind::Unknown => "unknown credential",
            };
            let plan = who.plan.as_deref().map(|plan| format!(", {plan}"));
            format!("logged in ({kind}{})", plan.unwrap_or_default())
        }
        (_, LoginStatus::Unauthenticated) => AgentStatus::login_fix(name).to_owned(),
        (AgentAccount::Unattributed { reason }, _) => match reason {
            UnattributedReason::ProbeFailed => "login status unknown: the check failed".to_owned(),
            UnattributedReason::Unsupported => "login status unknown: not supported".to_owned(),
            UnattributedReason::NotLoggedIn => AgentStatus::login_fix(name).to_owned(),
        },
    };
    format!("{name:<12}{version}  {state}")
}

/// The permission bits of the socket file, if it can be read.
fn socket_mode(socket: &Path) -> Option<u32> {
    ot_platform::files::mode(&std::fs::metadata(socket).ok()?)
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let info = runtime.block_on(probe(&socket));
    let agents = match info {
        Some(_) => runtime.block_on(agents(&socket)),
        None => Vec::new(),
    };
    let forges = match info {
        Some(_) => runtime.block_on(forges(&socket)),
        None => Vec::new(),
    };
    let worktrees = match info {
        Some(_) => runtime.block_on(automation_worktrees(&socket)),
        None => None,
    };
    let storage = match info {
        Some(_) => runtime.block_on(storage_usage(&socket)),
        None => None,
    };
    let screen = match info {
        Some(_) => runtime.block_on(screen_recording(&socket)),
        None => None,
    };
    let relay = match info {
        Some(_) => runtime.block_on(webhook_relay(&socket)),
        None => None,
    };
    let one_password = match info {
        Some(_) => runtime.block_on(one_password(&socket)),
        None => None,
    };
    let mut gathered = gather(info.as_ref(), agents);
    gathered.service = crate::home()
        .ok()
        .map(|home| service::detect(&home, info.as_ref().map(|info| info.pid)));
    let mut found = findings(info.as_ref(), &socket, &gathered);
    found
        .warnings
        .extend(forges.iter().filter_map(|forge| forge_line(forge).1));
    found.warnings.extend(
        screen
            .and_then(|(state, approved_verify)| screen_recording_finding(state, approved_verify)),
    );
    found.warnings.extend(relay.iter().flat_map(relay_findings));
    found
        .warnings
        .extend(storage.as_ref().and_then(storage_warning));
    if let Some(status) = &one_password {
        one_password_findings(&mut found, status);
    }
    let ok = found.problems.is_empty();

    if args.json {
        let report = json!({
            "ok": ok,
            "problems": found.problems,
            "warnings": found.warnings,
            "socket": socket.display().to_string(),
            "daemon": info,
            "service": gathered
                .service
                .as_ref()
                .map(|service| json!({"manager": service.manager, "summary": service.summary})),
            "agents": gathered.agents,
            "forges": forges
                .iter()
                .map(|forge| json!({"forge": forge.row, "repositories": forge.repositories}))
                .collect::<Vec<_>>(),
            "cli": gathered.cli,
            "mcp": gathered.mcp,
            "automationWorktrees": worktrees.map(worktrees_json),
            "webhookRelay": relay,
            "storage": storage,
            "onePassword": one_password,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(
            &socket,
            info.as_ref(),
            &gathered,
            &forges,
            &DaemonReports {
                worktrees: worktrees.as_ref(),
                relay: relay.as_ref(),
                storage: storage.as_ref(),
                one_password: one_password.as_ref(),
            },
            &found,
        );
    }
    if ok {
        Ok(())
    } else {
        std::process::exit(1);
    }
}

/// `ot cli status` and `ot mcp status`, by calling their code. Each is `None` when this `ot`
/// cannot find itself or its home, which is never a failure of the check.
fn gather(info: Option<&DaemonInfo>, agents: Vec<AgentStatus>) -> Gathered {
    let process = std::env::var("PATH").unwrap_or_default();
    let effective = info
        .map(|info| info.path.effective.clone())
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| process.clone());
    let exe_dir = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    let Some(exe_dir) = exe_dir else {
        return Gathered {
            agents,
            ..Gathered::default()
        };
    };
    let cli = crate::home().ok().map(|home| {
        let default = cli_tools::default_dir(&effective, &home);
        let mut status = cli_tools::status(
            &exe_dir,
            &cli_tools::candidate_dirs(&home),
            &default,
            &effective,
        );
        if let Some(info) = info {
            status.shell_shadows = cli_tools::shell_shadows(&info.path);
        }
        status
    });
    let claude_override = std::env::var("OT_CLAUDE_BIN").ok();
    let codex_override = std::env::var("OT_CODEX_BIN").ok();
    let lookup = mcp_register::Lookup {
        effective: &effective,
        process: &process,
        claude_override: claude_override.as_deref(),
        codex_override: codex_override.as_deref(),
    };
    let mcp = Some(mcp_register::status(
        &lookup,
        &exe_dir.join(format!("ot-mcp{}", std::env::consts::EXE_SUFFIX)),
        None,
    ));
    Gathered {
        agents,
        cli,
        mcp,
        service: None,
    }
}

/// What the daemon says of its own data; each is `None` when it cannot say.
struct DaemonReports<'a> {
    worktrees: Option<&'a AutomationWorktreeSummary>,
    relay: Option<&'a RelayReport>,
    storage: Option<&'a ot_client::StorageUsage>,
    one_password: Option<&'a OnePasswordStatus>,
}

fn print_report(
    socket: &Path,
    info: Option<&DaemonInfo>,
    gathered: &Gathered,
    forges: &[ForgeReport],
    reports: &DaemonReports<'_>,
    found: &Findings,
) {
    let DaemonReports {
        worktrees,
        relay,
        storage,
        one_password,
    } = *reports;
    println!("ot doctor");
    match info {
        Some(info) => {
            println!(
                "  daemon:         running, otd {} pid={} up {}",
                info.version,
                info.pid,
                duration(info.uptime_ms)
            );
            println!("  ot version:     {}", ot_client::version::version());
            println!("  socket:         {}", socket.display());
            println!("  data folder:    {}", info.data_dir);
            match info.schema_version {
                Some(version) => println!("  schema:         migration {version}"),
                None => println!("  schema:         no migration applied"),
            }
            let model = &info.model;
            println!(
                "  model cache:    {} ({})",
                model.dir,
                if model.present {
                    format!("present, {}", bytes(model.size_bytes))
                } else {
                    "missing".to_owned()
                }
            );
            println!(
                "  embedder:       {}; dropped after {} idle",
                if model.loaded {
                    "loaded in memory"
                } else {
                    "not loaded"
                },
                duration(model.idle_drop_ms)
            );
            // Phone pairing (ADR-10, ADR-15): `system.info` reports `pairedDevices` and
            // `phoneAccess`.
            let phones = &info.paired_devices;
            let access = &info.phone_access;
            println!(
                "  phone access:   {}",
                match (&phones.listen, access.enabled, &access.fixed_by) {
                    (Some(listen), _, Some(by)) =>
                        format!("on, listening on {listen} (set by {by})"),
                    (Some(listen), _, None) => format!("on, listening on {listen}"),
                    (None, true, _) => format!(
                        "on but not listening: {}",
                        access
                            .error
                            .as_deref()
                            .unwrap_or("the listener did not start")
                    ),
                    (None, false, _) => "off (turn on with `ot phone-access on`)".to_owned(),
                }
            );
            println!(
                "  paired devices: {}",
                match &phones.listen {
                    Some(listen) if phones.supported => {
                        format!("{} (phones connect to {listen} over TLS)", phones.count)
                    }
                    _ => format!(
                        "{} (phones cannot connect while phone access is off)",
                        phones.count
                    ),
                }
            );
            if let Some(fingerprint) = &phones.fingerprint {
                println!("  tls pin:        sha256:{fingerprint}");
            }
            println!("  PATH:           {}", path_line(&info.path));
            println!("  git:            {}", tool_text(info.git.as_ref()));
            println!("  gh:             {}", tool_text(info.gh.as_ref()));
            println!(
                "  logs:           {}",
                info.log_dir.as_deref().unwrap_or("none (stderr only)")
            );
            if let Some(store) = &info.secret_store {
                println!("  secrets:        {}", secret_store_line(store));
            }
            if let Some(storage) = storage {
                println!("  storage:        {}", storage_line(storage));
            }
            if let Some(worktrees) = worktrees {
                println!("  automation runs: {}", worktree_line(worktrees));
            }
            if let Some(relay) = relay {
                println!("  webhook relay:  {}", relay_line(relay));
            }
            if let Some(status) = one_password {
                println!("  1Password CLI:  {}", one_password_line(status));
            }
        }
        None => {
            println!("  daemon:         not reachable at {}", socket.display());
            if let Some(dir) = socket.parent() {
                println!(
                    "  logs:           {} (if it ever ran here)",
                    dir.join("logs").display()
                );
            }
        }
    }
    if let Some(service) = &gathered.service {
        println!("  service:        {}", service.summary);
    }
    if !gathered.agents.is_empty() {
        println!("  agents:");
        for agent in &gathered.agents {
            println!("    {}", agent_line(agent));
        }
    }
    if !forges.is_empty() {
        println!("  forges:");
        for forge in forges {
            println!("    {}", forge_line(forge).0);
        }
    }
    if let Some(cli) = &gathered.cli {
        println!("  cli tools:");
        for line in cli_lines(cli) {
            println!("    {line}");
        }
    }
    if let Some(mcp) = &gathered.mcp {
        let lines = mcp_lines(mcp);
        if !lines.is_empty() {
            println!("  mcp:");
            for line in lines {
                println!("    {line}");
            }
        }
    }
    for warning in &found.warnings {
        println!("warning: {warning}");
    }
    for problem in &found.problems {
        println!("problem: {problem}");
    }
    println!(
        "{}",
        if found.problems.is_empty() {
            "healthy"
        } else {
            "UNHEALTHY"
        }
    );
}

/// `1h 02m`, `3m 04s`, `12s`, or `250ms`.
pub(crate) fn duration(ms: u64) -> String {
    let secs = ms / 1_000;
    match secs {
        0 => format!("{ms}ms"),
        1..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3_600, secs % 3_600 / 60),
    }
}

/// `357.0 MB`, binary-free: decimal megabytes, which is what Finder shows.
pub(crate) fn bytes(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else {
        format!("{:.1} MB", n / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{AgentAccountIdentity, SettingSource};
    use ot_client::{
        AutomationWorktree, AutomationWorktreeSize, Resolved, ShadowKind, ShellShadow,
        WebhookSenderUpdate,
    };

    use crate::mcp_register::Client;

    use super::*;

    fn forge(
        kind: ForgeKind,
        cli: Option<&str>,
        auth: ForgeAuth,
        repositories: usize,
    ) -> ForgeReport {
        ForgeReport {
            row: ForgeRow {
                kind,
                display_name: kind.display_name().to_owned(),
                cli: cli.map(str::to_owned),
                version: cli.map(|_| "2.60.1".to_owned()),
                authenticated: auth,
                account: matches!(auth, ForgeAuth::Yes).then(|| "octo".to_owned()),
                reason: None,
                needs_credential: kind == ForgeKind::Bitbucket,
                credential_set: false,
                credential_reference: None,
                enabled: Resolved {
                    value: true,
                    source: SettingSource::Default,
                },
            },
            repositories,
        }
    }

    #[test]
    fn a_missing_screen_recording_grant_warns_only_with_an_approved_verify_list() {
        let warning =
            screen_recording_finding(PermissionState::NotGranted, true).unwrap_or_default();
        assert!(
            warning.contains("Screen Recording is not granted"),
            "{warning}"
        );
        assert!(
            warning.contains(&format!(
                "switch on OpenThrottle in {}",
                ot_permissions::SCREEN_RECORDING_PANE
            )),
            "{warning}"
        );
        assert!(warning.contains("Reset and ask"), "{warning}");
        assert!(
            warning.contains(&ot_permissions::restart_otd_command()),
            "{warning}"
        );
        assert!(
            warning.contains("interrupts running loops and chats"),
            "{warning}"
        );
        assert!(warning.contains("must still be granted"), "{warning}");
        assert!(
            warning.contains(&format!(
                "tccutil reset ScreenCapture {}",
                ot_permissions::BUNDLE_ID
            )),
            "{warning}"
        );
        assert_eq!(
            screen_recording_finding(PermissionState::NotGranted, false),
            None
        );
        assert_eq!(
            screen_recording_finding(PermissionState::Granted, true),
            None
        );
        assert_eq!(
            screen_recording_finding(PermissionState::NotApplicable, true),
            None
        );
    }

    #[test]
    fn the_screen_recording_state_is_read_from_its_row() {
        let rows = [PermissionStatus {
            permission: Permission::ScreenRecording,
            state: PermissionState::NotGranted,
        }];
        assert_eq!(
            screen_recording_state(&rows),
            Some(PermissionState::NotGranted)
        );
        assert_eq!(screen_recording_state(&[]), None);
    }

    #[test]
    fn a_signed_in_forge_is_ok_with_its_repository_count() {
        let (line, warning) = forge_line(&forge(ForgeKind::GitHub, Some("gh"), ForgeAuth::Yes, 3));
        assert_eq!(
            line,
            "ok   GitHub: gh 2.60.1, signed in as octo (3 repositories)"
        );
        assert_eq!(warning, None);
    }

    #[test]
    fn a_signed_out_forge_warns_only_when_a_repository_uses_it() {
        let used = forge(ForgeKind::GitLab, Some("glab"), ForgeAuth::No, 1);
        let (line, warning) = forge_line(&used);
        assert_eq!(
            line,
            "warn GitLab: glab 2.60.1, not authenticated: run `glab auth login` (1 repository)"
        );
        assert!(warning.is_some());
        let unused = forge(ForgeKind::GitLab, Some("glab"), ForgeAuth::No, 0);
        let (line, warning) = forge_line(&unused);
        assert!(line.starts_with("--   GitLab"), "{line}");
        assert_eq!(warning, None);
    }

    #[test]
    fn a_missing_cli_is_informational_unless_used_and_a_disabled_forge_says_so() {
        let (line, warning) =
            forge_line(&forge(ForgeKind::AzureDevOps, None, ForgeAuth::Unknown, 0));
        assert_eq!(line, "--   Azure DevOps: not installed (no repositories)");
        assert_eq!(warning, None);
        let (_, warning) = forge_line(&forge(ForgeKind::AzureDevOps, None, ForgeAuth::Unknown, 2));
        assert!(warning.is_some());
        let mut off = forge(ForgeKind::GitHub, Some("gh"), ForgeAuth::Yes, 0);
        off.row.enabled.value = false;
        let (line, _) = forge_line(&off);
        assert!(line.contains("disabled"), "{line}");
    }

    fn agent(id: &str, installed: bool, account: AgentAccount) -> AgentStatus {
        AgentStatus {
            id: id.to_owned(),
            name: id.to_owned(),
            installed,
            path: installed.then(|| format!("/bin/{id}")),
            version: installed.then(|| "1.2.3".to_owned()),
            login: account.login(),
            account,
            override_env: Some(format!("OT_{}_BIN", id.to_uppercase())),
            install: None,
            unavailable: None,
            install_method: None,
            update_command: None,
            latest_version: None,
        }
    }

    fn info(source: PathSource, git: bool, gh: bool) -> DaemonInfo {
        let dir = std::env::temp_dir().display().to_string();
        DaemonInfo {
            takes_secrets: true,
            version: ot_client::version::version(),
            pid: 1,
            started_at: ot_client::domain::UnixMillis::now(),
            uptime_ms: 0,
            data_dir: dir.clone(),
            schema_version: Some(1),
            log_dir: Some(dir.clone()),
            model: ot_client::ModelCacheInfo {
                dir,
                present: true,
                size_bytes: 0,
                loaded: false,
                idle_drop_ms: 0,
            },
            paired_devices: ot_client::PairedDevices {
                supported: false,
                count: 0,
                fingerprint: None,
                listen: None,
            },
            phone_access: ot_client::PhoneAccess::default(),
            path: PathInfo {
                effective: "/usr/bin".to_owned(),
                source,
                ..PathInfo::default()
            },
            git: git.then(|| "/usr/bin/git".to_owned()),
            gh: gh.then(|| "/opt/homebrew/bin/gh".to_owned()),
            login_shell: Some("/bin/zsh".to_owned()),
            track: ot_client::version::Track::Dev,
            install_method: ot_client::version::InstallMethod::Source,
            secret_store: Some(ot_client::SecretStoreInfo {
                name: "Windows Credential Manager".to_owned(),
                error: None,
            }),
        }
    }

    #[test]
    fn a_secret_store_that_does_not_answer_warns_with_the_reason() {
        let mut info = info(PathSource::LoginShell, true, true);
        assert!(daemon_found(&info, &[]).warnings.is_empty());
        assert_eq!(
            info.secret_store.as_ref().map(secret_store_line).as_deref(),
            Some("Windows Credential Manager, answers")
        );
        if let Some(store) = &mut info.secret_store {
            store.error = Some("no sign-in session".to_owned());
        }
        let found = daemon_found(&info, &[]);
        assert!(found.problems.is_empty());
        assert!(
            found.warnings.len() == 1 && found.warnings[0].contains("no sign-in session"),
            "{found:?}"
        );
    }

    fn daemon_found(info: &DaemonInfo, agents: &[AgentStatus]) -> Findings {
        let mut found = Findings::default();
        daemon_findings(&mut found, info, Path::new("/nonexistent/otd.sock"), agents);
        found
    }

    fn missing_claude() -> Vec<AgentStatus> {
        vec![agent(
            "claude",
            false,
            AgentAccount::unattributed(UnattributedReason::ProbeFailed),
        )]
    }

    #[test]
    fn a_missing_agent_with_a_fallback_path_warns_with_the_fix() {
        for source in [
            PathSource::LastGood,
            PathSource::Static,
            PathSource::Inherited,
        ] {
            let found = daemon_found(&info(source, true, true), &missing_claude());
            let warning = found.warnings.join("\n");
            assert!(
                warning.contains(source.as_str())
                    && warning.contains("claude")
                    && warning.contains("run `ot path add <dir>`")
                    && warning.contains("click Refresh"),
                "{warning}"
            );
            assert!(found.problems.is_empty(), "{:?}", found.problems);
        }
    }

    #[test]
    fn a_slow_shell_is_named_with_its_time_and_the_matching_fix() {
        let mut daemon = info(PathSource::Static, true, true);
        daemon.path.shell = Some("/bin/zsh".to_owned());
        daemon.path.shell_ms = Some(10_003);
        daemon.path.shell_failure = Some(ShellFailure::TimedOut);
        daemon.path.retry_pending = true;
        let warning = daemon_found(&daemon, &missing_claude()).warnings.join("\n");
        assert!(
            warning.contains("(/bin/zsh took 10.0s and was stopped)"),
            "{warning}"
        );
        assert!(warning.contains("slim your shell's rc files"), "{warning}");
        assert!(warning.contains("keeps asking the shell"), "{warning}");

        daemon.path.shell_failure = Some(ShellFailure::Failed);
        daemon.path.retry_pending = false;
        let warning = daemon_found(&daemon, &missing_claude()).warnings.join("\n");
        assert!(warning.contains("exited with an error"), "{warning}");
        assert!(warning.contains("work without a terminal"), "{warning}");
    }

    #[test]
    fn a_missing_model_names_the_fetch_command_first_then_the_manual_route() {
        let mut daemon = info(PathSource::LoginShell, true, true);
        daemon.model.present = false;
        daemon.model.dir = "/models/nomic".to_owned();
        let found = daemon_found(&daemon, &[]);
        let warning = found.warnings.join("\n");
        for part in [
            "nomic-embed-text-v1.5",
            "/models/nomic",
            "full-text only",
            "ot model fetch",
            "onnx/model_quantized.onnx",
            "tokenizer.json",
            "https://huggingface.co/nomic-ai/nomic-embed-text-v1.5",
            "OTD_MODEL_DIR",
            "restart otd",
        ] {
            assert!(warning.contains(part), "{part:?} missing from {warning}");
        }
        assert!(
            warning.find("ot model fetch") < warning.find("onnx/model_quantized.onnx"),
            "{warning}"
        );
        assert!(found.problems.is_empty(), "{:?}", found.problems);

        daemon.model.present = true;
        assert!(daemon_found(&daemon, &[]).warnings.is_empty());
    }

    #[test]
    fn a_missing_agent_is_quiet_when_the_login_shell_answered_or_none_is_missing() {
        let found = daemon_found(&info(PathSource::LoginShell, true, true), &missing_claude());
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
        let found = daemon_found(&info(PathSource::Static, true, true), &[]);
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    }

    #[test]
    fn a_missing_git_is_a_problem_and_a_missing_gh_a_warning() {
        let found = daemon_found(&info(PathSource::LoginShell, false, false), &[]);
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        assert!(
            found.problems[0].starts_with("git is not"),
            "{:?}",
            found.problems
        );
        assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
        assert!(
            found.warnings[0].starts_with("gh is not"),
            "{:?}",
            found.warnings
        );
        let found = daemon_found(&info(PathSource::LoginShell, true, true), &[]);
        assert!(found.problems.is_empty() && found.warnings.is_empty());
    }

    #[test]
    fn the_path_line_names_the_source_and_extra_path() {
        let mut path = info(PathSource::LastGood, true, true).path;
        assert_eq!(path_line(&path), "from last_good (`ot path show`)");
        path.extra_path_applied = true;
        assert!(path_line(&path).contains("last_good, extra_path applied"));
        assert_eq!(tool_text(None), "not found");
        assert_eq!(tool_text(Some(&"/usr/bin/git".to_owned())), "/usr/bin/git");
    }

    fn link(name: &str, dir: &str, state: LinkState) -> LinkStatus {
        LinkStatus {
            name: name.to_owned(),
            dir: dir.to_owned(),
            path: format!("{dir}/{name}"),
            state,
            target: None,
            dir_on_path: true,
            shadowed_by: None,
        }
    }

    fn cli(in_bundle: bool, links: Vec<LinkStatus>) -> CliStatus {
        CliStatus {
            in_bundle,
            bundle_dir: "/Applications/OpenThrottle.app/Contents/MacOS".to_owned(),
            default_dir: "/home/me/.local/bin".to_owned(),
            links,
            shell_shadows: Vec::new(),
        }
    }

    fn cli_found(status: &CliStatus) -> Findings {
        let mut found = Findings::default();
        cli_findings(&mut found, status);
        found
    }

    #[test]
    fn bundled_links_are_clean_and_shown() {
        let status = cli(
            true,
            vec![
                link("ot", "/home/me/.local/bin", LinkState::Linked),
                link("ot-mcp", "/home/me/.local/bin", LinkState::Linked),
                link("ot", "/usr/local/bin", LinkState::Missing),
                link("ot-mcp", "/usr/local/bin", LinkState::Missing),
            ],
        );
        let found = cli_found(&status);
        assert!(found.warnings.is_empty() && found.problems.is_empty());
        let lines = cli_lines(&status);
        assert!(
            lines[0].contains("/home/me/.local/bin/ot is the bundled one"),
            "{lines:?}"
        );
        assert!(
            lines[1].contains("/home/me/.local/bin/ot-mcp is the bundled one"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_shadowed_or_foreign_link_warns() {
        let mut shadowed = link("ot", "/home/me/.local/bin", LinkState::Linked);
        shadowed.shadowed_by = Some("/opt/homebrew/bin/ot".to_owned());
        let status = cli(
            true,
            vec![
                shadowed,
                link("ot-mcp", "/home/me/.local/bin", LinkState::Foreign),
            ],
        );
        let found = cli_found(&status);
        assert_eq!(found.warnings.len(), 2, "{:?}", found.warnings);
        assert!(found.warnings[0].contains("shadowed by /opt/homebrew/bin/ot"));
        assert!(found.warnings[1].contains("not the bundled ot-mcp"));
        assert!(found.problems.is_empty());
        assert!(cli_lines(&status)[0].contains("shadowed by /opt/homebrew/bin/ot"));
    }

    fn shadows(file: Option<&str>) -> Vec<cli_tools::ShellShadowStatus> {
        let path = PathInfo {
            shell: Some("/bin/zsh".to_owned()),
            shadowed: vec![
                ShellShadow {
                    name: "ot".to_owned(),
                    kind: ShadowKind::Alias,
                    file: file.map(str::to_owned),
                },
                ShellShadow {
                    name: "ot-mcp".to_owned(),
                    kind: ShadowKind::Function,
                    file: None,
                },
            ],
            ..PathInfo::default()
        };
        cli_tools::shell_shadows(&path)
    }

    #[test]
    fn a_shell_alias_or_function_named_ot_warns_with_where_and_the_fix() {
        let mut status = cli(
            true,
            vec![link("ot", "/home/me/.local/bin", LinkState::Linked)],
        );
        status.shell_shadows = shadows(Some("/home/me/.zshrc"));
        let found = cli_found(&status);
        assert_eq!(found.warnings.len(), 2, "{:?}", found.warnings);
        let alias = &found.warnings[0];
        assert!(alias.starts_with("ot is a shell alias (defined in /home/me/.zshrc)"));
        assert!(alias.contains("Remove or rename it, then open a new shell"));
        assert!(alias.contains("`command ot` runs the real one meanwhile"));
        // No file found: the usual ones for the shell are named.
        let function = &found.warnings[1];
        assert!(
            function.starts_with("ot-mcp is a shell function (look in ~/.zshrc or ~/.zprofile)")
        );
        assert!(found.problems.is_empty());

        let lines = cli_lines(&status);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("shadowed by a shell alias in /home/me/.zshrc"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("ot-mcp") && l.contains("shell function"))
        );
    }

    #[test]
    fn a_shell_shadow_warns_from_a_dev_build_too() {
        let mut status = cli(false, vec![]);
        status.shell_shadows = shadows(None);
        assert_eq!(cli_found(&status).warnings.len(), 2);
        assert!(cli_lines(&status)[0].contains("not running from an OpenThrottle.app bundle"));
    }

    #[test]
    fn unknown_shell_findings_say_nothing() {
        let status = cli(
            true,
            vec![link("ot", "/home/me/.local/bin", LinkState::Linked)],
        );
        assert!(cli_found(&status).warnings.is_empty());
        assert_eq!(cli_lines(&status).len(), 2);
    }

    #[test]
    fn the_rc_hint_follows_the_shell() {
        for (shell, hint) in [
            ("/bin/bash", "~/.bashrc or ~/.bash_profile"),
            ("/opt/homebrew/bin/fish", "~/.config/fish/config.fish"),
            ("/bin/tcsh", "your shell's rc files"),
        ] {
            let path = PathInfo {
                shell: Some(shell.to_owned()),
                shadowed: vec![ShellShadow {
                    name: "ot".to_owned(),
                    kind: ShadowKind::Function,
                    file: None,
                }],
                ..PathInfo::default()
            };
            assert!(
                cli_tools::shell_shadows(&path)[0].message.contains(hint),
                "{shell}"
            );
        }
    }

    #[test]
    fn a_linked_dir_off_the_path_warns() {
        let mut off = link("ot", "/home/me/.local/bin", LinkState::Linked);
        off.dir_on_path = false;
        let found = cli_found(&cli(true, vec![off]));
        assert!(
            found.warnings[0].contains("not on the daemon's PATH"),
            "{:?}",
            found.warnings
        );
    }

    #[test]
    fn a_dev_build_says_so_and_never_warns() {
        let status = cli(
            false,
            vec![link("ot", "/home/me/.local/bin", LinkState::Foreign)],
        );
        let found = cli_found(&status);
        assert!(found.warnings.is_empty() && found.problems.is_empty());
        assert!(cli_lines(&status)[0].contains("not running from an OpenThrottle.app bundle"));
    }

    fn client(client: Client, state: State, command: Option<&str>) -> ClientStatus {
        ClientStatus {
            client,
            state,
            cli: Some("/bin/x".to_owned()),
            command: command.map(str::to_owned),
            agent_client_id: None,
            error: None,
        }
    }

    fn mcp(in_bundle: bool, clients: Vec<ClientStatus>) -> McpStatus {
        McpStatus {
            expected: "/Applications/OpenThrottle.app/Contents/MacOS/ot-mcp".to_owned(),
            in_bundle,
            clients,
        }
    }

    fn mcp_found(status: &McpStatus) -> Findings {
        let mut found = Findings::default();
        mcp_findings(&mut found, status);
        found
    }

    #[test]
    fn mcp_states_map_to_severities() {
        let status = mcp(
            true,
            vec![
                client(Client::Claude, State::NotConnected, None),
                client(
                    Client::Codex,
                    State::Stale,
                    Some("/Old/OpenThrottle.app/Contents/MacOS/ot-mcp"),
                ),
            ],
        );
        let found = mcp_found(&status);
        assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
        assert!(found.warnings[0].contains("claude is not connected"));
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        assert!(found.problems[0].contains("codex") && found.problems[0].contains("/Old/"));

        let quiet = mcp(
            true,
            vec![
                client(Client::Claude, State::Customised, Some("/x/ot-mcp")),
                client(Client::Codex, State::ClientMissing, None),
            ],
        );
        let found = mcp_found(&quiet);
        assert!(found.warnings.is_empty() && found.problems.is_empty());
        let lines = mcp_lines(&quiet);
        assert_eq!(lines, vec!["claude  customised (/x/ot-mcp)".to_owned()]);
    }

    #[test]
    fn mcp_outside_a_bundle_shows_the_state_without_warning() {
        let status = mcp(
            false,
            vec![
                client(Client::Claude, State::NotConnected, None),
                client(Client::Codex, State::Stale, Some("/x")),
            ],
        );
        let found = mcp_found(&status);
        assert!(found.warnings.is_empty() && found.problems.is_empty());
        let lines = mcp_lines(&status);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines[0].starts_with("claude  not connected")
                && lines[0].contains("not running from an app bundle")
        );
        assert!(
            lines[2].starts_with("registrations are not judged"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_first_run_gets_one_install_hint_instead_of_one_per_client() {
        let first = mcp(
            true,
            vec![
                client(Client::Claude, State::NotConnected, None),
                client(Client::Codex, State::NotConnected, None),
            ],
        );
        let found = mcp_found(&first);
        assert_eq!(
            found.warnings,
            vec!["no agent can reach OpenThrottle yet: run `ot mcp install`".to_owned()]
        );
        assert!(found.problems.is_empty());

        // One client already connected: not a first run, so the per-client warning stays.
        let later = mcp(
            true,
            vec![
                client(Client::Claude, State::Connected, Some("/x/ot-mcp")),
                client(Client::Codex, State::NotConnected, None),
            ],
        );
        let found = mcp_found(&later);
        assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
        assert!(found.warnings[0].contains("ot mcp install --client codex"));

        // No client CLI installed at all: there is nothing to install into.
        let none = mcp(
            true,
            vec![
                client(Client::Claude, State::ClientMissing, None),
                client(Client::Codex, State::ClientMissing, None),
            ],
        );
        assert!(mcp_found(&none).warnings.is_empty());
    }

    #[test]
    fn a_first_run_outside_a_bundle_still_names_the_next_step() {
        let status = mcp(
            false,
            vec![
                client(Client::Claude, State::NotConnected, None),
                client(Client::Codex, State::ClientMissing, None),
            ],
        );
        let found = mcp_found(&status);
        assert!(found.warnings.is_empty() && found.problems.is_empty());
        let lines = mcp_lines(&status);
        assert_eq!(
            lines.last().map(String::as_str),
            Some("next: no agent can reach OpenThrottle yet: run `ot mcp install`"),
            "{lines:?}"
        );
    }

    #[test]
    fn one_password_is_quiet_until_it_is_set_up_and_unusable() {
        let told = |status: &OnePasswordStatus| {
            let mut found = Findings::default();
            one_password_findings(&mut found, status);
            (found.problems.len(), found.warnings.len())
        };
        let mut status = OnePasswordStatus::default();
        assert_eq!(one_password_line(&status), "not set up (op not installed)");
        assert_eq!(told(&status), (0, 0));

        status.set_up = true;
        status.mode = Some(ot_client::OnePasswordMode::ServiceAccount);
        status.problem = Some("no service account token is saved".to_owned());
        assert_eq!(
            one_password_line(&status),
            "service account, op not installed, 0 references"
        );
        assert_eq!(told(&status), (1, 0));

        status.problem = None;
        status.op_installed = true;
        status.op_version = Some("2.30.3".to_owned());
        status.references = 1;
        status.token_source = Some(OnePasswordTokenSource::Saved);
        assert_eq!(
            one_password_line(&status),
            "service account, token saved, op 2.30.3, 1 reference"
        );
        assert_eq!(told(&status), (0, 0));
        status.last_failure = Some(ot_client::OnePasswordFailure {
            at: ot_client::domain::UnixMillis(1),
            message: "1Password did not answer".to_owned(),
        });
        assert_eq!(told(&status), (0, 1));
    }

    #[test]
    fn findings_combine_and_the_json_shapes_are_stable() {
        let gathered = Gathered {
            agents: missing_claude(),
            cli: Some(cli(
                true,
                vec![link("ot", "/home/me/.local/bin", LinkState::Foreign)],
            )),
            mcp: Some(mcp(
                true,
                vec![client(Client::Claude, State::NotConnected, None)],
            )),
            ..Gathered::default()
        };
        let found = findings(
            Some(&info(PathSource::Static, true, false)),
            Path::new("/nonexistent/otd.sock"),
            &gathered,
        );
        // PATH, gh, cli and mcp warnings; no problem.
        assert_eq!(found.warnings.len(), 4, "{:?}", found.warnings);
        assert!(found.problems.is_empty(), "{:?}", found.problems);

        let daemon = serde_json::to_value(info(PathSource::Static, true, false)).expect("json");
        assert_eq!(daemon["path"]["source"], "static");
        assert_eq!(daemon["git"], "/usr/bin/git");
        assert!(daemon["gh"].is_null());
        let cli = serde_json::to_value(&gathered.cli).expect("json");
        assert_eq!(cli["inBundle"], true);
        let mcp = serde_json::to_value(&gathered.mcp).expect("json");
        assert_eq!(mcp["clients"][0]["state"], "not_connected");
    }

    #[test]
    fn an_unreachable_daemon_still_reports_the_local_checks() {
        let gathered = Gathered {
            mcp: Some(mcp(
                true,
                vec![client(Client::Claude, State::Stale, Some("/Old/ot-mcp"))],
            )),
            ..Gathered::default()
        };
        let found = findings(None, Path::new("/nonexistent/otd.sock"), &gathered);
        assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
    }

    fn worktree(dirty: bool, unpushed: bool) -> AutomationWorktree {
        use ot_client::domain::{
            AutomationId, AutomationRunId, AutomationRunStatus, CheckoutId, RepositoryId,
            UnixMillis,
        };
        AutomationWorktree {
            checkout_id: CheckoutId::new_v7(),
            path: "/w".to_owned(),
            branch: None,
            repository_id: RepositoryId::new_v7(),
            repository_name: "apex".to_owned(),
            automation_id: AutomationId::new_v7(),
            automation_name: None,
            run_id: AutomationRunId::new_v7(),
            run_status: AutomationRunStatus::Completed,
            run_at: UnixMillis(0),
            chat_id: None,
            state: ot_client::AutomationWorktreeState::Clean,
            dirty,
            unpushed,
            in_use: false,
            thread_checkout_ids: Vec::new(),
        }
    }

    #[test]
    fn automation_worktrees_are_counted_with_their_size_and_unsafe_work() {
        assert_eq!(worktree_line(&AutomationWorktreeSummary::default()), "none");
        let rows = [
            worktree(false, false),
            worktree(true, false),
            worktree(false, true),
        ];
        let sizes: Vec<AutomationWorktreeSize> = rows
            .iter()
            .map(|w| AutomationWorktreeSize {
                checkout_id: w.checkout_id,
                bytes: Some(500_000_000),
                capped: false,
            })
            .collect();
        let summary = summarize_automation_worktrees(&rows, &sizes);
        assert_eq!(
            (
                summary.total,
                summary.dirty,
                summary.unpushed,
                summary.size_bytes
            ),
            (3, 1, 1, 1_500_000_000)
        );
        assert_eq!(
            worktree_line(&summary),
            "3 worktrees, 1.5 GB, 1 with uncommitted changes, 1 with unpushed commits"
        );
        // A size that was not measured makes the total a lower bound.
        let partial = summarize_automation_worktrees(&rows, &sizes[..2]);
        assert!(worktree_line(&partial).starts_with("3 worktrees, at least 1.0 GB"));
        let clean = summarize_automation_worktrees(&rows[..1], &sizes[..1]);
        assert_eq!(worktree_line(&clean), "1 worktree, 500.0 MB, all clean");
    }

    fn relay_status(connected: bool) -> WebhookRelayStatus {
        WebhookRelayStatus {
            url: "https://relay.example".to_owned(),
            connected,
            error: (!connected).then(|| "the relay could not be reached".to_owned()),
            ..WebhookRelayStatus::default()
        }
    }

    #[test]
    fn an_idle_or_disconnected_relay_is_quiet_without_webhook_automations() {
        let down = relay_report(relay_status(false), 0);
        assert!(relay_findings(&down).is_empty(), "{down:?}");
        assert!(relay_line(&down).ends_with("no webhook automations"));
        let idle = relay_report(
            WebhookRelayStatus {
                idle: true,
                error: None,
                ..relay_status(false)
            },
            0,
        );
        assert!(relay_findings(&idle).is_empty(), "{idle:?}");
        assert_eq!(
            relay_line(&idle),
            "not in use (https://relay.example), no webhook automations"
        );
    }

    #[test]
    fn a_webhook_automation_warns_on_a_disconnected_relay() {
        let down = relay_findings(&relay_report(relay_status(false), 2));
        assert!(down[0].contains("could not be reached"), "{down:?}");
        assert!(relay_findings(&relay_report(relay_status(true), 2)).is_empty());
        // The first pull is still open: not yet a fault.
        let mut starting = relay_status(false);
        starting.error = None;
        let starting = relay_report(starting, 1);
        assert!(relay_findings(&starting).is_empty());
        assert!(relay_line(&starting).starts_with("connecting to"));
    }

    #[test]
    fn the_relay_report_names_automations_and_gaps_but_no_token_or_secret() {
        let mut status = relay_status(true);
        status.gap = Some(WebhookRelayGap {
            expired: 3,
            dropped: 4,
            at: None,
        });
        status.sender_updates = vec![WebhookSenderUpdate {
            automation_id: AutomationId::new_v7(),
            name: "Triage issues".to_owned(),
            url: Some("https://relay.example/h/TOKEN-VALUE".to_owned()),
            secret: Some("SECRET-VALUE".to_owned()),
        }];
        let relay = relay_report(status, 1);
        let warnings = relay_findings(&relay);
        assert!(warnings[0].contains("3 expired, 4 dropped"), "{warnings:?}");
        assert!(warnings[1].contains("Triage issues"), "{warnings:?}");

        // Everything `run` prints of the relay: the line, the warnings and the JSON value.
        let json = serde_json::to_string(&relay).expect("json");
        assert!(json.contains("Triage issues"), "{json}");
        let printed = format!("{}\n{}\n{json}", relay_line(&relay), warnings.join("\n"));
        for hidden in ["TOKEN-VALUE", "SECRET-VALUE", "/h/"] {
            assert!(!printed.contains(hidden), "{hidden} in {printed}");
        }
    }

    #[test]
    fn a_missing_cli_says_how_to_install_and_the_override() {
        let line = agent_line(&agent(
            "codex",
            false,
            AgentAccount::unattributed(UnattributedReason::ProbeFailed),
        ));
        assert!(
            line.contains("not installed") && line.contains("OT_CODEX_BIN"),
            "{line}"
        );
    }

    #[test]
    fn a_logged_out_cli_says_which_command_logs_in() {
        for (id, fix) in [
            ("codex", "run `codex login`"),
            ("claude", "run `claude auth login`"),
            ("antigravity", "run `agy` and sign in"),
            ("cursor", "run `cursor-agent login`"),
            ("grok", "run `grok login`"),
        ] {
            let line = agent_line(&agent(
                id,
                true,
                AgentAccount::unattributed(UnattributedReason::NotLoggedIn),
            ));
            assert!(line.contains(&format!("not logged in: {fix}")), "{line}");
        }
    }

    #[test]
    fn a_logged_in_cli_shows_the_credential_kind_and_plan() {
        let who = AgentAccountIdentity {
            provider: "claude".to_owned(),
            external_account_id: "o:e".to_owned(),
            credential_kind: CredentialKind::Subscription,
            email: None,
            org_id: None,
            org_name: None,
            plan: Some("max".to_owned()),
        };
        let line = agent_line(&agent("claude", true, AgentAccount::Identified(who)));
        assert!(
            line.contains("logged in (subscription, max)") && line.contains("1.2.3"),
            "{line}"
        );
    }
}
