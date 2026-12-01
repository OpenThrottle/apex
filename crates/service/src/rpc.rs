//! The API methods.

use std::path::Path;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::{SubscriptionResult, async_trait};
use ot_api::domain::{
    Activity, ArtifactKind, Checkout, Device, DeviceId, JobId, LastActivity, MessageKind,
    MessageStatus, NewArtifact, NewCheckout, NewNote, NewPlan, NewRepository, NewTask, Note,
    NoteId, NotePatch, OutputChunk, Plan, PlanDraft, PlanId, PlanMessage, PlanPatch, PlanRun,
    PlanTag, Repository, RepositoryId, ResolvedCheckout, RunId, RunSkill, RunStatus, SearchResults,
    SearchSource, SessionId, Task, TaskDraft, TaskId, TaskPatch, UnixMillis, WorkArtifact,
    WorkSession, WorkStatus, activity_window,
};
use ot_api::{
    ApiError, Cursor, DaemonInfo, ModelCacheInfo, OtApiServer, Page, PairedDevice, PairedDevices,
    PairingInvite, PhoneAccess, PhoneAccessUpdate, PlanPage, RpcResult, plan_page_limit,
};
use ot_loop::{LoopError, SearchError, StartOptions};
use ot_store::StoreError;
use tokio::sync::broadcast::error::RecvError;

use crate::pairing::{Refusal, new_token};
use crate::{Caller, Service};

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

/// The longest device name `pairing.complete` accepts.
const DEVICE_NAME_MAX: usize = 64;

impl Service {
    /// Refuse a call a paired phone must not make.
    fn local_only(&self, what: &str) -> RpcResult<()> {
        match self.caller {
            Caller::Local => Ok(()),
            Caller::Device(_) | Caller::Anonymous => {
                Err(ApiError::Forbidden(format!("only a local client may {what}")).into())
            }
        }
    }
}

#[async_trait]
impl OtApiServer for Service {
    async fn ping(&self) -> RpcResult<String> {
        Ok("pong".to_owned())
    }

    async fn system_info(&self) -> RpcResult<DaemonInfo> {
        let schema_version = self.store.schema_version().await.map_err(store_error)?;
        let model = self.search.model_status();
        let data_dir = self
            .db_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Ok(DaemonInfo {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            started_at: self.started_at,
            uptime_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            data_dir: data_dir.display().to_string(),
            schema_version,
            log_dir: self
                .config
                .log_dir
                .as_ref()
                .map(|dir| dir.display().to_string()),
            model: ModelCacheInfo {
                dir: model.dir.display().to_string(),
                present: model.present,
                size_bytes: model.size_bytes,
                loaded: model.loaded,
                idle_drop_ms: u64::try_from(model.idle.as_millis()).unwrap_or(u64::MAX),
            },
            phone_access: self.phone.status().await,
            paired_devices: {
                let endpoint = self.pairing.endpoint();
                PairedDevices {
                    supported: endpoint.is_some(),
                    count: self.store.count_devices().await.map_err(store_error)?,
                    fingerprint: endpoint.as_ref().map(|e| e.fingerprint.clone()),
                    listen: endpoint.map(|e| e.listen),
                }
            },
        })
    }

    async fn phone_access_get(&self) -> RpcResult<PhoneAccess> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.phone.status().await)
    }

    async fn phone_access_set(&self, update: PhoneAccessUpdate) -> RpcResult<PhoneAccess> {
        // A phone must never open, close or re-point the door it came in by.
        self.local_only("change phone access")?;
        Ok(self.phone.update(self, update).await?)
    }

    async fn pairing_begin(&self) -> RpcResult<PairingInvite> {
        self.local_only("start pairing")?;
        self.pairing.begin().map_err(|refusal| match refusal {
            Refusal::Unavailable => ApiError::Invalid(
                "phone access is off: turn it on (`ot phone-access on`, or Settings) to pair phones".to_owned(),
            )
            .into(),
            Refusal::Invalid | Refusal::TooManyAttempts => {
                ApiError::Internal("could not start pairing".to_owned()).into()
            }
        })
    }

    async fn pairing_complete(&self, secret: String, name: String) -> RpcResult<PairedDevice> {
        if matches!(self.caller, Caller::Device(_)) {
            return Err(ApiError::Forbidden("this phone is already paired".to_owned()).into());
        }
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > DEVICE_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return invalid("a device name is 1 to 64 characters, with no control characters");
        }
        self.pairing
            .complete(&secret)
            .map_err(|refusal| match refusal {
                Refusal::Invalid | Refusal::Unavailable => {
                    ApiError::Invalid("the pairing code is invalid or has expired".to_owned())
                }
                Refusal::TooManyAttempts => ApiError::Forbidden(
                    "too many wrong pairing codes; wait a minute and start again".to_owned(),
                ),
            })?;
        let id = DeviceId::new_v7();
        let (token, hash) = new_token(id)
            .map_err(|err| ApiError::Internal(format!("no randomness for a token: {err}")))?;
        let device = self
            .store
            .create_device(id, name, &hash)
            .await
            .map_err(store_error)?;
        tracing::info!(device = %device.id, name = %device.name, "paired a device");
        Ok(PairedDevice { device, token })
    }

    async fn device_list(&self) -> RpcResult<Vec<Device>> {
        match self.caller {
            Caller::Local => self.store.list_devices().await.map_err(store_error),
            Caller::Device(me) => Ok(self
                .store
                .get_device(me)
                .await
                .map_err(store_error)?
                .into_iter()
                .collect()),
            Caller::Anonymous => Err(ApiError::Forbidden("not authenticated".to_owned()).into()),
        }
    }

    async fn device_revoke(&self, id: DeviceId) -> RpcResult<()> {
        match self.caller {
            Caller::Local => {}
            Caller::Device(me) if me == id => {}
            Caller::Device(_) | Caller::Anonymous => {
                return Err(
                    ApiError::Forbidden("a device may revoke only itself".to_owned()).into(),
                );
            }
        }
        if !self.store.delete_device(id).await.map_err(store_error)? {
            return Err(ApiError::NotFound("device".to_owned()).into());
        }
        tracing::info!(device = %id, "revoked a device");
        // The row is gone, so no new connection can authenticate; this closes the open ones.
        let _ = self.revoked.send(id);
        Ok(())
    }

    async fn system_shutdown(&self) -> RpcResult<()> {
        self.local_only("shut the daemon down")?;
        tracing::info!("shutdown requested over the API");
        self.shutdown_requested.notify_one();
        Ok(())
    }

    async fn plan_create(&self, plan: NewPlan) -> RpcResult<Plan> {
        if plan.title.trim().is_empty() {
            return Err(ApiError::Invalid("a plan needs a title".to_owned()).into());
        }
        self.store.create_plan(plan).await.map_err(store_error)
    }

    async fn plan_create_many(&self, plans: Vec<PlanDraft>) -> RpcResult<Vec<Plan>> {
        if plans.iter().any(|draft| draft.plan.title.trim().is_empty()) {
            return invalid("a plan needs a title");
        }
        self.store.create_plans(plans).await.map_err(store_error)
    }

    async fn plan_get(&self, id: PlanId) -> RpcResult<Option<Plan>> {
        self.store.get_plan(id).await.map_err(store_error)
    }

    async fn plan_tags(&self, id: PlanId) -> RpcResult<Vec<PlanTag>> {
        self.store.plan_tags(id).await.map_err(store_error)
    }

    async fn plan_list(&self) -> RpcResult<Vec<Plan>> {
        self.store.list_plans().await.map_err(store_error)
    }

    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
    ) -> RpcResult<PlanPage> {
        let after = after.map(|cursor| cursor.decode::<PlanId>()).transpose()?;
        let rows = self
            .store
            .page_plans(after, plan_page_limit(limit), statuses.as_deref())
            .await
            .map_err(store_error)?;
        Ok(PlanPage {
            page: Page {
                items: rows.items,
                next: rows.next.map(|(at, id)| Cursor::new(at, id)),
            },
            counts: rows.counts,
        })
    }

    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> RpcResult<Plan> {
        if patch.title.as_deref().is_some_and(blank) {
            return invalid("a plan needs a title");
        }
        if patch.author.as_deref().is_some_and(blank)
            || patch.category.as_deref().is_some_and(blank)
        {
            return invalid("a plan needs an author and a category");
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

    async fn task_create_many(&self, tasks: Vec<TaskDraft>) -> RpcResult<Vec<Task>> {
        for draft in &tasks {
            if draft.task.title.trim().is_empty() {
                return invalid("a task needs a title");
            }
            check_wave(draft.task.wave)?;
        }
        self.store.create_tasks(tasks).await.map_err(store_error)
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
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun> {
        if model.as_deref().is_some_and(blank) || branch.as_deref().is_some_and(blank) {
            return invalid("a run's model and branch cannot be blank");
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

    async fn activity_by_date(
        &self,
        date: Option<String>,
        days_back: Option<i64>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity> {
        let (start, end) = activity_window(date.as_deref(), days_back, UnixMillis::now())
            .map_err(ApiError::Invalid)?;
        self.store
            .activity_between(start, end, limit, offset)
            .await
            .map_err(store_error)
    }

    async fn activity_by_range(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity> {
        if end < start {
            return invalid("end must not be before start");
        }
        self.store
            .activity_between(start, end, limit, offset)
            .await
            .map_err(store_error)
    }

    async fn activity_last(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
    ) -> RpcResult<Option<LastActivity>> {
        self.store
            .last_activity(plan_id, task_id)
            .await
            .map_err(store_error)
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
