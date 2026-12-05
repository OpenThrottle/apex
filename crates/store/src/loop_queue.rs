//! The loop queue: the single `loop_queue` row and its `loop_queue_entries`.
//!
//! Every write runs in one `BEGIN IMMEDIATE` transaction, asks `ot-domain` whether the move is
//! legal ([`LoopQueueState::apply`], [`QueueEntryState::check`]), records a
//! [`Change::LoopQueueChanged`] in the same transaction and publishes it after commit. The user's
//! writes (`add`, `remove`, `reorder`, settings, `start`, `pause`, `stop`) only change persisted
//! state; the runner acts on it through the `loop_queue_*_entry`, `halt`, `drain` and
//! `mark_interrupted` calls.

use ot_api::domain::{
    LoopQueueRefusal, LoopQueueSettings, LoopQueueState, PlanId, QueueCommand, QueueEntry,
    QueueEntryState, RunId, StackSlot, UnixMillis, stack_base,
};
use ot_api::{LoopQueue, LoopQueueItem, LoopQueueSettingsPatch};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

/// The reason a restart records on the entry it found running.
pub const INTERRUPTED_REASON: &str = "interrupted: otd restarted while it ran";

/// The `loop_queue` row as SQLite returns it.
struct QueueRow {
    state: String,
    stack: i64,
    on_failure: String,
    driver: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    stop_requested_at: Option<i64>,
    updated_at: i64,
}

/// A `loop_queue_entries` row joined with its plan and run.
struct ItemRow {
    plan_id: String,
    position: i64,
    state: String,
    run_id: Option<String>,
    branch: Option<String>,
    base_branch: Option<String>,
    base_plan_id: Option<String>,
    pr_number: Option<i64>,
    pr_url: Option<String>,
    failure_reason: Option<String>,
    interrupted_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    title: String,
    category: String,
    plan_status: String,
    tasks_done: i64,
    tasks_total: i64,
    run_status: Option<String>,
}

fn parse_id<T: std::str::FromStr>(text: Option<String>) -> Result<Option<T>, StoreError>
where
    T::Err: std::fmt::Display,
{
    text.map(|id| id.parse::<T>().map_err(StoreError::corrupt))
        .transpose()
}

fn count(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl TryFrom<ItemRow> for LoopQueueItem {
    type Error = StoreError;

    fn try_from(row: ItemRow) -> Result<Self, StoreError> {
        Ok(Self {
            entry: QueueEntry {
                plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                position: row.position,
                state: row.state.parse().map_err(StoreError::corrupt)?,
                run_id: parse_id(row.run_id)?,
                branch: row.branch,
                base_branch: row.base_branch,
                base_plan_id: parse_id(row.base_plan_id)?,
                pr_number: row.pr_number,
                pr_url: row.pr_url,
                failure_reason: row.failure_reason,
                interrupted_at: row.interrupted_at.map(UnixMillis),
                created_at: UnixMillis(row.created_at),
                updated_at: UnixMillis(row.updated_at),
                started_at: row.started_at.map(UnixMillis),
                finished_at: row.finished_at.map(UnixMillis),
            },
            title: row.title,
            category: row.category,
            plan_status: row.plan_status.parse().map_err(StoreError::corrupt)?,
            tasks_done: count(row.tasks_done),
            tasks_total: count(row.tasks_total),
            run_status: row
                .run_status
                .map(|status| status.parse().map_err(StoreError::corrupt))
                .transpose()?,
            // Filled in by `Store::loop_queue`, which resolves run targets.
            repository_id: None,
            stacks_on: None,
        })
    }
}

/// The queue's state and settings, without its entries.
struct QueueHead {
    state: LoopQueueState,
    settings: LoopQueueSettings,
    stop_requested_at: Option<UnixMillis>,
    updated_at: UnixMillis,
}

async fn head_in(conn: &mut SqliteConnection) -> Result<QueueHead, StoreError> {
    let row = sqlx::query_as!(
        QueueRow,
        "SELECT state, stack, on_failure, driver, model, effort, stop_requested_at, updated_at
         FROM loop_queue WHERE id = 1",
    )
    .fetch_one(conn)
    .await?;
    Ok(QueueHead {
        state: row.state.parse().map_err(StoreError::corrupt)?,
        settings: LoopQueueSettings {
            stack: row.stack != 0,
            on_failure: row.on_failure.parse().map_err(StoreError::corrupt)?,
            driver: row.driver,
            model: row.model,
            effort: row.effort,
        },
        stop_requested_at: row.stop_requested_at.map(UnixMillis),
        updated_at: UnixMillis(row.updated_at),
    })
}

async fn items_in(conn: &mut SqliteConnection) -> Result<Vec<LoopQueueItem>, StoreError> {
    sqlx::query_as!(
        ItemRow,
        r#"SELECT e.plan_id, e.position, e.state, e.run_id, e.branch, e.base_branch,
                  e.base_plan_id, e.pr_number, e.pr_url, e.failure_reason, e.interrupted_at,
                  e.created_at, e.updated_at, e.started_at, e.finished_at,
                  p.title, p.category, p.status AS plan_status,
                  (SELECT count(*) FROM tasks t
                   WHERE t.plan_id = e.plan_id AND t.status = 'COMPLETED') AS "tasks_done!: i64",
                  (SELECT count(*) FROM tasks t WHERE t.plan_id = e.plan_id) AS "tasks_total!: i64",
                  r.status AS "run_status?"
           FROM loop_queue_entries e
           JOIN plans p ON p.id = e.plan_id
           LEFT JOIN plan_runs r ON r.id = e.run_id
           ORDER BY e.position, e.created_at, e.plan_id"#,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(LoopQueueItem::try_from)
    .collect()
}

/// One entry's state, or `NotFound`.
async fn entry_state_in(
    conn: &mut SqliteConnection,
    plan_id: PlanId,
) -> Result<QueueEntryState, StoreError> {
    let id = plan_id.to_string();
    sqlx::query_scalar!(
        "SELECT state FROM loop_queue_entries WHERE plan_id = ?1",
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(StoreError::NotFound("loop queue entry"))?
    .parse()
    .map_err(StoreError::corrupt)
}

/// The plan of the running entry, if one runs.
async fn running_in(conn: &mut SqliteConnection) -> Result<Option<PlanId>, StoreError> {
    parse_id(
        sqlx::query_scalar!("SELECT plan_id FROM loop_queue_entries WHERE state = 'RUNNING'")
            .fetch_optional(conn)
            .await?,
    )
}

async fn queued_count_in(conn: &mut SqliteConnection) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM loop_queue_entries WHERE state = 'QUEUED'"#
    )
    .fetch_one(conn)
    .await?)
}

async fn next_position_in(conn: &mut SqliteConnection) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT coalesce(max(position), 0) + 1 AS "n!: i64" FROM loop_queue_entries"#
    )
    .fetch_one(conn)
    .await?)
}

async fn set_state_in(
    conn: &mut SqliteConnection,
    state: LoopQueueState,
    stop_requested_at: Option<i64>,
    now: i64,
) -> Result<(), StoreError> {
    let state = state.as_str();
    sqlx::query!(
        "UPDATE loop_queue SET state = ?1, stop_requested_at = ?2, updated_at = ?3 WHERE id = 1",
        state,
        stop_requested_at,
        now,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Clear `stop_requested_at` once no entry runs any more: the stop has been carried out.
async fn settle_stop_in(conn: &mut SqliteConnection, now: i64) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE loop_queue SET stop_requested_at = NULL, updated_at = ?1
         WHERE id = 1 AND stop_requested_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM loop_queue_entries WHERE state = 'RUNNING')",
        now,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// What the runner records when it starts an entry.
#[derive(Clone, Debug)]
pub struct QueueEntryStart {
    pub run_id: RunId,
    pub branch: Option<String>,
    /// The branch the run starts from.
    pub base_branch: Option<String>,
    /// The plan whose branch that is; `None` for the default branch.
    pub base_plan_id: Option<PlanId>,
}

impl Store {
    /// The queue whole, as `loopQueue.get` answers: entries in queue order with their plan, run,
    /// run target and the plan each stacks on.
    pub async fn loop_queue(&self) -> Result<LoopQueue, StoreError> {
        let (head, mut entries) = {
            let mut conn = self.pool.acquire().await?;
            let head = head_in(&mut conn).await?;
            (head, items_in(&mut conn).await?)
        };
        for item in &mut entries {
            item.repository_id = self
                .resolve_run_target(item.entry.plan_id)
                .await
                .ok()
                .map(|target| target.repository.id);
        }
        let mut slots: Vec<StackSlot> = Vec::with_capacity(entries.len());
        for item in &mut entries {
            item.stacks_on = if item.entry.started_at.is_some() {
                item.entry.base_plan_id
            } else {
                stack_base(head.settings.stack, item.repository_id, &slots)
            };
            slots.push(StackSlot {
                plan_id: item.entry.plan_id,
                state: item.entry.state,
                repository_id: item.repository_id,
            });
        }
        Ok(LoopQueue {
            state: head.state,
            settings: head.settings,
            stop_requested_at: head.stop_requested_at,
            updated_at: head.updated_at,
            entries,
        })
    }

    /// Record the queue change, commit, publish, and read the queue back.
    async fn commit_queue(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        now: i64,
    ) -> Result<LoopQueue, StoreError> {
        let change = record_change(&mut tx, Change::LoopQueueChanged, UnixMillis(now)).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        self.loop_queue().await
    }

    /// Append plans in the order given. A plan already in the queue (in any state) refuses the
    /// whole call, as does a plan named twice or one that does not exist.
    pub async fn loop_queue_add(&self, plan_ids: &[PlanId]) -> Result<LoopQueue, StoreError> {
        if plan_ids.is_empty() {
            return Err(StoreError::Invalid(
                "name at least one plan to queue".to_owned(),
            ));
        }
        for (i, id) in plan_ids.iter().enumerate() {
            if plan_ids[..i].contains(id) {
                return Err(StoreError::Invalid(format!("plan {id} is named twice")));
            }
        }
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let mut position = next_position_in(&mut tx).await?;
        for plan_id in plan_ids {
            match entry_state_in(&mut tx, *plan_id).await {
                Ok(_) => return Err(LoopQueueRefusal::AlreadyQueued { plan_id: *plan_id }.into()),
                Err(StoreError::NotFound(_)) => {}
                Err(err) => return Err(err),
            }
            let id = plan_id.to_string();
            sqlx::query!(
                "INSERT INTO loop_queue_entries (plan_id, position, state, created_at, updated_at)
                 VALUES (?1, ?2, 'QUEUED', ?3, ?3)",
                id,
                position,
                now,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| StoreError::or_missing(err, "plan"))?;
            position += 1;
        }
        self.commit_queue(tx, now).await
    }

    /// Take a queued entry out. Any other state is refused.
    pub async fn loop_queue_remove(&self, plan_id: PlanId) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let state = entry_state_in(&mut tx, plan_id).await?;
        if state != QueueEntryState::Queued {
            return Err(LoopQueueRefusal::NotQueued { plan_id, state }.into());
        }
        let id = plan_id.to_string();
        sqlx::query!("DELETE FROM loop_queue_entries WHERE plan_id = ?1", id)
            .execute(&mut *tx)
            .await?;
        self.commit_queue(tx, now).await
    }

    /// Put the queued entries in the order given, which must name each of them exactly once.
    /// They take the places the queued entries held, in the new order, so running and finished
    /// entries keep theirs.
    pub async fn loop_queue_reorder(&self, plan_ids: &[PlanId]) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        for plan_id in plan_ids {
            let state = entry_state_in(&mut tx, *plan_id).await?;
            if state != QueueEntryState::Queued {
                return Err(LoopQueueRefusal::NotQueued {
                    plan_id: *plan_id,
                    state,
                }
                .into());
            }
        }
        let positions = sqlx::query_scalar!(
            "SELECT position FROM loop_queue_entries WHERE state = 'QUEUED'
             ORDER BY position, created_at, plan_id"
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut named = plan_ids.to_vec();
        named.sort_unstable();
        named.dedup();
        if named.len() != plan_ids.len() || plan_ids.len() != positions.len() {
            return Err(StoreError::Invalid(format!(
                "a reorder must name each of the {} queued plans exactly once",
                positions.len()
            )));
        }
        for (plan_id, position) in plan_ids.iter().zip(positions) {
            let id = plan_id.to_string();
            sqlx::query!(
                "UPDATE loop_queue_entries SET position = ?2, updated_at = ?3 WHERE plan_id = ?1",
                id,
                position,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        self.commit_queue(tx, now).await
    }

    /// Queue a failed or skipped entry again, at the end, clearing its last run's record.
    pub async fn loop_queue_retry(&self, plan_id: PlanId) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        entry_state_in(&mut tx, plan_id)
            .await?
            .check(plan_id, QueueEntryState::Queued)?;
        let position = next_position_in(&mut tx).await?;
        let id = plan_id.to_string();
        sqlx::query!(
            "UPDATE loop_queue_entries
             SET state = 'QUEUED', position = ?2, run_id = NULL, branch = NULL,
                 base_branch = NULL, base_plan_id = NULL, pr_number = NULL, pr_url = NULL,
                 failure_reason = NULL, interrupted_at = NULL, started_at = NULL,
                 finished_at = NULL, updated_at = ?3
             WHERE plan_id = ?1",
            id,
            position,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_queue(tx, now).await
    }

    /// Remove every done, failed and skipped entry.
    pub async fn loop_queue_clear_finished(&self) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!("DELETE FROM loop_queue_entries WHERE state IN ('DONE', 'FAILED', 'SKIPPED')")
            .execute(&mut *tx)
            .await?;
        self.commit_queue(tx, now).await
    }

    /// Change the settings. A blank driver, model or effort is refused; clear one with `null`.
    pub async fn loop_queue_update_settings(
        &self,
        patch: LoopQueueSettingsPatch,
    ) -> Result<LoopQueue, StoreError> {
        let blank = |value: &ot_api::domain::Patch<String>| matches!(value, ot_api::domain::Patch::Set(text) if text.trim().is_empty());
        if blank(&patch.driver) || blank(&patch.model) || blank(&patch.effort) {
            return Err(StoreError::Invalid(
                "the queue's driver, model and effort cannot be blank; clear one with null"
                    .to_owned(),
            ));
        }
        let now = UnixMillis::now().0;
        let stack = patch.stack.map(i64::from);
        let on_failure = patch.on_failure.map(|value| value.as_str());
        let (set_driver, driver) = patch.driver.into_parts();
        let (set_model, model) = patch.model.into_parts();
        let (set_effort, effort) = patch.effort.into_parts();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "UPDATE loop_queue
             SET stack = coalesce(?1, stack),
                 on_failure = coalesce(?2, on_failure),
                 driver = CASE WHEN ?3 THEN ?4 ELSE driver END,
                 model = CASE WHEN ?5 THEN ?6 ELSE model END,
                 effort = CASE WHEN ?7 THEN ?8 ELSE effort END,
                 updated_at = ?9
             WHERE id = 1",
            stack,
            on_failure,
            set_driver,
            driver,
            set_model,
            model,
            set_effort,
            effort,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_queue(tx, now).await
    }

    /// Move the queue's state by `command`, with the rules that need more than the state:
    /// `start` needs a queued entry (or one in hand) and no stop still being carried out; `stop`
    /// records `stop_requested_at` when an entry is running.
    async fn loop_queue_command(&self, command: QueueCommand) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let head = head_in(&mut tx).await?;
        let next = head.state.apply(command)?;
        let running = running_in(&mut tx).await?;
        let mut stop_requested_at = head.stop_requested_at.map(|at| at.0);
        match command {
            QueueCommand::Start => {
                if let (Some(plan_id), Some(_)) = (running, stop_requested_at) {
                    return Err(LoopQueueRefusal::StopPending { plan_id }.into());
                }
                if running.is_none() && queued_count_in(&mut tx).await? == 0 {
                    return Err(LoopQueueRefusal::NothingQueued.into());
                }
                // Any stop has been carried out (none is pending, or no entry runs).
                stop_requested_at = None;
            }
            QueueCommand::Stop => {
                if running.is_some() && stop_requested_at.is_none() {
                    stop_requested_at = Some(now);
                }
            }
            QueueCommand::Pause
            | QueueCommand::Halt
            | QueueCommand::Drain
            | QueueCommand::Interrupt => {}
        }
        if next == head.state && stop_requested_at == head.stop_requested_at.map(|at| at.0) {
            // A repeat: nothing to write, nothing to announce.
            drop(tx);
            return self.loop_queue().await;
        }
        set_state_in(&mut tx, next, stop_requested_at, now).await?;
        self.commit_queue(tx, now).await
    }

    /// Run or resume the queue (the user's `start`).
    pub async fn loop_queue_start(&self) -> Result<LoopQueue, StoreError> {
        self.loop_queue_command(QueueCommand::Start).await
    }

    /// Pause after the entry in hand (the user's `pause`).
    pub async fn loop_queue_pause(&self) -> Result<LoopQueue, StoreError> {
        self.loop_queue_command(QueueCommand::Pause).await
    }

    /// Stop now (the user's `stop`, or the runner's after a failure under `on_failure = STOP`).
    pub async fn loop_queue_stop(&self) -> Result<LoopQueue, StoreError> {
        self.loop_queue_command(QueueCommand::Stop).await
    }

    /// The runner reached a boundary while pausing: `PAUSING` becomes `PAUSED`.
    pub async fn loop_queue_halt(&self) -> Result<LoopQueue, StoreError> {
        self.loop_queue_command(QueueCommand::Halt).await
    }

    /// The runner found nothing left queued: the queue goes `IDLE`.
    pub async fn loop_queue_drain(&self) -> Result<LoopQueue, StoreError> {
        self.loop_queue_command(QueueCommand::Drain).await
    }

    /// The runner starts `plan_id`'s entry: queued to running, with its run, branch and base.
    /// Refused unless the queue is `RUNNING` and no other entry runs.
    pub async fn loop_queue_begin_entry(
        &self,
        plan_id: PlanId,
        start: QueueEntryStart,
    ) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let head = head_in(&mut tx).await?;
        if head.state != LoopQueueState::Running {
            return Err(LoopQueueRefusal::QueueNotRunning { state: head.state }.into());
        }
        entry_state_in(&mut tx, plan_id)
            .await?
            .check(plan_id, QueueEntryState::Running)?;
        if let Some(other) = running_in(&mut tx).await? {
            return Err(LoopQueueRefusal::AnotherRunning { plan_id: other }.into());
        }
        let id = plan_id.to_string();
        let run_id = start.run_id.to_string();
        let base_plan_id = start.base_plan_id.map(|id| id.to_string());
        sqlx::query!(
            "UPDATE loop_queue_entries
             SET state = 'RUNNING', run_id = ?2, branch = ?3, base_branch = ?4,
                 base_plan_id = ?5, failure_reason = NULL, interrupted_at = NULL,
                 started_at = ?6, finished_at = NULL, updated_at = ?6
             WHERE plan_id = ?1",
            id,
            run_id,
            start.branch,
            start.base_branch,
            base_plan_id,
            now,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "run"))?;
        self.commit_queue(tx, now).await
    }

    /// Record the branch and draft pull request the runner made for a running or finished entry.
    /// A field left `None` keeps its value.
    pub async fn loop_queue_set_entry_pr(
        &self,
        plan_id: PlanId,
        branch: Option<&str>,
        pr_number: Option<i64>,
        pr_url: Option<&str>,
    ) -> Result<LoopQueue, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        if entry_state_in(&mut tx, plan_id).await? == QueueEntryState::Queued {
            return Err(StoreError::Invalid(format!(
                "plan {plan_id} has not started in the loop queue: it has no pull request yet"
            )));
        }
        let id = plan_id.to_string();
        sqlx::query!(
            "UPDATE loop_queue_entries
             SET branch = coalesce(?2, branch), pr_number = coalesce(?3, pr_number),
                 pr_url = coalesce(?4, pr_url), updated_at = ?5
             WHERE plan_id = ?1",
            id,
            branch,
            pr_number,
            pr_url,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_queue(tx, now).await
    }

    /// The runner finishes an entry: running to done, failed or skipped, or queued to skipped,
    /// with the reason when it failed or was skipped. A stop waiting on this entry is cleared.
    pub async fn loop_queue_finish_entry(
        &self,
        plan_id: PlanId,
        state: QueueEntryState,
        reason: Option<&str>,
    ) -> Result<LoopQueue, StoreError> {
        if !state.is_finished() {
            return Err(StoreError::Invalid(format!(
                "an entry finishes DONE, FAILED or SKIPPED, not {state}"
            )));
        }
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        entry_state_in(&mut tx, plan_id)
            .await?
            .check(plan_id, state)?;
        let id = plan_id.to_string();
        let state_text = state.as_str();
        sqlx::query!(
            "UPDATE loop_queue_entries
             SET state = ?2, failure_reason = ?3, finished_at = ?4, updated_at = ?4
             WHERE plan_id = ?1",
            id,
            state_text,
            reason,
            now,
        )
        .execute(&mut *tx)
        .await?;
        settle_stop_in(&mut tx, now).await?;
        self.commit_queue(tx, now).await
    }

    /// Called once when otd starts: if the queue was mid-loop, the entry it was running is marked
    /// failed and interrupted ([`INTERRUPTED_REASON`]), any pending stop is cleared, and a
    /// `RUNNING` or `PAUSING` queue becomes `PAUSED`, so nothing resumes until the user starts it.
    /// Returns the plan whose entry was interrupted (if any) and the queue; a queue that was not
    /// mid-loop is left alone and nothing is announced.
    pub async fn loop_queue_mark_interrupted(
        &self,
    ) -> Result<(Option<PlanId>, LoopQueue), StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let head = head_in(&mut tx).await?;
        let next = head.state.apply(QueueCommand::Interrupt)?;
        let running = running_in(&mut tx).await?;
        if next == head.state && running.is_none() && head.stop_requested_at.is_none() {
            drop(tx);
            return Ok((None, self.loop_queue().await?));
        }
        if let Some(plan_id) = running {
            QueueEntryState::Running.check(plan_id, QueueEntryState::Failed)?;
            let id = plan_id.to_string();
            sqlx::query!(
                "UPDATE loop_queue_entries
                 SET state = 'FAILED', failure_reason = ?2, interrupted_at = ?3,
                     finished_at = ?3, updated_at = ?3
                 WHERE plan_id = ?1",
                id,
                INTERRUPTED_REASON,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        set_state_in(&mut tx, next, None, now).await?;
        Ok((running, self.commit_queue(tx, now).await?))
    }
}
