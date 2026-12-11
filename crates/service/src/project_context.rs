//! `project.context.*` and `plan.context.*` (plan 3ec070a7): what the store does not check or
//! put together by itself.

use ot_api::domain::{
    ChatId, ContextItem, ContextItemId, ContextItemPatch, ContextOverrideMode, ContextSource,
    ContextSourceKind, NewContextItem, NewContextSource, PlanId, ProjectId, RepositoryId,
};
use ot_api::{ApiError, Conflict, ContextItemSummary, PlanContext, RpcResult};

use crate::Service;
use crate::context_summary::{NOTHING_SAID, SOURCE_DELETED};
use crate::rpc::store_error;
use crate::web_page::fetch_text;

pub(crate) fn summaries(items: Vec<ContextItem>) -> Vec<ContextItemSummary> {
    items.into_iter().map(Into::into).collect()
}

impl Service {
    async fn require_context_item(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        self.store
            .get_context_item(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("context item".to_owned()).into())
    }

    /// Refuse a repository that is not linked to the project.
    async fn require_linked(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> RpcResult<()> {
        let project = self
            .store
            .get_project(project_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("project".to_owned()))?;
        if project.repository_ids.contains(&repository_id) {
            Ok(())
        } else {
            Err(ApiError::Conflict(Conflict::RepositoryNotInProject {
                project_id,
                repository_id,
            })
            .into())
        }
    }

    pub(crate) async fn create_context(&self, item: NewContextItem) -> RpcResult<ContextItem> {
        if let NewContextSource::RepoFile { repository_id, .. } = &item.source {
            self.require_linked(item.project_id, *repository_id).await?;
        }
        let item = self
            .store
            .create_context_item(item)
            .await
            .map_err(store_error)?;
        Ok(match item.source {
            ContextSource::Thread { chat_id, .. } => self.summarize_or_keep(item, chat_id).await,
            _ => self.snapshot_or_keep(item).await,
        })
    }

    /// Start summarizing a new thread item. One with nothing said yet is left as it is, for
    /// [`Self::refresh_context`], as is one whose job could not be queued.
    async fn summarize_or_keep(&self, item: ContextItem, chat_id: ChatId) -> ContextItem {
        let queued = match self.store.chat_transcript(chat_id).await {
            Ok(turns) if turns.is_empty() => return item,
            Ok(_) => self.store.queue_context_summary(item.id).await,
            Err(err) => Err(err),
        };
        queued.unwrap_or_else(|err| {
            tracing::warn!(item = %item.id, %err, "could not queue a thread's summary");
            item
        })
    }

    pub(crate) async fn update_context(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> RpcResult<ContextItem> {
        if let Some(repository_id) = patch.repository_id {
            let item = self.require_context_item(id).await?;
            // On any other source the store refuses the field itself.
            if item.source.kind() == ContextSourceKind::RepoFile {
                self.require_linked(item.project_id, repository_id).await?;
            }
        }
        let new_url = patch.url.is_some();
        let item = self
            .store
            .update_context_item(id, patch)
            .await
            .map_err(store_error)?;
        Ok(if new_url {
            self.snapshot_or_keep(item).await
        } else {
            item
        })
    }

    /// Fetch a URL item that has no snapshot yet. A failed fetch leaves it without one, for
    /// [`Self::refresh_context`] to retry and to say why: the item itself is saved.
    async fn snapshot_or_keep(&self, item: ContextItem) -> ContextItem {
        let ContextSource::Url {
            url,
            snapshot: None,
            ..
        } = &item.source
        else {
            return item;
        };
        match self.snapshot_context(item.id, url).await {
            Ok(fetched) => fetched,
            Err(err) => {
                tracing::warn!(item = %item.id, err = err.message(), "no snapshot of a context item");
                item
            }
        }
    }

    /// Fetch `url` and store its text as the item's snapshot. Nothing changes when it cannot be
    /// read.
    async fn snapshot_context(&self, id: ContextItemId, url: &str) -> RpcResult<ContextItem> {
        let text = fetch_text(url).await.map_err(|err| {
            ApiError::Conflict(Conflict::ContextRefreshFailed {
                item_id: id,
                message: err.to_string(),
            })
        })?;
        self.store
            .set_context_snapshot(id, url, &text)
            .await
            .map_err(store_error)
    }

    /// Bring an item's derived text up to date: a URL's snapshot at once, a thread's
    /// summary through a job.
    pub(crate) async fn refresh_context(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        let item = self.require_context_item(id).await?;
        if let ContextSource::Url { url, .. } = &item.source {
            return self.snapshot_context(id, url).await;
        }
        if let ContextSource::Thread {
            chat_id,
            source_deleted,
            ..
        } = item.source
        {
            let turns = self
                .store
                .chat_transcript(chat_id)
                .await
                .map_err(store_error)?;
            let problem = if source_deleted {
                Some(SOURCE_DELETED)
            } else if turns.is_empty() {
                Some(NOTHING_SAID)
            } else {
                None
            };
            if let Some(message) = problem {
                return Err(ApiError::Conflict(Conflict::ContextRefreshFailed {
                    item_id: id,
                    message: message.to_owned(),
                })
                .into());
            }
            return self
                .store
                .queue_context_summary(id)
                .await
                .map_err(store_error);
        }
        Err(ApiError::Conflict(Conflict::ContextRefreshUnsupported {
            item_id: id,
            source_kind: item.source.kind(),
        })
        .into())
    }

    pub(crate) async fn plan_context(&self, plan_id: PlanId) -> RpcResult<PlanContext> {
        let items = self
            .store
            .effective_context(plan_id)
            .await
            .map_err(store_error)?;
        let overrides = self
            .store
            .plan_context_overrides(plan_id)
            .await
            .map_err(store_error)?;
        Ok(PlanContext {
            items: summaries(items),
            overrides,
        })
    }

    pub(crate) async fn set_plan_context(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: ContextOverrideMode,
    ) -> RpcResult<PlanContext> {
        self.store
            .set_plan_context_override(plan_id, item_id, mode)
            .await
            .map_err(store_error)?;
        self.plan_context(plan_id).await
    }

    pub(crate) async fn clear_plan_context(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext> {
        // Clearing an override that is not there is fine, but naming an unknown item is a mistake.
        self.require_context_item(item_id).await?;
        self.store
            .clear_plan_context_override(plan_id, item_id)
            .await
            .map_err(store_error)?;
        self.plan_context(plan_id).await
    }
}
