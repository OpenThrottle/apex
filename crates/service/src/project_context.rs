//! `project.context.*` and `plan.context.*` (plan 3ec070a7): what the store does not check or
//! put together by itself.

use ot_api::domain::{
    ChatId, ContextCreator, ContextItem, ContextItemId, ContextItemPatch, ContextOverrideMode,
    ContextOwner, ContextSource, ContextSourceKind, NewContextItem, NewContextSource, PlanId,
    ProjectId, RepositoryId,
};
use ot_api::{AgentWork, ApiError, Conflict, ContextItemSummary, PlanContext, RpcResult};

use crate::Service;
use crate::context_summary::{NOTHING_SAID, SOURCE_DELETED};
use crate::rpc::store_error;
use crate::web_page::{PageError, fetch_text};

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

    /// The project whose repositories an item's file may be in: its owner, or its plan's project.
    async fn owner_project(&self, owner: ContextOwner) -> RpcResult<ProjectId> {
        match owner {
            ContextOwner::Project { project_id } => Ok(project_id),
            ContextOwner::Plan { plan_id } => self
                .store
                .get_plan(plan_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::NotFound("plan".to_owned()))?
                .project_id
                .ok_or_else(|| {
                    ApiError::Invalid(
                        "source: a plan with no project has no repository to take a file from"
                            .to_owned(),
                    )
                    .into()
                }),
        }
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

    /// An agent's item, with the plan and chat its tool server named, each kept only when it
    /// exists: the record says where an item came from, and an id that names nothing says nothing.
    pub(crate) async fn agent_creator(&self, work: AgentWork) -> RpcResult<ContextCreator> {
        let plan_id = match work.plan_id {
            Some(id) => self
                .store
                .get_plan(id)
                .await
                .map_err(store_error)?
                .map(|_| id),
            None => None,
        };
        let chat_id = match work.chat_id {
            Some(id) => self
                .store
                .get_chat(id)
                .await
                .map_err(store_error)?
                .map(|_| id),
            None => None,
        };
        Ok(ContextCreator::Agent { plan_id, chat_id })
    }

    pub(crate) async fn create_context(
        &self,
        mut item: NewContextItem,
        creator: ContextCreator,
    ) -> RpcResult<ContextItem> {
        // An agent's item never feeds plans on its own: only the user switches that on, in the
        // app, whatever the agent sent (plan 01a26736, decisions 5 and 6).
        if creator.is_agent() {
            item.feeds_plans = false;
        }
        if let NewContextSource::RepoFile { repository_id, .. } = &item.source {
            let project = self.owner_project(item.owner).await?;
            self.require_linked(project, *repository_id).await?;
        }
        // An agent's URL is fetched before it is saved, so that one that may not be reached is
        // refused rather than kept (plan 01a26736, decision 4).
        let fetched = match &item.source {
            NewContextSource::Url { url } if creator.is_agent() => {
                item.validate()
                    .map_err(|err| ApiError::Invalid(err.to_string()))?;
                match fetch_text(url, creator).await {
                    Err(PageError::Blocked(blocked)) => {
                        return Err(ApiError::Forbidden(blocked.to_string()).into());
                    }
                    fetched => Some((url.clone(), fetched)),
                }
            }
            _ => None,
        };
        let item = self
            .store
            .create_context_item_by(item, creator)
            .await
            .map_err(store_error)?;
        if let Some((url, fetched)) = fetched {
            return Ok(self.keep_fetched(item, &url, fetched).await);
        }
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
                let project = self.owner_project(item.owner).await?;
                self.require_linked(project, repository_id).await?;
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

    /// Fetch a URL item that has no snapshot yet. A failed fetch leaves it without one and says
    /// why on the item, for [`Self::refresh_context`] to retry: the item itself is saved.
    async fn snapshot_or_keep(&self, item: ContextItem) -> ContextItem {
        let ContextSource::Url {
            url,
            snapshot: None,
            ..
        } = &item.source
        else {
            return item;
        };
        let url = url.clone();
        let fetched = fetch_text(&url, item.created_by).await;
        self.keep_fetched(item, &url, fetched).await
    }

    /// Fetch `url` and store its text as the item's snapshot. When it cannot be read the item
    /// keeps the snapshot it has and records why. Who made the item decides what it may reach,
    /// whoever asks for the fetch.
    async fn snapshot_context(&self, item: &ContextItem, url: &str) -> RpcResult<ContextItem> {
        match fetch_text(url, item.created_by).await {
            Ok(text) => self
                .store
                .set_context_snapshot(item.id, url, &text)
                .await
                .map_err(store_error),
            Err(err) => {
                let message = err.to_string();
                self.record_fetch_error(item.id, url, &message).await;
                Err(ApiError::Conflict(Conflict::ContextRefreshFailed {
                    item_id: item.id,
                    message,
                })
                .into())
            }
        }
    }

    /// Store what a fetch of `url` gave a new item: its text as the snapshot, or why it failed.
    /// The item is saved either way, so a store error is logged and the item returned as it is.
    async fn keep_fetched(
        &self,
        item: ContextItem,
        url: &str,
        fetched: Result<String, PageError>,
    ) -> ContextItem {
        let stored = match fetched {
            Ok(text) => self.store.set_context_snapshot(item.id, url, &text).await,
            Err(err) => {
                tracing::warn!(item = %item.id, %err, "no snapshot of a context item");
                self.store
                    .set_context_fetch_error(item.id, url, &err.to_string())
                    .await
            }
        };
        stored.unwrap_or_else(|err| {
            tracing::warn!(item = %item.id, %err, "could not keep a context item's fetch");
            item
        })
    }

    /// Record on a URL item why its fetch failed; a store error is only logged, as the caller
    /// reports the failure itself.
    async fn record_fetch_error(&self, id: ContextItemId, url: &str, message: &str) {
        if let Err(err) = self.store.set_context_fetch_error(id, url, message).await {
            tracing::warn!(item = %id, %err, "could not record a context item's failed fetch");
        }
    }

    /// Bring an item's derived text up to date: a URL's snapshot at once, a thread's
    /// summary through a job.
    pub(crate) async fn refresh_context(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        let item = self.require_context_item(id).await?;
        if let ContextSource::Url { url, .. } = &item.source {
            return self.snapshot_context(&item, url).await;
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

    pub(crate) async fn promote_plan_context(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext> {
        self.store
            .promote_context_item(plan_id, item_id)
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

#[cfg(test)]
mod tests {
    use jsonrpsee::core::params::ObjectParams;
    use ot_api::domain::{ContextKind, NewProject};
    use serde_json::json;

    use super::*;
    use crate::web_page::test_server::{page, serve};
    use crate::{Caller, Config};

    async fn service() -> anyhow::Result<(tempfile::TempDir, Service, ProjectId)> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let new = NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        };
        let project = service.store.create_project(new).await?.project.id;
        Ok((dir, service, project))
    }

    fn url_item(project_id: ProjectId, url: &str) -> NewContextItem {
        NewContextItem {
            owner: project_id.into(),
            kind: ContextKind::Spec,
            title: "Spec".to_owned(),
            source: NewContextSource::Url {
                url: url.to_owned(),
            },
            feeds_plans: false,
        }
    }

    fn snapshot(item: &ContextItem) -> Option<&str> {
        match &item.source {
            ContextSource::Url { snapshot, .. } => snapshot.as_deref(),
            _ => None,
        }
    }

    /// `project.context.create` from an agent's connection refuses a URL on this machine, saying
    /// why, and saves nothing; the user's is saved and fetched.
    #[tokio::test]
    async fn an_agent_cannot_add_a_local_url() -> anyhow::Result<()> {
        let (_dir, service, project) = service().await?;
        let server = serve(page("hello")).await?;
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        for url in [
            format!("http://127.0.0.1:{}/", server.port()),
            format!("http://localhost:{}/", server.port()),
            "http://192.168.1.1/".to_owned(),
        ] {
            let mut params = ObjectParams::new();
            params.insert("item", json!(url_item(project, &url)))?;
            let refused = agent
                .call::<_, ContextItem>("project.context.create", params)
                .await;
            let Err(jsonrpsee::MethodsError::JsonRpc(err)) = refused else {
                anyhow::bail!("{url}: {refused:?}");
            };
            assert_eq!(err.code(), ot_api::codes::FORBIDDEN, "{url}");
            assert!(
                err.message()
                    .contains("which a URL an agent added may not reach"),
                "{url}: {}",
                err.message()
            );
        }
        assert!(service.store.list_context_items(project).await?.is_empty());

        let url = format!("http://127.0.0.1:{}/", server.port());
        let item = service
            .create_context(url_item(project, &url), ContextCreator::User)
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        assert_eq!(snapshot(&item), Some("hello"));
        Ok(())
    }

    /// `project.context.create` from an agent's connection saves the item with `feedsPlans` off,
    /// even when the agent sent it on; the user's keeps what was sent.
    #[tokio::test]
    async fn an_agent_cannot_create_an_item_that_feeds_plans() -> anyhow::Result<()> {
        let (_dir, service, project) = service().await?;
        let body = |title: &str| NewContextItem {
            owner: project.into(),
            kind: ContextKind::Spec,
            title: title.to_owned(),
            source: NewContextSource::Authored {
                body: "Use tabs.".to_owned(),
            },
            feeds_plans: true,
        };
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        let mut params = ObjectParams::new();
        params.insert("item", json!(body("Theirs")))?;
        let theirs: ContextItem = agent.call("project.context.create", params).await?;
        assert!(!theirs.feeds_plans);
        let stored = service.require_context_item(theirs.id).await;
        assert!(stored.is_ok_and(|item| !item.feeds_plans));

        let user = service.methods_for(Caller::Local)?;
        let mut params = ObjectParams::new();
        params.insert("item", json!(body("Mine")))?;
        let mine: ContextItem = user.call("project.context.create", params).await?;
        assert!(mine.feeds_plans);
        Ok(())
    }

    /// An agent's item is checked again on every fetch, a refresh the user starts included.
    #[tokio::test]
    async fn an_agents_item_is_checked_on_refresh() -> anyhow::Result<()> {
        let (_dir, service, project) = service().await?;
        let server = serve(page("hello")).await?;
        let url = format!("http://localhost:{}/", server.port());
        // Saved directly, as one whose name resolved elsewhere when it was added would be.
        let agent = ContextCreator::Agent {
            plan_id: None,
            chat_id: None,
        };
        let theirs = service
            .store
            .create_context_item_by(url_item(project, &url), agent)
            .await?;
        let refused = service.refresh_context(theirs.id).await;
        let Err(err) = refused else {
            anyhow::bail!("{refused:?}");
        };
        assert_eq!(err.code(), ot_api::codes::CONTEXT_REFRESH_FAILED);
        assert!(
            err.message().contains("a loopback address"),
            "{}",
            err.message()
        );
        let kept = service.require_context_item(theirs.id).await;
        assert!(kept.is_ok_and(|item| snapshot(&item).is_none()));

        let mine = service
            .store
            .create_context_item_by(url_item(project, &url), ContextCreator::User)
            .await?;
        let refreshed = service
            .refresh_context(mine.id)
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        assert_eq!(snapshot(&refreshed), Some("hello"));
        Ok(())
    }
}
