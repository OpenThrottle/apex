//! Plans.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Patch, PlanId, UnixMillis, WorkStatus};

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
    /// The repository the plan works in. Plain text until repositories are a table of their own.
    pub repository_id: Option<String>,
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
}

/// A partial update: a `None` or [`Patch::Keep`] field is left alone; a nullable field can also be
/// cleared with [`Patch::Clear`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanPatch {
    #[serde(default)]
    pub title: Option<String>,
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
}
