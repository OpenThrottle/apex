//! The OT task a delegated chat works (`chat_tasks`, migration 0074; OT plan 01a25266, decision 7).
//!
//! `delegate_task` binds the child chat it starts to a task: the task goes `IN_PROGRESS` as the
//! child starts. When one of the child's turns finishes cleanly its final reply settles the task:
//! a reply whose first line is `BLOCKED: <reason>` makes it `BLOCKED`, any other `COMPLETED`, the
//! reply being the summary either way (this changes plan 01a25266, decision 7). A failed or
//! stopped turn leaves it `IN_PROGRESS`.

use ot_api::domain::{
    ChatId, Patch, Task, TaskId, TaskPatch, UnixMillis, WorkStatus, blocked_reply,
};

/// The longest summary a settled task keeps, in characters (the loop's limit too).
const MAX_SUMMARY: usize = 4000;

use crate::{Store, StoreError};

impl Store {
    /// Bind `chat` to `task`, replacing any task it was bound to.
    pub async fn bind_chat_task(&self, chat: ChatId, task: TaskId) -> Result<(), StoreError> {
        let chat = chat.to_string();
        let task = task.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO chat_tasks (chat_id, task_id, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (chat_id) DO UPDATE SET task_id = excluded.task_id",
            chat,
            task,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The task `chat` is bound to, if any.
    pub async fn chat_task(&self, chat: ChatId) -> Result<Option<TaskId>, StoreError> {
        let chat = chat.to_string();
        let task = sqlx::query_scalar!("SELECT task_id FROM chat_tasks WHERE chat_id = ?1", chat)
            .fetch_optional(&self.pool)
            .await?;
        task.map(|id| id.parse().map_err(StoreError::corrupt))
            .transpose()
    }

    /// After one of `chat`'s turns finished cleanly with `reply`: its bound task becomes `BLOCKED`
    /// when the reply's first line is `BLOCKED: <reason>`, else `COMPLETED`, with the reply as its
    /// summary. A task that already is `COMPLETED`, was canceled or skipped meanwhile, or waits for
    /// its reviewer is left alone. Returns the task when it changed.
    pub async fn settle_chat_task(
        &self,
        chat: ChatId,
        reply: Option<&str>,
    ) -> Result<Option<Task>, StoreError> {
        let Some(task_id) = self.chat_task(chat).await? else {
            return Ok(None);
        };
        let Some(task) = self.get_task(task_id).await? else {
            return Ok(None);
        };
        if matches!(
            task.status,
            WorkStatus::Completed | WorkStatus::Canceled | WorkStatus::Skipped
        ) || task.in_review()
        {
            return Ok(None);
        }
        let reply = reply.map(str::trim).filter(|reply| !reply.is_empty());
        let mut patch = TaskPatch::default();
        match reply.and_then(blocked_reply) {
            Some(blocked) => {
                patch.status = Some(WorkStatus::Blocked);
                patch.summary = Patch::Set(cut(&blocked.marked_summary()));
            }
            None => {
                patch.status = Some(WorkStatus::Completed);
                if let Some(reply) = reply {
                    patch.summary = Patch::Set(cut(reply));
                }
            }
        }
        self.update_task(task_id, patch).await.map(Some)
    }
}

/// `text` cut to [`MAX_SUMMARY`] characters.
fn cut(text: &str) -> String {
    text.chars().take(MAX_SUMMARY).collect()
}
