//! Plan runs.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    AgentAccountRecord, CheckoutId, JobId, LoopId, PlanId, RunId, StatusParseError, UnixMillis,
};

/// Where a run is. `Queued` and `InProgress` are open; the rest are settled and never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RunStatus {
    Queued,
    InProgress,
    Completed,
    Failed,
    Cancelled,
    /// Contact was lost with whoever was executing it.
    Stale,
}

impl RunStatus {
    /// Every status, in declaration order.
    pub const ALL: [Self; 6] = [
        Self::Queued,
        Self::InProgress,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::Stale,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "QUEUED",
            Self::InProgress => "IN_PROGRESS",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::Stale => "STALE",
        }
    }

    /// Whether the run is over: nothing more will happen on it.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        !matches!(self, Self::Queued | Self::InProgress)
    }
}

impl FromStr for RunStatus {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One execution of a plan: queued on the daemon's job runner, or registered by an interactive
/// agent session that reports its own progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRun {
    pub id: RunId,
    pub plan_id: PlanId,
    /// Who executes it: an agent driver such as `claude`, or `stub`.
    pub driver: String,
    /// The model the run was pinned to: the one it was started with, else the plan's run config
    /// `run.model`. None when nothing pinned one and each task's model was routed on its own;
    /// [`Self::session_models`] then says what ran.
    pub model: Option<String>,
    pub branch: Option<String>,
    /// The folder the run works in.
    pub checkout: Option<String>,
    /// The registered checkout the folder resolved to, when it did. Cleared if that checkout is
    /// deregistered; `checkout` keeps the path.
    pub checkout_id: Option<CheckoutId>,
    pub status: RunStatus,
    /// How many times an executor started it. More than one means it survived a crash.
    pub attempts: i64,
    /// When a stop was asked for. The executor notices at its next boundary and settles the run
    /// `CANCELLED`.
    pub cancel_requested_at: Option<UnixMillis>,
    pub last_heartbeat_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    pub settled_at: Option<UnixMillis>,
    /// The commit the run ended on.
    pub head_sha: Option<String>,
    pub pr_number: Option<i64>,
    /// The web address of the run's pull request, learnt from the forge when it merged (OT plan
    /// 700f39eb). None until then.
    #[serde(default)]
    pub pr_url: Option<String>,
    /// When the forge reported the run's pull request merged; none until then.
    #[serde(default)]
    pub pr_merged_at: Option<UnixMillis>,
    /// Why it settled the way it did, when that is worth saying (a failure's cause). A run
    /// recovered by hand keeps the failure it first settled with.
    pub settled_reason: Option<String>,
    /// The ref its branch started from and its pull request targets, recorded when its worktree
    /// was first prepared; a retarget (the stacked-on loop's pull request merged, or its branch
    /// was deleted) moves it to the default branch. None until then, and for interactive runs.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// The commit `base_branch` pointed at when recorded. The runner works from this, never the
    /// branch name, so deleting the base branch cannot fail the run.
    #[serde(default)]
    pub base_sha: Option<String>,
    /// When a `FAILED` run was settled `COMPLETED` by hand ("Mark recovered") with the commit and
    /// pull request its work shipped as. None for every other run.
    #[serde(default)]
    pub recovered_at: Option<UnixMillis>,
    /// The loop this run is an attempt of (OT plan 01a25266); none for an interactive run or one
    /// from before loops.
    #[serde(default)]
    pub loop_id: Option<LoopId>,
    /// The job that executes it; none for an interactive run.
    pub job_id: Option<JobId>,
    /// The account the run bills: that of the latest task session begun since the run was created
    /// (and before it settled). None until a task session resolves one.
    #[serde(default)]
    pub agent_account: Option<AgentAccountRecord>,
    /// The models the run's task sessions recorded, each once, in order of first use: the task
    /// sessions begun since the run was created (and before it settled), like `agent_account`.
    #[serde(default)]
    pub session_models: Vec<String>,
}

impl PlanRun {
    /// The model to show for the run: the pinned [`Self::model`], else what its task sessions
    /// ran (`a, b` when routing picked more than one). None until a session records one.
    #[must_use]
    pub fn model_label(&self) -> Option<String> {
        self.model
            .clone()
            .or_else(|| (!self.session_models.is_empty()).then(|| self.session_models.join(", ")))
    }
}

/// A skill a run injects, and where it came from (for example `repository`, `plan`, `foreign`),
/// or one it left out and why (a hidden skill, OT plan 01a23a7f; `source` is then where it was
/// hidden: `global` or `repository`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSkill {
    pub run_id: RunId,
    pub skill_slug: String,
    pub source: String,
    /// Why the run left it out; `None` when it injected it.
    #[serde(default)]
    pub skip_reason: Option<String>,
}

/// An MCP server a run was given, or an enabled one it was not (OT plan c95247a4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunMcpServer {
    pub run_id: RunId,
    /// The instance's name when the run started.
    pub name: String,
    pub included: bool,
    /// Why it was left out; `None` when included.
    pub skip_reason: Option<String>,
    /// Whether it ran with its repository's own transport rather than the instance's (OT plan
    /// 01a23a7f).
    #[serde(default)]
    pub repository_transport: bool,
    /// The hosts the run's browser could open, subdomains included. Only the `browser` server a
    /// repository's `.openthrottle/browser.json` gave the run has any (OT plan 01a2631d).
    #[serde(default)]
    pub sites: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_round_trip_and_match_serde() -> Result<(), Box<dyn std::error::Error>> {
        for status in RunStatus::ALL {
            assert_eq!(status.as_str().parse::<RunStatus>()?, status);
            assert_eq!(serde_json::to_string(&status)?, format!("\"{status}\""));
        }
        Ok(())
    }

    #[test]
    fn only_queued_and_in_progress_are_open() {
        let open: Vec<_> = RunStatus::ALL
            .into_iter()
            .filter(|s| !s.is_settled())
            .collect();
        assert_eq!(open, [RunStatus::Queued, RunStatus::InProgress]);
    }
}
