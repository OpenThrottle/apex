//! Automations (plan 9be2c046): the `automations` table, its lifecycle and the queries the scheduler
//! needs. An automation's runs, and firing one, are in `automation_runs`.
//!
//! Every write that changes an automation records an `automation.changed` (or `.deleted`) entity event in
//! the same transaction and publishes it after the commit. The caller passes `now`, so the next
//! fire is computed against the clock the scheduler is using and tests need no real time.

use ot_api::domain::{
    ApprovalState, Automation, AutomationAction, AutomationCreatedVia, AutomationDraft,
    AutomationId, AutomationRunTrigger, AutomationSpec, ChatAccess, ChatId, NewAutomation, Overlap,
    UnixMillis, Workspace,
};
use ot_automation::{AutomationError, next_fire, validate, validate_draft};
use sqlx::SqliteConnection;

use crate::automation_items::follow_watch_in;
use crate::automation_queue::cancel_waiting_in;
use crate::error::AutomationGuard;
use crate::events::record_change;
use crate::{Change, Store, StoreError};

struct AutomationRow {
    id: String,
    name: String,
    action: String,
    command: Option<String>,
    prompt: String,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    access: String,
    agent_access: String,
    destination: String,
    when_busy: String,
    compact_between_runs: bool,
    chat_id: Option<String>,
    repository_id: String,
    checkout_id: Option<String>,
    new_worktree: bool,
    base_branch: Option<String>,
    additional_repositories: String,
    spec: String,
    timezone: String,
    anchor_at: i64,
    misfire: String,
    overlap: String,
    overlap_limit: Option<i64>,
    if_interrupted: String,
    timeout_minutes: i64,
    notify_on_success: bool,
    allowed_commands: String,
    keep_worktrees: i64,
    keep_days: Option<i64>,
    tags: String,
    enabled: bool,
    next_fire_at: Option<i64>,
    last_fired_at: Option<i64>,
    imported_cron: Option<String>,
    created_via: String,
    approval_state: String,
    deleted_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

/// Rewrite every saved `allowedCommands` list into OT's format (plan 01a2804e) with
/// [`ot_automation::migrate_allowed_commands`]: `git diff:*` becomes `git diff *`. An entry that cannot
/// be rewritten is dropped and logged, never kept: a kept one would fail the automation's next save on
/// a field the user did not touch, and a driver could read it wider than OT's matcher does. Dropping
/// only narrows what a run may do, so the automation's approval and `updated_at` stay as they are.
///
/// It runs each time the database opens, after the SQL migrations. An entry already in the format is
/// left as it is, so once the lists are rewritten it changes nothing.
pub(crate) async fn migrate_allowed_commands(pool: &sqlx::SqlitePool) -> Result<(), StoreError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", allowed_commands FROM automations WHERE allowed_commands <> '[]'"#
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Ok(saved) = serde_json::from_str::<Vec<String>>(&row.allowed_commands) else {
            tracing::warn!(automation = %row.id, "allowed commands are not a list of strings; left as they are");
            continue;
        };
        let (kept, dropped) = ot_automation::migrate_allowed_commands(&saved);
        if kept == saved {
            continue;
        }
        for entry in &dropped {
            tracing::warn!(
                automation = %row.id,
                entry = %entry,
                "dropped an allowed command OT's format cannot express; add it again in the automation editor"
            );
        }
        tracing::info!(automation = %row.id, ?saved, ?kept, "rewrote allowed commands into OT's format");
        let json = serde_json::to_string(&kept).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "UPDATE automations SET allowed_commands = ?2 WHERE id = ?1",
            row.id,
            json
        )
        .execute(pool)
        .await?;
    }
    Ok(())
}

impl TryFrom<AutomationRow> for Automation {
    type Error = StoreError;

    fn try_from(row: AutomationRow) -> Result<Self, StoreError> {
        let repository_id = row.repository_id.parse().map_err(StoreError::corrupt)?;
        let workspace = match (row.new_worktree, row.checkout_id) {
            (true, _) => Workspace::NewWorktree {
                repository_id,
                base_branch: row.base_branch,
                additional_repositories: serde_json::from_str(&row.additional_repositories)
                    .map_err(StoreError::corrupt)?,
            },
            (false, Some(checkout_id)) => Workspace::Checkout {
                repository_id,
                checkout_id: checkout_id.parse().map_err(StoreError::corrupt)?,
            },
            (false, None) => return Err(StoreError::corrupt("automation has no workspace")),
        };
        let action = match (row.action.as_str(), row.command) {
            ("prompt", None) => AutomationAction::Prompt,
            ("command", Some(command)) => AutomationAction::Command { command },
            (other, _) => return Err(StoreError::corrupt(format!("automation action {other:?}"))),
        };
        let overlap = match (row.overlap.as_str(), row.overlap_limit) {
            ("skip", None) => Overlap::Skip,
            ("queue", None) => Overlap::Queue,
            ("parallel", Some(limit)) => Overlap::Parallel {
                limit: u32::try_from(limit).map_err(StoreError::corrupt)?,
            },
            (other, _) => return Err(StoreError::corrupt(format!("automation overlap {other:?}"))),
        };
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            draft: AutomationDraft {
                name: row.name,
                action,
                prompt: row.prompt,
                driver: row.driver,
                model: row.model,
                effort: row.effort,
                access: row.access.parse().map_err(StoreError::corrupt)?,
                destination: row.destination.parse().map_err(StoreError::corrupt)?,
                when_busy: row.when_busy.parse().map_err(StoreError::corrupt)?,
                compact_between_runs: row.compact_between_runs,
                workspace,
                spec: serde_json::from_str(&row.spec).map_err(StoreError::corrupt)?,
                timezone: row.timezone,
                misfire: row.misfire.parse().map_err(StoreError::corrupt)?,
                overlap,
                if_interrupted: row.if_interrupted.parse().map_err(StoreError::corrupt)?,
                agent_access: row.agent_access.parse().map_err(StoreError::corrupt)?,
                timeout_minutes: u32::try_from(row.timeout_minutes).map_err(StoreError::corrupt)?,
                notify_on_success: row.notify_on_success,
                allowed_commands: serde_json::from_str(&row.allowed_commands)
                    .map_err(StoreError::corrupt)?,
                keep_worktrees: u32::try_from(row.keep_worktrees).map_err(StoreError::corrupt)?,
                keep_days: row
                    .keep_days
                    .map(u32::try_from)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                tags: serde_json::from_str(&row.tags).map_err(StoreError::corrupt)?,
            },
            chat_id: row
                .chat_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            anchor_at: UnixMillis(row.anchor_at),
            enabled: row.enabled,
            next_fire_at: row.next_fire_at.map(UnixMillis),
            last_fired_at: row.last_fired_at.map(UnixMillis),
            imported_cron: row.imported_cron,
            created_via: row.created_via.parse().map_err(StoreError::corrupt)?,
            approval_state: row.approval_state.parse().map_err(StoreError::corrupt)?,
            deleted_at: row.deleted_at.map(UnixMillis),
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// The automations matching the filters, newest first. `id` picks one (soft-deleted or not);
/// without it, soft-deleted automations are left out. `due_at` keeps the enabled ones whose next
/// fire is at or before it.
async fn automations_in(
    conn: &mut SqliteConnection,
    id: Option<&str>,
    due_at: Option<i64>,
) -> Result<Vec<Automation>, StoreError> {
    sqlx::query_as!(
        AutomationRow,
        r#"SELECT id AS "id!", name AS "name!", action AS "action!", command, prompt AS "prompt!", driver AS "driver!", model,
                  effort, access AS "access!", agent_access AS "agent_access!", destination AS "destination!", when_busy AS "when_busy!",
                  compact_between_runs AS "compact_between_runs!: bool", chat_id,
                  repository_id AS "repository_id!", checkout_id,
                  new_worktree AS "new_worktree!: bool", base_branch,
                  additional_repositories AS "additional_repositories!", spec AS "spec!",
                  timezone AS "timezone!", anchor_at AS "anchor_at!", misfire AS "misfire!",
                  overlap AS "overlap!", overlap_limit, if_interrupted AS "if_interrupted!",
                  timeout_minutes AS "timeout_minutes!",
                  notify_on_success AS "notify_on_success!: bool",
                  allowed_commands AS "allowed_commands!",
                  keep_worktrees AS "keep_worktrees!", keep_days, tags AS "tags!",
                  enabled AS "enabled!: bool",
                  next_fire_at, last_fired_at, imported_cron, deleted_at,
                  created_via AS "created_via!", approval_state AS "approval_state!",
                  created_at AS "created_at!", updated_at AS "updated_at!"
           FROM automations
           WHERE ((?1 IS NULL AND deleted_at IS NULL) OR id = ?1)
             AND (?2 IS NULL OR (enabled = 1 AND next_fire_at <= ?2))
           ORDER BY created_at DESC, id DESC"#,
        id,
        due_at,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Automation::try_from)
    .collect()
}

pub(crate) async fn get_automation_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Automation>, StoreError> {
    Ok(automations_in(conn, Some(id), None)
        .await?
        .into_iter()
        .next())
}

/// A live (not soft-deleted) automation, or `NotFound`.
pub(crate) async fn live_automation_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Automation, StoreError> {
    get_automation_in(conn, id)
        .await?
        .filter(|automation| automation.deleted_at.is_none())
        .ok_or(StoreError::NotFound("automation"))
}

/// A workspace as the columns store it: `(repository_id, checkout_id, new_worktree, base_branch,
/// additional_repositories)`; the last is a JSON array.
type WorkspaceColumns<'a> = (String, Option<String>, bool, Option<&'a str>, String);

fn workspace_columns(workspace: &Workspace) -> Result<WorkspaceColumns<'_>, StoreError> {
    Ok(match workspace {
        Workspace::Checkout {
            repository_id,
            checkout_id,
        } => (
            repository_id.to_string(),
            Some(checkout_id.to_string()),
            false,
            None,
            "[]".to_owned(),
        ),
        Workspace::NewWorktree {
            repository_id,
            base_branch,
            additional_repositories,
        } => (
            repository_id.to_string(),
            None,
            true,
            base_branch.as_deref(),
            serde_json::to_string(additional_repositories).map_err(StoreError::corrupt)?,
        ),
    })
}

/// The repository and checkout a workspace names must be registered, and the checkout must be one
/// of that repository's; an archived repository takes no new automation.
async fn check_workspace_in(
    conn: &mut SqliteConnection,
    workspace: &Workspace,
) -> Result<(), StoreError> {
    let repository_id = workspace.repository_id();
    let id = repository_id.to_string();
    let archived = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "archived!: bool" FROM repositories WHERE id = ?1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AutomationError::UnknownRepository(repository_id))?;
    if archived {
        return Err(AutomationError::ArchivedRepository(repository_id).into());
    }
    if let Some(checkout_id) = workspace.checkout_id() {
        let id = checkout_id.to_string();
        let owner = sqlx::query_scalar!(
            r#"SELECT repository_id AS "repository_id!" FROM repository_checkouts WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(AutomationError::UnknownCheckout(checkout_id))?;
        if owner != repository_id.to_string() {
            return Err(AutomationError::CheckoutNotInRepository {
                repository_id,
                checkout_id,
            }
            .into());
        }
    }
    Ok(())
}

/// The next fire for an automation that is enabled as of `now`: counted from `anchor`, strictly
/// after `after`.
pub(crate) fn next_fire_for(
    spec: &AutomationSpec,
    timezone: &str,
    anchor: UnixMillis,
    after: UnixMillis,
) -> Result<Option<UnixMillis>, StoreError> {
    Ok(next_fire(spec, timezone, anchor, after)?)
}

/// Agents may not make an automation that runs, or lets a command's agents run, with full access or in
/// Auto.
fn check_agent_access(draft: &AutomationDraft) -> Result<(), StoreError> {
    for access in [draft.access, draft.agent_access] {
        match access {
            ChatAccess::FullAccess => return Err(AutomationGuard::FullAccess.into()),
            ChatAccess::Auto => return Err(AutomationGuard::Auto.into()),
            ChatAccess::Supervised | ChatAccess::AutoAcceptEdits => {}
        }
    }
    Ok(())
}

/// Agents may change or delete only the automations agents created.
pub(crate) fn check_agent_owned(automation: &Automation) -> Result<(), StoreError> {
    if automation.created_via == AutomationCreatedVia::Mcp {
        Ok(())
    } else {
        Err(AutomationGuard::NotAgentOwned.into())
    }
}

/// A trigger from outside this computer is the user's to make: an agent could otherwise point an
/// outside sender at its own prompt (plan 01a2a1b8, threat model; A11 of plan a499dbeb).
fn check_agent_spec(spec: &AutomationSpec) -> Result<(), StoreError> {
    let what = match spec.outside_trigger() {
        None => return Ok(()),
        Some(AutomationRunTrigger::Webhook) => "a webhook automation",
        Some(_) => "an automation that new issues or pull requests start",
    };
    Err(StoreError::Invalid(format!(
        "an agent may not create, change or delete {what}"
    )))
}

fn spec_json(spec: &AutomationSpec) -> Result<String, StoreError> {
    serde_json::to_string(spec).map_err(StoreError::corrupt)
}

/// How many live automations agents may have made at once.
pub const AGENT_AUTOMATION_CAP: u32 = 10;

/// Who a write is for, which decides the guardrails it runs under.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Writer {
    /// A person, in an app or `ot`.
    User,
    /// An agent, through `ot-mcp`.
    Agent,
}

impl Store {
    /// Create an automation, after checking it whole (`validate_draft`, then that its repository and
    /// checkout exist). Enabled, it gets its anchor (`now`) and first `next_fire_at`.
    pub async fn create_automation(
        &self,
        new: NewAutomation,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        validate_draft(&new.draft, now)?;
        self.insert_automation(new, now, Writer::User).await
    }

    /// Create an automation for an agent. Whatever the request says, the automation is `createdVia:
    /// mcp`, **disabled** and `approvalState: pending` until a person approves it
    /// ([`Store::approve_automation`]). It needs an idempotency key (a retry with the same key
    /// returns the automation the first try made), it may not have full access, and agents may have
    /// at most [`AGENT_AUTOMATION_CAP`] live automations. An id or an imported cron in the request is
    /// ignored.
    pub async fn create_automation_as_agent(
        &self,
        new: NewAutomation,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        let key = new
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .ok_or(AutomationGuard::KeyRequired)?
            .to_owned();
        check_agent_access(&new.draft)?;
        check_agent_spec(&new.draft.spec)?;
        validate_draft(&new.draft, now)?;
        let new = NewAutomation {
            id: None,
            enabled: false,
            imported_cron: None,
            idempotency_key: Some(key),
            ..new
        };
        self.insert_automation(new, now, Writer::Agent).await
    }

    async fn insert_automation(
        &self,
        new: NewAutomation,
        now: UnixMillis,
        writer: Writer,
    ) -> Result<Automation, StoreError> {
        let draft = &new.draft;
        let id = new.id.unwrap_or_else(AutomationId::new_v7).to_string();
        let agent = writer == Writer::Agent;
        let (created_via, approval) = if agent {
            (AutomationCreatedVia::Mcp, ApprovalState::Pending)
        } else {
            (AutomationCreatedVia::App, ApprovalState::Approved)
        };
        let (created_via, approval) = (created_via.as_str(), approval.as_str());
        // Only an agent's retries are deduplicated: the key means nothing to a person's client.
        let key = if agent {
            new.idempotency_key.clone()
        } else {
            None
        };
        let next = if new.enabled {
            next_fire_for(&draft.spec, &draft.timezone, now, now)?
        } else {
            None
        };
        let (repository_id, checkout_id, new_worktree, base_branch, additional_repositories) =
            workspace_columns(&draft.workspace)?;
        let access = draft.access.as_str();
        let destination = draft.destination.as_str();
        let when_busy = draft.when_busy.as_str();
        let compact_between_runs = draft.compact_between_runs;
        let misfire = draft.misfire.as_str();
        let (action, command) = (draft.action.kind(), draft.command());
        let (overlap, overlap_limit) = (draft.overlap.kind(), draft.overlap.limit());
        let if_interrupted = draft.if_interrupted.as_str();
        let agent_access = draft.agent_access.as_str();
        let spec = spec_json(&draft.spec)?;
        let allowed_commands =
            serde_json::to_string(&draft.allowed_commands).map_err(StoreError::corrupt)?;
        let tags = serde_json::to_string(&draft.tags).map_err(StoreError::corrupt)?;
        let (next, now_millis) = (next.map(|at| at.0), now.0);
        let mut tx = self.begin().await?;
        if let Some(key) = &key {
            let existing = sqlx::query_scalar!(
                r#"SELECT id AS "id!" FROM automations
                   WHERE idempotency_key = ?1 AND deleted_at IS NULL"#,
                key,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(existing) = existing {
                return live_automation_in(&mut tx, &existing).await;
            }
        }
        if agent {
            let live = sqlx::query_scalar!(
                r#"SELECT COUNT(*) AS "live!: i64" FROM automations
                   WHERE created_via = 'mcp' AND deleted_at IS NULL"#,
            )
            .fetch_one(&mut *tx)
            .await?;
            if live >= i64::from(AGENT_AUTOMATION_CAP) {
                return Err(AutomationGuard::CapReached {
                    max: AGENT_AUTOMATION_CAP,
                }
                .into());
            }
        }
        check_workspace_in(&mut tx, &draft.workspace).await?;
        sqlx::query!(
            "INSERT INTO automations (id, name, prompt, driver, model, effort, access, destination,
                                    repository_id, checkout_id, new_worktree, base_branch, spec,
                                    timezone, anchor_at, misfire, timeout_minutes, enabled,
                                    next_fire_at, imported_cron, created_via, approval_state,
                                    idempotency_key, notify_on_success, allowed_commands,
                                    keep_worktrees, keep_days, additional_repositories,
                                    when_busy, compact_between_runs, created_at, updated_at,
                                    action, command, overlap, overlap_limit, if_interrupted,
                                    agent_access, tags)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?15, ?15,
                     ?31, ?32, ?33, ?34, ?35, ?36, ?37)",
            id,
            draft.name,
            draft.prompt,
            draft.driver,
            draft.model,
            draft.effort,
            access,
            destination,
            repository_id,
            checkout_id,
            new_worktree,
            base_branch,
            spec,
            draft.timezone,
            now_millis,
            misfire,
            draft.timeout_minutes,
            new.enabled,
            next,
            new.imported_cron,
            created_via,
            approval,
            key,
            draft.notify_on_success,
            allowed_commands,
            draft.keep_worktrees,
            draft.keep_days,
            additional_repositories,
            when_busy,
            compact_between_runs,
            action,
            command,
            overlap,
            overlap_limit,
            if_interrupted,
            agent_access,
            tags,
        )
        .execute(&mut *tx)
        .await?;
        follow_watch_in(&mut tx, None, &id, now).await?;
        let automation = live_automation_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(automation)
    }

    /// Replace an automation's editable fields. It is re-checked as on create, its anchor moves to
    /// `now` and, when enabled, its next fire is recomputed from `now` (D12). Its own chat and
    /// its history stay. A change to what an agent-made command runs, what starts it or where puts
    /// it back to disabled and `pending`
    /// ([`AutomationDraft::command_needs_approval_again`](ot_api::domain::AutomationDraft)).
    pub async fn update_automation(
        &self,
        id: AutomationId,
        draft: AutomationDraft,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        self.update_automation_for(id, draft, now, Writer::User)
            .await
    }

    /// [`Store::update_automation`] for an agent: only an automation agents created, never with full
    /// access, and the change puts it back to **disabled** and `pending`, so what the user approved
    /// is what runs.
    pub async fn update_automation_as_agent(
        &self,
        id: AutomationId,
        draft: AutomationDraft,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        check_agent_access(&draft)?;
        check_agent_spec(&draft.spec)?;
        self.update_automation_for(id, draft, now, Writer::Agent)
            .await
    }

    async fn update_automation_for(
        &self,
        id: AutomationId,
        draft: AutomationDraft,
        now: UnixMillis,
        writer: Writer,
    ) -> Result<Automation, StoreError> {
        validate_draft(&draft, now)?;
        let id = id.to_string();
        let (repository_id, checkout_id, new_worktree, base_branch, additional_repositories) =
            workspace_columns(&draft.workspace)?;
        let access = draft.access.as_str();
        let destination = draft.destination.as_str();
        let when_busy = draft.when_busy.as_str();
        let compact_between_runs = draft.compact_between_runs;
        let misfire = draft.misfire.as_str();
        let (action, command) = (draft.action.kind(), draft.command());
        let (overlap, overlap_limit) = (draft.overlap.kind(), draft.overlap.limit());
        let if_interrupted = draft.if_interrupted.as_str();
        let agent_access = draft.agent_access.as_str();
        let spec = spec_json(&draft.spec)?;
        let allowed_commands =
            serde_json::to_string(&draft.allowed_commands).map_err(StoreError::corrupt)?;
        let tags = serde_json::to_string(&draft.tags).map_err(StoreError::corrupt)?;
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_automation_in(&mut tx, &id).await?;
        let agent = writer == Writer::Agent;
        if agent {
            check_agent_owned(&current)?;
            // The user may have given it a trigger from outside since.
            check_agent_spec(&current.draft.spec)?;
        }
        check_workspace_in(&mut tx, &draft.workspace).await?;
        // An agent's edit takes the automation back to waiting for approval. So does anyone's edit of
        // the command, trigger or workspace of a command an agent proposed (plan 735b50a9, C5).
        let again = current.created_via == AutomationCreatedVia::Mcp
            && current.draft.command_needs_approval_again(&draft);
        let (enabled, approval) = if agent || again {
            (false, ApprovalState::Pending.as_str())
        } else {
            (current.enabled, current.approval_state.as_str())
        };
        let next = if enabled {
            next_fire_for(&draft.spec, &draft.timezone, now, now)?.map(|at| at.0)
        } else {
            None
        };
        sqlx::query!(
            "UPDATE automations
             SET name = ?2, prompt = ?3, driver = ?4, model = ?5, effort = ?6, access = ?7,
                 destination = ?8, repository_id = ?9, checkout_id = ?10, new_worktree = ?11,
                 base_branch = ?12, spec = ?13, timezone = ?14, misfire = ?15,
                 timeout_minutes = ?16, anchor_at = ?17, next_fire_at = ?18, updated_at = ?17,
                 enabled = ?19, approval_state = ?20, notify_on_success = ?21,
                 allowed_commands = ?22, keep_worktrees = ?23, keep_days = ?24,
                 additional_repositories = ?25, when_busy = ?26, compact_between_runs = ?27,
                 action = ?28, command = ?29, overlap = ?30, overlap_limit = ?31,
                 if_interrupted = ?32, agent_access = ?33, tags = ?34
             WHERE id = ?1",
            id,
            draft.name,
            draft.prompt,
            draft.driver,
            draft.model,
            draft.effort,
            access,
            destination,
            repository_id,
            checkout_id,
            new_worktree,
            base_branch,
            spec,
            draft.timezone,
            misfire,
            draft.timeout_minutes,
            now_millis,
            next,
            enabled,
            approval,
            draft.notify_on_success,
            allowed_commands,
            draft.keep_worktrees,
            draft.keep_days,
            additional_repositories,
            when_busy,
            compact_between_runs,
            action,
            command,
            overlap,
            overlap_limit,
            if_interrupted,
            agent_access,
            tags,
        )
        .execute(&mut *tx)
        .await?;
        follow_watch_in(&mut tx, Some(&current), &id, now).await?;
        let cancelled = if agent || again {
            cancel_waiting_in(
                &mut tx,
                &id,
                "the automation changed and needs approval again",
                now,
            )
            .await?
        } else {
            None
        };
        let automation = live_automation_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes(cancelled.into_iter().chain([change]));
        Ok(automation)
    }

    /// Add one entry to an automation's `allowedCommands` (plan 01a2804e): what "Allow on every run
    /// of <automation>" on a permission card writes. Unlike [`Store::update_automation`] it touches
    /// only the list and `updated_at`: the anchor, the next fire, `enabled` and `approvalState`
    /// stay as they are, since the click is the user's own write.
    ///
    /// In one transaction it loads the live automation (a deleted one is `NotFound`), returns it
    /// unchanged when the entry is already on the list, refuses a full list
    /// ([`AutomationGuard::AllowedCommandsFull`]), checks the list with the entry added
    /// (`check_allowed_commands`), and asks `driver_check` whether the automation's driver can
    /// express the entry, passing the driver id; its error is returned as it is.
    pub async fn add_automation_allowed_command(
        &self,
        id: AutomationId,
        entry: &str,
        now: UnixMillis,
        driver_check: impl FnOnce(&str) -> Result<(), StoreError>,
    ) -> Result<Automation, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let current = live_automation_in(&mut tx, &id).await?;
        let mut commands = current.draft.allowed_commands.clone();
        if commands.iter().any(|existing| existing == entry) {
            return Ok(current);
        }
        if commands.len() >= ot_automation::MAX_ALLOWED_COMMANDS {
            return Err(AutomationGuard::AllowedCommandsFull {
                max: ot_automation::MAX_ALLOWED_COMMANDS,
            }
            .into());
        }
        commands.push(entry.to_owned());
        ot_automation::check_allowed_commands(&commands)?;
        driver_check(&current.draft.driver)?;
        let json = serde_json::to_string(&commands).map_err(StoreError::corrupt)?;
        let now_millis = now.0;
        sqlx::query!(
            "UPDATE automations SET allowed_commands = ?2, updated_at = ?3 WHERE id = ?1",
            id,
            json,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let automation = live_automation_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(automation)
    }

    /// Enable or disable an automation. Enabling resets the anchor and computes the next fire from
    /// `now`, and is refused for a spec that can no longer fire (a `once` that has passed).
    /// Disabling clears `next_fire_at` and cancels the runs that wait their turn.
    pub async fn set_automation_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        let id = id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_automation_in(&mut tx, &id).await?;
        if enabled && current.approval_state == ApprovalState::Pending {
            return Err(AutomationGuard::ApprovalPending.into());
        }
        let draft = &current.draft;
        let next = if enabled {
            validate(&draft.spec, &draft.timezone, now)?;
            next_fire_for(&draft.spec, &draft.timezone, now, now)?.map(|at| at.0)
        } else {
            None
        };
        sqlx::query!(
            "UPDATE automations
             SET enabled = ?2, next_fire_at = ?3, anchor_at = CASE WHEN ?2 THEN ?4 ELSE anchor_at END,
                 updated_at = ?4
             WHERE id = ?1",
            id,
            enabled,
            next,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        follow_watch_in(&mut tx, Some(&current), &id, now).await?;
        let cancelled = if !enabled {
            cancel_waiting_in(&mut tx, &id, "the automation was turned off", now).await?
        } else {
            None
        };
        let automation = live_automation_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes(cancelled.into_iter().chain([change]));
        Ok(automation)
    }

    /// Copy an automation as a new, **disabled** one named `<name> (copy)`. It has no chat of its own
    /// yet, no history and none of the source's saved state.
    pub async fn duplicate_automation(
        &self,
        id: AutomationId,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        let source = id.to_string();
        let new_id = AutomationId::new_v7().to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        live_automation_in(&mut tx, &source).await?;
        // Copied in SQL, so a column added later is not forgotten here.
        sqlx::query!(
            "INSERT INTO automations (id, name, prompt, driver, model, effort, access, destination,
                                    repository_id, checkout_id, new_worktree, base_branch, spec,
                                    timezone, anchor_at, misfire, timeout_minutes, enabled,
                                    imported_cron, notify_on_success, allowed_commands,
                                    keep_worktrees, keep_days, additional_repositories,
                                    when_busy, compact_between_runs, action, command, overlap,
                                    overlap_limit, if_interrupted, agent_access, tags,
                                    created_at, updated_at)
             SELECT ?2, name || ' (copy)', prompt, driver, model, effort, access, destination,
                    repository_id, checkout_id, new_worktree, base_branch, spec, timezone, ?3,
                    misfire, timeout_minutes, 0, imported_cron, notify_on_success, allowed_commands,
                    keep_worktrees, keep_days, additional_repositories, when_busy, compact_between_runs,
                    action, command, overlap, overlap_limit, if_interrupted, agent_access, tags,
                    ?3, ?3
             FROM automations WHERE id = ?1",
            source,
            new_id,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let automation = live_automation_in(&mut tx, &new_id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(automation)
    }

    /// Soft-delete an automation: it stops firing and leaves the list; its runs and chats stay.
    pub async fn delete_automation(
        &self,
        id: AutomationId,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        self.delete_automation_for(id, now, Writer::User).await
    }

    /// [`Store::delete_automation`] for an agent: only an automation agents created, and
    /// that nothing outside starts by now.
    pub async fn delete_automation_as_agent(
        &self,
        id: AutomationId,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        self.delete_automation_for(id, now, Writer::Agent).await
    }

    async fn delete_automation_for(
        &self,
        id: AutomationId,
        now: UnixMillis,
        writer: Writer,
    ) -> Result<Automation, StoreError> {
        let id = id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_automation_in(&mut tx, &id).await?;
        if writer == Writer::Agent {
            check_agent_owned(&current)?;
            check_agent_spec(&current.draft.spec)?;
        }
        sqlx::query!(
            "UPDATE automations SET deleted_at = ?2, enabled = 0, next_fire_at = NULL, updated_at = ?2
             WHERE id = ?1",
            id,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let cancelled = cancel_waiting_in(&mut tx, &id, "the automation was deleted", now).await?;
        // Its endpoint and deliveries go with it, and its relay token is queued for revoking.
        crate::webhooks::remove_webhook_in(&mut tx, &id, now).await?;
        crate::automation_state::delete_state_in(&mut tx, &id).await?;
        let automation = get_automation_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("automation"))?;
        let change = record_change(&mut tx, Change::AutomationDeleted(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes(cancelled.into_iter().chain([change]));
        Ok(automation)
    }

    /// Approve an agent-made automation: it leaves `pending`, is enabled and gets its anchor and
    /// first fire from `now`. This is the person's call (an app's button); the daemon refuses it
    /// on an agent's connection before it gets here. Approving an automation that is already
    /// approved changes nothing. A spec that can no longer fire (a `once` that has passed) is
    /// refused and the automation stays pending.
    pub async fn approve_automation(
        &self,
        id: AutomationId,
        now: UnixMillis,
    ) -> Result<Automation, StoreError> {
        let id = id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_automation_in(&mut tx, &id).await?;
        if current.approval_state == ApprovalState::Approved {
            return Ok(current);
        }
        let draft = &current.draft;
        validate(&draft.spec, &draft.timezone, now)?;
        let next = next_fire_for(&draft.spec, &draft.timezone, now, now)?.map(|at| at.0);
        sqlx::query!(
            "UPDATE automations
             SET approval_state = 'approved', enabled = 1, next_fire_at = ?2, anchor_at = ?3,
                 updated_at = ?3
             WHERE id = ?1",
            id,
            next,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        follow_watch_in(&mut tx, Some(&current), &id, now).await?;
        let automation = live_automation_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(automation)
    }

    /// An automation by id, soft-deleted or not.
    pub async fn get_automation(&self, id: AutomationId) -> Result<Option<Automation>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_automation_in(&mut conn, &id.to_string()).await
    }

    /// Every automation that is not soft-deleted, newest first.
    pub async fn list_automations(&self) -> Result<Vec<Automation>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        automations_in(&mut conn, None, None).await
    }

    /// The enabled automations whose next fire is at or before `now`, earliest first.
    pub async fn due_automations(&self, now: UnixMillis) -> Result<Vec<Automation>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut due = automations_in(&mut conn, None, Some(now.0)).await?;
        due.sort_by_key(|automation| (automation.next_fire_at, automation.id));
        Ok(due)
    }

    /// The earliest `next_fire_at` of any enabled automation: when the scheduler should wake next.
    pub async fn earliest_next_fire(&self) -> Result<Option<UnixMillis>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT MIN(next_fire_at) AS "at: i64" FROM automations
               WHERE enabled = 1 AND deleted_at IS NULL AND next_fire_at IS NOT NULL"#,
        )
        .fetch_one(&self.pool)
        .await?
        .map(UnixMillis))
    }

    /// The earliest instant after `after` that the Mac should be awake for: the next fire of an
    /// enabled, approved automation, or when a queued `resume` run's delayed turn becomes due.
    /// What the "wake for automation runs" setting registers a wake for (a minute earlier).
    pub async fn earliest_wake_target(
        &self,
        after: UnixMillis,
    ) -> Result<Option<UnixMillis>, StoreError> {
        let after = after.0;
        Ok(sqlx::query_scalar!(
            r#"SELECT MIN(at) AS "at: i64" FROM (
                   SELECT next_fire_at AS at FROM automations
                   WHERE enabled = 1 AND approval_state = 'approved' AND deleted_at IS NULL
                     AND next_fire_at IS NOT NULL
                   UNION ALL
                   SELECT j.run_after AS at FROM automation_runs r
                   JOIN jobs j ON j.kind = 'chat_turn' AND j.status = 'QUEUED'
                              AND json_extract(j.payload, '$.turnId') = r.turn_id
                   WHERE r.status = 'QUEUED' AND r.trigger = 'resume' AND r.waits_turn = 0
               ) WHERE at > ?1"#,
            after,
        )
        .fetch_one(&self.pool)
        .await?
        .map(UnixMillis))
    }
}

/// Point a `chat` automation at its own chat, the one its first fire made.
pub(crate) async fn set_automation_chat_in(
    conn: &mut SqliteConnection,
    id: &str,
    chat_id: ChatId,
) -> Result<(), StoreError> {
    let chat_id = chat_id.to_string();
    sqlx::query!(
        "UPDATE automations SET chat_id = ?2 WHERE id = ?1",
        id,
        chat_id
    )
    .execute(conn)
    .await?;
    Ok(())
}
