//! Tasks.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{OpenTaskReview, Patch, PlanId, TaskId, TaskReviewState, UnixMillis, WorkStatus};

/// One acceptance criterion. Usually text, but any JSON value is kept as given: v1 stored any
/// JSON here, and some plans keep structured items (a post's text, date and media) that an agent
/// reads and updates. Read it with [`requirement_text`].
pub type Requirement = serde_json::Value;

/// The requirement that asks for a screenshot from the running app (plan 01a26736): a task whose
/// `requirements` hold it is not verified until a `screenshot` artifact is recorded for it.
pub const SCREENSHOT_REQUIREMENT: &str = "screenshot";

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
    /// What its last loop turn's final reply reported as not verified and as decided without the
    /// user (plan 01a26736). `None` until a loop turn ends the task, and for a task worked by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caveats: Option<TaskCaveats>,
}

/// The caveat headings at the end of a task's final reply: `Not verified:`, `Decided without
/// the user:` and `Obstacles:`. The runner parses them; the pull request body and the app read them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCaveats {
    /// What the agent did not check: a live run, a screenshot, a platform it could not build.
    pub not_verified: Reported<String>,
    /// What the agent settled that the user might have wanted to.
    pub decided: Reported<Decision>,
    /// What the agent had to work around: setup problems, flags a command needed, troublesome
    /// dependencies. Information for the next task and the user, not a review item. Rows stored
    /// before this heading existed read as [`Reported::NotReported`].
    #[serde(default)]
    pub obstacles: Reported<String>,
}

impl TaskCaveats {
    /// Some decision is a trust call: the plan needs the user's review.
    #[must_use]
    pub fn has_trust(&self) -> bool {
        matches!(&self.decided, Reported::Items(items) if items.iter().any(|d| d.trust))
    }
}

/// What a reply said under one caveat heading. A missing heading is told apart from `None`: the
/// first means the agent did not report, the second that it reported nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state", content = "items")]
pub enum Reported<T> {
    /// The heading is missing from the reply.
    #[default]
    NotReported,
    /// The heading is followed by `None`.
    Nothing,
    /// The heading's bullets, in order; never empty.
    Items(Vec<T>),
}

impl<T> Reported<T> {
    /// The items reported; empty unless [`Reported::Items`].
    #[must_use]
    pub fn items(&self) -> &[T] {
        match self {
            Self::Items(items) => items,
            Self::NotReported | Self::Nothing => &[],
        }
    }

    /// Whether the heading was there at all.
    #[must_use]
    pub fn is_reported(&self) -> bool {
        !matches!(self, Self::NotReported)
    }
}

/// One thing the agent decided without the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    /// The item's text, less its `[trust]` prefix.
    pub text: String,
    /// A trust call, marked `[trust]` by the agent: network hosts, where data goes, sandboxing,
    /// credentials or permissions. Any one tags the plan `needs-review`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trust: bool,
}

impl Task {
    /// Its `requirements` hold [`SCREENSHOT_REQUIREMENT`] (any letter case, trimmed). Only that
    /// item counts: a screenshot is never inferred from the task's text.
    #[must_use]
    pub fn needs_screenshot(&self) -> bool {
        self.requirements.iter().any(|requirement| {
            requirement
                .as_str()
                .is_some_and(|text| text.trim().eq_ignore_ascii_case(SCREENSHOT_REQUIREMENT))
        })
    }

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
    /// Replaces the stored caveats whole, or clears them: a caveat resolved by hand (plan
    /// 01a29bd5). The loop writes its own through `set_task_caveats`.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub caveats: Patch<TaskCaveats>,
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
