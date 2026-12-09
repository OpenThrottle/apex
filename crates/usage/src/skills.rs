//! Skill calls and outcomes in transcript text (plan 01a25698), shared by every reader.
//!
//! - An outcome is a shell command running `ot skill-usage outcome --skill X --outcome Y`, or v1's
//!   `skill-usage-outcome.cjs --skill X --outcome Y` (usually `node "$r" --skill …` after
//!   `r=…/skill-usage-outcome.cjs`, sometimes in a `for s in a b; do … --skill $s …; done` loop).
//! - Codex has no skill tool: the agent reads the skill's `SKILL.md` with a shell command, and a
//!   `$skill` the user typed arrives as an injected `<skill><name>X</name>…` message.
//! - A session's git remote comes from its working folder's git config, read directly (no `git`
//!   process), in the canonical https form. The folder itself is never kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ot_store::domain::{
    OUTCOME_COMMAND, OUTCOME_OUTCOME_FLAG, OUTCOME_SKILL_FLAG, SkillCall, SkillCallPath,
    SkillEvent, SkillOutcome, SkillOutcomeReport, UnixMillis, normalize_remote_url,
};

/// Text that marks a command as v1's outcome script; apex's is [`OUTCOME_COMMAND`] without its
/// `ot ` (the binary may be called by its path).
const V1_OUTCOME_MARKER: &str = "skill-usage-outcome";

/// The skill file an agent opens to use a skill.
const SKILL_FILE: &str = "/SKILL.md";

/// Commands that print a file: reading `SKILL.md` with one of these is using the skill.
const READ_VERBS: [&str; 9] = [
    "cat", "sed", "head", "tail", "nl", "bat", "less", "more", "awk",
];

/// The longest skill name taken from a transcript; anything longer is not a name.
const NAME_MAX: usize = 128;

/// Whether `name` looks like a skill name: letters, digits, `-`, `_`, `.` and `:` (a plugin's
/// `plugin:skill`), not starting with a dot.
#[must_use]
pub(crate) fn is_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// A shell token without the quotes and punctuation around it.
fn clean(token: &str) -> &str {
    token.trim_matches(|c: char| matches!(c, '"' | '\'' | '\\' | ';' | ',' | '(' | ')' | '`'))
}

/// The command cut at `;`, `&&`, `||`, `|` and newlines, each piece as whitespace tokens. Quotes
/// are not honoured: a separator inside a quoted string splits it too, which only ever loses a
/// match, never invents one.
fn segments(command: &str) -> Vec<Vec<&str>> {
    command
        .split(['\n', ';', '|', '&'])
        .map(|piece| piece.split_whitespace().collect::<Vec<_>>())
        .filter(|tokens| !tokens.is_empty())
        .collect()
}

/// The value of `--flag value` or `--flag=value` in `tokens`.
fn flag<'a>(tokens: &[&'a str], name: &str) -> Option<&'a str> {
    let mut iter = tokens.iter();
    while let Some(token) = iter.next() {
        let token = clean(token);
        if token == name {
            return iter.next().map(|value| clean(value));
        }
        if let Some(value) = token
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
        {
            return Some(clean(value));
        }
    }
    None
}

/// The words of the nearest `for <var> in <words>` before segment `before`.
fn loop_words<'a>(segments: &[Vec<&'a str>], before: usize, var: &str) -> Vec<&'a str> {
    segments[..before]
        .iter()
        .rev()
        .find_map(|tokens| match tokens.as_slice() {
            ["for", name, "in", words @ ..] if *name == var => {
                Some(words.iter().map(|word| clean(word)).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// Every skill outcome a shell command reports, in order. Empty unless the command runs the
/// outcome CLI or v1's script.
#[must_use]
pub(crate) fn outcome_reports(command: &str) -> Vec<(String, SkillOutcome)> {
    let cli_marker = OUTCOME_COMMAND
        .strip_prefix("ot ")
        .unwrap_or(OUTCOME_COMMAND);
    if !command.contains(cli_marker) && !command.contains(V1_OUTCOME_MARKER) {
        return Vec::new();
    }
    let segments = segments(command);
    let mut reports = Vec::new();
    for (index, tokens) in segments.iter().enumerate() {
        let (Some(skill), Some(outcome)) = (
            flag(tokens, OUTCOME_SKILL_FLAG),
            flag(tokens, OUTCOME_OUTCOME_FLAG),
        ) else {
            continue;
        };
        let Ok(outcome) = outcome.parse::<SkillOutcome>() else {
            continue;
        };
        let skills = match skill.strip_prefix('$') {
            Some(var) => loop_words(&segments, index, var.trim_matches(['{', '}'])),
            None => vec![skill],
        };
        reports.extend(
            skills
                .into_iter()
                .filter(|skill| is_skill_name(skill))
                .map(|skill| (skill.to_owned(), outcome)),
        );
    }
    reports
}

/// The skills whose `SKILL.md` a shell command prints (`sed -n '1,200p' …/ot-plans/SKILL.md`),
/// named by the file's folder, each once.
#[must_use]
pub(crate) fn skill_file_reads(command: &str) -> Vec<String> {
    let mut skills: Vec<String> = Vec::new();
    for tokens in segments(command) {
        let verb = tokens
            .first()
            .map(|first| clean(first))
            .map(|first| first.rsplit('/').next().unwrap_or(first));
        if !verb.is_some_and(|verb| READ_VERBS.contains(&verb)) {
            continue;
        }
        for token in &tokens[1..] {
            let Some(folder) = clean(token).strip_suffix(SKILL_FILE) else {
                continue;
            };
            let name = folder.rsplit('/').next().unwrap_or(folder);
            if is_skill_name(name) && !skills.iter().any(|known| known == name) {
                skills.push(name.to_owned());
            }
        }
    }
    skills
}

/// The skill a Codex `<skill><name>X</name>…</skill>` message injects.
#[must_use]
pub(crate) fn injected_skill(text: &str) -> Option<String> {
    let body = text.trim_start().strip_prefix("<skill>")?;
    let (_, rest) = body.split_once("<name>")?;
    let (name, _) = rest.split_once("</name>")?;
    let name = name.trim();
    is_skill_name(name).then(|| name.to_owned())
}

/// The `[remote "origin"]` url in a git config's text, else the first remote's.
fn remote_in_config(text: &str) -> Option<String> {
    let mut section: Option<String> = None;
    let mut first: Option<String> = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .strip_prefix("remote ")
                .map(|name| name.trim().trim_matches('"').to_owned());
            continue;
        }
        let Some(remote) = &section else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "url" {
            continue;
        }
        let url = value.trim().trim_matches('"').to_owned();
        if remote == "origin" {
            return Some(url);
        }
        first.get_or_insert(url);
    }
    first
}

/// The repository's shared git folder for `git_dir`: itself, or what its `commondir` names (a
/// linked worktree's).
fn common_dir(git_dir: &Path) -> PathBuf {
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => {
            let common = Path::new(text.trim());
            if common.is_absolute() {
                common.to_path_buf()
            } else {
                git_dir.join(common)
            }
        }
        Err(_) => git_dir.to_path_buf(),
    }
}

/// The git config of the repository holding `folder`, found by walking up to its `.git`.
fn git_config(folder: &Path) -> Option<PathBuf> {
    for dir in folder.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some(common_dir(&dot_git).join("config"));
        }
        if dot_git.is_file() {
            let text = std::fs::read_to_string(&dot_git).ok()?;
            let target = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?;
            let target = Path::new(target.trim());
            let git_dir = if target.is_absolute() {
                target.to_path_buf()
            } else {
                dir.join(target)
            };
            return Some(common_dir(&git_dir).join("config"));
        }
    }
    None
}

/// A git remote in its canonical https form, or `None` for one on this machine (`file://`, a
/// path), which would name a folder.
#[must_use]
pub(crate) fn clean_remote(url: &str) -> Option<String> {
    normalize_remote_url(url).filter(|remote| remote.starts_with("https://"))
}

/// The canonical remote of the repository holding `folder`, or `None` outside one (or when the
/// folder is gone).
#[must_use]
pub(crate) fn remote_of(folder: &Path) -> Option<String> {
    let config = git_config(folder)?;
    let text = std::fs::read_to_string(config).ok()?;
    clean_remote(&remote_in_config(&text)?)
}

/// [`remote_of`], remembered per folder for one reader's life, so a session's every skill call
/// reads its git config once.
#[derive(Debug, Default)]
pub(crate) struct Remotes {
    known: Mutex<HashMap<String, Option<String>>>,
}

impl Remotes {
    #[must_use]
    pub(crate) fn of(&self, folder: &str) -> Option<String> {
        if folder.is_empty() {
            return None;
        }
        if let Ok(known) = self.known.lock()
            && let Some(remote) = known.get(folder)
        {
            return remote.clone();
        }
        let remote = remote_of(Path::new(folder));
        if let Ok(mut known) = self.known.lock() {
            known.insert(folder.to_owned(), remote.clone());
        }
        remote
    }
}

/// A branch worth recording: not empty and not a detached `HEAD`.
#[must_use]
pub(crate) fn branch(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|name| !name.is_empty() && *name != "HEAD")
        .map(str::to_owned)
}

/// Where a line's skill events happen: the session, path, repository and time they are stored with.
pub(crate) struct Place {
    pub(crate) agent: &'static str,
    pub(crate) session_id: String,
    pub(crate) path: SkillCallPath,
    pub(crate) remote: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) at: UnixMillis,
}

impl Place {
    /// A call through `path`, or through the subagent path when the place is a subagent's.
    pub(crate) fn call(&self, key: &str, skill: &str, path: SkillCallPath) -> SkillEvent {
        SkillEvent::Call(SkillCall {
            agent: self.agent.to_owned(),
            call_key: key.to_owned(),
            session_id: self.session_id.clone(),
            skill: skill.to_owned(),
            path: if self.path == SkillCallPath::Subagent {
                SkillCallPath::Subagent
            } else {
                path
            },
            remote: self.remote.clone(),
            branch: self.branch.clone(),
            called_at: self.at,
        })
    }

    /// An outcome reported here.
    pub(crate) fn outcome(&self, key: String, skill: String, outcome: SkillOutcome) -> SkillEvent {
        SkillEvent::Outcome(SkillOutcomeReport {
            agent: self.agent.to_owned(),
            outcome_key: key,
            session_id: self.session_id.clone(),
            skill,
            outcome,
            at: self.at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reports(command: &str) -> Vec<(String, SkillOutcome)> {
        outcome_reports(command)
    }

    #[test]
    fn the_new_cli_reports_an_outcome() {
        assert_eq!(
            reports("ot skill-usage outcome --skill github-commit --outcome success"),
            [("github-commit".to_owned(), SkillOutcome::Success)]
        );
        assert_eq!(
            reports("cd /x && ot skill-usage outcome --skill=ot-plans --outcome=error || true"),
            [("ot-plans".to_owned(), SkillOutcome::Error)]
        );
    }

    /// The other half of `applications/cli`'s `the_outcome_command_runs_and_exits_zero`: the line
    /// `ot` accepts is the line the scan reads.
    #[test]
    fn the_shared_outcome_command_is_read() {
        for outcome in SkillOutcome::ALL {
            let command = ot_store::domain::outcome_command("ot-plans", outcome);
            assert_eq!(reports(&command), [("ot-plans".to_owned(), outcome)]);
        }
    }

    #[test]
    fn v1s_script_reports_an_outcome() {
        let command = r#"cd /w && r="$(command -v skill-usage-outcome.cjs || echo "$(git rev-parse --show-toplevel)/plugins/openthrottle/bin/skill-usage-outcome.cjs")"; if [ -f "$r" ]; then node "$r" --skill github-squash --outcome abandoned 2>&1 | tail -1; fi"#;
        assert_eq!(
            reports(command),
            [("github-squash".to_owned(), SkillOutcome::Abandoned)]
        );
    }

    #[test]
    fn the_guarded_line_in_the_skills_reports_its_outcome() {
        let command = "if command -v ot >/dev/null 2>&1; then ot skill-usage outcome --skill github-commit --outcome error; fi";
        assert_eq!(
            reports(command),
            [("github-commit".to_owned(), SkillOutcome::Error)]
        );
    }

    #[test]
    fn a_loop_reports_each_skill() {
        let command = r#"for s in github-pull-request ot-loop; do r="$(command -v skill-usage-outcome.cjs)"; if [ -f "$r" ]; then node "$r" --skill $s --outcome success; fi; done"#;
        assert_eq!(
            reports(command),
            [
                ("github-pull-request".to_owned(), SkillOutcome::Success),
                ("ot-loop".to_owned(), SkillOutcome::Success),
            ]
        );
    }

    #[test]
    fn other_commands_report_nothing() {
        assert!(reports("node x.js --skill a --outcome success").is_empty());
        assert!(reports("ot skill-usage outcome --skill a --outcome done").is_empty());
        assert!(reports("ot skill-usage outcome --skill '' --outcome success").is_empty());
        assert!(reports("grep -rn skill-usage-outcome .").is_empty());
    }

    #[test]
    fn reading_a_skill_file_uses_the_skill() {
        assert_eq!(
            skill_file_reads("sed -n '1,200p' /h/.codex/skills/ot-plans/SKILL.md"),
            ["ot-plans"]
        );
        assert_eq!(
            skill_file_reads(
                "cd /r && cat skills/a/SKILL.md skills/b/SKILL.md && head -50 skills/a/SKILL.md"
            ),
            ["a", "b"]
        );
        assert!(skill_file_reads("ls skills/*/SKILL.md").is_empty());
        assert!(skill_file_reads("rg name skills/a/SKILL.md").is_empty());
    }

    #[test]
    fn an_injected_skill_names_itself() {
        assert_eq!(
            injected_skill(
                "<skill>\n<name>ot-plans</name>\n<path>/x/SKILL.md</path>\nbody</skill>"
            ),
            Some("ot-plans".to_owned())
        );
        assert_eq!(injected_skill("please use <skill>"), None);
    }

    #[test]
    fn a_remote_comes_from_the_git_config() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git/worktrees/wt"))?;
        std::fs::create_dir_all(repo.join("src"))?;
        std::fs::write(
            repo.join(".git/config"),
            "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://example.com/u/r\n\
             [remote \"origin\"]\n\turl = git@GitHub.com:Org/Repo.git\n",
        )?;
        assert_eq!(
            remote_of(&repo.join("src")).as_deref(),
            Some("https://github.com/Org/Repo")
        );

        // A linked worktree: `.git` is a file naming its git folder, whose commondir is shared.
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree)?;
        let git_dir = repo.join(".git/worktrees/wt");
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )?;
        std::fs::write(git_dir.join("commondir"), "../..\n")?;
        assert_eq!(
            remote_of(&worktree).as_deref(),
            Some("https://github.com/Org/Repo")
        );

        assert_eq!(remote_of(&dir.path().join("elsewhere")), None);
        assert_eq!(clean_remote("file:///srv/git/r.git"), None);
        Ok(())
    }
}
