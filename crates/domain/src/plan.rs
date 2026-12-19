//! Plans.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChainId, LoopId, Patch, PlanId, ProjectId, RunStatus, TaskId, UnixMillis, WorkStatus};

/// A plan: a goal and the ordered tasks that reach it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: PlanId,
    pub title: String,
    pub description: Option<String>,
    pub status: WorkStatus,
    pub author: String,
    pub category: String,
    pub summary: Option<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    pub completed_at: Option<UnixMillis>,
    pub assignee: Option<String>,
    /// How runs of this plan are configured (free-form JSON, versioned by its own `version`).
    pub run_config: Option<Value>,
    /// Hooks to run around the plan's jobs (free-form JSON).
    pub job_run_hooks: Option<Value>,
    /// The repository the OT Loop runs this plan in (ADR-25); a foreign key to `repositories`.
    pub repository_id: Option<String>,
    /// The project the plan belongs to, if any (ADR-25).
    pub project_id: Option<ProjectId>,
}

/// What a caller supplies to create a plan. The id is optional so the v1 importer can keep v1's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPlan {
    #[serde(default)]
    pub id: Option<PlanId>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub author: String,
    pub category: String,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub run_config: Option<Value>,
    #[serde(default)]
    pub job_run_hooks: Option<Value>,
    #[serde(default)]
    pub repository_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    /// Tags attached in the same transaction as the plan. A duplicate within the list is kept once.
    #[serde(default)]
    pub tags: Vec<NewPlanTag>,
}

/// One item of a batch create: a [`NewPlan`] plus the fields a plain create leaves at their default,
/// so a batch needs no follow-up update (and the batch stays one transaction).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDraft {
    pub plan: NewPlan,
    /// The starting status; `None` is `PENDING`.
    #[serde(default)]
    pub status: Option<WorkStatus>,
    #[serde(default)]
    pub summary: Option<String>,
}

/// A partial update: a `None` or [`Patch::Keep`] field is left alone; a nullable field can also be
/// cleared with [`Patch::Clear`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub description: Patch<String>,
    #[serde(default)]
    pub status: Option<WorkStatus>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub summary: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub assignee: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub run_config: Patch<Value>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub job_run_hooks: Patch<Value>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub repository_id: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub project_id: Patch<ProjectId>,
}

/// A plan as a list shows it: the plan, and each of its tasks' status in run order, which is
/// enough for a progress count that `task.statusChanged` events can keep current by task id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanListItem {
    pub plan: Plan,
    pub tasks: Vec<(TaskId, WorkStatus)>,
    /// The titles of `tasks`, index for index, so a row can name the task a run is on. Empty from
    /// an older daemon; a task added since the page loaded has none.
    #[serde(default)]
    pub task_titles: Vec<String>,
    /// The plan's newest run, by creation; none for a plan never run.
    #[serde(default)]
    pub latest_run: Option<PlanLatestRun>,
    /// Those of `tasks` whose work waits for the reviewer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_review: Vec<TaskId>,
    /// Where the plan waits to start: for a loop slot, or in a chain. None when it waits for
    /// neither. Derived at read time from the loop's and the chain entry's state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<PlanQueue>,
}

/// How a plan waits to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanQueueKind {
    /// Its loop is `WAITING` for a slot.
    Slot,
    /// Its chain entry is `QUEUED`.
    Chain,
}

/// A plan's place in a queue (see [`PlanListItem::queued`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanQueue {
    pub kind: PlanQueueKind,
    /// The waiting loop; for a chain entry, its loop when it has one.
    #[serde(default)]
    pub loop_id: Option<LoopId>,
    /// The chain, for [`PlanQueueKind::Chain`].
    #[serde(default)]
    pub chain_id: Option<ChainId>,
    /// The chain's name, for [`PlanQueueKind::Chain`].
    #[serde(default)]
    pub loop_name: Option<String>,
    /// 1-based: in the slot line (the claim order), or among the chain's queued entries.
    pub position: u32,
}

/// What a plan list row needs of the plan's newest run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLatestRun {
    pub status: RunStatus,
    pub branch: Option<String>,
}

/// How `plan.page` orders plans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanSort {
    /// Newest created first: the order a call naming no sort gets.
    #[default]
    Created,
    /// Most recently updated first.
    Updated,
    /// Title A to Z, ignoring case.
    Title,
}

/// The tag a plan run puts on its plan when an agent made a trust call, a decision marked
/// `[trust]` (OT plan 01a26736): the user should review it before the pull request merges.
pub const NEEDS_REVIEW_TAG: &str = "needs-review";

/// A tag on a plan, as v1's `plan_tags` returns it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanTag {
    /// Kebab-case slug; see [`check_tag`].
    pub tag: String,
    pub dimension: TagDimension,
    pub source: TagSource,
}

/// A tag to attach when a plan is created. The dimension defaults to `domain` and the source to
/// `agent`: apex has no tag vocabulary to look a dimension up in, and `ot-mcp`, the caller that
/// tags, is an agent surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPlanTag {
    pub tag: String,
    #[serde(default)]
    pub dimension: TagDimension,
    #[serde(default)]
    pub source: TagSource,
}

impl NewPlanTag {
    /// A tag with the default dimension and source.
    #[must_use]
    pub fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            dimension: TagDimension::default(),
            source: TagSource::default(),
        }
    }
}

/// The vocabulary axis of a tag (v1: `domain` is the subject area, `phase` the lifecycle stage).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TagDimension {
    #[default]
    Domain,
    Phase,
}

impl TagDimension {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Domain => "domain",
            Self::Phase => "phase",
        }
    }
}

impl FromStr for TagDimension {
    type Err = TagError;

    fn from_str(s: &str) -> Result<Self, TagError> {
        match s {
            "domain" => Ok(Self::Domain),
            "phase" => Ok(Self::Phase),
            other => Err(TagError(format!(
                "unknown tag dimension {other:?}; use domain or phase"
            ))),
        }
    }
}

/// Who wrote a tag (v1's provenance ladder: human > agent > server-llm).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TagSource {
    Human,
    #[default]
    Agent,
    ServerLlm,
}

impl TagSource {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
            Self::ServerLlm => "server-llm",
        }
    }
}

impl FromStr for TagSource {
    type Err = TagError;

    fn from_str(s: &str) -> Result<Self, TagError> {
        match s {
            "human" => Ok(Self::Human),
            "agent" => Ok(Self::Agent),
            "server-llm" => Ok(Self::ServerLlm),
            other => Err(TagError(format!(
                "unknown tag source {other:?}; use human, agent or server-llm"
            ))),
        }
    }
}

/// A tag that is not a valid slug, or a stored dimension or source that is not a known one.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TagError(pub String);

/// A tag is a kebab-case slug, as in v1 (`^[a-z0-9]+(-[a-z0-9]+)*$`): lower-case letters and
/// digits in runs separated by single hyphens.
pub fn check_tag(tag: &str) -> Result<(), TagError> {
    let valid = !tag.is_empty()
        && tag.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if valid {
        Ok(())
    } else {
        Err(TagError(format!(
            "invalid tag {tag:?}: a tag is kebab-case (lower-case letters and digits, single hyphens between them)"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_kebab_case_slugs() {
        for ok in ["follow-up", "a", "v2", "a-b-c", "0-1"] {
            assert_eq!(check_tag(ok), Ok(()), "{ok}");
        }
        for bad in ["", "Follow-up", "follow_up", "-a", "a-", "a--b", "a b", "ä"] {
            assert!(check_tag(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dimension_and_source_round_trip() {
        for d in [TagDimension::Domain, TagDimension::Phase] {
            assert_eq!(d.as_str().parse(), Ok(d));
        }
        for s in [TagSource::Human, TagSource::Agent, TagSource::ServerLlm] {
            assert_eq!(s.as_str().parse(), Ok(s));
        }
        assert!("nope".parse::<TagSource>().is_err());
    }

    #[test]
    fn a_payload_without_queued_still_parses() {
        let item = serde_json::json!({
            "plan": {
                "id": PlanId::new_v7(), "title": "t", "status": "PENDING", "author": "a",
                "category": "feature", "createdAt": 1, "updatedAt": 1,
            },
            "tasks": [],
        });
        let item: PlanListItem = serde_json::from_value(item).expect("an older payload parses");
        assert_eq!(item.queued, None);
    }
}
