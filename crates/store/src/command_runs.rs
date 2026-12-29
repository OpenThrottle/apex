//! What a command run saves (plan 735b50a9): its finished steps (`schedule_run_steps`), the
//! questions it asked (`schedule_run_questions`) and the chats its script started
//! (`chats.command_run_id`). The run itself is a `schedule_runs` row, in `schedule_runs`.

use ot_api::domain::{
    Chat, ChatId, CommandAnswer, CommandQuestion, CommandStep, CommandStepFailure, DeliveryOutcome,
    MAX_STEP_OUTPUT_BYTES, NewChat, NewCommandQuestion, NewWebhookDelivery, ScheduleId,
    ScheduleRun, ScheduleRunId, ScheduleRunStatus, ScheduleRunTrigger, ScheduleSpec, UnixMillis,
    Workspace, WorktreeRequest,
};
use ot_api::{CommandStepItem, CommandStepState, OpenCommandQuestion};
use ot_schedule::{effective_access, worktree_branch};

use crate::chats::{AccessCeiling, get_chat_in, insert_chat_in};
use crate::events::record_change;
use crate::schedule_queue::{Waiting, check_trigger_kept, fill_waiting_in, waiting_in};
use crate::schedule_runs::{
    RunInsert, advance_in, changed_in, checkout_path_in, fireable_in, get_run_in, insert_run_in,
};
use crate::schedules::{Writer, get_schedule_in};
use crate::webhooks::{DeliveryInsert, insert_delivery_in};
use crate::{Change, Store, StoreError};

/// What [`Store::fire_command`] wrote: the `QUEUED` run, and the worktree to make for it first.
#[derive(Clone, Debug, PartialEq)]
pub struct FiredCommand {
    pub run: ScheduleRun,
    /// None for an existing checkout, which the run already names.
    pub worktree: Option<WorktreeRequest>,
}

/// Who or what fires a command, for `fire_command_for`.
struct CommandFire<'a> {
    run_id: ScheduleRunId,
    /// The run is one that waited its turn, not a new one.
    waited: bool,
    trigger: ScheduleRunTrigger,
    scheduled_for: UnixMillis,
    writer: Writer,
    /// The webhook delivery to record as accepted with the run.
    delivery: Option<&'a NewWebhookDelivery>,
}

/// How a command run ended, for [`Store::settle_command_run`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandEnd {
    pub status: ScheduleRunStatus,
    pub exit_code: Option<i32>,
    /// None on a `FAILED` run keeps the outcome already written: the timeout's.
    pub outcome: Option<String>,
}

struct StepRow {
    name: String,
    command: String,
    output: Vec<u8>,
    output_truncated: bool,
    finished_at: i64,
}

struct FailureRow {
    name: String,
    command: String,
    exit_code: i64,
    failed_at: i64,
}

struct QuestionRow {
    name: String,
    title: String,
    choices: String,
    asked_at: i64,
    deadline: Option<i64>,
    answer: Option<String>,
    note: Option<String>,
    answered_at: Option<i64>,
    answered_by: Option<String>,
}

impl QuestionRow {
    fn into_question(self, run_id: ScheduleRunId) -> Result<CommandQuestion, StoreError> {
        let answer = match (self.answer, self.answered_at, self.answered_by) {
            (Some(choice), Some(at), Some(by)) => Some(CommandAnswer {
                choice,
                note: self.note,
                answered_at: UnixMillis(at),
                answered_by: by.parse().map_err(StoreError::corrupt)?,
            }),
            _ => None,
        };
        Ok(CommandQuestion {
            question: NewCommandQuestion {
                run_id,
                name: self.name,
                title: self.title,
                choices: serde_json::from_str(&self.choices).map_err(StoreError::corrupt)?,
                deadline: self.deadline.map(UnixMillis),
            },
            asked_at: UnixMillis(self.asked_at),
            answer,
        })
    }
}

/// A database error as a [`StoreError`], a unique violation as an `Invalid` saying `taken`.
fn taken(err: sqlx::Error, taken: impl FnOnce() -> String) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => StoreError::Invalid(taken()),
        _ => err.into(),
    }
}

impl Store {
    /// Fire a command schedule now: one transaction writes the `QUEUED` run with the shell line as
    /// it is at this moment, the event and the schedule's next fire. It makes no chat, no turn and
    /// no job: the caller runs the line. The clock moves as [`Store::fire_schedule`] says. The
    /// caller chooses the run's id, so that its event file is there before the run is.
    ///
    /// # Errors
    /// `Invalid` when the schedule sends a prompt, or is a webhook's; the approval and ownership
    /// refusals of [`Store::fire_schedule`].
    pub async fn fire_command(
        &self,
        schedule_id: ScheduleId,
        run_id: ScheduleRunId,
        trigger: ScheduleRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
    ) -> Result<FiredCommand, StoreError> {
        let fire = CommandFire {
            run_id,
            waited: false,
            trigger,
            scheduled_for,
            writer: Writer::User,
            delivery: None,
        };
        self.fire_command_for(schedule_id, fire, now).await
    }

    /// [`Store::fire_command`] for a webhook schedule. As [`Store::fire_webhook_schedule`], the
    /// delivery is recorded as `accepted`, with no prompt, in the same transaction as its run;
    /// `None` is a local fire.
    ///
    /// # Errors
    /// `Invalid` when the schedule is not an enabled webhook schedule that runs a command, or the
    /// delivery was already recorded.
    pub async fn fire_webhook_command(
        &self,
        schedule_id: ScheduleId,
        run_id: ScheduleRunId,
        delivery: Option<&NewWebhookDelivery>,
        now: UnixMillis,
    ) -> Result<FiredCommand, StoreError> {
        let fire = CommandFire {
            run_id,
            waited: false,
            trigger: ScheduleRunTrigger::Webhook,
            scheduled_for: now,
            writer: Writer::User,
            delivery,
        };
        self.fire_command_for(schedule_id, fire, now).await
    }

    /// [`Store::fire_command`] for an agent: only a schedule agents created and a person approved.
    pub async fn fire_command_as_agent(
        &self,
        schedule_id: ScheduleId,
        run_id: ScheduleRunId,
        trigger: ScheduleRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
    ) -> Result<FiredCommand, StoreError> {
        let fire = CommandFire {
            run_id,
            waited: false,
            trigger,
            scheduled_for,
            writer: Writer::Agent,
            delivery: None,
        };
        self.fire_command_for(schedule_id, fire, now).await
    }

    /// Start a command run that waited its turn ([`Store::queue_schedule_run`]): as
    /// [`Store::fire_command`], on the row it already has, and without moving the clock again. It
    /// runs the schedule's command as it is now. `None` when it no longer waits (cancelled first).
    ///
    /// # Errors
    /// `Invalid` when the schedule runs no command or has another kind of trigger by now, and whatever a fire is refused for.
    pub async fn start_waiting_command(
        &self,
        run_id: ScheduleRunId,
        now: UnixMillis,
    ) -> Result<Option<FiredCommand>, StoreError> {
        let mut tx = self.begin().await?;
        let Some(Waiting { run, .. }) = waiting_in(&mut tx, run_id).await? else {
            return Ok(None);
        };
        let fire = CommandFire {
            run_id,
            waited: true,
            trigger: run.trigger,
            scheduled_for: run.scheduled_for,
            writer: Writer::User,
            delivery: None,
        };
        self.fire_command_in(tx, run.schedule_id, fire, now)
            .await
            .map(Some)
    }

    async fn fire_command_for(
        &self,
        schedule_id: ScheduleId,
        fire: CommandFire<'_>,
        now: UnixMillis,
    ) -> Result<FiredCommand, StoreError> {
        let tx = self.begin().await?;
        self.fire_command_in(tx, schedule_id, fire, now).await
    }

    /// Write a fire in `tx` and commit it.
    async fn fire_command_in(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        schedule_id: ScheduleId,
        fire: CommandFire<'_>,
        now: UnixMillis,
    ) -> Result<FiredCommand, StoreError> {
        let CommandFire {
            run_id,
            waited,
            trigger,
            scheduled_for,
            writer,
            delivery,
        } = fire;
        let id = schedule_id.to_string();
        let schedule = fireable_in(&mut tx, &id, writer).await?;
        let draft = &schedule.draft;
        let Some(command) = draft.command() else {
            return Err(StoreError::Invalid(
                "the schedule sends a prompt, not a command".to_owned(),
            ));
        };
        if waited {
            // Not `enabled`: a `once` schedule turned itself off when it was queued.
            check_trigger_kept(&schedule, trigger)?;
        } else if trigger == ScheduleRunTrigger::Webhook {
            if draft.spec != ScheduleSpec::Webhook {
                return Err(StoreError::Invalid(
                    "the schedule is not a webhook schedule".to_owned(),
                ));
            }
            if !schedule.enabled {
                return Err(StoreError::Invalid("the schedule is off".to_owned()));
            }
        } else if draft.spec == ScheduleSpec::Webhook {
            return Err(StoreError::Invalid(
                "a webhook schedule starts from a delivery".to_owned(),
            ));
        }
        let (checkout, worktree) = match &draft.workspace {
            Workspace::Checkout { checkout_id, .. } => {
                let path = checkout_path_in(&mut tx, *checkout_id).await?;
                (Some((checkout_id.to_string(), path)), None)
            }
            Workspace::NewWorktree {
                repository_id,
                base_branch,
                additional_repositories,
            } => {
                let request = WorktreeRequest {
                    repository_id: *repository_id,
                    base: base_branch.clone(),
                    branch: worktree_branch(&draft.name, &draft.timezone, now)?,
                    additional_repositories: additional_repositories.clone(),
                    prepared: None,
                };
                (None, Some(request))
            }
        };
        let row = RunInsert {
            id: Some(run_id),
            schedule_id: &id,
            trigger,
            status: ScheduleRunStatus::Queued,
            chat_id: None,
            turn_id: None,
            checkout_id: checkout.as_ref().map(|(id, _)| id.as_str()),
            checkout_path: checkout.as_ref().map(|(_, path)| path.as_str()),
            scheduled_for,
            outcome: None,
            resume_of: None,
            command: Some(command),
            now,
        };
        let run = if waited {
            fill_waiting_in(&mut tx, run_id, &row).await?
        } else {
            insert_run_in(&mut tx, row).await?
        };
        if let Some(delivery) = delivery {
            let record = DeliveryInsert {
                outcome: DeliveryOutcome::Accepted,
                run_id: Some(&run.id.to_string()),
                rendered_prompt: None,
            };
            insert_delivery_in(&mut tx, &id, delivery, record, now).await?;
        }
        if !waited {
            let after = (trigger != ScheduleRunTrigger::RunNow).then(|| now.max(scheduled_for));
            advance_in(&mut tx, &schedule, now, true, after).await?;
        }
        let changes = [
            record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?,
            record_change(&mut tx, Change::ScheduleRunChanged(schedule.id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(changes);
        Ok(FiredCommand { run, worktree })
    }

    /// A `QUEUED` command run starts: it goes `RUNNING`, which starts its timeout. `false` when it
    /// is no longer queued (cancelled first), and must not run.
    pub async fn start_command_run(
        &self,
        run_id: ScheduleRunId,
        log_path: &str,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let run = run_id.to_string();
        let at = now.0;
        let mut tx = self.begin().await?;
        let schedule = sqlx::query_scalar!(
            r#"UPDATE schedule_runs SET status = 'RUNNING', started_at = ?2, log_path = ?3
               WHERE id = ?1 AND status = 'QUEUED' AND waits_turn = 0 AND command IS NOT NULL
               RETURNING schedule_id AS "schedule_id!""#,
            run,
            at,
            log_path,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, schedule, now).await?;
        tx.commit().await?;
        let started = change.is_some();
        self.publish_changes(change);
        Ok(started)
    }

    /// Record the process that leads an open command run's group, and when it started.
    pub async fn set_command_process(
        &self,
        run_id: ScheduleRunId,
        pid: u32,
        started_at: UnixMillis,
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        let (pid, at) = (i64::from(pid), started_at.0);
        sqlx::query!(
            "UPDATE schedule_runs SET pid = ?2, process_started_at = ?3
             WHERE id = ?1 AND command IS NOT NULL",
            run,
            pid,
            at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Settle an open command run. `false` when it had settled already, which changes nothing.
    pub async fn settle_command_run(
        &self,
        run_id: ScheduleRunId,
        end: &CommandEnd,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let run = run_id.to_string();
        let status = end.status.as_str();
        let at = now.0;
        let mut tx = self.begin().await?;
        let schedule = sqlx::query_scalar!(
            r#"UPDATE schedule_runs
               SET status = ?2, exit_code = ?3, finished_at = ?5,
                   outcome = CASE WHEN ?2 = 'FAILED' THEN COALESCE(?4, outcome) ELSE ?4 END,
                   paused_ms = paused_ms + MAX(0, ?5 - COALESCE(waiting_since, ?5)),
                   waiting_since = NULL
               WHERE id = ?1 AND command IS NOT NULL
                 AND status IN ('QUEUED', 'RUNNING', 'WAITING')
               RETURNING schedule_id AS "schedule_id!""#,
            run,
            status,
            end.exit_code,
            end.outcome,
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

    /// Save a finished step, keeping the first [`MAX_STEP_OUTPUT_BYTES`] of its output. `cut` says
    /// that `output` is already less than it printed. An earlier failure of the step goes.
    ///
    /// # Errors
    /// `Invalid` when the run already saved a step of that name; `NotFound` for an unknown run or
    /// one that is not a command's.
    pub async fn save_command_step(
        &self,
        run_id: ScheduleRunId,
        name: &str,
        command: &str,
        output: &[u8],
        cut: bool,
        now: UnixMillis,
    ) -> Result<CommandStep, StoreError> {
        let kept = output.get(..MAX_STEP_OUTPUT_BYTES).unwrap_or(output);
        let truncated = cut || kept.len() < output.len();
        let run = run_id.to_string();
        let at = now.0;
        let mut tx = self.begin().await?;
        let schedule_id = require_command_run_in(&mut tx, &run).await?;
        sqlx::query!(
            "INSERT INTO schedule_run_steps (run_id, name, command, output, output_truncated,
                                             finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            run,
            name,
            command,
            kept,
            truncated,
            at,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            taken(err, || {
                format!("the run already saved a step named {name:?}")
            })
        })?;
        sqlx::query!(
            "DELETE FROM schedule_run_step_failures WHERE run_id = ?1 AND name = ?2",
            run,
            name,
        )
        .execute(&mut *tx)
        .await?;
        close_step_in(&mut tx, &run, name).await?;
        let change = record_change(&mut tx, Change::ScheduleRunChanged(schedule_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(CommandStep {
            run_id,
            name: name.to_owned(),
            command: command.to_owned(),
            output: kept.to_vec(),
            output_truncated: truncated,
            finished_at: now,
        })
    }

    /// The step of that name a run has finished, if it has.
    pub async fn get_command_step(
        &self,
        run_id: ScheduleRunId,
        name: &str,
    ) -> Result<Option<CommandStep>, StoreError> {
        let run = run_id.to_string();
        let row = sqlx::query_as!(
            StepRow,
            r#"SELECT name, command, output, output_truncated AS "output_truncated!: bool",
                      finished_at
               FROM schedule_run_steps WHERE run_id = ?1 AND name = ?2"#,
            run,
            name,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| CommandStep {
            run_id,
            name: row.name,
            command: row.command,
            output: row.output,
            output_truncated: row.output_truncated,
            finished_at: UnixMillis(row.finished_at),
        }))
    }

    /// Every step of `run` to show, oldest first: the finished ones without their output, the ones
    /// that failed since, and while it goes the ones it is running.
    pub async fn command_step_items(
        &self,
        run: &ScheduleRun,
    ) -> Result<Vec<CommandStepItem>, StoreError> {
        let id = run.id.to_string();
        let mut tx = self.pool.begin().await?;
        // A run that was cut off may have left some behind. Nothing runs while it is in line.
        let going = matches!(
            run.status,
            ScheduleRunStatus::Running | ScheduleRunStatus::Waiting
        );
        let mut steps = Vec::new();
        if going {
            let open = sqlx::query!(
                "SELECT name, started_at FROM schedule_run_open_steps WHERE run_id = ?1",
                id,
            )
            .fetch_all(&mut *tx)
            .await?;
            steps.extend(open.into_iter().map(|row| CommandStepItem {
                name: row.name,
                command: None,
                state: CommandStepState::Running,
                at: UnixMillis(row.started_at),
            }));
        }
        let failed = sqlx::query_as!(
            FailureRow,
            "SELECT name, command, exit_code, failed_at
             FROM schedule_run_step_failures WHERE run_id = ?1",
            id,
        )
        .fetch_all(&mut *tx)
        .await?;
        for row in failed {
            match steps.iter_mut().find(|step| step.name == row.name) {
                // It runs again now.
                Some(step) => step.command = Some(row.command),
                None => steps.push(CommandStepItem {
                    name: row.name,
                    command: Some(row.command),
                    state: CommandStepState::Failed {
                        exit_code: i32::try_from(row.exit_code).map_err(StoreError::corrupt)?,
                    },
                    at: UnixMillis(row.failed_at),
                }),
            }
        }
        let finished = sqlx::query!(
            r#"SELECT name, command, length(output) AS "bytes!: i64",
                      output_truncated AS "truncated!: bool", finished_at
               FROM schedule_run_steps WHERE run_id = ?1"#,
            id,
        )
        .fetch_all(&mut *tx)
        .await?;
        for row in finished {
            steps.push(CommandStepItem {
                name: row.name,
                command: Some(row.command),
                state: CommandStepState::Finished {
                    output_bytes: u64::try_from(row.bytes).map_err(StoreError::corrupt)?,
                    truncated: row.truncated,
                },
                at: UnixMillis(row.finished_at),
            });
        }
        steps.sort_by(|a, b| (a.at, &a.name).cmp(&(b.at, &b.name)));
        Ok(steps)
    }

    /// Record that a step failed, in place of its failure before.
    ///
    /// # Errors
    /// `NotFound` for an unknown run or one that is not a command's.
    pub async fn record_step_failure(
        &self,
        failure: &CommandStepFailure,
    ) -> Result<(), StoreError> {
        let run = failure.run_id.to_string();
        let at = failure.failed_at;
        let mut tx = self.begin().await?;
        let schedule_id = require_command_run_in(&mut tx, &run).await?;
        sqlx::query!(
            "INSERT INTO schedule_run_step_failures (run_id, name, command, exit_code, failed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (run_id, name) DO UPDATE
             SET command = excluded.command, exit_code = excluded.exit_code,
                 failed_at = excluded.failed_at",
            run,
            failure.name,
            failure.command,
            failure.exit_code,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        close_step_in(&mut tx, &run, &failure.name).await?;
        let change = record_change(&mut tx, Change::ScheduleRunChanged(schedule_id), at).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// The steps of a run that failed and have not finished since, oldest failure first.
    pub async fn command_step_failures(
        &self,
        run_id: ScheduleRunId,
    ) -> Result<Vec<CommandStepFailure>, StoreError> {
        let run = run_id.to_string();
        sqlx::query_as!(
            FailureRow,
            "SELECT name, command, exit_code, failed_at
             FROM schedule_run_step_failures WHERE run_id = ?1 ORDER BY failed_at, name",
            run,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(CommandStepFailure {
                run_id,
                name: row.name,
                command: row.command,
                exit_code: i32::try_from(row.exit_code).map_err(StoreError::corrupt)?,
                failed_at: UnixMillis(row.failed_at),
            })
        })
        .collect()
    }

    /// The finished step `name` came back with another command (C15): write that as the open run's
    /// outcome and mark it as one that can only be started over. The caller stops its process and
    /// settles it, as after [`Store::time_out_schedule_run`].
    pub async fn mark_step_changed(
        &self,
        run_id: ScheduleRunId,
        name: &str,
    ) -> Result<(), StoreError> {
        let outcome = format!(
            "step {name:?} already finished with a different command, so the run cannot go on: start it over"
        );
        self.mark_changed(run_id, name, &outcome).await
    }

    /// [`Store::mark_step_changed`] for the question `name`, asked again with other choices.
    pub async fn mark_question_changed(
        &self,
        run_id: ScheduleRunId,
        name: &str,
    ) -> Result<(), StoreError> {
        let outcome = format!(
            "question {name:?} was already asked with different choices, so the run cannot go on: start it over"
        );
        self.mark_changed(run_id, name, &outcome).await
    }

    async fn mark_changed(
        &self,
        run_id: ScheduleRunId,
        name: &str,
        outcome: &str,
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        sqlx::query!(
            "UPDATE schedule_runs SET changed_step = ?2, outcome = ?3
             WHERE id = ?1 AND command IS NOT NULL AND status IN ('RUNNING', 'WAITING')",
            run,
            name,
            outcome,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Move a run that is running to `WAITING`, or one that waits back to `RUNNING`, adding the
    /// time it waited to what its timeout leaves out (C8). `false` when it is not in the other
    /// state, which changes nothing.
    pub async fn set_command_waiting(
        &self,
        run_id: ScheduleRunId,
        waiting: bool,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        let schedule = if waiting {
            sqlx::query_scalar!(
                r#"UPDATE schedule_runs SET status = 'WAITING', waiting_since = ?2
                   WHERE id = ?1 AND status = 'RUNNING' AND command IS NOT NULL
                     AND outcome IS NULL
                   RETURNING schedule_id AS "schedule_id!""#,
                run,
                now.0,
            )
            .fetch_optional(&mut *tx)
            .await?
        } else {
            sqlx::query_scalar!(
                r#"UPDATE schedule_runs
                   SET status = 'RUNNING', paused_ms = paused_ms + MAX(0, ?2 - waiting_since),
                       waiting_since = NULL
                   WHERE id = ?1 AND status = 'WAITING'
                   RETURNING schedule_id AS "schedule_id!""#,
                run,
                now.0,
            )
            .fetch_optional(&mut *tx)
            .await?
        };
        let change = changed_in(&mut tx, schedule, now).await?;
        tx.commit().await?;
        let moved = change.is_some();
        self.publish_changes(change);
        Ok(moved)
    }

    /// The questions of open runs that can still be answered, longest waiting first, each with its
    /// schedule; `of` keeps one schedule's.
    pub async fn open_command_questions(
        &self,
        of: Option<ScheduleId>,
        now: UnixMillis,
    ) -> Result<Vec<OpenCommandQuestion>, StoreError> {
        let of = of.map(|id| id.to_string());
        sqlx::query!(
            r#"SELECT q.run_id, q.name, q.title, q.choices, q.asked_at, q.deadline,
                      s.id AS "schedule_id!", s.name AS schedule_name
               FROM schedule_run_questions q
               JOIN schedule_runs r ON r.id = q.run_id
               JOIN schedules s ON s.id = r.schedule_id
               WHERE q.answer IS NULL AND (q.deadline IS NULL OR q.deadline > ?1)
                 AND r.status IN ('QUEUED', 'RUNNING', 'WAITING')
                 AND (?2 IS NULL OR r.schedule_id = ?2)
               ORDER BY q.asked_at, q.run_id, q.name"#,
            now.0,
            of,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            let question = QuestionRow {
                name: row.name,
                title: row.title,
                choices: row.choices,
                asked_at: row.asked_at,
                deadline: row.deadline,
                answer: None,
                note: None,
                answered_at: None,
                answered_by: None,
            };
            Ok(OpenCommandQuestion {
                question: question
                    .into_question(row.run_id.parse().map_err(StoreError::corrupt)?)?,
                schedule_id: row.schedule_id.parse().map_err(StoreError::corrupt)?,
                schedule_name: row.schedule_name,
            })
        })
        .collect()
    }

    /// Record a question a command run asks. The run's status is the caller's to change.
    ///
    /// # Errors
    /// `Invalid` when it has no choices or the run already asked one of that name; `NotFound` for
    /// an unknown run or one that is not a command's.
    pub async fn ask_command_question(
        &self,
        question: NewCommandQuestion,
        now: UnixMillis,
    ) -> Result<CommandQuestion, StoreError> {
        if question.choices.is_empty() {
            return Err(StoreError::Invalid(
                "a question needs at least one choice".to_owned(),
            ));
        }
        let run = question.run_id.to_string();
        let choices = serde_json::to_string(&question.choices).map_err(StoreError::corrupt)?;
        let deadline = question.deadline.map(|at| at.0);
        let at = now.0;
        let mut tx = self.begin().await?;
        let schedule_id = require_command_run_in(&mut tx, &run).await?;
        sqlx::query!(
            "INSERT INTO schedule_run_questions (run_id, name, title, choices, asked_at, deadline)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            run,
            question.name,
            question.title,
            choices,
            at,
            deadline,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            taken(err, || {
                format!("the run already asked a question named {:?}", question.name)
            })
        })?;
        let change = record_change(&mut tx, Change::ScheduleRunChanged(schedule_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(CommandQuestion {
            question,
            asked_at: now,
            answer: None,
        })
    }

    /// Answer a question, once. The run's status is the caller's to change.
    ///
    /// # Errors
    /// `Invalid` when it is already answered, its deadline has passed, the answer is not one of its
    /// choices or the run has ended; `NotFound` when the run asked no such question.
    pub async fn answer_command_question(
        &self,
        run_id: ScheduleRunId,
        name: &str,
        answer: CommandAnswer,
    ) -> Result<CommandQuestion, StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        let asker = get_run_in(&mut tx, &run)
            .await?
            .filter(|run| run.command.is_some())
            .ok_or(StoreError::NotFound("command run"))?;
        let schedule_id = asker.schedule_id;
        let mut asked = sqlx::query_as!(
            QuestionRow,
            "SELECT name, title, choices, asked_at, deadline, answer, note, answered_at, answered_by
             FROM schedule_run_questions WHERE run_id = ?1 AND name = ?2",
            run,
            name,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("question"))?
        .into_question(run_id)?;
        let refused = if let Some(first) = &asked.answer {
            Some(format!(
                "the question was already answered: {:?}",
                first.choice
            ))
        } else if asked
            .question
            .deadline
            .is_some_and(|deadline| deadline <= answer.answered_at)
        {
            Some("the question timed out".to_owned())
        } else if !asker.status.is_open() {
            Some("the run that asked has ended".to_owned())
        } else if !asked.question.choices.contains(&answer.choice) {
            Some(format!(
                "{:?} is not a choice: pick one of {}",
                answer.choice,
                asked.question.choices.join(", ")
            ))
        } else {
            None
        };
        if let Some(reason) = refused {
            return Err(StoreError::Invalid(reason));
        }
        let at = answer.answered_at.0;
        let by = answer.answered_by.as_str();
        sqlx::query!(
            "UPDATE schedule_run_questions
             SET answer = ?3, note = ?4, answered_at = ?5, answered_by = ?6
             WHERE run_id = ?1 AND name = ?2",
            run,
            name,
            answer.choice,
            answer.note,
            at,
            by,
        )
        .execute(&mut *tx)
        .await?;
        let change = record_change(
            &mut tx,
            Change::ScheduleRunChanged(schedule_id),
            answer.answered_at,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([change]);
        asked.answer = Some(answer);
        Ok(asked)
    }

    /// The questions a run asked, in the order it asked them.
    pub async fn command_questions(
        &self,
        run_id: ScheduleRunId,
    ) -> Result<Vec<CommandQuestion>, StoreError> {
        let run = run_id.to_string();
        sqlx::query_as!(
            QuestionRow,
            "SELECT name, title, choices, asked_at, deadline, answer, note, answered_at, answered_by
             FROM schedule_run_questions WHERE run_id = ?1 ORDER BY asked_at, name",
            run,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| row.into_question(run_id))
        .collect()
    }

    /// Create a chat that a command run's script starts (C11). Refused (`NotFound`) for an unknown
    /// run or one that is not a command's.
    pub async fn create_command_run_chat(
        &self,
        new: NewChat,
        run_id: ScheduleRunId,
    ) -> Result<Chat, StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        require_command_run_in(&mut tx, &run).await?;
        let chat = insert_chat_in(&mut tx, &new, None, None, None).await?;
        let key = chat.id.to_string();
        link_chat_in(&mut tx, &key, &run).await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Move a chat to the command run whose script uses it now. Refused (`NotFound`) for an
    /// unknown chat, an unknown run or one that is not a command's.
    pub async fn set_chat_command_run(
        &self,
        chat_id: ChatId,
        run_id: ScheduleRunId,
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        require_command_run_in(&mut tx, &run).await?;
        link_chat_in(&mut tx, &chat_id.to_string(), &run).await?;
        tx.commit().await?;
        self.publish_chat_changed(chat_id).await;
        Ok(())
    }

    /// The most access the agents of a command run's script may have (C10): what its schedule
    /// allows now. `None` once the schedule is gone.
    pub async fn command_run_ceiling(
        &self,
        run_id: ScheduleRunId,
    ) -> Result<Option<AccessCeiling>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        run_ceiling_in(&mut conn, run_id).await
    }

    /// The chats a command run's script started, oldest first.
    pub async fn command_run_chats(
        &self,
        run_id: ScheduleRunId,
    ) -> Result<Vec<ChatId>, StoreError> {
        let run = run_id.to_string();
        sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE command_run_id = ?1 AND deleted_at IS NULL ORDER BY created_at, id"#,
            run,
        )
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|id| id.parse().map_err(StoreError::corrupt))
        .collect()
    }
}

/// A step is no longer running ([`Store::open_command_step`]).
async fn close_step_in(
    conn: &mut sqlx::SqliteConnection,
    run_id: &str,
    name: &str,
) -> Result<(), StoreError> {
    sqlx::query!(
        "DELETE FROM schedule_run_open_steps WHERE run_id = ?1 AND name = ?2",
        run_id,
        name,
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn link_chat_in(
    conn: &mut sqlx::SqliteConnection,
    chat_id: &str,
    run_id: &str,
) -> Result<(), StoreError> {
    let changed = sqlx::query!(
        "UPDATE chats SET command_run_id = ?2 WHERE id = ?1",
        chat_id,
        run_id,
    )
    .execute(conn)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StoreError::NotFound("chat"));
    }
    Ok(())
}

/// [`Store::command_run_ceiling`]. A webhook's input is untrusted, so its runs are held to the
/// same rule as a webhook prompt's ([`effective_access`]).
pub(crate) async fn run_ceiling_in(
    conn: &mut sqlx::SqliteConnection,
    run_id: ScheduleRunId,
) -> Result<Option<AccessCeiling>, StoreError> {
    let Some(run) = get_run_in(conn, &run_id.to_string()).await? else {
        return Ok(None);
    };
    let schedule = get_schedule_in(conn, &run.schedule_id.to_string()).await?;
    Ok(schedule.map(|schedule| AccessCeiling {
        access: effective_access(
            run.trigger == ScheduleRunTrigger::Webhook,
            &schedule.draft.workspace,
            schedule.draft.agent_access,
        ),
        schedule: Some(schedule.draft.name),
    }))
}

/// The schedule of a command run; `NotFound` for an unknown run or a prompt's.
async fn require_command_run_in(
    conn: &mut sqlx::SqliteConnection,
    run_id: &str,
) -> Result<ScheduleId, StoreError> {
    get_run_in(conn, run_id)
        .await?
        .filter(|run| run.command.is_some())
        .map(|run| run.schedule_id)
        .ok_or(StoreError::NotFound("command run"))
}
