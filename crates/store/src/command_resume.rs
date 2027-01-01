//! Running a command run again (plan 735b50a9, C7 and C14): resumed, on the row it has with the
//! steps it saved, or started over, as a new run.
//!
//! Either way it is put in line first (`automation_queue`): a waiting run that already names a folder
//! goes back to that folder with its own line, where any other waiting run takes both from its
//! automation as it starts.

use ot_api::domain::{AutomationId, AutomationRun, AutomationRunId, CheckoutId, UnixMillis};

use crate::automation_check_out::{PullHead, keep_pull_head_in, pull_head_in};
use crate::automation_queue::waiting_in;
use crate::automation_runs::{RunInsert, changed_in, fireable_in, get_run_in, insert_run_in};
use crate::automations::Writer;
use crate::events::record_change;
use crate::{Change, FiredCommand, Store, StoreError};

/// Who resumes a run, for [`Store::resume_command_run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumedBy {
    /// A person, on a run that ended. It may be interrupted as often as a new one again.
    Person,
    /// `otd`, on one a restart cut off. `counted` is whether that uses up one of its automatic
    /// resumes.
    Restart { counted: bool },
}

impl Store {
    /// Put a command run back in line to run again from the top in its folder, keeping its steps,
    /// questions and log. Its timeout counts from its next start. `None` when it is not in a state
    /// `by` may resume, which changes nothing: settled badly for a person, `RUNNING` or `WAITING`
    /// for a restart, and never after a changed step or
    /// once its steps were deleted.
    pub async fn resume_command_run(
        &self,
        run_id: AutomationRunId,
        by: ResumedBy,
        now: UnixMillis,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let id = run_id.to_string();
        let person = by == ResumedBy::Person;
        let counted = by == ResumedBy::Restart { counted: true };
        let mut tx = self.begin().await?;
        let automation = sqlx::query_scalar!(
            r#"UPDATE automation_runs
               SET status = 'QUEUED', waits_turn = 1, queued_reason = 'about to resume',
                   started_at = NULL, finished_at = NULL, exit_code = NULL, outcome = NULL,
                   paused_ms = 0, waiting_since = NULL, pid = NULL, process_started_at = NULL,
                   resume_count = CASE WHEN ?2 THEN 0 ELSE resume_count + ?3 END
               WHERE id = ?1 AND command IS NOT NULL AND changed_step IS NULL
                 AND cleaned_at IS NULL
                 AND ((?2 AND status IN ('FAILED', 'INTERRUPTED', 'CANCELLED'))
                      OR (NOT ?2 AND status IN ('RUNNING', 'WAITING')))
               RETURNING automation_id AS "automation_id!""#,
            id,
            person,
            counted,
        )
        .fetch_optional(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM automation_run_open_steps WHERE run_id = ?1",
            id
        )
        .execute(&mut *tx)
        .await?;
        let Some(change) = changed_in(&mut tx, automation, now).await? else {
            return Ok(None);
        };
        let run = get_run_in(&mut tx, &id).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(run)
    }

    /// Put a new run in line that starts `old` over: for the same event, in the same folder, with
    /// none of its steps. It runs the automation's command as it is now, since changing that is why
    /// one starts over. The caller chooses the id, as its event file is named after it.
    ///
    /// # Errors
    /// `Invalid` when the automation no longer runs a command; the refusals of a fire.
    pub async fn start_command_over(
        &self,
        old: &AutomationRun,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let automation_id = old.automation_id.to_string();
        let mut tx = self.begin().await?;
        let automation = fireable_in(&mut tx, &automation_id, Writer::User).await?;
        let Some(command) = automation.draft.command() else {
            return Err(StoreError::Invalid(
                "the automation sends a prompt now, not a command".to_owned(),
            ));
        };
        let old_id = old.id.to_string();
        let checkout_id = old.checkout_id.map(|id| id.to_string());
        let row = RunInsert {
            id: Some(run_id),
            automation_id: &automation_id,
            trigger: old.trigger,
            status: ot_api::domain::AutomationRunStatus::Queued,
            chat_id: None,
            turn_id: None,
            checkout_id: checkout_id.as_deref(),
            checkout_path: old.checkout_path.as_deref(),
            scheduled_for: old.scheduled_for,
            outcome: None,
            resume_of: None,
            command: Some(command),
            subject: old.subject.as_ref(),
            like: Some(&old_id),
            now,
        };
        insert_run_in(&mut tx, row).await?;
        let id = run_id.to_string();
        sqlx::query!(
            "UPDATE automation_runs SET waits_turn = 1, queued_reason = 'about to start over'
             WHERE id = ?1",
            id,
        )
        .execute(&mut *tx)
        .await?;
        if let Some((base, from_fork)) = pull_head_in(&mut tx, old.id).await? {
            let pull = PullHead {
                base: &base,
                from_fork,
            };
            keep_pull_head_in(&mut tx, run_id, pull).await?;
        }
        let run = get_run_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        let change =
            record_change(&mut tx, Change::AutomationRunChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(run)
    }

    /// Hand a waiting command run that already has a folder to its runner: it runs its own line
    /// there. `None` when it no longer waits (cancelled first).
    ///
    /// # Errors
    /// The refusals of a fire: a deleted automation, or one that waits for approval.
    pub async fn start_kept_command(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<Option<FiredCommand>, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let Some(waiting) = waiting_in(&mut tx, run_id).await? else {
            return Ok(None);
        };
        let automation_id = waiting.run.automation_id;
        fireable_in(&mut tx, &automation_id.to_string(), Writer::User).await?;
        sqlx::query!(
            "UPDATE automation_runs SET waits_turn = 0, queued_reason = NULL WHERE id = ?1",
            id,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        let change =
            record_change(&mut tx, Change::AutomationRunChanged(automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(Some(FiredCommand {
            run,
            worktree: None,
        }))
    }

    /// Record that a step of a run starts. Saving it or recording its failure ends it.
    pub async fn open_command_step(
        &self,
        run_id: AutomationRunId,
        name: &str,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        sqlx::query!(
            "INSERT INTO automation_run_open_steps (run_id, name, started_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (run_id, name) DO UPDATE SET started_at = excluded.started_at",
            run,
            name,
            now.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether a run is `WAITING` on a question and no step of it has run since it was asked, nor
    /// was running then.
    pub async fn command_only_waited(&self, run_id: AutomationRunId) -> Result<bool, StoreError> {
        let run = run_id.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM automation_runs r
                   WHERE r.id = ?1 AND r.status = 'WAITING'
                     AND NOT EXISTS (SELECT 1 FROM automation_run_open_steps o WHERE o.run_id = r.id)
                     AND NOT EXISTS (SELECT 1 FROM automation_run_steps s
                                     WHERE s.run_id = r.id AND s.finished_at > r.waiting_since)
                     AND NOT EXISTS (SELECT 1 FROM automation_run_step_failures f
                                     WHERE f.run_id = r.id AND f.failed_at > r.waiting_since)
               ) AS "only!: bool""#,
            run,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether an open run works in `checkout_id`, leaving out `except`'s own. One that waits its
    /// turn does not work yet, even when it knows the folder it goes back to.
    pub async fn checkout_worked_in(
        &self,
        checkout_id: CheckoutId,
        except: Option<AutomationId>,
    ) -> Result<bool, StoreError> {
        let checkout = checkout_id.to_string();
        let except = except.map(|id| id.to_string());
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM automation_runs
                   WHERE checkout_id = ?1 AND waits_turn = 0
                     AND status IN ('QUEUED', 'RUNNING', 'WAITING')
                     AND (?2 IS NULL OR automation_id <> ?2)
               ) AS "worked!: bool""#,
            checkout,
            except,
        )
        .fetch_one(&self.pool)
        .await?)
    }
}
