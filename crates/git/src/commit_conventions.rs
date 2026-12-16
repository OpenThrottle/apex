//! A repository's commit conventions: its style (conventional or free-form), detected once, and
//! told to the squash message generator so its first message
//! passes the commit-msg hook: the recent subjects on the base branch as examples, and, when the
//! repository has a commitlint config, the effective rules for the type, the scope and the
//! header's length.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use crate::Git;
use serde_json::Value;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// How many subjects are shown as examples.
const EXAMPLES: usize = 20;
/// How many subjects are read, so release commits skipped still leave [`EXAMPLES`].
const READ: usize = 60;
/// How long `commitlint --print-config` may take; `npx` can be slow, and nothing depends on it.
const PRINT_CONFIG_TIMEOUT: Duration = Duration::from_secs(30);
/// The file names a commitlint config may have.
const CONFIG_PREFIXES: [&str; 2] = ["commitlint.config.", ".commitlintrc"];

/// The effective commitlint rules the generator needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintRules {
    pub type_enum: Vec<String>,
    pub scope_empty_never: bool,
    pub scope_case: Option<String>,
    pub scope_enum: Vec<String>,
    pub header_max_length: Option<u64>,
}

/// The commit types a conventional subject may start with.
const KNOWN_TYPES: [&str; 11] = [
    "feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert",
];

/// The style a repository's commits are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStyle {
    /// `type(scope)?: subject`.
    Conventional,
    /// Anything else: the repository's own habit, shown by its examples.
    FreeForm,
}

/// What a repository's commits follow, detected once per run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitConventions {
    pub style: CommitStyle,
    /// The commitlint rules, when the repository has a config and they could be read.
    pub rules: Option<LintRules>,
    /// Recent subjects on the base, newest first, at most 20.
    pub examples: Vec<String>,
}

/// The command that prints commitlint's effective config as JSON: a program and its arguments,
/// run in a directory. Injectable so tests need no Node.
#[derive(Debug, Clone)]
pub struct ConfigCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl Default for ConfigCommand {
    fn default() -> Self {
        Self {
            program: "npx".to_owned(),
            args: ["--no-install", "commitlint", "--print-config", "json"]
                .map(str::to_owned)
                .to_vec(),
        }
    }
}

impl CommitConventions {
    /// Decide the style from the rules and the subjects: a commitlint config means conventional;
    /// else at least half of the subjects parsing as conventional; no history at all is
    /// conventional too, so nothing changes where there is nothing to follow.
    pub fn detect(has_config: bool, rules: Option<LintRules>, subjects: &[String]) -> Self {
        let parsed = subjects.iter().filter(|s| is_conventional(s)).count();
        let style = if has_config || subjects.is_empty() || parsed * 2 >= subjects.len() {
            CommitStyle::Conventional
        } else {
            CommitStyle::FreeForm
        };
        let examples = subjects.iter().take(EXAMPLES).cloned().collect();
        Self {
            style,
            rules,
            examples,
        }
    }

    /// The scope a header needs, chosen without a model; `None` when the rules do not require
    /// one. With a `scope-enum`: the entry matching a path segment of `paths`, else the entry
    /// most used in the examples, else the first. Without one, the examples' most used scope.
    pub fn scope(&self, paths: &[String]) -> Option<String> {
        let rules = self.rules.as_ref()?;
        if rules.scope_enum.is_empty() {
            return rules
                .scope_empty_never
                .then(|| most_used_scope(&self.examples))
                .flatten();
        }
        let enum_ = &rules.scope_enum;
        if let Some(hit) = paths
            .iter()
            .flat_map(|path| path.split('/'))
            .find_map(|segment| enum_.iter().find(|e| e.as_str() == segment))
        {
            return Some(hit.clone());
        }
        let mut best: Option<(&String, usize)> = None;
        for entry in enum_ {
            let n = self
                .examples
                .iter()
                .filter(|s| scope_of(s) == Some(entry.as_str()))
                .count();
            if n > 0 && best.is_none_or(|(_, top)| n > top) {
                best = Some((entry, n));
            }
        }
        Some(best.map_or_else(|| enum_[0].clone(), |(entry, _)| entry.clone()))
    }

    /// The longest header the repository's rules allow, when they say.
    pub fn max_header(&self) -> Option<usize> {
        let max = self.rules.as_ref()?.header_max_length?;
        usize::try_from(max).ok()
    }

    /// Whether most examples start with a capital letter.
    pub fn capitalises(&self) -> bool {
        let capital = self
            .examples
            .iter()
            .filter(|s| s.chars().next().is_some_and(char::is_uppercase))
            .count();
        capital * 2 > self.examples.len()
    }

    /// The conventions text for the generator's details, or `None` when there is nothing to say.
    pub fn describe(&self) -> Option<String> {
        match self.style {
            CommitStyle::Conventional => describe(&self.examples, self.rules.as_ref()),
            CommitStyle::FreeForm if self.examples.is_empty() => None,
            CommitStyle::FreeForm => {
                let mut text = String::from(
                    "This repository does not use conventional commits. Write the header in the \
                     style of its recent commits, with no `type:` prefix (the footers are added \
                     for you):\n\nRecent commit subjects on the base branch, as examples:\n",
                );
                for subject in &self.examples {
                    text.push_str(&format!("- {subject}\n"));
                }
                Some(text.trim_end().to_owned())
            }
        }
    }
}

/// Whether `subject` is `type(scope)?!?: subject` with a known type.
pub fn is_conventional(subject: &str) -> bool {
    let Some((head, rest)) = subject.split_once(':') else {
        return false;
    };
    if rest.trim().is_empty() {
        return false;
    }
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        Some((kind, scope)) => {
            if !scope.ends_with(')') || scope.len() < 2 {
                return false;
            }
            kind
        }
        None => head,
    };
    KNOWN_TYPES.contains(&kind)
}

/// Detect the repository's conventions: its recent subjects on `base`, and the commitlint rules
/// when `dir` has a config. `print_config` runs in `dir`, then in `primary` when that fails (a
/// fresh worktree has no `node_modules`).
pub async fn collect(
    git: &Git,
    dir: &Path,
    primary: Option<&Path>,
    base: &str,
    command: &ConfigCommand,
    cancel: &CancellationToken,
) -> CommitConventions {
    let subjects = recent_subjects(git, dir, base, cancel).await;
    let has_config = has_config(dir);
    let rules = if has_config {
        let mut rules = print_config(dir, command).await;
        if rules.is_none()
            && let Some(primary) = primary.filter(|p| *p != dir)
        {
            rules = print_config(primary, command).await;
        }
        rules
    } else {
        None
    };
    CommitConventions::detect(has_config, rules, &subjects)
}

async fn recent_subjects(
    git: &Git,
    dir: &Path,
    base: &str,
    cancel: &CancellationToken,
) -> Vec<String> {
    let limit = format!("-{READ}");
    match git
        .run(dir, &["log", "--format=%s", &limit, base], cancel)
        .await
    {
        Ok(out) => filter_subjects(&out),
        Err(err) => {
            tracing::debug!(%err, "could not read the base branch's recent subjects");
            Vec::new()
        }
    }
}

/// The subjects of `log`, one per line, without merge and release commits.
fn filter_subjects(log: &str) -> Vec<String> {
    log.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_release(s) && !s.starts_with("Merge "))
        .map(str::to_owned)
        .collect()
}

fn is_release(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    lower.contains("[skip ci]")
        || lower.starts_with("chore(release)")
        || lower.starts_with("release")
}

fn has_config(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            CONFIG_PREFIXES.iter().any(|p| name.starts_with(p))
        })
    })
}

/// The repository's effective rules from `npx --no-install commitlint --print-config json`;
/// `None` when it cannot run (no Node, commitlint not installed, a broken config).
async fn print_config(dir: &Path, config: &ConfigCommand) -> Option<LintRules> {
    let mut command = Command::new(&config.program);
    command
        .args(&config.args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = match tokio::time::timeout(PRINT_CONFIG_TIMEOUT, command.output()).await {
        Ok(Ok(out)) if out.status.success() => out,
        Ok(Ok(out)) => {
            tracing::debug!(status = %out.status, "commitlint --print-config failed");
            return None;
        }
        Ok(Err(err)) => {
            tracing::debug!(%err, "could not run commitlint --print-config");
            return None;
        }
        Err(_) => {
            tracing::debug!("commitlint --print-config timed out");
            return None;
        }
    };
    parse_rules(&String::from_utf8_lossy(&out.stdout))
}

/// The rules in `commitlint --print-config json`'s output. A rule at level 0 is off; a
/// `never` / `always` applicable decides what the value means.
pub fn parse_rules(output: &str) -> Option<LintRules> {
    // Anything printed before the JSON (a hook banner) is skipped.
    let start = output.find('{')?;
    let json: Value = serde_json::from_str(output.get(start..)?).ok()?;
    let rules = json.get("rules")?.as_object()?;
    // `[level, applicable, value]`, active only above level 0.
    let active = |name: &str| -> Option<(&str, &Value)> {
        let rule = rules.get(name)?.as_array()?;
        if rule.first()?.as_u64()? == 0 {
            return None;
        }
        let applicable = rule.get(1)?.as_str()?;
        Some((applicable, rule.get(2).unwrap_or(&Value::Null)))
    };
    let strings = |name: &str| -> Vec<String> {
        match active(name) {
            Some(("always", Value::Array(items))) => items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    };
    Some(LintRules {
        type_enum: strings("type-enum"),
        scope_empty_never: matches!(active("scope-empty"), Some(("never", _))),
        scope_case: match active("scope-case") {
            Some(("always", Value::String(case))) => Some(case.clone()),
            Some(("always", Value::Array(cases))) => {
                cases.first().and_then(Value::as_str).map(str::to_owned)
            }
            _ => None,
        },
        scope_enum: strings("scope-enum"),
        header_max_length: match active("header-max-length") {
            Some(("always", value)) => value.as_u64(),
            _ => None,
        },
    })
}

/// The scope of a conventional subject (`feat(loop): x` is `loop`).
fn scope_of(subject: &str) -> Option<&str> {
    let (kind, _) = subject.split_once(':')?;
    let (_, rest) = kind.split_once('(')?;
    let scope = rest.trim_end_matches('!').strip_suffix(')')?.trim();
    (!scope.is_empty()).then_some(scope)
}

/// The scope used most in `subjects` (`feat(loop): x` is `loop`), the first seen on a tie.
pub fn most_used_scope(subjects: &[String]) -> Option<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for subject in subjects {
        let Some((kind, _)) = subject.split_once(':') else {
            continue;
        };
        let Some((_, rest)) = kind.split_once('(') else {
            continue;
        };
        let Some(scope) = rest.trim_end_matches('!').strip_suffix(')') else {
            continue;
        };
        let scope = scope.trim();
        if scope.is_empty() {
            continue;
        }
        match counts.iter_mut().find(|(s, _)| s == scope) {
            Some((_, n)) => *n += 1,
            None => counts.push((scope.to_owned(), 1)),
        }
    }
    let mut best: Option<(String, usize)> = None;
    for (scope, n) in counts {
        if best.as_ref().is_none_or(|(_, top)| n > *top) {
            best = Some((scope, n));
        }
    }
    best.map(|(scope, _)| scope)
}

/// The text for the generator; `None` with no examples and no rules.
fn describe(subjects: &[String], rules: Option<&LintRules>) -> Option<String> {
    if subjects.is_empty() && rules.is_none() {
        return None;
    }
    let mut text = String::from(
        "This repository's commit conventions. Write the header to follow them, so the \
         commit-msg hook accepts it (the footers are added for you):\n",
    );
    if let Some(rules) = rules {
        if !rules.type_enum.is_empty() {
            text.push_str(&format!(
                "- Allowed types: {}.\n",
                rules.type_enum.join(", ")
            ));
        }
        if let Some(max) = rules.header_max_length {
            text.push_str(&format!(
                "- The whole header (`type(scope): subject`) must be at most {max} characters.\n"
            ));
        }
        if rules.scope_empty_never {
            text.push_str("- A scope is required: write `type(scope): subject`.\n");
        }
        if let Some(case) = &rules.scope_case {
            text.push_str(&format!("- The scope must be {case}.\n"));
        }
        if !rules.scope_enum.is_empty() {
            text.push_str(&format!(
                "- The scope must be one of: {}. Pick the one the change belongs to.\n",
                rules.scope_enum.join(", ")
            ));
        }
    }
    let lists_scopes = rules.is_some_and(|r| !r.scope_enum.is_empty());
    if !lists_scopes && let Some(scope) = most_used_scope(subjects) {
        text.push_str(&format!(
            "- No list of scopes is set; use the scope most used in the recent commits: `{scope}`.\n"
        ));
    }
    if !subjects.is_empty() {
        text.push_str("\nRecent commit subjects on the base branch, as examples:\n");
        for subject in subjects {
            text.push_str(&format!("- {subject}\n"));
        }
    }
    Some(text.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINTED: &str = r#"{"extends":["@commitlint/config-nx-scopes"],"rules":{
        "type-enum":[2,"always",["feat","fix","docs","chore"]],
        "scope-empty":[2,"never"],
        "scope-case":[2,"always","lower-case"],
        "scope-enum":[2,"always",["native-apps","shared"]],
        "header-max-length":[2,"always",100]}}"#;

    #[test]
    fn the_printed_rules_are_read() {
        let rules = parse_rules(PRINTED).expect("rules");
        assert_eq!(rules.type_enum, ["feat", "fix", "docs", "chore"]);
        assert!(rules.scope_empty_never);
        assert_eq!(rules.scope_case.as_deref(), Some("lower-case"));
        assert_eq!(rules.scope_enum, ["native-apps", "shared"]);
        assert_eq!(rules.header_max_length, Some(100));
    }

    #[test]
    fn a_rule_at_level_zero_is_off_and_noise_is_skipped() {
        let rules = parse_rules("husky banner\n{\"rules\":{\"scope-empty\":[0,\"never\"]}}")
            .expect("rules");
        assert_eq!(rules, LintRules::default());
        assert!(parse_rules("not json").is_none());
    }

    #[test]
    fn release_commits_are_not_examples() {
        let log = "chore(release): 1.2.0 [skip ci]\nfeat(loop): a\n\nfix: b\n";
        assert_eq!(filter_subjects(log), ["feat(loop): a", "fix: b"]);
    }

    #[test]
    fn the_most_used_scope_wins() {
        let subjects: Vec<String> = ["feat(a): x", "fix(b): y", "fix(b)!: z", "chore: w"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(most_used_scope(&subjects).as_deref(), Some("b"));
        assert_eq!(most_used_scope(&[]), None);
    }

    #[test]
    fn a_scope_list_beats_the_most_used_scope() {
        let subjects = vec!["feat(loop): x".to_owned()];
        let rules = parse_rules(PRINTED);
        let text = describe(&subjects, rules.as_ref()).expect("text");
        assert!(text.contains("one of: native-apps, shared"));
        assert!(text.contains("at most 100 characters"));
        assert!(text.contains("- feat(loop): x"));
        assert!(!text.contains("most used"));
        let text = describe(&subjects, None).expect("text");
        assert!(text.contains("most used in the recent commits: `loop`"));
        assert_eq!(describe(&[], None), None);
    }

    fn subjects(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_conventional_history_is_conventional() {
        let found =
            CommitConventions::detect(false, None, &subjects(&["feat(a): x", "fix: y", "Add z"]));
        assert_eq!(found.style, CommitStyle::Conventional);
        assert_eq!(found.examples.len(), 3);
    }

    #[test]
    fn a_free_form_history_is_free_form() {
        let found =
            CommitConventions::detect(false, None, &subjects(&["Add x", "Fix y", "[ABC-1] Z"]));
        assert_eq!(found.style, CommitStyle::FreeForm);
        let text = found.describe().expect("text");
        assert!(text.contains("no `type:` prefix") && text.contains("- Add x"));
    }

    #[test]
    fn a_mixed_history_below_half_is_free_form() {
        let found =
            CommitConventions::detect(false, None, &subjects(&["fix: a", "Add b", "Add c"]));
        assert_eq!(found.style, CommitStyle::FreeForm);
        let half = CommitConventions::detect(false, None, &subjects(&["fix: a", "Add b"]));
        assert_eq!(half.style, CommitStyle::Conventional);
    }

    #[test]
    fn a_commitlint_config_overrides_a_free_form_history() {
        let found = CommitConventions::detect(true, None, &subjects(&["Add x", "Fix y"]));
        assert_eq!(found.style, CommitStyle::Conventional);
    }

    #[test]
    fn no_history_is_conventional() {
        let found = CommitConventions::detect(false, None, &[]);
        assert_eq!(found.style, CommitStyle::Conventional);
        assert_eq!(found.describe(), None);
    }

    #[test]
    fn unknown_types_and_merges_are_not_conventional() {
        assert!(!is_conventional("wip: x"));
        assert!(!is_conventional("feat(: x"));
        assert!(is_conventional("feat(a)!: x"));
        assert_eq!(filter_subjects("Merge branch 'x'\nfix: a\n"), ["fix: a"]);
    }

    fn fake(dir: &Path, name: &str, body: &str) -> ConfigCommand {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        ConfigCommand {
            program: path.display().to_string(),
            args: Vec::new(),
        }
    }

    #[tokio::test]
    async fn print_config_falls_back_to_the_primary_checkout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (worktree, primary) = (tmp.path().join("wt"), tmp.path().join("primary"));
        std::fs::create_dir_all(&worktree).expect("mkdir");
        std::fs::create_dir_all(&primary).expect("mkdir");
        std::fs::write(worktree.join("commitlint.config.js"), "").expect("config");
        std::fs::write(primary.join("node_modules"), "").expect("marker");
        // Works only where the marker exists, as commitlint does where node_modules does.
        let command = fake(
            tmp.path(),
            "fake-commitlint",
            &format!(
                "test -e node_modules || exit 1\necho '{}'",
                PRINTED.replace('\n', " ")
            ),
        );
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let found = collect(&git, &worktree, Some(&primary), "HEAD", &command, &cancel).await;
        assert_eq!(found.style, CommitStyle::Conventional);
        assert_eq!(
            found.rules.expect("rules").scope_enum,
            ["native-apps", "shared"]
        );
        let without = collect(&git, &worktree, None, "HEAD", &command, &cancel).await;
        assert_eq!(without.rules, None);
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn conv(rules: LintRules, examples: &[&str]) -> CommitConventions {
        CommitConventions {
            style: CommitStyle::Conventional,
            rules: Some(rules),
            examples: examples.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn enum_rules() -> LintRules {
        LintRules {
            scope_enum: vec!["web".into(), "api".into(), "docs".into()],
            ..LintRules::default()
        }
    }

    #[test]
    fn a_path_segment_picks_the_enum_scope() {
        let c = conv(enum_rules(), &["feat(web): a", "feat(web): b"]);
        assert_eq!(
            c.scope(&["libs/api/src/x.rs".into()]).as_deref(),
            Some("api")
        );
    }

    #[test]
    fn the_most_used_enum_scope_is_next() {
        let c = conv(
            enum_rules(),
            &[
                "fix(api): a",
                "feat(other): b",
                "fix(api): c",
                "fix(docs): d",
            ],
        );
        assert_eq!(c.scope(&["README.md".into()]).as_deref(), Some("api"));
    }

    #[test]
    fn the_first_enum_entry_is_last() {
        let c = conv(enum_rules(), &["fix: a"]);
        assert_eq!(c.scope(&[]).as_deref(), Some("web"));
    }

    #[test]
    fn no_enum_uses_the_most_used_scope_only_when_required() {
        let rules = LintRules {
            scope_empty_never: true,
            ..LintRules::default()
        };
        let c = conv(rules, &["fix(a): x", "fix(b): y", "fix(b): z"]);
        assert_eq!(c.scope(&[]).as_deref(), Some("b"));
        let c = conv(LintRules::default(), &["fix(b): y"]);
        assert_eq!(c.scope(&[]), None);
    }
}
