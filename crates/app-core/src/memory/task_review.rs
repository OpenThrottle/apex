//! The demo's reviewed tasks: one that was started has two commits, and the first task that is done
//! has a draft comment.

use ot_client::domain::{
    NewTaskReviewComment, OpenTaskReview, ReviewSide, Task, TaskId, TaskReviewComment,
    TaskReviewCommentId, TaskReviewId, TaskReviewRound, TaskReviewState, UnixMillis, WorkStatus,
};
use ot_client::{Change, RepoDiff, TaskChanges, TaskCommit};

use super::MemoryDaemon;
use crate::client::{ClientFailure, FailureKind, Fallible};

/// The sha of a task's `n`th commit.
fn sha(task: TaskId, n: u32) -> String {
    // The end of a demo id is what differs; a sha is read from its start.
    let bytes = task.as_uuid().into_bytes();
    let hex: String = bytes.iter().rev().map(|b| format!("{b:02x}")).collect();
    format!("{n:x}{}{n:07x}", hex)
}

impl MemoryDaemon {
    pub(super) fn task_changes_now(
        &self,
        id: TaskId,
        wanted: Option<String>,
    ) -> Fallible<TaskChanges> {
        let not_found = |what: &str| ClientFailure::new(FailureKind::NotFound, what.to_owned());
        let task = self
            .state()
            .tasks
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| not_found("task not found"))?;
        if matches!(
            task.status,
            WorkStatus::Pending | WorkStatus::Queued | WorkStatus::Backlog
        ) {
            return Ok(TaskChanges::default());
        }
        let commits: Vec<TaskCommit> = [
            (2, "fix: keep the end of the output too"),
            (1, "feat: log each run as it starts"),
        ]
        .into_iter()
        .map(|(n, subject)| TaskCommit {
            sha: sha(id, n),
            subject: subject.to_owned(),
            at: UnixMillis(task.updated_at.0 + i64::from(n) * 600_000),
        })
        .collect();
        let chosen = wanted.unwrap_or_else(|| commits[0].sha.clone());
        let at = commits
            .iter()
            .position(|c| c.sha == chosen)
            .ok_or_else(|| not_found("commit not found"))?;
        let mut files = Self::demo_files("apex");
        // The newest commit changes every file; the first only the code.
        files.truncate(if at == 0 { files.len() } else { 1 });
        Ok(TaskChanges {
            commits,
            sha: Some(chosen),
            diff: RepoDiff {
                base_ref: "9f8e7d6".to_owned(),
                files,
                ..RepoDiff::default()
            },
        })
    }

    pub(super) fn add_task_comment(
        &self,
        task_id: TaskId,
        new: NewTaskReviewComment,
    ) -> TaskReviewComment {
        let now = UnixMillis::now();
        let comment = TaskReviewComment {
            id: TaskReviewCommentId::new_v7(),
            task_id,
            round_id: None,
            commit_sha: new.commit_sha,
            path: new.path,
            side: new.side,
            line: new.line,
            line_text: new.line_text,
            body: new.body,
            created_at: now,
            updated_at: now,
        };
        let mut state = self.state();
        state.task_comments.push(comment.clone());
        Self::publish(&mut state, Change::TaskReviewChanged(task_id));
        comment
    }

    /// Send the task's drafts. Nothing works them here, so the round stays open.
    pub(super) fn send_task_review(&self, id: TaskId) -> Fallible<TaskReviewRound> {
        let mut state = self.state();
        let drafts = |c: &&mut TaskReviewComment| c.task_id == id && c.round_id.is_none();
        let open = state
            .task_rounds
            .iter()
            .position(|round| round.task_id == id && round.state == TaskReviewState::Awaiting);
        let at = open.unwrap_or_else(|| {
            state.task_rounds.push(TaskReviewRound {
                id: TaskReviewId::new_v7(),
                task_id: id,
                state: TaskReviewState::Awaiting,
                message_id: None,
                reply: None,
                created_at: UnixMillis::now(),
                resolved_at: None,
            });
            state.task_rounds.len() - 1
        });
        state.task_rounds[at].state = TaskReviewState::ChangesRequested;
        let round = state.task_rounds[at].clone();
        for comment in state.task_comments.iter_mut().filter(drafts) {
            comment.round_id = Some(round.id);
        }
        Self::set_review(&mut state, id, Some((round.id, round.state)));
        if state
            .tasks
            .iter()
            .any(|t| t.id == id && t.status == WorkStatus::Completed)
        {
            Self::move_task(&mut state, id, WorkStatus::Pending);
        }
        Self::publish(&mut state, Change::TaskReviewChanged(id));
        Ok(round)
    }

    pub(super) fn approve_task_review(&self, id: TaskId) -> Fallible<Task> {
        let mut state = self.state();
        let round = state
            .task_rounds
            .iter_mut()
            .find(|round| round.task_id == id && round.state == TaskReviewState::Awaiting)
            .ok_or_else(|| {
                ClientFailure::new(FailureKind::Other, "the task is not waiting for a review")
            })?;
        round.state = TaskReviewState::Approved;
        round.resolved_at = Some(UnixMillis::now());
        Self::set_review(&mut state, id, None);
        Self::move_task(&mut state, id, WorkStatus::Completed);
        Self::publish(&mut state, Change::TaskReviewChanged(id));
        state
            .tasks
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "task not found"))
    }

    fn set_review(
        state: &mut super::State,
        id: TaskId,
        review: Option<(TaskReviewId, TaskReviewState)>,
    ) {
        if let Some(task) = state.tasks.iter_mut().find(|t| t.id == id) {
            task.review = review.map(|(round_id, state)| OpenTaskReview { state, round_id });
        }
    }

    /// A draft on the first task that is done, so the demo has one to look at.
    pub(super) fn seed_task_comments(&self) {
        let mut state = self.state();
        let Some(task) = state
            .tasks
            .iter()
            .find(|t| t.status == WorkStatus::Completed)
            .map(|t| t.id)
        else {
            return;
        };
        let now = UnixMillis::now();
        state.task_comments.push(TaskReviewComment {
            id: TaskReviewCommentId::new_v7(),
            task_id: task,
            round_id: None,
            commit_sha: sha(task, 2),
            path: "src/lib.rs".to_owned(),
            side: ReviewSide::New,
            line: 13,
            line_text: "    log(\"started\");".to_owned(),
            body: "Log this only when it did start: start() can fail.".to_owned(),
            created_at: now,
            updated_at: now,
        });
    }
}
