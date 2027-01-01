//! The watch for new issues and pull requests (plan a499dbeb, A3 to A5, A14): what each automation
//! has seen since it began watching its repository (`automation_items`), and how its checks went
//! (the `watch_*` columns of `automations`).
//!
//! An item is recorded at most once per automation and its state only moves away from `unmatched`,
//! so it is matched once, whatever happens to it afterwards.

use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, AutomationSpec, RepositoryId, RunSubject, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::automation_check_out::{PullHead, keep_pull_head_in};
use crate::automation_runs::{RunInsert, insert_run_in};
use crate::automations::{get_automation_in, live_automation_in};
use crate::events::record_change;
use crate::{Change, Store, StoreError};

/// An automation that watches its repository now: it is turned on and approved.
#[derive(Clone, Debug)]
pub struct ItemWatch {
    pub automation: Automation,
    /// What was opened before this never counts.
    pub watching_since: UnixMillis,
    /// When the last check that succeeded began, or the watch itself.
    pub cursor: UnixMillis,
    /// When it was last checked; none when it has not been since it was turned on.
    pub checked_at: Option<UnixMillis>,
    pub error: Option<String>,
    pub failing_since: Option<UnixMillis>,
    /// The user was told of the failure, and no check succeeded since.
    pub notified: bool,
    /// When the oldest item that may still come to match was opened.
    pub oldest_unmatched: Option<UnixMillis>,
}

/// An open issue or pull request as a check found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenItem {
    /// What the service calls it: `42` on a forge, `ENG-42` on Linear or Jira.
    pub key: String,
    pub opened_at: UnixMillis,
    /// It is by a listed author, has a listed label and is no draft.
    pub matches: bool,
}

/// How an automation's watch goes, for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchProgress {
    /// The last check, whether it succeeded or not.
    pub checked_at: Option<UnixMillis>,
    pub succeeded_at: Option<UnixMillis>,
    /// Why the last check failed.
    pub error: Option<String>,
    /// It failed because this computer could not reach the network.
    pub offline: bool,
    /// The matched items with no run yet.
    pub waiting: u32,
}

/// What an automation knows of one issue or pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationItem {
    pub key: String,
    pub opened_at: UnixMillis,
    pub first_seen_at: UnixMillis,
    /// `unmatched`, `waiting`, `started`, `skipped` or `ignored` (migration 0175 says what each is).
    pub state: String,
}

/// An issue or a pull request that starts a run.
#[derive(Clone, Copy, Debug)]
pub struct ItemFire<'a> {
    /// The item, as the run's subject.
    pub subject: &'a RunSubject,
    /// The key of the waiting item whose one automatic run this is; none for a "run now", which
    /// leaves that as it was.
    pub claims: Option<&'a str>,
    /// Where the head of a pull request is; none for an issue.
    pub pull: Option<PullHead<'a>>,
}

/// Why an automation that issues or pull requests start is not fired without one.
const NEEDS_ITEM: &str = "the automation starts from an issue or a pull request";

/// Whether `subject` is the kind of item that starts an automation with `spec`.
pub(crate) fn starts_on(spec: &AutomationSpec, subject: &RunSubject) -> bool {
    matches!(
        (spec, subject),
        (AutomationSpec::IssueOpened { .. }, RunSubject::Issue { .. })
            | (
                AutomationSpec::PullRequestOpened { .. },
                RunSubject::PullRequest { .. }
            )
    )
}

/// Refuse a new fire of an automation unless it is on the kind of item that starts it: an item of
/// its own on its own trigger while it is on, or one a person picked.
pub(crate) fn check_item_fire(
    automation: &Automation,
    trigger: AutomationRunTrigger,
    item: Option<ItemFire<'_>>,
) -> Result<(), StoreError> {
    let spec = &automation.draft.spec;
    let invalid = |why: &str| Err(StoreError::Invalid(why.to_owned()));
    if !spec.watches_items() {
        return invalid("issues and pull requests do not start the automation");
    }
    let Some(item) = item.filter(|item| starts_on(spec, item.subject)) else {
        return invalid(NEEDS_ITEM);
    };
    let expected = if item.claims.is_some() {
        spec.outside_trigger()
    } else {
        Some(AutomationRunTrigger::RunNow)
    };
    if expected != Some(trigger) {
        return invalid(NEEDS_ITEM);
    }
    if item.claims.is_some() && !automation.enabled {
        return invalid("the automation is off");
    }
    Ok(())
}

/// Mark the item that `run_id` is the one automatic run of as started, and keep on the run where a
/// pull request's head is, in the run's transaction.
pub(crate) async fn claim_item_in(
    conn: &mut SqliteConnection,
    automation_id: &str,
    item: ItemFire<'_>,
    run_id: AutomationRunId,
) -> Result<(), StoreError> {
    if let Some(pull) = item.pull {
        keep_pull_head_in(conn, run_id, pull).await?;
    }
    match item.claims {
        Some(key) => take_item_in(conn, automation_id, key, "started", Some(run_id)).await,
        None => Ok(()),
    }
}

/// Move a waiting item to `state`; `NotFound` when it does not wait.
async fn take_item_in(
    conn: &mut SqliteConnection,
    automation_id: &str,
    key: &str,
    state: &str,
    run_id: Option<AutomationRunId>,
) -> Result<(), StoreError> {
    let run_id = run_id.map(|id| id.to_string());
    // An automation has items of one kind: another trigger forgets them.
    let taken = sqlx::query!(
        "UPDATE automation_items SET state = ?3, run_id = ?4
         WHERE automation_id = ?1 AND item_key = ?2 AND state = 'waiting'",
        automation_id,
        key,
        state,
        run_id,
    )
    .execute(conn)
    .await?
    .rows_affected();
    if taken == 0 {
        return Err(StoreError::NotFound("waiting item"));
    }
    Ok(())
}

/// The matched items of an automation that was turned off, deleted or sent back for approval never
/// start one.
pub(crate) async fn drop_waiting_items_in(
    conn: &mut SqliteConnection,
    automation_id: &str,
) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE automation_items SET state = 'ignored'
         WHERE automation_id = ?1 AND state = 'waiting'",
        automation_id,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A check that failed.
#[derive(Clone, Copy, Debug)]
pub struct WatchFailure<'a> {
    /// Why, for the user.
    pub reason: &'a str,
    /// This computer could not reach the network, which is not a failure to tell the user of.
    pub offline: bool,
    /// The user is told of it now, or was.
    pub notified: bool,
}

/// What an automation watches: its kind of item, in its repository.
fn watched(automation: &Automation) -> Option<(&'static str, RepositoryId)> {
    let spec = &automation.draft.spec;
    spec.outside_trigger()
        .filter(|_| spec.watches_items())
        .map(|trigger| (trigger.as_str(), automation.draft.workspace.repository_id()))
}

/// Start or restart the watch of the automation `id` after a write, `before` being what it was (none
/// for a new one). Turned on, it watches from `now`; given another repository or trigger, it is as
/// if it were new and forgets its items. One that stays on and keeps both goes on as it was.
pub(crate) async fn follow_watch_in(
    conn: &mut SqliteConnection,
    before: Option<&Automation>,
    id: &str,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let after = get_automation_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("automation"))?;
    let target = watched(&after);
    let moved = before.is_some_and(|before| watched(before) != target);
    if moved {
        sqlx::query!("DELETE FROM automation_items WHERE automation_id = ?1", id)
            .execute(&mut *conn)
            .await?;
        sqlx::query!(
            "UPDATE automations
             SET watching_since = NULL, watch_cursor = NULL, watch_checked_at = NULL,
                 watch_succeeded_at = NULL, watch_error = NULL, watch_failing_since = NULL,
                 watch_notified = 0
             WHERE id = ?1",
            id,
        )
        .execute(&mut *conn)
        .await?;
    }
    if !moved && before.is_some_and(|before| before.draft.spec != after.draft.spec) {
        // What waits matched what it said before. Judge it again by what it says now, which means
        // asking from where those items begin.
        sqlx::query!(
            "UPDATE automations
             SET watch_cursor = MIN(COALESCE(watch_cursor, watching_since),
                                    (SELECT MIN(i.opened_at) FROM automation_items i
                                     WHERE i.automation_id = automations.id
                                       AND i.state = 'waiting'))
             WHERE id = ?1 AND EXISTS (SELECT 1 FROM automation_items i
                                       WHERE i.automation_id = automations.id
                                         AND i.state = 'waiting')",
            id,
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "UPDATE automation_items SET state = 'unmatched'
             WHERE automation_id = ?1 AND state = 'waiting'",
            id,
        )
        .execute(&mut *conn)
        .await?;
    }
    let was_on = !moved && before.is_some_and(|before| before.enabled);
    if target.is_none() || !after.enabled || was_on {
        return Ok(());
    }
    // An item it knows may have got its label while it was off, so those are looked for from where
    // the last check was. With none there is nothing to go back for.
    sqlx::query!(
        "UPDATE automations
         SET watching_since = ?2,
             watch_cursor = CASE WHEN EXISTS (
                 SELECT 1 FROM automation_items i
                 WHERE i.automation_id = automations.id AND i.state = 'unmatched'
             ) THEN COALESCE(watch_cursor, ?2) ELSE ?2 END,
             watch_checked_at = NULL, watch_succeeded_at = NULL, watch_error = NULL,
             watch_failing_since = NULL, watch_notified = 0
         WHERE id = ?1",
        id,
        now.0,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether `watch` is still what is saved: nobody edited, turned off or deleted the automation while
/// its repository was asked.
async fn unchanged_in(conn: &mut SqliteConnection, watch: &ItemWatch) -> Result<bool, StoreError> {
    let id = watch.automation.id.to_string();
    Ok(get_automation_in(conn, &id).await?.is_some_and(|saved| {
        saved.enabled
            && saved.deleted_at.is_none()
            && saved.updated_at == watch.automation.updated_at
            && saved.draft == watch.automation.draft
    }))
}

impl Store {
    /// Every automation that new issues or pull requests start and that is turned on and approved.
    pub async fn item_watches(&self) -> Result<Vec<ItemWatch>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let rows = sqlx::query!(
            r#"SELECT a.id AS "id!", a.watching_since AS "watching_since!", a.watch_cursor,
                      a.watch_checked_at, a.watch_error, a.watch_failing_since,
                      a.watch_notified AS "watch_notified!: bool",
                      (SELECT MIN(i.opened_at) FROM automation_items i
                       WHERE i.automation_id = a.id AND i.state = 'unmatched')
                          AS "oldest_unmatched: i64"
               FROM automations a
               WHERE a.enabled = 1 AND a.approval_state = 'approved' AND a.deleted_at IS NULL
                 AND a.watching_since IS NOT NULL
               ORDER BY a.created_at, a.id"#,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut watches = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(automation) = get_automation_in(&mut conn, &row.id).await? else {
                continue;
            };
            if watched(&automation).is_none() {
                continue;
            }
            watches.push(ItemWatch {
                automation,
                watching_since: UnixMillis(row.watching_since),
                cursor: UnixMillis(row.watch_cursor.unwrap_or(row.watching_since)),
                checked_at: row.watch_checked_at.map(UnixMillis),
                error: row.watch_error,
                failing_since: row.watch_failing_since.map(UnixMillis),
                notified: row.watch_notified,
                oldest_unmatched: row.oldest_unmatched.map(UnixMillis),
            });
        }
        Ok(watches)
    }

    /// Record a check of `watch`'s repository that began at `at` and found `items`, in one
    /// transaction; gives how many came to match. An item opened before the watch began is left out
    /// unless it was recorded earlier. Nothing is written when the automation changed meanwhile: the
    /// next check judges the same items by what it says then.
    pub async fn record_item_check(
        &self,
        watch: &ItemWatch,
        items: &[SeenItem],
        at: UnixMillis,
    ) -> Result<u64, StoreError> {
        let Some((kind, _)) = watched(&watch.automation) else {
            return Ok(0);
        };
        let id = watch.automation.id.to_string();
        let mut tx = self.begin().await?;
        if !unchanged_in(&mut tx, watch).await? {
            return Ok(0);
        }
        let mut matched = 0;
        for item in items {
            let state = if item.matches { "waiting" } else { "unmatched" };
            if item.opened_at >= watch.watching_since {
                matched += sqlx::query!(
                    "INSERT INTO automation_items
                         (automation_id, kind, item_key, opened_at, first_seen_at, state)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (automation_id, kind, item_key) DO UPDATE SET state = 'waiting'
                     WHERE state = 'unmatched' AND excluded.state = 'waiting'",
                    id,
                    kind,
                    item.key,
                    item.opened_at.0,
                    at.0,
                    state,
                )
                .execute(&mut *tx)
                .await?
                .rows_affected()
                    * u64::from(item.matches);
            } else if item.matches {
                matched += sqlx::query!(
                    "UPDATE automation_items SET state = 'waiting'
                     WHERE automation_id = ?1 AND kind = ?2 AND item_key = ?3
                       AND state = 'unmatched'",
                    id,
                    kind,
                    item.key,
                )
                .execute(&mut *tx)
                .await?
                .rows_affected();
            }
        }
        sqlx::query!(
            "UPDATE automations
             SET watch_cursor = ?2, watch_checked_at = ?2, watch_succeeded_at = ?2,
                 watch_error = NULL, watch_failing_since = NULL, watch_notified = 0
             WHERE id = ?1",
            id,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        // A check that says nothing new is not a change: there is one a minute.
        let change = if watch.error.is_some() || matched > 0 {
            Some(record_change(&mut tx, Change::AutomationChanged(watch.automation.id), at).await?)
        } else {
            None
        };
        tx.commit().await?;
        self.publish_changes(change);
        Ok(matched)
    }

    /// Record a check of `watch`'s repository at `at` that failed. The next one asks from the same
    /// moment as this one did.
    pub async fn record_item_check_failure(
        &self,
        watch: &ItemWatch,
        failure: WatchFailure<'_>,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = watch.automation.id.to_string();
        let mut tx = self.begin().await?;
        if !unchanged_in(&mut tx, watch).await? {
            return Ok(());
        }
        sqlx::query!(
            "UPDATE automations
             SET watch_checked_at = ?2, watch_error = ?3, watch_notified = ?5,
                 watch_failing_since = CASE WHEN ?4 THEN NULL
                                            ELSE COALESCE(watch_failing_since, ?2) END
             WHERE id = ?1",
            id,
            at.0,
            failure.reason,
            failure.offline,
            failure.notified,
        )
        .execute(&mut *tx)
        .await?;
        let change = if watch.error.as_deref() == Some(failure.reason) {
            None
        } else {
            Some(record_change(&mut tx, Change::AutomationChanged(watch.automation.id), at).await?)
        };
        tx.commit().await?;
        self.publish_changes(change);
        Ok(())
    }

    /// The items of an automation that matched and have no run yet, oldest opened first.
    pub async fn waiting_items(&self, id: AutomationId) -> Result<Vec<AutomationItem>, StoreError> {
        let mut items = self.automation_items(id).await?;
        items.retain(|item| item.state == "waiting");
        Ok(items)
    }

    /// Whether any automation has an item that matched and has no run yet.
    pub async fn any_item_waits(&self) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM automation_items WHERE state = 'waiting')
                   AS "waits!: bool""#,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// How many runs an automation made for its items since `since`, for its hourly limit. A run that
    /// starts one over is not counted, nor is a "run now".
    pub async fn item_runs_since(
        &self,
        id: AutomationId,
        since: UnixMillis,
    ) -> Result<u32, StoreError> {
        let id = id.to_string();
        let count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64"
               FROM automation_items i JOIN automation_runs r ON r.id = i.run_id
               WHERE i.automation_id = ?1 AND i.state = 'started' AND r.created_at > ?2"#,
            id,
            since.0,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Drop a waiting item, which then never starts a run: it was closed first, or the automation
    /// opened it. `NotFound` when it does not wait.
    pub async fn ignore_item(
        &self,
        id: AutomationId,
        key: &str,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        take_item_in(&mut tx, &id.to_string(), key, "ignored", None).await?;
        let change = record_change(&mut tx, Change::AutomationChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// How the checks of an automation's repository go, and how many of its items wait for a run.
    /// `None` for an unknown automation.
    pub async fn item_watch_progress(
        &self,
        id: AutomationId,
    ) -> Result<Option<WatchProgress>, StoreError> {
        let id = id.to_string();
        Ok(sqlx::query!(
            r#"SELECT watch_checked_at, watch_succeeded_at, watch_error, watch_failing_since,
                      (SELECT COUNT(*) FROM automation_items i
                       WHERE i.automation_id = automations.id AND i.state = 'waiting')
                          AS "waiting!: i64"
               FROM automations WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| WatchProgress {
            checked_at: row.watch_checked_at.map(UnixMillis),
            succeeded_at: row.watch_succeeded_at.map(UnixMillis),
            offline: row.watch_error.is_some() && row.watch_failing_since.is_none(),
            error: row.watch_error,
            waiting: u32::try_from(row.waiting).unwrap_or(u32::MAX),
        }))
    }

    /// Record that the turn of a waiting item was skipped for `reason`: a `SKIPPED` run about it, and
    /// the item, which does not come back.
    ///
    /// # Errors
    /// `NotFound` when the item does not wait, or the automation was deleted.
    pub async fn skip_item(
        &self,
        automation_id: AutomationId,
        key: &str,
        subject: &RunSubject,
        reason: &str,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let id = automation_id.to_string();
        let mut tx = self.begin().await?;
        let automation = live_automation_in(&mut tx, &id).await?;
        let trigger = automation
            .draft
            .spec
            .outside_trigger()
            .filter(|_| starts_on(&automation.draft.spec, subject))
            .ok_or_else(|| StoreError::Invalid(NEEDS_ITEM.to_owned()))?;
        let run = insert_run_in(
            &mut tx,
            RunInsert {
                id: None,
                automation_id: &id,
                trigger,
                status: AutomationRunStatus::Skipped,
                chat_id: None,
                turn_id: None,
                checkout_id: None,
                checkout_path: None,
                scheduled_for: now,
                outcome: Some(reason),
                resume_of: None,
                command: None,
                subject: Some(subject),
                like: None,
                now,
            },
        )
        .await?;
        take_item_in(&mut tx, &id, key, "skipped", Some(run.id)).await?;
        let change =
            record_change(&mut tx, Change::AutomationRunChanged(automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(run)
    }

    /// What an automation has seen since it began watching, oldest opened first.
    pub async fn automation_items(
        &self,
        id: AutomationId,
    ) -> Result<Vec<AutomationItem>, StoreError> {
        let id = id.to_string();
        Ok(sqlx::query!(
            r#"SELECT item_key AS "key!", opened_at AS "opened_at!",
                      first_seen_at AS "first_seen_at!", state AS "state!"
               FROM automation_items WHERE automation_id = ?1
               ORDER BY opened_at, length(item_key), item_key"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| AutomationItem {
            key: row.key,
            opened_at: UnixMillis(row.opened_at),
            first_seen_at: UnixMillis(row.first_seen_at),
            state: row.state,
        })
        .collect())
    }
}
