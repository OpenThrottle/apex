//! The work ledger: what a run, or a commit carrying `Plan-Id:` footers, shipped.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{ArtifactId, PlanId, RepositoryId, RunId, StatusParseError, TaskId, UnixMillis};

/// What an artifact is. Both kinds are idempotent: recording the same one twice is a no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// A commit, identified by its sha.
    GitCommit,
    /// A pull request, identified by its number.
    PullRequest,
}

impl ArtifactKind {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitCommit => "git_commit",
            Self::PullRequest => "pull_request",
        }
    }
}

impl FromStr for ArtifactKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::GitCommit, Self::PullRequest]
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An artifact attached to one subject: a plan, optionally one of its tasks. An artifact with
/// several subjects (a commit whose message names several plans) is listed once per subject.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkArtifact {
    pub id: ArtifactId,
    pub kind: ArtifactKind,
    pub repository_id: RepositoryId,
    /// The identity within the repository: the sha, or the pull request number as text.
    pub external_key: String,
    pub sha: Option<String>,
    pub pr_number: Option<i64>,
    pub plan_id: PlanId,
    pub task_id: Option<TaskId>,
    /// The run that shipped it, when known.
    pub run_id: Option<RunId>,
    pub created_at: UnixMillis,
}

/// An artifact to record. Exactly one of `sha` (for a commit) or `pr_number` (for a pull request)
/// is set, matching `kind`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewArtifact {
    pub plan_id: PlanId,
    pub task_id: Option<TaskId>,
    pub run_id: Option<RunId>,
    pub kind: ArtifactKind,
    pub repository_id: RepositoryId,
    pub sha: Option<String>,
    pub pr_number: Option<i64>,
}

impl NewArtifact {
    /// The artifact's identity (`external_key`), with a sha lower-cased, or why the input is
    /// not a valid artifact.
    pub fn external_key(&self) -> Result<String, String> {
        match (self.kind, self.sha.as_deref(), self.pr_number) {
            (ArtifactKind::GitCommit, Some(sha), None) if is_commit_sha(sha) => {
                Ok(sha.to_ascii_lowercase())
            }
            (ArtifactKind::GitCommit, Some(sha), None) => {
                Err(format!("{sha:?} is not a full commit sha"))
            }
            (ArtifactKind::GitCommit, _, _) => Err("a git_commit needs a sha only".to_owned()),
            (ArtifactKind::PullRequest, None, Some(n)) if n >= 1 => Ok(n.to_string()),
            (ArtifactKind::PullRequest, None, Some(_)) => {
                Err("a pull request number starts at 1".to_owned())
            }
            (ArtifactKind::PullRequest, _, _) => {
                Err("a pull_request needs a pr_number only".to_owned())
            }
        }
    }
}

/// Whether `text` is a full commit sha: 40 (SHA-1) or 64 (SHA-256) hex digits.
#[must_use]
pub fn is_commit_sha(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The plans and tasks a commit message names in `Plan-Id:` and `Task-Id:` footers, in order of
/// appearance and without repeats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitFooters {
    pub plan_ids: Vec<PlanId>,
    pub task_ids: Vec<TaskId>,
}

/// Read the footers out of a commit message. Any line `Plan-Id: <uuid>` or `Task-Id: <uuid>`
/// counts (the key is case-insensitive), wherever it is: a GitHub squash message concatenates
/// its commits' messages, so the footers are not always in the last paragraph. Lines whose value
/// is not a UUID are ignored.
#[must_use]
pub fn parse_commit_footers(message: &str) -> CommitFooters {
    let mut footers = CommitFooters::default();
    for line in message.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if key.trim().eq_ignore_ascii_case("plan-id") {
            if let Ok(id) = value.parse::<PlanId>()
                && !footers.plan_ids.contains(&id)
            {
                footers.plan_ids.push(id);
            }
        } else if key.trim().eq_ignore_ascii_case("task-id")
            && let Ok(id) = value.parse::<TaskId>()
            && !footers.task_ids.contains(&id)
        {
            footers.task_ids.push(id);
        }
    }
    footers
}

/// The pull request number a GitHub squash commit's subject ends with: `feat: x (#123)` is 123.
#[must_use]
pub fn squash_pr_number(subject: &str) -> Option<i64> {
    let digits = subject.trim_end().strip_suffix(')')?;
    let (_, number) = digits.rsplit_once("(#")?;
    let number: i64 = number.parse().ok()?;
    (number >= 1).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
    const TASK_A: &str = "11111111-1111-4111-8111-111111111111";
    const TASK_B: &str = "22222222-2222-4222-8222-222222222222";

    #[test]
    fn footers_tolerate_several_repeats_and_junk() {
        let message = format!(
            "feat: x\n\nbody\n\nPlan-Id: {PLAN}\nTask-Id: {TASK_A}\n\n* more\n\nplan-id: {PLAN}\n\
             TASK-ID:{TASK_B}\nTask-Id: not-a-uuid\nSee: https://example.com\n"
        );
        let footers = parse_commit_footers(&message);
        assert_eq!(footers.plan_ids.len(), 1);
        assert_eq!(footers.plan_ids[0].to_string(), PLAN);
        let tasks: Vec<_> = footers.task_ids.iter().map(ToString::to_string).collect();
        assert_eq!(tasks, [TASK_A, TASK_B]);
    }

    #[test]
    fn squash_subjects() {
        assert_eq!(squash_pr_number("feat(x): thing (#42)"), Some(42));
        assert_eq!(squash_pr_number("feat: thing (#42)  "), Some(42));
        assert_eq!(squash_pr_number("feat: thing (#42) more"), None);
        assert_eq!(squash_pr_number("feat: thing (#0)"), None);
        assert_eq!(squash_pr_number("feat: thing (#x)"), None);
        assert_eq!(squash_pr_number("feat: thing"), None);
    }

    #[test]
    fn artifact_keys_are_checked() {
        let base = NewArtifact {
            plan_id: PlanId::new_v7(),
            task_id: None,
            run_id: None,
            kind: ArtifactKind::GitCommit,
            repository_id: RepositoryId::new_v7(),
            sha: Some("A".repeat(40)),
            pr_number: None,
        };
        assert_eq!(base.external_key().as_deref(), Ok("a".repeat(40).as_str()));
        let short = NewArtifact {
            sha: Some("abc".to_owned()),
            ..base.clone()
        };
        assert!(short.external_key().is_err());
        let both = NewArtifact {
            pr_number: Some(3),
            ..base.clone()
        };
        assert!(both.external_key().is_err());
        let pr = NewArtifact {
            kind: ArtifactKind::PullRequest,
            sha: None,
            pr_number: Some(7),
            ..base
        };
        assert_eq!(pr.external_key().as_deref(), Ok("7"));
    }
}
