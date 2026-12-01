//! The few daemon calls the screen models use, as a trait, so every model and the driver are
//! tested against a fake (see [`crate::memory::MemoryDaemon`]) and run against the real client.

use std::future::Future;
use std::sync::Arc;

use ot_client::domain::{
    Device, DeviceId, OutputChunk, Plan, PlanId, PlanRun, RunId, SearchResults, Task, TaskId,
    WorkStatus,
};
use ot_client::{
    Cursor, OtApiClient, PairingInvite, PhoneAccess, PhoneAccessUpdate, PlanPage,
    TaskStatusChanged, codes,
};
use tokio::sync::mpsc;

/// How many output chunks one `output.list` page asks for. A full page means there is more.
pub const OUTPUT_PAGE: i64 = 1000;

/// Why a call failed, as far as a screen cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// The daemon could not be reached or the connection broke: go offline and reconnect.
    Unreachable,
    NotFound,
    /// The daemon knows who is asking and says they may not.
    Forbidden,
    /// The event cursor is older than the daemon keeps: reload everything.
    CursorTooOld,
    Other,
}

/// A failed call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientFailure {
    pub kind: FailureKind,
    pub message: String,
}

impl ClientFailure {
    #[must_use]
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(FailureKind::Unreachable, message)
    }

    #[must_use]
    pub fn is_unreachable(&self) -> bool {
        self.kind == FailureKind::Unreachable
    }

    /// The message a screen should show, or `None` for an unreachable daemon: the app-level
    /// connection state already says so.
    pub(crate) fn display(&self) -> Option<String> {
        (!self.is_unreachable()).then(|| self.message.clone())
    }
}

impl std::fmt::Display for ClientFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientFailure {}

pub type Fallible<T> = Result<T, ClientFailure>;

/// Task status changes, as they arrive. The channel closing means the stream ended (the
/// connection broke, or the daemon went away).
pub type StatusStream = mpsc::UnboundedReceiver<TaskStatusChanged>;

/// The daemon calls the screen models use.
pub trait AppClient: Send + Sync + 'static {
    fn ping(&self) -> impl Future<Output = Fallible<()>> + Send;
    /// One page of plans with their tasks' statuses and the per-status counts (`plan.page`).
    fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
    ) -> impl Future<Output = Fallible<PlanPage>> + Send;
    fn plan_get(&self, id: PlanId) -> impl Future<Output = Fallible<Option<Plan>>> + Send;
    fn task_list_by_plan(
        &self,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<Vec<Task>>> + Send;
    fn run_list(&self, plan_id: PlanId) -> impl Future<Output = Fallible<Vec<PlanRun>>> + Send;
    fn run_get(&self, id: RunId) -> impl Future<Output = Fallible<Option<PlanRun>>> + Send;
    fn run_start(&self, plan_id: PlanId) -> impl Future<Output = Fallible<PlanRun>> + Send;
    fn run_request_cancel(&self, id: RunId) -> impl Future<Output = Fallible<PlanRun>> + Send;
    /// Output chunks of the plan with an id above `after`, oldest first, at most `limit`.
    fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> impl Future<Output = Fallible<Vec<OutputChunk>>> + Send;
    fn search_query(&self, query: String) -> impl Future<Output = Fallible<SearchResults>> + Send;
    /// Paired phones, oldest first (a phone sees only itself).
    fn device_list(&self) -> impl Future<Output = Fallible<Vec<Device>>> + Send;
    /// A one-time pairing code for a new phone. Only a local client may ask.
    fn pairing_begin(&self) -> impl Future<Output = Fallible<PairingInvite>> + Send;
    fn device_revoke(&self, id: DeviceId) -> impl Future<Output = Fallible<()>> + Send;
    /// Whether the daemon serves phones, and where.
    fn phone_access(&self) -> impl Future<Output = Fallible<PhoneAccess>> + Send;
    /// Turn phone access on or off or re-point it. Only a local client may.
    fn set_phone_access(
        &self,
        update: PhoneAccessUpdate,
    ) -> impl Future<Output = Fallible<PhoneAccess>> + Send;
    /// Status changes of every plan, replayed from `since` (an event id) when given.
    fn subscribe_status(
        &self,
        since: Option<i64>,
    ) -> impl Future<Output = Fallible<StatusStream>> + Send;
}

/// Makes (and re-makes) the connection to a daemon.
pub trait Connector: Send + Sync + 'static {
    type Client: AppClient;
    fn connect(&self) -> impl Future<Output = Fallible<Arc<Self::Client>>> + Send;
}

fn failure(err: ot_client::ClientError) -> ClientFailure {
    failure_of(&err)
}

/// What a failed call means to a screen.
pub(crate) fn failure_of(err: &ot_client::ClientError) -> ClientFailure {
    use ot_client::ClientError;
    match err {
        ClientError::Call(call) => {
            let message = call.message().to_owned();
            let kind = match call.code() {
                codes::NOT_FOUND => FailureKind::NotFound,
                codes::FORBIDDEN => FailureKind::Forbidden,
                codes::INVALID if message.contains("cursor") => FailureKind::CursorTooOld,
                _ => FailureKind::Other,
            };
            ClientFailure::new(kind, message)
        }
        ClientError::ParseError(err) => ClientFailure::new(FailureKind::Other, err.to_string()),
        other => ClientFailure::unreachable(other.to_string()),
    }
}

impl AppClient for ot_client::Client {
    async fn ping(&self) -> Fallible<()> {
        OtApiClient::ping(self).await.map(|_| ()).map_err(failure)
    }

    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
    ) -> Fallible<PlanPage> {
        OtApiClient::plan_page(self, after, limit, statuses)
            .await
            .map_err(failure)
    }

    async fn plan_get(&self, id: PlanId) -> Fallible<Option<Plan>> {
        OtApiClient::plan_get(self, id).await.map_err(failure)
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> Fallible<Vec<Task>> {
        OtApiClient::task_list_by_plan(self, plan_id)
            .await
            .map_err(failure)
    }

    async fn run_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanRun>> {
        OtApiClient::run_list(self, plan_id).await.map_err(failure)
    }

    async fn run_get(&self, id: RunId) -> Fallible<Option<PlanRun>> {
        OtApiClient::run_get(self, id).await.map_err(failure)
    }

    async fn run_start(&self, plan_id: PlanId) -> Fallible<PlanRun> {
        OtApiClient::run_start(self, plan_id, None, None, None)
            .await
            .map_err(failure)
    }

    async fn run_request_cancel(&self, id: RunId) -> Fallible<PlanRun> {
        OtApiClient::run_request_cancel(self, id)
            .await
            .map_err(failure)
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        OtApiClient::output_list(self, plan_id, after, None::<TaskId>, Some(limit))
            .await
            .map_err(failure)
    }

    async fn search_query(&self, query: String) -> Fallible<SearchResults> {
        OtApiClient::search_query(self, query, None, None)
            .await
            .map_err(failure)
    }

    async fn device_list(&self) -> Fallible<Vec<Device>> {
        OtApiClient::device_list(self).await.map_err(failure)
    }

    async fn pairing_begin(&self) -> Fallible<PairingInvite> {
        OtApiClient::pairing_begin(self).await.map_err(failure)
    }

    async fn device_revoke(&self, id: DeviceId) -> Fallible<()> {
        OtApiClient::device_revoke(self, id).await.map_err(failure)
    }

    async fn phone_access(&self) -> Fallible<PhoneAccess> {
        OtApiClient::phone_access_get(self).await.map_err(failure)
    }

    async fn set_phone_access(&self, update: PhoneAccessUpdate) -> Fallible<PhoneAccess> {
        OtApiClient::phone_access_set(self, update)
            .await
            .map_err(failure)
    }

    async fn subscribe_status(&self, since: Option<i64>) -> Fallible<StatusStream> {
        let mut changes = OtApiClient::task_subscribe_status(self, None::<PlanId>, since)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(change)) = changes.next().await {
                if tx.send(change).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}

/// Connects to `otd` over its Unix socket.
#[derive(Clone, Debug)]
pub struct UnixConnector {
    pub socket: std::path::PathBuf,
}

impl Connector for UnixConnector {
    type Client = ot_client::Client;

    async fn connect(&self) -> Fallible<Arc<ot_client::Client>> {
        ot_client::connect_unix(&self.socket)
            .await
            .map(Arc::new)
            .map_err(|err| ClientFailure::unreachable(err.to_string()))
    }
}

/// Connects to `otd` over TCP+TLS as a paired phone (ADR-10, ADR-15): pinned to the daemon's
/// certificate, authenticated with the device token. It tries each address in turn, so a phone
/// paired on the home network can also reach the daemon over Tailscale.
#[derive(Clone)]
pub struct RemoteConnector {
    pub addresses: Vec<String>,
    pub fingerprint: String,
    pub token: String,
}

impl std::fmt::Debug for RemoteConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteConnector")
            .field("addresses", &self.addresses)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Said when the daemon refuses the token: the phone was unpaired (or the daemon was reset).
pub const UNPAIRED_REASON: &str =
    "This phone is no longer paired with the daemon. Pair it again from the desktop app.";

impl Connector for RemoteConnector {
    type Client = ot_client::Client;

    async fn connect(&self) -> Fallible<Arc<ot_client::Client>> {
        let mut last = ClientFailure::unreachable("no daemon address is known");
        for address in &self.addresses {
            match ot_client::connect_tcp(address, &self.fingerprint, &self.token).await {
                Ok(client) => return Ok(Arc::new(client)),
                // A refused token will be refused at every address: say so rather than keep trying.
                Err(err) if err.is_unauthorized() => {
                    return Err(ClientFailure::unreachable(UNPAIRED_REASON));
                }
                Err(err) => last = ClientFailure::unreachable(err.to_string()),
            }
        }
        Err(last)
    }
}
