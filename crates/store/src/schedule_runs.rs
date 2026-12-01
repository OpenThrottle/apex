//! Scheduled runs (plan 9be2c046): the `schedule_runs` table, firing a schedule, and keeping a
//! run in step with its chat turn.
//!
//! A fire is one transaction (`fire_schedule`): the run row, the chat (when new), the turn and its
//! job, the events, and the schedule's next fire. A turn's lifecycle then drives its run: the store
//! moves the run to `RUNNING` when the turn starts, and settles it in the same transaction that
//! settles the turn (`settle_run_in`), so the two can never disagree (D11). The store holds no
//! policy about misfires or overlap: it writes what the scheduler decides and answers its queries.

use ot_api::domain::{
    Chat, ChatRunOutcome, ChatTurn, ChatTurnId, CheckoutId, Destination, NewChat, NewChatTurn,
    Schedule, ScheduleId, ScheduleRun, ScheduleRunId, ScheduleRunStatus, ScheduleRunTrigger,
    TurnStatus, UnixMillis, Workspace, WorktreeRequest,
};
use ot_schedule::{ScheduleError, check_access, run_title, worktree_branch};
use sqlx::SqliteConnection;

use crate::chat_hub::KIND_TURN_ADDED;
use crate::chats::{append_turn_in, chat_running_in, get_chat_in, insert_chat_in, turn_event_in};
use crate::events::record_change;
use crate::schedules::{live_schedule_in, next_fire_for, set_schedule_chat_in};
use crate::{Change, EntityChanged, Store, StoreError};

/// The key of a run in a schedule's history: `(created_at, id)`, both descending.
pub type ScheduleRunPageKey = (UnixMillis, ScheduleRunId);

/// One page of a schedule's run history, from [`Store::page_schedule_runs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleRunsPage {
    /// Newest first.
    pub items: Vec<ScheduleRun>,
    /// The key to pass as `after` for the next page. `None` on the last page.
    pub next: Option<ScheduleRunPageKey>,
}

/// What [`Store::fire_schedule`] wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct FiredRun {
    pub run: ScheduleRun,
    /// The chat the turn is in: a new one, or the schedule's own for a `chat` destination.
    pub chat: Chat,
    /// The turn: `QUEUED` with its job written, or without one when it waits behind a running turn.
    pub turn: ChatTurn,
}

struct RunRow {
    id: String,
    schedule_id: String,
    trigger: String,
    status: String,
    chat_id: Option<String>,
    turn_id: Option<String>,
    checkout_id: Option<String>,
    checkout_path: Option<String>,
    scheduled_for: i64,
    outcome: Option<String>,
    usage_limit_window: Option<String>,
    usage_limit_resets_at: Option<i64>,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
}

impl TryFrom<RunRow> for ScheduleRun {
    type Error = StoreError;

    fn try_from(row: RunRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            schedule_id: row.schedule_id.parse().map_err(StoreError::corrupt)?,
            trigger: row.trigger.parse().map_err(StoreError::corrupt)?,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            chat_id: row
                .chat_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            turn_id: row
                .turn_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            checkout_id: row
                .checkout_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            checkout_path: row.checkout_path,
            scheduled_for: UnixMillis(row.scheduled_for),
            outcome: row.outcome,
            usage_limit_window: row.usage_limit_window,
            usage_limit_resets_at: row.usage_limit_resets_at,
            created_at: UnixMillis(row.created_at),
            started_at: row.started_at.map(UnixMillis),
            finished_at: row.finished_at.map(UnixMillis),
        })
    }
}

/// Which runs [`runs_in`] returns; every field narrows.
#[derive(Default)]
struct RunFilter<'a> {
    id: Option<&'a str>,
    schedule: Option<&'a str>,
    checkout: Option<&'a str>,
    turn: Option<&'a str>,
    /// Leave out this schedule's runs.
    except_schedule: Option<&'a str>,
    /// Only `QUEUED` and `RUNNING` ones.
    open_only: bool,
    /// Only runs strictly before this key in `(created_at, id)` order.
    before: Option<(i64, String)>,
    limit: Option<i64>,
}

/// The runs matching `filter`, newest first.
async fn runs_in(
    conn: &mut SqliteConnection,
    filter: RunFilter<'_>,
) -> Result<Vec<ScheduleRun>, StoreError> {
    // No key starts before every row: no id sorts above "~".
    let (before_at, before_id) = filter.before.unwrap_or((i64::MAX, "~".to_owned()));
    let open_only = i64::from(filter.open_only);
    let limit = filter.limit.unwrap_or(i64::MAX);
    sqlx::query_as!(
        RunRow,
        r#"SELECT id AS "id!", schedule_id AS "schedule_id!", trigger AS "trigger!",
                  status AS "status!", chat_id, turn_id, checkout_id, checkout_path,
                  scheduled_for AS "scheduled_for!", outcome, usage_limit_window,
                  usage_limit_resets_at, created_at AS "created_at!", started_at, finished_at
           FROM schedule_runs
           WHERE (?1 IS NULL OR id = ?1)
             AND (?2 IS NULL OR schedule_id = ?2)
             AND (?3 IS NULL OR checkout_id = ?3)
             AND (?4 IS NULL OR turn_id = ?4)
             AND (?5 IS NULL OR schedule_id <> ?5)
             AND (?6 = 0 OR status IN ('QUEUED', 'RUNNING'))
             AND (created_at, id) < (?7, ?8)
           ORDER BY created_at DESC, id DESC
           LIMIT ?9"#,
        filter.id,
        filter.schedule,
        filter.checkout,
        filter.turn,
        filter.except_schedule,
        open_only,
        before_at,
        before_id,
        limit,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ScheduleRun::try_from)
    .collect()
}

async fn get_run_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<ScheduleRun>, StoreError> {
    let filter = RunFilter {
        id: Some(id),
        ..RunFilter::default()
    };
    Ok(runs_in(conn, filter).await?.into_iter().next())
}

/// What a run row is created with.
struct RunInsert<'a> {
    schedule_id: &'a str,
    trigger: ScheduleRunTrigger,
    status: ScheduleRunStatus,
    chat_id: Option<&'a str>,
    turn_id: Option<&'a str>,
    checkout_id: Option<&'a str>,
    checkout_path: Option<&'a str>,
    scheduled_for: UnixMillis,
    outcome: Option<&'a str>,
    now: UnixMillis,
}

async fn insert_run_in(
    conn: &mut SqliteConnection,
    run: RunInsert<'_>,
) -> Result<ScheduleRun, StoreError> {
    let id = ScheduleRunId::new_v7().to_string();
    let trigger = run.trigger.as_str();
    let status = run.status.as_str();
    let scheduled_for = run.scheduled_for.0;
    let now = run.now.0;
    // A skipped run never starts: it is born finished.
    let finished_at = (!run.status.is_open()).then_some(now);
    sqlx::query!(
        "INSERT INTO schedule_runs (id, schedule_id, trigger, status, chat_id, turn_id,
                                    checkout_id, checkout_path, scheduled_for, outcome,
                                    created_at, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        id,
        run.schedule_id,
        trigger,
        status,
        run.chat_id,
        run.turn_id,
        run.checkout_id,
        run.checkout_path,
        scheduled_for,
        run.outcome,
        now,
        finished_at,
    )
    .execute(&mut *conn)
    .await?;
    get_run_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("schedule run"))
}

/// Move the schedule on after a fire (or a skipped fire): `last_fired_at` when it ran, and a new
/// `next_fire_at` after `after`. A schedule with no next fire (a `once` that has fired) disables
/// itself. A run-now leaves the clock alone, since it did not consume the scheduled fire.
async fn advance_in(
    conn: &mut SqliteConnection,
    schedule: &Schedule,
    now: UnixMillis,
    fired: bool,
    after: Option<UnixMillis>,
) -> Result<(), StoreError> {
    let id = schedule.id.to_string();
    let last_fired = fired.then_some(now.0);
    let (next, enabled) = match after {
        Some(after) => {
            let draft = &schedule.draft;
            let next = next_fire_for(&draft.spec, &draft.timezone, schedule.anchor_at, after)?;
            (next.map(|at| at.0), schedule.enabled && next.is_some())
        }
        None => (schedule.next_fire_at.map(|at| at.0), schedule.enabled),
    };
    let updated = now.0;
    sqlx::query!(
        "UPDATE schedules
         SET next_fire_at = ?2, enabled = ?3, last_fired_at = COALESCE(?4, last_fired_at),
             updated_at = ?5
         WHERE id = ?1",
        id,
        next,
        enabled,
        last_fired,
        updated,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The path of a registered checkout.
async fn checkout_path_in(
    conn: &mut SqliteConnection,
    id: CheckoutId,
) -> Result<String, StoreError> {
    let text = id.to_string();
    Ok(sqlx::query_scalar!(
        r#"SELECT path AS "path!" FROM repository_checkouts WHERE id = ?1"#,
        text,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(ScheduleError::UnknownCheckout(id))?)
}

/// The usage limit a failed turn ended on, from the `finished` event the runner stored before it
/// settled the turn.
async fn usage_limit_in(
    conn: &mut SqliteConnection,
    turn_id: &str,
) -> Result<Option<(Option<String>, Option<i64>)>, StoreError> {
    let payload = sqlx::query_scalar!(
        r#"SELECT payload AS "payload!" FROM chat_events
           WHERE turn_id = ?1 AND kind = 'finished'
           ORDER BY id DESC LIMIT 1"#,
        turn_id,
    )
    .fetch_optional(conn)
    .await?;
    let Some(payload) = payload else {
        return Ok(None);
    };
    let payload: serde_json::Value = serde_json::from_str(&payload).map_err(StoreError::corrupt)?;
    let outcome = payload
        .get("outcome")
        .cloned()
        .and_then(|outcome| serde_json::from_value::<ChatRunOutcome>(outcome).ok());
    Ok(match outcome {
        Some(ChatRunOutcome::UsageLimited { window, resets_at }) => Some((window, resets_at)),
        _ => None,
    })
}

/// The turn started: its open run goes `RUNNING`. Returns the run's change for the caller to
/// publish after its transaction commits; `None` when the turn is not a scheduled run's.
pub(crate) async fn start_run_in(
    conn: &mut SqliteConnection,
    turn_id: &str,
) -> Result<Option<EntityChanged>, StoreError> {
    let now = UnixMillis::now();
    let at = now.0;
    let schedule = sqlx::query_scalar!(
        r#"UPDATE schedule_runs SET status = 'RUNNING', started_at = ?2
           WHERE turn_id = ?1 AND status = 'QUEUED'
           RETURNING schedule_id AS "schedule_id!""#,
        turn_id,
        at,
    )
    .fetch_optional(&mut *conn)
    .await?;
    changed_in(conn, schedule, now).await
}

/// The turn settled as `status`: its open run settles with it, in the caller's transaction. A
/// `FAILED` turn that ended on a usage limit settles `USAGE_LIMITED`, keeping the window and reset
/// time. Returns the run's change for the caller to publish after the commit; `None` when the
/// turn is not a scheduled run's.
pub(crate) async fn settle_run_in(
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
    status: TurnStatus,
    outcome: Option<&str>,
) -> Result<Option<EntityChanged>, StoreError> {
    let turn_id = turn.id.to_string();
    let (mut run_status, mut window, mut resets_at) =
        (ScheduleRunStatus::from_turn(status), None, None);
    if status == TurnStatus::Failed
        && let Some((w, r)) = usage_limit_in(conn, &turn_id).await?
    {
        (run_status, window, resets_at) = (ScheduleRunStatus::UsageLimited, w, r);
    }
    // A turn the scheduler cancelled for running too long settles `CANCELLED`, but its run reads
    // `FAILED` with the timeout line the scheduler wrote first (D10).
    let mut outcome = outcome;
    let timed_out;
    if status == TurnStatus::Cancelled {
        timed_out = sqlx::query_scalar!(
            r#"SELECT outcome FROM schedule_runs
               WHERE turn_id = ?1 AND status = 'RUNNING' AND outcome LIKE 'timed out after %'"#,
            turn_id,
        )
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
        if let Some(line) = timed_out.as_deref() {
            run_status = ScheduleRunStatus::Failed;
            outcome = Some(line);
        }
    }
    let run_status = run_status.as_str();
    let now = UnixMillis::now();
    let at = now.0;
    let schedule = sqlx::query_scalar!(
        r#"UPDATE schedule_runs
           SET status = ?2, outcome = ?3, usage_limit_window = ?4, usage_limit_resets_at = ?5,
               finished_at = ?6
           WHERE turn_id = ?1 AND status IN ('QUEUED', 'RUNNING')
           RETURNING schedule_id AS "schedule_id!""#,
        turn_id,
        run_status,
        outcome,
        window,
        resets_at,
        at,
    )
    .fetch_optional(&mut *conn)
    .await?;
    changed_in(conn, schedule, now).await
}

/// Record a `schedule.runChanged` event for the schedule a run update touched, if it touched one.
async fn changed_in(
    conn: &mut SqliteConnection,
    schedule: Option<String>,
    at: UnixMillis,
) -> Result<Option<EntityChanged>, StoreError> {
    let Some(schedule) = schedule else {
        return Ok(None);
    };
    let id: ScheduleId = schedule.parse().map_err(StoreError::corrupt)?;
    Ok(Some(
        record_change(conn, Change::ScheduleRunChanged(id), at).await?,
    ))
}

impl Store {
    /// Fire a schedule now: one transaction writes the run, the chat (a new one for `newChat`; the
    /// schedule's own for `chat`, made on its first fire or after the user deleted it), its turn
    /// with the schedule's prompt and settings and the `chat_turn` job that runs it (or, when the
    /// chat is already running a turn, a `QUEUED` turn behind it, as `chat.send` does), the events,
    /// and the schedule's next fire.
    ///
    /// A `schedule` or `catchUp` fire moves `next_fire_at` to the first fire after `now` (a `once`
    /// schedule disables itself); a `runNow` leaves the clock alone. `scheduled_for` is the fire
    /// time the run is for. A new-worktree turn carries its request (see
    /// [`Store::chat_turn_worktree`]) and no checkout yet: the runner creates the worktree and
    /// records it with [`Store::set_run_checkout`]. The access cap is checked again here, so a
    /// schedule edited by hand cannot run unattended with more access than allowed.
    ///
    /// No policy lives here: whether a late fire runs or an overlapping one is skipped is the
    /// scheduler's call (see [`Store::record_skipped`] and the open-run queries).
    pub async fn fire_schedule(
        &self,
        schedule_id: ScheduleId,
        trigger: ScheduleRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let id = schedule_id.to_string();
        let mut tx = self.begin().await?;
        let schedule = live_schedule_in(&mut tx, &id).await?;
        let draft = &schedule.draft;
        check_access(&draft.workspace, draft.access)?;

        // The working directory: an existing checkout's path now, or a worktree made at start.
        let (targets, checkout, worktree) = match &draft.workspace {
            Workspace::Checkout { checkout_id, .. } => {
                let path = checkout_path_in(&mut tx, *checkout_id).await?;
                (vec![*checkout_id], Some((*checkout_id, path)), None)
            }
            Workspace::NewWorktree {
                repository_id,
                base_branch,
            } => {
                let request = WorktreeRequest {
                    repository_id: *repository_id,
                    base: base_branch.clone(),
                    branch: worktree_branch(&draft.name, &draft.timezone, now)?,
                };
                let json = serde_json::to_string(&request).map_err(StoreError::corrupt)?;
                (Vec::new(), None, Some(json))
            }
        };

        // The chat: the schedule's own while it exists, else a new one.
        let own = match schedule.chat_id {
            Some(chat_id) => get_chat_in(&mut tx, &chat_id.to_string())
                .await?
                .filter(|chat| chat.deleted_at.is_none()),
            None => None,
        };
        let chat = match own {
            Some(chat) => chat,
            None => {
                let continues = draft.destination == Destination::Chat;
                let title = if continues {
                    draft.name.clone()
                } else {
                    run_title(&draft.name, &draft.timezone, now)?
                };
                let new = NewChat {
                    id: None,
                    title,
                    title_set_by_user: true,
                    driver: draft.driver.clone(),
                    model: draft.model.clone(),
                    effort: draft.effort.clone(),
                    access: draft.access,
                    targets: targets.clone(),
                };
                let chat = insert_chat_in(&mut tx, &new, Some(&id)).await?;
                if continues {
                    set_schedule_chat_in(&mut tx, &id, chat.id).await?;
                }
                chat
            }
        };

        let busy = chat_running_in(&mut tx, &chat.id.to_string()).await?;
        let new_turn = NewChatTurn {
            chat_id: chat.id,
            prompt: draft.prompt.clone(),
            model: draft.model.clone(),
            effort: draft.effort.clone(),
            access: draft.access,
            targets,
            enqueue: false,
        };
        let turn = append_turn_in(&mut tx, &new_turn, !busy, worktree.as_deref()).await?;
        let turn_event = turn_event_in(&mut tx, KIND_TURN_ADDED, &turn).await?;

        let chat_id = chat.id.to_string();
        let turn_id = turn.id.to_string();
        let checkout_id = checkout.as_ref().map(|(id, _)| id.to_string());
        let checkout_path = checkout.as_ref().map(|(_, path)| path.as_str());
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                schedule_id: &id,
                trigger,
                status: ScheduleRunStatus::from_turn(turn.status),
                chat_id: Some(&chat_id),
                turn_id: Some(&turn_id),
                checkout_id: checkout_id.as_deref(),
                checkout_path,
                scheduled_for,
                outcome: None,
                now,
            },
        )
        .await?;

        let after = (trigger != ScheduleRunTrigger::RunNow).then(|| now.max(scheduled_for));
        advance_in(&mut tx, &schedule, now, true, after).await?;
        let changes = [
            record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?,
            record_change(&mut tx, Change::ScheduleRunChanged(schedule.id), now).await?,
        ];
        // The chat as the sidebar will show it.
        let chat = get_chat_in(&mut tx, &chat_id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;

        self.publish_changes(changes);
        self.chat_hub.publish_event(turn_event);
        self.publish_chat_changed(chat.id).await;
        Ok(FiredRun { run, chat, turn })
    }

    /// Record a fire that did not run as one `SKIPPED` run (`reason` is its outcome line, such as
    /// "missed while the Mac slept or otd was off"), and move the schedule to its first fire after
    /// `now` (a `once` schedule disables itself). The run's trigger is `schedule`.
    pub async fn record_skipped(
        &self,
        schedule_id: ScheduleId,
        scheduled_for: UnixMillis,
        reason: &str,
        now: UnixMillis,
    ) -> Result<ScheduleRun, StoreError> {
        let id = schedule_id.to_string();
        let mut tx = self.begin().await?;
        let schedule = live_schedule_in(&mut tx, &id).await?;
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                schedule_id: &id,
                trigger: ScheduleRunTrigger::Schedule,
                status: ScheduleRunStatus::Skipped,
                chat_id: None,
                turn_id: None,
                checkout_id: None,
                checkout_path: None,
                scheduled_for,
                outcome: Some(reason),
                now,
            },
        )
        .await?;
        advance_in(&mut tx, &schedule, now, false, Some(now.max(scheduled_for))).await?;
        let changes = [
            record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?,
            record_change(&mut tx, Change::ScheduleRunChanged(schedule.id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(changes);
        Ok(run)
    }

    /// D10: a `RUNNING` run has run past its schedule's timeout. Writes "timed out after N
    /// minutes" as its outcome, then asks its chat's turn to stop; the runner kills the agent and
    /// settles the turn `CANCELLED`, and the run settles `FAILED` with that line (see
    /// `settle_run_in`). Returns the run, or `None` when it is not `RUNNING` or was already timed
    /// out.
    pub async fn time_out_schedule_run(
        &self,
        run_id: ScheduleRunId,
        minutes: u32,
    ) -> Result<Option<ScheduleRun>, StoreError> {
        let id = run_id.to_string();
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        let line = format!("timed out after {minutes} {unit}");
        let chat = sqlx::query_scalar!(
            r#"UPDATE schedule_runs SET outcome = ?2
               WHERE id = ?1 AND status = 'RUNNING' AND outcome IS NULL
               RETURNING chat_id"#,
            id,
            line,
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(chat) = chat else {
            return Ok(None);
        };
        if let Some(chat) = chat {
            let chat = chat.parse().map_err(StoreError::corrupt)?;
            self.request_chat_cancel(chat).await?;
        }
        self.get_schedule_run(run_id).await
    }

    /// A run by id.
    pub async fn get_schedule_run(
        &self,
        id: ScheduleRunId,
    ) -> Result<Option<ScheduleRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_run_in(&mut conn, &id.to_string()).await
    }

    /// The run that wraps a chat turn, if the turn is a scheduled one.
    pub async fn schedule_run_for_turn(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<ScheduleRun>, StoreError> {
        let turn = turn_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            turn: Some(&turn),
            ..RunFilter::default()
        };
        Ok(runs_in(&mut conn, filter).await?.into_iter().next())
    }

    /// One page of a schedule's run history, newest first, keyset-paged: pass the previous page's
    /// `next` as `after`.
    pub async fn page_schedule_runs(
        &self,
        schedule_id: ScheduleId,
        after: Option<ScheduleRunPageKey>,
        limit: u32,
    ) -> Result<ScheduleRunsPage, StoreError> {
        let schedule = schedule_id.to_string();
        let mut conn = self.pool.acquire().await?;
        // One row more than asked for says whether there is a next page.
        let filter = RunFilter {
            schedule: Some(&schedule),
            before: after.map(|(at, id)| (at.0, id.to_string())),
            limit: Some(i64::from(limit) + 1),
            ..RunFilter::default()
        };
        let mut items = runs_in(&mut conn, filter).await?;
        let limit = usize::try_from(limit).map_err(StoreError::corrupt)?;
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|run| (run.created_at, run.id))
        } else {
            None
        };
        Ok(ScheduleRunsPage { items, next })
    }

    /// The schedule's run that is still going (`QUEUED` or `RUNNING`), newest first if somehow
    /// several (a run-now overlaps on purpose). The overlap check of D9.
    pub async fn open_schedule_run(
        &self,
        schedule_id: ScheduleId,
    ) -> Result<Option<ScheduleRun>, StoreError> {
        let schedule = schedule_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            schedule: Some(&schedule),
            open_only: true,
            limit: Some(1),
            ..RunFilter::default()
        };
        Ok(runs_in(&mut conn, filter).await?.into_iter().next())
    }

    /// The runs still going that work in `checkout_id`, leaving out `except`'s own: "is another
    /// schedule's unattended agent already in this working tree?" (D9).
    pub async fn open_runs_on_checkout(
        &self,
        checkout_id: CheckoutId,
        except: Option<ScheduleId>,
    ) -> Result<Vec<ScheduleRun>, StoreError> {
        let checkout = checkout_id.to_string();
        let except = except.map(|id| id.to_string());
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            checkout: Some(&checkout),
            except_schedule: except.as_deref(),
            open_only: true,
            ..RunFilter::default()
        };
        runs_in(&mut conn, filter).await
    }

    /// Every run still going, newest first: what the scheduler checks against each schedule's
    /// timeout.
    pub async fn open_schedule_runs(&self) -> Result<Vec<ScheduleRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            open_only: true,
            ..RunFilter::default()
        };
        runs_in(&mut conn, filter).await
    }

    /// Record the checkout a run worked in and its path, once known: a new worktree exists only
    /// after the turn starts. Refused (`NotFound`) for an unknown run.
    pub async fn set_schedule_run_checkout(
        &self,
        run_id: ScheduleRunId,
        checkout_id: CheckoutId,
        path: &str,
    ) -> Result<ScheduleRun, StoreError> {
        let id = run_id.to_string();
        let checkout = checkout_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE schedule_runs SET checkout_id = ?2, checkout_path = ?3 WHERE id = ?1",
            id,
            checkout,
            path,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("schedule run"));
        }
        let run = get_run_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("schedule run"))?;
        let change =
            record_change(&mut tx, Change::ScheduleRunChanged(run.schedule_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(run)
    }

    /// The new-worktree request a scheduled turn carries, if it has one.
    pub async fn chat_turn_worktree(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<WorktreeRequest>, StoreError> {
        let id = turn_id.to_string();
        let json = sqlx::query_scalar!(r#"SELECT worktree FROM chat_turns WHERE id = ?1"#, id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        json.map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(StoreError::corrupt)
    }
}
