//! The `loops` table (OT plan 01a25266): one plan worked task by task to a pull request. Each try
//! is an attempt, a `plan_runs` row linked by `plan_runs.loop_id`.
//!
//! Decision 4 of the plan lives here, once: [`plan_holder_in`] finds what keeps a plan from a new
//! loop, chain entry or attempt (an active loop, or a chain entry that holds it), and
//! [`ensure_plan_free_in`] refuses with [`LoopRefusal::PlanBusy`] naming it. Every write that could
//! put a plan to work calls it inside its own `BEGIN IMMEDIATE` transaction, so two racing writes
//! cannot both pass; the `loops_one_active_per_plan` index backs it up.
//!
//! Every write asks `ot-domain` whether the move is legal ([`LoopState::check`],
//! [`check_delegation`]), records a [`Change::LoopChanged`] in the same transaction and publishes
//! it after commit.

use ot_api::domain::{
    ChainEntryState, ChainId, ChatAccess, Loop, LoopId, LoopOrigin, LoopOverrides, LoopRefusal,
    LoopSettings, LoopState, PlanHolder, PlanId, PlanRun, RunId, RunStatus, UnixMillis,
    check_delegation,
};
use ot_api::{LoopItem, LoopSettingsPatch};
use sqlx::SqliteConnection;

use crate::events::{Change, EntityChanged, record_change};
use crate::{Store, StoreError};

/// The reason a restart records on a loop or chain entry it found running.
pub const INTERRUPTED_REASON: &str = "interrupted: otd restarted while it ran";

/// A `loops` row as SQLite returns it.
struct LoopRow {
    id: String,
    plan_id: String,
    state: String,
    origin: String,
    parent_loop_id: Option<String>,
    depth: i64,
    access_cap: Option<String>,
    driver: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    auto_start_children: i64,
    failure_reason: Option<String>,
    created_at: i64,
    updated_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
}

pub(crate) fn parse_id<T: std::str::FromStr>(text: Option<String>) -> Result<Option<T>, StoreError>
where
    T::Err: std::fmt::Display,
{
    text.map(|id| id.parse::<T>().map_err(StoreError::corrupt))
        .transpose()
}

impl TryFrom<LoopRow> for Loop {
    type Error = StoreError;

    fn try_from(row: LoopRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            state: row.state.parse().map_err(StoreError::corrupt)?,
            settings: LoopSettings {
                driver: row.driver,
                model: row.model,
                effort: row.effort,
                auto_start_children: row.auto_start_children != 0,
            },
            origin: row.origin.parse().map_err(StoreError::corrupt)?,
            parent_loop_id: parse_id(row.parent_loop_id)?,
            depth: row.depth,
            access_cap: row
                .access_cap
                .map(|cap| cap.parse().map_err(StoreError::corrupt))
                .transpose()?,
            failure_reason: row.failure_reason,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
            started_at: row.started_at.map(UnixMillis),
            finished_at: row.finished_at.map(UnixMillis),
        })
    }
}

pub(crate) async fn loop_in(
    conn: &mut SqliteConnection,
    id: LoopId,
) -> Result<Option<Loop>, StoreError> {
    let id = id.to_string();
    sqlx::query_as!(
        LoopRow,
        "SELECT id, plan_id, state, origin, parent_loop_id, depth, access_cap, driver, model,
                effort, auto_start_children, failure_reason, created_at, updated_at, started_at,
                finished_at
         FROM loops WHERE id = ?1",
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Loop::try_from)
    .transpose()
}

pub(crate) async fn require_loop_in(
    conn: &mut SqliteConnection,
    id: LoopId,
) -> Result<Loop, StoreError> {
    loop_in(conn, id).await?.ok_or(StoreError::NotFound("loop"))
}

/// What keeps `plan_id` from a new loop, chain entry or attempt (decision 4): an active loop
/// ([`LoopState::is_active`]), or a chain entry that holds it ([`ChainEntryState::holds_plan`]).
/// Entries of `ignore_chain` are not counted: a chain does not block its own entry from starting
/// or being retried. An active loop is named before a chain entry.
pub(crate) async fn plan_holder_in(
    conn: &mut SqliteConnection,
    plan_id: PlanId,
    ignore_chain: Option<ChainId>,
) -> Result<Option<PlanHolder>, StoreError> {
    let plan = plan_id.to_string();
    let loops = sqlx::query!(
        "SELECT id, state FROM loops WHERE plan_id = ?1 ORDER BY created_at, id",
        plan,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in loops {
        let state: LoopState = row.state.parse().map_err(StoreError::corrupt)?;
        if state.is_active() {
            return Ok(Some(PlanHolder::Loop {
                loop_id: row.id.parse().map_err(StoreError::corrupt)?,
                state,
            }));
        }
    }
    let ignore = ignore_chain.map(|id| id.to_string());
    let entries = sqlx::query!(
        r#"SELECT e.chain_id, c.name, e.state
           FROM chain_entries e JOIN chains c ON c.id = e.chain_id
           WHERE e.plan_id = ?1 AND (?2 IS NULL OR e.chain_id <> ?2)
           ORDER BY e.created_at, e.chain_id"#,
        plan,
        ignore,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in entries {
        let state: ChainEntryState = row.state.parse().map_err(StoreError::corrupt)?;
        if state.holds_plan() {
            return Ok(Some(PlanHolder::Chain {
                chain_id: row.chain_id.parse().map_err(StoreError::corrupt)?,
                name: row.name,
                state,
            }));
        }
    }
    Ok(None)
}

/// `Ok` when nothing holds `plan_id` ([`plan_holder_in`]), else [`LoopRefusal::PlanBusy`] naming
/// the holder.
pub(crate) async fn ensure_plan_free_in(
    conn: &mut SqliteConnection,
    plan_id: PlanId,
    ignore_chain: Option<ChainId>,
) -> Result<(), StoreError> {
    match plan_holder_in(conn, plan_id, ignore_chain).await? {
        None => Ok(()),
        Some(holder) => Err(LoopRefusal::PlanBusy { plan_id, holder }.into()),
    }
}

/// How many children `parent` has delegated: its loops that no chain of it started, plus its
/// chains (a chain counts as one, whatever its length).
pub(crate) async fn child_count_in(
    conn: &mut SqliteConnection,
    parent: LoopId,
) -> Result<i64, StoreError> {
    let parent = parent.to_string();
    Ok(sqlx::query_scalar!(
        r#"SELECT (SELECT count(*) FROM loops l
                   WHERE l.parent_loop_id = ?1
                     AND NOT EXISTS (SELECT 1 FROM chain_entries e
                                     JOIN chains c ON c.id = e.chain_id
                                     WHERE e.loop_id = l.id AND c.parent_loop_id = ?1))
                + (SELECT count(*) FROM chains WHERE parent_loop_id = ?1) AS "n!: i64""#,
        parent,
    )
    .fetch_one(conn)
    .await?)
}

/// A loop row to insert, already checked.
pub(crate) struct LoopInsert {
    pub id: LoopId,
    pub plan_id: PlanId,
    pub state: LoopState,
    pub origin: LoopOrigin,
    pub parent_loop_id: Option<LoopId>,
    pub depth: i64,
    pub access_cap: Option<ChatAccess>,
    pub settings: LoopSettings,
    pub now: i64,
}

pub(crate) async fn insert_loop_in(
    conn: &mut SqliteConnection,
    row: LoopInsert,
) -> Result<(), StoreError> {
    let id = row.id.to_string();
    let plan_id = row.plan_id.to_string();
    let state = row.state.as_str();
    let origin = row.origin.as_str();
    let parent = row.parent_loop_id.map(|id| id.to_string());
    let auto_start = i64::from(row.settings.auto_start_children);
    let started_at = (row.state == LoopState::Running).then_some(row.now);
    let access_cap = row.access_cap.map(ChatAccess::as_str);
    sqlx::query!(
        "INSERT INTO loops (id, plan_id, state, origin, parent_loop_id, depth, driver, model,
                            effort, auto_start_children, created_at, updated_at, started_at,
                            access_cap)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13)",
        id,
        plan_id,
        state,
        origin,
        parent,
        row.depth,
        row.settings.driver,
        row.settings.model,
        row.settings.effort,
        auto_start,
        row.now,
        started_at,
        access_cap,
    )
    .execute(conn)
    .await
    .map_err(|err| StoreError::or_missing(err, "plan"))?;
    Ok(())
}

/// Link `run_id` to `loop_id` as one of its attempts. The run must be of the loop's plan.
pub(crate) async fn link_attempt_in(
    conn: &mut SqliteConnection,
    loop_id: LoopId,
    plan_id: PlanId,
    run_id: RunId,
) -> Result<(), StoreError> {
    let (loop_text, plan, run) = (loop_id.to_string(), plan_id.to_string(), run_id.to_string());
    let done = sqlx::query!(
        "UPDATE plan_runs SET loop_id = ?1 WHERE id = ?2 AND plan_id = ?3",
        loop_text,
        run,
        plan,
    )
    .execute(conn)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound("run of the loop's plan"));
    }
    Ok(())
}

/// Refuse an attempt created for `loop_id` that is not a run of its plan carrying its id.
pub(crate) fn check_attempt(
    run: &PlanRun,
    loop_id: LoopId,
    plan_id: PlanId,
) -> Result<(), StoreError> {
    if run.plan_id != plan_id || run.loop_id != Some(loop_id) {
        return Err(StoreError::Invalid(format!(
            "run {} is not an attempt of loop {loop_id}, of plan {plan_id}",
            run.id
        )));
    }
    Ok(())
}

/// Move a loop's state, with its timestamps and reason. The caller has checked the move.
pub(crate) async fn set_loop_state_in(
    conn: &mut SqliteConnection,
    id: LoopId,
    state: LoopState,
    reason: Option<&str>,
    now: i64,
) -> Result<(), StoreError> {
    let id = id.to_string();
    let running = state == LoopState::Running;
    let finished = state.is_finished();
    let text = state.as_str();
    sqlx::query!(
        "UPDATE loops
         SET state = ?2, failure_reason = ?3, updated_at = ?4,
             started_at = CASE WHEN ?5 THEN ?4 ELSE started_at END,
             finished_at = CASE WHEN ?6 THEN ?4 ELSE NULL END
         WHERE id = ?1",
        id,
        text,
        reason,
        now,
        running,
        finished,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A loop to create.
#[derive(Clone, Debug)]
pub struct NewLoop {
    pub plan_id: PlanId,
    /// The running loop that delegates it. `Some` makes it an agent's child: it inherits the
    /// parent's settings (unless overridden), sits one deeper, and starts only when the parent
    /// auto-starts children. `None` is a user's loop, which waits for a slot at once.
    pub parent_loop_id: Option<LoopId>,
    pub overrides: LoopOverrides,
    /// The most its attempts' agents may do: a child's parent's access ([`Loop::access_cap`]).
    /// `None` puts no cap on it.
    pub access_cap: Option<ChatAccess>,
}

/// A loop's children: the loops it delegated directly (not those its chains started) and the
/// chains it delegated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopChildren {
    pub loops: Vec<Loop>,
    pub chains: Vec<ChainId>,
}

impl Store {
    /// Record `changes`, commit, and publish.
    pub(crate) async fn commit_changes(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        changes: &[Change],
        now: i64,
    ) -> Result<(), StoreError> {
        let mut recorded: Vec<EntityChanged> = Vec::with_capacity(changes.len());
        for change in changes {
            recorded.push(record_change(&mut tx, *change, UnixMillis(now)).await?);
        }
        tx.commit().await?;
        self.publish_changes(recorded);
        Ok(())
    }

    /// What keeps `plan_id` from a new loop or chain entry, if anything (decision 4).
    pub async fn plan_holder(&self, plan_id: PlanId) -> Result<Option<PlanHolder>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        plan_holder_in(&mut conn, plan_id, None).await
    }

    pub async fn get_loop(&self, id: LoopId) -> Result<Option<Loop>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        loop_in(&mut conn, id).await
    }

    async fn require_loop(&self, id: LoopId) -> Result<Loop, StoreError> {
        self.get_loop(id).await?.ok_or(StoreError::NotFound("loop"))
    }

    /// Create a loop for a plan. Refused while the plan is held (decision 4). A child is checked
    /// against the delegation limits ([`check_delegation`]) and inherits its parent's settings.
    pub async fn create_loop(&self, new: NewLoop) -> Result<Loop, StoreError> {
        let now = UnixMillis::now().0;
        let id = LoopId::new_v7();
        let mut tx = self.begin().await?;
        let (origin, depth, settings, state) = match new.parent_loop_id {
            Some(parent_id) => {
                let parent = require_loop_in(&mut tx, parent_id).await?;
                let children = child_count_in(&mut tx, parent_id).await?;
                let depth = check_delegation(&parent, children)?;
                let state =
                    LoopState::initial(LoopOrigin::Agent, parent.settings.auto_start_children);
                (
                    LoopOrigin::Agent,
                    depth,
                    parent.settings.child(new.overrides),
                    state,
                )
            }
            None => (
                LoopOrigin::User,
                0,
                LoopSettings::default().child(new.overrides),
                LoopState::initial(LoopOrigin::User, true),
            ),
        };
        ensure_plan_free_in(&mut tx, new.plan_id, None).await?;
        insert_loop_in(
            &mut tx,
            LoopInsert {
                id,
                plan_id: new.plan_id,
                state,
                origin,
                parent_loop_id: new.parent_loop_id,
                depth,
                access_cap: new.access_cap,
                settings,
                now,
            },
        )
        .await?;
        self.commit_changes(tx, &[Change::LoopChanged(id)], now)
            .await?;
        self.require_loop(id).await
    }

    /// The active loops (running or waiting for a slot) in slot order: running first, then
    /// waiting ones user-started before agent-delegated, oldest first.
    pub async fn active_loops(&self) -> Result<Vec<Loop>, StoreError> {
        let rows = sqlx::query_as!(
            LoopRow,
            "SELECT id, plan_id, state, origin, parent_loop_id, depth, access_cap, driver, model,
                    effort, auto_start_children, failure_reason, created_at, updated_at, started_at,
                    finished_at
             FROM loops WHERE state IN ('WAITING', 'RUNNING')
             ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut loops = rows
            .into_iter()
            .map(Loop::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        loops.retain(|item| item.state.is_active());
        loops.sort_by_key(|item| {
            (
                item.state != LoopState::Running,
                item.origin.slot_rank(),
                item.created_at,
            )
        });
        Ok(loops)
    }

    /// The loops in `states` as the Loops view lists them, joined with their plan's title and
    /// task counts, their latest attempt and the chain that started them; the most recently
    /// finished (else updated) first, at most `limit` of them (negative: all).
    async fn loop_items(&self, open: bool, limit: i64) -> Result<Vec<LoopItem>, StoreError> {
        let open = i64::from(open);
        let rows = sqlx::query!(
            r#"SELECT l.id, l.plan_id, l.state, l.origin, l.parent_loop_id, l.depth, l.access_cap,
                      l.driver, l.model, l.effort, l.auto_start_children, l.failure_reason,
                      l.created_at, l.updated_at, l.started_at, l.finished_at,
                      p.title,
                      (SELECT count(*) FROM tasks t
                       WHERE t.plan_id = l.plan_id AND t.status = 'COMPLETED') AS "tasks_done!: i64",
                      (SELECT count(*) FROM tasks t WHERE t.plan_id = l.plan_id) AS "tasks_total!: i64",
                      (SELECT count(*) FROM plan_runs r WHERE r.loop_id = l.id) AS "attempts!: i64",
                      (SELECT r.id FROM plan_runs r WHERE r.loop_id = l.id
                       ORDER BY r.created_at DESC, r.id DESC LIMIT 1) AS "run_id?: String",
                      (SELECT r.status FROM plan_runs r WHERE r.loop_id = l.id
                       ORDER BY r.created_at DESC, r.id DESC LIMIT 1) AS "run_status?: String",
                      (SELECT e.chain_id FROM chain_entries e WHERE e.loop_id = l.id
                       ORDER BY e.updated_at DESC LIMIT 1) AS "chain_id?: String"
               FROM loops l
               JOIN plans p ON p.id = l.plan_id
               WHERE (?1 = 1 AND l.state IN ('WAITING', 'RUNNING', 'PAUSED'))
                  OR (?1 = 0 AND l.state IN ('DONE', 'FAILED', 'STOPPED'))
               ORDER BY COALESCE(l.finished_at, l.updated_at) DESC, l.id DESC
               LIMIT ?2"#,
            open,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let looped = Loop::try_from(LoopRow {
                    id: row.id,
                    plan_id: row.plan_id,
                    state: row.state,
                    origin: row.origin,
                    parent_loop_id: row.parent_loop_id,
                    depth: row.depth,
                    access_cap: row.access_cap,
                    driver: row.driver,
                    model: row.model,
                    effort: row.effort,
                    auto_start_children: row.auto_start_children,
                    failure_reason: row.failure_reason,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                    started_at: row.started_at,
                    finished_at: row.finished_at,
                })?;
                let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
                let run_status: Option<RunStatus> = row
                    .run_status
                    .map(|status| status.parse().map_err(StoreError::corrupt))
                    .transpose()?;
                // A loop is `RUNNING` from the moment its attempt is queued, but the attempt only
                // holds a slot once a slot worker claims it: until then it waits (decision 3).
                let mut looped = looped;
                if looped.state == LoopState::Running && run_status == Some(RunStatus::Queued) {
                    looped.state = LoopState::Waiting;
                }
                Ok(LoopItem {
                    looped,
                    title: row.title,
                    tasks_done: count(row.tasks_done),
                    tasks_total: count(row.tasks_total),
                    attempts: count(row.attempts),
                    run_id: parse_id(row.run_id)?,
                    run_status,
                    chain_id: parse_id(row.chain_id)?,
                    repository_id: None,
                })
            })
            .collect()
    }

    /// The loops the Loops view draws: the active ones in slot order (as [`Self::active_loops`]
    /// sorts them), the paused ones oldest first, and the `recent` latest finished ones.
    pub async fn loop_overview(
        &self,
        recent: u32,
    ) -> Result<(Vec<LoopItem>, Vec<LoopItem>, Vec<LoopItem>), StoreError> {
        let mut open = self.loop_items(true, -1).await?;
        self.fill_repositories(&mut open).await;
        let (mut active, mut paused): (Vec<_>, Vec<_>) = open
            .into_iter()
            .partition(|item| item.looped.state.is_active());
        active.sort_by_key(|item| {
            (
                item.looped.state != LoopState::Running,
                item.looped.origin.slot_rank(),
                item.looped.created_at,
            )
        });
        paused.sort_by_key(|item| item.looped.created_at);
        let mut recent = self.loop_items(false, i64::from(recent)).await?;
        self.fill_repositories(&mut recent).await;
        Ok((active, paused, recent))
    }

    /// Name the repository each loop's plan runs in, where it resolves.
    async fn fill_repositories(&self, items: &mut [LoopItem]) {
        for item in items {
            item.repository_id = self
                .resolve_run_target(item.looped.plan_id)
                .await
                .ok()
                .map(|target| target.repository.id);
        }
    }

    /// Every loop of `plan_id`, newest first.
    pub async fn plan_loops(&self, plan_id: PlanId) -> Result<Vec<Loop>, StoreError> {
        let plan = plan_id.to_string();
        sqlx::query_as!(
            LoopRow,
            "SELECT id, plan_id, state, origin, parent_loop_id, depth, access_cap, driver, model,
                    effort, auto_start_children, failure_reason, created_at, updated_at, started_at,
                    finished_at
             FROM loops WHERE plan_id = ?1 ORDER BY created_at DESC, id DESC",
            plan,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Loop::try_from)
        .collect()
    }

    /// The loops and chains `id` delegated, oldest first. A loop a delegated chain started is the
    /// chain's, not listed on its own (the chain is the one child).
    pub async fn loop_children(&self, id: LoopId) -> Result<LoopChildren, StoreError> {
        let parent = id.to_string();
        let loops = sqlx::query_as!(
            LoopRow,
            "SELECT id, plan_id, state, origin, parent_loop_id, depth, access_cap, driver, model,
                    effort, auto_start_children, failure_reason, created_at, updated_at, started_at,
                    finished_at
             FROM loops l
             WHERE l.parent_loop_id = ?1
               AND NOT EXISTS (SELECT 1 FROM chain_entries e
                               JOIN chains c ON c.id = e.chain_id
                               WHERE e.loop_id = l.id AND c.parent_loop_id = ?1)
             ORDER BY created_at, id",
            parent,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Loop::try_from)
        .collect::<Result<Vec<_>, _>>()?;
        let chains = sqlx::query_scalar!(
            "SELECT id FROM chains WHERE parent_loop_id = ?1 ORDER BY created_at, id",
            parent,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|id| id.parse().map_err(StoreError::corrupt))
        .collect::<Result<Vec<_>, _>>()?;
        Ok(LoopChildren { loops, chains })
    }

    /// Move loop `id` to `to`, checked by the domain; a repeat of the state it is in changes
    /// nothing. A move that makes the loop active again asks the plan guard (decision 4) first.
    async fn move_loop(
        &self,
        id: LoopId,
        to: LoopState,
        reason: Option<&str>,
    ) -> Result<Loop, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let current = require_loop_in(&mut tx, id).await?;
        if current.state == to {
            drop(tx);
            return Ok(current);
        }
        current.state.check(id, to)?;
        if to.is_active() && !current.state.is_active() {
            ensure_plan_free_in(&mut tx, current.plan_id, None).await?;
        }
        set_loop_state_in(&mut tx, id, to, reason, now).await?;
        self.commit_changes(tx, &[Change::LoopChanged(id)], now)
            .await?;
        self.require_loop(id).await
    }

    /// Start a loop: a paused one waits for a slot, and a failed or stopped one waits for a slot
    /// for a new attempt (a retry). Refused while something else holds the plan.
    pub async fn start_loop(&self, id: LoopId) -> Result<Loop, StoreError> {
        self.move_loop(id, LoopState::Waiting, None).await
    }

    /// Hold a waiting loop back: it no longer waits for a slot.
    pub async fn pause_loop(&self, id: LoopId) -> Result<Loop, StoreError> {
        self.move_loop(id, LoopState::Paused, None).await
    }

    /// Stop a loop. A running one's attempt is the runner's to cancel.
    pub async fn stop_loop(&self, id: LoopId, reason: Option<&str>) -> Result<Loop, StoreError> {
        self.move_loop(id, LoopState::Stopped, reason).await
    }

    /// A waiting loop got a slot: it runs, with the run `create` inserts as its new attempt. The
    /// run, and the loop's move to `RUNNING`, commit in one transaction, so no reader (the job
    /// runner included) sees the attempt before its loop runs it. `create` must insert a run of
    /// the loop's plan whose `loop_id` is `id` ([`crate::NewRun::loop_id`]).
    pub async fn begin_loop_attempt_with<E, F>(
        &self,
        id: LoopId,
        create: F,
    ) -> Result<(Loop, PlanRun), E>
    where
        E: From<StoreError>,
        F: AsyncFnOnce(&mut SqliteConnection) -> Result<PlanRun, E>,
    {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let current = require_loop_in(&mut tx, id).await?;
        current
            .state
            .check(id, LoopState::Running)
            .map_err(StoreError::from)?;
        set_loop_state_in(&mut tx, id, LoopState::Running, None, now).await?;
        let run = create(&mut *tx).await?;
        check_attempt(&run, id, current.plan_id)?;
        self.commit_changes(tx, &[Change::LoopChanged(id)], now)
            .await?;
        Ok((self.require_loop(id).await?, run))
    }

    /// A waiting loop got a slot: it runs, with `run_id`, a run of its plan created apart, as
    /// its new attempt. [`Self::begin_loop_attempt_with`] creates the run with the loop instead.
    pub async fn begin_loop_attempt(&self, id: LoopId, run_id: RunId) -> Result<Loop, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let current = require_loop_in(&mut tx, id).await?;
        current.state.check(id, LoopState::Running)?;
        link_attempt_in(&mut tx, id, current.plan_id, run_id).await?;
        set_loop_state_in(&mut tx, id, LoopState::Running, None, now).await?;
        self.commit_changes(tx, &[Change::LoopChanged(id)], now)
            .await?;
        self.require_loop(id).await
    }

    /// A running loop's attempt settled: done, failed or stopped, with the reason when it failed
    /// or stopped.
    pub async fn settle_loop(
        &self,
        id: LoopId,
        state: LoopState,
        reason: Option<&str>,
    ) -> Result<Loop, StoreError> {
        if !state.is_finished() {
            return Err(StoreError::Invalid(format!(
                "a loop settles DONE, FAILED or STOPPED, not {state}"
            )));
        }
        self.move_loop(id, state, reason).await
    }

    /// Change a loop's settings. A blank driver, model or effort is refused; clear one with
    /// `null`.
    pub async fn update_loop_settings(
        &self,
        id: LoopId,
        patch: LoopSettingsPatch,
    ) -> Result<Loop, StoreError> {
        let blank = |value: &ot_api::domain::Patch<String>| matches!(value, ot_api::domain::Patch::Set(text) if text.trim().is_empty());
        if blank(&patch.driver) || blank(&patch.model) || blank(&patch.effort) {
            return Err(StoreError::Invalid(
                "a loop's driver, model and effort cannot be blank; clear one with null".to_owned(),
            ));
        }
        let now = UnixMillis::now().0;
        let id_text = id.to_string();
        let auto_start = patch.auto_start_children.map(i64::from);
        let (set_driver, driver) = patch.driver.into_parts();
        let (set_model, model) = patch.model.into_parts();
        let (set_effort, effort) = patch.effort.into_parts();
        let mut tx = self.begin().await?;
        require_loop_in(&mut tx, id).await?;
        sqlx::query!(
            "UPDATE loops
             SET driver = CASE WHEN ?2 THEN ?3 ELSE driver END,
                 model = CASE WHEN ?4 THEN ?5 ELSE model END,
                 effort = CASE WHEN ?6 THEN ?7 ELSE effort END,
                 auto_start_children = coalesce(?8, auto_start_children),
                 updated_at = ?9
             WHERE id = ?1",
            id_text,
            set_driver,
            driver,
            set_model,
            model,
            set_effort,
            effort,
            auto_start,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_changes(tx, &[Change::LoopChanged(id)], now)
            .await?;
        self.require_loop(id).await
    }

    /// Delete a loop that is not active. Its attempts stay (unlinked) and its children are
    /// unlinked, not deleted (decision 9).
    pub async fn delete_loop(&self, id: LoopId) -> Result<(), StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let current = require_loop_in(&mut tx, id).await?;
        if current.state.is_active() {
            return Err(StoreError::Invalid(format!(
                "loop {id} is {}: stop it before deleting it",
                current.state
            )));
        }
        let id_text = id.to_string();
        let children =
            sqlx::query_scalar!("SELECT id FROM loops WHERE parent_loop_id = ?1", id_text)
                .fetch_all(&mut *tx)
                .await?;
        let chains =
            sqlx::query_scalar!("SELECT id FROM chains WHERE parent_loop_id = ?1", id_text)
                .fetch_all(&mut *tx)
                .await?;
        // `ON DELETE SET NULL` unlinks the children; each hears it changed.
        sqlx::query!("DELETE FROM loops WHERE id = ?1", id_text)
            .execute(&mut *tx)
            .await?;
        let mut changes = vec![Change::LoopChanged(id)];
        for child in children {
            changes.push(Change::LoopChanged(
                child.parse().map_err(StoreError::corrupt)?,
            ));
        }
        for chain in chains {
            changes.push(Change::ChainChanged(
                chain.parse().map_err(StoreError::corrupt)?,
            ));
        }
        self.commit_changes(tx, &changes, now).await
    }

    /// Whether the daemon has loop work in hand (decision 6): a loop is active (running or
    /// waiting for a slot) or a chain is `RUNNING`. The Mac is held awake while it does. A loop
    /// whose plan waits at the review gate is not at work (plan 01a263bd), and neither is what may
    /// be waiting behind it: a loop without a slot, or a chain with nothing else running.
    pub async fn loops_working(&self) -> Result<bool, StoreError> {
        let working = sqlx::query_scalar!(
            r#"WITH running AS (
                   SELECT EXISTS (SELECT 1 FROM task_reviews r JOIN tasks t ON t.id = r.task_id
                                  WHERE r.plan_id = l.plan_id AND r.state = 'AWAITING'
                                    AND t.status IN ('IN_PROGRESS', 'PENDING', 'QUEUED')) AS gated
                   FROM loops l WHERE l.state = 'RUNNING')
               SELECT (EXISTS (SELECT 1 FROM running WHERE NOT gated)
                    OR ((EXISTS (SELECT 1 FROM loops WHERE state = 'WAITING')
                         OR EXISTS (SELECT 1 FROM chains WHERE state = 'RUNNING'))
                        AND NOT EXISTS (SELECT 1 FROM running WHERE gated))) AS "working!: bool""#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(working)
    }

    /// The loops no chain entry is driving whose latest attempt the runner must watch: every
    /// `RUNNING` one (its attempt settles it), and every `STOPPED` one whose attempt is still
    /// open (the stop must cancel it). Oldest first, each with its latest attempt.
    pub async fn standalone_attempts(&self) -> Result<Vec<(LoopId, LoopState, RunId)>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT l.id AS "id!", l.state AS "state!", r.id AS "run_id!"
               FROM loops l
               JOIN plan_runs r ON r.id = (SELECT p.id FROM plan_runs p WHERE p.loop_id = l.id
                                           ORDER BY p.created_at DESC, p.id DESC LIMIT 1)
               WHERE (l.state = 'RUNNING'
                      OR (l.state = 'STOPPED' AND r.status IN ('QUEUED', 'IN_PROGRESS')))
                 AND NOT EXISTS (SELECT 1 FROM chain_entries e
                                 WHERE e.loop_id = l.id AND e.state = 'RUNNING')
               ORDER BY l.created_at, l.id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.id.parse().map_err(StoreError::corrupt)?,
                    row.state.parse().map_err(StoreError::corrupt)?,
                    row.run_id.parse().map_err(StoreError::corrupt)?,
                ))
            })
            .collect()
    }

    /// Called once when otd starts: every loop it found running failed with
    /// [`INTERRUPTED_REASON`] (decision 13). Waiting and paused loops are left as they are.
    /// Returns the loops it failed.
    pub async fn mark_loops_interrupted(&self) -> Result<Vec<LoopId>, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let ids = sqlx::query_scalar!(
            r#"UPDATE loops
               SET state = 'FAILED', failure_reason = ?1, finished_at = ?2, updated_at = ?2
               WHERE state = 'RUNNING'
               RETURNING id AS "id!""#,
            INTERRUPTED_REASON,
            now,
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|id| id.parse::<LoopId>().map_err(StoreError::corrupt))
        .collect::<Result<Vec<_>, _>>()?;
        let changes: Vec<Change> = ids.iter().copied().map(Change::LoopChanged).collect();
        self.commit_changes(tx, &changes, now).await?;
        Ok(ids)
    }
}
