//! "Check out the pull request" (plan a499dbeb, A13): the run's new worktree starts at the pull
//! request's head, and one from a fork only with "Also from forks" on, because the worktree's setup
//! commands would run a stranger's code.
//!
//! The rule is asked wherever a run is written or starts, by the automation's settings at that
//! moment, and once more right before its worktree is made ([`Store::pull_check_out_refusal`]).

use ot_api::domain::{
    AutomationRunId, AutomationRunStatus, AutomationSpec, ChatTurnId, RunSubject, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::automation_runs::{changed_in, get_run_in};
use crate::automations::get_automation_in;
use crate::{Store, StoreError};

/// Where a pull request's head is, as its service says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PullHead<'a> {
    /// The base of a worktree that starts at it.
    pub base: &'a str,
    /// None when the service does not say, which counts as a fork.
    pub from_fork: Option<bool>,
}

/// Why a pull request is not checked out under `spec`, if it is not.
fn refusal(spec: &AutomationSpec, number: u64, from_fork: Option<bool>) -> Option<String> {
    if let AutomationSpec::PullRequestOpened {
        from_forks: true, ..
    } = spec
    {
        return None;
    }
    let why = match from_fork {
        Some(false) => return None,
        Some(true) => "is from a fork",
        None => "may be from a fork: its service does not say",
    };
    Some(format!(
        "pull request #{number} {why}. Turn on \"Also from forks\" to check out such pull requests"
    ))
}

/// The base of the worktree of a run about `subject`: the pull request's head when `spec` checks it
/// out, else `base_branch`.
///
/// # Errors
/// `CheckOutRefused` for one that may be from a fork, while those are not allowed.
pub(crate) fn run_base(
    spec: &AutomationSpec,
    base_branch: Option<&str>,
    subject: Option<&RunSubject>,
    pull: Option<PullHead<'_>>,
) -> Result<Option<String>, StoreError> {
    if !matches!(
        spec,
        AutomationSpec::PullRequestOpened {
            check_out: true,
            ..
        }
    ) {
        return Ok(base_branch.map(str::to_owned));
    }
    let (Some(RunSubject::PullRequest { number, .. }), Some(pull)) = (subject, pull) else {
        // Never the base branch instead, without a word.
        return Err(StoreError::Invalid(
            "the run does not know which pull request to check out".to_owned(),
        ));
    };
    match refusal(spec, *number, pull.from_fork) {
        Some(why) => Err(StoreError::CheckOutRefused(why)),
        None => Ok(Some(pull.base.to_owned())),
    }
}

/// Keep `pull` on the run, for a later start.
pub(crate) async fn keep_pull_head_in(
    conn: &mut SqliteConnection,
    run_id: AutomationRunId,
    pull: PullHead<'_>,
) -> Result<(), StoreError> {
    let id = run_id.to_string();
    sqlx::query!(
        "UPDATE automation_runs SET pull_base = ?2, pull_from_fork = ?3 WHERE id = ?1",
        id,
        pull.base,
        pull.from_fork,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// What [`keep_pull_head_in`] kept: the base and whether it is from a fork.
pub(crate) async fn pull_head_in(
    conn: &mut SqliteConnection,
    run_id: AutomationRunId,
) -> Result<Option<(String, Option<bool>)>, StoreError> {
    let id = run_id.to_string();
    let row = sqlx::query!(
        r#"SELECT pull_base, pull_from_fork AS "pull_from_fork: bool"
           FROM automation_runs WHERE id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.and_then(|row| Some((row.pull_base?, row.pull_from_fork))))
}

impl Store {
    /// Why a run must not check out the pull request it is about, by its automation's settings now.
    /// `None` when it may, or is about none.
    pub async fn pull_check_out_refusal(
        &self,
        run_id: AutomationRunId,
    ) -> Result<Option<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let Some(run) = get_run_in(&mut conn, &run_id.to_string()).await? else {
            return Err(StoreError::NotFound("automation run"));
        };
        let Some(RunSubject::PullRequest { number, .. }) = run.subject else {
            return Ok(None);
        };
        let from_fork = pull_head_in(&mut conn, run_id)
            .await?
            .and_then(|(_, from_fork)| from_fork);
        let automation = get_automation_in(&mut conn, &run.automation_id.to_string())
            .await?
            .ok_or(StoreError::NotFound("automation"))?;
        Ok(refusal(&automation.draft.spec, number, from_fork))
    }

    /// Settle the open run of `turn_id` as `SKIPPED` for `reason`, before the turn itself settles.
    pub async fn skip_run_of_turn(
        &self,
        turn_id: ChatTurnId,
        reason: &str,
    ) -> Result<(), StoreError> {
        let turn = turn_id.to_string();
        let now = UnixMillis::now();
        let status = AutomationRunStatus::Skipped.as_str();
        let mut tx = self.begin().await?;
        let automation = sqlx::query_scalar!(
            r#"UPDATE automation_runs SET status = ?2, outcome = ?3, finished_at = ?4
               WHERE turn_id = ?1 AND status IN ('QUEUED', 'RUNNING')
               RETURNING automation_id AS "automation_id!""#,
            turn,
            status,
            reason,
            now.0,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let change = changed_in(&mut tx, automation, now).await?;
        tx.commit().await?;
        self.publish_changes(change);
        Ok(())
    }
}
