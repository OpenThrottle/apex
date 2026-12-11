//! Tasks.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{OpenTaskReview, Patch, PlanId, TaskId, TaskReviewState, UnixMillis, WorkStatus};

/// One acceptance criterion. Usually text, but any JSON value is kept as given: v1 stored any
/// JSON here, and some plans keep structured items (a post's text, date and media) that an agent
/// reads and updates. Read it with [`requirement_text`].
pub type Requirement = serde_json::Value;

/// How a requirement reads to a person or an agent: text as it is, anything else as compact JSON.
#[must_use]
pub fn requirement_text(requirement: &Requirement) -> Cow<'_, str> {
    match requirement {
        Requirement::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

/// One unit of work in a plan, run in `sort_order`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: TaskId,
    pub plan_id: PlanId,
    pub title: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub status: WorkStatus,
    pub summary: Option<String>,
    pub sort_order: i64,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    pub completed_at: Option<UnixMillis>,
    pub assignee: Option<String>,
    /// What must be true for the task to count as done.
    pub requirements: Vec<Requirement>,
    /// A coarse layer (from 1): tasks sharing a wave may be worked concurrently. `sort_order`
    /// stays the run order.
    pub wave: Option<i64>,
    /// The task this one was split from or hooks onto, in the same plan.
    pub parent_task_id: Option<TaskId>,
    pub skill_slug: Option<String>,
    /// The unresolved round of its review (plan 01a263bd): waiting for the reviewer, or for the
    /// agent to answer their comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<OpenTaskReview>,
}

impl Task {
    /// Its work waits for the reviewer: what a UI calls "In review".
    #[must_use]
    pub fn in_review(&self) -> bool {
        self.review
            .is_some_and(|review| review.state == TaskReviewState::Awaiting)
    }
}

/// What a caller supplies to create a task. Without a `sort_order` it goes after the plan's last
/// task, 1000 apart, as in v1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTask {
    #[serde(default)]
    pub id: Option<TaskId>,
    pub plan_id: PlanId,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i64>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub requirements: Vec<Requirement>,
    #[serde(default)]
    pub wave: Option<i64>,
    #[serde(default)]
    pub parent_task_id: Option<TaskId>,
    #[serde(default)]
    pub skill_slug: Option<String>,
}

impl NewTask {
    /// A task with just a plan and a title; everything else is left to its default.
    #[must_use]
    pub fn new(plan_id: PlanId, title: impl Into<String>) -> Self {
        Self {
            id: None,
            plan_id,
            title: title.into(),
            description: None,
            category: None,
            sort_order: None,
            assignee: None,
            requirements: Vec::new(),
            wave: None,
            parent_task_id: None,
            skill_slug: None,
        }
    }
}

/// One item of a batch create: a [`NewTask`] plus the fields a plain create leaves at their default,
/// so a batch needs no follow-up update (and the batch stays one transaction).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDraft {
    pub task: NewTask,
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
pub struct TaskPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub category: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub description: Patch<String>,
    #[serde(default)]
    pub status: Option<WorkStatus>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub summary: Patch<String>,
    #[serde(default)]
    pub sort_order: Option<i64>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub assignee: Patch<String>,
    /// Replaces the whole list; `None` keeps it.
    #[serde(default)]
    pub requirements: Option<Vec<Requirement>>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub wave: Patch<i64>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub parent_task_id: Patch<TaskId>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub skill_slug: Patch<String>,
}

impl TaskPatch {
    /// A patch that only moves the status.
    #[must_use]
    pub fn status(status: WorkStatus) -> Self {
        Self {
            status: Some(status),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::requirement_text;

    #[test]
    fn a_requirement_reads_as_its_text_or_compact_json() {
        assert_eq!(requirement_text(&json!("it builds")), "it builds");
        assert_eq!(
            requirement_text(&json!({ "kind": "post", "ids": [] })),
            r#"{"ids":[],"kind":"post"}"#
        );
    }
}
