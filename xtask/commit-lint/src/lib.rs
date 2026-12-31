//! The commit message lint: conventional commits, without Node. `.githooks/commit-msg` runs this
//! crate's binary; `cargo xtask lint-commit` calls [`run`], with a file or a range.
//!
//! It is its own crate, on std alone, because the hook runs on every commit and through xtask the
//! first one in a worktree compiled some 220 crates to check a line of text.
//!
//! The rules follow `@commitlint/config-conventional`, which v1 used:
//! `type(scope)!: subject`, a known type, a lower-case subject with no trailing full stop, a header
//! of at most 100 characters, a blank line after the header, and body lines of at most 100
//! characters (a line holding a URL is exempt). The scope is optional; when present it must name a
//! workspace crate (by folder or package name) or one of [`EXTRA_SCOPES`].
//!
//! Attribution lines are not this module's job: `.githooks/commit-msg` strips them first with the
//! shared guard in `skills/github-pull-request/scripts/check-attribution.sh`.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// Any failure, ready to print.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TYPES: &[&str] = &[
    "build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test",
];

/// Scopes that are not a crate.
pub const EXTRA_SCOPES: &[&str] = &[
    "agents-config",
    "ci",
    "databases",
    "deps",
    "docs",
    "hooks",
    "native",
    "release",
    "repo",
    "skills",
];

const MAX_LINE: usize = 100;

/// Prefixes git or a person writes that are not conventional commits and are not linted.
const IGNORED_PREFIXES: &[&str] = &["Merge ", "Revert \"", "fixup!", "squash!", "amend!"];

/// The hook's lint: `args` are the message file and the repository's root. The root is never compiled
/// in, because cargo keeps a binary as it is when its worktree moves.
pub fn hook(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let (Some(file), Some(root)) = (args.next(), args.next()) else {
        return Err("usage: xtask-commit-lint <message file> <repository root>".into());
    };
    run(Path::new(&root), Some(Path::new(&file)), None)
}

/// Lint the message in `file`, or every commit of `range`; the problems go to stderr.
pub fn run(root: &Path, file: Option<&Path>, range: Option<&str>) -> Result<()> {
    let scopes = scopes(root)?;
    let messages: Vec<(String, String)> = match (file, range) {
        (Some(file), _) => {
            vec![(file.display().to_string(), read(file)?)]
        }
        (None, Some(range)) => commits(root, range)?,
        (None, None) => return Err("pass a message file or --range".into()),
    };
    let mut failed = 0;
    for (label, text) in &messages {
        let problems = lint(&clean(text), &scopes);
        if !problems.is_empty() {
            failed += 1;
            eprintln!("✖ {label}");
            for problem in problems {
                eprintln!("    {problem}");
            }
        }
    }
    if failed > 0 {
        return Err(format!(
            "lint-commit: {failed} of {} message(s) failed",
            messages.len()
        )
        .into());
    }
    Ok(())
}

/// The scopes a commit may name: every workspace crate, by folder and package name, and
/// [`EXTRA_SCOPES`]. Read from the manifests, because `cargo metadata` needs a JSON parser and this
/// crate has no dependencies; xtask's tests hold the two to the same answer.
pub fn scopes(root: &Path) -> Result<BTreeSet<String>> {
    let mut scopes: BTreeSet<String> = EXTRA_SCOPES
        .iter()
        .map(|scope| (*scope).to_owned())
        .collect();
    let manifest = read(&root.join("Cargo.toml"))?;
    let excluded = string_array(&manifest, "exclude");
    for member in string_array(&manifest, "members") {
        let dirs = match member.strip_suffix("/*") {
            Some(parent) => subfolders(root, parent)?,
            None => vec![member],
        };
        for dir in dirs {
            let file = root.join(&dir).join("Cargo.toml");
            if excluded.contains(&dir) || !file.is_file() {
                continue;
            }
            let name = package_name(&read(&file)?)
                .ok_or_else(|| format!("no package name in {}", file.display()))?;
            scopes.insert(name);
            scopes.extend(dir.rsplit('/').next().map(str::to_owned));
        }
    }
    Ok(scopes)
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("reading {}: {error}", path.display()).into())
}

/// The folders directly under `parent`, relative to `root`.
fn subfolders(root: &Path, parent: &str) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(root.join(parent))? {
        let entry = entry?;
        if entry.path().is_dir() {
            dirs.push(format!("{parent}/{}", entry.file_name().to_string_lossy()));
        }
    }
    Ok(dirs)
}

/// The strings of the first `key = [ … ]` in `manifest`, on one line or several.
fn string_array(manifest: &str, key: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut inside = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let rest = if inside {
            line
        } else {
            match line.split_once('=') {
                Some((name, rest)) if name.trim() == key => rest,
                _ => continue,
            }
        };
        inside = true;
        strings.extend(rest.split('"').skip(1).step_by(2).map(str::to_owned));
        if rest.contains(']') {
            break;
        }
    }
    strings
}

/// The `name` of a manifest's `[package]` table.
fn package_name(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[package]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "name").then(|| value.trim().trim_matches('"').to_owned())
        })
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").current_dir(root).args(args).output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git {} failed: {}", args.join(" "), stderr.trim()).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn commits(root: &Path, range: &str) -> Result<Vec<(String, String)>> {
    let mut messages = Vec::new();
    for sha in git(root, &["rev-list", "--no-merges", range])?.lines() {
        let body = git(root, &["log", "-1", "--format=%B", sha])?;
        messages.push((sha.chars().take(12).collect(), body));
    }
    Ok(messages)
}

/// What git would keep of a message: no comment lines, nothing below a scissors line.
fn clean(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        if line.starts_with("# ------------------------ >8") {
            break;
        }
        if !line.starts_with('#') {
            kept.push(line);
        }
    }
    kept.join("\n").trim().to_owned()
}

fn lint(message: &str, scopes: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    let mut lines = message.lines();
    let header = lines.next().unwrap_or_default();
    if header.is_empty() {
        return vec!["the message is empty".to_owned()];
    }
    if IGNORED_PREFIXES
        .iter()
        .any(|prefix| header.starts_with(prefix))
    {
        return problems;
    }
    if header.chars().count() > MAX_LINE {
        problems.push(format!("the header is longer than {MAX_LINE} characters"));
    }
    match parse_header(header) {
        Err(problem) => problems.push(problem),
        Ok(parsed) => {
            if !TYPES.contains(&parsed.kind) {
                problems.push(format!(
                    "type `{}` is not one of: {}",
                    parsed.kind,
                    TYPES.join(", ")
                ));
            }
            for scope in parsed.scopes {
                if !scopes.contains(scope) {
                    problems.push(format!(
                        "scope `{scope}` is not a crate or one of: {}",
                        EXTRA_SCOPES.join(", ")
                    ));
                }
            }
            let subject = parsed.subject;
            if subject.is_empty() {
                problems.push("the subject is empty".to_owned());
            } else {
                if subject.ends_with('.') {
                    problems.push("the subject ends with a full stop".to_owned());
                }
                if subject.chars().next().is_some_and(char::is_uppercase) {
                    problems.push("the subject starts with a capital letter".to_owned());
                }
            }
        }
    }
    if lines.next().is_some_and(|line| !line.trim().is_empty()) {
        problems.push("the header must be followed by a blank line".to_owned());
    }
    for (number, line) in message.lines().enumerate().skip(1) {
        if line.chars().count() > MAX_LINE && !line.contains("://") {
            problems.push(format!(
                "line {} is longer than {MAX_LINE} characters",
                number + 1
            ));
        }
    }
    problems
}

#[derive(Debug, PartialEq, Eq)]
struct Header<'a> {
    kind: &'a str,
    scopes: Vec<&'a str>,
    subject: &'a str,
}

fn parse_header(header: &str) -> std::result::Result<Header<'_>, String> {
    let shape = || "the header must look like `type(scope): subject` or `type: subject`".to_owned();
    let (prefix, subject) = header.split_once(": ").ok_or_else(shape)?;
    let prefix = prefix.strip_suffix('!').unwrap_or(prefix);
    let (kind, scopes) = match prefix.split_once('(') {
        Some((kind, rest)) => {
            let inner = rest.strip_suffix(')').ok_or_else(shape)?;
            (kind, inner.split(',').map(str::trim).collect())
        }
        None => (prefix, Vec::new()),
    };
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_lowercase()) {
        return Err(shape());
    }
    Ok(Header {
        kind,
        scopes,
        subject: subject.trim(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes() -> BTreeSet<String> {
        ["ot-api", "api", "xtask", "ci"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn problems(message: &str) -> Vec<String> {
        lint(message, &scopes())
    }

    #[test]
    fn manifests_are_read_without_a_toml_parser() {
        let root = "[workspace]\nmembers = [\n  \"crates/*\", # all\n  \"xtask\",\n]\nexclude = [\"a\", \"b\"]\n";
        assert_eq!(string_array(root, "members"), ["crates/*", "xtask"]);
        assert_eq!(string_array(root, "exclude"), ["a", "b"]);
        assert!(string_array(root, "missing").is_empty());
        let member = "[package]\nversion = \"1\"\nname = \"ot-api\"\n[lib]\nname = \"x\"\n";
        assert_eq!(package_name(member).as_deref(), Some("ot-api"));
        assert_eq!(package_name("[lib]\nname = \"x\"\n"), None);
    }

    #[test]
    fn the_hook_reads_the_root_it_is_given() {
        let root = std::env::temp_dir().join(format!("commit-lint-{}", std::process::id()));
        let member = root.join("only-here");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"only-here\"]\n",
        )
        .unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"only-here\"\n",
        )
        .unwrap();
        let message = root.join("message");
        let lint = |text: &str| {
            std::fs::write(&message, text).unwrap();
            hook([message.clone().into(), root.clone().into()].into_iter())
        };
        let (known, unknown) = (lint("fix(only-here): x"), lint("fix(xtask): x"));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(known.is_ok(), "{known:?}");
        assert!(unknown.is_err(), "a crate of another root is no scope");
        assert!(hook([message.into()].into_iter()).is_err());
    }

    #[test]
    fn a_conventional_commit_passes() {
        assert!(problems("feat(api): add the plans methods").is_empty());
        assert!(
            problems("fix: handle an empty plan\n\nBody text.\n\nPlan-Id: x\nTask-Id: y")
                .is_empty()
        );
        assert!(problems("feat(xtask)!: rename affected flags").is_empty());
        assert!(problems("build(api, xtask): bump clap").is_empty());
    }

    #[test]
    fn an_unknown_type_fails() {
        assert_eq!(problems("feature: add x").len(), 1);
    }

    #[test]
    fn an_unknown_scope_fails() {
        assert_eq!(problems("feat(server): add x").len(), 1);
    }

    #[test]
    fn subject_case_and_full_stop_fail() {
        assert_eq!(problems("feat: Add x.").len(), 2);
    }

    #[test]
    fn a_missing_colon_fails() {
        assert_eq!(problems("add the thing").len(), 1);
    }

    #[test]
    fn a_long_header_and_body_line_fail_but_a_url_line_passes() {
        let long = "x".repeat(MAX_LINE);
        assert_eq!(problems(&format!("feat: {long}")).len(), 1);
        assert_eq!(problems(&format!("feat: ok\n\n{long}x")).len(), 1);
        assert!(problems(&format!("feat: ok\n\nhttps://example.com/{long}")).is_empty());
    }

    #[test]
    fn the_header_needs_a_blank_line_after_it() {
        assert_eq!(problems("feat: ok\nbody").len(), 1);
    }

    #[test]
    fn merges_and_fixups_are_not_linted() {
        assert!(problems("Merge branch 'main' into x").is_empty());
        assert!(problems("fixup! feat: ok").is_empty());
    }

    #[test]
    fn comments_and_the_scissors_are_dropped() {
        let text =
            "feat: ok\n# Please enter the commit message\n# ------------------------ >8\ndiff";
        assert_eq!(clean(text), "feat: ok");
    }
}
