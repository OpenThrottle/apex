//! Typed ids. Stored as TEXT UUIDs (ADR-17): v1's ids are kept on import, new rows get UUIDv7.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// An id string that is not a UUID.
#[derive(Debug, thiserror::Error)]
#[error("not a UUID: {0:?}")]
pub struct IdParseError(String);

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A new, time-ordered id (UUIDv7).
            #[must_use]
            pub fn new_v7() -> Self {
                Self(Uuid::now_v7())
            }

            /// The underlying UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl From<Uuid> for $name {
            fn from(uuid: Uuid) -> Self {
                Self(uuid)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self).map_err(|_| IdParseError(s.to_owned()))
            }
        }

        /// Hyphenated lower-case, the form stored in SQLite.
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.as_hyphenated().fmt(f)
            }
        }
    };
}

id_type!(
    /// A secret kept in a private file for a thread.
    ChatSecretId
);
id_type!(
    /// A saved pull request view's id.
    PullRequestViewId
);
id_type!(
    /// A draft review comment's id.
    DraftReviewCommentId
);
id_type!(
    /// A stashed composer draft's id.
    ComposerStashId
);
id_type!(
    /// A plan's id.
    PlanId
);
id_type!(
    /// A task's id.
    TaskId
);
id_type!(
    /// A plan run's id: a row of `plan_runs`.
    RunId
);
id_type!(
    /// A row of the `jobs` table: the queued work that executes a daemon-driven run.
    JobId
);
id_type!(
    /// A work session's id.
    SessionId
);
id_type!(
    /// A plan message's id.
    MessageId
);
id_type!(
    /// A note's id.
    NoteId
);
id_type!(
    /// A registered repository's id.
    RepositoryId
);
id_type!(
    /// A registered checkout's id.
    CheckoutId
);
id_type!(
    /// A project's id (ADR-25).
    ProjectId
);
id_type!(
    /// A project action's id: a row of `project_actions`.
    ProjectActionId
);
id_type!(
    /// A project context item's id: a row of `project_context_items`.
    ContextItemId
);
id_type!(
    /// A project folder's id: a row of `project_folders`.
    ProjectFolderId
);
id_type!(
    /// A work-ledger artifact's id.
    ArtifactId
);
id_type!(
    /// A chat's id.
    ChatId
);
id_type!(
    /// A chat sidebar group's id: a row of `chat_groups`.
    ChatGroupId
);
id_type!(
    /// A chat turn's id.
    ChatTurnId
);
id_type!(
    /// A worktree prepared for a message not sent yet: what the message carries to take it over.
    PreparedWorktreeId
);
id_type!(
    /// An "always allow in this thread" rule's id: a row of `chat_rules`.
    ChatRuleId
);
id_type!(
    /// An "always allow in this repository" rule's id: a row of `repository_rules`.
    RepositoryRuleId
);
id_type!(
    /// An HTTP quota source's id: a row of `usage_sources` (plan 01a2d21c).
    UsageSourceId
);
id_type!(
    /// An agent's report about OpenThrottle: a row of `agent_feedback` (plan 01a2d21b).
    AgentFeedbackId
);
id_type!(
    /// A paired phone's id (ADR-10).
    DeviceId
);
id_type!(
    /// A thread's browser tab's id: a row of `chat_browser_tabs` (plan 01a27bad). It outlives the
    /// browser's own target id, which changes each time the tab is opened again.
    BrowserTabId
);
id_type!(
    /// A browser profile's id: a row of `browser_profiles` (plan 01a27bad-f70c).
    BrowserProfileId
);
id_type!(
    /// An outside-agent client's id: a row of `agent_clients` (OT plan 01a23a7f).
    AgentClientId
);
id_type!(
    /// An agent account's id: a row of `agent_accounts`.
    AgentAccountId
);
id_type!(
    /// An automation's id.
    AutomationId
);
id_type!(
    /// An MCP server instance's id: a row of `mcp_instances` (OT plan c95247a4).
    McpInstanceId
);
id_type!(
    /// An automation run's id: a row of `automation_runs`.
    AutomationRunId
);
id_type!(
    /// A webhook delivery's id: a row of `webhook_deliveries` (plan 01a2a1b8).
    WebhookDeliveryId
);
id_type!(
    /// A loop's id: a row of `loops` (OT plan 01a25266). Its attempts are `plan_runs` rows.
    LoopId
);
id_type!(
    /// A chain's id: a row of `chains` (OT plan 01a25266).
    ChainId
);
id_type!(
    /// The id of a commit recorded for a task: a row of `task_commits`.
    TaskCommitId
);
id_type!(
    /// A round of review of a task: a row of `task_reviews`.
    TaskReviewId
);
id_type!(
    /// A review comment's id: a row of `task_review_comments`.
    TaskReviewCommentId
);
id_type!(
    /// A chat image's id: a row of `attachments` and the name of its file.
    AttachmentId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ids_are_v7_and_round_trip_as_text() -> Result<(), IdParseError> {
        let id = PlanId::new_v7();
        assert_eq!(id.as_uuid().get_version_num(), 7);
        assert_eq!(id.to_string().parse::<PlanId>()?, id);
        Ok(())
    }

    #[test]
    fn v1_ids_are_kept() -> Result<(), IdParseError> {
        let v1 = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
        assert_eq!(v1.parse::<TaskId>()?.to_string(), v1);
        Ok(())
    }

    #[test]
    fn junk_is_rejected() {
        assert!("not-a-uuid".parse::<TaskId>().is_err());
    }
}
