//! The API methods.

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::{SubscriptionResult, async_trait};
use ot_api::domain::{
    ArtifactKind, Checkout, JobId, MessageKind, MessageStatus, NewArtifact, NewCheckout, NewNote,
    NewPlan, NewRepository, NewTask, Note, NoteId, NotePatch, OutputChunk, Plan, PlanId,
    PlanMessage, PlanPatch, PlanRun, Repository, RepositoryId, ResolvedCheckout, RunId, RunSkill,
    RunStatus, SearchResults, SearchSource, SessionId, Task, TaskId, TaskPatch, WorkArtifact,
    WorkSession,
};
use ot_api::{ApiError, OtApiServer, RpcResult};
use ot_loop::{LoopError, SearchError, StartOptions};
use ot_store::StoreError;
use tokio::sync::broadcast::error::RecvError;

use crate::Service;

/// How many events one replay query reads.
const REPLAY_PAGE: i64 = 500;

/// How many output chunks `output.list` returns when the caller names no limit, and the most it
/// ever returns.
const OUTPUT_PAGE: i64 = 1000;
const OUTPUT_PAGE_MAX: i64 = 5000;

/// How many hits `search.query` returns when the caller names no limit, and the most it returns.
const SEARCH_LIMIT: u32 = 10;
const SEARCH_LIMIT_MAX: u32 = 100;

fn invalid<T>(why: &str) -> RpcResult<T> {
    Err(ApiError::Invalid(why.to_owned()).into())
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn check_wave(wave: Option<i64>) -> RpcResult<()> {
    match wave {
        Some(wave) if wave < 1 => invalid("a wave starts at 1"),
        _ => Ok(()),
    }
}

fn store_error(err: StoreError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        StoreError::NotFound(what) => ApiError::NotFound(what.to_owned()),
        StoreError::Invalid(why) => ApiError::Invalid(why),
        other => {
            tracing::error!(err = %other, "store call failed");
            ApiError::Internal(other.to_string())
        }
    }
    .into()
}

fn loop_error(err: LoopError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        LoopError::PlanNotFound => ApiError::NotFound("plan".to_owned()).into(),
        LoopError::RepositoryNotFound => ApiError::NotFound("repository".to_owned()).into(),
        LoopError::Store(err) => store_error(err),
        LoopError::Jobs(err) => ApiError::Internal(err.to_string()).into(),
    }
}

fn search_error(err: SearchError) -> jsonrpsee::types::ErrorObjectOwned {
    tracing::error!(%err, "search failed");
    ApiError::Internal(err.to_string()).into()
}

#[async_trait]
impl OtApiServer for Service {
    async fn ping(&self) -> RpcResult<String> {
        Ok("pong".to_owned())
    }

    async fn plan_create(&self, plan: NewPlan) -> RpcResult<Plan> {
        if plan.title.trim().is_empty() {
            return Err(ApiError::Invalid("a plan needs a title".to_owned()).into());
        }
        self.store.create_plan(plan).await.map_err(store_error)
    }

    async fn plan_get(&self, id: PlanId) -> RpcResult<Option<Plan>> {
        self.store.get_plan(id).await.map_err(store_error)
    }

    async fn plan_list(&self) -> RpcResult<Vec<Plan>> {
        self.store.list_plans().await.map_err(store_error)
    }

    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> RpcResult<Plan> {
        if patch.title.as_deref().is_some_and(blank) {
            return invalid("a plan needs a title");
        }
        self.store.update_plan(id, patch).await.map_err(store_error)
    }

    async fn task_create(&self, task: NewTask) -> RpcResult<Task> {
        if task.title.trim().is_empty() {
            return Err(ApiError::Invalid("a task needs a title".to_owned()).into());
        }
        check_wave(task.wave)?;
        self.store.create_task(task).await.map_err(store_error)
    }

    async fn task_get(&self, id: TaskId) -> RpcResult<Option<Task>> {
        self.store.get_task(id).await.map_err(store_error)
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Task>> {
        self.store.list_tasks(plan_id).await.map_err(store_error)
    }

    async fn task_update(&self, id: TaskId, patch: TaskPatch) -> RpcResult<Task> {
        if let ot_api::domain::Patch::Set(wave) = patch.wave {
            check_wave(Some(wave))?;
        }
        if patch.title.as_deref().is_some_and(blank) {
            return invalid("a task needs a title");
        }
        self.store.update_task(id, patch).await.map_err(store_error)
    }

    async fn plan_delete(&self, id: PlanId) -> RpcResult<()> {
        self.store.delete_plan(id).await.map_err(store_error)
    }

    async fn task_delete(&self, id: TaskId) -> RpcResult<()> {
        self.store.delete_task(id).await.map_err(store_error)
    }

    async fn task_reorder(&self, plan_id: PlanId, task_ids: Vec<TaskId>) -> RpcResult<Vec<Task>> {
        self.store
            .reorder_tasks(plan_id, &task_ids)
            .await
            .map_err(store_error)
    }

    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun> {
        if model.as_deref().is_some_and(blank)
            || branch.as_deref().is_some_and(blank)
            || driver.as_deref().is_some_and(blank)
        {
            return invalid("a run's model, branch and driver cannot be blank");
        }
        let options = StartOptions {
            model,
            branch,
            driver,
        };
        self.runs.start(plan_id, options).await.map_err(loop_error)
    }

    async fn run_register(
        &self,
        plan_id: PlanId,
        model: String,
        branch: String,
        driver: Option<String>,
    ) -> RpcResult<PlanRun> {
        if blank(&model) || blank(&branch) {
            return invalid("a run needs a model and a branch");
        }
        let driver = driver.unwrap_or_else(|| "claude".to_owned());
        if blank(&driver) {
            return invalid("a run needs a driver");
        }
        self.store
            .register_run(plan_id, driver, model, branch)
            .await
            .map_err(store_error)
    }

    async fn run_set_checkout(&self, id: RunId, checkout: String) -> RpcResult<PlanRun> {
        if blank(&checkout) {
            return invalid("a checkout needs a path");
        }
        self.store
            .set_run_checkout(id, &checkout)
            .await
            .map_err(store_error)
    }

    async fn run_heartbeat(&self, id: RunId) -> RpcResult<PlanRun> {
        self.store.heartbeat_run(id).await.map_err(store_error)
    }

    async fn run_request_cancel(&self, id: RunId) -> RpcResult<PlanRun> {
        self.store.request_run_cancel(id).await.map_err(store_error)
    }

    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<String>,
        pr_number: Option<i64>,
        reason: Option<String>,
    ) -> RpcResult<PlanRun> {
        if pr_number.is_some_and(|n| n < 1) {
            return invalid("a pull request number starts at 1");
        }
        self.store
            .settle_run(
                id,
                status,
                head_sha.as_deref(),
                pr_number,
                reason.as_deref(),
            )
            .await
            .map_err(store_error)
    }

    async fn run_hook_event(
        &self,
        run_id: RunId,
        event: String,
        payload: Option<serde_json::Value>,
    ) -> RpcResult<OutputChunk> {
        ot_loop::hook_event(&self.store, run_id, &event, payload.as_ref())
            .await
            .map_err(store_error)
    }

    async fn run_record_skills(
        &self,
        run_id: RunId,
        slugs: Vec<String>,
        source: String,
    ) -> RpcResult<Vec<RunSkill>> {
        if blank(&source) || slugs.iter().any(|slug| blank(slug)) {
            return invalid("a skill needs a slug and a source");
        }
        self.store
            .record_run_skills(run_id, &slugs, source.trim())
            .await
            .map_err(store_error)
    }

    async fn run_skills(&self, run_id: RunId) -> RpcResult<Vec<RunSkill>> {
        self.store.run_skills(run_id).await.map_err(store_error)
    }

    async fn run_list(&self, plan_id: PlanId) -> RpcResult<Vec<PlanRun>> {
        self.store.list_runs(plan_id).await.map_err(store_error)
    }

    async fn run_get(&self, id: RunId) -> RpcResult<Option<PlanRun>> {
        self.runs.get(id).await.map_err(loop_error)
    }

    async fn session_begin_task(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<String>,
    ) -> RpcResult<WorkSession> {
        self.store
            .begin_task_session(plan_id, task_id, model.as_deref())
            .await
            .map_err(store_error)
    }

    async fn session_end(&self, id: SessionId) -> RpcResult<WorkSession> {
        self.store.end_session(id).await.map_err(store_error)
    }

    async fn session_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkSession>> {
        self.store.list_sessions(plan_id).await.map_err(store_error)
    }

    async fn output_append(
        &self,
        plan_id: PlanId,
        content: String,
        task_id: Option<TaskId>,
        iteration: Option<i64>,
    ) -> RpcResult<OutputChunk> {
        if content.is_empty() {
            return invalid("output needs content");
        }
        self.store
            .append_output(plan_id, task_id, iteration, &content)
            .await
            .map_err(store_error)
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        task_id: Option<TaskId>,
        limit: Option<i64>,
    ) -> RpcResult<Vec<OutputChunk>> {
        let limit = limit.unwrap_or(OUTPUT_PAGE).clamp(1, OUTPUT_PAGE_MAX);
        self.store
            .list_output(plan_id, after.unwrap_or(0), task_id, limit)
            .await
            .map_err(store_error)
    }

    async fn output_delete(
        &self,
        plan_id: PlanId,
        chunk_id: Option<i64>,
        task_id: Option<TaskId>,
    ) -> RpcResult<u64> {
        self.store
            .delete_output(plan_id, chunk_id, task_id)
            .await
            .map_err(store_error)
    }

    async fn message_post(
        &self,
        plan_id: PlanId,
        kind: MessageKind,
        body: String,
    ) -> RpcResult<PlanMessage> {
        if blank(&body) {
            return invalid("a message needs a body");
        }
        self.store
            .post_message(plan_id, kind, &body)
            .await
            .map_err(store_error)
    }

    async fn message_list(
        &self,
        plan_id: PlanId,
        status: Option<MessageStatus>,
    ) -> RpcResult<Vec<PlanMessage>> {
        self.store
            .list_messages(plan_id, status)
            .await
            .map_err(store_error)
    }

    async fn message_claim(
        &self,
        plan_id: PlanId,
        run_id: Option<RunId>,
        task_id: Option<TaskId>,
    ) -> RpcResult<Vec<PlanMessage>> {
        self.store
            .claim_messages(plan_id, run_id, task_id)
            .await
            .map_err(store_error)
    }

    async fn note_create(&self, note: NewNote) -> RpcResult<Note> {
        if blank(&note.content) {
            return invalid("a note needs content");
        }
        self.store.create_note(note).await.map_err(store_error)
    }

    async fn note_get(&self, id: NoteId) -> RpcResult<Option<Note>> {
        self.store.get_note(id).await.map_err(store_error)
    }

    async fn note_list(&self, tag: Option<String>) -> RpcResult<Vec<Note>> {
        self.store
            .list_notes(tag.as_deref().map(str::trim))
            .await
            .map_err(store_error)
    }

    async fn note_update(&self, id: NoteId, patch: NotePatch) -> RpcResult<Note> {
        if patch.content.as_deref().is_some_and(blank) {
            return invalid("a note needs content");
        }
        self.store.update_note(id, patch).await.map_err(store_error)
    }

    async fn note_delete(&self, id: NoteId) -> RpcResult<()> {
        self.store.delete_note(id).await.map_err(store_error)
    }

    async fn repository_register(&self, repository: NewRepository) -> RpcResult<Repository> {
        self.store
            .register_repository(repository)
            .await
            .map_err(store_error)
    }

    async fn repository_get(&self, id: RepositoryId) -> RpcResult<Option<Repository>> {
        self.store.get_repository(id).await.map_err(store_error)
    }

    async fn repository_list(&self) -> RpcResult<Vec<Repository>> {
        self.store.list_repositories().await.map_err(store_error)
    }

    async fn checkout_register(&self, checkout: NewCheckout) -> RpcResult<Checkout> {
        self.store
            .register_checkout(checkout)
            .await
            .map_err(store_error)
    }

    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> RpcResult<Vec<Checkout>> {
        self.store
            .list_checkouts(repository_id)
            .await
            .map_err(store_error)
    }

    async fn checkout_resolve(&self, path: String) -> RpcResult<Option<ResolvedCheckout>> {
        self.store
            .resolve_checkout(&path)
            .await
            .map_err(store_error)
    }

    async fn checkout_deregister(&self, path: String) -> RpcResult<Checkout> {
        self.store
            .deregister_checkout(&path)
            .await
            .map_err(store_error)
    }

    async fn ledger_record_artifact(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        kind: ArtifactKind,
        repository_id: RepositoryId,
        sha: Option<String>,
        pr_number: Option<i64>,
    ) -> RpcResult<WorkArtifact> {
        self.store
            .record_artifact(NewArtifact {
                plan_id,
                task_id,
                run_id: None,
                kind,
                repository_id,
                sha,
                pr_number,
            })
            .await
            .map_err(store_error)
    }

    async fn ledger_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkArtifact>> {
        self.store
            .list_artifacts(plan_id)
            .await
            .map_err(store_error)
    }

    async fn ledger_list_for_task(&self, task_id: TaskId) -> RpcResult<Vec<WorkArtifact>> {
        self.store
            .list_task_artifacts(task_id)
            .await
            .map_err(store_error)
    }

    async fn ledger_harvest(&self, repository_id: RepositoryId) -> RpcResult<JobId> {
        let job = self
            .harvests
            .enqueue(repository_id)
            .await
            .map_err(loop_error)?;
        Ok(JobId::from(job.id))
    }

    async fn search_query(
        &self,
        query: String,
        limit: Option<u32>,
        sources: Option<Vec<SearchSource>>,
    ) -> RpcResult<SearchResults> {
        if blank(&query) {
            return invalid("a search needs a query");
        }
        let limit = limit.unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        self.search
            .query(query.trim(), limit, &sources.unwrap_or_default())
            .await
            .map_err(search_error)
    }

    async fn task_subscribe_status(
        &self,
        pending: PendingSubscriptionSink,
        plan_id: Option<PlanId>,
        since: Option<i64>,
    ) -> SubscriptionResult {
        // Subscribe before reading the cursor or the table, so a change committed in between
        // wakes the loop below instead of being lost.
        let mut wake = self.store.subscribe();
        let mut cursor = match since {
            Some(since) => since,
            None => self.store.latest_event_id().await.map_err(store_error)?,
        };
        let sink = pending.accept().await?;
        // The table is the record and the broadcast only says "something committed": every wake
        // (and the first pass, which is the replay) reads rows above the cursor in id order. A
        // single SQLite writer commits in id order, so no row can appear behind the cursor, and
        // nothing is sent twice.
        loop {
            loop {
                let page = self
                    .store
                    .events_after(cursor, plan_id, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                for event in page {
                    cursor = event.event_id;
                    sink.send(serde_json::value::to_raw_value(&event)?).await?;
                }
                if !full {
                    break;
                }
            }
            tokio::select! {
                wakeup = wake.recv() => match wakeup {
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        // Recover from the table rather than end the stream.
                        tracing::debug!(missed, "status subscriber lagged; re-reading events");
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }
}
