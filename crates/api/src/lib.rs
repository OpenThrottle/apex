//! The typed JSON-RPC 2.0 contract (jsonrpsee method traits) shared by the daemon and every client.
//!
//! [`OtApiServer`] is implemented by `ot-service`; [`OtApiClient`] is implemented for every
//! jsonrpsee client, so `ot-client` gets the typed methods for free (ADR-14).

mod error;
mod event;
mod page;
mod pairing;
mod phone;
mod system;

use jsonrpsee::core::SubscriptionResult;
use jsonrpsee::proc_macros::rpc;
use jsonrpsee::types::ErrorObjectOwned;
pub use ot_domain as domain;
use ot_domain::{
    Activity, ArtifactKind, Checkout, Device, DeviceId, JobId, LastActivity, MessageKind,
    MessageStatus, NewCheckout, NewNote, NewPlan, NewRepository, NewTask, Note, NoteId, NotePatch,
    OutputChunk, Plan, PlanDraft, PlanId, PlanMessage, PlanPatch, PlanRun, PlanTag, Repository,
    RepositoryId, ResolvedCheckout, RunId, RunSkill, RunStatus, SearchResults, SearchSource,
    SessionId, Task, TaskDraft, TaskId, TaskPatch, UnixMillis, WorkArtifact, WorkSession,
    WorkStatus,
};

pub use error::{ApiError, codes};
pub use event::TaskStatusChanged;
pub use page::{Cursor, PLAN_PAGE_DEFAULT, PLAN_PAGE_MAX, Page, PlanPage, plan_page_limit};
pub use pairing::{
    PAIR_PATH, PairedDevice, PairingInvite, PairingPayload, PayloadError, fingerprint_of,
    normalize_fingerprint, to_hex,
};
pub use phone::{DEFAULT_PHONE_BIND, PhoneAccess, PhoneAccessUpdate, check_advertise, parse_bind};
pub use system::{DaemonInfo, ModelCacheInfo, PairedDevices};

/// The result every method returns over the wire.
pub type RpcResult<T> = Result<T, ErrorObjectOwned>;

/// The daemon's API. Method names are `<area>.<verb>`.
#[rpc(server, client)]
pub trait OtApi {
    /// A cheap round trip, for health checks and latency baselines.
    #[method(name = "system.ping")]
    async fn ping(&self) -> RpcResult<String>;

    /// What `ot doctor` reports from inside the daemon: version, pid, uptime, schema version,
    /// model cache and log location (ADR-21).
    #[method(name = "system.info")]
    async fn system_info(&self) -> RpcResult<DaemonInfo>;

    /// Start pairing a phone (ADR-10): returns the payload to show as a QR code, which carries a
    /// one-time secret that works once and for a few minutes. Local clients only: a paired phone
    /// cannot pair more phones.
    #[method(name = "pairing.begin")]
    async fn pairing_begin(&self) -> RpcResult<PairingInvite>;

    /// Exchange a pairing secret for a per-device token. The only call a connection that has not
    /// authenticated may make, and only on the daemon's pairing path. The token is returned once.
    #[method(name = "pairing.complete", param_kind = map)]
    async fn pairing_complete(&self, secret: String, name: String) -> RpcResult<PairedDevice>;

    /// Whether the daemon serves phones, and where: the saved setting plus what is listening now.
    #[method(name = "phoneAccess.get")]
    async fn phone_access_get(&self) -> RpcResult<PhoneAccess>;

    /// Turn phone access on or off, or change its addresses, without restarting the daemon: only
    /// the TCP listener starts or stops (turning it off closes every open phone connection). The
    /// setting is saved in the data folder, so it survives a restart. Local clients only, and not
    /// while `--tcp` / `OTD_TCP` decided this run (see [`PhoneAccess::fixed_by`]).
    #[method(name = "phoneAccess.set", param_kind = map)]
    async fn phone_access_set(&self, update: PhoneAccessUpdate) -> RpcResult<PhoneAccess>;

    /// Paired devices, oldest first. A phone sees only itself.
    #[method(name = "device.list")]
    async fn device_list(&self) -> RpcResult<Vec<Device>>;

    /// Revoke a device: its token stops working at once, and its open connections are closed. A
    /// phone may revoke only itself; a local client may revoke any.
    #[method(name = "device.revoke", param_kind = map)]
    async fn device_revoke(&self, id: DeviceId) -> RpcResult<()>;

    /// Ask the daemon to shut down gracefully: it answers, then stops listening, lets the job
    /// worker finish the job in hand and exits 0. `ot daemon stop` uses it.
    #[method(name = "system.shutdown")]
    async fn system_shutdown(&self) -> RpcResult<()>;

    /// Create a plan. Its `tags` (kebab-case slugs) are attached in the same transaction; an
    /// invalid one fails the create.
    #[method(name = "plan.create", param_kind = map)]
    async fn plan_create(&self, plan: NewPlan) -> RpcResult<Plan>;

    /// Create plans in one transaction: if any item fails, none is created. Returns them in
    /// order. Each item carries the starting `status` and `summary` a plain create cannot, and
    /// its plan's `tags` are attached with it.
    #[method(name = "plan.createMany", param_kind = map)]
    async fn plan_create_many(&self, plans: Vec<PlanDraft>) -> RpcResult<Vec<Plan>>;

    #[method(name = "plan.get", param_kind = map)]
    async fn plan_get(&self, id: PlanId) -> RpcResult<Option<Plan>>;

    /// A plan's tags (`tag`, `dimension`, `source`); empty for an untagged or unknown plan.
    #[method(name = "plan.tags", param_kind = map)]
    async fn plan_tags(&self, id: PlanId) -> RpcResult<Vec<PlanTag>>;

    /// Every plan, newest first.
    #[method(name = "plan.list")]
    async fn plan_list(&self) -> RpcResult<Vec<Plan>>;

    /// One page of plans, newest first (as `plan.list`), each with its tasks' `(id, status)` in run
    /// order, plus how many plans the whole table holds in each status. Pass a page's `next` as
    /// `after` for the page after it; a plan created meanwhile sorts before the first page, so the
    /// walk neither repeats nor skips a row. `limit` defaults to [`PLAN_PAGE_DEFAULT`] and is
    /// clamped to `1..=`[`PLAN_PAGE_MAX`]; `statuses`, when given, keeps only plans in one of them.
    /// A cursor no page produced is invalid.
    #[method(name = "plan.page", param_kind = map)]
    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
    ) -> RpcResult<PlanPage>;

    #[method(name = "plan.update", param_kind = map)]
    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> RpcResult<Plan>;

    #[method(name = "task.create", param_kind = map)]
    async fn task_create(&self, task: NewTask) -> RpcResult<Task>;

    /// Create tasks in one transaction: if any item fails, none is created. Returns them in
    /// order. A task without a `sortOrder` appends after its plan's last one, in array order.
    #[method(name = "task.createMany", param_kind = map)]
    async fn task_create_many(&self, tasks: Vec<TaskDraft>) -> RpcResult<Vec<Task>>;

    #[method(name = "task.get", param_kind = map)]
    async fn task_get(&self, id: TaskId) -> RpcResult<Option<Task>>;

    /// A plan's tasks in run order: `sort_order`, then creation.
    #[method(name = "task.listByPlan", param_kind = map)]
    async fn task_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Task>>;

    #[method(name = "task.update", param_kind = map)]
    async fn task_update(&self, id: TaskId, patch: TaskPatch) -> RpcResult<Task>;

    /// Delete a plan and, with it, its tasks, runs, sessions, output and messages.
    #[method(name = "plan.delete", param_kind = map)]
    async fn plan_delete(&self, id: PlanId) -> RpcResult<()>;

    /// Delete a task. Its children keep existing, with no parent.
    #[method(name = "task.delete", param_kind = map)]
    async fn task_delete(&self, id: TaskId) -> RpcResult<()>;

    /// Put a plan's tasks in the order given, which must name every task of the plan exactly once.
    /// Rewrites `sort_order` 1000 apart in one transaction and returns the tasks in the new order.
    #[method(name = "task.reorder", param_kind = map)]
    async fn task_reorder(&self, plan_id: PlanId, task_ids: Vec<TaskId>) -> RpcResult<Vec<Task>>;

    /// Queue a run of the plan: a `plan_runs` row plus the job that executes it, in one
    /// transaction. A worker picks the job up. `model` and `branch` are recorded on the run;
    /// `driver` defaults to `stub`, which only moves task statuses. An agent driver (`claude`)
    /// runs the OT Loop: a worktree of the plan's repository (`repositoryId`) on `branch` (default
    /// `ot/<plan slug>-<id prefix>`), one agent turn, validation and commit per task, then one
    /// squashed commit and a draft pull request.
    #[method(name = "run.start", param_kind = map)]
    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun>;

    /// Register an interactive run, one an agent session drives itself. It starts `IN_PROGRESS`
    /// and has no job; the session keeps it alive with `run.heartbeat` and ends it with
    /// `run.settle`. `driver` defaults to `claude`. A `model` or `branch` the session cannot name is
    /// left out and stays unset: null is an honest answer, a guess is not.
    #[method(name = "run.register", param_kind = map)]
    async fn run_register(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun>;

    /// Record the folder the run works in. When the path is inside a registered checkout (see
    /// `checkout.resolve`) the run is also linked to it (`checkoutId`), which makes that checkout
    /// busy until the run settles; the path is kept as given.
    #[method(name = "run.setCheckout", param_kind = map)]
    async fn run_set_checkout(&self, id: RunId, checkout: String) -> RpcResult<PlanRun>;

    /// Stamp the run as alive. A settled run is returned unchanged. The reply carries
    /// `cancelRequestedAt`, which is how an interactive run learns it should stop.
    #[method(name = "run.heartbeat", param_kind = map)]
    async fn run_heartbeat(&self, id: RunId) -> RpcResult<PlanRun>;

    /// Ask the run to stop. Durable: the executor sees it at its next boundary. A settled run is
    /// returned unchanged.
    #[method(name = "run.requestCancel", param_kind = map)]
    async fn run_request_cancel(&self, id: RunId) -> RpcResult<PlanRun>;

    /// End the run as `COMPLETED`, `FAILED`, `CANCELLED` or `STALE`, optionally recording the
    /// commit and pull request it produced and why. Settling a run that is already settled changes
    /// nothing and returns it as it is.
    #[method(name = "run.settle", param_kind = map)]
    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<String>,
        pr_number: Option<i64>,
        reason: Option<String>,
    ) -> RpcResult<PlanRun>;

    /// Report an agent hook event (`session-start`, `stop`, ...) from inside a run: `ot hook
    /// <event>` calls this with the run id the runner put in the agent's environment and the
    /// hook's JSON payload. The event becomes a plan output line, tagged with the task the run is
    /// working on (the plan's open work session), and that chunk is returned.
    #[method(name = "run.hookEvent", param_kind = map)]
    async fn run_hook_event(
        &self,
        run_id: RunId,
        event: String,
        payload: Option<serde_json::Value>,
    ) -> RpcResult<OutputChunk>;

    /// Record the skills a run injects and where they came from (`source`, free text). A skill
    /// recorded twice keeps one row with the latest source. Returns all of the run's skills.
    #[method(name = "run.recordSkills", param_kind = map)]
    async fn run_record_skills(
        &self,
        run_id: RunId,
        slugs: Vec<String>,
        source: String,
    ) -> RpcResult<Vec<RunSkill>>;

    /// The skills a run injects, by slug.
    #[method(name = "run.skills", param_kind = map)]
    async fn run_skills(&self, run_id: RunId) -> RpcResult<Vec<RunSkill>>;

    /// A plan's runs, newest first.
    #[method(name = "run.list", param_kind = map)]
    async fn run_list(&self, plan_id: PlanId) -> RpcResult<Vec<PlanRun>>;

    #[method(name = "run.get", param_kind = map)]
    async fn run_get(&self, id: RunId) -> RpcResult<Option<PlanRun>>;

    /// Begin work on a task: ends the plan's open session, if any, and opens a new one.
    #[method(name = "session.beginTask", param_kind = map)]
    async fn session_begin_task(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<String>,
    ) -> RpcResult<WorkSession>;

    /// End a session. Ending one that already ended changes nothing.
    #[method(name = "session.end", param_kind = map)]
    async fn session_end(&self, id: SessionId) -> RpcResult<WorkSession>;

    /// A plan's sessions, oldest first.
    #[method(name = "session.list", param_kind = map)]
    async fn session_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkSession>>;

    /// Append a chunk of output to the plan, optionally for one task and iteration.
    #[method(name = "output.append", param_kind = map)]
    async fn output_append(
        &self,
        plan_id: PlanId,
        content: String,
        task_id: Option<TaskId>,
        iteration: Option<i64>,
    ) -> RpcResult<OutputChunk>;

    /// Chunks with an id above `after` (default: from the start), oldest first, optionally for one
    /// task. At most `limit` (default 1000, at most 5000); pass the last id seen as `after` for
    /// the next page.
    #[method(name = "output.list", param_kind = map)]
    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        task_id: Option<TaskId>,
        limit: Option<i64>,
    ) -> RpcResult<Vec<OutputChunk>>;

    /// Delete one chunk (`chunk_id`), a task's chunks (`task_id`), or, with neither, all of the
    /// plan's. Both together delete the chunk only if it is that task's. Returns how many went.
    #[method(name = "output.delete", param_kind = map)]
    async fn output_delete(
        &self,
        plan_id: PlanId,
        chunk_id: Option<i64>,
        task_id: Option<TaskId>,
    ) -> RpcResult<u64>;

    /// Leave a message for the plan; the next `message.claim` delivers it.
    #[method(name = "message.post", param_kind = map)]
    async fn message_post(
        &self,
        plan_id: PlanId,
        kind: MessageKind,
        body: String,
    ) -> RpcResult<PlanMessage>;

    /// The plan's messages, oldest first: all, or only those with `status`. Delivers nothing.
    #[method(name = "message.list", param_kind = map)]
    async fn message_list(
        &self,
        plan_id: PlanId,
        status: Option<MessageStatus>,
    ) -> RpcResult<Vec<PlanMessage>>;

    /// Deliver every pending message of the plan to `run_id` / `task_id`: marks them delivered and
    /// returns them, steers before queues, oldest first. Each message is delivered exactly once,
    /// however many claims race.
    #[method(name = "message.claim", param_kind = map)]
    async fn message_claim(
        &self,
        plan_id: PlanId,
        run_id: Option<RunId>,
        task_id: Option<TaskId>,
    ) -> RpcResult<Vec<PlanMessage>>;

    #[method(name = "note.create", param_kind = map)]
    async fn note_create(&self, note: NewNote) -> RpcResult<Note>;

    #[method(name = "note.get", param_kind = map)]
    async fn note_get(&self, id: NoteId) -> RpcResult<Option<Note>>;

    /// Notes, newest first; with `tag`, only those carrying it.
    #[method(name = "note.list", param_kind = map)]
    async fn note_list(&self, tag: Option<String>) -> RpcResult<Vec<Note>>;

    /// Update a note. `tags`, when given, replaces the whole set.
    #[method(name = "note.update", param_kind = map)]
    async fn note_update(&self, id: NoteId, patch: NotePatch) -> RpcResult<Note>;

    #[method(name = "note.delete", param_kind = map)]
    async fn note_delete(&self, id: NoteId) -> RpcResult<()>;

    /// Register a repository. The remote URL is normalized (ssh, scp and http forms all become
    /// the https form), and one remote is one repository: registering it again returns the
    /// existing repository.
    #[method(name = "repository.register", param_kind = map)]
    async fn repository_register(&self, repository: NewRepository) -> RpcResult<Repository>;

    #[method(name = "repository.get", param_kind = map)]
    async fn repository_get(&self, id: RepositoryId) -> RpcResult<Option<Repository>>;

    /// Every repository by name.
    #[method(name = "repository.list")]
    async fn repository_list(&self) -> RpcResult<Vec<Repository>>;

    /// Register a folder as a checkout (`primary` or `worktree`) of a repository. Registering a
    /// path again updates it; a path that belongs to another repository is refused. `busy` on the
    /// result is derived: an unsettled plan run works in the checkout.
    #[method(name = "checkout.register", param_kind = map)]
    async fn checkout_register(&self, checkout: NewCheckout) -> RpcResult<Checkout>;

    /// Checkouts by path, optionally only one repository's.
    #[method(name = "checkout.list", param_kind = map)]
    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> RpcResult<Vec<Checkout>>;

    /// The registered checkout whose path is `path` or contains it (the longest match wins, so a
    /// worktree nested in its primary resolves to the worktree), with its repository; null when
    /// none does.
    #[method(name = "checkout.resolve", param_kind = map)]
    async fn checkout_resolve(&self, path: String) -> RpcResult<Option<ResolvedCheckout>>;

    /// Remove a checkout from the registry (the folder is untouched) and return it. Refused for a
    /// primary checkout, and, with `SKIPPED_ACTIVE_RUN` in the message, while a run that has not
    /// settled works in it.
    #[method(name = "checkout.deregister", param_kind = map)]
    async fn checkout_deregister(&self, path: String) -> RpcResult<Checkout>;

    /// Record what shipped on the work ledger: a `git_commit` (`sha`, the full 40 or 64 hex
    /// digits) or a `pull_request` (`pr_number`) in a repository, attached to a plan and
    /// optionally one of its tasks. Idempotent on (kind, repository, sha or number): recording
    /// the same artifact again adds nothing. The manual fallback for what a run's settle and the
    /// footer harvest record on their own.
    #[method(name = "ledger.recordArtifact", param_kind = map)]
    async fn ledger_record_artifact(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        kind: ArtifactKind,
        repository_id: RepositoryId,
        sha: Option<String>,
        pr_number: Option<i64>,
    ) -> RpcResult<WorkArtifact>;

    /// A plan's artifacts, oldest first; an artifact with several subjects appears once for each.
    #[method(name = "ledger.list", param_kind = map)]
    async fn ledger_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkArtifact>>;

    /// A task's artifacts, oldest first.
    #[method(name = "ledger.listForTask", param_kind = map)]
    async fn ledger_list_for_task(&self, task_id: TaskId) -> RpcResult<Vec<WorkArtifact>>;

    /// Queue the footer harvest for a repository: it reads the commits that landed on the default
    /// branch of the primary checkout since the last harvest and records a `git_commit` artifact
    /// for each `Plan-Id:` / `Task-Id:` footer naming a plan or task that exists. Returns the job
    /// that does it. The daemon queues one for every repository at start.
    #[method(name = "ledger.harvest", param_kind = map)]
    async fn ledger_harvest(&self, repository_id: RepositoryId) -> RpcResult<JobId>;

    /// Search plans, tasks and notes: vector and full-text rankings fused per entity (reciprocal
    /// rank fusion, k = 60), the full-text half ANDing the query's words after dropping stopwords.
    /// `sources` limits the kinds searched (default all); `limit` defaults to 10 (at most 100).
    /// When the embedding model is not available the search is full-text only: `mode` is
    /// `lexical` and `reason` says why; that is never an error. Changes are searchable a moment
    /// after they are written, once the indexing job has run.
    #[method(name = "search.query", param_kind = map)]
    async fn search_query(
        &self,
        query: String,
        limit: Option<u32>,
        sources: Option<Vec<SearchSource>>,
    ) -> RpcResult<SearchResults>;

    /// What happened across plans in a window of time: commits the work ledger recorded, plan
    /// output, tasks and plans created or changed (completing counts), work sessions and plan
    /// runs, newest first. Give exactly one of `date` (`YYYY-MM-DD`, that UTC day) or `days_back`
    /// (1 to 365, clamped: the last N days up to now). `limit` (default and most 500) and
    /// `offset` page the rows of all kinds together.
    #[method(name = "activity.byDate", param_kind = map)]
    async fn activity_by_date(
        &self,
        date: Option<String>,
        days_back: Option<i64>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity>;

    /// The same as `activity.byDate` over the half-open window `[start, end)`.
    #[method(name = "activity.byRange", param_kind = map)]
    async fn activity_by_range(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity>;

    /// The single most recent commit, plan output chunk or task update of a plan, or, with
    /// `task_id`, of that task of the plan; null when there is none.
    #[method(name = "activity.last", param_kind = map)]
    async fn activity_last(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
    ) -> RpcResult<Option<LastActivity>>;

    /// Task status changes, optionally only for one plan.
    ///
    /// With `since` (the `event_id` of the last event the client saw) every later change is
    /// replayed first, in order, then the stream goes live with nothing repeated or skipped.
    /// Without it the stream starts from now.
    #[subscription(
        name = "task.subscribeStatus" => "task.statusChanged",
        unsubscribe = "task.unsubscribeStatus",
        item = TaskStatusChanged,
        param_kind = map
    )]
    async fn task_subscribe_status(
        &self,
        plan_id: Option<PlanId>,
        since: Option<i64>,
    ) -> SubscriptionResult;
}
