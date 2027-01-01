//! Agent hooks: the run registers `ot hook <event>` in its worktree's Claude settings, and the
//! hook reports back to the daemon (`run.hookEvent`), which puts the event in the plan output.
//!
//! The settings go in `.claude/settings.local.json` inside the run's worktree, not the user's
//! settings and not `.claude/settings.json`, which a repository often tracks (this one does):
//! writing that would dirty a tracked file and leak into the task commits. The local file is kept
//! out of every commit and stash by an exclude pathspec ([`MANAGED_FILES`]), as are the guard's
//! hook files for the other agents (plan 01a28f12).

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

/// Every file the runner writes into a worktree, with the pathspec that keeps it out of status,
/// commits and stashes: Claude's settings (its hooks, and the guard's), and the guard's hook
/// files for the other hook forms (plan 01a28f12, `ot_agents::GuardMechanism::Hook`).
pub(crate) const MANAGED_FILES: &[(&str, &str)] = &[
    (SETTINGS_FILE, ":(exclude).claude/settings.local.json"),
    (".codex/hooks.json", ":(exclude).codex/hooks.json"),
    (".cursor/hooks.json", ":(exclude).cursor/hooks.json"),
    (
        ".grok/hooks/ot-guard.json",
        ":(exclude).grok/hooks/ot-guard.json",
    ),
];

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

/// The settings that register every [`HOOK_EVENTS`] entry as `ot hook <event>`, and with a
/// `guard` (Claude's form of the guard: its hook file) the guard's hooks too.
pub(crate) fn settings(ot_bin: &Path, guard: Option<&Value>) -> Value {
    let ot = shell_quote(&ot_bin.to_string_lossy());
    let mut hooks = serde_json::Map::new();
    for (event, arg) in HOOK_EVENTS {
        hooks.insert(
            (*event).to_owned(),
            json!([{ "hooks": [{ "type": "command", "command": format!("{ot} hook {arg}") }] }]),
        );
    }
    if let Some(Value::Object(guard)) = guard.and_then(|guard| guard.get("hooks")) {
        for (event, entries) in guard {
            hooks.insert(event.clone(), entries.clone());
        }
    }
    json!({ "hooks": hooks })
}

/// Write the hook settings into `worktree`, with the guard's hooks when it has them.
pub(crate) fn write_settings(
    worktree: &Path,
    ot_bin: &Path,
    guard: Option<&Value>,
) -> std::io::Result<()> {
    write_json(&worktree.join(SETTINGS_FILE), &settings(ot_bin, guard))
}

fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    std::fs::write(path, format!("{text}\n"))
}

/// Delete the runner's own files from `worktree` before it is removed: `git worktree remove`
/// refuses a folder with an untracked file in it, and these are untracked wherever no gitignore
/// names them. A file in `tracked`, or one without the runner's hooks in it, is left alone.
pub(crate) fn remove_own_files(worktree: &Path, tracked: &[&str]) {
    for (file, _) in MANAGED_FILES {
        let path = worktree.join(file);
        if !tracked.contains(file)
            && std::fs::read_to_string(&path).is_ok_and(|text| {
                text.contains(" hook pre-tool-use") || text.contains(" hook session-start")
            })
            && let Err(err) = std::fs::remove_file(&path)
        {
            tracing::warn!(path = %path.display(), %err, "could not delete the run's hook file");
        }
    }
}

/// The shell command every hook form of the guard runs: `'<ot>' hook pre-tool-use`.
pub(crate) fn guard_command(ot_bin: &Path) -> String {
    format!(
        "{} hook pre-tool-use",
        shell_quote(&ot_bin.to_string_lossy())
    )
}

/// Write a hook form's file (`ot_agents::GuardMechanism::hook_file`) into `worktree`, for the
/// run whose hooks run `ot_bin`. Claude's goes into its settings beside the other hooks. Another
/// form's file is written only where none is, or where the one there is the guard's own (it
/// names the hook command): a repository's own hook file is never replaced, and then the form
/// is not applied (`Ok(false)`).
pub(crate) fn write_guard_file(
    worktree: &Path,
    ot_bin: &Path,
    file: &str,
    body: &Value,
) -> std::io::Result<bool> {
    if file == SETTINGS_FILE {
        write_settings(worktree, ot_bin, Some(body))?;
        return Ok(true);
    }
    if !MANAGED_FILES.iter().any(|(managed, _)| *managed == file) {
        return Err(std::io::Error::other(format!(
            "{file} is not a file the runner keeps out of commits"
        )));
    }
    let path = worktree.join(file);
    match std::fs::read_to_string(&path) {
        Ok(text) if !text.contains(" hook pre-tool-use") => return Ok(false),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    write_json(&path, body)?;
    Ok(true)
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
        let settings = settings(Path::new("/opt/o't/ot"), None);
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
