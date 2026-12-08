//! The `chains` and `chain_entries` tables (OT plan 01a25266): any number of ordered groups of
//! loops, each worked one entry at a time and optionally stacked within itself.
//!
//! Every write runs in one `BEGIN IMMEDIATE` transaction, asks `ot-domain` whether the move is
//! legal ([`ChainState::apply`], [`ChainEntryState::check`]), checks the plan guard of decision 4
//! where a plan is put to work ([`crate::loops`]), records a [`Change::ChainChanged`] (and a
//! [`Change::LoopChanged`] for a loop it moves) in the same transaction and publishes after commit.
//! The user's writes (create, add, remove, reorder, retry, clear finished, settings, start, pause,
//! stop) only change persisted state; the runner acts on it through `begin_chain_entry`,
//! `finish_chain_entry`, `halt_chain`, `drain_chain` and `mark_chain_interrupted`.

use ot_api::domain::{
    Chain, ChainCommand, ChainEntry, ChainEntryState, ChainId, ChainRefusal, ChainSettings,
    ChainState, ChatAccess, LoopId, LoopOrigin, LoopSettings, LoopState, PlanId, PlanRun, RunId,
    StackSlot, UnixMillis, check_delegation, stack_base,
};
use ot_api::{ChainDetail, ChainItem, ChainSettingsPatch};
use sqlx::SqliteConnection;

use crate::events::Change;
use crate::loops::{
    INTERRUPTED_REASON, LoopInsert, child_count_in, ensure_plan_free_in, insert_loop_in,
    link_attempt_in, loop_in, parse_id, require_loop_in, set_loop_state_in,
};
use crate::{Store, StoreError};

/// A `chains` row as SQLite returns it.
struct ChainRow {
    id: String,
    name: String,
    state: String,
    stack: i64,
    on_failure: String,
    driver: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    origin: String,
    parent_loop_id: Option<String>,
    access_cap: Option<String>,
    stop_requested_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<ChainRow> for Chain {
    type Error = StoreError;

    fn try_from(row: ChainRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            state: row.state.parse().map_err(StoreError::corrupt)?,
            settings: ChainSettings {
                stack: row.stack != 0,
                on_failure: row.on_failure.parse().map_err(StoreError::corrupt)?,
                driver: row.driver,
                model: row.model,
                effort: row.effort,
            },
            origin: row.origin.parse().map_err(StoreError::corrupt)?,
            parent_loop_id: parse_id(row.parent_loop_id)?,
            access_cap: row
                .access_cap
                .map(|cap| cap.parse().map_err(StoreError::corrupt))
                .transpose()?,
            stop_requested_at: row.stop_requested_at.map(UnixMillis),
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// A `chain_entries` row joined with its plan and run.
struct ItemRow {
    chain_id: String,
    plan_id: String,
    position: i64,
    state: String,
    loop_id: Option<String>,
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

fn count(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl TryFrom<ItemRow> for ChainItem {
    type Error = StoreError;

    fn try_from(row: ItemRow) -> Result<Self, StoreError> {
        Ok(Self {
            entry: ChainEntry {
                chain_id: row.chain_id.parse().map_err(StoreError::corrupt)?,
                plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                position: row.position,
                state: row.state.parse().map_err(StoreError::corrupt)?,
                loop_id: parse_id(row.loop_id)?,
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
            // Filled in by `Store::chain`, which resolves run targets.
            repository_id: None,
            stacks_on: None,
        })
    }
}

async fn chain_in(conn: &mut SqliteConnection, id: ChainId) -> Result<Option<Chain>, StoreError> {
    let id = id.to_string();
    sqlx::query_as!(
        ChainRow,
        "SELECT id, name, state, stack, on_failure, driver, model, effort, origin,
                parent_loop_id, access_cap, stop_requested_at, created_at, updated_at
         FROM chains WHERE id = ?1",
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Chain::try_from)
    .transpose()
}

async fn require_chain_in(conn: &mut SqliteConnection, id: ChainId) -> Result<Chain, StoreError> {
    chain_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("chain"))
}

async fn items_in(conn: &mut SqliteConnection, id: ChainId) -> Result<Vec<ChainItem>, StoreError> {
    let id = id.to_string();
    sqlx::query_as!(
        ItemRow,
        r#"SELECT e.chain_id, e.plan_id, e.position, e.state, e.loop_id, e.run_id, e.branch,
                  e.base_branch, e.base_plan_id, e.pr_number, e.pr_url, e.failure_reason,
                  e.interrupted_at, e.created_at, e.updated_at, e.started_at, e.finished_at,
                  p.title, p.category, p.status AS plan_status,
                  (SELECT count(*) FROM tasks t
                   WHERE t.plan_id = e.plan_id AND t.status = 'COMPLETED') AS "tasks_done!: i64",
                  (SELECT count(*) FROM tasks t WHERE t.plan_id = e.plan_id) AS "tasks_total!: i64",
                  r.status AS "run_status?"
           FROM chain_entries e
           JOIN plans p ON p.id = e.plan_id
           LEFT JOIN plan_runs r ON r.id = e.run_id
           WHERE e.chain_id = ?1
           ORDER BY e.position, e.created_at, e.plan_id"#,
        id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ChainItem::try_from)
    .collect()
}

/// One entry's state, or `NotFound`.
async fn entry_state_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
    plan_id: PlanId,
) -> Result<ChainEntryState, StoreError> {
    let (chain, plan) = (chain_id.to_string(), plan_id.to_string());
    sqlx::query_scalar!(
        "SELECT state FROM chain_entries WHERE chain_id = ?1 AND plan_id = ?2",
        chain,
        plan,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(StoreError::NotFound("chain entry"))?
    .parse()
    .map_err(StoreError::corrupt)
}

/// The plan of the chain's running entry, if one runs.
async fn running_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
) -> Result<Option<PlanId>, StoreError> {
    let chain = chain_id.to_string();
    parse_id(
        sqlx::query_scalar!(
            "SELECT plan_id FROM chain_entries WHERE chain_id = ?1 AND state = 'RUNNING'",
            chain,
        )
        .fetch_optional(conn)
        .await?,
    )
}

async fn queued_count_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
) -> Result<i64, StoreError> {
    let chain = chain_id.to_string();
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM chain_entries
           WHERE chain_id = ?1 AND state = 'QUEUED'"#,
        chain,
    )
    .fetch_one(conn)
    .await?)
}

async fn next_position_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
) -> Result<i64, StoreError> {
    let chain = chain_id.to_string();
    Ok(sqlx::query_scalar!(
        r#"SELECT coalesce(max(position), 0) + 1 AS "n!: i64" FROM chain_entries
           WHERE chain_id = ?1"#,
        chain,
    )
    .fetch_one(conn)
    .await?)
}

async fn set_state_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
    state: ChainState,
    stop_requested_at: Option<i64>,
    now: i64,
) -> Result<(), StoreError> {
    let (chain, state) = (chain_id.to_string(), state.as_str());
    sqlx::query!(
        "UPDATE chains SET state = ?2, stop_requested_at = ?3, updated_at = ?4 WHERE id = ?1",
        chain,
        state,
        stop_requested_at,
        now,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Clear `stop_requested_at` once no entry of the chain runs any more: the stop has been carried
/// out.
async fn settle_stop_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
    now: i64,
) -> Result<(), StoreError> {
    let chain = chain_id.to_string();
    sqlx::query!(
        "UPDATE chains SET stop_requested_at = NULL, updated_at = ?2
         WHERE id = ?1 AND stop_requested_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM chain_entries
                           WHERE chain_entries.chain_id = chains.id AND state = 'RUNNING')",
        chain,
        now,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A `FAILED` run was recovered by hand ([`Store::settle_run_reporting`]): the chain entry that
/// ran it, if it is `FAILED`, becomes `DONE` with the run's pull request, and the run's loop, if
/// it is `FAILED` and this was its latest attempt, becomes `DONE`. Both moves step outside the
/// state machines on purpose (`DONE` is otherwise reached only from `RUNNING`): the work did
/// ship. Returns the changes to announce.
pub(crate) async fn recover_attempt_in(
    conn: &mut SqliteConnection,
    run: &PlanRun,
    now: i64,
) -> Result<Vec<Change>, StoreError> {
    let run_id = run.id.to_string();
    let chains: Vec<ChainId> = sqlx::query_scalar!(
        "UPDATE chain_entries
         SET state = 'DONE', pr_number = ?2, pr_url = coalesce(?3, pr_url),
             failure_reason = NULL, finished_at = coalesce(finished_at, ?4), updated_at = ?4
         WHERE run_id = ?1 AND state = 'FAILED'
         RETURNING chain_id",
        run_id,
        run.pr_number,
        run.pr_url,
        now,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|id| id.parse().map_err(StoreError::corrupt))
    .collect::<Result<_, _>>()?;
    let mut changes: Vec<Change> = chains.into_iter().map(Change::ChainChanged).collect();
    let latest_of: Option<LoopId> = parse_id(
        sqlx::query_scalar!(
            r#"SELECT r.loop_id AS "loop_id!" FROM plan_runs r
               WHERE r.id = ?1 AND r.loop_id IS NOT NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM plan_runs n
                      WHERE n.loop_id = r.loop_id
                        AND (n.created_at > r.created_at
                             OR (n.created_at = r.created_at AND n.id > r.id)))"#,
            run_id,
        )
        .fetch_optional(&mut *conn)
        .await?,
    )?;
    if let Some(loop_id) = latest_of
        && let Some(item) = loop_in(conn, loop_id).await?
        && item.state == LoopState::Failed
    {
        set_loop_state_in(conn, loop_id, LoopState::Done, None, now).await?;
        changes.push(Change::LoopChanged(loop_id));
    }
    Ok(changes)
}

/// The runner retargeted run `run_id` onto the default branch: the chain entry that runs it, if
/// any, records `base_branch` (its `base_plan_id` is kept for the lineage). Returns the changes
/// to announce.
pub(crate) async fn retarget_entry_in(
    conn: &mut SqliteConnection,
    run_id: RunId,
    base_branch: &str,
    now: i64,
) -> Result<Vec<Change>, StoreError> {
    let run_id = run_id.to_string();
    sqlx::query_scalar!(
        "UPDATE chain_entries SET base_branch = ?2, updated_at = ?3 WHERE run_id = ?1
         RETURNING chain_id",
        run_id,
        base_branch,
        now,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|id| {
        id.parse()
            .map(Change::ChainChanged)
            .map_err(StoreError::corrupt)
    })
    .collect()
}

/// Append `plan_ids` to the chain in the order given, each checked against the chain (a plan is
/// in a chain at most once) and then the plan guard (decision 4).
async fn append_in(
    conn: &mut SqliteConnection,
    chain_id: ChainId,
    plan_ids: &[PlanId],
    now: i64,
) -> Result<(), StoreError> {
    for (i, id) in plan_ids.iter().enumerate() {
        if plan_ids[..i].contains(id) {
            return Err(StoreError::Invalid(format!("plan {id} is named twice")));
        }
    }
    let chain = chain_id.to_string();
    let mut position = next_position_in(conn, chain_id).await?;
    for plan_id in plan_ids {
        match entry_state_in(conn, chain_id, *plan_id).await {
            Ok(_) => {
                return Err(ChainRefusal::AlreadyInChain {
                    chain_id,
                    plan_id: *plan_id,
                }
                .into());
            }
            Err(StoreError::NotFound(_)) => {}
            Err(err) => return Err(err),
        }
        ensure_plan_free_in(conn, *plan_id, None).await?;
        let plan = plan_id.to_string();
        sqlx::query!(
            "INSERT INTO chain_entries (chain_id, plan_id, position, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'QUEUED', ?4, ?4)",
            chain,
            plan,
            position,
            now,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "plan"))?;
        position += 1;
    }
    Ok(())
}

fn blank(value: &ot_api::domain::Patch<String>) -> bool {
    matches!(value, ot_api::domain::Patch::Set(text) if text.trim().is_empty())
}

/// A chain to create.
#[derive(Clone, Debug, Default)]
pub struct NewChain {
    pub name: String,
    pub settings: ChainSettings,
    /// Its entries, in order.
    pub plan_ids: Vec<PlanId>,
    /// The running loop that delegates it: the chain is one child of it, checked against the
    /// delegation limits, and runs at once only when the parent auto-starts children (else it
    /// lands `PAUSED`). `None` is a user's chain.
    pub parent_loop_id: Option<LoopId>,
    /// The most its loops' agents may do (a delegated chain's parent's access); `None`, no cap.
    pub access_cap: Option<ChatAccess>,
    /// For a user's chain: start it at once (it needs an entry). Ignored for a delegated chain.
    pub start: bool,
}

/// What the runner records when it starts a chain entry.
#[derive(Clone, Debug)]
pub struct ChainEntryStart {
    /// The id of the loop the entry starts, chosen by the runner so its attempt knows it from the
    /// moment it is queued.
    pub loop_id: LoopId,
    /// The entry's first attempt, a run of its plan.
    pub run_id: RunId,
    pub branch: Option<String>,
    /// The branch the run starts from.
    pub base_branch: Option<String>,
    /// The plan whose branch that is, in the same chain; `None` for the default branch.
    pub base_plan_id: Option<PlanId>,
}

impl Store {
    /// A chain whole: its entries in order with their plan, run, run target and the plan each
    /// stacks on (within this chain only).
    pub async fn chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        let (chain, mut entries) = {
            let mut conn = self.pool.acquire().await?;
            let chain = require_chain_in(&mut conn, id).await?;
            (chain, items_in(&mut conn, id).await?)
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
                stack_base(chain.settings.stack, item.repository_id, &slots)
            };
            slots.push(StackSlot {
                plan_id: item.entry.plan_id,
                state: item.entry.state,
                repository_id: item.repository_id,
            });
        }
        Ok(ChainDetail { chain, entries })
    }

    /// Every chain, oldest first.
    pub async fn list_chains(&self) -> Result<Vec<ChainDetail>, StoreError> {
        let ids = sqlx::query_scalar!("SELECT id FROM chains ORDER BY created_at, id")
            .fetch_all(&self.pool)
            .await?;
        let mut chains = Vec::with_capacity(ids.len());
        for id in ids {
            chains.push(self.chain(id.parse().map_err(StoreError::corrupt)?).await?);
        }
        Ok(chains)
    }

    /// The oldest chain called `name`, if any.
    pub async fn chain_named(&self, name: &str) -> Result<Option<ChainId>, StoreError> {
        parse_id(
            sqlx::query_scalar!(
                "SELECT id FROM chains WHERE name = ?1 ORDER BY created_at, id LIMIT 1",
                name,
            )
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// The chains the runner has work in, oldest first: those `RUNNING` or `PAUSING`, and any
    /// other with an entry still running (a stopped chain whose entry's loop is being cancelled).
    /// Startup recovery asks the same question: these are the chains a restart can interrupt.
    pub async fn chains_in_hand(&self) -> Result<Vec<ChainId>, StoreError> {
        sqlx::query_scalar!(
            "SELECT c.id FROM chains c
             WHERE c.state IN ('RUNNING', 'PAUSING')
                OR EXISTS (SELECT 1 FROM chain_entries e
                           WHERE e.chain_id = c.id AND e.state = 'RUNNING')
             ORDER BY c.created_at, c.id",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|id| id.parse().map_err(StoreError::corrupt))
        .collect()
    }

    /// Record the chain's change (and any loops'), commit, publish, and read the chain back.
    async fn commit_chain(
        &self,
        tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        id: ChainId,
        loops: &[LoopId],
        now: i64,
    ) -> Result<ChainDetail, StoreError> {
        let mut changes = vec![Change::ChainChanged(id)];
        changes.extend(loops.iter().copied().map(Change::LoopChanged));
        self.commit_changes(tx, &changes, now).await?;
        self.chain(id).await
    }

    /// Create a chain with its entries. Each plan is checked against the plan guard (decision 4);
    /// a delegated chain against the delegation limits, counting as one child.
    pub async fn create_chain(&self, new: NewChain) -> Result<ChainDetail, StoreError> {
        let name = new.name.trim();
        if name.is_empty() {
            return Err(StoreError::Invalid("a chain needs a name".to_owned()));
        }
        if blank_setting(new.settings.driver.as_deref())
            || blank_setting(new.settings.model.as_deref())
            || blank_setting(new.settings.effort.as_deref())
        {
            return Err(StoreError::Invalid(
                "a chain's driver, model and effort cannot be blank; leave one unset".to_owned(),
            ));
        }
        let now = UnixMillis::now().0;
        let id = ChainId::new_v7();
        let mut tx = self.begin().await?;
        let (origin, state) = match new.parent_loop_id {
            Some(parent_id) => {
                let parent = require_loop_in(&mut tx, parent_id).await?;
                let children = child_count_in(&mut tx, parent_id).await?;
                check_delegation(&parent, children)?;
                let state = if parent.settings.auto_start_children {
                    ChainState::Running
                } else {
                    ChainState::Paused
                };
                (LoopOrigin::Agent, state)
            }
            None if new.start => (LoopOrigin::User, ChainState::Running),
            None => (LoopOrigin::User, ChainState::Idle),
        };
        if state == ChainState::Running && new.plan_ids.is_empty() {
            return Err(ChainRefusal::NothingQueued { chain_id: id }.into());
        }
        let (id_text, state_text, origin_text) = (id.to_string(), state.as_str(), origin.as_str());
        let stack = i64::from(new.settings.stack);
        let on_failure = new.settings.on_failure.as_str();
        let parent = new.parent_loop_id.map(|id| id.to_string());
        let access_cap = new.access_cap.map(ChatAccess::as_str);
        sqlx::query!(
            "INSERT INTO chains (id, name, state, stack, on_failure, driver, model, effort,
                                 origin, parent_loop_id, created_at, updated_at, access_cap)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)",
            id_text,
            name,
            state_text,
            stack,
            on_failure,
            new.settings.driver,
            new.settings.model,
            new.settings.effort,
            origin_text,
            parent,
            now,
            access_cap,
        )
        .execute(&mut *tx)
        .await?;
        append_in(&mut tx, id, &new.plan_ids, now).await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Delete a chain that has no entry running. Its loops stay.
    pub async fn delete_chain(&self, id: ChainId) -> Result<(), StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        require_chain_in(&mut tx, id).await?;
        if let Some(plan_id) = running_in(&mut tx, id).await? {
            return Err(ChainRefusal::AnotherRunning {
                chain_id: id,
                plan_id,
            }
            .into());
        }
        let id_text = id.to_string();
        sqlx::query!("DELETE FROM chains WHERE id = ?1", id_text)
            .execute(&mut *tx)
            .await?;
        self.commit_changes(tx, &[Change::ChainChanged(id)], now)
            .await
    }

    /// Append plans in the order given. A plan already in the chain (in any state), a plan held
    /// elsewhere (decision 4), a plan named twice or one that does not exist refuses the whole
    /// call.
    pub async fn chain_add(
        &self,
        id: ChainId,
        plan_ids: &[PlanId],
    ) -> Result<ChainDetail, StoreError> {
        if plan_ids.is_empty() {
            return Err(StoreError::Invalid(
                "name at least one plan to add".to_owned(),
            ));
        }
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        require_chain_in(&mut tx, id).await?;
        append_in(&mut tx, id, plan_ids, now).await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Take a queued entry out. Any other state is refused.
    pub async fn chain_remove(
        &self,
        id: ChainId,
        plan_id: PlanId,
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let state = entry_state_in(&mut tx, id, plan_id).await?;
        if state != ChainEntryState::Queued {
            return Err(ChainRefusal::NotQueued {
                chain_id: id,
                plan_id,
                state,
            }
            .into());
        }
        let (chain, plan) = (id.to_string(), plan_id.to_string());
        sqlx::query!(
            "DELETE FROM chain_entries WHERE chain_id = ?1 AND plan_id = ?2",
            chain,
            plan,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Put the queued entries in the order given, which must name each of them exactly once.
    /// They take the places the queued entries held, in the new order, so running and finished
    /// entries keep theirs.
    pub async fn chain_reorder(
        &self,
        id: ChainId,
        plan_ids: &[PlanId],
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        require_chain_in(&mut tx, id).await?;
        for plan_id in plan_ids {
            let state = entry_state_in(&mut tx, id, *plan_id).await?;
            if state != ChainEntryState::Queued {
                return Err(ChainRefusal::NotQueued {
                    chain_id: id,
                    plan_id: *plan_id,
                    state,
                }
                .into());
            }
        }
        let chain = id.to_string();
        let positions = sqlx::query_scalar!(
            "SELECT position FROM chain_entries WHERE chain_id = ?1 AND state = 'QUEUED'
             ORDER BY position, created_at, plan_id",
            chain,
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
            let plan = plan_id.to_string();
            sqlx::query!(
                "UPDATE chain_entries SET position = ?3, updated_at = ?4
                 WHERE chain_id = ?1 AND plan_id = ?2",
                chain,
                plan,
                position,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        self.commit_chain(tx, id, &[], now).await
    }

    /// Queue a failed or skipped entry again, at the end, clearing its last run's record. A
    /// skipped entry released its plan, so the plan guard (decision 4) is asked again.
    pub async fn chain_retry(
        &self,
        id: ChainId,
        plan_id: PlanId,
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        entry_state_in(&mut tx, id, plan_id)
            .await?
            .check(id, plan_id, ChainEntryState::Queued)?;
        ensure_plan_free_in(&mut tx, plan_id, Some(id)).await?;
        let position = next_position_in(&mut tx, id).await?;
        let (chain, plan) = (id.to_string(), plan_id.to_string());
        sqlx::query!(
            "UPDATE chain_entries
             SET state = 'QUEUED', position = ?3, loop_id = NULL, run_id = NULL, branch = NULL,
                 base_branch = NULL, base_plan_id = NULL, pr_number = NULL, pr_url = NULL,
                 failure_reason = NULL, interrupted_at = NULL, started_at = NULL,
                 finished_at = NULL, updated_at = ?4
             WHERE chain_id = ?1 AND plan_id = ?2",
            chain,
            plan,
            position,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Remove every done, failed and skipped entry.
    pub async fn chain_clear_finished(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        require_chain_in(&mut tx, id).await?;
        let chain = id.to_string();
        sqlx::query!(
            "DELETE FROM chain_entries
             WHERE chain_id = ?1 AND state IN ('DONE', 'FAILED', 'SKIPPED')",
            chain,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Change a chain's name or settings. A blank name, driver, model or effort is refused; clear
    /// a driver, model or effort with `null`.
    pub async fn update_chain_settings(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> Result<ChainDetail, StoreError> {
        if blank(&patch.driver) || blank(&patch.model) || blank(&patch.effort) {
            return Err(StoreError::Invalid(
                "a chain's driver, model and effort cannot be blank; clear one with null"
                    .to_owned(),
            ));
        }
        let name = patch.name.as_deref().map(str::trim);
        if name.is_some_and(str::is_empty) {
            return Err(StoreError::Invalid("a chain needs a name".to_owned()));
        }
        let now = UnixMillis::now().0;
        let chain = id.to_string();
        let stack = patch.stack.map(i64::from);
        let on_failure = patch.on_failure.map(|value| value.as_str());
        let (set_driver, driver) = patch.driver.into_parts();
        let (set_model, model) = patch.model.into_parts();
        let (set_effort, effort) = patch.effort.into_parts();
        let mut tx = self.begin().await?;
        require_chain_in(&mut tx, id).await?;
        sqlx::query!(
            "UPDATE chains
             SET name = coalesce(?2, name),
                 stack = coalesce(?3, stack),
                 on_failure = coalesce(?4, on_failure),
                 driver = CASE WHEN ?5 THEN ?6 ELSE driver END,
                 model = CASE WHEN ?7 THEN ?8 ELSE model END,
                 effort = CASE WHEN ?9 THEN ?10 ELSE effort END,
                 updated_at = ?11
             WHERE id = ?1",
            chain,
            name,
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
        self.commit_chain(tx, id, &[], now).await
    }

    /// Move the chain's state by `command`, with the rules that need more than the state:
    /// `start` needs a queued entry (or one in hand) and no stop still being carried out; `stop`
    /// records `stop_requested_at` when an entry is running.
    async fn chain_command(
        &self,
        id: ChainId,
        command: ChainCommand,
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let chain = require_chain_in(&mut tx, id).await?;
        let next = chain.state.apply(id, command)?;
        let running = running_in(&mut tx, id).await?;
        let mut stop_requested_at = chain.stop_requested_at.map(|at| at.0);
        match command {
            ChainCommand::Start => {
                if let (Some(plan_id), Some(_)) = (running, stop_requested_at) {
                    return Err(ChainRefusal::StopPending {
                        chain_id: id,
                        plan_id,
                    }
                    .into());
                }
                if running.is_none() && queued_count_in(&mut tx, id).await? == 0 {
                    return Err(ChainRefusal::NothingQueued { chain_id: id }.into());
                }
                // Any stop has been carried out (none is pending, or no entry runs).
                stop_requested_at = None;
            }
            ChainCommand::Stop => {
                if running.is_some() && stop_requested_at.is_none() {
                    stop_requested_at = Some(now);
                }
            }
            ChainCommand::Pause
            | ChainCommand::Halt
            | ChainCommand::Drain
            | ChainCommand::Interrupt => {}
        }
        if next == chain.state && stop_requested_at == chain.stop_requested_at.map(|at| at.0) {
            // A repeat: nothing to write, nothing to announce.
            drop(tx);
            return self.chain(id).await;
        }
        set_state_in(&mut tx, id, next, stop_requested_at, now).await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// Run or resume the chain (the user's `start`).
    pub async fn start_chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        self.chain_command(id, ChainCommand::Start).await
    }

    /// Pause after the entry in hand (the user's `pause`).
    pub async fn pause_chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        self.chain_command(id, ChainCommand::Pause).await
    }

    /// Stop now (the user's `stop`, or the runner's after a failure under `on_failure = STOP`).
    pub async fn stop_chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        self.chain_command(id, ChainCommand::Stop).await
    }

    /// The runner reached a boundary while pausing: `PAUSING` becomes `PAUSED`.
    pub async fn halt_chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        self.chain_command(id, ChainCommand::Halt).await
    }

    /// The runner found nothing left queued: the chain goes `IDLE`.
    pub async fn drain_chain(&self, id: ChainId) -> Result<ChainDetail, StoreError> {
        self.chain_command(id, ChainCommand::Drain).await
    }

    /// The runner starts `plan_id`'s entry: queued to running, with its run, branch and base, and
    /// a new running loop for it holding the run as its first attempt. The loop takes the chain's
    /// driver, model and effort, its origin and parent. Refused unless the chain is `RUNNING`, no
    /// other entry of it runs, and nothing outside the chain holds the plan (decision 4).
    pub async fn begin_chain_entry(
        &self,
        id: ChainId,
        plan_id: PlanId,
        start: ChainEntryStart,
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let chain = require_chain_in(&mut tx, id).await?;
        if chain.state != ChainState::Running {
            return Err(ChainRefusal::ChainNotRunning {
                chain_id: id,
                state: chain.state,
            }
            .into());
        }
        entry_state_in(&mut tx, id, plan_id)
            .await?
            .check(id, plan_id, ChainEntryState::Running)?;
        if let Some(other) = running_in(&mut tx, id).await? {
            return Err(ChainRefusal::AnotherRunning {
                chain_id: id,
                plan_id: other,
            }
            .into());
        }
        ensure_plan_free_in(&mut tx, plan_id, Some(id)).await?;
        let parent = match chain.parent_loop_id {
            Some(parent_id) => loop_in(&mut tx, parent_id).await?,
            None => None,
        };
        let loop_id = start.loop_id;
        insert_loop_in(
            &mut tx,
            LoopInsert {
                id: loop_id,
                plan_id,
                state: LoopState::Running,
                origin: chain.origin,
                parent_loop_id: parent.as_ref().map(|parent| parent.id),
                depth: parent.as_ref().map_or(0, |parent| parent.depth + 1),
                access_cap: chain.access_cap,
                settings: LoopSettings {
                    driver: chain.settings.driver.clone(),
                    model: chain.settings.model.clone(),
                    effort: chain.settings.effort.clone(),
                    auto_start_children: parent
                        .as_ref()
                        .is_none_or(|parent| parent.settings.auto_start_children),
                },
                now,
            },
        )
        .await?;
        link_attempt_in(&mut tx, loop_id, plan_id, start.run_id).await?;
        let (chain_text, plan, loop_text, run_id) = (
            id.to_string(),
            plan_id.to_string(),
            loop_id.to_string(),
            start.run_id.to_string(),
        );
        let base_plan_id = start.base_plan_id.map(|id| id.to_string());
        sqlx::query!(
            "UPDATE chain_entries
             SET state = 'RUNNING', loop_id = ?3, run_id = ?4, branch = ?5, base_branch = ?6,
                 base_plan_id = ?7, failure_reason = NULL, interrupted_at = NULL,
                 started_at = ?8, finished_at = NULL, updated_at = ?8
             WHERE chain_id = ?1 AND plan_id = ?2",
            chain_text,
            plan,
            loop_text,
            run_id,
            start.branch,
            start.base_branch,
            base_plan_id,
            now,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "run"))?;
        self.commit_chain(tx, id, &[loop_id], now).await
    }

    /// Record the branch and draft pull request the runner made for a running or finished entry.
    /// A field left `None` keeps its value.
    pub async fn set_chain_entry_pr(
        &self,
        id: ChainId,
        plan_id: PlanId,
        branch: Option<&str>,
        pr_number: Option<i64>,
        pr_url: Option<&str>,
    ) -> Result<ChainDetail, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        if entry_state_in(&mut tx, id, plan_id).await? == ChainEntryState::Queued {
            return Err(StoreError::Invalid(format!(
                "plan {plan_id} has not started in chain {id}: it has no pull request yet"
            )));
        }
        let (chain, plan) = (id.to_string(), plan_id.to_string());
        sqlx::query!(
            "UPDATE chain_entries
             SET branch = coalesce(?3, branch), pr_number = coalesce(?4, pr_number),
                 pr_url = coalesce(?5, pr_url), updated_at = ?6
             WHERE chain_id = ?1 AND plan_id = ?2",
            chain,
            plan,
            branch,
            pr_number,
            pr_url,
            now,
        )
        .execute(&mut *tx)
        .await?;
        self.commit_chain(tx, id, &[], now).await
    }

    /// The runner finishes an entry: running to done, failed or skipped, or queued to skipped,
    /// with the reason when it failed or was skipped. The entry's loop, if it still runs, settles
    /// with it (done, or failed). A stop waiting on this entry is cleared.
    pub async fn finish_chain_entry(
        &self,
        id: ChainId,
        plan_id: PlanId,
        state: ChainEntryState,
        reason: Option<&str>,
    ) -> Result<ChainDetail, StoreError> {
        if !state.is_finished() {
            return Err(StoreError::Invalid(format!(
                "an entry finishes DONE, FAILED or SKIPPED, not {state}"
            )));
        }
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        entry_state_in(&mut tx, id, plan_id)
            .await?
            .check(id, plan_id, state)?;
        let (chain, plan) = (id.to_string(), plan_id.to_string());
        let state_text = state.as_str();
        let loop_id: Option<LoopId> = parse_id(
            sqlx::query_scalar!(
                "UPDATE chain_entries
                 SET state = ?3, failure_reason = ?4, finished_at = ?5, updated_at = ?5
                 WHERE chain_id = ?1 AND plan_id = ?2
                 RETURNING loop_id",
                chain,
                plan,
                state_text,
                reason,
                now,
            )
            .fetch_one(&mut *tx)
            .await?,
        )?;
        let mut moved = Vec::new();
        if let Some(loop_id) = loop_id
            && let Some(item) = loop_in(&mut tx, loop_id).await?
            && item.state == LoopState::Running
        {
            let to = if state == ChainEntryState::Done {
                LoopState::Done
            } else {
                LoopState::Failed
            };
            item.state.check(loop_id, to)?;
            set_loop_state_in(&mut tx, loop_id, to, reason, now).await?;
            moved.push(loop_id);
        }
        settle_stop_in(&mut tx, id, now).await?;
        self.commit_chain(tx, id, &moved, now).await
    }

    /// Called once per chain when otd starts: if the chain was mid-run, the entry it was running
    /// is marked failed and interrupted ([`INTERRUPTED_REASON`]) with its loop, any pending stop
    /// is cleared, and a `RUNNING` or `PAUSING` chain becomes `PAUSED`, so nothing resumes until
    /// the user starts it (decision 13). Returns the plan whose entry was interrupted (if any) and
    /// the chain; a chain that was not mid-run is left alone and nothing is announced.
    pub async fn mark_chain_interrupted(
        &self,
        id: ChainId,
    ) -> Result<(Option<PlanId>, ChainDetail), StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let chain = require_chain_in(&mut tx, id).await?;
        let next = chain.state.apply(id, ChainCommand::Interrupt)?;
        let running = running_in(&mut tx, id).await?;
        if next == chain.state && running.is_none() && chain.stop_requested_at.is_none() {
            drop(tx);
            return Ok((None, self.chain(id).await?));
        }
        let mut moved = Vec::new();
        if let Some(plan_id) = running {
            ChainEntryState::Running.check(id, plan_id, ChainEntryState::Failed)?;
            let (chain_text, plan) = (id.to_string(), plan_id.to_string());
            let loop_id: Option<LoopId> = parse_id(
                sqlx::query_scalar!(
                    "UPDATE chain_entries
                     SET state = 'FAILED', failure_reason = ?3, interrupted_at = ?4,
                         finished_at = ?4, updated_at = ?4
                     WHERE chain_id = ?1 AND plan_id = ?2
                     RETURNING loop_id",
                    chain_text,
                    plan,
                    INTERRUPTED_REASON,
                    now,
                )
                .fetch_one(&mut *tx)
                .await?,
            )?;
            if let Some(loop_id) = loop_id
                && let Some(item) = loop_in(&mut tx, loop_id).await?
                && item.state == LoopState::Running
            {
                set_loop_state_in(
                    &mut tx,
                    loop_id,
                    LoopState::Failed,
                    Some(INTERRUPTED_REASON),
                    now,
                )
                .await?;
                moved.push(loop_id);
            }
        }
        set_state_in(&mut tx, id, next, None, now).await?;
        Ok((running, self.commit_chain(tx, id, &moved, now).await?))
    }
}

fn blank_setting(value: Option<&str>) -> bool {
    value.is_some_and(|text| text.trim().is_empty())
}
