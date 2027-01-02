//! Automation runs (plan 9be2c046): the `automation_runs` table, firing an automation, and keeping a
//! run in step with its chat turn.
//!
//! A fire is one transaction (`fire_automation`): the run row, the chat (when new), the turn and its
//! job, the events, and the automation's next fire. A turn's lifecycle then drives its run: the store
//! moves the run to `RUNNING` when the turn starts, and settles it in the same transaction that
//! settles the turn (`settle_run_in`), so the two can never disagree (D11). The store holds no
//! policy about misfires or overlap: it writes what the scheduler decides and answers its queries.

use ot_api::domain::{
    AgentSessionEnd, ApprovalState, Automation, AutomationId, AutomationRun, AutomationRunId,
    AutomationRunStatus, AutomationRunTrigger, AutomationSpec, Chat, ChatId, ChatRunOutcome,
    ChatTurn, ChatTurnId, CheckoutId, CommandRun, DeliveryOutcome, Destination,
    MAX_REFUSED_COMMANDS, NewChat, NewChatTurn, NewWebhookDelivery, PermissionRequest,
    QUIET_PREAMBLE, RESUME_PROMPT, RunSubject, TurnStatus, UnixMillis, Workspace, WorktreeRequest,
    reply_is_quiet, with_preamble,
};
use ot_automation::{
    AutomationError, AutomationState, ChatState, Decision, Limited, check_access, decide,
    effective_access, run_title, worktree_branch,
};
use sqlx::SqliteConnection;

use crate::automation_check_out::run_base;
use crate::automation_items::{ItemFire, check_item_fire, claim_item_in};
use crate::automation_queue::{Waiting, check_trigger_kept, fill_waiting_in, waiting_in};
use crate::automations::{
    Writer, check_agent_owned, get_automation_in, live_automation_in, next_fire_for,
    set_automation_chat_in,
};
use crate::chat_hub::KIND_TURN_ADDED;
use crate::chat_issue_links::link_run_issue_in;
use crate::chat_permissions::{blocking_request_in, unanswered_requests_in};
use crate::chats::{
    JobWhen, append_turn_in, append_turn_with_job_in, chat_running_in, get_chat_in, get_turn_in,
    insert_chat_in, mark_app_sent_in, turn_event_in,
};
use crate::events::record_change;
use crate::webhooks::{DeliveryInsert, insert_delivery_in};
use crate::{Change, EntityChanged, Store, StoreError};

/// The key of a run in an automation's history: `(created_at, id)`, both descending.
pub type AutomationRunPageKey = (UnixMillis, AutomationRunId);

/// One page of an automation's run history, from [`Store::page_automation_runs`].
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationRunsPage {
    /// Newest first.
    pub items: Vec<AutomationRun>,
    /// The key to pass as `after` for the next page. `None` on the last page.
    pub next: Option<AutomationRunPageKey>,
}

/// Which runs [`Store::page_runs`] lists; every field narrows.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunsWhere<'a> {
    pub automation: Option<AutomationId>,
    /// About one of these, each a [`RunSubject::reference`].
    pub subjects: Option<&'a [String]>,
    /// With exactly this tag.
    pub tag: Option<&'a str>,
}

/// What [`Store::resolve_limited_run`] did with a usage-limited run.
#[derive(Clone, Debug, PartialEq)]
pub enum LimitResolution {
    /// A continuation was scheduled: the new `QUEUED` `resume` run.
    Resumed(Box<AutomationRun>),
    /// The policy held the run; its `held_reason` says why.
    Held(Box<AutomationRun>),
}

/// What [`Store::fire_automation_for`] is asked to do.
struct PromptFire<'a> {
    trigger: AutomationRunTrigger,
    scheduled_for: UnixMillis,
    writer: Writer,
    /// The prompt rendered from what started it: a webhook's or an item's. None sends the
    /// automation's own.
    prompt: Option<&'a str>,
    /// The delivery a webhook's prompt came from, when it came from one.
    delivery: Option<&'a NewWebhookDelivery>,
    /// The issue or pull request it starts on.
    item: Option<ItemFire<'a>>,
}

/// How far back a chain of continuations is followed; far past the policy's limit.
const MAX_CHAIN_WALK: u32 = 16;

/// What [`Store::fire_automation`] wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct FiredRun {
    pub run: AutomationRun,
    /// The chat the turn is in: a new one, or the automation's own for a `chat` destination.
    pub chat: Chat,
    /// The turn: `QUEUED` with its job written, or without one when it waits behind a running turn.
    pub turn: ChatTurn,
}

struct RunRow {
    id: String,
    automation_id: String,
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
    resume_of_run_id: Option<String>,
    held_reason: Option<String>,
    permission_denials: i64,
    cost_usd: Option<f64>,
    quiet: bool,
    queued_reason: Option<String>,
    command: Option<String>,
    pid: Option<i64>,
    process_started_at: Option<i64>,
    exit_code: Option<i64>,
    resume_count: i64,
    paused_ms: i64,
    waiting_since: Option<i64>,
    log_path: Option<String>,
    changed_step: Option<String>,
    cleaned_at: Option<i64>,
    subject: Option<String>,
    tags: String,
}

impl TryFrom<RunRow> for AutomationRun {
    type Error = StoreError;

    fn try_from(row: RunRow) -> Result<Self, StoreError> {
        let command = match row.command {
            Some(command) => Some(CommandRun {
                command,
                pid: row
                    .pid
                    .map(u32::try_from)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                process_started_at: row.process_started_at.map(UnixMillis),
                exit_code: row
                    .exit_code
                    .map(i32::try_from)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                resume_count: u32::try_from(row.resume_count).map_err(StoreError::corrupt)?,
                paused_ms: row.paused_ms,
                waiting_since: row.waiting_since.map(UnixMillis),
                log_path: row.log_path,
                changed_step: row.changed_step,
                cleaned_at: row.cleaned_at.map(UnixMillis),
            }),
            None => None,
        };
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            automation_id: row.automation_id.parse().map_err(StoreError::corrupt)?,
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
            resume_of: row
                .resume_of_run_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            held_reason: row.held_reason,
            permission_denials: u32::try_from(row.permission_denials).unwrap_or(u32::MAX),
            // Read apart, for the few runs that have any ([`runs_in`]).
            refused_commands: Vec::new(),
            cost_usd: row.cost_usd,
            quiet: row.quiet,
            queued_reason: row.queued_reason,
            command,
            subject: row
                .subject
                .map(|json| serde_json::from_str(&json))
                .transpose()
                .map_err(StoreError::corrupt)?,
            tags: serde_json::from_str(&row.tags).map_err(StoreError::corrupt)?,
        })
    }
}

/// Which runs [`runs_in`] returns; every field narrows.
#[derive(Default)]
struct RunFilter<'a> {
    id: Option<&'a str>,
    automation: Option<&'a str>,
    checkout: Option<&'a str>,
    turn: Option<&'a str>,
    /// Leave out this automation's runs.
    except_automation: Option<&'a str>,
    /// Only `QUEUED`, `RUNNING` and `WAITING` ones.
    open_only: bool,
    /// Only `USAGE_LIMITED` runs nothing has decided on yet: not held, and not continued.
    undecided_limited: bool,
    /// Only runs strictly before this key in `(created_at, id)` order.
    before: Option<(i64, String)>,
    limit: Option<i64>,
    /// Only runs about one of these [`RunSubject::reference`]s, as a JSON array.
    subjects: Option<&'a str>,
    tag: Option<&'a str>,
}

/// The runs matching `filter`, newest first.
async fn runs_in(
    conn: &mut SqliteConnection,
    filter: RunFilter<'_>,
) -> Result<Vec<AutomationRun>, StoreError> {
    // No key starts before every row: no id sorts above "~".
    let (before_at, before_id) = filter.before.unwrap_or((i64::MAX, "~".to_owned()));
    let open_only = i64::from(filter.open_only);
    let undecided = i64::from(filter.undecided_limited);
    let limit = filter.limit.unwrap_or(i64::MAX);
    let mut runs = sqlx::query_as!(
        RunRow,
        r#"SELECT id AS "id!", automation_id AS "automation_id!", trigger AS "trigger!",
                  status AS "status!", chat_id, turn_id, checkout_id, checkout_path,
                  scheduled_for AS "scheduled_for!", outcome, usage_limit_window,
                  usage_limit_resets_at, created_at AS "created_at!", started_at, finished_at,
                  resume_of_run_id, held_reason,
                  permission_denials AS "permission_denials!", quiet AS "quiet!: bool", queued_reason,
                  command, pid, process_started_at, exit_code,
                  resume_count AS "resume_count!", paused_ms AS "paused_ms!", waiting_since,
                  log_path, changed_step, cleaned_at, subject,
                  (SELECT json_group_array(g.tag ORDER BY g.rowid) FROM automation_run_tags g
                   WHERE g.run_id = automation_runs.id) AS "tags!: String",
                  (SELECT t.cost_usd FROM chat_turns t WHERE t.id = automation_runs.turn_id)
                      AS "cost_usd: f64"
           FROM automation_runs
           WHERE (?1 IS NULL OR id = ?1)
             AND (?2 IS NULL OR automation_id = ?2)
             AND (?3 IS NULL OR checkout_id = ?3)
             AND (?4 IS NULL OR turn_id = ?4)
             AND (?5 IS NULL OR automation_id <> ?5)
             AND (?6 = 0 OR status IN ('QUEUED', 'RUNNING', 'WAITING'))
             AND (created_at, id) < (?7, ?8)
             AND (?10 = 0 OR (status = 'USAGE_LIMITED' AND held_reason IS NULL
                              AND NOT EXISTS (SELECT 1 FROM automation_runs c
                                              WHERE c.resume_of_run_id = automation_runs.id)))
             AND (?11 IS NULL OR subject_ref IN (SELECT value FROM json_each(?11)))
             AND (?12 IS NULL OR EXISTS (SELECT 1 FROM automation_run_tags t
                                         WHERE t.run_id = automation_runs.id AND t.tag = ?12))
           ORDER BY created_at DESC, id DESC
           LIMIT ?9"#,
        filter.id,
        filter.automation,
        filter.checkout,
        filter.turn,
        filter.except_automation,
        open_only,
        before_at,
        before_id,
        limit,
        undecided,
        filter.subjects,
        filter.tag,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(AutomationRun::try_from)
    .collect::<Result<Vec<_>, _>>()?;
    for run in &mut runs {
        if run.permission_denials > 0
            && let Some(turn) = run.turn_id
        {
            let refused =
                unanswered_requests_in(conn, &turn.to_string(), MAX_REFUSED_COMMANDS).await?;
            run.refused_commands = refused.iter().map(PermissionRequest::asked_for).collect();
        }
    }
    Ok(runs)
}

pub(crate) async fn get_run_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<AutomationRun>, StoreError> {
    let filter = RunFilter {
        id: Some(id),
        ..RunFilter::default()
    };
    Ok(runs_in(conn, filter).await?.into_iter().next())
}

/// What a run row is created with.
pub(crate) struct RunInsert<'a> {
    /// Chosen by the caller when something outside the database is named after it.
    pub(crate) id: Option<AutomationRunId>,
    pub(crate) automation_id: &'a str,
    pub(crate) trigger: AutomationRunTrigger,
    pub(crate) status: AutomationRunStatus,
    pub(crate) chat_id: Option<&'a str>,
    pub(crate) turn_id: Option<&'a str>,
    pub(crate) checkout_id: Option<&'a str>,
    pub(crate) checkout_path: Option<&'a str>,
    pub(crate) scheduled_for: UnixMillis,
    pub(crate) outcome: Option<&'a str>,
    /// The usage-limited run a `resume` run continues.
    pub(crate) resume_of: Option<&'a str>,
    /// The shell line of a command run; none for a prompt's.
    pub(crate) command: Option<&'a str>,
    /// What it is about: the item it starts on, or what the run it is `like` was about.
    pub(crate) subject: Option<&'a RunSubject>,
    /// The run it goes on from or starts over. It keeps that one's tags and the item it began on; none
    /// gives it the automation's fixed tags.
    pub(crate) like: Option<&'a str>,
    pub(crate) now: UnixMillis,
}

pub(crate) async fn insert_run_in(
    conn: &mut SqliteConnection,
    run: RunInsert<'_>,
) -> Result<AutomationRun, StoreError> {
    let id = run.id.unwrap_or_else(AutomationRunId::new_v7).to_string();
    let trigger = run.trigger.as_str();
    let status = run.status.as_str();
    let scheduled_for = run.scheduled_for.0;
    let now = run.now.0;
    // A skipped run never starts: it is born finished.
    let finished_at = (!run.status.is_open()).then_some(now);
    let subject = run
        .subject
        .map(serde_json::to_string)
        .transpose()
        .map_err(StoreError::corrupt)?;
    let subject_ref = run.subject.map(RunSubject::reference);
    sqlx::query!(
        "INSERT INTO automation_runs (id, automation_id, trigger, status, chat_id, turn_id,
                                    checkout_id, checkout_path, scheduled_for, outcome,
                                    created_at, finished_at, resume_of_run_id, command,
                                    subject, subject_ref, item_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 CASE WHEN ?17 IS NULL THEN ?16
                      ELSE (SELECT item_ref FROM automation_runs WHERE id = ?17) END)",
        id,
        run.automation_id,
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
        run.resume_of,
        run.command,
        subject,
        subject_ref,
        run.like,
    )
    .execute(&mut *conn)
    .await?;
    match run.like {
        Some(like) => {
            sqlx::query!(
                "INSERT INTO automation_run_tags (run_id, tag)
                 SELECT ?1, tag FROM automation_run_tags WHERE run_id = ?2 ORDER BY rowid",
                id,
                like,
            )
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query!(
                "INSERT INTO automation_run_tags (run_id, tag)
                 SELECT ?1, t.value FROM automations a, json_each(a.tags) t
                 WHERE a.id = ?2 ORDER BY t.key",
                id,
                run.automation_id,
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    get_run_in(conn, &id)
        .await?
        .ok_or(StoreError::NotFound("automation run"))
}

/// Move the automation on after a fire (or a skipped fire): `last_fired_at` when it ran, and a new
/// `next_fire_at` after `after`. An automation with no next fire (a `once` that has fired) disables
/// itself. A run-now leaves the clock alone, since it did not consume the scheduled fire.
pub(crate) async fn advance_in(
    conn: &mut SqliteConnection,
    automation: &Automation,
    now: UnixMillis,
    fired: bool,
    after: Option<UnixMillis>,
) -> Result<(), StoreError> {
    let id = automation.id.to_string();
    let last_fired = fired.then_some(now.0);
    let (next, enabled) = match after {
        Some(after) => {
            let draft = &automation.draft;
            let next = next_fire_for(&draft.spec, &draft.timezone, automation.anchor_at, after)?;
            (next.map(|at| at.0), automation.enabled && next.is_some())
        }
        None => (automation.next_fire_at.map(|at| at.0), automation.enabled),
    };
    // One with no clock has no next fire, which never turns it off.
    let enabled =
        enabled || (automation.enabled && automation.draft.spec.outside_trigger().is_some());
    let updated = now.0;
    sqlx::query!(
        "UPDATE automations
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

/// The automation about to fire for `writer`. An agent fires only automations agents made, and nobody
/// fires one that waits for approval, by the clock or by "run now".
pub(crate) async fn fireable_in(
    conn: &mut SqliteConnection,
    id: &str,
    writer: Writer,
) -> Result<Automation, StoreError> {
    let automation = live_automation_in(conn, id).await?;
    if writer == Writer::Agent {
        check_agent_owned(&automation)?;
    }
    if automation.approval_state == ApprovalState::Pending {
        return Err(crate::error::AutomationGuard::ApprovalPending.into());
    }
    Ok(automation)
}

/// The path of a registered checkout.
pub(crate) async fn checkout_path_in(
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
    .ok_or(AutomationError::UnknownCheckout(id))?)
}

/// The usage limit a failed turn ended on, from the `finished` event the runner stored before it
/// settled the turn.
pub(crate) async fn usage_limit_in(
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
/// publish after its transaction commits; `None` when the turn is not an automation run's.
pub(crate) async fn start_run_in(
    conn: &mut SqliteConnection,
    turn_id: &str,
) -> Result<Option<EntityChanged>, StoreError> {
    let now = UnixMillis::now();
    let at = now.0;
    let automation = sqlx::query_scalar!(
        r#"UPDATE automation_runs
           SET status = 'RUNNING', started_at = ?2, waits_turn = 0
           WHERE turn_id = ?1 AND status = 'QUEUED'
           RETURNING automation_id AS "automation_id!""#,
        turn_id,
        at,
    )
    .fetch_optional(&mut *conn)
    .await?;
    changed_in(conn, automation, now).await
}

/// How many tool calls and questions of the turn were refused: those the CLI reports
/// (`permissionDenied`) and those otd refused because nobody answered. A CLI may report the second
/// kind too, right after it and for the same tool: that is the same refusal, counted once.
async fn denials_in(conn: &mut SqliteConnection, turn_id: &str) -> Result<i64, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT e.kind AS "kind!",
                  CASE e.kind WHEN 'toolCall' THEN NULL
                              WHEN 'permissionDenied' THEN json_extract(e.payload, '$.tool')
                              ELSE r.tool END AS "tool: String"
           FROM chat_events e
           LEFT JOIN chat_permission_requests r
             ON e.kind IN ('permissionResolved', 'questionAnswered')
                AND r.turn_id = e.turn_id
                AND r.request_id = json_extract(e.payload, '$.requestId')
           WHERE e.turn_id = ?1
             AND (e.kind IN ('toolCall', 'permissionDenied') OR r.decided_by = 'unanswered')
           ORDER BY e.id"#,
        turn_id,
    )
    .fetch_all(conn)
    .await?;
    let mut denials = 0;
    // The tools refused since the last tool call that the CLI has not reported.
    let mut unreported: Vec<Option<String>> = Vec::new();
    for row in rows {
        match row.kind.as_str() {
            "toolCall" => unreported.clear(),
            "permissionDenied" => match unreported.iter().position(|tool| *tool == row.tool) {
                Some(at) => drop(unreported.remove(at)),
                None => denials += 1,
            },
            _ => {
                denials += 1;
                unreported.push(row.tool);
            }
        }
    }
    Ok(denials)
}

/// The turn settled as `status`: its open run settles with it, in the caller's transaction. A
/// `FAILED` turn that ended on a usage limit settles `USAGE_LIMITED`, keeping the window and reset
/// time. Returns the run's change for the caller to publish after the commit; `None` when the
/// turn is not an automation run's.
pub(crate) async fn settle_run_in(
    conn: &mut SqliteConnection,
    turn: &ChatTurn,
    status: TurnStatus,
    outcome: Option<&str>,
) -> Result<Option<EntityChanged>, StoreError> {
    let turn_id = turn.id.to_string();
    let (mut run_status, mut window, mut resets_at) =
        (AutomationRunStatus::from_turn(status), None, None);
    if status == TurnStatus::Failed
        && let Some((w, r)) = usage_limit_in(conn, &turn_id).await?
    {
        (run_status, window, resets_at) = (AutomationRunStatus::UsageLimited, w, r);
    }
    // A turn the scheduler cancelled for running too long settles `CANCELLED`, but its run reads
    // `FAILED` with the timeout line the scheduler wrote first (D10).
    let mut outcome = outcome;
    let timed_out;
    if status == TurnStatus::Cancelled {
        timed_out = sqlx::query_scalar!(
            r#"SELECT outcome FROM automation_runs
               WHERE turn_id = ?1 AND status = 'RUNNING' AND outcome LIKE 'timed out after %'"#,
            turn_id,
        )
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
        if let Some(line) = timed_out.as_deref() {
            run_status = AutomationRunStatus::Failed;
            outcome = Some(line);
        }
    }
    let run_status = run_status.as_str();
    // The CLI reports success whatever it was refused, so the count is what shows a run that
    // could not do its work.
    let denials = denials_in(conn, &turn_id).await?;
    // A clean completion with an empty reply, or only the quiet token, has nothing to report.
    // Failures, usage limits, questions (the turn is not `COMPLETED` while one is open) and runs
    // that were refused a tool call or an answer are never quiet.
    let mut quiet = false;
    if run_status == AutomationRunStatus::Completed.as_str() && denials == 0 {
        let reply = sqlx::query_scalar!(
            r#"SELECT group_concat(json_extract(payload, '$.text'), char(10, 10)) AS "reply: String"
               FROM chat_events WHERE turn_id = ?1 AND kind = 'text'"#,
            turn_id,
        )
        .fetch_one(&mut *conn)
        .await?;
        quiet = reply_is_quiet(&reply.unwrap_or_default());
    }
    let quiet_flag = i64::from(quiet);
    let now = UnixMillis::now();
    let at = now.0;
    let automation = sqlx::query_scalar!(
        r#"UPDATE automation_runs
           SET status = ?2, outcome = ?3, usage_limit_window = ?4, usage_limit_resets_at = ?5,
               finished_at = ?6, permission_denials = ?7, quiet = ?8, waits_turn = 0
           WHERE turn_id = ?1 AND status IN ('QUEUED', 'RUNNING')
           RETURNING automation_id AS "automation_id!""#,
        turn_id,
        run_status,
        outcome,
        window,
        resets_at,
        at,
        denials,
        quiet_flag,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if quiet && automation.is_some() {
        // Settle the chat as the idle sweep would (same guards), now rather than after a week:
        // nothing in it needs the user. `settled_by` reads `idle`, the column's closest value.
        let chat_id = turn.chat_id.to_string();
        sqlx::query!(
            "UPDATE chats SET settled_at = ?2, settle_due_at = ?2, settled_by = 'idle', pinned = 0,
                              pin_order = NULL
             WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL
               AND snoozed_at IS NULL AND pinned = 0 AND auto_settle = 1
               AND NOT EXISTS (SELECT 1 FROM chat_turns
                               WHERE chat_id = chats.id
                                 AND (status = 'RUNNING'
                                      OR (status = 'QUEUED' AND job_id IS NOT NULL)))",
            chat_id,
            at,
        )
        .execute(&mut *conn)
        .await?;
    }
    changed_in(conn, automation, now).await
}

/// Record an `automation.runChanged` event for the automation a run update touched, if it touched one.
pub(crate) async fn changed_in(
    conn: &mut SqliteConnection,
    automation: Option<String>,
    at: UnixMillis,
) -> Result<Option<EntityChanged>, StoreError> {
    let Some(automation) = automation else {
        return Ok(None);
    };
    let id: AutomationId = automation.parse().map_err(StoreError::corrupt)?;
    Ok(Some(
        record_change(conn, Change::AutomationRunChanged(id), at).await?,
    ))
}

/// Write the commands an automation turn's run may use without asking; an empty list writes nothing.
async fn set_turn_allowed_commands_in(
    conn: &mut SqliteConnection,
    turn_id: &str,
    commands: &[String],
) -> Result<(), StoreError> {
    if commands.is_empty() {
        return Ok(());
    }
    let json = serde_json::to_string(commands).map_err(StoreError::corrupt)?;
    sqlx::query!(
        "UPDATE chat_turns SET allowed_commands = ?2 WHERE id = ?1",
        turn_id,
        json
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn turn_allowed_commands_in(
    conn: &mut SqliteConnection,
    turn_id: &str,
) -> Result<Vec<String>, StoreError> {
    let json = sqlx::query_scalar!(
        r#"SELECT allowed_commands FROM chat_turns WHERE id = ?1"#,
        turn_id
    )
    .fetch_optional(conn)
    .await?
    .flatten();
    json.map(|json| serde_json::from_str(&json))
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(StoreError::corrupt)
}

impl Store {
    /// Fire an automation now: one transaction writes the run, the chat (a new one for `newChat`; the
    /// automation's own for `chat`, made on its first fire or after the user deleted it), its turn
    /// with the automation's prompt and settings and the `chat_turn` job that runs it (or, when the
    /// chat is already running a turn, a `QUEUED` turn behind it, as `chat.send` does), the events,
    /// and the automation's next fire.
    ///
    /// A `schedule` or `catchUp` fire moves `next_fire_at` to the first fire after `now` (a `once`
    /// automation disables itself); a `runNow` leaves the clock alone. `scheduled_for` is the fire
    /// time the run is for. A new-worktree turn carries its request (see
    /// [`Store::chat_turn_worktree`]) and no checkout yet: the runner creates the worktree and
    /// records it with [`Store::set_run_checkout`]. The access cap is checked again here, so an
    /// automation edited by hand cannot run unattended with more access than allowed.
    ///
    /// No policy lives here: whether a late fire runs or an overlapping one is skipped is the
    /// scheduler's call (see [`Store::record_skipped`] and the open-run queries).
    pub async fn fire_automation(
        &self,
        automation_id: AutomationId,
        trigger: AutomationRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let fire = PromptFire {
            trigger,
            scheduled_for,
            writer: Writer::User,
            prompt: None,
            delivery: None,
            item: None,
        };
        self.fire_automation_for(automation_id, fire, now).await
    }

    /// Fire a webhook automation with a prompt the caller rendered from a delivery (trigger
    /// `webhook`). The delivery, when there is one, is recorded as `accepted` in the same
    /// transaction as its run, so a crash leaves both or neither; a delivery already recorded
    /// (the relay's id is unique) is refused and nothing fires. `None` is a local fire
    /// (`ot schedule fire`), which has no delivery to record.
    ///
    /// # Errors
    /// `Invalid` when the automation is not an enabled webhook automation or the delivery was
    /// already recorded.
    pub async fn fire_webhook_automation(
        &self,
        automation_id: AutomationId,
        rendered_prompt: &str,
        delivery: Option<&NewWebhookDelivery>,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let fire = PromptFire {
            trigger: AutomationRunTrigger::Webhook,
            scheduled_for: now,
            writer: Writer::User,
            prompt: Some(rendered_prompt),
            delivery,
            item: None,
        };
        self.fire_automation_for(automation_id, fire, now).await
    }

    /// Fire an automation on an issue or a pull request, with a prompt the caller rendered from it
    /// (trigger `issue`, `pullRequest` or, when a person picked the item, `runNow`). The run's
    /// subject is the item, its thread is linked to an issue, and an item whose automatic run this is
    /// is marked started, all in the run's own transaction.
    ///
    /// # Errors
    /// `NotFound` when the item no longer waits; `Invalid` when the automation does not start from
    /// such an item, or is off and a person did not ask.
    pub async fn fire_item_automation(
        &self,
        automation_id: AutomationId,
        trigger: AutomationRunTrigger,
        rendered_prompt: &str,
        item: ItemFire<'_>,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let fire = PromptFire {
            trigger,
            scheduled_for: now,
            writer: Writer::User,
            prompt: Some(rendered_prompt),
            delivery: None,
            item: Some(item),
        };
        self.fire_automation_for(automation_id, fire, now).await
    }

    /// [`Store::fire_automation`] for an agent ("run now" through `ot-mcp`): only an automation agents
    /// created (and a person has approved), never one of the user's own.
    pub async fn fire_automation_as_agent(
        &self,
        automation_id: AutomationId,
        trigger: AutomationRunTrigger,
        scheduled_for: UnixMillis,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let fire = PromptFire {
            trigger,
            scheduled_for,
            writer: Writer::Agent,
            prompt: None,
            delivery: None,
            item: None,
        };
        self.fire_automation_for(automation_id, fire, now).await
    }

    /// Start a prompt run that waited its turn ([`Store::queue_automation_run`]): as
    /// [`Store::fire_automation`], on the row it already has, and without moving the clock again.
    /// `None` when it no longer waits (cancelled first).
    ///
    /// # Errors
    /// `Invalid` when the automation sends no prompt or has another kind of trigger by now, and whatever a fire is refused for.
    pub async fn start_waiting_run(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<Option<FiredRun>, StoreError> {
        let mut tx = self.begin().await?;
        let Some(waiting) = waiting_in(&mut tx, run_id).await? else {
            return Ok(None);
        };
        let run = &waiting.run;
        let fire = PromptFire {
            trigger: run.trigger,
            scheduled_for: run.scheduled_for,
            writer: Writer::User,
            prompt: waiting.prompt.as_deref(),
            delivery: None,
            item: None,
        };
        self.fire_prompt_in(tx, run.automation_id, fire, Some(&waiting), now)
            .await
            .map(Some)
    }

    async fn fire_automation_for(
        &self,
        automation_id: AutomationId,
        fire: PromptFire<'_>,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let tx = self.begin().await?;
        self.fire_prompt_in(tx, automation_id, fire, None, now)
            .await
    }

    /// Write a fire in `tx` and commit it: a new run, or the one that waited (`waiting`).
    async fn fire_prompt_in(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        automation_id: AutomationId,
        fire: PromptFire<'_>,
        waiting: Option<&Waiting>,
        now: UnixMillis,
    ) -> Result<FiredRun, StoreError> {
        let PromptFire {
            trigger,
            scheduled_for,
            writer,
            prompt,
            delivery,
            item,
        } = fire;
        let id = automation_id.to_string();
        let automation = fireable_in(&mut tx, &id, writer).await?;
        let draft = &automation.draft;
        // Everything below starts an agent on a prompt, which a command does not have: that is
        // [`Store::fire_command`]'s to start.
        if draft.command().is_some() {
            return Err(StoreError::Invalid(
                "the automation runs a command, which this cannot start".to_owned(),
            ));
        }
        if let Some(waiting) = waiting {
            // Not `enabled`: a `once` automation turned itself off when it was queued.
            check_trigger_kept(&automation, &waiting.run)?;
        } else if item.is_some() || draft.spec.watches_items() {
            check_item_fire(&automation, trigger, item)?;
        } else if prompt.is_some() {
            if draft.spec != AutomationSpec::Webhook {
                return Err(StoreError::Invalid(
                    "the automation is not a webhook automation".to_owned(),
                ));
            }
            if !automation.enabled {
                return Err(StoreError::Invalid("the automation is off".to_owned()));
            }
        } else if draft.spec == AutomationSpec::Webhook && trigger != AutomationRunTrigger::RunNow {
            // Only a delivery starts a webhook automation (and "run now", which sends its own prompt).
            return Err(StoreError::Invalid(
                "a webhook automation starts from a delivery".to_owned(),
            ));
        }
        check_access(&draft.workspace, draft.access)?;
        // Input from outside is untrusted: on an existing checkout it never runs above
        // `autoAcceptEdits` (W8), even if the stored automation says more. A "run now" of an
        // automation that watches items gets an item's text too.
        let outside = prompt.is_some() || trigger.is_outside() || draft.spec.watches_items();
        let access = effective_access(outside, &draft.workspace, draft.access);

        let (subject, pull) = match (waiting, item) {
            (Some(waiting), _) => (waiting.run.subject.as_ref(), waiting.pull_head()),
            (None, Some(item)) => (Some(item.subject), item.pull),
            (None, None) => (None, None),
        };
        // The working directory: an existing checkout's path now, or a worktree made at start.
        let (targets, checkout, worktree) = match &draft.workspace {
            Workspace::Checkout { checkout_id, .. } => {
                let path = checkout_path_in(&mut tx, *checkout_id).await?;
                (vec![*checkout_id], Some((*checkout_id, path)), None)
            }
            Workspace::NewWorktree {
                repository_id,
                base_branch,
                additional_repositories,
            } => {
                let request = WorktreeRequest {
                    repository_id: *repository_id,
                    base: run_base(&draft.spec, base_branch.as_deref(), subject, pull)?,
                    branch: worktree_branch(&draft.name, &draft.timezone, now)?,
                    additional_repositories: additional_repositories.clone(),
                    prepared: None,
                };
                let json = serde_json::to_string(&request).map_err(StoreError::corrupt)?;
                (Vec::new(), None, Some(json))
            }
        };

        // The chat: the automation's own while it exists and is neither deleted nor archived, else a new one.
        let own = match automation.chat_id {
            Some(chat_id) => get_chat_in(&mut tx, &chat_id.to_string())
                .await?
                .filter(|chat| chat.deleted_at.is_none() && chat.archived_at.is_none()),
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
                    access,
                    targets: targets.clone(),
                };
                let chat = insert_chat_in(&mut tx, &new, Some(&id), None, None).await?;
                if continues {
                    set_automation_chat_in(&mut tx, &id, chat.id).await?;
                }
                chat
            }
        };

        let busy = chat_running_in(&mut tx, &chat.id.to_string()).await?;
        let new_turn = NewChatTurn {
            chat_id: chat.id,
            prompt: with_preamble(QUIET_PREAMBLE, prompt.unwrap_or(draft.prompt.as_str())),
            model: draft.model.clone(),
            effort: draft.effort.clone(),
            access,
            targets,
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        };
        let mut turn = append_turn_in(
            &self.secrets,
            &mut tx,
            &new_turn,
            !busy,
            worktree.as_deref(),
        )
        .await?;
        mark_app_sent_in(&mut tx, &mut turn).await?;
        set_turn_allowed_commands_in(&mut tx, &turn.id.to_string(), &draft.allowed_commands)
            .await?;
        let turn_event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;

        let chat_id = chat.id.to_string();
        let turn_id = turn.id.to_string();
        let checkout_id = checkout.as_ref().map(|(id, _)| id.to_string());
        let checkout_path = checkout.as_ref().map(|(_, path)| path.as_str());
        let row = RunInsert {
            id: None,
            automation_id: &id,
            trigger,
            status: AutomationRunStatus::from_turn(turn.status),
            chat_id: Some(&chat_id),
            turn_id: Some(&turn_id),
            checkout_id: checkout_id.as_deref(),
            checkout_path,
            scheduled_for,
            outcome: None,
            resume_of: None,
            command: None,
            subject: item.map(|item| item.subject),
            like: None,
            now,
        };
        let run = match waiting {
            Some(waiting) => fill_waiting_in(&mut tx, waiting.run.id, &row).await?,
            None => insert_run_in(&mut tx, row).await?,
        };
        if let Some(item) = item {
            claim_item_in(&mut tx, &id, item, run.id).await?;
        }
        link_run_issue_in(&mut tx, chat.id, run.subject.as_ref(), now).await?;

        if let Some(delivery) = delivery {
            let record = DeliveryInsert {
                outcome: DeliveryOutcome::Accepted,
                run_id: Some(&run.id.to_string()),
                rendered_prompt: prompt,
            };
            insert_delivery_in(&mut tx, &id, delivery, record, now).await?;
        }

        if waiting.is_none() {
            let after = (trigger != AutomationRunTrigger::RunNow).then(|| now.max(scheduled_for));
            advance_in(&mut tx, &automation, now, true, after).await?;
        }
        let changes = [
            record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?,
            record_change(&mut tx, Change::AutomationRunChanged(automation.id), now).await?,
        ];
        // The chat as the sidebar will show it.
        let chat = get_chat_in(&mut tx, &chat_id)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        tx.commit().await?;
        self.wake_jobs();

        self.publish_changes(changes);
        self.chat_hub.publish_event(turn_event);
        self.publish_chat_changed(chat.id).await;
        Ok(FiredRun { run, chat, turn })
    }

    /// The usage-limited runs nothing has decided on yet, oldest first: what the scheduler hands to
    /// [`Store::resolve_limited_run`]. A run leaves this list once it is held or continued.
    pub async fn undecided_limited_runs(&self) -> Result<Vec<AutomationRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            undecided_limited: true,
            ..RunFilter::default()
        };
        let mut runs = runs_in(&mut conn, filter).await?;
        runs.reverse();
        Ok(runs)
    }

    /// Decide what becomes of a usage-limited run (`ot_automation::decide`) and write it, in one
    /// transaction: a continuation run (trigger `resume`, linked by `resume_of`) with a new turn
    /// in the same chat, so the agent resumes its session, whose `chat_turn` job waits until one
    /// minute after the reset; or the reason the run was held, on the run. `None` when the run is
    /// not an undecided `USAGE_LIMITED` one. Cancelling the continuation (`chat.cancel`) removes
    /// its delayed job.
    pub async fn resolve_limited_run(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<Option<LimitResolution>, StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let filter = RunFilter {
            id: Some(&id),
            undecided_limited: true,
            ..RunFilter::default()
        };
        let Some(run) = runs_in(&mut tx, filter).await?.into_iter().next() else {
            return Ok(None);
        };
        let automation = get_automation_in(&mut tx, &run.automation_id.to_string()).await?;
        let chat = match run.chat_id {
            Some(chat_id) => get_chat_in(&mut tx, &chat_id.to_string())
                .await?
                .filter(|chat| chat.deleted_at.is_none()),
            None => None,
        };
        let chat_state = match &chat {
            None => ChatState::Gone,
            Some(chat) if chat_running_in(&mut tx, &chat.id.to_string()).await? => ChatState::Busy,
            Some(_) => ChatState::Free,
        };
        // Every run this one continues ended on a limit, or it would not have been continued.
        let mut limited_in_chain = 1;
        let mut parent = run.resume_of;
        while let Some(previous) = parent
            && limited_in_chain < MAX_CHAIN_WALK
        {
            limited_in_chain += 1;
            parent = get_run_in(&mut tx, &previous.to_string())
                .await?
                .and_then(|run| run.resume_of);
        }
        let state = automation.as_ref().map_or(
            AutomationState {
                exists: false,
                enabled: false,
                approved: false,
                next_fire_at: None,
            },
            |automation| AutomationState {
                exists: automation.deleted_at.is_none(),
                enabled: automation.enabled,
                approved: automation.approval_state == ApprovalState::Approved,
                next_fire_at: automation.next_fire_at,
            },
        );
        let decision = decide(&Limited {
            now,
            resets_at: run.usage_limit_resets_at,
            limited_in_chain,
            automation: state,
            chat: chat_state,
        });
        let at = match decision {
            Decision::Hold(hold) => {
                let reason = hold.describe();
                sqlx::query!(
                    "UPDATE automation_runs SET held_reason = ?2 WHERE id = ?1",
                    id,
                    reason
                )
                .execute(&mut *tx)
                .await?;
                let held = get_run_in(&mut tx, &id)
                    .await?
                    .ok_or(StoreError::NotFound("automation run"))?;
                let change = changed_in(&mut tx, Some(run.automation_id.to_string()), now).await?;
                tx.commit().await?;
                self.publish_changes(change);
                return Ok(Some(LimitResolution::Held(Box::new(held))));
            }
            Decision::ResumeAt(at) => at,
        };
        let Some(chat) = chat else {
            return Ok(None);
        };

        // The continuation runs as the limited turn did, in the same chat and session.
        let limited_turn = match run.turn_id {
            Some(turn_id) => get_turn_in(&mut tx, &turn_id.to_string()).await?,
            None => None,
        };
        // The continuation may use the same commands the limited turn did.
        let allowed_commands = match &run.turn_id {
            Some(turn_id) => turn_allowed_commands_in(&mut tx, &turn_id.to_string()).await?,
            None => Vec::new(),
        };
        let new_turn = match limited_turn {
            Some(turn) => NewChatTurn {
                chat_id: chat.id,
                prompt: RESUME_PROMPT.to_owned(),
                model: turn.model,
                effort: turn.effort,
                access: turn.access,
                targets: turn.targets,
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            },
            None => NewChatTurn {
                chat_id: chat.id,
                prompt: RESUME_PROMPT.to_owned(),
                model: chat.model.clone(),
                effort: chat.effort.clone(),
                access: chat.access,
                targets: chat.targets.clone(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            },
        };
        let mut turn = append_turn_with_job_in(
            &self.secrets,
            &mut tx,
            &new_turn,
            Some(JobWhen::After(at)),
            None,
        )
        .await?;
        mark_app_sent_in(&mut tx, &mut turn).await?;
        set_turn_allowed_commands_in(&mut tx, &turn.id.to_string(), &allowed_commands).await?;
        let turn_event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;
        let automation_id = run.automation_id.to_string();
        let chat_id = chat.id.to_string();
        let turn_id = turn.id.to_string();
        let checkout_id = run.checkout_id.map(|id| id.to_string());
        let continuation = insert_run_in(
            &mut tx,
            RunInsert {
                id: None,
                automation_id: &automation_id,
                trigger: AutomationRunTrigger::Resume,
                status: AutomationRunStatus::from_turn(turn.status),
                chat_id: Some(&chat_id),
                turn_id: Some(&turn_id),
                checkout_id: checkout_id.as_deref(),
                checkout_path: run.checkout_path.as_deref(),
                scheduled_for: at,
                outcome: None,
                resume_of: Some(&id),
                command: None,
                subject: run.subject.as_ref(),
                like: Some(&id),
                now,
            },
        )
        .await?;
        let changes = [record_change(
            &mut tx,
            Change::AutomationRunChanged(run.automation_id),
            now,
        )
        .await?];
        tx.commit().await?;
        self.publish_changes(changes);
        self.chat_hub.publish_event(turn_event);
        self.publish_chat_changed(chat.id).await;
        Ok(Some(LimitResolution::Resumed(Box::new(continuation))))
    }

    /// Record a fire that did not run as one `SKIPPED` run (`reason` is its outcome line, such as
    /// "missed while the Mac slept or otd was off"), and move the automation to its first fire after
    /// `now` (a `once` automation disables itself). The run's trigger is `schedule`.
    pub async fn record_skipped(
        &self,
        automation_id: AutomationId,
        scheduled_for: UnixMillis,
        reason: &str,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let id = automation_id.to_string();
        let mut tx = self.begin().await?;
        let automation = live_automation_in(&mut tx, &id).await?;
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                id: None,
                automation_id: &id,
                trigger: AutomationRunTrigger::Schedule,
                status: AutomationRunStatus::Skipped,
                chat_id: None,
                turn_id: None,
                checkout_id: None,
                checkout_path: None,
                scheduled_for,
                outcome: Some(reason),
                resume_of: None,
                command: None,
                subject: None,
                like: None,
                now,
            },
        )
        .await?;
        advance_in(
            &mut tx,
            &automation,
            now,
            false,
            Some(now.max(scheduled_for)),
        )
        .await?;
        let changes = [
            record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?,
            record_change(&mut tx, Change::AutomationRunChanged(automation.id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(changes);
        Ok(run)
    }

    /// D10: a `RUNNING` run has run past its automation's timeout. Writes "timed out after N
    /// minutes" as its outcome, with the permission or answer it was waiting for if there is one
    /// ("…, waiting for permission to run `git fetch`"), then asks its chat's turn to stop; the runner kills the agent and
    /// settles the turn `CANCELLED`, and the run settles `FAILED` with that line (see
    /// `settle_run_in`). A command run has no chat: its caller stops the process and settles it.
    /// Returns the run, or `None` when it is not `RUNNING` or was already timed
    /// out.
    pub async fn time_out_automation_run(
        &self,
        run_id: AutomationRunId,
        minutes: u32,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let id = run_id.to_string();
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        // `settle_run_in` finds the run by how this line starts.
        let mut line = format!("timed out after {minutes} {unit}");
        let mut tx = self.begin().await?;
        let run = sqlx::query!(
            "SELECT chat_id, turn_id, started_at FROM automation_runs
             WHERE id = ?1 AND status = 'RUNNING' AND outcome IS NULL",
            id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(run) = run else {
            return Ok(None);
        };
        if let (Some(chat), Some(turn)) = (&run.chat_id, &run.turn_id) {
            let since = run.started_at.unwrap_or_default();
            if let Some(request) = blocking_request_in(&mut tx, chat, turn, since).await? {
                line = format!("{line}, {}", request.waiting_for());
            }
        }
        sqlx::query!(
            "UPDATE automation_runs SET outcome = ?2 WHERE id = ?1",
            id,
            line,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        if let Some(chat) = run.chat_id {
            let chat = chat.parse().map_err(StoreError::corrupt)?;
            self.request_chat_cancel(chat).await?;
        }
        self.get_automation_run(run_id).await
    }

    /// A run by id.
    pub async fn get_automation_run(
        &self,
        id: AutomationRunId,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_run_in(&mut conn, &id.to_string()).await
    }

    /// Record on a run why it waits behind the chat's running turn although its automation asked to
    /// steer (plan 01a2a1b8, S1).
    pub async fn set_run_queued_reason(
        &self,
        run_id: AutomationRunId,
        reason: &str,
    ) -> Result<(), StoreError> {
        let id = run_id.to_string();
        let mut tx = self.begin().await?;
        let automation = sqlx::query_scalar!(
            r#"UPDATE automation_runs SET queued_reason = ?2 WHERE id = ?1
               RETURNING automation_id AS "automation_id!""#,
            id,
            reason,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, automation, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes(change);
        Ok(())
    }

    /// Settled runs the scheduler has not yet decided about compacting after (plan 01a2a1b8, C1),
    /// oldest first. A run settled before the column existed counts as decided.
    pub async fn runs_awaiting_compact_check(&self) -> Result<Vec<AutomationRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM automation_runs
               WHERE compact_checked = 0 AND finished_at IS NOT NULL
               ORDER BY finished_at, id"#,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(run) = get_run_in(&mut conn, &id).await? {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    /// Record that the scheduler has decided about compacting after this run, so it never asks again.
    pub async fn mark_run_compact_checked(
        &self,
        run_id: AutomationRunId,
    ) -> Result<(), StoreError> {
        let id = run_id.to_string();
        sqlx::query!(
            "UPDATE automation_runs SET compact_checked = 1 WHERE id = ?1",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The prompt size of the last model call of a turn: the context the session held when it
    /// ended. `None` when the driver reported none.
    pub async fn turn_context_tokens(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<u64>, StoreError> {
        let turn = turn_id.to_string();
        let tokens = sqlx::query_scalar!(
            r#"SELECT json_extract(payload, '$.lastCallUsage.input')
                    + COALESCE(json_extract(payload, '$.lastCallUsage.cacheRead'), 0)
                    + COALESCE(json_extract(payload, '$.lastCallUsage.cacheCreation'), 0)
                      AS "tokens: i64"
               FROM chat_events WHERE turn_id = ?1 AND kind = 'finished'
               ORDER BY id DESC LIMIT 1"#,
            turn,
        )
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(tokens.and_then(|t| u64::try_from(t).ok()))
    }

    /// How many bytes of conversation the chat's agent session holds: the summary it began from,
    /// then its prompts, replies and tool traffic. Unlike [`Store::turn_context_tokens`] it leaves
    /// out what the CLI sends whatever was said (its system prompt and tool definitions), which no
    /// compaction shrinks.
    pub async fn session_conversation_bytes(&self, chat_id: ChatId) -> Result<u64, StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.pool.begin().await?;
        let mut sessions = crate::agent_sessions::agent_sessions_in(&mut tx, &chat).await?;
        let mut session = sessions.pop();
        // A restart carries the driver's session on under a new row; a compaction does too, but
        // leaves only its summary. An agent's own fork starts from a copy of everything before it.
        while let (Some(open), Some(before)) = (&session, sessions.pop()) {
            let goes_on = match before.end_reason {
                Some(AgentSessionEnd::Compacted) => false,
                Some(AgentSessionEnd::Forked) => true,
                _ => open.session_id.is_some() && before.session_id == open.session_id,
            };
            if !goes_on {
                break;
            }
            session = Some(before);
        }
        let after_seq = session.as_ref().map_or(0, |s| s.after_turn_seq);
        // The CLI may also have compacted by itself in the middle of a turn: only what came since
        // is left, with the summary that event holds.
        let compacted = sqlx::query!(
            r#"SELECT e.id AS "id!", t.seq AS "seq!"
               FROM chat_turns t JOIN chat_events e ON e.chat_id = t.chat_id AND e.turn_id = t.id
               WHERE t.chat_id = ?1 AND t.seq > ?2 AND t.rewound_by IS NULL
                 AND e.kind = 'compacted'
               ORDER BY e.id DESC LIMIT 1"#,
            chat,
            after_seq,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let summary = match (&compacted, &session) {
            (None, Some(session)) => session.summary.as_ref().map_or(0, String::len),
            _ => 0,
        };
        // The turn the CLI compacted in counts from that event on; its prompt is in the summary.
        let first_seq = compacted.as_ref().map_or(after_seq + 1, |c| c.seq);
        let (from_event, after_seq) = compacted.map_or((0, after_seq), |c| (c.id, c.seq));
        let prompts = sqlx::query_scalar!(
            r#"SELECT COALESCE(SUM(length(CAST(prompt AS BLOB))), 0) AS "bytes!: i64"
               FROM chat_turns
               WHERE chat_id = ?1 AND seq > ?2 AND started_at IS NOT NULL
                 AND rewound_by IS NULL"#,
            chat,
            after_seq,
        )
        .fetch_one(&mut *tx)
        .await?;
        let events = sqlx::query_scalar!(
            r#"SELECT COALESCE(SUM(length(CAST(CASE e.kind
                          WHEN 'toolCall' THEN json_extract(e.payload, '$.input')
                          WHEN 'toolResult' THEN json_extract(e.payload, '$.output')
                          WHEN 'compacted' THEN json_extract(e.payload, '$.summary')
                          ELSE json_extract(e.payload, '$.text')
                      END AS BLOB))), 0) AS "bytes!: i64"
               FROM chat_turns t JOIN chat_events e ON e.chat_id = t.chat_id AND e.turn_id = t.id
               WHERE t.chat_id = ?1 AND t.seq >= ?2 AND t.rewound_by IS NULL AND e.id >= ?3
                 AND e.kind IN ('text', 'steered', 'toolCall', 'toolResult', 'compacted')"#,
            chat,
            first_seq,
            from_event,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        let stored = u64::try_from(prompts + events).map_err(StoreError::corrupt)?;
        Ok(stored + u64::try_from(summary).map_err(StoreError::corrupt)?)
    }

    /// The run that wraps a chat turn, if the turn is an automation one.
    pub async fn automation_run_for_turn(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let turn = turn_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            turn: Some(&turn),
            ..RunFilter::default()
        };
        Ok(runs_in(&mut conn, filter).await?.into_iter().next())
    }

    /// One page of an automation's run history, newest first, keyset-paged: pass the previous page's
    /// `next` as `after`.
    pub async fn page_automation_runs(
        &self,
        automation_id: AutomationId,
        after: Option<AutomationRunPageKey>,
        limit: u32,
    ) -> Result<AutomationRunsPage, StoreError> {
        let which = RunsWhere {
            automation: Some(automation_id),
            ..RunsWhere::default()
        };
        self.page_runs(&which, after, limit).await
    }

    /// As [`Store::page_automation_runs`], of the runs of every automation that `which` picks.
    pub async fn page_runs(
        &self,
        which: &RunsWhere<'_>,
        after: Option<AutomationRunPageKey>,
        limit: u32,
    ) -> Result<AutomationRunsPage, StoreError> {
        let automation = which.automation.map(|id| id.to_string());
        let subjects = which
            .subjects
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let mut conn = self.pool.acquire().await?;
        // One row more than asked for says whether there is a next page.
        let filter = RunFilter {
            automation: automation.as_deref(),
            subjects: subjects.as_deref(),
            tag: which.tag,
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
        Ok(AutomationRunsPage { items, next })
    }

    /// The statuses of an automation's newest `limit` runs, oldest first so the newest is last: the
    /// list row's history strip. Ordered as the run history is, by `(created_at, id)`.
    pub async fn recent_automation_run_statuses(
        &self,
        automation_id: AutomationId,
        limit: u32,
    ) -> Result<Vec<AutomationRunStatus>, StoreError> {
        let automation = automation_id.to_string();
        let limit = i64::from(limit);
        let rows = sqlx::query_scalar!(
            r#"SELECT status AS "status!" FROM (
                   SELECT status, created_at, id FROM automation_runs
                   WHERE automation_id = ?1
                   ORDER BY created_at DESC, id DESC
                   LIMIT ?2)
               ORDER BY created_at ASC, id ASC"#,
            automation,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|status| status.parse().map_err(StoreError::corrupt))
            .collect()
    }

    /// The runs of `last`'s automation that ended around or after `last`, its newest run, was made:
    /// what became of them is not in `last`. Latest end first, without the skipped and cancelled.
    pub async fn overtaken_automation_runs(
        &self,
        last: &AutomationRun,
        limit: u32,
    ) -> Result<Vec<AutomationRun>, StoreError> {
        // A run made as this one ended may be told of in the same change.
        const SLACK_MS: i64 = 60_000;
        let automation = last.automation_id.to_string();
        let id = last.id.to_string();
        let since = last.created_at.0 - SLACK_MS;
        let mut conn = self.pool.acquire().await?;
        let ids = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM automation_runs
               WHERE automation_id = ?1 AND id <> ?2 AND finished_at >= ?3
                 AND status IN ('COMPLETED', 'FAILED', 'INTERRUPTED', 'USAGE_LIMITED')
               ORDER BY finished_at DESC, id DESC
               LIMIT ?4"#,
            automation,
            id,
            since,
            limit,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            runs.extend(get_run_in(&mut conn, &id).await?);
        }
        Ok(runs)
    }

    /// The automation's run that is still going (`QUEUED`, `RUNNING` or `WAITING`), newest first if somehow
    /// several (a run-now overlaps on purpose). The overlap check of D9.
    pub async fn open_automation_run(
        &self,
        automation_id: AutomationId,
    ) -> Result<Option<AutomationRun>, StoreError> {
        let automation = automation_id.to_string();
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            automation: Some(&automation),
            open_only: true,
            limit: Some(1),
            ..RunFilter::default()
        };
        Ok(runs_in(&mut conn, filter).await?.into_iter().next())
    }

    /// The runs still going that work in `checkout_id`, leaving out `except`'s own: "is another
    /// automation's unattended agent already in this working tree?" (D9).
    pub async fn open_runs_on_checkout(
        &self,
        checkout_id: CheckoutId,
        except: Option<AutomationId>,
    ) -> Result<Vec<AutomationRun>, StoreError> {
        let checkout = checkout_id.to_string();
        let except = except.map(|id| id.to_string());
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            checkout: Some(&checkout),
            except_automation: except.as_deref(),
            open_only: true,
            ..RunFilter::default()
        };
        runs_in(&mut conn, filter).await
    }

    /// Every run still going, newest first: what the scheduler checks against each automation's
    /// timeout.
    pub async fn open_automation_runs(&self) -> Result<Vec<AutomationRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let filter = RunFilter {
            open_only: true,
            ..RunFilter::default()
        };
        runs_in(&mut conn, filter).await
    }

    /// Every checkout an automation run worked in that is still registered, each with the newest
    /// run that did, newest run first. The caller decides which are per-run worktrees.
    pub async fn automation_run_checkouts(
        &self,
    ) -> Result<Vec<(ot_api::domain::Checkout, AutomationRun)>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT checkout_id AS "checkout_id!", id AS "id!"
               FROM automation_runs
               WHERE checkout_id IS NOT NULL
               ORDER BY created_at DESC, id DESC"#
        )
        .fetch_all(&self.pool)
        .await?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            if !seen.insert(row.checkout_id.clone()) {
                continue;
            }
            let checkout_id: CheckoutId = row.checkout_id.parse().map_err(StoreError::corrupt)?;
            let Some(checkout) = self.get_checkout(checkout_id).await? else {
                continue;
            };
            let Some(run) = self
                .get_automation_run(row.id.parse().map_err(StoreError::corrupt)?)
                .await?
            else {
                continue;
            };
            out.push((checkout, run));
        }
        Ok(out)
    }

    /// Record the checkout a run worked in and its path, once known: a new worktree exists only
    /// after the turn starts. Refused (`NotFound`) for an unknown run.
    pub async fn set_automation_run_checkout(
        &self,
        run_id: AutomationRunId,
        checkout_id: CheckoutId,
        path: &str,
    ) -> Result<AutomationRun, StoreError> {
        let id = run_id.to_string();
        let checkout = checkout_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE automation_runs SET checkout_id = ?2, checkout_path = ?3 WHERE id = ?1",
            id,
            checkout,
            path,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StoreError::NotFound("automation run"));
        }
        let run = get_run_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        let change = record_change(
            &mut tx,
            Change::AutomationRunChanged(run.automation_id),
            now,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(run)
    }

    /// The shell commands an automation turn's run may use without asking (the automation's
    /// `allowedCommands` when it fired); empty for any other turn.
    pub async fn chat_turn_allowed_commands(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Vec<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        turn_allowed_commands_in(&mut conn, &turn_id.to_string()).await
    }

    /// The new-worktree request an automation turn carries, if it has one.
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
