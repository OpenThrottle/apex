//! The hourly sweep of what is past its time: what command runs leave behind (plan 735b50a9, C4
//! and C13) and stored webhook payloads (plan 01a2a1b8, W10).
//!
//! A run's log, steps and questions go 30 days after it ended, or at once with its automation; its
//! event file goes after a week ([`crate::command_events`]). A run that is still open keeps all of
//! it, however old.
//!
//! A webhook delivery's body and rendered prompt go after 7 days and its row after 30. The relay
//! inbox's copy goes 7 days after it was handled, and never before it was.

use ot_api::domain::{AutomationRunId, COMMAND_RUN_RETENTION_MILLIS, UnixMillis};
use ot_store::StoreError;

use crate::Service;

/// How often the scheduler looks for something to delete.
const SWEEP_MILLIS: i64 = 60 * 60 * 1000;

impl Service {
    /// Delete what is past its time, at most once every [`SWEEP_MILLIS`]. A cleanup that fails is
    /// logged and does not stop the others.
    pub(crate) async fn sweep_expired(&self, now: UnixMillis) {
        {
            let mut state = self
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state
                .expired_swept
                .is_some_and(|at| now.0 >= at.0 && now.0 - at.0 < SWEEP_MILLIS)
            {
                return;
            }
            state.expired_swept = Some(now);
        }
        if let Err(err) = self.clean_command_runs(now).await {
            tracing::warn!(%err, "could not delete what old command runs left");
        }
        if let Err(err) = self.delete_old_events(now).await {
            tracing::warn!(%err, "could not delete old event files");
        }
        match self.store.prune_webhook_deliveries(now).await {
            Ok((0, 0)) => {}
            Ok((emptied, deleted)) => {
                tracing::info!(emptied, deleted, "pruned old webhook deliveries");
            }
            Err(err) => tracing::warn!(%err, "could not prune old webhook deliveries"),
        }
        match self.store.prune_webhook_inbox(now).await {
            Ok(0) => {}
            Ok(deleted) => tracing::info!(deleted, "pruned the webhook inbox"),
            Err(err) => tracing::warn!(%err, "could not prune the webhook inbox"),
        }
    }

    /// Delete what the runs due for it saved, in the database and as files.
    pub(crate) async fn clean_command_runs(&self, now: UnixMillis) -> Result<(), StoreError> {
        let ended_by = UnixMillis(now.0.saturating_sub(COMMAND_RUN_RETENTION_MILLIS));
        let cleaned = self.store.clean_command_runs(ended_by, now).await?;
        if !cleaned.is_empty() {
            tracing::info!(runs = cleaned.len(), "deleted what old command runs left");
        }
        // Those of a deleted automation are not a week old yet.
        for run_id in cleaned {
            let _ = std::fs::remove_file(self.command_event(run_id));
        }
        self.delete_unclaimed_logs().await
    }

    /// Delete the logs no run has, so one that could not be deleted before is tried again.
    async fn delete_unclaimed_logs(&self) -> Result<(), StoreError> {
        // No folder: no command has run yet.
        let Ok(files) = std::fs::read_dir(self.command_logs()) else {
            return Ok(());
        };
        // Before asking which are claimed: a run claims its log first and then makes it.
        let files: Vec<_> = files.flatten().map(|file| file.path()).collect();
        let claimed = self.store.command_runs_with_logs().await?;
        for path in files {
            let run_id = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<AutomationRunId>().ok());
            if run_id.is_none_or(|id| claimed.contains(&id)) {
                continue;
            }
            if let Err(err) = std::fs::remove_file(&path) {
                tracing::warn!(%err, path = %path.display(), "could not delete an old log");
            }
        }
        Ok(())
    }
}
