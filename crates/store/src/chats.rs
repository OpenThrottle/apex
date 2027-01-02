//! Chat (ADR-24): `chats`, `chat_turns` and `chat_events`.
//!
//! `chats.updated_at` moves only when a turn starts or ends, so pin, rename and delete never
//! reorder the sidebar. A turn is a `chat_turn` job; a queued follow-up is a `QUEUED` turn
//! without one. `chat_events` is both the chat's history and its subscription cursor.

use std::collections::HashMap;

use ot_api::domain::{
    AgentAccountIdentity, AgentSessionEnd, Chat, ChatAccess, ChatActivity, ChatAttention,
    ChatChild, ChatCounts, ChatEvent, ChatId, ChatListItem, ChatListView, ChatPlace, ChatRowDetail,
    ChatSettledBy, ChatSort, ChatState, ChatSubject, ChatTurn, ChatTurnId, CheckoutId, ChildState,
    JobId, NewChat, NewChatTurn, PlanId, ProjectId, RepositoryId, TurnEdit, TurnStatus, UnixMillis,
    WorktreeRequest,
};
use sqlx::SqliteConnection;

use crate::agent_accounts::{AccountCache, upsert_agent_account_in};
use crate::chat_hub::{ChatJoin, KIND_TURN_ADDED, KIND_TURN_REMOVED, KIND_TURN_UPDATED};
use crate::chat_secrets::SecretPaths;
use crate::{ChatStreamItem, EntityChanged, LiveOutput, Store, StoreError};

/// The `jobs.kind` of the job that runs one chat turn. Its payload is
/// `{"chatId": …, "turnId": …}`.
pub const CHAT_TURN_JOB: &str = "chat_turn";

/// The key of a chat in the sidebar's order: `(pinned, time, id)`, all descending. The time is
/// [`Chat::listed_at`] in the active list, `settled_at` in the settled one and `updated_at` in the
/// archived one. In the snoozed list it is the wake time, ascending (`NEVER_WAKES` for a chat
/// with none). `pinned` is false outside the active list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatPageKey {
    /// `(pinned, time, id)` for an updated or created sort.
    At(bool, UnixMillis, ChatId),
    /// `(pinned, title, id)` for a title sort.
    Title(bool, String, ChatId),
}

/// The wake time an indefinitely snoozed chat sorts by: after every real one.
const NEVER_WAKES: UnixMillis = UnixMillis(i64::MAX);

/// What [`Store::query_chats`] asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatPageQuery {
    /// Start after this row of the sort; `None` starts at the top.
    pub after: Option<ChatPageKey>,
    /// At most this many chats.
    pub limit: u32,
    pub view: ChatListView,
    /// Only chats in this derived state.
    pub state: Option<ChatState>,
    /// Only chats this is part of, ignoring case: the title, a branch, a pull request or a
    /// project's name (`ChatListFilter.title`); blank keeps every chat.
    pub title: Option<String>,
    /// Only chats working in a repository of this project.
    pub project_id: Option<ProjectId>,
    /// Only chats with a target that is a checkout of this repository.
    pub repository_id: Option<RepositoryId>,
    pub sort: ChatSort,
}

/// The most access a chat may have, and whose limit that is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessCeiling {
    pub access: ChatAccess,
    /// The name of the automation that sets it; `None` when it is the access of a chat above.
    pub automation: Option<String>,
}

impl AccessCeiling {
    /// The lower of two; the first when they are the same.
    #[must_use]
    pub fn lower(one: Option<Self>, other: Option<Self>) -> Option<Self> {
        match (one, other) {
            (Some(one), Some(other)) if one.access.exceeds(other.access) => Some(other),
            (one, other) => one.or(other),
        }
    }
}

/// One page of the chat list, from [`Store::page_chats`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatPageRows {
    /// Pinned chats first, then by `updated_at` newest first; soft-deleted chats left out.
    pub items: Vec<Chat>,
    /// The key to pass as `after` for the next page. `None` on the last page.
    pub next: Option<ChatPageKey>,
}

/// One page of a chat's turns, from [`Store::page_chat_turns`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChatTurnsPageRows {
    /// The turns of the page, oldest first, with each turn's events (oldest first).
    pub turns: Vec<(ChatTurn, Vec<ChatEvent>)>,
    /// The `seq` to pass as `before` for the page of earlier turns. `None` when none are earlier.
    pub earlier: Option<i64>,
}

/// The worktrees of a multi-repository chat and the folder holding them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatThread {
    pub chat_id: ChatId,
    pub folder: String,
    /// The chat's targets, in order.
    pub checkouts: Vec<CheckoutId>,
}

/// A thread's worktree checkouts (see [`Store::thread_worktrees`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadWorktreeSet {
    pub chat_id: ChatId,
    pub folder: std::path::PathBuf,
    pub checkouts: Vec<crate::domain::Checkout>,
}

struct ChatRow {
    id: String,
    title: String,
    title_set_by_user: bool,
    pinned: bool,
    pin_order: Option<i64>,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    access: String,
    targets: String,
    thread_folder: Option<String>,
    resume_session_id: Option<String>,
    automation_id: Option<String>,
    deleted_at: Option<i64>,
    archived_at: Option<i64>,
    settled_at: Option<i64>,
    settled_by: Option<String>,
    snoozed_at: Option<i64>,
    snoozed_until: Option<i64>,
    woke_at: Option<i64>,
    resume_at: Option<i64>,
    auto_settle: bool,
    browser: bool,
    browser_profile_id: Option<String>,
    devices: bool,
    unread: bool,
    forked_from_chat_id: Option<String>,
    parent_chat_id: Option<String>,
    command_run_id: Option<String>,
    native_subagent: bool,
    plan_id: Option<String>,
    group_id: Option<String>,
    created_at: i64,
    updated_at: i64,
}

fn parse_targets(json: &str) -> Result<Vec<CheckoutId>, StoreError> {
    serde_json::from_str(json).map_err(StoreError::corrupt)
}

fn targets_json(targets: &[CheckoutId]) -> Result<String, StoreError> {
    serde_json::to_string(targets).map_err(StoreError::corrupt)
}

impl TryFrom<ChatRow> for Chat {
    type Error = StoreError;

    fn try_from(row: ChatRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            title_set_by_user: row.title_set_by_user,
            pinned: row.pinned,
            pin_order: row.pin_order,
            driver: row.driver,
            model: row.model,
            effort: row.effort,
            access: row.access.parse().map_err(StoreError::corrupt)?,
            targets: parse_targets(&row.targets)?,
            thread_folder: row.thread_folder,
            resume_session_id: row.resume_session_id,
            automation_id: row
                .automation_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            deleted_at: row.deleted_at.map(UnixMillis),
            archived_at: row.archived_at.map(UnixMillis),
            settled_at: row.settled_at.map(UnixMillis),
            settled_by: row
                .settled_by
                .map(|by| by.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            snoozed_at: row.snoozed_at.map(UnixMillis),
            snoozed_until: row.snoozed_until.map(UnixMillis),
            woke_at: row.woke_at.map(UnixMillis),
            resume_at: row.resume_at.map(UnixMillis),
            auto_settle: row.auto_settle,
            browser: row.browser,
            browser_profile_id: row
                .browser_profile_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            devices: row.devices,
            unread: row.unread,
            forked_from_chat_id: row
                .forked_from_chat_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            parent_chat_id: row
                .parent_chat_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            command_run_id: row
                .command_run_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            native_subagent: row.native_subagent,
            plan_id: row
                .plan_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            pull_requests: Vec::new(),
            pending_repository_ids: Vec::new(),
            imported: None,
            group_id: row
                .group_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

struct TurnRow {
    id: String,
    chat_id: String,
    seq: i64,
    prompt: String,
    model: Option<String>,
    effort: Option<String>,
    access: String,
    targets: String,
    status: String,
    job_id: Option<String>,
    outcome: Option<String>,
    cost_usd: Option<f64>,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    cancel_requested_at: Option<i64>,
    agent_account_id: Option<String>,
    subject_plan_id: Option<String>,
    subject_task_id: Option<String>,
    kind: String,
    app_sent: bool,
    steering: bool,
    goal_step: Option<i64>,
}

impl TryFrom<TurnRow> for ChatTurn {
    type Error = StoreError;

    fn try_from(row: TurnRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            seq: row.seq,
            prompt: row.prompt,
            model: row.model,
            effort: row.effort,
            access: row.access.parse().map_err(StoreError::corrupt)?,
            targets: parse_targets(&row.targets)?,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            job_id: row
                .job_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            outcome: row.outcome,
            cost_usd: row.cost_usd,
            created_at: UnixMillis(row.created_at),
            started_at: row.started_at.map(UnixMillis),
            finished_at: row.finished_at.map(UnixMillis),
            cancel_requested_at: row.cancel_requested_at.map(UnixMillis),
            // Filled in by `turns_in`, which looks the account up.
            agent_account: None,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            app_sent: row.app_sent,
            steering: row.steering,
            goal_step: row.goal_step.and_then(|step| u32::try_from(step).ok()),
            // Filled in by `turns_in`, from the attachments table.
            attachments: Vec::new(),
            subject: row
                .subject_plan_id
                .map(|plan| -> Result<_, StoreError> {
                    Ok(ChatSubject {
                        plan_id: plan.parse().map_err(StoreError::corrupt)?,
                        task_id: row
                            .subject_task_id
                            .map(|task| task.parse())
                            .transpose()
                            .map_err(StoreError::corrupt)?,
                    })
                })
                .transpose()?,
        })
    }
}

struct EventRow {
    id: i64,
    chat_id: String,
    turn_id: Option<String>,
    kind: String,
    payload: String,
    at: i64,
}

impl TryFrom<EventRow> for ChatEvent {
    type Error = StoreError;

    fn try_from(row: EventRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            turn_id: row
                .turn_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            kind: row.kind,
            payload: serde_json::from_str(&row.payload).map_err(StoreError::corrupt)?,
            at: UnixMillis(row.at),
        })
    }
}

/// An event's payload as it is stored: without the live secrets of the chat.
pub(crate) fn event_payload(
    secrets: &crate::LiveSecrets,
    chat_id: &str,
    payload: &serde_json::Value,
) -> String {
    match scrubber_of(secrets, chat_id) {
        Some(scrubber) => {
            let mut payload = payload.clone();
            scrubber.payload(&mut payload);
            payload.to_string()
        }
        None => payload.to_string(),
    }
}

/// What removes the live secrets of the chat with the id `chat_id`, when it has any.
pub(crate) fn scrubber_of(
    secrets: &crate::LiveSecrets,
    chat_id: &str,
) -> Option<std::sync::Arc<crate::Scrubber>> {
    if !secrets.any() {
        return None;
    }
    secrets.scrubber(chat_id.parse().ok()?)
}

/// `text` without the live secrets of `chat`.
pub(crate) fn without_secrets<'t>(
    secrets: &crate::LiveSecrets,
    chat: ChatId,
    text: &'t str,
) -> std::borrow::Cow<'t, str> {
    match secrets.scrubber(chat) {
        Some(scrubber) => std::borrow::Cow::Owned(scrubber.text(text).into_owned()),
        None => text.into(),
    }
}

/// Insert one `chat_events` row on `conn`, without the chat's live secrets; the caller publishes it once its transaction commits.
pub(crate) async fn insert_chat_event_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: Option<&str>,
    kind: &str,
    payload: &serde_json::Value,
) -> Result<ChatEvent, StoreError> {
    let payload = event_payload(secrets, chat_id, payload);
    let now = UnixMillis::now().0;
    let row = sqlx::query_as!(
        EventRow,
        r#"INSERT INTO chat_events (chat_id, turn_id, kind, payload, at)
           VALUES (?1, ?2, ?3, ?4, ?5)
           RETURNING id AS "id!", chat_id AS "chat_id!", turn_id, kind AS "kind!",
                     payload AS "payload!", at AS "at!""#,
        chat_id,
        turn_id,
        kind,
        payload,
        now,
    )
    .fetch_one(conn)
    .await?;
    ChatEvent::try_from(row)
}

/// Write the turn-change event for `turn` as it stands, in the caller's transaction.
pub(crate) async fn turn_event_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    kind: &str,
    turn: &ChatTurn,
) -> Result<ChatEvent, StoreError> {
    let payload = if kind == KIND_TURN_REMOVED {
        serde_json::json!({ "turnId": turn.id })
    } else {
        serde_json::json!({ "turn": turn })
    };
    insert_chat_event_in(
        secrets,
        conn,
        &turn.chat_id.to_string(),
        Some(&turn.id.to_string()),
        kind,
        &payload,
    )
    .await
}

/// The import marks of the chats among `ids` that were imported from an agent's session files.
/// A runtime query, so `.sqlx/` needs no entry.
async fn imports_of(
    conn: &mut SqliteConnection,
    ids: &[String],
) -> Result<Vec<(String, ot_api::domain::ChatImport)>, StoreError> {
    use sqlx::Row as _;
    let json = serde_json::to_string(ids).map_err(StoreError::corrupt)?;
    let rows = sqlx::query(
        "SELECT id, imported_driver, import_history_reason FROM chats \
         WHERE imported_driver IS NOT NULL AND id IN (SELECT value FROM json_each(?1))",
    )
    .bind(json)
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let reason: Option<String> = row.try_get("import_history_reason")?;
            Ok((
                row.try_get("id")?,
                ot_api::domain::ChatImport {
                    driver: row.try_get("imported_driver")?,
                    history_reason: reason
                        .map(|reason| reason.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                },
            ))
        })
        .collect()
}

pub(crate) async fn get_chat_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Chat>, StoreError> {
    let chat = sqlx::query_as!(
        ChatRow,
        r#"SELECT id AS "id!", title AS "title!", title_set_by_user AS "title_set_by_user!: bool",
                  pinned AS "pinned!: bool", pin_order, driver AS "driver!", model, effort,
                  access AS "access!", targets AS "targets!", thread_folder,
                          (SELECT s.session_id FROM chat_sessions s WHERE s.chat_id = chats.id AND s.driver = chats.driver
                           ORDER BY s.seq DESC LIMIT 1) AS "resume_session_id?: String",
                          automation_id,
                  deleted_at, archived_at, settled_at, settled_by, snoozed_at, snoozed_until, woke_at, resume_at, auto_settle AS "auto_settle!: bool", browser AS "browser!: bool", browser_profile_id, devices AS "devices!: bool", unread AS "unread!: bool", forked_from_chat_id, parent_chat_id, command_run_id, native_subagent AS "native_subagent!: bool", plan_id, group_id,
                  created_at AS "created_at!", updated_at AS "updated_at!"
           FROM chats WHERE id = ?1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(Chat::try_from)
    .transpose()?;
    let Some(mut chat) = chat else {
        return Ok(None);
    };
    chat.pull_requests = crate::chat_pull_requests::pull_requests_in(conn, id).await?;
    chat.pending_repository_ids =
        crate::chat_pending_repositories::pending_ids_in(conn, id).await?;
    chat.imported = imports_of(conn, &[id.to_owned()])
        .await?
        .into_iter()
        .next()
        .map(|(_, import)| Box::new(import));
    Ok(Some(chat))
}

pub(crate) async fn get_turn_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<ChatTurn>, StoreError> {
    let rows = sqlx::query_as!(
        TurnRow,
        r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!", model,
                  effort, access AS "access!", targets AS "targets!", status AS "status!",
                  job_id, outcome, cost_usd, created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
           FROM chat_turns WHERE id = ?1"#,
        id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(turns_in(conn, rows).await?.pop())
}

/// Turn rows as turns, each with its billed account looked up (once per account).
async fn turns_in(
    conn: &mut SqliteConnection,
    rows: Vec<TurnRow>,
) -> Result<Vec<ChatTurn>, StoreError> {
    let mut accounts = AccountCache::default();
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let mut attachments = crate::attachments::turn_attachments_in(conn, &ids).await?;
    let mut turns = Vec::with_capacity(rows.len());
    for row in rows {
        let account_id = row.agent_account_id.clone();
        let mut turn = ChatTurn::try_from(row)?;
        if let Some(id) = account_id {
            turn.agent_account = accounts.get(conn, &id).await?;
        }
        turn.attachments = attachments.remove(&turn.id).unwrap_or_default();
        turns.push(turn);
    }
    Ok(turns)
}

/// Insert a `chat_turn` job on `conn`; claimable once the surrounding transaction commits.
pub(crate) async fn insert_turn_job(
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: &str,
    run_after: Option<UnixMillis>,
) -> Result<JobId, StoreError> {
    let job_id = JobId::new_v7();
    let id = job_id.to_string();
    let payload = serde_json::json!({ "chatId": chat_id, "turnId": turn_id }).to_string();
    let now = UnixMillis::now().0;
    let run_after = run_after.map_or(now, |at| at.0);
    sqlx::query!(
        "INSERT INTO jobs (id, kind, payload, run_after, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        id,
        CHAT_TURN_JOB,
        payload,
        run_after,
        now,
    )
    .execute(conn)
    .await?;
    Ok(job_id)
}

/// [`Store::enqueue_turn_job`] on `conn`: the event to publish once it commits.
pub(crate) async fn enqueue_turn_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<ChatEvent, StoreError> {
    let turn = get_turn_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("turn"))?;
    if turn.status != TurnStatus::Queued || turn.job_id.is_some() {
        return Err(StoreError::Invalid(
            "only a queued turn without a job can be enqueued".to_owned(),
        ));
    }
    refuse_steering(&turn)?;
    let job_id = insert_turn_job(conn, &turn.chat_id.to_string(), id, None)
        .await?
        .to_string();
    sqlx::query!(
        "UPDATE chat_turns SET job_id = ?2 WHERE id = ?1",
        id,
        job_id
    )
    .execute(&mut *conn)
    .await?;
    let turn = get_turn_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("turn"))?;
    turn_event_in(secrets, conn, KIND_TURN_UPDATED, &turn).await
}

/// Insert a turn at the end of its chat, with a `chat_turn` job when `enqueue`. `worktree` is an
/// automation turn's new-worktree request, as JSON.
pub(crate) async fn append_turn_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    new: &NewChatTurn,
    enqueue: bool,
    worktree: Option<&str>,
) -> Result<ChatTurn, StoreError> {
    let job = enqueue.then_some(JobWhen::Now);
    append_turn_with_job_in(secrets, conn, new, job, worktree).await
}

/// When a turn's `chat_turn` job may be claimed.
#[derive(Clone, Copy)]
pub(crate) enum JobWhen {
    Now,
    /// Not before this time (a continuation after a usage limit lifts).
    After(UnixMillis),
}

/// [`append_turn_in`] with a job that may be delayed.
pub(crate) async fn append_turn_with_job_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    new: &NewChatTurn,
    job: Option<JobWhen>,
    worktree: Option<&str>,
) -> Result<ChatTurn, StoreError> {
    let id = ChatTurnId::new_v7().to_string();
    let chat_id = new.chat_id.to_string();
    let access = new.access.as_str();
    let targets = targets_json(&new.targets)?;
    // A message that repeats a secret names it instead: the agent has it in its file.
    let prompt = without_secrets(secrets, new.chat_id, &new.prompt);
    let prompt = prompt.as_ref();
    let now = UnixMillis::now().0;
    let subject_plan = new.subject.map(|subject| subject.plan_id.to_string());
    let subject_task = new
        .subject
        .and_then(|subject| subject.task_id)
        .map(|task| task.to_string());
    let job_id = match job {
        Some(when) => {
            let run_after = match when {
                JobWhen::Now => None,
                JobWhen::After(at) => Some(at),
            };
            Some(
                insert_turn_job(conn, &chat_id, &id, run_after)
                    .await?
                    .to_string(),
            )
        }
        None => None,
    };
    // A send makes the chat's last edit final.
    crate::chat_edit::end_edit_undo_in(conn, &chat_id).await?;
    sqlx::query!(
        "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                                 job_id, created_at, worktree, subject_plan_id, subject_task_id)
         VALUES (?1, ?2,
                 (SELECT COALESCE(MAX(seq), 0) + 1 FROM chat_turns WHERE chat_id = ?2),
                 ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        id,
        chat_id,
        prompt,
        new.model,
        new.effort,
        access,
        targets,
        job_id,
        now,
        worktree,
        subject_plan,
        subject_task,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| StoreError::or_missing(err, "chat"))?;
    crate::attachments::attach_to_turn_in(conn, &new.attachments, &id).await?;
    get_turn_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("turn"))
}

/// A message on its way to the running turn cannot be changed: the agent may have it already.
fn refuse_steering(turn: &ChatTurn) -> Result<(), StoreError> {
    if turn.steering {
        return Err(StoreError::Invalid(
            "the message is being sent into the running turn".to_owned(),
        ));
    }
    Ok(())
}

/// Record that `turn`'s prompt was not the user's own (see [`ChatTurn::app_sent`]). Call it in the
/// transaction that appended the turn, before its event is written.
pub(crate) async fn mark_app_sent_in(
    conn: &mut SqliteConnection,
    turn: &mut ChatTurn,
) -> Result<(), StoreError> {
    let id = turn.id.to_string();
    sqlx::query!("UPDATE chat_turns SET app_sent = 1 WHERE id = ?1", id)
        .execute(conn)
        .await?;
    turn.app_sent = true;
    Ok(())
}

/// Whether a turn of the chat is in flight: `RUNNING`, or `QUEUED` with its job written.
pub(crate) async fn chat_running_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                          WHERE chat_id = ?1
                            AND (status = 'RUNNING'
                                 OR (status = 'QUEUED' AND job_id IS NOT NULL))) AS "running!: bool""#,
        chat_id,
    )
    .fetch_one(conn)
    .await?)
}

/// For each of `ids`, whether a chat below it (one it delegated, or theirs) waits on an open tool
/// prompt and on an open question (plan 01a2344c): a child's approval needs the user as much as
/// the parent's own. Chats with nothing waiting below are left out.
async fn waiting_below_in(
    conn: &mut SqliteConnection,
    ids: &[ChatId],
) -> Result<HashMap<ChatId, (bool, bool)>, StoreError> {
    let json = serde_json::to_string(ids).map_err(StoreError::corrupt)?;
    let rows = sqlx::query!(
        r#"WITH RECURSIVE below (root, id, depth) AS (
               SELECT p.value, c.id, 1 FROM json_each(?1) p
               JOIN chats c ON c.parent_chat_id = p.value
               UNION
               SELECT below.root, c.id, below.depth + 1 FROM chats c
               JOIN below ON c.parent_chat_id = below.id
               WHERE below.depth < 32
           )
           SELECT below.root AS "root!: String",
                  MAX(r.questions_json IS NULL AND r.secret_json IS NULL) AS "prompt!: bool",
                  MAX(r.questions_json IS NOT NULL OR r.secret_json IS NOT NULL) AS "question!: bool"
           FROM below
           JOIN chat_turns t ON t.chat_id = below.id AND t.status = 'RUNNING'
           JOIN chat_permission_requests r ON r.turn_id = t.id AND r.decision IS NULL
           GROUP BY below.root"#,
        json,
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let id = row.root.parse().map_err(StoreError::corrupt)?;
            Ok((id, (row.prompt, row.question)))
        })
        .collect()
}

/// For each of `ids`, how many chats below it (delegated by it, or by them, up to 32 levels) have
/// a turn in flight. Chats with none below running are left out. One query for the whole page.
pub(crate) async fn running_below_in(
    conn: &mut SqliteConnection,
    ids: &[ChatId],
) -> Result<HashMap<ChatId, u32>, StoreError> {
    let json = serde_json::to_string(ids).map_err(StoreError::corrupt)?;
    let rows = sqlx::query!(
        r#"WITH RECURSIVE below (root, id, depth) AS (
               SELECT p.value, c.id, 1 FROM json_each(?1) p
               JOIN chats c ON c.parent_chat_id = p.value
               UNION
               SELECT below.root, c.id, below.depth + 1 FROM chats c
               JOIN below ON c.parent_chat_id = below.id
               WHERE below.depth < 32
           )
           SELECT below.root AS "root!: String", COUNT(DISTINCT below.id) AS "running!: i64"
           FROM below
           WHERE EXISTS (SELECT 1 FROM chat_turns t
                         WHERE t.chat_id = below.id
                           AND (t.status = 'RUNNING'
                                OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)))
           GROUP BY below.root"#,
        json,
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let id = row.root.parse().map_err(StoreError::corrupt)?;
            Ok((id, u32::try_from(row.running).map_err(StoreError::corrupt)?))
        })
        .collect()
}

/// What the chat needs from the user ([`ChatAttention::derive`]): whether a turn is in flight,
/// and whether its running turn, or a chat it delegated, waits on an open prompt or question.
pub(crate) async fn chat_attention_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<ChatAttention, StoreError> {
    let row = sqlx::query!(
        r#"SELECT
               EXISTS (SELECT 1 FROM chat_turns
                       WHERE chat_id = ?1
                         AND (status = 'RUNNING'
                              OR (status = 'QUEUED' AND job_id IS NOT NULL))) AS "in_flight!: bool",
               EXISTS (SELECT 1 FROM chat_permission_requests r
                       JOIN chat_turns t ON t.id = r.turn_id
                       WHERE t.chat_id = ?1 AND t.status = 'RUNNING' AND r.decision IS NULL
                         AND r.questions_json IS NULL AND r.secret_json IS NULL) AS "prompt!: bool",
               EXISTS (SELECT 1 FROM chat_permission_requests r
                       JOIN chat_turns t ON t.id = r.turn_id
                       WHERE t.chat_id = ?1 AND t.status = 'RUNNING' AND r.decision IS NULL
                         AND (r.questions_json IS NOT NULL
                              OR r.secret_json IS NOT NULL)) AS "question!: bool""#,
        chat_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    let id: ChatId = chat_id.parse().map_err(StoreError::corrupt)?;
    let (below_prompt, below_question) = waiting_below_in(conn, &[id])
        .await?
        .remove(&id)
        .unwrap_or_default();
    Ok(ChatAttention::derive(
        row.in_flight || below_prompt || below_question,
        row.prompt || below_prompt,
        row.question || below_question,
    ))
}

/// Whether the chat is a native subagent's thread (OT plan 95d8cd91).
pub(crate) async fn chat_is_native_in(
    conn: &mut SqliteConnection,
    chat_id: &str,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COALESCE((SELECT native_subagent FROM chats WHERE id = ?1), 0) AS "native!: bool""#,
        chat_id,
    )
    .fetch_one(conn)
    .await?)
}

/// Settle an open turn on `conn`, and move the chat's `updated_at`. When an automation run wraps the
/// turn, it settles in the same transaction, and its change is returned for the caller to publish
/// once the transaction commits.
async fn settle_turn_in(
    secrets: &crate::LiveSecrets,
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
    status: TurnStatus,
    outcome: Option<&str>,
    cost_usd: Option<f64>,
) -> Result<(ChatTurn, Option<EntityChanged>), StoreError> {
    let id = turn.id.to_string();
    let chat_id = turn.chat_id.to_string();
    let outcome = outcome.map(|outcome| without_secrets(secrets, turn.chat_id, outcome));
    let outcome = outcome.as_deref();
    let status_text = status.as_str();
    let now = UnixMillis::now().0;
    sqlx::query!(
        "UPDATE chat_turns SET status = ?2, outcome = ?3, cost_usd = ?4, finished_at = ?5
         WHERE id = ?1",
        id,
        status_text,
        outcome,
        cost_usd,
        now,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE chats SET updated_at = ?2 WHERE id = ?1",
        chat_id,
        now
    )
    .execute(&mut *conn)
    .await?;
    // A native subagent's turn is not news: its parent's turn is (OT plan 95d8cd91).
    if !chat_is_native_in(conn, &chat_id).await? {
        crate::events::record_feed(
            conn,
            &ot_api::FeedItem::TurnSettled {
                chat_id: turn.chat_id,
                turn_id: turn.id,
                status,
                outcome: outcome.map(str::to_owned),
            },
            UnixMillis(now),
        )
        .await?;
    }
    let run_change = crate::automation_runs::settle_run_in(conn, turn, status, outcome).await?;
    let turn = get_turn_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("turn"))?;
    Ok((turn, run_change))
}

/// Insert a chat on `conn`, active (`updated_at` = now). `automation_id` marks a chat an automation made.
pub(crate) async fn insert_chat_in(
    conn: &mut SqliteConnection,
    new: &NewChat,
    automation_id: Option<&str>,
    parent_chat_id: Option<&str>,
    plan_id: Option<&str>,
) -> Result<Chat, StoreError> {
    let id = new.id.unwrap_or_else(ChatId::new_v7).to_string();
    let access = new.access.as_str();
    let targets = targets_json(&new.targets)?;
    let now = UnixMillis::now().0;
    sqlx::query!(
        "INSERT INTO chats (id, title, title_set_by_user, driver, model, effort, access,
                            targets, automation_id, parent_chat_id, plan_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?11, ?12, ?10, ?10)",
        id,
        new.title,
        new.title_set_by_user,
        new.driver,
        new.model,
        new.effort,
        access,
        targets,
        automation_id,
        now,
        parent_chat_id,
        plan_id,
    )
    .execute(&mut *conn)
    .await?;
    get_chat_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("chat"))
}

impl Store {
    /// Create a chat. A chat is created active: not pinned, not deleted, `updated_at` = now.
    pub async fn create_chat(&self, new: NewChat) -> Result<Chat, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let chat = insert_chat_in(&mut conn, &new, None, None, None).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Create a chat that works in `folder`, which is no repository's ([`Chat::own_folder`]).
    pub async fn create_chat_in_folder(
        &self,
        new: NewChat,
        folder: &str,
    ) -> Result<Chat, StoreError> {
        if !new.targets.is_empty() {
            return Err(StoreError::Invalid(
                "a chat in a folder of its own takes no targets".to_owned(),
            ));
        }
        let mut tx = self.begin().await?;
        let id = insert_chat_in(&mut tx, &new, None, None, None).await?.id;
        let key = id.to_string();
        sqlx::query!(
            "UPDATE chats SET thread_folder = ?2 WHERE id = ?1",
            key,
            folder
        )
        .execute(&mut *tx)
        .await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.publish_chat_changed(id).await;
        Ok(chat)
    }

    /// The thread folders of every chat that is not deleted, archived ones included.
    pub async fn thread_folders_in_use(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT DISTINCT thread_folder AS "folder!" FROM chats
               WHERE thread_folder IS NOT NULL AND deleted_at IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Create a chat that `parent`'s agent delegated (plan 01a2344c). Refused when the parent is
    /// unknown or deleted.
    pub async fn create_child_chat(
        &self,
        new: NewChat,
        parent: ChatId,
    ) -> Result<Chat, StoreError> {
        let parent_key = parent.to_string();
        let mut tx = self.begin().await?;
        let parent_chat = get_chat_in(&mut tx, &parent_key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        if parent_chat.deleted_at.is_some() {
            return Err(StoreError::Invalid("the parent chat is deleted".to_owned()));
        }
        let new = NewChat {
            title: without_secrets(&self.secrets, parent, &new.title).into_owned(),
            ..new
        };
        let chat = insert_chat_in(&mut tx, &new, None, Some(&parent_key), None).await?;
        self.secrets.inherit(chat.id, parent);
        // What a script's agent delegates belongs to the script's run too.
        let chat = match parent_chat.command_run_id {
            Some(run) => {
                let child_key = chat.id.to_string();
                crate::command_runs::link_chat_in(&mut tx, &child_key, &run.to_string()).await?;
                get_chat_in(&mut tx, &child_key)
                    .await?
                    .ok_or(StoreError::NotFound("chat"))?
            }
            None => chat,
        };
        // The child starts in its parent's group, once (a pinned or ungrouped parent gives none;
        // moving the parent later leaves the child where it is).
        let chat = match parent_chat.group_id.filter(|_| !parent_chat.pinned) {
            Some(group) => {
                let group = group.to_string();
                let child_key = chat.id.to_string();
                sqlx::query!(
                    "UPDATE chats SET group_id = ?2 WHERE id = ?1",
                    child_key,
                    group
                )
                .execute(&mut *tx)
                .await?;
                get_chat_in(&mut tx, &child_key)
                    .await?
                    .ok_or(StoreError::NotFound("chat"))?
            }
            None => chat,
        };
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Create a chat that belongs to `plan`. Refused when the plan is unknown.
    pub async fn create_plan_chat(&self, new: NewChat, plan: PlanId) -> Result<Chat, StoreError> {
        let plan_key = plan.to_string();
        let mut tx = self.begin().await?;
        let known = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!: i64" FROM plans WHERE id = ?1"#,
            plan_key
        )
        .fetch_optional(&mut *tx)
        .await?;
        if known.is_none() {
            return Err(StoreError::NotFound("plan"));
        }
        let chat = insert_chat_in(&mut tx, &new, None, None, Some(&plan_key)).await?;
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// The newest chat of `plan` that is not soft-deleted, with its running flag; None when the
    /// plan has none. Archived chats count: the plan's one chat stays its chat.
    pub async fn get_plan_chat_item(
        &self,
        plan: PlanId,
    ) -> Result<Option<ChatListItem>, StoreError> {
        let plan_key = plan.to_string();
        let id = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE plan_id = ?1 AND deleted_at IS NULL
               ORDER BY created_at DESC, id DESC LIMIT 1"#,
            plan_key,
        )
        .fetch_optional(&self.pool)
        .await?;
        match id {
            Some(id) => {
                self.get_chat_item(id.parse().map_err(StoreError::corrupt)?)
                    .await
            }
            None => Ok(None),
        }
    }

    /// Every chat below `chat`: its children, theirs, and so on (plan 01a2344c), soft-deleted
    /// ones included, nearest first.
    pub async fn descendant_chats(&self, chat: ChatId) -> Result<Vec<ChatId>, StoreError> {
        let key = chat.to_string();
        let ids = sqlx::query_scalar!(
            r#"WITH RECURSIVE below (id, depth) AS (
                   SELECT id, 1 FROM chats WHERE parent_chat_id = ?1 AND native_subagent = 0
                   UNION
                   SELECT c.id, below.depth + 1 FROM chats c JOIN below ON c.parent_chat_id = below.id
                   WHERE below.depth < 32 AND c.native_subagent = 0
               )
               SELECT id AS "id!: String" FROM below GROUP BY id ORDER BY MIN(depth), id"#,
            key,
        )
        .fetch_all(&self.pool)
        .await?;
        ids.into_iter()
            .filter(|id| *id != key)
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .collect()
    }

    /// The chats below `chat` with a turn in flight.
    pub async fn running_descendants(&self, chat: ChatId) -> Result<Vec<ChatId>, StoreError> {
        let mut running = Vec::new();
        let mut conn = self.pool.acquire().await?;
        for id in self.descendant_chats(chat).await? {
            if chat_running_in(&mut conn, &id.to_string()).await? {
                running.push(id);
            }
        }
        Ok(running)
    }

    /// The most `chat` may allow: the lowest access of the chats above it (plan 01a2344c), and of
    /// what the automations allow whose command runs started it or one of those (C10 of plan
    /// 735b50a9). None when neither limits it. A cycle or a very deep chain stops the walk.
    pub async fn access_ceiling(&self, chat: ChatId) -> Result<Option<AccessCeiling>, StoreError> {
        const MAX_DEPTH: usize = 32;
        let mut conn = self.pool.acquire().await?;
        let mut ceiling: Option<AccessCeiling> = None;
        let mut next = Some(chat);
        let mut seen = Vec::new();
        while let Some(id) = next {
            if seen.contains(&id) || seen.len() > MAX_DEPTH {
                break;
            }
            let Some(found) = get_chat_in(&mut conn, &id.to_string()).await? else {
                break;
            };
            if !seen.is_empty() {
                ceiling = AccessCeiling::lower(
                    ceiling,
                    Some(AccessCeiling {
                        access: found.access,
                        automation: None,
                    }),
                );
            }
            if let Some(run) = found.command_run_id {
                let of_run = crate::command_runs::run_ceiling_in(&mut conn, run).await?;
                ceiling = AccessCeiling::lower(ceiling, of_run);
            }
            seen.push(id);
            next = found.parent_chat_id;
        }
        Ok(ceiling)
    }

    /// The chats `parent`'s agent delegated, oldest first, soft-deleted ones left out, each with
    /// its state (plan 01a2344c).
    pub async fn child_chats(&self, parent: ChatId) -> Result<Vec<ChatChild>, StoreError> {
        let parent_key = parent.to_string();
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE parent_chat_id = ?1 AND deleted_at IS NULL AND native_subagent = 0
               ORDER BY created_at, id"#,
            parent_key,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        let mut children = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(chat) = get_chat_in(&mut conn, &id).await? else {
                continue;
            };
            let attention = chat_attention_in(&mut conn, &id).await?;
            let latest = sqlx::query!(
                r#"SELECT status AS "status!", outcome FROM chat_turns
                   WHERE chat_id = ?1 AND rewound_by IS NULL ORDER BY seq DESC LIMIT 1"#,
                id,
            )
            .fetch_optional(&mut *conn)
            .await?;
            let (status, outcome) = match latest {
                Some(row) => (
                    Some(
                        row.status
                            .parse::<TurnStatus>()
                            .map_err(StoreError::corrupt)?,
                    ),
                    row.outcome,
                ),
                None => (None, None),
            };
            let state = ChildState::derive(attention, status);
            children.push(ChatChild {
                item: ChatListItem {
                    chat,
                    running: attention != ChatAttention::Idle,
                    attention,
                    detail: ChatRowDetail::default(),
                },
                state,
                outcome: outcome.filter(|_| !state.is_active()),
            });
        }
        Ok(children)
    }

    /// A chat by id, soft-deleted or not.
    pub async fn get_chat(&self, id: ChatId) -> Result<Option<Chat>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_chat_in(&mut conn, &id.to_string()).await
    }

    /// How many chats the thread list's Active tab holds with no filter: not deleted and not
    /// archived, snoozed and settled ones included (as [`Store::count_chat_states`] counts `active`).
    pub async fn count_chats(&self) -> Result<u32, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64" FROM chats
               WHERE deleted_at IS NULL AND archived_at IS NULL AND native_subagent = 0
                 AND (command_run_id IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = 'needs_you'))"#
        )
        .fetch_one(&self.pool)
        .await?;
        u32::try_from(count).map_err(StoreError::corrupt)
    }

    /// One page of a chat list, by `view`, leaving out soft-deleted chats: [`Store::query_chats`]
    /// with the default sort and no filter. Keyset paging from `after` (the previous page's
    /// `next`), at most `limit` long.
    pub async fn page_chats(
        &self,
        after: Option<ChatPageKey>,
        limit: u32,
        view: ChatListView,
    ) -> Result<ChatPageRows, StoreError> {
        self.query_chats(ChatPageQuery {
            after,
            limit,
            view,
            ..ChatPageQuery::default()
        })
        .await
    }

    /// One page of a chat list for `query`, leaving out soft-deleted chats. Keyset paging from
    /// `query.after` (the previous page's `next`), at most `query.limit` long.
    ///
    /// - `Active`: neither snoozed, settled nor archived; pinned first, then by the sort
    ///   (`updated` means the later of `updated_at` and `woke_at`), then id.
    /// - `Snoozed`: by the sort (`updated` means soonest wake first, those with no wake time
    ///   last), then id; pin ignored.
    /// - `Settled`: by the sort (`updated` means `settled_at`), then id; pin ignored.
    /// - `Archived`: by the sort, then id; pin ignored.
    ///
    /// A chat a command run's script started (C11 of plan 735b50a9) is in no view unless it needs
    /// the user; `chat_list`'s `is_hidden` in `app-core` says the same of a live change.
    ///
    /// `state` keeps the chats in that derived state (the `chat_states` view), `title` those it is
    /// part of (case-insensitive for ASCII): the title, or a branch, pull request or project name
    /// in `chat_find_terms` (migration 0130), `project_id` those working in a repository
    /// of that project (by the chat's checkouts). Filtering and sorting happen here, not over
    /// loaded rows, because the list pages: a client holding one page cannot know what the next
    /// ones hold.
    ///
    /// A chat that moves between page loads can repeat or be skipped only if it was pinned, ran a
    /// turn, was snoozed, woke or was settled meanwhile, which is the order the user sees changing.
    pub async fn query_chats(&self, query: ChatPageQuery) -> Result<ChatPageRows, StoreError> {
        let ChatPageQuery {
            after,
            limit,
            view,
            state,
            title,
            project_id,
            repository_id,
            sort,
        } = query;
        let view_name = match view {
            ChatListView::Active => "active",
            ChatListView::Snoozed => "snoozed",
            ChatListView::Settled => "settled",
            ChatListView::Archived => "archived",
        };
        let state = state.map(ChatState::as_str);
        let title = crate::plans::title_pattern(title.as_deref());
        let project_id = project_id.map(|id| id.to_string());
        let repository_id = repository_id.map(|id| id.to_string());
        // No key starts before every row: the pin rank is 0 or 1 and no id sorts above "~".
        let (mut after_pin, mut after_at, mut after_title, mut after_id) =
            (2_i64, i64::MAX, None::<String>, "~".to_owned());
        match (&after, sort) {
            (Some(ChatPageKey::At(pinned, at, id)), ChatSort::Updated | ChatSort::Created) => {
                // The query orders by the negated wake time, to keep every key descending.
                let at = if view == ChatListView::Snoozed && sort == ChatSort::Updated {
                    at.0.saturating_neg()
                } else {
                    at.0
                };
                (after_pin, after_at, after_id) = (i64::from(*pinned), at, id.to_string());
            }
            (Some(ChatPageKey::Title(pinned, title, id)), ChatSort::Title) => {
                (after_pin, after_title, after_id) =
                    (i64::from(*pinned), Some(title.clone()), id.to_string());
            }
            (Some(_), _) => {
                return Err(StoreError::Invalid(
                    "the page key is of another sort".to_owned(),
                ));
            }
            (None, _) => {}
        }
        // One row more than asked for says whether there is a next page.
        let fetch = i64::from(limit) + 1;
        let limit = usize::try_from(limit).map_err(StoreError::corrupt)?;
        let mut tx = self.pool.begin().await?;
        let rows = match sort {
            ChatSort::Updated => {
                sqlx::query_as!(
                    ChatRow,
                    r#"SELECT id AS "id!", title AS "title!",
                          title_set_by_user AS "title_set_by_user!: bool",
                          pinned AS "pinned!: bool", pin_order, driver AS "driver!", model, effort,
                          access AS "access!", targets AS "targets!", thread_folder,
                          (SELECT s.session_id FROM chat_sessions s WHERE s.chat_id = chats.id AND s.driver = chats.driver
                           ORDER BY s.seq DESC LIMIT 1) AS "resume_session_id?: String",
                          automation_id,
                          deleted_at, archived_at, settled_at, settled_by, snoozed_at, snoozed_until, woke_at, resume_at, auto_settle AS "auto_settle!: bool", browser AS "browser!: bool", browser_profile_id, devices AS "devices!: bool", unread AS "unread!: bool", forked_from_chat_id, parent_chat_id, command_run_id, native_subagent AS "native_subagent!: bool", plan_id, group_id,
                          created_at AS "created_at!", updated_at AS "updated_at!"
                   FROM chats
                       WHERE deleted_at IS NULL AND native_subagent = 0
                         AND (command_run_id IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = 'needs_you'))
                         AND (CASE ?5
                                WHEN 'archived' THEN archived_at IS NOT NULL
                                WHEN 'settled' THEN archived_at IS NULL AND settled_at IS NOT NULL
                                WHEN 'snoozed' THEN archived_at IS NULL AND snoozed_at IS NOT NULL
                                ELSE archived_at IS NULL AND settled_at IS NULL AND snoozed_at IS NULL END)
                         AND (?6 IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = ?6))
                         AND (?7 IS NULL OR title LIKE ?7 ESCAPE '\' OR EXISTS (
                               SELECT 1 FROM chat_find_terms f
                               WHERE f.chat_id = chats.id AND f.term LIKE ?7 ESCAPE '\'))
                         AND (?8 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               JOIN project_repositories pr ON pr.repository_id = k.repository_id
                               WHERE pr.project_id = ?8))
                         AND (?9 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               WHERE k.repository_id = ?9))
                         AND ((CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END), (CASE ?5
                                WHEN 'active' THEN max(updated_at, coalesce(woke_at, 0))
                                WHEN 'snoozed' THEN -coalesce(snoozed_until, 9223372036854775807)
                                WHEN 'settled' THEN settled_at
                                ELSE updated_at END), id) < (?1, ?2, ?3)
                       ORDER BY (CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END) DESC, (CASE ?5
                                WHEN 'active' THEN max(updated_at, coalesce(woke_at, 0))
                                WHEN 'snoozed' THEN -coalesce(snoozed_until, 9223372036854775807)
                                WHEN 'settled' THEN settled_at
                                ELSE updated_at END) DESC, id DESC
                       LIMIT ?4"#,
                    after_pin,
                    after_at,
                    after_id,
                    fetch,
                    view_name,
                    state,
                    title,
                    project_id,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
            ChatSort::Created => {
                sqlx::query_as!(
                    ChatRow,
                    r#"SELECT id AS "id!", title AS "title!",
                          title_set_by_user AS "title_set_by_user!: bool",
                          pinned AS "pinned!: bool", pin_order, driver AS "driver!", model, effort,
                          access AS "access!", targets AS "targets!", thread_folder,
                          (SELECT s.session_id FROM chat_sessions s WHERE s.chat_id = chats.id AND s.driver = chats.driver
                           ORDER BY s.seq DESC LIMIT 1) AS "resume_session_id?: String",
                          automation_id,
                          deleted_at, archived_at, settled_at, settled_by, snoozed_at, snoozed_until, woke_at, resume_at, auto_settle AS "auto_settle!: bool", browser AS "browser!: bool", browser_profile_id, devices AS "devices!: bool", unread AS "unread!: bool", forked_from_chat_id, parent_chat_id, command_run_id, native_subagent AS "native_subagent!: bool", plan_id, group_id,
                          created_at AS "created_at!", updated_at AS "updated_at!"
                   FROM chats
                       WHERE deleted_at IS NULL AND native_subagent = 0
                         AND (command_run_id IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = 'needs_you'))
                         AND (CASE ?5
                                WHEN 'archived' THEN archived_at IS NOT NULL
                                WHEN 'settled' THEN archived_at IS NULL AND settled_at IS NOT NULL
                                WHEN 'snoozed' THEN archived_at IS NULL AND snoozed_at IS NOT NULL
                                ELSE archived_at IS NULL AND settled_at IS NULL AND snoozed_at IS NULL END)
                         AND (?6 IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = ?6))
                         AND (?7 IS NULL OR title LIKE ?7 ESCAPE '\' OR EXISTS (
                               SELECT 1 FROM chat_find_terms f
                               WHERE f.chat_id = chats.id AND f.term LIKE ?7 ESCAPE '\'))
                         AND (?8 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               JOIN project_repositories pr ON pr.repository_id = k.repository_id
                               WHERE pr.project_id = ?8))
                         AND (?9 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               WHERE k.repository_id = ?9))
                         AND ((CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END), created_at, id) < (?1, ?2, ?3)
                       ORDER BY (CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END) DESC, created_at DESC, id DESC
                       LIMIT ?4"#,
                    after_pin,
                    after_at,
                    after_id,
                    fetch,
                    view_name,
                    state,
                    title,
                    project_id,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
            ChatSort::Title => {
                sqlx::query_as!(
                    ChatRow,
                    r#"SELECT id AS "id!", title AS "title!",
                          title_set_by_user AS "title_set_by_user!: bool",
                          pinned AS "pinned!: bool", pin_order, driver AS "driver!", model, effort,
                          access AS "access!", targets AS "targets!", thread_folder,
                          (SELECT s.session_id FROM chat_sessions s WHERE s.chat_id = chats.id AND s.driver = chats.driver
                           ORDER BY s.seq DESC LIMIT 1) AS "resume_session_id?: String",
                          automation_id,
                          deleted_at, archived_at, settled_at, settled_by, snoozed_at, snoozed_until, woke_at, resume_at, auto_settle AS "auto_settle!: bool", browser AS "browser!: bool", browser_profile_id, devices AS "devices!: bool", unread AS "unread!: bool", forked_from_chat_id, parent_chat_id, command_run_id, native_subagent AS "native_subagent!: bool", plan_id, group_id,
                          created_at AS "created_at!", updated_at AS "updated_at!"
                   FROM chats
                       WHERE deleted_at IS NULL AND native_subagent = 0
                         AND (command_run_id IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = 'needs_you'))
                         AND (CASE ?5
                                WHEN 'archived' THEN archived_at IS NOT NULL
                                WHEN 'settled' THEN archived_at IS NULL AND settled_at IS NOT NULL
                                WHEN 'snoozed' THEN archived_at IS NULL AND snoozed_at IS NOT NULL
                                ELSE archived_at IS NULL AND settled_at IS NULL AND snoozed_at IS NULL END)
                         AND (?6 IS NULL OR id IN (SELECT chat_id FROM chat_states WHERE state = ?6))
                         AND (?7 IS NULL OR title LIKE ?7 ESCAPE '\' OR EXISTS (
                               SELECT 1 FROM chat_find_terms f
                               WHERE f.chat_id = chats.id AND f.term LIKE ?7 ESCAPE '\'))
                         AND (?8 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               JOIN project_repositories pr ON pr.repository_id = k.repository_id
                               WHERE pr.project_id = ?8))
                         AND (?9 IS NULL OR EXISTS (
                               SELECT 1 FROM json_each(chats.targets) j
                               JOIN repository_checkouts k ON k.id = j.value
                               WHERE k.repository_id = ?9))
                         AND (?1 > (CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END) OR ((CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END) = ?1 AND (lower(title), id) > (lower(?2), ?3)))
                       ORDER BY (CASE WHEN ?5 = 'active' THEN pinned ELSE 0 END) DESC, lower(title) ASC, id ASC
                       LIMIT ?4"#,
                    after_pin,
                    after_title,
                    after_id,
                    fetch,
                    view_name,
                    state,
                    title,
                    project_id,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
        };
        tx.commit().await?;
        let mut items = rows
            .into_iter()
            .map(Chat::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        self.fill_pull_requests(&mut items).await?;
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|chat| {
                let pinned = view == ChatListView::Active && chat.pinned;
                match sort {
                    ChatSort::Updated => {
                        let at = match view {
                            ChatListView::Active => chat.listed_at(),
                            ChatListView::Snoozed => chat.snoozed_until.unwrap_or(NEVER_WAKES),
                            ChatListView::Settled => chat.settled_at.unwrap_or(chat.updated_at),
                            ChatListView::Archived => chat.updated_at,
                        };
                        ChatPageKey::At(pinned, at, chat.id)
                    }
                    ChatSort::Created => ChatPageKey::At(pinned, chat.created_at, chat.id),
                    ChatSort::Title => ChatPageKey::Title(pinned, chat.title.clone(), chat.id),
                }
            })
        } else {
            None
        };
        Ok(ChatPageRows { items, next })
    }

    /// How many chats each tab of the thread list holds, under the title, project and repository
    /// filters (as [`Store::query_chats`]):
    /// everything not archived, the derived states and the snoozed among those, and the archived ones. Deleted
    /// chats are never counted.
    pub async fn count_chat_states(
        &self,
        title: Option<&str>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> Result<ChatCounts, StoreError> {
        let title = crate::plans::title_pattern(title);
        let project_id = project_id.map(|id| id.to_string());
        let repository_id = repository_id.map(|id| id.to_string());
        let row = sqlx::query!(
            r#"SELECT
                   COALESCE(SUM(c.archived_at IS NULL), 0) AS "active!: i64",
                   COALESCE(SUM(c.archived_at IS NULL AND s.state = 'needs_you'), 0) AS "needs_you!: i64",
                   COALESCE(SUM(c.archived_at IS NULL AND s.state = 'working'), 0) AS "working!: i64",
                   COALESCE(SUM(c.archived_at IS NULL AND s.state = 'to_review'), 0) AS "to_review!: i64",
                   COALESCE(SUM(c.archived_at IS NULL AND s.state = 'idle'), 0) AS "idle!: i64",
                   COALESCE(SUM(c.archived_at IS NULL AND c.snoozed_at IS NOT NULL), 0) AS "snoozed!: i64",
                   COALESCE(SUM(c.archived_at IS NOT NULL), 0) AS "archived!: i64"
               FROM chats c
               JOIN chat_states s ON s.chat_id = c.id
               WHERE c.deleted_at IS NULL AND c.native_subagent = 0
                 AND (c.command_run_id IS NULL OR s.state = 'needs_you')
                 AND (?1 IS NULL OR c.title LIKE ?1 ESCAPE '\' OR EXISTS (
                       SELECT 1 FROM chat_find_terms f
                       WHERE f.chat_id = c.id AND f.term LIKE ?1 ESCAPE '\'))
                 AND (?2 IS NULL OR EXISTS (
                       SELECT 1 FROM json_each(c.targets) j
                       JOIN repository_checkouts k ON k.id = j.value
                       JOIN project_repositories pr ON pr.repository_id = k.repository_id
                       WHERE pr.project_id = ?2))
                 AND (?3 IS NULL OR EXISTS (
                       SELECT 1 FROM json_each(c.targets) j
                       JOIN repository_checkouts k ON k.id = j.value
                       WHERE k.repository_id = ?3))"#,
            title,
            project_id,
            repository_id,
        )
        .fetch_one(&self.pool)
        .await?;
        let count = |n: i64| u32::try_from(n).map_err(StoreError::corrupt);
        Ok(ChatCounts {
            active: count(row.active)?,
            needs_you: count(row.needs_you)?,
            working: count(row.working)?,
            to_review: count(row.to_review)?,
            idle: count(row.idle)?,
            snoozed: count(row.snoozed)?,
            archived: count(row.archived)?,
        })
    }

    /// Chats with their running flag, attention and row detail (the latest turn's end, the line
    /// about what the agent is doing or asking, and where it works), in the order given.
    pub async fn chat_items(&self, chats: Vec<Chat>) -> Result<Vec<ChatListItem>, StoreError> {
        let ids: Vec<ChatId> = chats.iter().map(|chat| chat.id).collect();
        let attentions = self.chat_attentions(&ids).await?;
        let mut details = self.chat_row_details(&chats, &attentions).await?;
        Ok(chats
            .into_iter()
            .map(|chat| {
                let attention = attentions.get(&chat.id).copied().unwrap_or_default();
                ChatListItem {
                    running: attention != ChatAttention::Idle,
                    attention,
                    detail: details.remove(&chat.id).unwrap_or_default(),
                    chat,
                }
            })
            .collect())
    }

    /// The derived row detail of each of `chats`: three set queries (latest turn, place, open
    /// requests) and one lookup per working chat for its latest tool call.
    async fn chat_row_details(
        &self,
        chats: &[Chat],
        attentions: &HashMap<ChatId, ChatAttention>,
    ) -> Result<HashMap<ChatId, ChatRowDetail>, StoreError> {
        if chats.is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<ChatId> = chats.iter().map(|chat| chat.id).collect();
        let json = serde_json::to_string(&ids).map_err(StoreError::corrupt)?;
        let mut conn = self.pool.acquire().await?;
        let mut details: HashMap<ChatId, ChatRowDetail> = HashMap::new();
        let mut outcomes: HashMap<ChatId, Option<String>> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT t.chat_id AS "chat_id!", t.status AS "status!", t.outcome
               FROM chat_turns t
               WHERE t.chat_id IN (SELECT value FROM json_each(?1)) AND t.kind = 'prompt'
                 AND t.seq = (SELECT MAX(m.seq) FROM chat_turns m
                              WHERE m.chat_id = t.chat_id AND m.kind = 'prompt'
                                AND m.rewound_by IS NULL)"#,
            json,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            let id: ChatId = row.chat_id.parse().map_err(StoreError::corrupt)?;
            let status: TurnStatus = row.status.parse().map_err(StoreError::corrupt)?;
            details.entry(id).or_default().latest_turn = Some(status);
            outcomes.insert(id, row.outcome);
        }
        for row in sqlx::query!(
            r#"SELECT c.id AS "id!", k.branch,
                      COALESCE((SELECT p.name FROM project_repositories pr
                                JOIN projects p ON p.id = pr.project_id
                                WHERE pr.repository_id = k.repository_id
                                ORDER BY p.name COLLATE NOCASE, p.id LIMIT 1), r.name) AS "project?: String",
                      (SELECT p.id FROM project_repositories pr
                       JOIN projects p ON p.id = pr.project_id
                       WHERE pr.repository_id = k.repository_id
                       ORDER BY p.name COLLATE NOCASE, p.id LIMIT 1) AS "project_id?: String"
               FROM chats c
               JOIN repository_checkouts k ON k.id = json_extract(c.targets, '$[0]')
               JOIN repositories r ON r.id = k.repository_id
               WHERE c.id IN (SELECT value FROM json_each(?1))"#,
            json,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            let id: ChatId = row.id.parse().map_err(StoreError::corrupt)?;
            details.entry(id).or_default().place = Some(ChatPlace {
                project: row.project,
                project_id: row
                    .project_id
                    .map(|id| id.parse().map_err(StoreError::corrupt))
                    .transpose()?,
                branch: row.branch,
            });
        }
        // The oldest open request of each chat that waits: a question or a secret for NeedsInput, else a tool
        // prompt. A chat that only waits on a delegated child has none of its own.
        type Ask = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let mut asks: HashMap<ChatId, Ask> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT t.chat_id AS "chat_id!", r.tool AS "tool!", r.input_json AS "input_json!",
                      r.description, r.blocked_path, r.questions_json, r.secret_json
               FROM chat_permission_requests r
               JOIN chat_turns t ON t.id = r.turn_id
               WHERE t.chat_id IN (SELECT value FROM json_each(?1))
                 AND t.status = 'RUNNING' AND r.decision IS NULL
               ORDER BY r.requested_at, r.request_id"#,
            json,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            let id: ChatId = row.chat_id.parse().map_err(StoreError::corrupt)?;
            let wants_question = attentions.get(&id) == Some(&ChatAttention::NeedsInput);
            if wants_question != (row.questions_json.is_some() || row.secret_json.is_some()) {
                continue;
            }
            asks.entry(id).or_insert((
                row.tool,
                row.input_json,
                row.description,
                row.blocked_path,
                row.questions_json,
                row.secret_json,
            ));
        }
        let running_below = running_below_in(&mut conn, &ids).await?;
        drop(conn);
        let unreviewed = self.unreviewed_counts(&json).await?;
        let mut conn = self.pool.acquire().await?;
        for chat in chats {
            let attention = attentions.get(&chat.id).copied().unwrap_or_default();
            let detail = details.entry(chat.id).or_default();
            detail.running_below = running_below.get(&chat.id).copied().unwrap_or(0);
            detail.unreviewed_files = unreviewed.get(&chat.id).copied().unwrap_or(0);
            let outcome = outcomes.remove(&chat.id).flatten();
            detail.activity = match attention {
                ChatAttention::NeedsInput | ChatAttention::NeedsApproval => Some(
                    asks.remove(&chat.id)
                        .map_or_else(ChatActivity::waiting_on_a_child, |ask| {
                            let (
                                tool,
                                input_json,
                                description,
                                blocked_path,
                                questions_json,
                                secret_json,
                            ) = ask;
                            if let Some(secret) = secret_json {
                                let ask =
                                    serde_json::from_str::<crate::domain::SecretAsk>(&secret).ok();
                                ChatActivity::secret(ask.as_ref().map_or("", |ask| &ask.name))
                            } else if let Some(questions) = questions_json {
                                let first = serde_json::from_str::<Vec<crate::domain::Question>>(
                                    &questions,
                                )
                                .ok()
                                .and_then(|questions| questions.into_iter().next());
                                ChatActivity::question(first.as_ref().map_or("", |q| &q.question))
                            } else {
                                let input = serde_json::from_str(&input_json).unwrap_or_default();
                                ChatActivity::approval(
                                    &tool,
                                    &input,
                                    description.as_deref(),
                                    blocked_path.as_deref(),
                                )
                            }
                        }),
                ),
                ChatAttention::Working => {
                    let payload = sqlx::query_scalar!(
                        r#"SELECT payload AS "payload!" FROM chat_events
                           WHERE chat_id = ?1 AND kind = 'toolCall'
                           ORDER BY id DESC LIMIT 1"#,
                        chat.id.to_string(),
                    )
                    .fetch_optional(&mut *conn)
                    .await?;
                    payload
                        .as_deref()
                        .and_then(|payload| serde_json::from_str::<serde_json::Value>(payload).ok())
                        .and_then(|event| {
                            Some(ChatActivity::tool(
                                event.get("name")?.as_str()?,
                                event.get("input")?,
                            ))
                        })
                }
                ChatAttention::Idle => {
                    ChatActivity::outcome(detail.latest_turn, outcome.as_deref())
                }
            };
        }
        Ok(details)
    }

    /// Set each chat's `pull_requests` and `pending_repository_ids` from one query each.
    async fn fill_pull_requests(&self, chats: &mut [Chat]) -> Result<(), StoreError> {
        if chats.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = chats.iter().map(|chat| chat.id.to_string()).collect();
        let ids = serde_json::to_string(&ids).map_err(StoreError::corrupt)?;
        let mut conn = self.pool.acquire().await?;
        for (chat_id, pull_request) in
            crate::chat_pull_requests::pull_requests_of(&mut conn, &ids).await?
        {
            if let Some(chat) = chats.iter_mut().find(|chat| chat.id.to_string() == chat_id) {
                chat.pull_requests.push(pull_request);
            }
        }
        let found: Vec<String> = chats.iter().map(|chat| chat.id.to_string()).collect();
        for (chat_id, import) in imports_of(&mut conn, &found).await? {
            if let Some(chat) = chats.iter_mut().find(|chat| chat.id.to_string() == chat_id) {
                chat.imported = Some(Box::new(import));
            }
        }
        for (chat_id, repository_id) in
            crate::chat_pending_repositories::pending_ids_of(&mut conn, &ids).await?
        {
            if let Some(chat) = chats.iter_mut().find(|chat| chat.id.to_string() == chat_id) {
                chat.pending_repository_ids.push(repository_id);
            }
        }
        Ok(())
    }

    /// Rename a chat; the title is the user's from now on. Leaves `updated_at` alone.
    pub async fn rename_chat(&self, id: ChatId, title: &str) -> Result<Chat, StoreError> {
        let title = without_secrets(&self.secrets, id, title);
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let renamed = sqlx::query!(
            "UPDATE chats SET title = ?2, title_set_by_user = 1 WHERE id = ?1",
            id,
            title,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, renamed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Set the title derived from the first prompt, unless the user has named the chat; returns
    /// the chat either way. Leaves `updated_at` alone.
    pub async fn set_derived_title(&self, id: ChatId, title: &str) -> Result<Chat, StoreError> {
        let title = without_secrets(&self.secrets, id, title);
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        sqlx::query!(
            "UPDATE chats SET title = ?2 WHERE id = ?1 AND title_set_by_user = 0",
            id,
            title,
        )
        .execute(&mut *conn)
        .await?;
        let chat = get_chat_in(&mut conn, &id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Replace a chat's title with a generated one, and count it as generated, but only while the
    /// chat is still named as it was (`was_title`, set by the user or not as `was_by_user`): a
    /// rename made since wins. Returns the chat either way. Leaves `updated_at` alone.
    pub async fn replace_title_if_unchanged(
        &self,
        id: ChatId,
        was_title: &str,
        was_by_user: bool,
        title: &str,
    ) -> Result<Chat, StoreError> {
        let title = without_secrets(&self.secrets, id, title);
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        sqlx::query!(
            "UPDATE chats SET title = ?4, title_set_by_user = 0
             WHERE id = ?1 AND title = ?2 AND title_set_by_user = ?3",
            id,
            was_title,
            was_by_user,
            title,
        )
        .execute(&mut *conn)
        .await?;
        let chat = get_chat_in(&mut conn, &id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Pin or unpin a chat. Pinning takes the chat out of its group (a chat is pinned or grouped,
    /// never both); unpinning leaves it ungrouped. Pinning a settled chat reactivates
    /// it; a snoozed one stays snoozed. Leaves `updated_at` alone.
    pub async fn pin_chat(&self, id: ChatId, pinned: bool) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET pinned = ?2, group_id = CASE WHEN ?2 THEN NULL ELSE group_id END,
                              pin_order = CASE WHEN NOT ?2 THEN NULL
                                               WHEN pinned = 1 AND pin_order IS NOT NULL THEN pin_order
                                               ELSE (SELECT COALESCE(MIN(p.pin_order), 1000) - 1000
                                                     FROM chats p WHERE p.pinned = 1) END,
                              unsettled_at = CASE WHEN ?2 AND settled_at IS NOT NULL THEN ?3
                                                  ELSE unsettled_at END,
                              settled_at = CASE WHEN ?2 THEN NULL ELSE settled_at END,
                              settled_by = CASE WHEN ?2 THEN NULL ELSE settled_by END
             WHERE id = ?1",
            id,
            pinned,
            now,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Put the pinned chats in the order of `ids`: `pin_order` becomes 1000, 2000, … in that order.
    /// Ids that are unknown, repeated or no longer pinned are skipped, and pinned chats left out
    /// follow in their existing order, so a client with a stale list cannot lose or scramble a pin
    /// it has not seen. Returns the pinned chats' ids in their new order. Leaves `updated_at`
    /// alone; each chat whose place changed is sent on the list stream.
    pub async fn reorder_pinned_chats(&self, ids: &[ChatId]) -> Result<Vec<ChatId>, StoreError> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query!(
            r#"SELECT id AS "id!", pin_order FROM chats
               WHERE pinned = 1 AND deleted_at IS NULL AND archived_at IS NULL
               ORDER BY pin_order IS NULL, pin_order, updated_at DESC, id DESC"#
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut existing: Vec<(ChatId, Option<i64>)> = Vec::with_capacity(rows.len());
        for row in rows {
            existing.push((row.id.parse().map_err(StoreError::corrupt)?, row.pin_order));
        }
        let mut ordered = Vec::with_capacity(existing.len());
        for id in ids {
            if let Some(at) = existing.iter().position(|(known, _)| known == id) {
                ordered.push(existing.remove(at));
            }
        }
        ordered.append(&mut existing);
        let mut changed = Vec::new();
        let mut step = 0;
        for (id, current) in &ordered {
            step += 1000;
            if *current != Some(step) {
                let key = id.to_string();
                sqlx::query!("UPDATE chats SET pin_order = ?2 WHERE id = ?1", key, step)
                    .execute(&mut *tx)
                    .await?;
                changed.push(*id);
            }
        }
        tx.commit().await?;
        for id in changed {
            self.publish_chat_changed(id).await;
        }
        Ok(ordered.into_iter().map(|(id, _)| id).collect())
    }

    /// Soft-delete a chat (a no-op when it already is). Leaves `updated_at` alone.
    pub async fn delete_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            // A deleted thread never resumes, nor after a restore.
            "UPDATE chats SET deleted_at = COALESCE(deleted_at, ?2), resume_at = NULL WHERE id = ?1",
            id,
            now,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        // Its agent's own subagents go with it (OT plan 95d8cd91).
        sqlx::query!(
            "UPDATE chats SET deleted_at = COALESCE(deleted_at, ?2)
             WHERE parent_chat_id = ?1 AND native_subagent = 1",
            id,
            now,
        )
        .execute(&mut *conn)
        .await?;
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Undo a soft delete. Leaves `updated_at` alone, so the chat returns to its place.
    pub async fn restore_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET deleted_at = NULL WHERE id = ?1", id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        sqlx::query!(
            "UPDATE chats SET deleted_at = NULL WHERE parent_chat_id = ?1 AND native_subagent = 1",
            id,
        )
        .execute(&mut *conn)
        .await?;
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Archive a chat (a no-op when it already is), clearing `settled_at` and the snooze: the three
    /// never overlap. Leaves `updated_at` alone. A running chat may be archived.
    pub async fn archive_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET archived_at = COALESCE(archived_at, ?2),
                              settled_at = NULL, settled_by = NULL,
                              snoozed_at = NULL, snoozed_until = NULL, resume_at = NULL
             WHERE id = ?1",
            id,
            now,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        sqlx::query!(
            "UPDATE chats SET archived_at = COALESCE(archived_at, ?2)
             WHERE parent_chat_id = ?1 AND native_subagent = 1",
            id,
            now,
        )
        .execute(&mut *conn)
        .await?;
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Bring an archived chat back to the active list. Leaves `updated_at` alone.
    pub async fn unarchive_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET archived_at = NULL WHERE id = ?1", id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        sqlx::query!(
            "UPDATE chats SET archived_at = NULL WHERE parent_chat_id = ?1 AND native_subagent = 1",
            id,
        )
        .execute(&mut *conn)
        .await?;
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Settle a chat: out of the active list into the settled one, `settled_by` recording who.
    /// Unpins it, ends its snooze and keeps its group. Settling an archived or deleted chat is refused (`NotFound`). A no-op when it is
    /// already settled (the first `settled_at` and `settled_by` stay). Leaves `updated_at` alone.
    ///
    /// Going from active to settled is recorded for [`Store::due_settles`], here and in the
    /// other settles ([`Store::rest_chat_since`], [`Store::auto_settle_chat`] and an automation run
    /// that ended with nothing to report).
    pub async fn settle_chat(&self, id: ChatId, by: ChatSettledBy) -> Result<Chat, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let chat = settle_in(&mut conn, id, by).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Bring a settled chat back to the active list. Leaves `updated_at` alone.
    pub async fn unsettle_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let chat = unsettle_in(&mut conn, id).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Snooze a chat until `until`, or with `None` until something else wakes it: out of the active
    /// list into the snoozed one. Ends a settle, keeps the pin and the group, and cancels nothing: a
    /// running turn goes on. Snoozing a snoozed chat changes its wake time. `Invalid` when `until`
    /// is not in the future; an archived or deleted chat is refused (`NotFound`). Leaves
    /// `updated_at` alone.
    pub async fn snooze_chat(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
    ) -> Result<Chat, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let chat = snooze_in(&mut conn, id, until).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Wake a snoozed chat for the user (a no-op for any other): back to the active list, in its old
    /// place. Recorded in `unsettled_at`, so the auto-settle sweep gives it a fresh idle period;
    /// `woke_at` is only for a snooze that ran out. Leaves `updated_at` and `unread` alone.
    pub async fn wake_chat(&self, id: ChatId) -> Result<Chat, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let chat = wake_in(&mut conn, id).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Settle, unsettle, snooze or wake a chat as the user asked at `since`, which may be a while ago
    /// (the app was offline). Refused ([`Refusal::ChatActiveSince`](crate::Refusal)) when a turn was
    /// sent, started or ended, or the chat was settled, reactivated, snoozed or woken, after
    /// `since`. A chat that already is as asked is returned as it is, so a repeat whose first
    /// answer was lost changes nothing. An archived or deleted chat is `NotFound`.
    pub async fn rest_chat_since(
        &self,
        id: ChatId,
        rest: ChatRest,
        since: UnixMillis,
    ) -> Result<Chat, StoreError> {
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let chat = get_chat_in(&mut tx, &key)
            .await?
            .filter(|chat| chat.archived_at.is_none() && chat.deleted_at.is_none())
            .ok_or(StoreError::NotFound("chat"))?;
        if rest.holds(&chat) {
            return Ok(chat);
        }
        let since = since.0;
        let active = sqlx::query_scalar!(
            r#"SELECT max(c.updated_at, coalesce(c.settled_at, 0), coalesce(c.unsettled_at, 0),
                          coalesce(c.snoozed_at, 0), coalesce(c.woke_at, 0)) > ?2
                      OR EXISTS (SELECT 1 FROM chat_turns t
                                 WHERE t.chat_id = c.id
                                   AND max(t.created_at, coalesce(t.started_at, 0),
                                           coalesce(t.finished_at, 0)) > ?2) AS "active!: bool"
               FROM chats c WHERE c.id = ?1"#,
            key,
            since,
        )
        .fetch_one(&mut *tx)
        .await?;
        if active {
            return Err(crate::error::Refusal::ChatActiveSince { chat_id: id }.into());
        }
        let chat = match rest {
            ChatRest::Settle => settle_in(&mut tx, id, ChatSettledBy::User).await?,
            ChatRest::Unsettle => unsettle_in(&mut tx, id).await?,
            ChatRest::Snooze(until) => snooze_in(&mut tx, id, until).await?,
            ChatRest::Wake => wake_in(&mut tx, id).await?,
        };
        tx.commit().await?;
        self.publish_chat_changed(id).await;
        Ok(chat)
    }

    /// Wake every chat whose wake time is at or before `now`, and return them. One conditional
    /// UPDATE, so a chat woken, snoozed again or deleted meanwhile is left as it is. Each becomes
    /// unread with `woke_at` = `now`, which puts it on top of the active list; `updated_at` stays.
    pub async fn wake_due_chats(&self, now: UnixMillis) -> Result<Vec<Chat>, StoreError> {
        let now = now.0;
        let mut tx = self.begin().await?;
        let ids = sqlx::query_scalar!(
            r#"UPDATE chats SET snoozed_at = NULL, snoozed_until = NULL, unread = 1, woke_at = ?1
               WHERE deleted_at IS NULL AND snoozed_until IS NOT NULL AND snoozed_until <= ?1
               RETURNING id AS "id!""#,
            now,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut chats = Vec::with_capacity(ids.len());
        for id in &ids {
            chats.extend(get_chat_in(&mut tx, id).await?);
        }
        tx.commit().await?;
        for chat in &chats {
            self.publish_chat_changed(chat.id).await;
        }
        Ok(chats)
    }

    /// The earliest wake time of a snoozed chat, which may have passed; `None` when none has one.
    pub async fn next_wake(&self) -> Result<Option<UnixMillis>, StoreError> {
        let next = sqlx::query_scalar!(
            r#"SELECT MIN(snoozed_until) AS "next?: i64" FROM chats
               WHERE deleted_at IS NULL AND snoozed_until IS NOT NULL"#
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(next.map(UnixMillis))
    }

    /// Turn the browser toolset on or off for this chat. Leaves `updated_at` alone.
    pub async fn set_chat_browser(&self, id: ChatId, browser: bool) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET browser = ?2 WHERE id = ?1", id, browser)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Let this chat's agent use devices, or stop it. Leaves `updated_at` alone.
    pub async fn set_chat_devices(&self, id: ChatId, devices: bool) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET devices = ?2 WHERE id = ?1", id, devices)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Allow or stop the auto-settle sweep settling this chat. Leaves `updated_at` alone.
    pub async fn set_chat_auto_settle(
        &self,
        id: ChatId,
        auto_settle: bool,
    ) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET auto_settle = ?2 WHERE id = ?1",
            id,
            auto_settle
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// The sweep's settle, one conditional UPDATE so nothing that changed since the candidate query
    /// is overridden: it settles only a chat that is still not deleted, archived, settled or snoozed, not
    /// pinned, with `auto_settle` on and no turn running (the test of `chat_running_in`). With
    /// `idle_cutoff` (the idle pass) it also needs `updated_at`, `unsettled_at` and `woke_at` all
    /// before it; without (the pull-request pass) it needs the last two unset or no later than the latest
    /// linked pull request's `created_at`. `None` when it skipped the chat. Leaves `updated_at` alone.
    pub async fn auto_settle_chat(
        &self,
        id: ChatId,
        by: ChatSettledBy,
        idle_cutoff: Option<UnixMillis>,
    ) -> Result<Option<Chat>, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let by = by.as_str();
        let cutoff = idle_cutoff.map(|cutoff| cutoff.0);
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET settled_at = ?2, settle_due_at = ?2, settled_by = ?3, pinned = 0,
                              pin_order = NULL
             WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL
               AND snoozed_at IS NULL
               AND pinned = 0 AND auto_settle = 1
               AND NOT EXISTS (SELECT 1 FROM chat_turns
                               WHERE chat_id = chats.id
                                 AND (status = 'RUNNING'
                                      OR (status = 'QUEUED' AND job_id IS NOT NULL)))
               AND NOT EXISTS (WITH RECURSIVE below (id, depth) AS (
                                   SELECT k.id, 1 FROM chats k WHERE k.parent_chat_id = chats.id
                                   UNION
                                   SELECT k.id, below.depth + 1 FROM chats k
                                   JOIN below ON k.parent_chat_id = below.id
                                   WHERE below.depth < 32
                               )
                               SELECT 1 FROM below
                               JOIN chat_turns d ON d.chat_id = below.id
                                AND (d.status = 'RUNNING'
                                     OR (d.status = 'QUEUED' AND d.job_id IS NOT NULL)))
               AND CASE WHEN ?4 IS NOT NULL
                        THEN max(updated_at, coalesce(unsettled_at, 0), coalesce(woke_at, 0)) < ?4
                        ELSE max(coalesce(unsettled_at, 0), coalesce(woke_at, 0))
                             <= coalesce((SELECT max(created_at)
                                          FROM chat_pull_requests
                                          WHERE chat_id = chats.id), 0)
                   END",
            id,
            now,
            by,
            cutoff,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if changed == 0 {
            return Ok(None);
        }
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(Some(chat))
    }

    /// Chats the idle sweep may settle: active (not deleted, snoozed, settled or archived), not pinned,
    /// `auto_settle` on, no turn running or running-queued (the same test as a busy chat: a
    /// `RUNNING` turn, or a `QUEUED` one with a job), and idle since before `cutoff`:
    /// `updated_at`, `unsettled_at` (when the chat was last brought back) and `woke_at` (when its
    /// snooze last ran out) are all older. Oldest
    /// first, at most `limit`.
    pub async fn idle_settle_candidates(
        &self,
        cutoff: UnixMillis,
        limit: u32,
    ) -> Result<Vec<ChatId>, StoreError> {
        let cutoff = cutoff.0;
        let limit = i64::from(limit);
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL
                 AND snoozed_at IS NULL
                 AND native_subagent = 0
                 AND pinned = 0 AND auto_settle = 1
                 AND max(updated_at, coalesce(unsettled_at, 0), coalesce(woke_at, 0)) < ?1
                 AND NOT EXISTS (SELECT 1 FROM chat_turns
                                 WHERE chat_id = chats.id
                                   AND (status = 'RUNNING'
                                        OR (status = 'QUEUED' AND job_id IS NOT NULL)))
                 AND NOT EXISTS (WITH RECURSIVE below (id, depth) AS (
                                     SELECT k.id, 1 FROM chats k WHERE k.parent_chat_id = chats.id
                                     UNION
                                     SELECT k.id, below.depth + 1 FROM chats k
                                     JOIN below ON k.parent_chat_id = below.id
                                     WHERE below.depth < 32
                                 )
                                 SELECT 1 FROM below
                                 JOIN chat_turns d ON d.chat_id = below.id
                                  AND (d.status = 'RUNNING'
                                       OR (d.status = 'QUEUED' AND d.job_id IS NOT NULL)))
               ORDER BY updated_at, id
               LIMIT ?2"#,
            cutoff,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        ids.iter()
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .collect()
    }

    /// Chats the pull-request sweep must check: active, `auto_settle` on and holding at least one
    /// pull request, leaving out a chat brought back (`unsettled_at`, `woke_at`) after its latest
    /// pull request was linked: that merged pull request is old news to them, and the chat stays
    /// active until a newer pull request is linked. Whether a pull request merged is the caller's to find out, and so is leaving
    /// out a chat with a running turn (a PR chat is a candidate however recently it ran). Each
    /// chat carries its `pull_requests`. Oldest first, at most `limit`.
    pub async fn pr_settle_candidates(&self, limit: u32) -> Result<Vec<Chat>, StoreError> {
        let limit = i64::from(limit);
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chats
               WHERE deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL
                 AND snoozed_at IS NULL
                 AND native_subagent = 0
                 AND auto_settle = 1
                 AND EXISTS (SELECT 1 FROM chat_pull_requests WHERE chat_id = chats.id)
                 AND max(coalesce(unsettled_at, 0), coalesce(woke_at, 0))
                     <= (SELECT max(created_at) FROM chat_pull_requests
                         WHERE chat_id = chats.id)
               ORDER BY updated_at, id
               LIMIT ?1"#,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        let mut chats = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(chat) = get_chat_in(&mut conn, &id).await? {
                chats.push(chat);
            }
        }
        Ok(chats)
    }

    /// Set or clear the chat's unread flag. Leaves `updated_at` alone.
    pub async fn set_chat_unread(&self, id: ChatId, unread: bool) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!("UPDATE chats SET unread = ?2 WHERE id = ?1", id, unread)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// The driver session a forked chat's first turn forks from, until that turn's session has
    /// started. `None` for any other chat.
    pub async fn chat_fork_session(&self, id: ChatId) -> Result<Option<String>, StoreError> {
        let id = id.to_string();
        Ok(
            sqlx::query_scalar!("SELECT fork_session_id FROM chats WHERE id = ?1", id)
                .fetch_optional(&self.pool)
                .await?
                .flatten(),
        )
    }

    /// Fork a chat: a new chat with the source's driver, model, effort, access and targets, titled
    /// `Fork of <title>`, that copies the source's settled turns and their stored events (new
    /// ids, same order) and holds the source's driver session as `fork_session_id` for its first
    /// turn to fork. Refused (`Invalid`) when the source has no `resume_session_id`. Turns that
    /// are `QUEUED` or `RUNNING` are not copied.
    pub async fn fork_chat(&self, source: ChatId) -> Result<Chat, StoreError> {
        self.fork_chat_as(source, true).await
    }

    /// Fork a chat whose agent cannot fork, or has no session to: the same copy as
    /// [`Store::fork_chat`], with no session to fork. The fork's first turn starts a new agent
    /// session that carries the thread's handoff history. Refused (`Invalid`) when the source has
    /// no settled turn to carry.
    pub async fn fork_chat_with_history(&self, source: ChatId) -> Result<Chat, StoreError> {
        self.fork_chat_as(source, false).await
    }

    async fn fork_chat_as(&self, source: ChatId, native: bool) -> Result<Chat, StoreError> {
        let source_id = source.to_string();
        let mut tx = self.begin().await?;
        let src = get_chat_in(&mut tx, &source_id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        let session = if native {
            let Some(session) = src.resume_session_id.clone() else {
                return Err(StoreError::Invalid(
                    "the chat has no session to fork yet".to_owned(),
                ));
            };
            Some(session)
        } else {
            None
        };
        let new_id = ChatId::new_v7();
        let new_key = new_id.to_string();
        // The fork's agent knows what this one's was told.
        self.secrets.inherit(new_id, source);
        let title = format!("Fork of {}", src.title);
        let access = src.access.as_str();
        let targets = targets_json(&src.targets)?;
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO chats (id, title, title_set_by_user, driver, model, effort, access,
                                targets, thread_folder, forked_from_chat_id, fork_session_id,
                                created_at, updated_at)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            new_key,
            title,
            src.driver,
            src.model,
            src.effort,
            access,
            targets,
            src.thread_folder,
            source_id,
            session,
            now,
        )
        .execute(&mut *tx)
        .await?;

        crate::chat_pull_requests::copy_pull_requests_in(&mut tx, &source_id, &new_key).await?;

        // Settled turns, copied under new ids with no job (the source's jobs stay its own).
        let mut turn_ids: Vec<(String, String)> = Vec::new();
        let old_turns = sqlx::query_as!(
            TurnRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!",
                      model, effort, access AS "access!", targets AS "targets!",
                      status AS "status!", job_id, outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
               FROM chat_turns
               WHERE chat_id = ?1 AND status NOT IN ('QUEUED', 'RUNNING') AND rewound_by IS NULL
               ORDER BY seq"#,
            source_id,
        )
        .fetch_all(&mut *tx)
        .await?;
        if !native && old_turns.is_empty() {
            return Err(StoreError::Invalid(
                "the chat has no turns to carry into a fork yet".to_owned(),
            ));
        }
        let last_seq = old_turns.iter().map(|turn| turn.seq).max().unwrap_or(0);
        let secret_paths = SecretPaths::of(&mut tx, &source_id).await?;
        for mut turn in old_turns {
            secret_paths.hide(&mut turn.prompt);
            if let Some(outcome) = &mut turn.outcome {
                secret_paths.hide(outcome);
            }
            let new_turn = ChatTurnId::new_v7().to_string();
            sqlx::query!(
                "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                                         status, outcome, cost_usd, created_at, started_at,
                                         finished_at, cancel_requested_at, agent_account_id,
                                         subject_plan_id, subject_task_id, kind,
                                         app_sent)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, ?18, ?19, ?20)",
                new_turn,
                new_key,
                turn.seq,
                turn.prompt,
                turn.model,
                turn.effort,
                turn.access,
                turn.targets,
                turn.status,
                turn.outcome,
                turn.cost_usd,
                turn.created_at,
                turn.started_at,
                turn.finished_at,
                turn.cancel_requested_at,
                turn.agent_account_id,
                turn.subject_plan_id,
                turn.subject_task_id,
                turn.kind,
                turn.app_sent,
            )
            .execute(&mut *tx)
            .await?;
            turn_ids.push((turn.id, new_turn));
        }
        // Their events, in the source's order, so the copies' ids sort the same way.
        let old_events = sqlx::query_as!(
            EventRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", turn_id, kind AS "kind!",
                      payload AS "payload!", at AS "at!"
               FROM chat_events
               WHERE chat_id = ?1 AND turn_id IS NOT NULL
               ORDER BY id"#,
            source_id,
        )
        .fetch_all(&mut *tx)
        .await?;
        for event in old_events {
            let Some(old_turn) = event.turn_id.as_deref() else {
                continue;
            };
            let Some((_, new_turn)) = turn_ids.iter().find(|(old, _)| old == old_turn) else {
                continue;
            };
            let mut payload: serde_json::Value =
                serde_json::from_str(&event.payload).map_err(StoreError::corrupt)?;
            if let Some(turn) = payload
                .get_mut("turn")
                .and_then(|turn| turn.as_object_mut())
            {
                turn.insert("id".to_owned(), new_turn.clone().into());
                turn.insert("chatId".to_owned(), new_key.clone().into());
                if turn.contains_key("jobId") {
                    turn.insert("jobId".to_owned(), serde_json::Value::Null);
                }
            }
            if let Some(slot) = payload.get_mut("turnId") {
                *slot = new_turn.clone().into();
            }
            secret_paths.hide_in(&mut payload);
            let payload = event_payload(&self.secrets, &new_key, &payload);
            sqlx::query!(
                "INSERT INTO chat_events (chat_id, turn_id, kind, payload, at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                new_key,
                new_turn,
                event.kind,
                payload,
                event.at,
            )
            .execute(&mut *tx)
            .await?;
        }
        // The fork's two sessions: an empty one that ended as the fork, so the divider says which
        // kind it was, and the open one the first turn runs in. Neither has a driver session id:
        // a native fork's first turn forks `fork_session_id` into one, and a fork through the
        // handoff starts a fresh one.
        let reason = if native {
            AgentSessionEnd::Forked
        } else {
            AgentSessionEnd::ForkedWithHistory
        };
        let reason = reason.as_str();
        sqlx::query!(
            "INSERT INTO chat_sessions (chat_id, seq, after_turn_seq, started_at, ended_at,
                                        end_reason, driver)
             VALUES (?1, 1, 0, ?2, ?2, ?3, ?4)",
            new_key,
            now,
            reason,
            src.driver,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO chat_sessions (chat_id, seq, after_turn_seq, started_at, driver)
             VALUES (?1, 2, ?2, ?3, ?4)",
            new_key,
            last_seq,
            now,
            src.driver,
        )
        .execute(&mut *tx)
        .await?;
        let chat = get_chat_in(&mut tx, &new_key)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Append a turn at the end of the chat (`seq` = last + 1), `QUEUED`. With `enqueue`, its
    /// `chat_turn` job is written in the same transaction and set as `job_id`; without, it waits
    /// for [`Store::enqueue_turn_job`]. Does not touch `updated_at`: that moves when the turn
    /// starts.
    pub async fn append_turn(&self, new: NewChatTurn) -> Result<ChatTurn, StoreError> {
        let mut tx = self.begin().await?;
        let turn = append_turn_in(&self.secrets, &mut tx, &new, new.enqueue, None).await?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;
        tx.commit().await?;
        self.wake_jobs();
        self.chat_hub.publish_event(event);
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// `chat.send`: append a turn that runs now when no turn of the chat is in flight (its job is
    /// written, as with `enqueue`), and waits `QUEUED` behind the running one otherwise. The
    /// decision and the write are one transaction, so two sends cannot both run now. `new.enqueue`
    /// is ignored.
    pub async fn send_chat_turn(&self, new: NewChatTurn) -> Result<ChatTurn, StoreError> {
        self.send_turn(new, None, false, None, None).await
    }

    /// `chat.send` to an existing chat: record `update` (the composer's settings, and a switch to
    /// another agent when it names one) and send `new`, all in one transaction, so a send that is
    /// refused or fails leaves the chat as it was. A switch is refused (`Invalid`) while a turn of
    /// the chat is in flight, before anything is written; it ends the open session as `switched`
    /// and begins one under the new driver, as [`Store::switch_agent_session`] does. With
    /// `app_sent` the prompt is an agent's; with `goal` it begins a `/goal` of that many turns.
    pub async fn send_chat_turn_with_settings(
        &self,
        new: NewChatTurn,
        update: &ChatSettingsUpdate<'_>,
        app_sent: bool,
        goal: Option<u32>,
    ) -> Result<ChatTurn, StoreError> {
        self.send_turn(new, None, app_sent, goal, Some(update))
            .await
    }

    /// [`Self::send_chat_turn`] for a `/goal`: the prompt is the criteria of the chat's new goal,
    /// which this turn is the first of, with at most `limit` turns. In a new worktree when
    /// `worktree` asks for one.
    pub async fn send_goal_turn(
        &self,
        new: NewChatTurn,
        worktree: Option<&WorktreeRequest>,
        limit: u32,
    ) -> Result<ChatTurn, StoreError> {
        let json = worktree
            .map(|worktree| serde_json::to_string(worktree).map_err(StoreError::corrupt))
            .transpose()?;
        self.send_turn(new, json.as_deref(), false, Some(limit), None)
            .await
    }

    /// [`Self::send_chat_turn`] for a prompt an agent wrote (a delegation, an agent's send).
    pub async fn send_app_chat_turn(&self, new: NewChatTurn) -> Result<ChatTurn, StoreError> {
        self.send_turn(new, None, true, None, None).await
    }

    /// [`Self::send_chat_turn`] for a turn that runs in a new worktree (plan 01a2344c): the runner
    /// creates it when the turn starts and makes it the turn's and the chat's target.
    pub async fn send_chat_turn_in_worktree(
        &self,
        new: NewChatTurn,
        worktree: &WorktreeRequest,
    ) -> Result<ChatTurn, StoreError> {
        let json = serde_json::to_string(worktree).map_err(StoreError::corrupt)?;
        self.send_turn(new, Some(&json), false, None, None).await
    }

    /// [`Self::send_app_chat_turn`] for a turn that runs in a new worktree.
    pub async fn send_app_chat_turn_in_worktree(
        &self,
        new: NewChatTurn,
        worktree: &WorktreeRequest,
    ) -> Result<ChatTurn, StoreError> {
        let json = serde_json::to_string(worktree).map_err(StoreError::corrupt)?;
        self.send_turn(new, Some(&json), true, None, None).await
    }

    /// The prompts the user sent most recently in any thread, newest first. A deleted thread's are
    /// left out.
    pub async fn recent_sent_prompts(&self, limit: u32) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT prompt AS "prompt!: String" FROM (
                 SELECT t.prompt AS prompt, t.created_at AS at, t.id AS key
                 FROM chat_turns t JOIN chats c ON c.id = t.chat_id
                 WHERE t.app_sent = 0 AND t.kind = 'prompt' AND t.rewound_by IS NULL
                   AND c.deleted_at IS NULL
                 UNION ALL
                 SELECT json_extract(e.payload, '$.text'), e.at, ''
                 FROM chat_events e JOIN chats c ON c.id = e.chat_id
                 WHERE e.kind = 'steered' AND c.deleted_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM chat_turns h
                                   WHERE h.id = e.turn_id AND h.rewound_by IS NOT NULL)
               )
               ORDER BY at DESC, key DESC
               LIMIT ?1"#,
            limit,
        )
        .fetch_all(self.pool())
        .await?)
    }

    async fn send_turn(
        &self,
        new: NewChatTurn,
        worktree: Option<&str>,
        app_sent: bool,
        goal: Option<u32>,
        update: Option<&ChatSettingsUpdate<'_>>,
    ) -> Result<ChatTurn, StoreError> {
        let chat_id = new.chat_id.to_string();
        let mut tx = self.begin().await?;
        refuse_archived_in(&mut tx, &chat_id).await?;
        let now = UnixMillis::now().0;
        let busy = chat_running_in(&mut tx, &chat_id).await?;
        let mut session_event = None;
        if let Some(update) = update {
            if let Some(driver) = update.switch_to {
                if busy {
                    return Err(StoreError::Invalid(
                        "a turn is in flight; wait for it or cancel it first".to_owned(),
                    ));
                }
                let begun = sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM chat_turns WHERE chat_id = ?1)
                              OR EXISTS (SELECT 1 FROM chats WHERE id = ?1
                                         AND fork_session_id IS NOT NULL) AS "begun!: bool""#,
                    chat_id,
                )
                .fetch_one(&mut *tx)
                .await?;
                if begun {
                    // A session begun since an edit is one an undo could not put back.
                    crate::chat_edit::end_edit_undo_in(&mut tx, &chat_id).await?;
                    let (_, _, event) = crate::agent_sessions::next_agent_session_in(
                        &self.secrets,
                        &mut tx,
                        &chat_id,
                        AgentSessionEnd::Switched,
                        false,
                        None,
                        Some(driver),
                        None,
                    )
                    .await?;
                    session_event = Some(event);
                } else {
                    // Nothing was said yet, so there is no session to end or history to carry.
                    sqlx::query!(
                        "UPDATE chats SET driver = ?2 WHERE id = ?1",
                        chat_id,
                        driver
                    )
                    .execute(&mut *tx)
                    .await?;
                }
            }
            if update.browser_off {
                let browser = false;
                sqlx::query!(
                    "UPDATE chats SET browser = ?2 WHERE id = ?1",
                    chat_id,
                    browser
                )
                .execute(&mut *tx)
                .await?;
            }
            let access = update.access.as_str();
            let targets = targets_json(update.targets)?;
            let changed = sqlx::query!(
                "UPDATE chats SET model = ?2, effort = ?3, access = ?4, targets = ?5 WHERE id = ?1",
                chat_id,
                update.model,
                update.effort,
                access,
                targets,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if changed == 0 {
                return Err(StoreError::NotFound("chat"));
            }
        }
        let mut turn = append_turn_in(&self.secrets, &mut tx, &new, !busy, worktree).await?;
        if app_sent {
            mark_app_sent_in(&mut tx, &mut turn).await?;
        }
        let goal_events = match goal {
            Some(limit) => {
                crate::chat_goals::set_goal_in(&self.secrets, &mut tx, &mut turn, limit).await?
            }
            None => Vec::new(),
        };
        // A new user turn reactivates a settled or snoozed chat and counts as looking at it. It leaves an
        // archived chat archived: the service refuses a send to one. It also drops a pending resume
        // after a usage limit: the user carried on first (or this is that resume).
        sqlx::query!(
            "UPDATE chats SET unsettled_at = CASE WHEN settled_at IS NOT NULL
                                                      OR snoozed_at IS NOT NULL THEN ?2
                                                  ELSE unsettled_at END,
                              settled_at = NULL, settled_by = NULL,
                              snoozed_at = NULL, snoozed_until = NULL, unread = 0, resume_at = NULL
             WHERE id = ?1",
            chat_id,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;
        tx.commit().await?;
        self.wake_jobs();
        // In the order of their ids: a subscriber drops an event older than one it has had.
        for event in session_event.into_iter().chain(goal_events).chain([event]) {
            self.chat_hub.publish_event(event);
        }
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// Write the `chat_turn` job for a queued turn that has none (the queue's next turn, or
    /// "send now"). Refused unless the turn is `QUEUED` without a job.
    pub async fn enqueue_turn_job(&self, id: ChatTurnId) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let event = enqueue_turn_in(&self.secrets, &mut tx, &id).await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        tx.commit().await?;
        self.wake_jobs();
        self.chat_hub.publish_event(event);
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// A turn by id.
    pub async fn get_chat_turn(&self, id: ChatTurnId) -> Result<Option<ChatTurn>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_turn_in(&mut conn, &id.to_string()).await
    }

    /// Every turn of a chat, oldest first.
    pub async fn list_chat_turns(&self, chat_id: ChatId) -> Result<Vec<ChatTurn>, StoreError> {
        let chat_id = chat_id.to_string();
        let rows = sqlx::query_as!(
            TurnRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!",
                      model, effort, access AS "access!", targets AS "targets!",
                      status AS "status!", job_id, outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
               FROM chat_turns WHERE chat_id = ?1 AND rewound_by IS NULL ORDER BY seq"#,
            chat_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        turns_in(&mut conn, rows).await
    }

    /// The turn in flight, if any: `RUNNING`, or `QUEUED` with its job written (claimed soon).
    /// A caller deciding whether a new prompt runs now or waits asks this.
    pub async fn active_chat_turn(&self, chat_id: ChatId) -> Result<Option<ChatTurn>, StoreError> {
        let chat_id = chat_id.to_string();
        let rows = sqlx::query_as!(
            TurnRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!",
                      model, effort, access AS "access!", targets AS "targets!",
                      status AS "status!", job_id, outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
               FROM chat_turns
               WHERE chat_id = ?1
                 AND (status = 'RUNNING' OR (status = 'QUEUED' AND job_id IS NOT NULL))
               ORDER BY seq
               LIMIT 1"#,
            chat_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        Ok(turns_in(&mut conn, rows).await?.pop())
    }

    /// The oldest waiting turn (lowest `seq`) with no job yet: the queue is FIFO.
    pub async fn next_queued_turn(&self, chat_id: ChatId) -> Result<Option<ChatTurn>, StoreError> {
        let chat_id = chat_id.to_string();
        let rows = sqlx::query_as!(
            TurnRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!",
                      model, effort, access AS "access!", targets AS "targets!",
                      status AS "status!", job_id, outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
               FROM chat_turns
               WHERE chat_id = ?1 AND status = 'QUEUED' AND job_id IS NULL
               ORDER BY seq
               LIMIT 1"#,
            chat_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        Ok(turns_in(&mut conn, rows).await?.pop())
    }

    /// `QUEUED` to `RUNNING`: sets `started_at` and moves the chat's `updated_at`. The turn bills
    /// no known account; see [`Store::start_chat_turn_with_account`].
    pub async fn start_chat_turn(&self, id: ChatTurnId) -> Result<ChatTurn, StoreError> {
        self.start_chat_turn_with_account(id, None).await
    }

    /// [`Store::start_chat_turn`], stamping the turn with the account it bills: `account` is
    /// upserted into `agent_accounts` (an unseen one is added, a seen one has its last-seen time
    /// and fields refreshed) in the same transaction. `None` leaves the turn unattributed.
    pub async fn start_chat_turn_with_account(
        &self,
        id: ChatTurnId,
        account: Option<&AgentAccountIdentity>,
    ) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status != TurnStatus::Queued {
            return Err(StoreError::Invalid(format!(
                "a {} turn cannot start",
                turn.status
            )));
        }
        let account_id = match account {
            Some(identity) => Some(
                upsert_agent_account_in(&mut tx, identity)
                    .await?
                    .id
                    .to_string(),
            ),
            None => None,
        };
        sqlx::query!(
            "UPDATE chat_turns SET status = 'RUNNING', started_at = ?2, agent_account_id = ?3
             WHERE id = ?1",
            id,
            now,
            account_id,
        )
        .execute(&mut *tx)
        .await?;
        let chat_id = turn.chat_id.to_string();
        sqlx::query!(
            "UPDATE chats SET updated_at = ?2 WHERE id = ?1",
            chat_id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        let run_change = crate::automation_runs::start_run_in(&mut tx, &id).await?;
        tx.commit().await?;
        self.publish_changes(run_change);
        self.chat_hub.publish_event(event);
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// Stamp a turn that started unattributed with the account it bills, once the probe answers:
    /// `account` is upserted into `agent_accounts` and the turn points at it, in one transaction.
    /// The turn's status does not matter (one that already settled still billed that account), but
    /// a turn that already has an account keeps it. Returns the turn as it now is.
    pub async fn attach_chat_turn_account(
        &self,
        id: ChatTurnId,
        account: &AgentAccountIdentity,
    ) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.agent_account.is_some() {
            return Ok(turn);
        }
        let account_id = upsert_agent_account_in(&mut tx, account)
            .await?
            .id
            .to_string();
        sqlx::query!(
            "UPDATE chat_turns SET agent_account_id = ?2
             WHERE id = ?1 AND agent_account_id IS NULL",
            id,
            account_id,
        )
        .execute(&mut *tx)
        .await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        Ok(turn)
    }

    /// Settle an open turn as `status` (`COMPLETED`, `FAILED`, `CANCELLED` or `INTERRUPTED`, from
    /// `QUEUED` or `RUNNING`): sets `finished_at`, `outcome` and `cost_usd`, and moves the chat's
    /// `updated_at`. A settled turn never changes, so settling it again is refused.
    pub async fn finish_chat_turn(
        &self,
        id: ChatTurnId,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
    ) -> Result<ChatTurn, StoreError> {
        self.finish_chat_turn_reporting(id, status, outcome, cost_usd, None)
            .await
    }

    /// [`Self::finish_chat_turn`] for a turn that ran: `report` is what its chat's goal is judged
    /// by. The goal's next turn, when it calls for one, is written in the same transaction.
    pub async fn finish_chat_turn_reporting(
        &self,
        id: ChatTurnId,
        status: TurnStatus,
        outcome: Option<&str>,
        cost_usd: Option<f64>,
        report: Option<crate::TurnReport<'_>>,
    ) -> Result<ChatTurn, StoreError> {
        if !status.is_settled() {
            return Err(StoreError::Invalid(format!(
                "a turn cannot finish as {status}"
            )));
        }
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status.is_settled() {
            return Err(StoreError::Invalid(format!(
                "the turn is already {}",
                turn.status
            )));
        }
        let (turn, run_change) =
            settle_turn_in(&self.secrets, &mut tx, &turn, status, outcome, cost_usd).await?;
        // An automation run's limit follows the scheduler's policy instead.
        if status == TurnStatus::Failed && run_change.is_none() {
            crate::chat_resume::auto_resume_in(&mut tx, &turn, UnixMillis::now()).await?;
        }
        // A message the agent had not taken waits in the queue again.
        let released = crate::chat_steer::release_steers_in(&self.secrets, &mut tx, &id).await?;
        let (goal_events, goal_job) = crate::chat_goals::goal_after_settle_in(
            &self.secrets,
            &mut tx,
            &turn,
            status,
            outcome,
            report,
        )
        .await?;
        let chat_key = turn.chat_id.to_string();
        // A native subagent's thread is read-only and never asks for a look (OT plan 95d8cd91).
        let native = chat_is_native_in(&mut tx, &chat_key).await?;
        // Whatever the way it ended, there is something new to look at.
        if !native {
            sqlx::query!("UPDATE chats SET unread = 1 WHERE id = ?1", chat_key)
                .execute(&mut *tx)
                .await?;
        }
        // A turn that ends in an error needs the user, so it brings a settled or snoozed chat back,
        // and wakes the snoozed chats above it; one that finishes or is cancelled leaves them be.
        // `publish_turn_changed` below republishes every ancestor, the woken ones among them.
        if status == TurnStatus::Failed && !native {
            reactivate_in(&mut tx, turn.chat_id).await?;
            wake_ancestors_in(&mut tx, turn.chat_id).await?;
        }
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.publish_changes(run_change);
        self.chat_hub.clear_turn(turn.chat_id, turn.id);
        // In the order of their ids: a subscriber drops an event older than one it has had.
        for event in released.into_iter().chain(goal_events).chain([event]) {
            self.chat_hub.publish_event(event);
        }
        if goal_job {
            self.wake_jobs();
        }
        self.publish_turn_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// Change a turn that is still `QUEUED`; absent fields stay. Refused once it has started.
    pub async fn edit_queued_turn(
        &self,
        id: ChatTurnId,
        edit: TurnEdit,
    ) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status != TurnStatus::Queued {
            return Err(StoreError::Invalid(
                "only a queued turn can be edited".to_owned(),
            ));
        }
        refuse_steering(&turn)?;
        let prompt = edit.prompt.unwrap_or(turn.prompt);
        let prompt = without_secrets(&self.secrets, turn.chat_id, &prompt).into_owned();
        let model = edit.model.unwrap_or(turn.model);
        let effort = edit.effort.unwrap_or(turn.effort);
        let access = edit.access.unwrap_or(turn.access).as_str();
        let targets = targets_json(&edit.targets.unwrap_or(turn.targets))?;
        sqlx::query!(
            // What was composed no longer matches an edited prompt.
            "UPDATE chat_turns SET prompt = ?2, model = ?3, effort = ?4, access = ?5, targets = ?6,
                                   composed = CASE WHEN prompt = ?2 THEN composed END
             WHERE id = ?1",
            id,
            prompt,
            model,
            effort,
            access,
            targets,
        )
        .execute(&mut *tx)
        .await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        Ok(turn)
    }

    /// Delete a turn that is still `QUEUED`; returns it. Refused once it has started. A turn that
    /// already has a job leaves that job behind for the caller to cancel.
    pub async fn remove_queued_turn(&self, id: ChatTurnId) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status != TurnStatus::Queued {
            return Err(StoreError::Invalid(
                "only a queued turn can be removed".to_owned(),
            ));
        }
        refuse_steering(&turn)?;
        // An automation run waiting on this turn will never run: settle it before the turn goes.
        let run_change = crate::automation_runs::settle_run_in(
            &mut tx,
            &turn,
            TurnStatus::Cancelled,
            Some("removed from the queue"),
        )
        .await?;
        sqlx::query!("DELETE FROM chat_turns WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_REMOVED, &turn).await?;
        let goal_event =
            crate::chat_goals::goal_after_removal_in(&self.secrets, &mut tx, &turn).await?;
        tx.commit().await?;
        self.publish_changes(run_change);
        self.chat_hub.publish_event(event);
        if let Some(event) = goal_event {
            self.chat_hub.publish_event(event);
        }
        Ok(turn)
    }

    /// Append one event to a chat's history and publish it to subscribers once it is committed.
    /// `payload` is one complete `AgentEvent`, or a turn or queue change; text deltas are never
    /// stored. The returned `id` is the subscription cursor. A [`crate::KIND_TEXT`] event
    /// supersedes the buffered deltas of its turn.
    pub async fn append_chat_event(
        &self,
        chat_id: ChatId,
        turn_id: Option<ChatTurnId>,
        kind: &str,
        payload: &serde_json::Value,
    ) -> Result<ChatEvent, StoreError> {
        let chat_id = chat_id.to_string();
        let turn_id = turn_id.map(|id| id.to_string());
        let mut conn = self.pool.acquire().await?;
        let event = insert_chat_event_in(
            &self.secrets,
            &mut conn,
            &chat_id,
            turn_id.as_deref(),
            kind,
            payload,
        )
        .await?;
        self.chat_hub.publish_event(event.clone());
        Ok(event)
    }

    /// The `toolCall` event of turn `turn_id` whose call id is `call_id`, and its `toolResult` once
    /// there is one: what an MCP App of the call is resolved from (plan 01a2344c).
    pub async fn chat_tool_call(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: &str,
    ) -> Result<Option<(ChatEvent, Option<ChatEvent>)>, StoreError> {
        let chat_id = chat_id.to_string();
        let turn_id = turn_id.to_string();
        let rows = sqlx::query_as!(
            EventRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", turn_id, kind AS "kind!",
                      payload AS "payload!", at AS "at!"
               FROM chat_events
               WHERE chat_id = ?1 AND turn_id = ?2 AND kind IN ('toolCall', 'toolResult')
                 AND json_extract(payload, '$.id') = ?3
               ORDER BY id"#,
            chat_id,
            turn_id,
            call_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut call = None;
        let mut result = None;
        for row in rows {
            let event = ChatEvent::try_from(row)?;
            match event.kind.as_str() {
                "toolCall" if call.is_none() => call = Some(event),
                "toolResult" => result = Some(event),
                _ => {}
            }
        }
        Ok(call.map(|call| (call, result)))
    }

    /// Up to `limit` events of a chat with an id above `after`, oldest first. Pass 0 for all.
    pub async fn chat_events_after(
        &self,
        chat_id: ChatId,
        after: i64,
        limit: i64,
    ) -> Result<Vec<ChatEvent>, StoreError> {
        let chat_id = chat_id.to_string();
        sqlx::query_as!(
            EventRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", turn_id, kind AS "kind!",
                      payload AS "payload!", at AS "at!"
               FROM chat_events
               WHERE chat_id = ?1 AND id > ?2
               ORDER BY id
               LIMIT ?3"#,
            chat_id,
            after,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ChatEvent::try_from)
        .collect()
    }
}

impl Store {
    /// Ask the chat's in-flight turn to stop. A `RUNNING` turn gets `cancel_requested_at` (the
    /// first request's time is kept) and the runner, which polls it, kills the agent and settles
    /// the turn `CANCELLED`. A `QUEUED` turn whose job is written but not yet claimed is settled
    /// `CANCELLED` here, and the runner must skip its job when it finds the turn settled. `None`
    /// when no turn is in flight.
    pub async fn request_chat_cancel(
        &self,
        chat_id: ChatId,
    ) -> Result<Option<ChatTurn>, StoreError> {
        let chat = chat_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let active = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chat_turns
               WHERE chat_id = ?1
                 AND (status = 'RUNNING' OR (status = 'QUEUED' AND job_id IS NOT NULL))
               ORDER BY seq
               LIMIT 1"#,
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(id) = active else {
            return Ok(None);
        };
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let mut run_change = None;
        let mut goal_events = Vec::new();
        let turn = if turn.status == TurnStatus::Running {
            sqlx::query!(
                "UPDATE chat_turns SET cancel_requested_at = COALESCE(cancel_requested_at, ?2)
                 WHERE id = ?1",
                id,
                now,
            )
            .execute(&mut *tx)
            .await?;
            get_turn_in(&mut tx, &id)
                .await?
                .ok_or(StoreError::NotFound("turn"))?
        } else {
            let (turn, change) = settle_turn_in(
                &self.secrets,
                &mut tx,
                &turn,
                TurnStatus::Cancelled,
                Some("cancelled before it started"),
                None,
            )
            .await?;
            run_change = change;
            goal_events = crate::chat_goals::goal_after_settle_in(
                &self.secrets,
                &mut tx,
                &turn,
                TurnStatus::Cancelled,
                None,
                None,
            )
            .await?
            .0;
            // A delayed job (a run resuming after a usage limit) must not be left to fire later.
            if let Some(job) = turn.job_id {
                let job = job.to_string();
                sqlx::query!("DELETE FROM jobs WHERE id = ?1 AND status = 'QUEUED'", job)
                    .execute(&mut *tx)
                    .await?;
            }
            turn
        };
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.publish_changes(run_change);
        if turn.status.is_settled() {
            self.chat_hub.clear_turn(turn.chat_id, turn.id);
        }
        // In the order of their ids: a subscriber drops an event older than one it has had.
        for event in goal_events.into_iter().chain([event]) {
            self.chat_hub.publish_event(event);
        }
        self.publish_turn_changed(turn.chat_id).await;
        Ok(Some(turn))
    }

    /// Record the settings the chat's composer last used, so reopening it preselects them. Leaves
    /// `updated_at` alone.
    pub async fn update_chat_settings(
        &self,
        id: ChatId,
        model: Option<&str>,
        effort: Option<&str>,
        access: ChatAccess,
        targets: &[CheckoutId],
    ) -> Result<Chat, StoreError> {
        let id = id.to_string();
        let access = access.as_str();
        let targets = targets_json(targets)?;
        let mut conn = self.pool.acquire().await?;
        let changed = sqlx::query!(
            "UPDATE chats SET model = ?2, effort = ?3, access = ?4, targets = ?5 WHERE id = ?1",
            id,
            model,
            effort,
            access,
            targets,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        let chat = finish_chat_update(&mut conn, &id, changed).await?;
        drop(conn);
        self.publish_chat_changed(chat.id).await;
        Ok(chat)
    }

    /// Replace a turn's targets once they are known: an automation turn that runs in a new worktree
    /// only learns its checkout when it starts. A chat with no targets of its own (the one an
    /// automation made for this run) takes them too, so a follow-up opens in the same folder.
    pub async fn set_turn_targets(
        &self,
        id: ChatTurnId,
        targets: &[CheckoutId],
    ) -> Result<ChatTurn, StoreError> {
        self.set_turn_targets_in_folder(id, targets, None).await
    }

    /// [`Self::set_turn_targets`] for a turn that got several worktrees in a thread folder (OT
    /// plan a2a61f62, decision 8): the chat that takes the targets takes the folder with them,
    /// and the agent's working directory from then on.
    pub async fn set_turn_targets_in_folder(
        &self,
        id: ChatTurnId,
        targets: &[CheckoutId],
        thread_folder: Option<&str>,
    ) -> Result<ChatTurn, StoreError> {
        let id = id.to_string();
        let json = targets_json(targets)?;
        let mut tx = self.begin().await?;
        let changed = sqlx::query!("UPDATE chat_turns SET targets = ?2 WHERE id = ?1", id, json)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("turn"));
        }
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let chat_id = turn.chat_id.to_string();
        sqlx::query!(
            "UPDATE chats SET targets = ?2, thread_folder = ?3 WHERE id = ?1 AND targets = '[]'",
            chat_id,
            json,
            thread_folder,
        )
        .execute(&mut *tx)
        .await?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_UPDATED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(turn.chat_id).await;
        Ok(turn)
    }

    /// The chat thread a checkout belongs to: the oldest chat with a thread folder whose targets
    /// list it, with every one of its target checkouts (OT plan a2a61f62, decision 8). `None` for
    /// a checkout no thread chat lists. Cleanup removes a thread's worktrees as one unit.
    pub async fn thread_of_checkout(
        &self,
        id: CheckoutId,
    ) -> Result<Option<ChatThread>, StoreError> {
        let id = id.to_string();
        let row = sqlx::query!(
            r#"SELECT ch.id AS "id!", ch.thread_folder AS "thread_folder!", ch.targets AS "targets!"
               FROM chats ch
               WHERE ch.thread_folder IS NOT NULL
                 AND EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = ?1)
               ORDER BY ch.created_at, ch.id LIMIT 1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(ChatThread {
                chat_id: row.id.parse().map_err(StoreError::corrupt)?,
                folder: row.thread_folder,
                checkouts: parse_targets(&row.targets)?,
            })
        })
        .transpose()
    }

    /// The managed worktrees of the thread `id` belongs to, in the chat's target order, when it
    /// belongs to one (OT plan a2a61f62, decision 8): the checkouts the thread chat lists that are
    /// worktrees inside its thread folder. Cleanup removes them as one unit. `None` when no thread
    /// chat lists the checkout, or the checkout is not inside the thread's folder.
    pub async fn thread_worktrees(
        &self,
        id: CheckoutId,
    ) -> Result<Option<ThreadWorktreeSet>, StoreError> {
        let Some(thread) = self.thread_of_checkout(id).await? else {
            return Ok(None);
        };
        let folder = std::path::PathBuf::from(&thread.folder);
        let mut members = Vec::new();
        for member in &thread.checkouts {
            if let Some(checkout) = self.get_checkout(*member).await?
                && checkout.kind == crate::domain::CheckoutKind::Worktree
                && std::path::Path::new(&checkout.path).starts_with(&folder)
            {
                members.push(checkout);
            }
        }
        if !members.iter().any(|member| member.id == id) {
            return Ok(None);
        }
        Ok(Some(ThreadWorktreeSet {
            chat_id: thread.chat_id,
            folder,
            checkouts: members,
        }))
    }

    /// One entry per running turn: when the oldest card it still waits on was raised, or `None`
    /// while it waits on none. A native subagent's turn is left out: its parent's turn covers it.
    pub async fn running_turns_waiting_since(&self) -> Result<Vec<Option<UnixMillis>>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT MIN(r.requested_at) AS "since?: i64"
               FROM chat_turns t
               JOIN chats c ON c.id = t.chat_id AND c.native_subagent = 0
               LEFT JOIN chat_permission_requests r ON r.turn_id = t.id AND r.decision IS NULL
               WHERE t.status = 'RUNNING'
               GROUP BY t.id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| row.since.map(UnixMillis))
            .collect())
    }

    pub async fn chat_is_running(&self, id: ChatId) -> Result<bool, StoreError> {
        let mut conn = self.pool.acquire().await?;
        chat_running_in(&mut conn, &id.to_string()).await
    }

    /// What each of `ids` that is not idle needs from the user; a chat left out is idle.
    pub async fn chat_attentions(
        &self,
        ids: &[ChatId],
    ) -> Result<HashMap<ChatId, ChatAttention>, StoreError> {
        let json = serde_json::to_string(ids).map_err(StoreError::corrupt)?;
        let rows = sqlx::query!(
            r#"SELECT t.chat_id AS "chat_id!",
                      MAX(r.turn_id IS NOT NULL AND r.questions_json IS NULL
                          AND r.secret_json IS NULL) AS "prompt!: bool",
                      MAX(r.turn_id IS NOT NULL AND (r.questions_json IS NOT NULL
                          OR r.secret_json IS NOT NULL)) AS "question!: bool"
               FROM chat_turns t
               LEFT JOIN chat_permission_requests r
                 ON r.turn_id = t.id AND r.decision IS NULL AND t.status = 'RUNNING'
               WHERE t.chat_id IN (SELECT value FROM json_each(?1))
                 AND (t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL))
               GROUP BY t.chat_id"#,
            json,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut attentions = HashMap::new();
        for row in rows {
            let id: ChatId = row.chat_id.parse().map_err(StoreError::corrupt)?;
            attentions.insert(id, (row.prompt, row.question));
        }
        // A chat whose delegated chats wait on the user needs the user too, busy or not.
        let mut conn = self.pool.acquire().await?;
        for (id, (prompt, question)) in waiting_below_in(&mut conn, ids).await? {
            let own = attentions.entry(id).or_default();
            own.0 |= prompt;
            own.1 |= question;
        }
        Ok(attentions
            .into_iter()
            .map(|(id, (prompt, question))| (id, ChatAttention::derive(true, prompt, question)))
            .collect())
    }

    /// A chat with its running flag, soft-deleted or not.
    pub async fn get_chat_item(&self, id: ChatId) -> Result<Option<ChatListItem>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let key = id.to_string();
        let Some(chat) = get_chat_in(&mut conn, &key).await? else {
            return Ok(None);
        };
        drop(conn);
        Ok(self.chat_items(vec![chat]).await?.pop())
    }

    /// Up to `limit` turns of a chat that come before `before` (a `seq`; none for the newest),
    /// newest page first as a window: the turns are in `seq` order, each with its events. Page
    /// backwards by passing `earlier` as the next `before`.
    pub async fn page_chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: u32,
    ) -> Result<ChatTurnsPageRows, StoreError> {
        let chat = chat_id.to_string();
        let before = before.unwrap_or(i64::MAX);
        let fetch = i64::from(limit) + 1;
        let limit = usize::try_from(limit).map_err(StoreError::corrupt)?;
        let rows = sqlx::query_as!(
            TurnRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", seq AS "seq!", prompt AS "prompt!",
                      model, effort, access AS "access!", targets AS "targets!",
                      status AS "status!", job_id, outcome, cost_usd,
                      created_at AS "created_at!", started_at, finished_at, cancel_requested_at,
                      agent_account_id, subject_plan_id, subject_task_id, kind,
                      app_sent AS "app_sent!: bool",
                      (steer_into IS NOT NULL) AS "steering!: bool", goal_step
               FROM chat_turns WHERE chat_id = ?1 AND seq < ?2 AND rewound_by IS NULL
               ORDER BY seq DESC
               LIMIT ?3"#,
            chat,
            before,
            fetch,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        let mut turns = turns_in(&mut conn, rows).await?;
        let earlier = if turns.len() > limit {
            turns.truncate(limit);
            turns.last().map(|turn| turn.seq)
        } else {
            None
        };
        turns.reverse();
        let ids = serde_json::to_string(&turns.iter().map(|turn| turn.id).collect::<Vec<_>>())
            .map_err(StoreError::corrupt)?;
        let events = sqlx::query_as!(
            EventRow,
            r#"SELECT id AS "id!", chat_id AS "chat_id!", turn_id, kind AS "kind!",
                      payload AS "payload!", at AS "at!"
               FROM chat_events
               WHERE chat_id = ?1 AND turn_id IN (SELECT value FROM json_each(?2))
               ORDER BY id"#,
            chat,
            ids,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ChatEvent::try_from)
        .collect::<Result<Vec<_>, _>>()?;
        let turns = turns
            .into_iter()
            .map(|turn| {
                let own = events
                    .iter()
                    .filter(|event| event.turn_id == Some(turn.id))
                    .cloned()
                    .collect();
                (turn, own)
            })
            .collect();
        Ok(ChatTurnsPageRows { turns, earlier })
    }

    /// The id of the chat's latest event, 0 when it has none: the `since` that starts a
    /// subscription at "now".
    pub async fn latest_chat_event_id(&self, chat_id: ChatId) -> Result<i64, StoreError> {
        let chat = chat_id.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT COALESCE(MAX(id), 0) AS "id!: i64" FROM chat_events WHERE chat_id = ?1"#,
            chat,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Publish a piece of the running turn's text to live subscribers and keep it for those who
    /// join later. Never stored: the turn's complete `text` event supersedes it.
    pub fn publish_delta(&self, chat_id: ChatId, turn_id: ChatTurnId, text: &str) {
        let scrubber = self.secrets.scrubber(chat_id);
        self.chat_hub
            .publish_delta(chat_id, turn_id, text, scrubber.as_deref());
    }

    /// Publish the latest lines of a running call to live subscribers, at most once per
    /// [`crate::TOOL_OUTPUT_EVERY`] and call, and keep them for those who join later. Never
    /// stored: the call's `toolResult` event supersedes them.
    pub fn publish_tool_output(&self, mut live: LiveOutput) {
        if let Some(scrubber) = self.secrets.scrubber(live.chat_id) {
            live.output = scrubber.tail(&live.output);
        }
        self.chat_hub.publish_tool_output(live);
    }

    /// Send the output tails the rate limit held back that are now due; a running turn calls
    /// this on a timer.
    pub fn flush_tool_output(&self) {
        self.chat_hub.flush_tool_output();
    }

    /// Start following a chat live (`chat.subscribe`): a receiver of everything published from
    /// now, the running turn's text so far, and the event id up to which the table and the
    /// buffer agree.
    pub async fn join_chat(&self, chat_id: ChatId) -> ChatJoin {
        if self.chat_hub.needs_seed() {
            // Events from before this run were never published; start from what is stored. A
            // failed read leaves it for the next join and replays nothing older than now.
            match sqlx::query_scalar!(
                r#"SELECT COALESCE(MAX(id), 0) AS "id!: i64" FROM chat_events"#
            )
            .fetch_one(&self.pool)
            .await
            {
                Ok(latest) => self.chat_hub.seed(latest),
                Err(err) => tracing::warn!(%err, "could not read the latest chat event"),
            }
        }
        self.chat_hub.join(chat_id)
    }

    /// Follow the sidebar (`chat.subscribeList`): every [`ChatStreamItem`] from now on; take the
    /// [`ChatStreamItem::ListChanged`] ones.
    #[must_use]
    pub fn subscribe_chat_list(&self) -> tokio::sync::broadcast::Receiver<ChatStreamItem> {
        self.chat_hub.subscribe()
    }

    /// A chat's turn started, ended or was queued: publish the chat, and every chat above it,
    /// which reads Working while a chat below it runs (plan 01a29439).
    pub(crate) async fn publish_turn_changed(&self, id: ChatId) {
        self.publish_chat_changed(id).await;
        let key = id.to_string();
        let ancestors = sqlx::query_scalar!(
            r#"WITH RECURSIVE up (id, depth) AS (
                   SELECT parent_chat_id, 1 FROM chats WHERE id = ?1 AND parent_chat_id IS NOT NULL
                   UNION
                   SELECT c.parent_chat_id, up.depth + 1 FROM chats c JOIN up ON c.id = up.id
                   WHERE c.parent_chat_id IS NOT NULL AND up.depth < 32
               )
               SELECT id AS "id!: String" FROM up GROUP BY id ORDER BY MIN(depth)"#,
            key,
        )
        .fetch_all(&self.pool)
        .await;
        match ancestors {
            Ok(ancestors) => {
                for ancestor in ancestors {
                    if let Ok(ancestor) = ancestor.parse::<ChatId>()
                        && ancestor != id
                    {
                        self.publish_chat_changed(ancestor).await;
                    }
                }
            }
            Err(err) => tracing::warn!(%err, chat = %id, "could not find a chat's ancestors"),
        }
    }

    /// Tell sidebar subscribers the chat's row changed. Best effort: the write it follows has
    /// committed, so a failure here is logged, not returned.
    pub(crate) async fn publish_chat_changed(&self, id: ChatId) {
        // Every chat write ends here, and the triggers of migration 0040 may have marked the chat
        // for the search index in it; the wake is level-triggered and costs a count when nothing
        // is marked.
        self.wake_search();
        self.settle_wake.notify_one();
        if self.secrets.any() {
            self.secrets_wake.notify_one();
        }
        match self.get_chat_item(id).await {
            // A native subagent's thread is in no list (OT plan 95d8cd91).
            Ok(Some(item)) if !item.chat.native_subagent => self.chat_hub.publish_list(item),
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(err) => tracing::warn!(%err, chat = %id, "could not publish a chat change"),
        }
    }
}

/// The settings [`Store::send_chat_turn_with_settings`] records on the chat with its turn.
#[derive(Debug, Clone, Copy)]
pub struct ChatSettingsUpdate<'a> {
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub access: ChatAccess,
    pub targets: &'a [CheckoutId],
    /// Switch the chat to this driver: its open session ends and one begins under it.
    pub switch_to: Option<&'a str>,
    /// Turn the chat's browser off (the new agent takes no MCP servers).
    pub browser_off: bool,
}

/// What [`Store::rest_chat_since`] does to a chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatRest {
    Settle,
    Unsettle,
    /// Until a time, or until something else wakes it.
    Snooze(Option<UnixMillis>),
    Wake,
}

impl ChatRest {
    /// Whether `chat` already is as this asks.
    fn holds(self, chat: &Chat) -> bool {
        match self {
            Self::Settle => chat.settled_at.is_some(),
            Self::Snooze(until) => chat.snoozed_at.is_some() && chat.snoozed_until == until,
            Self::Unsettle | Self::Wake => chat.settled_at.is_none() && chat.snoozed_at.is_none(),
        }
    }
}

async fn settle_in(
    conn: &mut SqliteConnection,
    id: ChatId,
    by: ChatSettledBy,
) -> Result<Chat, StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now().0;
    let by = by.as_str();
    let changed = sqlx::query!(
        "UPDATE chats SET settle_due_at = CASE WHEN settled_at IS NULL THEN ?2
                                               ELSE settle_due_at END,
                          settled_at = COALESCE(settled_at, ?2),
                          settled_by = COALESCE(settled_by, ?3), pinned = 0, pin_order = NULL,
                          snoozed_at = NULL, snoozed_until = NULL
         WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL",
        id,
        now,
        by,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    finish_chat_update(conn, &id, changed).await
}

async fn unsettle_in(conn: &mut SqliteConnection, id: ChatId) -> Result<Chat, StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now().0;
    let changed = sqlx::query!(
        "UPDATE chats SET unsettled_at = CASE WHEN settled_at IS NOT NULL THEN ?2
                                              ELSE unsettled_at END,
                          settled_at = NULL, settled_by = NULL
         WHERE id = ?1",
        id,
        now,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    finish_chat_update(conn, &id, changed).await
}

async fn snooze_in(
    conn: &mut SqliteConnection,
    id: ChatId,
    until: Option<UnixMillis>,
) -> Result<Chat, StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now();
    if until.is_some_and(|until| until <= now) {
        return Err(StoreError::Invalid(
            "a chat can only be snoozed until a time in the future".to_owned(),
        ));
    }
    let (now, until) = (now.0, until.map(|until| until.0));
    let changed = sqlx::query!(
        "UPDATE chats SET snoozed_at = COALESCE(snoozed_at, ?2), snoozed_until = ?3,
                          settled_at = NULL, settled_by = NULL
         WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL",
        id,
        now,
        until,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    finish_chat_update(conn, &id, changed).await
}

async fn wake_in(conn: &mut SqliteConnection, id: ChatId) -> Result<Chat, StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now().0;
    let changed = sqlx::query!(
        "UPDATE chats SET unsettled_at = CASE WHEN snoozed_at IS NOT NULL THEN ?2
                                              ELSE unsettled_at END,
                          snoozed_at = NULL, snoozed_until = NULL
         WHERE id = ?1",
        id,
        now,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    finish_chat_update(conn, &id, changed).await
}

/// Bring a settled or snoozed chat back to the active list (a no-op for any other chat): the paths
/// that need the user call it inside their transaction.
pub(crate) async fn reactivate_in(
    conn: &mut sqlx::SqliteConnection,
    id: ChatId,
) -> Result<(), StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now().0;
    sqlx::query!(
        "UPDATE chats SET settled_at = NULL, settled_by = NULL, unsettled_at = ?2,
                          snoozed_at = NULL, snoozed_until = NULL
         WHERE id = ?1 AND (settled_at IS NOT NULL OR snoozed_at IS NOT NULL)",
        id,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Wake the snoozed chats above `id` (the ones whose agents delegated it), and return them. Unlike
/// [`reactivate_in`], a settled chat above stays settled.
async fn wake_ancestors_in(
    conn: &mut SqliteConnection,
    id: ChatId,
) -> Result<Vec<ChatId>, StoreError> {
    let id = id.to_string();
    let now = UnixMillis::now().0;
    let woken = sqlx::query_scalar!(
        r#"WITH RECURSIVE above (id, depth) AS (
               SELECT parent_chat_id, 1 FROM chats WHERE id = ?1
               UNION
               SELECT c.parent_chat_id, above.depth + 1 FROM chats c
               JOIN above ON c.id = above.id
               WHERE above.depth < 32
           )
           UPDATE chats SET snoozed_at = NULL, snoozed_until = NULL, unsettled_at = ?2
           WHERE snoozed_at IS NOT NULL AND id IN (SELECT above.id FROM above)
           RETURNING id AS "id!""#,
        id,
        now,
    )
    .fetch_all(conn)
    .await?;
    woken
        .iter()
        .map(|id| id.parse().map_err(StoreError::corrupt))
        .collect()
}

/// Refuse a new turn for an archived chat ([`Refusal::ChatArchived`]); a racing archive cannot
/// slip one in because the test runs inside the transaction that appends the turn.
pub(crate) async fn refuse_archived_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<(), StoreError> {
    let archived = sqlx::query_scalar!(
        "SELECT archived_at FROM chats WHERE id = ?1 AND archived_at IS NOT NULL",
        id
    )
    .fetch_optional(conn)
    .await?;
    if archived.is_some() {
        return Err(crate::error::Refusal::ChatArchived {
            chat_id: id.parse().map_err(StoreError::corrupt)?,
        }
        .into());
    }
    Ok(())
}

/// After an UPDATE of one chat row: the chat, or `NotFound` when nothing matched.
pub(crate) async fn finish_chat_update(
    conn: &mut SqliteConnection,
    id: &str,
    changed: u64,
) -> Result<Chat, StoreError> {
    if changed == 0 {
        return Err(StoreError::NotFound("chat"));
    }
    get_chat_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("chat"))
}
