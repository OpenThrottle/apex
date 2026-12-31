//! What worktree cleanup (OT plan 4ae66d2c) reads and writes: how a managed checkout is used, and the
//! `worktree.*` decision events.

use ot_api::domain::{
    ChatId, ChatTurnId, CheckoutId, PlanId, RepositoryId, UnixMillis, WorkStatus,
};
use ot_api::{CleanupAction, WorktreeCleanupEntry, WorktreeCleanupEvent};

use crate::{Store, StoreError};

/// Who and what references a checkout, for the cleanup policies and guards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckoutUsage {
    /// Plan runs on it, by link or by path, settled or not.
    pub plan_runs: i64,
    /// Plan runs on it that have not settled.
    pub open_plan_runs: i64,
    /// The newest time a plan run on it was updated or settled.
    pub last_run_at: Option<UnixMillis>,
    /// Chats (deleted or not) that target it.
    pub chats: i64,
    /// Chats that target it and still count: not deleted, or deleted after the cutoff.
    pub live_chats: i64,
    /// Chat turns, in a chat or of a turn that targets it, that are `QUEUED` or `RUNNING`.
    pub active_turns: i64,
    /// The newest time a turn of a chat that targets it ended.
    pub last_turn_at: Option<UnixMillis>,
    /// Automation command runs (plan 735b50a9) in it, or in a worktree on the same `automation/`
    /// branch (one run's worktrees of several repositories), that still count: not settled, or of
    /// an automation that is not deleted. They have no chat to show for it.
    pub command_runs: i64,
    /// Those that have not settled.
    pub open_command_runs: i64,
}

impl CheckoutUsage {
    /// Whether something still works in it or may come back to it.
    #[must_use]
    pub const fn in_use(&self) -> bool {
        self.open_plan_runs > 0
            || self.live_chats > 0
            || self.active_turns > 0
            || self.command_runs > 0
    }
}

/// What a checkout's runs say about keeping it as a loop slot's warm worktree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckoutSlotState {
    /// The run most recently active on it settled `COMPLETED`.
    pub latest_completed: bool,
    /// The head commit of the newest settled run on it that opened a pull request: the commit
    /// that pull request carries.
    pub pr_head_sha: Option<String>,
}

impl Store {
    /// What the runs on `id` (by link or by path) say about reusing it for another plan: how
    /// the latest one ended and the commit of the newest pull request one of them opened.
    pub async fn checkout_slot_state(
        &self,
        id: CheckoutId,
    ) -> Result<CheckoutSlotState, StoreError> {
        let id = id.to_string();
        let row = sqlx::query!(
            r#"SELECT
                 (SELECT r.status = 'COMPLETED' FROM plan_runs r
                   WHERE r.checkout_id = c.id OR r.checkout = c.path
                   ORDER BY coalesce(r.settled_at, r.updated_at) DESC, r.id DESC LIMIT 1)
                   AS "latest_completed?: bool",
                 (SELECT r.head_sha FROM plan_runs r
                   WHERE (r.checkout_id = c.id OR r.checkout = c.path)
                     AND r.settled_at IS NOT NULL AND r.pr_number IS NOT NULL
                   ORDER BY r.settled_at DESC, r.id DESC LIMIT 1) AS "pr_head_sha?: String"
               FROM repository_checkouts c
               WHERE c.id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("checkout"))?;
        Ok(CheckoutSlotState {
            latest_completed: row.latest_completed.unwrap_or(false),
            pr_head_sha: row.pr_head_sha,
        })
    }

    /// The plans with a run on `id` (by link or by path) that are not settled: `BLOCKED`,
    /// `IN_PROGRESS`, `PENDING` or `QUEUED`, oldest id first. A loop never takes over a worktree
    /// such a plan still has (OT plan 01a27d90): its next run, or a person fixing it, expects to
    /// find the plan's branch there. A deleted plan's runs are gone with it, so it never counts.
    pub async fn checkout_unsettled_plans(
        &self,
        id: CheckoutId,
    ) -> Result<Vec<(PlanId, WorkStatus)>, StoreError> {
        let id = id.to_string();
        sqlx::query!(
            r#"SELECT DISTINCT p.id AS "id!", p.status AS "status!"
               FROM repository_checkouts c
               JOIN plan_runs r ON r.checkout_id = c.id OR r.checkout = c.path
               JOIN plans p ON p.id = r.plan_id
               WHERE c.id = ?1
                 AND p.status IN ('BLOCKED', 'IN_PROGRESS', 'PENDING', 'QUEUED')
               ORDER BY p.id"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            let plan: PlanId = row.id.parse().map_err(StoreError::corrupt)?;
            let status: WorkStatus = row.status.parse().map_err(StoreError::corrupt)?;
            Ok((plan, status))
        })
        .collect()
    }

    /// How `id` is used. A chat deleted at or before `chat_cutoff` no longer counts as live: pass
    /// "now minus 24 hours" (OT plan 4ae66d2c).
    pub async fn checkout_usage(
        &self,
        id: CheckoutId,
        chat_cutoff: UnixMillis,
    ) -> Result<CheckoutUsage, StoreError> {
        let id = id.to_string();
        let cutoff = chat_cutoff.0;
        let row = sqlx::query!(
            r#"SELECT
                 (SELECT count(*) FROM plan_runs r
                   WHERE r.checkout_id = c.id OR r.checkout = c.path) AS "plan_runs!: i64",
                 (SELECT count(*) FROM plan_runs r
                   WHERE r.settled_at IS NULL AND (r.checkout_id = c.id OR r.checkout = c.path))
                   AS "open_plan_runs!: i64",
                 (SELECT max(max(r.updated_at, coalesce(r.settled_at, 0))) FROM plan_runs r
                   WHERE r.checkout_id = c.id OR r.checkout = c.path) AS "last_run_at?: i64",
                 (SELECT count(*) FROM chats ch
                   WHERE EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = c.id))
                   AS "chats!: i64",
                 (SELECT count(*) FROM chats ch
                   WHERE EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = c.id)
                     AND (ch.deleted_at IS NULL OR ch.deleted_at > ?2)) AS "live_chats!: i64",
                 (SELECT count(*) FROM chat_turns t JOIN chats ch ON ch.id = t.chat_id
                   WHERE t.status IN ('QUEUED', 'RUNNING')
                     AND (EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = c.id)
                          OR EXISTS (SELECT 1 FROM json_each(t.targets) j WHERE j.value = c.id)))
                   AS "active_turns!: i64",
                 (SELECT max(t.finished_at) FROM chat_turns t JOIN chats ch ON ch.id = t.chat_id
                   WHERE EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = c.id))
                   AS "last_turn_at?: i64",
                 (SELECT count(*) FROM automation_runs r
                   JOIN automations s ON s.id = r.automation_id
                   JOIN repository_checkouts f ON f.id = r.checkout_id
                   WHERE r.command IS NOT NULL
                     AND (f.id = c.id OR (f.branch = c.branch
                            AND (c.branch LIKE 'automation/%' OR c.branch LIKE 'schedule/%')))
                     AND (s.deleted_at IS NULL OR r.status IN ('QUEUED', 'RUNNING', 'WAITING')))
                   AS "command_runs!: i64",
                 (SELECT count(*) FROM automation_runs r
                   JOIN repository_checkouts f ON f.id = r.checkout_id
                   WHERE r.command IS NOT NULL
                     AND (f.id = c.id OR (f.branch = c.branch
                            AND (c.branch LIKE 'automation/%' OR c.branch LIKE 'schedule/%')))
                     AND r.status IN ('QUEUED', 'RUNNING', 'WAITING'))
                   AS "open_command_runs!: i64"
               FROM repository_checkouts c
               WHERE c.id = ?1"#,
            id,
            cutoff,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("checkout"))?;
        Ok(CheckoutUsage {
            plan_runs: row.plan_runs,
            open_plan_runs: row.open_plan_runs,
            last_run_at: row.last_run_at.filter(|at| *at > 0).map(UnixMillis),
            chats: row.chats,
            live_chats: row.live_chats,
            active_turns: row.active_turns,
            last_turn_at: row.last_turn_at.map(UnixMillis),
            command_runs: row.command_runs,
            open_command_runs: row.open_command_runs,
        })
    }

    /// The threads that work in `id` and are not deleted, each with its latest turn that began: where
    /// a notice about the worktree goes.
    pub async fn chats_on_checkout(
        &self,
        id: CheckoutId,
    ) -> Result<Vec<(ChatId, Option<ChatTurnId>)>, StoreError> {
        let id = id.to_string();
        sqlx::query!(
            r#"SELECT ch.id AS "chat!",
                      (SELECT t.id FROM chat_turns t
                        WHERE t.chat_id = ch.id AND t.status <> 'QUEUED' AND t.rewound_by IS NULL
                        ORDER BY t.seq DESC LIMIT 1) AS "turn?: String"
               FROM chats ch
               WHERE ch.deleted_at IS NULL
                 AND EXISTS (SELECT 1 FROM json_each(ch.targets) j WHERE j.value = ?1)
               ORDER BY ch.id"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            let turn = row
                .turn
                .map(|turn| turn.parse().map_err(StoreError::corrupt))
                .transpose()?;
            Ok((row.chat.parse().map_err(StoreError::corrupt)?, turn))
        })
        .collect()
    }

    /// Record a cleanup decision as its [`CleanupAction::event_kind`] event on the checkout. A
    /// decision identical to the previous one of its sort, removing or freeing (an hourly pass
    /// refusing the same dirty worktree), is not recorded again; a pass can make one of each. What
    /// was really freed always is: a reinstalled folder can be the same size again.
    /// Returns whether a row was written.
    pub async fn record_worktree_decision(
        &self,
        entry: &WorktreeCleanupEntry,
        at: UnixMillis,
    ) -> Result<bool, StoreError> {
        let kind = entry.action.event_kind();
        let freeing = matches!(
            entry.action,
            CleanupAction::WouldFree | CleanupAction::Freed
        );
        let id = entry.checkout_id.to_string();
        let payload = serde_json::to_string(entry).map_err(StoreError::corrupt)?;
        let at = at.0;
        let mut tx = self.begin().await?;
        let previous = sqlx::query!(
            r#"SELECT kind AS "kind!", payload AS "payload!" FROM events
               WHERE entity_id = ?1 AND kind LIKE 'worktree.%'
                 AND (kind IN ('worktree.wouldFree', 'worktree.freed')) = ?2
               ORDER BY id DESC LIMIT 1"#,
            id,
            freeing,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if entry.action != CleanupAction::Freed
            && previous.is_some_and(|p| p.kind == kind && p.payload == payload)
        {
            return Ok(false);
        }
        sqlx::query!(
            "INSERT INTO events (kind, entity_id, payload, at) VALUES (?1, ?2, ?3, ?4)",
            kind,
            id,
            payload,
            at,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Up to `limit` cleanup decisions, optionally one repository's, newest first. `before` keeps
    /// only events with a smaller id, the keyset for the next page.
    pub async fn worktree_decisions(
        &self,
        repositories: Option<&[RepositoryId]>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<WorktreeCleanupEvent>, StoreError> {
        let repositories = repositories
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        sqlx::query!(
            r#"SELECT id AS "id!", payload AS "payload!", at AS "at!" FROM events
               WHERE kind LIKE 'worktree.%'
                 AND (?1 IS NULL OR json_extract(payload, '$.repositoryId')
                      IN (SELECT value FROM json_each(?1)))
                 AND (?2 IS NULL OR id < ?2)
               ORDER BY id DESC LIMIT ?3"#,
            repositories,
            before,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            let entry: WorktreeCleanupEntry =
                serde_json::from_str(&row.payload).map_err(StoreError::corrupt)?;
            Ok(WorktreeCleanupEvent {
                event_id: row.id,
                at: UnixMillis(row.at),
                entry,
            })
        })
        .collect()
    }
}
