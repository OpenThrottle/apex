//! macOS and Windows: the status item's "Claude Code not found" (D6). Once the daemon is online, the packaged
//! app runs its bundled `ot doctor --json` and reads whether the daemon found the `claude` agent and
//! where its PATH came from. While Claude Code is missing the status item shows an entry that
//! explains it and offers Restart Daemon. A port of the frozen SwiftUI app's `ClaudeCodeWatch`
//! (`CommandLineTools.swift`).
//!
//! The daemon's `agents.list` (the report's `agents`) is what decides it; a fallback PATH alone
//! never does. Outside a packaged bundle (`cargo run`, `dx serve`) there is no bundled `ot`, so
//! nothing is looked up and the entry never shows.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::daemon_health::ClaudeCode;

#[derive(Deserialize)]
struct Report {
    agents: Vec<Agent>,
    daemon: Option<Daemon>,
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    installed: bool,
}

#[derive(Deserialize)]
struct Daemon {
    path: DaemonPath,
}

#[derive(Deserialize)]
struct DaemonPath {
    source: String,
}

/// Read `ot doctor --json`'s stdout. Anything unreadable, or a report without the claude agent,
/// is `Unknown`, which shows nothing.
pub(crate) fn parse(stdout: &[u8]) -> ClaudeCode {
    let Ok(report) = serde_json::from_slice::<Report>(stdout) else {
        return ClaudeCode::Unknown;
    };
    match report.agents.iter().find(|agent| agent.id == "claude") {
        None => ClaudeCode::Unknown,
        Some(claude) if claude.installed => ClaudeCode::Found,
        Some(_) => ClaudeCode::Missing {
            source: report.daemon.map(|daemon| daemon.path.source),
        },
    }
}

/// The dialog's text: where the daemon's PATH came from, then the fix.
pub(crate) fn explanation(source: Option<&str>) -> String {
    let origin = match source {
        Some("login_shell") => {
            "The daemon took its PATH from your login shell, and claude is not on it."
        }
        Some("last_good") => {
            "Your login shell could not be asked this time, so the daemon used the last PATH it \
             reported, and claude is not on it."
        }
        Some("static") => {
            "Your login shell could not be asked, so the daemon used a built-in PATH, which does \
             not include claude."
        }
        Some("inherited") => {
            "The daemon kept the PATH it was started with, and claude is not on it."
        }
        _ => "The daemon could not find claude on its PATH.",
    };
    format!(
        "{origin}\n\nIf claude is installed, add its folder with:\n\not path add <dir>\n\nthen \
         choose Restart Daemon. Install the command-line tools in Settings to get ot in Terminal."
    )
}

/// The bundled `ot`, when this executable runs from a packaged app that carries one.
pub(crate) fn bundled_ot() -> Option<PathBuf> {
    let exe = ot_platform::files::canonicalize(&std::env::current_exe().ok()?).ok()?;
    // <bundle>/Contents/MacOS/<exe>, with `ot` beside it.
    ot_platform::program::find_in(exe.parent()?, "ot".as_ref())
}

/// Run `ot doctor --json` and read it. Blocking: call it off the main thread. Exit status 1 only
/// means the doctor found a problem; the JSON is still on stdout.
pub(crate) fn look(ot: &std::path::Path) -> ClaudeCode {
    let mut command = Command::new(ot);
    command
        .args(["doctor", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    match ot_platform::process::no_window(&mut command).output() {
        Ok(out) => parse(&out.stdout),
        Err(err) => {
            eprintln!("ot-app: could not run {}: {err}", ot.display());
            ClaudeCode::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_claude_carries_the_path_source() {
        let report = br#"{"ok": false, "daemon": {"path": {"source": "static"}},
            "agents": [{"id": "codex", "installed": true}, {"id": "claude", "installed": false}]}"#;
        assert_eq!(
            parse(report),
            ClaudeCode::Missing {
                source: Some("static".to_owned())
            }
        );
        // An unreachable daemon reports `daemon: null`.
        let report = br#"{"daemon": null, "agents": [{"id": "claude", "installed": false}]}"#;
        assert_eq!(parse(report), ClaudeCode::Missing { source: None });
    }

    #[test]
    fn found_absent_or_unreadable() {
        let found = br#"{"daemon": null, "agents": [{"id": "claude", "installed": true}]}"#;
        assert_eq!(parse(found), ClaudeCode::Found);
        let absent = br#"{"daemon": null, "agents": [{"id": "codex", "installed": false}]}"#;
        assert_eq!(parse(absent), ClaudeCode::Unknown);
        assert_eq!(parse(b"ot: cannot reach the daemon"), ClaudeCode::Unknown);
    }

    #[test]
    fn the_explanation_names_the_source_then_the_fix() {
        let text = explanation(Some("login_shell"));
        assert!(text.starts_with("The daemon took its PATH from your login shell"));
        assert!(text.contains("ot path add <dir>"));
        assert!(explanation(None).starts_with("The daemon could not find claude"));
        assert!(explanation(Some("new")).starts_with("The daemon could not find claude"));
    }
}
