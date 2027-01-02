//! Events pushed to subscribers.

use ot_domain::{
    AutomationId, ChainId, ChatId, ChatTurnId, LoopId, PlanId, ProjectId, RepositoryId, RunId,
    RunStatus, SettingsScope, TaskId, TurnStatus, UnixMillis, WorkStatus,
};
use serde::{Deserialize, Serialize};

/// A task moved to a new status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusChanged {
    /// The event's position in the durable log: pass the last one seen as `since` to resume.
    pub event_id: i64,
    pub task_id: TaskId,
    pub plan_id: PlanId,
    pub status: WorkStatus,
    pub at: UnixMillis,
}

/// What changed about a project, a repository, an automation, an MCP server or the settings (ADR-25, OT plan 4ae66d2c). A client refreshes the entity named; it
/// is not a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum Change {
    /// Created, edited, or its repositories linked or unlinked.
    ProjectChanged(ProjectId),
    ProjectDeleted(ProjectId),
    /// The avatar was set or cleared (the project's `avatarVersion` moved).
    ProjectAvatarChanged(ProjectId),
    /// A project's context items (plan 3ec070a7) were added, edited, deleted or reordered, which
    /// also changes the effective context of its plans.
    ProjectContextChanged(ProjectId),
    /// Registered, edited, archived or unarchived, or its checkouts changed.
    RepositoryChanged(RepositoryId),
    RepositoryDeleted(RepositoryId),
    /// A scope's worktree settings (OT plan 4ae66d2c) were saved or reset; refetch `settings.worktrees.get`.
    WorktreeSettingsChanged(SettingsScope),
    /// Created, edited, enabled or disabled, fired, or duplicated. This and the two below keep
    /// their former `kind` on the wire: a client from before plan 73054dd5 reads this stream too,
    /// and one unknown `kind` would end it.
    #[serde(rename = "scheduleChanged", alias = "automationChanged")]
    AutomationChanged(AutomationId),
    /// Soft-deleted.
    #[serde(rename = "scheduleDeleted", alias = "automationDeleted")]
    AutomationDeleted(AutomationId),
    /// One of the automation's runs was written or settled: its history changed.
    #[serde(rename = "scheduleRunChanged", alias = "automationRunChanged")]
    AutomationRunChanged(AutomationId),
    /// An MCP server (OT plan c95247a4) was added, edited, removed, enabled or disabled, or had a
    /// secret saved; refetch `mcp.list`.
    McpServersChanged,
    /// A skill was hidden or shown, globally or for a repository (OT plan 01a23a7f); refetch
    /// `skills.list`.
    SkillsChanged,
    /// A repository's project actions were created, edited, deleted or reordered; refetch
    /// `actions.list` for it.
    ProjectActionsChanged(RepositoryId),
    /// A run of this plan changed outside its own lifecycle (its pull request merged, OT plan
    /// 700f39eb); refetch the plan's runs.
    PlanRunsChanged(PlanId),
    /// A plan's overrides of its project's context items were set or cleared; refetch its
    /// effective context.
    PlanContextChanged(PlanId),
    /// The daemon moved a plan's status itself, not through `plan.update` (sending a task's
    /// review reopened a completed plan); refetch the plan.
    PlanStatusChanged(PlanId),
    /// A loop was created, started, paused, stopped, settled or had its settings changed, or an
    /// attempt of it began; refetch the loop.
    LoopChanged(LoopId),
    /// A chain was created, deleted, or had an entry added, removed, reordered, started or
    /// finished, or its settings or state moved; refetch the chain.
    ChainChanged(ChainId),
    /// A task's commits or its review comments changed (plan 01a263bd); refetch `task.changes`
    /// and `taskReview.get`.
    TaskReviewChanged(TaskId),
    /// The daemon was renamed (plan 01a2a1cb, R10); refetch `environment.get`.
    EnvironmentChanged,
    /// An agent's report about OpenThrottle was added, approved, declined or settled; refetch
    /// `agentFeedback.list`.
    AgentFeedbackChanged,
}

/// A [`Change`] as recorded in the durable `events` table, in the same transaction as the write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityChanged {
    /// Its position in the durable log (shared with task status events): pass the last one seen
    /// as `since` to resume.
    pub event_id: i64,
    pub change: Change,
    pub at: UnixMillis,
}

/// What a [`FeedItem`] is about, to filter `events.list` by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FeedKind {
    TurnSettled,
    InputRequested,
    PrOpened,
    RunSettled,
    NeedsReview,
}

impl FeedKind {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 5] = [
        Self::TurnSettled,
        Self::InputRequested,
        Self::PrOpened,
        Self::RunSettled,
        Self::NeedsReview,
    ];

    /// The `kind` its rows carry in the durable `events` table.
    #[must_use]
    pub const fn stored(self) -> &'static str {
        match self {
            Self::TurnSettled => "chat.turnSettled",
            Self::InputRequested => "chat.inputRequested",
            Self::PrOpened => "chat.prOpened",
            Self::RunSettled => "run.settled",
            Self::NeedsReview => "run.needsReview",
        }
    }
}

/// What a running turn waits on the user for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputKind {
    /// A tool-permission prompt (`chat.permission.respond` answers it).
    Approval,
    /// A clarifying question (`chat.question.answer` answers it).
    Question,
    /// A secret the agent asked for (`chat.secrets.answer` answers it).
    Secret,
}

/// Something an outside agent waits on (plan 01a23a7f): a chat turn ended, a turn needs the user,
/// a chat's agent opened a pull request, a plan run settled, or a settled run made trust calls
/// the user should review. Recorded in the durable `events`
/// table in the same transaction as the change it reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FeedItem {
    /// A turn ended, however it ended.
    TurnSettled {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        status: TurnStatus,
        outcome: Option<String>,
    },
    /// A running turn paused on a tool prompt or a question.
    InputRequested {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        input: InputKind,
    },
    /// The chat's agent opened a pull request (or the chat's recorded one changed).
    PrOpened { chat_id: ChatId, url: String },
    /// A plan run settled.
    RunSettled {
        plan_id: PlanId,
        run_id: RunId,
        status: RunStatus,
        pr_number: Option<i64>,
    },
    /// A plan run settled with decisions its agents marked `[trust]` (network hosts, where data
    /// goes, sandboxing, credentials or permissions; OT plan 01a26736). The plan is tagged
    /// `needs-review`; this is the notification, naming the plan and each trust item.
    NeedsReview {
        plan_id: PlanId,
        run_id: RunId,
        plan_title: String,
        items: Vec<String>,
    },
}

impl FeedItem {
    /// Which kind it is.
    #[must_use]
    pub const fn kind(&self) -> FeedKind {
        match self {
            Self::TurnSettled { .. } => FeedKind::TurnSettled,
            Self::InputRequested { .. } => FeedKind::InputRequested,
            Self::PrOpened { .. } => FeedKind::PrOpened,
            Self::RunSettled { .. } => FeedKind::RunSettled,
            Self::NeedsReview { .. } => FeedKind::NeedsReview,
        }
    }

    /// The chat it is about, if any.
    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        match self {
            Self::TurnSettled { chat_id, .. }
            | Self::InputRequested { chat_id, .. }
            | Self::PrOpened { chat_id, .. } => Some(*chat_id),
            Self::RunSettled { .. } | Self::NeedsReview { .. } => None,
        }
    }
}

/// A [`FeedItem`] as recorded in the durable `events` table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedEvent {
    /// Its position in the durable log (shared with every other event): pass the page's `next`,
    /// not this, as `since` to resume.
    pub event_id: i64,
    pub at: UnixMillis,
    #[serde(flatten)]
    pub item: FeedItem,
}

/// One page of `events.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedPage {
    /// Oldest first.
    pub events: Vec<FeedEvent>,
    /// The cursor to pass as `since` next time: past every event this page covered, matching or
    /// not, so a filtered poll never reads the same rows again.
    pub next: i64,
    /// Whether more events are waiting past `next` (the page was full).
    pub more: bool,
}

/// How many events `events.list` returns when no `limit` is given.
pub const FEED_PAGE_DEFAULT: u32 = 100;
/// The most `events.list` returns at once.
pub const FEED_PAGE_MAX: u32 = 500;

/// The page size `events.list` uses for a requested `limit`.
#[must_use]
pub fn feed_page_limit(limit: Option<u32>) -> u32 {
    limit.map_or(FEED_PAGE_DEFAULT, |limit| limit.clamp(1, FEED_PAGE_MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_event_is_flat_on_the_wire() -> Result<(), serde_json::Error> {
        let event = FeedEvent {
            event_id: 7,
            at: UnixMillis(1),
            item: FeedItem::PrOpened {
                chat_id: ChatId::new_v7(),
                url: "https://github.com/o/r/pull/1".to_owned(),
            },
        };
        let json = serde_json::to_value(&event)?;
        assert_eq!(json["kind"], "prOpened");
        assert_eq!(json["eventId"], 7);
        assert!(json["chatId"].is_string());
        assert_eq!(serde_json::from_value::<FeedEvent>(json)?, event);
        Ok(())
    }

    #[test]
    fn a_plan_runs_change_round_trips_on_the_wire() -> Result<(), serde_json::Error> {
        let plan_id = PlanId::new_v7();
        let event = EntityChanged {
            event_id: 3,
            change: Change::PlanRunsChanged(plan_id),
            at: UnixMillis(1),
        };
        let json = serde_json::to_value(event)?;
        assert_eq!(json["change"]["kind"], "planRunsChanged");
        assert_eq!(json["change"]["id"], plan_id.to_string());
        assert_eq!(serde_json::from_value::<EntityChanged>(json)?, event);
        Ok(())
    }

    #[test]
    fn an_automation_change_keeps_the_kind_older_clients_read() -> Result<(), serde_json::Error> {
        let id = AutomationId::new_v7();
        for (change, kind, name) in [
            (
                Change::AutomationChanged(id),
                "scheduleChanged",
                "automationChanged",
            ),
            (
                Change::AutomationDeleted(id),
                "scheduleDeleted",
                "automationDeleted",
            ),
            (
                Change::AutomationRunChanged(id),
                "scheduleRunChanged",
                "automationRunChanged",
            ),
        ] {
            let json = serde_json::to_value(change)?;
            assert_eq!(json["kind"], kind);
            assert_eq!(serde_json::from_value::<Change>(json)?, change);
            let named = serde_json::json!({ "kind": name, "id": id });
            assert_eq!(serde_json::from_value::<Change>(named)?, change);
        }
        Ok(())
    }

    #[test]
    fn stored_kinds_are_distinct() {
        let mut kinds: Vec<_> = FeedKind::ALL.iter().map(|kind| kind.stored()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), FeedKind::ALL.len());
    }
}
