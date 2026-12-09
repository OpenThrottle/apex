//! Skill usage (plan 01a25698): which agent skills were called, how, and how they ended, read
//! from the agent CLIs' local transcripts. Name only: a record never holds the skill's arguments or
//! the working folder's path.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnixMillis;

/// How a skill was called.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillCallPath {
    /// The agent chose it: Claude Code's `Skill` tool, or Codex reading the skill's `SKILL.md`.
    Tool,
    /// The user typed it: a `/command` (Claude Code) or a `$skill` mention (Codex).
    Command,
    /// Either of the above inside a subagent, counted for its parent session.
    Subagent,
}

impl SkillCallPath {
    /// Every path, in display order.
    pub const ALL: [Self; 3] = [Self::Tool, Self::Command, Self::Subagent];

    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Command => "command",
            Self::Subagent => "subagent",
        }
    }
}

impl fmt::Display for SkillCallPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SkillCallPath {
    type Err = SkillUsageParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|path| path.as_str() == text)
            .ok_or_else(|| SkillUsageParseError(text.to_owned()))
    }
}

/// How a skill run ended, as the skill reported it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillOutcome {
    Success,
    Error,
    Abandoned,
}

impl SkillOutcome {
    /// Every outcome, in display order.
    pub const ALL: [Self; 3] = [Self::Success, Self::Error, Self::Abandoned];

    /// The stored name, also what `--outcome` takes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Abandoned => "abandoned",
        }
    }
}

impl fmt::Display for SkillOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SkillOutcome {
    type Err = SkillUsageParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == text)
            .ok_or_else(|| SkillUsageParseError(text.to_owned()))
    }
}

/// The command a skill ends with to report its outcome. `ot` runs it (it only checks its arguments)
/// and the transcript scan reads it back, so both build on these names.
pub const OUTCOME_COMMAND: &str = "ot skill-usage outcome";
/// The flag naming the skill in [`OUTCOME_COMMAND`].
pub const OUTCOME_SKILL_FLAG: &str = "--skill";
/// The flag naming the [`SkillOutcome`] in [`OUTCOME_COMMAND`].
pub const OUTCOME_OUTCOME_FLAG: &str = "--outcome";

/// The exact line a skill runs to report `outcome`:
/// `ot skill-usage outcome --skill <skill> --outcome <outcome>`.
#[must_use]
pub fn outcome_command(skill: &str, outcome: SkillOutcome) -> String {
    format!("{OUTCOME_COMMAND} {OUTCOME_SKILL_FLAG} {skill} {OUTCOME_OUTCOME_FLAG} {outcome}")
}

/// A stored name that is not a known path or outcome.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown skill usage value {0:?}")]
pub struct SkillUsageParseError(pub String);

/// One skill call, as read from a transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCall {
    /// The agent CLI, such as `claude` or `codex`.
    pub agent: String,
    /// The transcript's id for the call (a tool use id, a line id); unique within the agent, so
    /// reading a transcript again stores nothing twice.
    pub call_key: String,
    /// The session, the parent's for a call inside a subagent.
    pub session_id: String,
    pub skill: String,
    pub path: SkillCallPath,
    /// The session's git remote, in the canonical https form; `None` outside a repository.
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub called_at: UnixMillis,
}

/// A skill's own report of how it ended (`ot skill-usage outcome --skill X --outcome Y`, or v1's
/// `skill-usage-outcome.cjs`), tied to the latest call of that skill in the same session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillOutcomeReport {
    pub agent: String,
    /// The transcript's id for the command that reported it; unique within the agent.
    pub outcome_key: String,
    pub session_id: String,
    pub skill: String,
    pub outcome: SkillOutcome,
    pub at: UnixMillis,
}

/// What a transcript line says about skills.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillEvent {
    Call(SkillCall),
    Outcome(SkillOutcomeReport),
}

/// What to count: calls in `[start, end)`, optionally of one agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillUsageWindow {
    pub start: UnixMillis,
    pub end: UnixMillis,
    pub agent: Option<String>,
}

/// Calls split by how they ended; `none` is a call that never reported an outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillOutcomeCounts {
    pub success: u64,
    pub error: u64,
    pub abandoned: u64,
    pub none: u64,
}

/// Calls split by how they were made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillPathCounts {
    pub tool: u64,
    pub command: u64,
    pub subagent: u64,
}

/// One skill's calls over a window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsageStats {
    pub skill: String,
    pub calls: u64,
    pub outcomes: SkillOutcomeCounts,
    pub paths: SkillPathCounts,
    /// Distinct sessions that called it (per agent).
    pub sessions: u64,
    pub last_called_at: UnixMillis,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for path in SkillCallPath::ALL {
            assert_eq!(path.as_str().parse(), Ok(path));
        }
        for outcome in SkillOutcome::ALL {
            assert_eq!(outcome.as_str().parse(), Ok(outcome));
        }
        assert!("done".parse::<SkillOutcome>().is_err());
    }

    #[test]
    fn the_outcome_command_is_pinned() {
        assert_eq!(
            outcome_command("github-commit", SkillOutcome::Abandoned),
            "ot skill-usage outcome --skill github-commit --outcome abandoned"
        );
    }
}
