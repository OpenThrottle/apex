//! The OT task a delegated chat works (`chat_tasks`, migration 0074; OT plan 01a25266, decision 7).
//!
//! `delegate_task` binds the child chat it starts to a task: the task goes `IN_PROGRESS` as the
//! child starts and `COMPLETED` once one of the child's turns finishes cleanly.

use ot_api::domain::{ChatId, Task, TaskId, TaskPatch, UnixMillis, WorkStatus};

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

    /// After one of `chat`'s turns finished cleanly: its bound task becomes `COMPLETED`, unless it
    /// already is, was canceled or skipped meanwhile, or waits for its reviewer. Returns the task when it changed.
    pub async fn complete_chat_task(&self, chat: ChatId) -> Result<Option<Task>, StoreError> {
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
        let patch = TaskPatch {
            status: Some(WorkStatus::Completed),
            ..TaskPatch::default()
        };
        self.update_task(task_id, patch).await.map(Some)
    }
}
