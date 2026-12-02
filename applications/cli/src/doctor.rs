//! `ot doctor`: what to ask a user to run first (ADR-21).

use std::path::Path;

use clap::Parser;
use ot_client::domain::{
    AgentAccount, AgentStatus, CredentialKind, LoginStatus, UnattributedReason,
};
use ot_client::{DaemonInfo, OtApiClient};
use serde_json::json;

use crate::daemon::{Where, probe};

#[derive(Debug, Parser)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// Machine-readable output: one JSON object with `ok`, `problems`, `warnings`, `socket` and
    /// `daemon` (the daemon's `system.info`, or null) and `agents` (`agents.list`: empty when the
    /// daemon is unreachable).
    #[arg(long)]
    json: bool,
}

/// What is wrong, split by whether it fails the check.
#[derive(Debug, Default)]
struct Findings {
    problems: Vec<String>,
    warnings: Vec<String>,
}

fn findings(info: Option<&DaemonInfo>, socket: &Path) -> Findings {
    let mut found = Findings::default();
    let Some(info) = info else {
        found
            .problems
            .push("the daemon is not reachable; start it with `ot daemon start`".to_owned());
        return found;
    };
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
    if !info.model.present {
        found.warnings.push(format!(
            "the embedding model is not in {}; search is full-text only",
            info.model.dir
        ));
    }
    found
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

const AGENTS_WAIT: std::time::Duration = std::time::Duration::from_secs(25);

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
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(socket)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777)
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
    let found = findings(info.as_ref(), &socket);
    let ok = found.problems.is_empty();

    if args.json {
        let report = json!({
            "ok": ok,
            "problems": found.problems,
            "warnings": found.warnings,
            "socket": socket.display().to_string(),
            "daemon": info,
            "agents": agents,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&socket, info.as_ref(), &agents, &found);
    }
    if ok {
        Ok(())
    } else {
        std::process::exit(1);
    }
}

fn print_report(
    socket: &Path,
    info: Option<&DaemonInfo>,
    agents: &[AgentStatus],
    found: &Findings,
) {
    println!("ot doctor");
    match info {
        Some(info) => {
            println!(
                "  daemon:         running, otd {} pid={} up {}",
                info.version,
                info.pid,
                duration(info.uptime_ms)
            );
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
            println!(
                "  logs:           {}",
                info.log_dir.as_deref().unwrap_or("none (stderr only)")
            );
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
    if !agents.is_empty() {
        println!("  agents:");
        for agent in agents {
            println!("    {}", agent_line(agent));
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
fn bytes(n: u64) -> String {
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
    use ot_client::domain::AgentAccountIdentity;

    use super::*;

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
