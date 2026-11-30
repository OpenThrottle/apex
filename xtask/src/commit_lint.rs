//! `cargo xtask lint-commit`: conventional commits, without Node.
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
use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};

use crate::workspace;

const TYPES: &[&str] = &[
    "build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test",
];

/// Scopes that are not a crate.
const EXTRA_SCOPES: &[&str] = &[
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

pub(crate) fn run(root: &Path, file: Option<&Path>, range: Option<&str>) -> anyhow::Result<()> {
    let scopes = scopes(root)?;
    let messages: Vec<(String, String)> = match (file, range) {
        (Some(file), _) => {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            vec![(file.display().to_string(), text)]
        }
        (None, Some(range)) => commits(root, range)?,
        (None, None) => bail!("pass a message file or --range"),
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
        bail!(
            "lint-commit: {failed} of {} message(s) failed",
            messages.len()
        );
    }
    Ok(())
}

fn scopes(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let metadata = workspace::metadata_no_deps(root)?;
    let mut scopes: BTreeSet<String> = EXTRA_SCOPES
        .iter()
        .map(|scope| (*scope).to_owned())
        .collect();
    for package in metadata.workspace_packages() {
        scopes.insert(package.name.to_string());
        if let Some(dir) = package
            .manifest_path
            .parent()
            .and_then(|dir| dir.file_name())
        {
            scopes.insert(dir.to_owned());
        }
    }
    Ok(scopes)
}

fn commits(root: &Path, range: &str) -> anyhow::Result<Vec<(String, String)>> {
    let git = |args: &[&str]| workspace::output(Command::new("git").current_dir(root).args(args));
    let mut messages = Vec::new();
    for sha in git(&["rev-list", "--no-merges", range])?.lines() {
        let body = git(&["log", "-1", "--format=%B", sha])?;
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

pub(crate) fn lint(message: &str, scopes: &BTreeSet<String>) -> Vec<String> {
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

fn parse_header(header: &str) -> Result<Header<'_>, String> {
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
