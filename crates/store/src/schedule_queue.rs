//! Runs that wait their turn (plan 735b50a9, C9): `QUEUED` rows of `schedule_runs` with
//! `waits_turn` set. A waiting run has no chat, turn, checkout or process, so nothing else sees it
//! as working anywhere. The service's scheduler decides when one waits and when it starts; this
//! writes it down, which is what lets it outlive `otd`.
//!
//! Starting one is [`Store::start_waiting_run`] for a prompt and
//! [`Store::start_waiting_command`] for a command: the same
//! transaction as a fire's, filling in the waiting row instead of writing a new one. It runs with
//! the schedule's settings as they are at that moment. A command that was resumed or started over
//! waits here too, with the folder it goes back to ([`Store::start_kept_command`]).

use ot_api::domain::{
    DeliveryOutcome, NewWebhookDelivery, Schedule, ScheduleId, ScheduleRun, ScheduleRunId,
    ScheduleRunStatus, ScheduleRunTrigger, ScheduleSpec, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::events::record_change;
use crate::schedule_runs::{
    RunInsert, advance_in, changed_in, fireable_in, get_run_in, insert_run_in,
};
use crate::schedules::Writer;
use crate::webhooks::{DeliveryInsert, insert_delivery_in};
use crate::{Change, EntityChanged, Store, StoreError};

/// A fire that waits its turn, for [`Store::queue_schedule_run`].
#[derive(Clone, Copy, Debug)]
pub struct WaitingFire<'a> {
    /// Chosen by the caller, as a command's event file is named after it.
    pub run_id: ScheduleRunId,
    pub trigger: ScheduleRunTrigger,
    pub scheduled_for: UnixMillis,
    /// A webhook's rendered prompt; none for a command or a fire by the clock.
    pub prompt: Option<&'a str>,
    /// The webhook delivery to record as accepted with the run.
    pub delivery: Option<&'a NewWebhookDelivery>,
    /// Why it waits, as the run shows it.
    pub reason: &'a str,
    /// Hold the caller to the schedules an agent may fire.
    pub as_agent: bool,
}

/// How busy a schedule is, from [`Store::schedule_load`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScheduleLoad {
    /// Runs handed to their runner and not settled, and usage-limited ones that may yet be
    /// continued: nothing has decided on them.
    pub going: u32,
    /// Runs waiting their turn.
    pub waiting: u32,
}

/// A waiting run about to start: what its row holds that the schedule does not.
pub(crate) struct Waiting {
    pub(crate) run: ScheduleRun,
    pub(crate) prompt: Option<String>,
}

/// The run, if it still waits its turn.
pub(crate) async fn waiting_in(
    conn: &mut SqliteConnection,
    run_id: ScheduleRunId,
) -> Result<Option<Waiting>, StoreError> {
    let id = run_id.to_string();
    let row = sqlx::query!(
        "SELECT waiting_prompt FROM schedule_runs
         WHERE id = ?1 AND waits_turn = 1 AND status = 'QUEUED'",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(get_run_in(conn, &id).await?.map(|run| Waiting {
        run,
        prompt: row.waiting_prompt,
    }))
}

/// Refuse to start a run that waited while its schedule went from a clock to a webhook or back: a
/// webhook's prompt is a template only a delivery fills in, and a clock's has no delivery.
pub(crate) fn check_trigger_kept(
    schedule: &Schedule,
    trigger: ScheduleRunTrigger,
) -> Result<(), StoreError> {
    if (schedule.draft.spec == ScheduleSpec::Webhook) == (trigger == ScheduleRunTrigger::Webhook) {
        return Ok(());
    }
    Err(StoreError::Invalid(
        "the schedule's trigger changed while the run waited".to_owned(),
    ))
}

/// Fill in a waiting run's row as it starts. `started` is what a fire would have inserted; its
/// trigger and due time stay as they were.
pub(crate) async fn fill_waiting_in(
    conn: &mut SqliteConnection,
    run_id: ScheduleRunId,
    started: &RunInsert<'_>,
) -> Result<ScheduleRun, StoreError> {
    let id = run_id.to_string();
    let status = started.status.as_str();
    sqlx::query!(
        "UPDATE schedule_runs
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
        .ok_or(StoreError::NotFound("schedule run"))
}

/// Cancel every waiting run of a schedule that was turned off, sent back for approval or deleted.
/// Returns the change to publish after the commit, if there was one to cancel.
pub(crate) async fn cancel_waiting_in(
    conn: &mut SqliteConnection,
    schedule_id: &str,
    reason: &str,
    now: UnixMillis,
) -> Result<Option<EntityChanged>, StoreError> {
    let at = now.0;
    let cancelled = sqlx::query!(
        "UPDATE schedule_runs
         SET waits_turn = 0, waiting_prompt = NULL, queued_reason = NULL, status = 'CANCELLED',
             outcome = ?2, finished_at = ?3
         WHERE schedule_id = ?1 AND waits_turn = 1 AND status = 'QUEUED'",
        schedule_id,
        reason,
        at,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let schedule = (cancelled > 0).then(|| schedule_id.to_owned());
    changed_in(conn, schedule, now).await
}

impl Store {
    /// Record a fire that waits its turn: a `QUEUED` run, its delivery when it came from one, and
    /// the schedule's next fire, in one transaction. The clock moves as [`Store::fire_schedule`]
    /// says.
    ///
    /// # Errors
    /// The refusals of [`Store::fire_schedule`] and [`Store::fire_webhook_schedule`].
    pub async fn queue_schedule_run(
        &self,
        schedule_id: ScheduleId,
        fire: WaitingFire<'_>,
        now: UnixMillis,
    ) -> Result<ScheduleRun, StoreError> {
        let id = schedule_id.to_string();
        let writer = if fire.as_agent {
            Writer::Agent
        } else {
            Writer::User
        };
        let mut tx = self.begin().await?;
        let schedule = fireable_in(&mut tx, &id, writer).await?;
        let webhook = schedule.draft.spec == ScheduleSpec::Webhook;
        if webhook != (fire.trigger == ScheduleRunTrigger::Webhook) {
            return Err(StoreError::Invalid(
                if webhook {
                    "a webhook schedule starts from a delivery"
                } else {
                    "the schedule is not a webhook schedule"
                }
                .to_owned(),
            ));
        }
        if webhook && !schedule.enabled {
            return Err(StoreError::Invalid("the schedule is off".to_owned()));
        }
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                id: Some(fire.run_id),
                schedule_id: &id,
                trigger: fire.trigger,
                status: ScheduleRunStatus::Queued,
                chat_id: None,
                turn_id: None,
                checkout_id: None,
                checkout_path: None,
                scheduled_for: fire.scheduled_for,
                outcome: None,
                resume_of: None,
                command: schedule.draft.command(),
                now,
            },
        )
        .await?;
        let run_id = run.id.to_string();
        sqlx::query!(
            "UPDATE schedule_runs SET waits_turn = 1, waiting_prompt = ?2, queued_reason = ?3
             WHERE id = ?1",
            run_id,
            fire.prompt,
            fire.reason,
        )
        .execute(&mut *tx)
        .await?;
        if let Some(delivery) = fire.delivery {
            let record = DeliveryInsert {
                outcome: DeliveryOutcome::Accepted,
                run_id: Some(&run_id),
                rendered_prompt: fire.prompt,
            };
            insert_delivery_in(&mut tx, &id, delivery, record, now).await?;
        }
        let after =
            (fire.trigger != ScheduleRunTrigger::RunNow).then(|| now.max(fire.scheduled_for));
        advance_in(&mut tx, &schedule, now, true, after).await?;
        let run = get_run_in(&mut tx, &run_id)
            .await?
            .ok_or(StoreError::NotFound("schedule run"))?;
        let changes = [
            record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?,
            record_change(&mut tx, Change::ScheduleRunChanged(schedule.id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(changes);
        Ok(run)
    }

    /// How many runs of a schedule are going, and how many wait their turn.
    pub async fn schedule_load(&self, schedule_id: ScheduleId) -> Result<ScheduleLoad, StoreError> {
        let id = schedule_id.to_string();
        let row = sqlx::query!(
            r#"SELECT COUNT(CASE WHEN waits_turn = 0 THEN 1 END) AS "going!: i64",
                      COUNT(CASE WHEN waits_turn = 1 THEN 1 END) AS "waiting!: i64"
               FROM schedule_runs
               WHERE schedule_id = ?1
                 AND (status IN ('QUEUED', 'RUNNING', 'WAITING')
                      OR (status = 'USAGE_LIMITED' AND held_reason IS NULL
                          AND NOT EXISTS (SELECT 1 FROM schedule_runs c
                                          WHERE c.resume_of_run_id = schedule_runs.id)))"#,
            id,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(ScheduleLoad {
            going: u32::try_from(row.going).unwrap_or(u32::MAX),
            waiting: u32::try_from(row.waiting).unwrap_or(u32::MAX),
        })
    }

    /// Every run waiting its turn, of every schedule, oldest first.
    pub async fn waiting_schedule_runs(&self) -> Result<Vec<ScheduleRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM schedule_runs
               WHERE waits_turn = 1 AND status = 'QUEUED'
               ORDER BY created_at, id"#,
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
        run_id: ScheduleRunId,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let schedule = sqlx::query_scalar!(
            r#"UPDATE schedule_runs SET waits_turn = 1
               WHERE id = ?1 AND waits_turn = 0 AND status = 'QUEUED' AND command IS NOT NULL
               RETURNING schedule_id AS "schedule_id!""#,
            id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, schedule, now).await?;
        tx.commit().await?;
        let requeued = change.is_some();
        self.publish_changes(change);
        Ok(requeued)
    }

    /// Settle a run that still waits its turn as `status` (cancelled, or failed to start). `false`
    /// when it no longer waits, which changes nothing.
    pub async fn settle_waiting_run(
        &self,
        run_id: ScheduleRunId,
        status: ScheduleRunStatus,
        outcome: Option<&str>,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = run_id.to_string();
        let status = status.as_str();
        let at = now.0;
        let mut tx = self.begin().await?;
        let schedule = sqlx::query_scalar!(
            r#"UPDATE schedule_runs
               SET waits_turn = 0, waiting_prompt = NULL, queued_reason = NULL, status = ?2,
                   outcome = ?3, finished_at = ?4
               WHERE id = ?1 AND waits_turn = 1 AND status = 'QUEUED'
               RETURNING schedule_id AS "schedule_id!""#,
            id,
            status,
            outcome,
            at,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, schedule, now).await?;
        tx.commit().await?;
        let settled = change.is_some();
        self.publish_changes(change);
        Ok(settled)
    }
}
