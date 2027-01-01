//! What keeps a Hermes run from changing the skills (and the user's own Hermes).
//!
//! Hermes rewrites skills: its `skill_manage` tool edits any it can load, and its curator tidies
//! them up. Its settings cannot rule that out, as its shell could still write the files. So a run
//! is started under macOS' `sandbox-exec`, with a [`profile`] that makes the [`guarded`] paths
//! read-only for Hermes and for every process it starts, whatever program does the writing and
//! whatever spelling or link it goes through. Nested sandboxes cannot undo it.
//!
//! What another program does for the run, such as a Docker daemon asked to mount a skill folder, is
//! outside it.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// macOS' sandbox launcher.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The folders agents keep skills in, under a repository or the home folder.
const SKILL_DIRS: &[&str] = &[
    ".agents/skills",
    ".claude/skills",
    ".cline/skills",
    ".clinerules/skills",
    ".codex/skills",
    ".cursor/skills",
    ".gemini/skills",
    ".goose/skills",
    ".grok/skills",
    ".hermes/skills",
    ".opencode/skill",
    ".opencode/skills",
    ".pi/skills",
];

/// Skill folders under the home folder only: the rest of the shared store, and the personal tier.
const HOME_DIRS: &[&str] = &[
    ".agents",
    ".openthrottle/skills",
    ".gemini/config/skills",
    ".config/agents/skills",
    ".config/goose/skills",
    ".pi/agent/skills",
];

/// In the user's own Hermes home: its skills, and what a run could break Hermes by changing.
/// Hermes rewrites its launcher with the paths of the run it finds itself in.
const HERMES_PATHS: &[&str] = &["skills", "hermes-agent", "tools", "config.yaml", ".env"];

/// Programs that have another process, outside the sandbox, run a command. `launchctl` is how
/// Hermes would start its gateway.
const ESCAPES: &[&str] = &[
    "/bin/launchctl",
    "/usr/bin/osascript",
    "/usr/bin/open",
    "/usr/bin/at",
    "/usr/bin/crontab",
];

/// `path` without links, as far as it exists.
fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| {
            let rest = path.strip_prefix(known).ok()?;
            let known = ot_platform::files::canonicalize(known).ok()?;
            // `join("")` would add a slash.
            Some(if rest.as_os_str().is_empty() {
                known
            } else {
                known.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// `path` without links before its last component, so a link at `path` itself is named.
fn spelled(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolved(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// The checkouts `folder` is of: its own, and, for a worktree, the primary one.
fn checkouts(folder: &Path) -> Vec<PathBuf> {
    let folder = resolved(folder);
    let mut roots = vec![folder.clone()];
    let Some(top) = folder.ancestors().find(|dir| dir.join(".git").exists()) else {
        return roots;
    };
    if top != folder {
        roots.push(top.to_path_buf());
    }
    // A worktree's `.git` is a file: `gitdir: <primary>/.git/worktrees/<name>`.
    let primary = std::fs::read_to_string(top.join(".git"))
        .ok()
        .and_then(|text| {
            let dir = top.join(text.strip_prefix("gitdir:")?.trim());
            let worktrees = dir.parent().filter(|p| p.ends_with("worktrees"))?;
            Some(resolved(worktrees.parent()?.parent()?))
        });
    roots.extend(primary);
    roots
}

/// Whether `dir`, a folder named just `skills`, holds agent skills.
fn holds_skills(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.path().join("SKILL.md").is_file())
}

/// Every path a run in `folders` must not change: the skill folders of those repositories and of
/// `home`, what they link to, and the user's Hermes at `hermes`. Links are resolved.
#[must_use]
pub fn guarded(folders: &[&Path], home: Option<&Path>, hermes: Option<&Path>) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = folders.iter().flat_map(|dir| checkouts(dir)).collect();
    let mut skills: Vec<PathBuf> = roots
        .iter()
        .map(PathBuf::as_path)
        .chain(home)
        .flat_map(|root| SKILL_DIRS.iter().map(move |dir| root.join(dir)))
        .collect();
    skills.extend(
        roots
            .iter()
            .map(|root| root.join("skills"))
            .filter(|dir| holds_skills(dir)),
    );
    skills.extend(
        home.iter()
            .flat_map(|home| HOME_DIRS.iter().map(move |dir| home.join(dir))),
    );
    let mut paths = Vec::new();
    for dir in &skills {
        // A skill is often a link to where it is written.
        let links = std::fs::read_dir(dir).into_iter().flatten().flatten();
        paths.extend(
            links
                .map(|entry| entry.path())
                .filter(|path| path.is_symlink())
                .map(|path| resolved(&path))
                // A link to all of a repository must not make the run's own work read-only.
                .filter(|target| !roots.iter().any(|root| root.starts_with(target))),
        );
    }
    let own = hermes
        .iter()
        .flat_map(|hermes| HERMES_PATHS.iter().map(move |path| hermes.join(path)))
        .collect::<Vec<_>>();
    for path in skills.iter().chain(&own) {
        paths.push(spelled(path));
        paths.push(resolved(path));
    }
    paths.sort();
    paths.dedup();
    // Not what is inside another.
    let all = paths.clone();
    paths.retain(|path| {
        !all.iter()
            .any(|other| other != path && path.starts_with(other))
    });
    paths
}

/// `path` as a string of the sandbox's language; `None` for one that cannot be written in it.
fn quoted(path: &OsStr) -> Option<String> {
    let text = path
        .to_str()
        .filter(|text| !text.contains(char::is_control))?;
    Some(format!(
        "\"{}\"",
        text.replace('\\', r"\\").replace('"', "\\\"")
    ))
}

/// The sandbox profile that makes `paths` read-only, and allows everything else.
///
/// # Errors
///
/// When a path cannot be named in it: the run must not start without its guard.
pub fn profile(paths: &[PathBuf]) -> Result<String, String> {
    let rule = |rule: &str, filter: &str, paths: &[&Path]| -> Result<String, String> {
        let mut line = format!("(deny {rule}");
        for path in paths {
            let path = quoted(path.as_os_str())
                .ok_or_else(|| format!("cannot guard the skills in {}", path.display()))?;
            line.push_str(&format!("\n  ({filter} {path})"));
        }
        line.push_str(")\n");
        Ok(line)
    };
    let targets: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    // A folder that can be renamed takes its guarded one out from under its rule.
    let mut above: Vec<&Path> = targets
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .filter(|path| path.parent().is_some())
        .collect();
    above.sort();
    above.dedup();
    let escapes: Vec<&Path> = ESCAPES.iter().map(Path::new).collect();
    let mut text = String::from("(version 1)\n(allow default)\n");
    text.push_str(&rule("process-exec", "literal", &escapes)?);
    // A rule with no path would deny every one.
    if !targets.is_empty() {
        text.push_str(&rule("file-write*", "subpath", &targets)?);
        text.push_str(&rule("file-write-unlink", "literal", &above)?);
    }
    Ok(text)
}
