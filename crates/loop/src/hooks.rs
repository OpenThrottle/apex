//! Agent hooks: the run registers `ot hook <event>` in its worktree's Claude settings, and the
//! hook reports back to the daemon (`run.hookEvent`), which puts the event in the plan output.
//!
//! The settings go in `.claude/settings.local.json` inside the run's worktree, not the user's
//! settings and not `.claude/settings.json`, which a repository often tracks (this one does):
//! writing that would dirty a tracked file and leak into the task commits. The local file is kept
//! out of every commit and stash by an exclude pathspec ([`MANAGED_EXCLUDE`]).

use std::path::{Path, PathBuf};

use ot_store::domain::{OutputChunk, RunId};
use ot_store::{Store, StoreError};
use serde_json::{Value, json};

/// The environment variable that carries the run id to the agent, and so to its hooks.
pub const RUN_ID_ENV: &str = "OT_RUN_ID";

/// The variable a loop's attempt gives its processes with the loop's id (OT plan 01a25266): the
/// parent `ot-mcp` names when the agent delegates a loop or chain.
pub const LOOP_ID_ENV: &str = "OT_LOOP_ID";
/// The environment variable that tells `ot` where the daemon's socket is.
pub const SOCKET_ENV: &str = "OTD_SOCKET";

/// The hook events registered, as (Claude's event name, `ot hook` argument).
pub const HOOK_EVENTS: &[(&str, &str)] = &[("SessionStart", "session-start"), ("Stop", "stop")];

/// The worktree-relative file the hooks are written to.
pub(crate) const SETTINGS_FILE: &str = ".claude/settings.local.json";
/// A pathspec that keeps [`SETTINGS_FILE`] out of status, commits and stashes.
pub(crate) const MANAGED_EXCLUDE: &str = ":(exclude).claude/settings.local.json";

/// Where the hooks find `ot` and the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookConfig {
    /// The `ot` binary the hook command runs.
    pub ot_bin: PathBuf,
    /// The daemon's Unix socket, passed to the agent as [`SOCKET_ENV`].
    pub socket: PathBuf,
}

/// Quote `text` for a POSIX shell: Claude runs a hook command through one.
pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The settings that register every [`HOOK_EVENTS`] entry as `ot hook <event>`.
pub(crate) fn settings(ot_bin: &Path) -> Value {
    let ot = shell_quote(&ot_bin.to_string_lossy());
    let mut hooks = serde_json::Map::new();
    for (event, arg) in HOOK_EVENTS {
        hooks.insert(
            (*event).to_owned(),
            json!([{ "hooks": [{ "type": "command", "command": format!("{ot} hook {arg}") }] }]),
        );
    }
    json!({ "hooks": hooks })
}

/// Write the hook settings into `worktree`.
pub(crate) fn write_settings(worktree: &Path, ot_bin: &Path) -> std::io::Result<()> {
    let path = worktree.join(SETTINGS_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(&settings(ot_bin)).map_err(std::io::Error::other)?;
    std::fs::write(path, format!("{text}\n"))
}

/// Record a hook event a run's agent reported: one plan output line, tagged with the task the
/// plan's open work session is on.
pub async fn hook_event(
    store: &Store,
    run_id: RunId,
    event: &str,
    payload: Option<&Value>,
) -> Result<OutputChunk, StoreError> {
    let event = event.trim();
    if event.is_empty() || event.len() > 64 {
        return Err(StoreError::Invalid(
            "a hook event needs a short name".to_owned(),
        ));
    }
    let run = store
        .get_run(run_id)
        .await?
        .ok_or(StoreError::NotFound("run"))?;
    let task_id = store
        .list_sessions(run.plan_id)
        .await?
        .into_iter()
        .rev()
        .find(|session| session.ended_at.is_none())
        .map(|session| session.task_id);
    let mut line = format!("[hook] {event}");
    if let Some(session) = payload
        .and_then(|p| p.get("session_id"))
        .and_then(Value::as_str)
    {
        line.push_str(&format!(" session={session}"));
    }
    store.append_output(run.plan_id, task_id, None, &line).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_run_ot_hook_for_each_event() {
        let settings = settings(Path::new("/opt/o't/ot"));
        assert_eq!(
            settings["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            r"'/opt/o'\''t/ot' hook session-start"
        );
        assert_eq!(
            settings["hooks"]["Stop"][0]["hooks"][0]["command"],
            r"'/opt/o'\''t/ot' hook stop"
        );
    }
}
