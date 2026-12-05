//! The loop queue on the wire: `loopQueue.get` reads it whole, and every write answers with it.

use ot_domain::{
    LoopQueueSettings, LoopQueueState, OnFailure, Patch, PlanId, QueueEntry, RepositoryId,
    RunStatus, UnixMillis, WorkStatus,
};
use serde::{Deserialize, Serialize};

/// The queue as a panel shows it, in one call: its state, its settings and its entries in queue
/// order, each joined with what a card needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopQueue {
    pub state: LoopQueueState,
    pub settings: LoopQueueSettings,
    /// When `stop` found an entry running; cleared once that entry settles.
    pub stop_requested_at: Option<UnixMillis>,
    pub updated_at: UnixMillis,
    /// In queue order.
    pub entries: Vec<LoopQueueItem>,
}

impl LoopQueue {
    /// The entry running now, if any.
    #[must_use]
    pub fn running(&self) -> Option<&LoopQueueItem> {
        self.entries
            .iter()
            .find(|item| item.entry.state == ot_domain::QueueEntryState::Running)
    }

    /// The entry the runner starts next: the first queued one.
    #[must_use]
    pub fn next_queued(&self) -> Option<&LoopQueueItem> {
        self.entries
            .iter()
            .find(|item| item.entry.state == ot_domain::QueueEntryState::Queued)
    }
}

/// One entry with its plan's title, category, status and task counts, its run's status, the
/// repository it runs in and the plan it stacks on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopQueueItem {
    #[serde(flatten)]
    pub entry: QueueEntry,
    pub title: String,
    pub category: String,
    pub plan_status: WorkStatus,
    /// The plan's tasks that are `COMPLETED`.
    pub tasks_done: u32,
    pub tasks_total: u32,
    /// The repository a run of it uses (ADR-25's run target); `None` when it does not resolve
    /// (no repository, or several to pick from), and the runner will fail the entry.
    pub repository_id: Option<RepositoryId>,
    /// The status of [`QueueEntry::run_id`]'s run.
    pub run_status: Option<RunStatus>,
    /// The plan whose branch it starts from: the recorded base once it started, else the
    /// prediction ([`ot_domain::stack_base`]). `None` means the default branch ("from main").
    pub stacks_on: Option<PlanId>,
}

/// A change to the queue's settings; absent fields stay as they are, and `null` clears `driver`,
/// `model` or `effort` back to the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopQueueSettingsPatch {
    #[serde(default)]
    pub stack: Option<bool>,
    #[serde(default)]
    pub on_failure: Option<OnFailure>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub driver: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub model: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub effort: Patch<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_domain::QueueEntryState;

    #[test]
    fn an_item_is_flat_on_the_wire() -> Result<(), serde_json::Error> {
        let plan_id = PlanId::new_v7();
        let item = LoopQueueItem {
            entry: QueueEntry {
                plan_id,
                position: 1,
                state: QueueEntryState::Queued,
                run_id: None,
                branch: None,
                base_branch: None,
                base_plan_id: None,
                pr_number: None,
                pr_url: None,
                failure_reason: None,
                interrupted_at: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                started_at: None,
                finished_at: None,
            },
            title: "t".to_owned(),
            category: "feature".to_owned(),
            plan_status: WorkStatus::Pending,
            tasks_done: 1,
            tasks_total: 3,
            repository_id: None,
            run_status: None,
            stacks_on: None,
        };
        let json = serde_json::to_value(&item)?;
        assert_eq!(json["planId"], plan_id.to_string());
        assert_eq!(json["state"], "QUEUED");
        assert_eq!(json["tasksTotal"], 3);
        assert_eq!(serde_json::from_value::<LoopQueueItem>(json)?, item);
        Ok(())
    }

    #[test]
    fn a_settings_patch_keeps_clears_and_sets() -> Result<(), serde_json::Error> {
        let patch: LoopQueueSettingsPatch =
            serde_json::from_value(serde_json::json!({ "model": null, "effort": "high" }))?;
        assert_eq!(patch.driver, Patch::Keep);
        assert_eq!(patch.model, Patch::Clear);
        assert_eq!(patch.effort, Patch::Set("high".to_owned()));
        assert_eq!(patch.stack, None);
        Ok(())
    }
}
