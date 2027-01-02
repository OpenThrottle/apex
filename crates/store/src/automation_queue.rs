//! Runs that wait their turn (plan 735b50a9, C9): `QUEUED` rows of `automation_runs` with
//! `waits_turn` set. A waiting run has no chat, turn, checkout or process, so nothing else sees it
//! as working anywhere. The service's scheduler decides when one waits and when it starts; this
//! writes it down, which is what lets it outlive `otd`.
//!
//! Starting one is [`Store::start_waiting_run`] for a prompt and
//! [`Store::start_waiting_command`] for a command: the same
//! transaction as a fire's, filling in the waiting row instead of writing a new one. It runs with
//! the automation's settings as they are at that moment. A command that was resumed or started over
//! waits here too, with the folder it goes back to ([`Store::start_kept_command`]).
//!
//! The one waiting run that has a chat and a turn is the continuation of a usage-limited run, held
//! back once its limit has reset ([`Store::hold_resume_run`]). It ends with its turn, so what
//! settles or cancels the other waiting runs leaves it alone.

use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, AutomationSpec, ChatId, ChatTurnId, DeliveryOutcome, NewWebhookDelivery,
    UnixMillis,
};
use sqlx::SqliteConnection;

use crate::automation_check_out::{PullHead, pull_head_in, run_base};
use crate::automation_items::{
    ItemFire, check_item_fire, claim_item_in, drop_waiting_items_in, starts_on,
};
use crate::automation_runs::{
    RunInsert, advance_in, changed_in, fireable_in, get_run_in, insert_run_in,
};
use crate::automations::Writer;
use crate::chats::insert_turn_job;
use crate::events::record_change;
use crate::webhooks::{DeliveryInsert, insert_delivery_in};
use crate::{Change, EntityChanged, Store, StoreError};

/// A fire that waits its turn, for [`Store::queue_automation_run`].
#[derive(Clone, Copy, Debug)]
pub struct WaitingFire<'a> {
    /// Chosen by the caller, as a command's event file is named after it.
    pub run_id: AutomationRunId,
    pub trigger: AutomationRunTrigger,
    pub scheduled_for: UnixMillis,
    /// A webhook's or an item's rendered prompt; none for a command or a fire by the clock.
    pub prompt: Option<&'a str>,
    /// The webhook delivery to record as accepted with the run.
    pub delivery: Option<&'a NewWebhookDelivery>,
    /// The issue or pull request it starts on.
    pub item: Option<ItemFire<'a>>,
    /// Why it waits, as the run shows it.
    pub reason: &'a str,
    /// Hold the caller to the automations an agent may fire.
    pub as_agent: bool,
}

/// How busy an automation is, from [`Store::automation_load`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutomationLoad {
    /// Runs handed to their runner and not settled, and usage-limited ones that may yet be
    /// continued: nothing has decided on them.
    pub going: u32,
    /// Runs waiting their turn.
    pub waiting: u32,
}

/// A run handed to its runner, `QUEUED` or `RUNNING`, from [`Store::going_automation_runs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoingRun {
    pub run_id: AutomationRunId,
    /// A prompt's chat.
    pub chat_id: Option<ChatId>,
    /// A usage-limited run's continuation that has not started: most of its time it only waits for
    /// the limit to reset.
    pub resumes_later: bool,
}

/// A usage-limited run's continuation that has not started, from [`Store::queued_resume`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedResume {
    pub run_id: AutomationRunId,
    /// It was held back ([`Store::hold_resume_run`]) and not released yet.
    pub held: bool,
}

/// A waiting run about to start: what its row holds that the automation does not.
pub(crate) struct Waiting {
    pub(crate) run: AutomationRun,
    pub(crate) prompt: Option<String>,
    /// Where its pull request's head is, and whether that is from a fork.
    pub(crate) pull: Option<(String, Option<bool>)>,
}

impl Waiting {
    pub(crate) fn pull_head(&self) -> Option<PullHead<'_>> {
        self.pull.as_ref().map(|(base, from_fork)| PullHead {
            base,
            from_fork: *from_fork,
        })
    }
}

/// The run, if it still waits its turn.
pub(crate) async fn waiting_in(
    conn: &mut SqliteConnection,
    run_id: AutomationRunId,
) -> Result<Option<Waiting>, StoreError> {
    let id = run_id.to_string();
    let row = sqlx::query!(
        "SELECT waiting_prompt FROM automation_runs
         WHERE id = ?1 AND waits_turn = 1 AND status = 'QUEUED'",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let pull = pull_head_in(conn, run_id).await?;
    Ok(get_run_in(conn, &id).await?.map(|run| Waiting {
        run,
        prompt: row.waiting_prompt,
        pull,
    }))
}

/// Refuse to start a run that waited while its automation went from one kind of trigger to another:
/// a webhook's prompt is a template only a delivery fills in, and a clock's has no delivery. A "run
/// now" on an item has that item as its subject.
pub(crate) fn check_trigger_kept(
    automation: &Automation,
    run: &AutomationRun,
) -> Result<(), StoreError> {
    let (spec, trigger) = (&automation.draft.spec, run.trigger);
    let kept = if spec.watches_items() && trigger == AutomationRunTrigger::RunNow {
        run.subject
            .as_ref()
            .is_some_and(|subject| starts_on(spec, subject))
    } else {
        spec.outside_trigger() == trigger.is_outside().then_some(trigger)
    };
    if kept {
        return Ok(());
    }
    Err(StoreError::Invalid(
        "the automation's trigger changed while the run waited".to_owned(),
    ))
}

/// Fill in a waiting run's row as it starts. `started` is what a fire would have inserted; its
/// trigger and due time stay as they were.
pub(crate) async fn fill_waiting_in(
    conn: &mut SqliteConnection,
    run_id: AutomationRunId,
    started: &RunInsert<'_>,
) -> Result<AutomationRun, StoreError> {
    let id = run_id.to_string();
    let status = started.status.as_str();
    sqlx::query!(
        "UPDATE automation_runs
         SET waits_turn = 0, waiting_prompt = NULL, queued_reason = NULL, status = ?2,
             chat_id = ?3, turn_id = ?4, checkout_id = ?5, checkout_path = ?6, command = ?7
         WHERE id = ?1",
        id,
        status,
        started.chat_id,
        started.turn_id,
        started.checkout_id,
        started.checkout_path,
        started.command,
    )
    .execute(&mut *conn)
    .await?;
    get_run_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("automation run"))
}

/// Cancel every waiting run of an automation that was turned off, sent back for approval or deleted.
/// The issues and pull requests that had no run yet never get one. Returns the change to publish
/// after the commit, if there was a run to cancel.
pub(crate) async fn cancel_waiting_in(
    conn: &mut SqliteConnection,
    automation_id: &str,
    reason: &str,
    now: UnixMillis,
) -> Result<Option<EntityChanged>, StoreError> {
    let at = now.0;
    drop_waiting_items_in(conn, automation_id).await?;
    let cancelled = sqlx::query!(
        "UPDATE automation_runs
         SET waits_turn = 0, waiting_prompt = NULL, queued_reason = NULL, status = 'CANCELLED',
             outcome = ?2, finished_at = ?3
         WHERE automation_id = ?1 AND waits_turn = 1 AND status = 'QUEUED' AND turn_id IS NULL",
        automation_id,
        reason,
        at,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let automation = (cancelled > 0).then(|| automation_id.to_owned());
    changed_in(conn, automation, now).await
}

impl Store {
    /// Record a fire that waits its turn: a `QUEUED` run, its delivery when it came from one, and
    /// the automation's next fire, in one transaction. The clock moves as [`Store::fire_automation`]
    /// says.
    ///
    /// # Errors
    /// The refusals of [`Store::fire_automation`] and [`Store::fire_webhook_automation`].
    pub async fn queue_automation_run(
        &self,
        automation_id: AutomationId,
        fire: WaitingFire<'_>,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let id = automation_id.to_string();
        let writer = if fire.as_agent {
            Writer::Agent
        } else {
            Writer::User
        };
        let mut tx = self.begin().await?;
        let automation = fireable_in(&mut tx, &id, writer).await?;
        let spec = &automation.draft.spec;
        let outside = spec.outside_trigger();
        if fire.item.is_some() || spec.watches_items() {
            check_item_fire(&automation, fire.trigger, fire.item)?;
            // One that must not be checked out is refused now, not when its turn comes.
            let (subject, pull) = (
                fire.item.map(|item| item.subject),
                fire.item.and_then(|item| item.pull),
            );
            run_base(spec, None, subject, pull)?;
        } else if outside != fire.trigger.is_outside().then_some(fire.trigger) {
            return Err(StoreError::Invalid(
                if *spec == AutomationSpec::Webhook {
                    "a webhook automation starts from a delivery"
                } else if fire.trigger == AutomationRunTrigger::Webhook {
                    "the automation is not a webhook automation"
                } else {
                    "issues and pull requests do not start the automation"
                }
                .to_owned(),
            ));
        }
        if fire.trigger.is_outside() && !automation.enabled {
            return Err(StoreError::Invalid("the automation is off".to_owned()));
        }
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                id: Some(fire.run_id),
                automation_id: &id,
                trigger: fire.trigger,
                status: AutomationRunStatus::Queued,
                chat_id: None,
                turn_id: None,
                checkout_id: None,
                checkout_path: None,
                scheduled_for: fire.scheduled_for,
                outcome: None,
                resume_of: None,
                command: automation.draft.command(),
                subject: fire.item.map(|item| item.subject),
                like: None,
                now,
            },
        )
        .await?;
        let run_id = run.id.to_string();
        sqlx::query!(
            "UPDATE automation_runs SET waits_turn = 1, waiting_prompt = ?2, queued_reason = ?3
             WHERE id = ?1",
            run_id,
            fire.prompt,
            fire.reason,
        )
        .execute(&mut *tx)
        .await?;
        if let Some(item) = fire.item {
            claim_item_in(&mut tx, &id, item, run.id).await?;
        }
        if let Some(delivery) = fire.delivery {
            let record = DeliveryInsert {
                outcome: DeliveryOutcome::Accepted,
                run_id: Some(&run_id),
                rendered_prompt: fire.prompt,
            };
            insert_delivery_in(&mut tx, &id, delivery, record, now).await?;
        }
        let after =
            (fire.trigger != AutomationRunTrigger::RunNow).then(|| now.max(fire.scheduled_for));
        advance_in(&mut tx, &automation, now, true, after).await?;
        let run = get_run_in(&mut tx, &run_id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        let changes = [
            record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?,
            record_change(&mut tx, Change::AutomationRunChanged(automation.id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(changes);
        Ok(run)
    }

    /// How many runs of an automation are going, and how many wait their turn.
    pub async fn automation_load(
        &self,
        automation_id: AutomationId,
    ) -> Result<AutomationLoad, StoreError> {
        let id = automation_id.to_string();
        let row = sqlx::query!(
            r#"SELECT COUNT(CASE WHEN waits_turn = 0 THEN 1 END) AS "going!: i64",
                      COUNT(CASE WHEN waits_turn = 1 THEN 1 END) AS "waiting!: i64"
               FROM automation_runs
               WHERE automation_id = ?1
                 AND (status IN ('QUEUED', 'RUNNING', 'WAITING')
                      OR (status = 'USAGE_LIMITED' AND held_reason IS NULL
                          AND NOT EXISTS (SELECT 1 FROM automation_runs c
                                          WHERE c.resume_of_run_id = automation_runs.id)))"#,
            id,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(AutomationLoad {
            going: u32::try_from(row.going).unwrap_or(u32::MAX),
            waiting: u32::try_from(row.waiting).unwrap_or(u32::MAX),
        })
    }

    /// Every run of any automation that is handed to its runner and has not ended, leaving out those
    /// that wait their turn or on a question.
    pub async fn going_automation_runs(&self) -> Result<Vec<GoingRun>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT id AS "id!", chat_id,
                      (status = 'QUEUED' AND trigger = 'resume') AS "resumes_later!: bool"
               FROM automation_runs
               WHERE status IN ('QUEUED', 'RUNNING') AND waits_turn = 0"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(GoingRun {
                    run_id: row.id.parse().map_err(StoreError::corrupt)?,
                    chat_id: row
                        .chat_id
                        .map(|id| id.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                    resumes_later: row.resumes_later,
                })
            })
            .collect()
    }

    /// The continuation of a usage-limited run that `turn` would start, if it is one that has not.
    pub async fn queued_resume(
        &self,
        turn: ChatTurnId,
    ) -> Result<Option<QueuedResume>, StoreError> {
        let turn = turn.to_string();
        let row = sqlx::query!(
            r#"SELECT id AS "id!", waits_turn AS "held!: bool" FROM automation_runs
               WHERE turn_id = ?1 AND status = 'QUEUED' AND trigger = 'resume'"#,
            turn,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(QueuedResume {
                run_id: row.id.parse().map_err(StoreError::corrupt)?,
                held: row.held,
            })
        })
        .transpose()
    }

    /// Put the continuation of a usage-limited run in line although its limit has reset. Its turn
    /// gets a new job that is never due, so the caller's own job for it may end; the chat still
    /// reads as having a turn to come. `false` when it has started, settled or waits already.
    pub async fn hold_resume_run(
        &self,
        run_id: AutomationRunId,
        reason: &str,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let held = sqlx::query!(
            r#"UPDATE automation_runs SET waits_turn = 1, queued_reason = ?2
               WHERE id = ?1 AND waits_turn = 0 AND status = 'QUEUED' AND trigger = 'resume'
                 AND turn_id IS NOT NULL AND chat_id IS NOT NULL
               RETURNING automation_id AS "automation_id!", turn_id AS "turn_id!",
                         chat_id AS "chat_id!""#,
            id,
            reason,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(held) = held else {
            return Ok(false);
        };
        let never = Some(UnixMillis(i64::MAX));
        let job = insert_turn_job(&mut tx, &held.chat_id, &held.turn_id, never)
            .await?
            .to_string();
        sqlx::query!(
            "UPDATE chat_turns SET job_id = ?2 WHERE id = ?1",
            held.turn_id,
            job,
        )
        .execute(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, Some(held.automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes(change);
        Ok(true)
    }

    /// Let a run held by [`Store::hold_resume_run`] go: its turn's job is due now. `None` when it no
    /// longer waits (cancelled first).
    pub async fn release_resume_run(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let released = sqlx::query!(
            r#"UPDATE automation_runs SET waits_turn = 0, queued_reason = NULL
               WHERE id = ?1 AND waits_turn = 1 AND status = 'QUEUED' AND turn_id IS NOT NULL
               RETURNING automation_id AS "automation_id!", turn_id AS "turn_id!""#,
            id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(released) = released else {
            return Ok(None);
        };
        // The job queue goes by the system's clock.
        let due = UnixMillis::now().0;
        sqlx::query!(
            "UPDATE jobs SET run_after = ?2, updated_at = ?2
             WHERE status = 'QUEUED' AND id = (SELECT job_id FROM chat_turns WHERE id = ?1)",
            released.turn_id,
            due,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id).await?;
        let change = changed_in(&mut tx, Some(released.automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes(change);
        self.wake_jobs();
        Ok(run)
    }

    /// Every run waiting its turn, of every automation, oldest first. A usage-limited run's
    /// continuation is as old as the moment it was to go on, not as its usage limit.
    pub async fn waiting_automation_runs(&self) -> Result<Vec<AutomationRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM automation_runs
               WHERE waits_turn = 1 AND status = 'QUEUED'
               ORDER BY CASE trigger WHEN 'resume' THEN MAX(created_at, scheduled_for)
                                     ELSE created_at END, id"#,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            runs.extend(get_run_in(&mut conn, &id).await?);
        }
        Ok(runs)
    }

    /// Put a command run that was handed to a runner but never started back in line: the `otd` that
    /// had it went away first. `false` when it has started, settled or already waits.
    pub async fn requeue_command_run(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let automation = sqlx::query_scalar!(
            r#"UPDATE automation_runs SET waits_turn = 1
               WHERE id = ?1 AND waits_turn = 0 AND status = 'QUEUED' AND command IS NOT NULL
               RETURNING automation_id AS "automation_id!""#,
            id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, automation, now).await?;
        tx.commit().await?;
        let requeued = change.is_some();
        self.publish_changes(change);
        Ok(requeued)
    }

    /// Settle a run that still waits its turn as `status` (cancelled, or failed to start). `false`
    /// when it no longer waits, which changes nothing.
    pub async fn settle_waiting_run(
        &self,
        run_id: AutomationRunId,
        status: AutomationRunStatus,
        outcome: Option<&str>,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_string();
        let status = status.as_str();
        let at = now.0;
        let mut tx = self.begin().await?;
        let automation = sqlx::query_scalar!(
            r#"UPDATE automation_runs
               SET waits_turn = 0, waiting_prompt = NULL, queued_reason = NULL, status = ?2,
                   outcome = ?3, finished_at = ?4
               WHERE id = ?1 AND waits_turn = 1 AND status = 'QUEUED' AND turn_id IS NULL
               RETURNING automation_id AS "automation_id!""#,
            id,
            status,
            outcome,
            at,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, automation, now).await?;
        tx.commit().await?;
        let settled = change.is_some();
        self.publish_changes(change);
        Ok(settled)
    }
}
