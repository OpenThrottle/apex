//! A task's own commits, the reviewer's line comments on them, and the rounds of review that send
//! those to the agent or hold the task at the gate (migrations 0085 and 0086).

use ot_api::TaskStatusChanged;
use ot_api::domain::{
    CheckoutId, MAX_TASK_REVIEW_COMMENT_BYTES, MessageKind, NewTaskReviewComment, OpenTaskReview,
    PlanId, RepositoryId, RunId, RunStatus, Task, TaskCommitId, TaskId, TaskReviewComment,
    TaskReviewCommentId, TaskReviewId, TaskReviewRound, TaskReviewState, UnixMillis, WorkStatus,
    is_commit_sha, review_message,
};
use sqlx::SqliteConnection;

use crate::events::{Change, EntityChanged, record_change};
use crate::messages::post_task_message_in;
use crate::plans::reopen_plan_in;
use crate::tasks::{ensure_task_in_plan, move_task_in, task_in};
use crate::{Store, StoreError};

/// A commit the runner made for a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedCommit {
    pub repository_id: RepositoryId,
    pub sha: String,
}

struct CommentRow {
    id: String,
    task_id: String,
    round_id: Option<String>,
    commit_sha: String,
    path: String,
    side: String,
    line: i64,
    line_text: String,
    body: String,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<CommentRow> for TaskReviewComment {
    type Error = StoreError;

    fn try_from(row: CommentRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            round_id: row
                .round_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            commit_sha: row.commit_sha,
            path: row.path,
            side: row.side.parse().map_err(StoreError::corrupt)?,
            line: u32::try_from(row.line).map_err(StoreError::corrupt)?,
            line_text: row.line_text,
            body: row.body,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

struct RoundRow {
    id: String,
    task_id: String,
    state: String,
    message_id: Option<String>,
    reply: Option<String>,
    created_at: i64,
    resolved_at: Option<i64>,
}

impl TryFrom<RoundRow> for TaskReviewRound {
    type Error = StoreError;

    fn try_from(row: RoundRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            state: row.state.parse().map_err(StoreError::corrupt)?,
            message_id: row
                .message_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            reply: row.reply,
            created_at: UnixMillis(row.created_at),
            resolved_at: row.resolved_at.map(UnixMillis),
        })
    }
}

/// A task's rounds, oldest first.
async fn rounds_in(
    conn: &mut SqliteConnection,
    task: &str,
) -> Result<Vec<TaskReviewRound>, StoreError> {
    sqlx::query_as!(
        RoundRow,
        "SELECT id, task_id, state, message_id, reply, created_at, resolved_at
         FROM task_reviews WHERE task_id = ?1 ORDER BY created_at, rowid",
        task,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(TaskReviewRound::try_from)
    .collect()
}

async fn comments_in(
    conn: &mut SqliteConnection,
    task: &str,
) -> Result<Vec<TaskReviewComment>, StoreError> {
    sqlx::query_as!(
        CommentRow,
        r#"SELECT id AS "id!", task_id AS "task_id!", round_id, commit_sha AS "commit_sha!",
                  path AS "path!", side AS "side!", line AS "line!",
                  line_text AS "line_text!", body AS "body!", created_at AS "created_at!",
                  updated_at AS "updated_at!"
           FROM task_review_comments WHERE task_id = ?1 ORDER BY created_at, rowid"#,
        task,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(TaskReviewComment::try_from)
    .collect()
}

/// Open a round of the task's review in `state`.
async fn open_round_in(
    conn: &mut SqliteConnection,
    task: &Task,
    run: Option<RunId>,
    state: TaskReviewState,
    now: i64,
) -> Result<TaskReviewId, StoreError> {
    let id = TaskReviewId::new_v7();
    let (id_text, plan, task) = (
        id.to_string(),
        task.plan_id.to_string(),
        task.id.to_string(),
    );
    let run = run.map(|id| id.to_string());
    let state = state.as_str();
    sqlx::query!(
        "INSERT INTO task_reviews (id, plan_id, task_id, run_id, state, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        id_text,
        plan,
        task,
        run,
        state,
        now,
    )
    .execute(conn)
    .await?;
    Ok(id)
}

/// The task is over, so its review is too: a round at the gate is approved, and sent comments
/// count as addressed. `None` when nothing was unresolved.
pub(crate) async fn close_review_in(
    conn: &mut SqliteConnection,
    task: &str,
    now: i64,
) -> Result<Option<EntityChanged>, StoreError> {
    let closed = sqlx::query!(
        "UPDATE task_reviews
         SET state = CASE state WHEN 'AWAITING' THEN 'APPROVED' ELSE 'ADDRESSED' END,
             resolved_at = ?2
         WHERE task_id = ?1 AND state IN ('AWAITING', 'CHANGES_REQUESTED')",
        task,
        now,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if closed == 0 {
        return Ok(None);
    }
    let id = task.parse().map_err(StoreError::corrupt)?;
    let change = Change::TaskReviewChanged(id);
    Ok(Some(record_change(conn, change, UnixMillis(now)).await?))
}

/// Why the task's comments cannot be sent to its agent now, whatever they are.
async fn send_refusal_in(
    conn: &mut SqliteConnection,
    task: &Task,
) -> Result<Option<&'static str>, StoreError> {
    if task
        .review
        .is_some_and(|review| review.state == TaskReviewState::ChangesRequested)
    {
        return Ok(Some(
            "The agent has not answered the last comments yet. Send these once it has.",
        ));
    }
    if task.status.is_resolved() && task.status != WorkStatus::Completed {
        // Only finished work comes back for a fix: a dropped task stays dropped.
        return Ok(Some(
            "The task was dropped, so no agent will work these. Reopen it first to send them.",
        ));
    }
    let plan = task.plan_id.to_string();
    let run = sqlx::query!(
        r#"SELECT status AS "status!", finishing_at, pr_number, pr_url FROM plan_runs
           WHERE plan_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1"#,
        plan,
    )
    .fetch_optional(conn)
    .await?;
    let Some(run) = run else {
        return Ok(None);
    };
    let status: RunStatus = run.status.parse().map_err(StoreError::corrupt)?;
    Ok(if run.pr_number.is_some() || run.pr_url.is_some() {
        Some("The plan's pull request is open, so review it there.")
    } else if run.finishing_at.is_some() && !status.is_settled() {
        Some("The run is finishing. Review the plan's pull request once it opens.")
    } else {
        None
    })
}

/// What ending a task's turn wrote.
struct TurnSettled {
    review: Option<OpenTaskReview>,
    event: Option<TaskStatusChanged>,
    change: EntityChanged,
}

async fn comment_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<TaskReviewComment>, StoreError> {
    sqlx::query_as!(
        CommentRow,
        r#"SELECT id AS "id!", task_id AS "task_id!", round_id, commit_sha AS "commit_sha!",
                  path AS "path!", side AS "side!", line AS "line!", line_text AS "line_text!",
                  body AS "body!", created_at AS "created_at!", updated_at AS "updated_at!"
           FROM task_review_comments WHERE id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(TaskReviewComment::try_from)
    .transpose()
}

/// The comment, when it is still a draft: one already sent to the agent is history.
async fn draft_in(conn: &mut SqliteConnection, id: &str) -> Result<TaskReviewComment, StoreError> {
    let comment = comment_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("comment"))?;
    if comment.round_id.is_some() {
        return Err(StoreError::Invalid(
            "the comment was already sent to the agent".to_owned(),
        ));
    }
    Ok(comment)
}

fn check_body(body: &str) -> Result<&str, StoreError> {
    let body = body.trim();
    if body.is_empty() {
        return Err(StoreError::Invalid("the comment is empty".to_owned()));
    }
    if body.len() > MAX_TASK_REVIEW_COMMENT_BYTES {
        return Err(StoreError::Invalid(format!(
            "the comment is {} KiB; a comment holds at most {} KiB",
            body.len().div_ceil(1024),
            MAX_TASK_REVIEW_COMMENT_BYTES / 1024
        )));
    }
    Ok(body)
}

/// The commented line as quoted: a line longer than a comment may be (minified code) is cut, at a
/// character boundary.
fn quoted_line(text: &str) -> &str {
    if text.len() <= MAX_TASK_REVIEW_COMMENT_BYTES {
        return text;
    }
    let mut end = MAX_TASK_REVIEW_COMMENT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Store {
    /// Record that `sha` is work of the task. Recording it again changes nothing.
    pub async fn record_task_commit(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        run_id: Option<RunId>,
        repository_id: RepositoryId,
        sha: &str,
    ) -> Result<(), StoreError> {
        let id = TaskCommitId::new_v7().to_string();
        let (plan, task) = (plan_id.to_string(), task_id.to_string());
        let run = run_id.map(|id| id.to_string());
        let repository = repository_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        ensure_task_in_plan(&mut tx, &plan, &task).await?;
        let added = sqlx::query!(
            "INSERT INTO task_commits
                 (id, plan_id, task_id, run_id, repository_id, sha, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (task_id, sha) DO NOTHING",
            id,
            plan,
            task,
            run,
            repository,
            sha,
            now.0,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if added == 0 {
            return Ok(());
        }
        let change = record_change(&mut tx, Change::TaskReviewChanged(task_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// The commits recorded for a task, oldest first.
    pub async fn task_commits(&self, task_id: TaskId) -> Result<Vec<RecordedCommit>, StoreError> {
        let task = task_id.to_string();
        sqlx::query!(
            r#"SELECT repository_id AS "repository_id!", sha AS "sha!"
               FROM task_commits WHERE task_id = ?1 ORDER BY created_at, rowid"#,
            task,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(RecordedCommit {
                repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
                sha: row.sha,
            })
        })
        .collect()
    }

    /// The commits recorded by the plan runs that worked in `checkout_id`, each with its task.
    /// Read it before the checkout is deregistered: that unlinks its runs.
    pub async fn task_commits_of_checkout(
        &self,
        checkout_id: CheckoutId,
    ) -> Result<Vec<(TaskId, String)>, StoreError> {
        let checkout = checkout_id.to_string();
        sqlx::query!(
            r#"SELECT c.task_id AS "task_id!", c.sha AS "sha!"
               FROM task_commits c JOIN plan_runs r ON r.id = c.run_id
               WHERE r.checkout_id = ?1 ORDER BY c.created_at, c.rowid"#,
            checkout,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| Ok((row.task_id.parse().map_err(StoreError::corrupt)?, row.sha)))
        .collect()
    }

    /// A task's review comments, drafts and sent ones, oldest first.
    pub async fn task_review_comments(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<TaskReviewComment>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        comments_in(&mut conn, &task_id.to_string()).await
    }

    /// The rounds of a task's review, oldest first.
    pub async fn task_review_rounds(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<TaskReviewRound>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        rounds_in(&mut conn, &task_id.to_string()).await
    }

    /// The task's unresolved round: at the gate, or with comments the agent has not answered.
    pub async fn open_task_review(
        &self,
        task_id: TaskId,
    ) -> Result<Option<TaskReviewRound>, StoreError> {
        Ok(self
            .task_review_rounds(task_id)
            .await?
            .into_iter()
            .find(|round| {
                matches!(
                    round.state,
                    TaskReviewState::Awaiting | TaskReviewState::ChangesRequested
                )
            }))
    }

    /// Why [`Self::send_task_review`] would refuse the task's comments now; `None` when it would
    /// take them.
    pub async fn task_review_send_refusal(
        &self,
        task_id: TaskId,
    ) -> Result<Option<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let task = task_in(&mut conn, &task_id.to_string())
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        Ok(send_refusal_in(&mut conn, &task).await?.map(str::to_owned))
    }

    /// Send every draft of the task to its agent, as one `STEER` for that task, in one
    /// transaction: the round at the gate (or a new one) takes the drafts and becomes
    /// `CHANGES_REQUESTED`, and a completed task is `PENDING` again, with its plan if that was
    /// completed too. Refused for a task that was dropped (cancelled, skipped or promoted). `order`
    /// is the files of the task's commits as the diffs list them, (commit sha, path): the order
    /// the comments are written in, line by line within a file.
    pub async fn send_task_review(
        &self,
        task_id: TaskId,
        order: &[(String, String)],
    ) -> Result<TaskReviewRound, StoreError> {
        let id = task_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let task = task_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        let mut drafts = comments_in(&mut tx, &id).await?;
        drafts.retain(|comment| comment.round_id.is_none());
        if drafts.is_empty() {
            return Err(StoreError::Invalid(
                "there are no comments to send".to_owned(),
            ));
        }
        if let Some(why) = send_refusal_in(&mut tx, &task).await? {
            return Err(StoreError::Invalid(why.to_owned()));
        }
        drafts.sort_by_cached_key(|comment| {
            let place = order
                .iter()
                .position(|(sha, path)| *sha == comment.commit_sha && *path == comment.path);
            (
                place.unwrap_or(usize::MAX),
                comment.commit_sha.clone(),
                comment.path.clone(),
                comment.line,
            )
        });
        let round = match task.review {
            Some(review) => review.round_id,
            None => {
                let state = TaskReviewState::ChangesRequested;
                open_round_in(&mut tx, &task, None, state, now).await?
            }
        };
        let round_text = round.to_string();
        let plan = task.plan_id.to_string();
        let message = post_task_message_in(
            &mut tx,
            &plan,
            &id,
            MessageKind::Steer,
            &review_message(&drafts),
            now,
        )
        .await?
        .to_string();
        sqlx::query!(
            "UPDATE task_reviews SET state = 'CHANGES_REQUESTED', message_id = ?2 WHERE id = ?1",
            round_text,
            message,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE task_review_comments SET round_id = ?2
             WHERE task_id = ?1 AND round_id IS NULL",
            id,
            round_text,
        )
        .execute(&mut *tx)
        .await?;
        // A completed task has work again, and so has its plan if that was completed too.
        // (`send_refusal_in` turned away a task that was dropped.)
        let (event, reopened) = if task.status == WorkStatus::Completed {
            let reopened = reopen_plan_in(&mut tx, task.plan_id, now).await?;
            let (_, event) = move_task_in(&mut tx, &id, WorkStatus::Pending, None, now).await?;
            (event, reopened)
        } else {
            (None, None)
        };
        let sent = rounds_in(&mut tx, &id)
            .await?
            .into_iter()
            .find(|r| r.id == round)
            .ok_or(StoreError::NotFound("review"))?;
        let change =
            record_change(&mut tx, Change::TaskReviewChanged(task_id), UnixMillis(now)).await?;
        tx.commit().await?;
        if let Some(event) = event {
            self.publish(event);
        }
        self.publish_changes(reopened.into_iter().chain([change]));
        Ok(sent)
    }

    /// Let the task's work through the gate: its round is `APPROVED` and the task `COMPLETED`.
    /// Refused when nothing waits for the reviewer.
    pub async fn approve_task_review(&self, task_id: TaskId) -> Result<Task, StoreError> {
        let id = task_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let task = task_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        if !task.in_review() {
            return Err(StoreError::Invalid(
                "the task is not waiting for a review".to_owned(),
            ));
        }
        let change = close_review_in(&mut tx, &id, now).await?;
        let (task, event) = move_task_in(&mut tx, &id, WorkStatus::Completed, None, now).await?;
        tx.commit().await?;
        if let Some(event) = event {
            self.publish(event);
        }
        self.publish_changes(change);
        Ok(task)
    }

    /// A run finished working the task: save `summary`, then complete it. With `gate` it goes to
    /// the reviewer instead: a new `AWAITING` round, the task left `IN_PROGRESS`. A task whose
    /// comments were sent while it was being worked stays `IN_PROGRESS` with that round. Returns
    /// the round the task is left with; `None` when it is complete.
    pub async fn finish_task_turn(
        &self,
        task_id: TaskId,
        run_id: RunId,
        summary: &str,
        gate: bool,
    ) -> Result<Option<OpenTaskReview>, StoreError> {
        let mut tx = self.begin().await?;
        let now = UnixMillis::now().0;
        let done = self
            .settle_turn_in(&mut tx, task_id, run_id, Some(summary), gate, now)
            .await?;
        tx.commit().await?;
        Ok(self.publish_turn(done))
    }

    /// The agent answered the comments of round `round` of the task, with `reply`: the round is
    /// `ADDRESSED`, and the task complete or, with `gate`, at the gate again. A task set
    /// `COMPLETED` during the turn (by its agent, most likely) has had its fix reviewed by no one,
    /// so it is answered the same way: setting its status does not take a task out of review. A
    /// round closed meanwhile any other way (the user cancelled or skipped the task) is left as it
    /// is. Returns the round the task is left with.
    pub async fn answer_task_review(
        &self,
        task_id: TaskId,
        round: TaskReviewId,
        run_id: RunId,
        reply: &str,
        gate: bool,
    ) -> Result<Option<OpenTaskReview>, StoreError> {
        let round = round.to_string();
        let mut tx = self.begin().await?;
        let now = UnixMillis::now().0;
        let answered = sqlx::query!(
            "UPDATE task_reviews SET state = 'ADDRESSED', reply = ?2, resolved_at = ?3
             WHERE id = ?1 AND reply IS NULL
               AND (state = 'CHANGES_REQUESTED'
                    OR (state = 'ADDRESSED'
                        AND (SELECT status FROM tasks WHERE id = task_reviews.task_id)
                            = 'COMPLETED'))",
            round,
            reply,
            now,
        )
        .execute(&mut *tx)
        .await?;
        if answered.rows_affected() == 0 {
            return Ok(task_in(&mut tx, &task_id.to_string())
                .await?
                .and_then(|task| task.review));
        }
        let done = self
            .settle_turn_in(&mut tx, task_id, run_id, None, gate, now)
            .await?;
        tx.commit().await?;
        Ok(self.publish_turn(done))
    }

    async fn settle_turn_in(
        &self,
        conn: &mut SqliteConnection,
        task_id: TaskId,
        run_id: RunId,
        summary: Option<&str>,
        gate: bool,
        now: i64,
    ) -> Result<TurnSettled, StoreError> {
        let id = task_id.to_string();
        let task = task_in(conn, &id)
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        if task.review.is_none() && gate {
            open_round_in(conn, &task, Some(run_id), TaskReviewState::Awaiting, now).await?;
        }
        let status = if task.review.is_some() || gate {
            WorkStatus::InProgress
        } else {
            WorkStatus::Completed
        };
        let (task, event) = move_task_in(conn, &id, status, summary, now).await?;
        let change =
            record_change(conn, Change::TaskReviewChanged(task_id), UnixMillis(now)).await?;
        Ok(TurnSettled {
            review: task.review,
            event,
            change,
        })
    }

    /// Tell subscribers what [`Self::settle_turn_in`] wrote, once it has committed.
    fn publish_turn(&self, done: TurnSettled) -> Option<OpenTaskReview> {
        if let Some(event) = done.event {
            self.publish(event);
        }
        self.publish_changes([done.change]);
        self.wake_search();
        done.review
    }

    /// Write a draft comment.
    pub async fn add_task_review_comment(
        &self,
        task_id: TaskId,
        new: &NewTaskReviewComment,
    ) -> Result<TaskReviewComment, StoreError> {
        let body = check_body(&new.body)?;
        if !is_commit_sha(&new.commit_sha) {
            return Err(StoreError::Invalid(format!(
                "{:?} is not a full commit sha",
                new.commit_sha
            )));
        }
        if new.path.is_empty() || new.line == 0 {
            return Err(StoreError::Invalid(
                "a comment needs a file and a line, counted from 1".to_owned(),
            ));
        }
        let line_text = quoted_line(&new.line_text);
        let id = TaskReviewCommentId::new_v7().to_string();
        let task = task_id.to_string();
        let side = new.side.as_str();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO task_review_comments
                 (id, task_id, commit_sha, path, side, line, line_text, body, created_at,
                  updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            id,
            task,
            new.commit_sha,
            new.path,
            side,
            new.line,
            line_text,
            body,
            now.0,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "task"))?;
        let comment = comment_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("comment"))?;
        let change = record_change(&mut tx, Change::TaskReviewChanged(task_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(comment)
    }

    /// Change a draft's text. A comment already sent is refused.
    pub async fn update_task_review_comment(
        &self,
        id: TaskReviewCommentId,
        body: &str,
    ) -> Result<TaskReviewComment, StoreError> {
        let body = check_body(body)?;
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut comment = draft_in(&mut tx, &id).await?;
        sqlx::query!(
            "UPDATE task_review_comments SET body = ?2, updated_at = ?3 WHERE id = ?1",
            id,
            body,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        comment.body = body.to_owned();
        comment.updated_at = now;
        let change =
            record_change(&mut tx, Change::TaskReviewChanged(comment.task_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(comment)
    }

    /// Delete a draft. A comment already sent is refused.
    pub async fn delete_task_review_comment(
        &self,
        id: TaskReviewCommentId,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let comment = draft_in(&mut tx, &id).await?;
        sqlx::query!("DELETE FROM task_review_comments WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        let change = record_change(
            &mut tx,
            Change::TaskReviewChanged(comment.task_id),
            UnixMillis::now(),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }
}
