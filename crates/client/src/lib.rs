//! Typed client for the daemon's API over a Unix socket or TCP+TLS.
//!
//! [`connect_unix`] and [`connect_tcp`] return a jsonrpsee [`Client`], which implements
//! [`OtApiClient`]: every API method, typed, including the subscriptions.
//!
//! TCP is for phones (ADR-10, ADR-15): the daemon's certificate is self-signed, so nothing is
//! checked against a certificate authority. The client is told the certificate's SHA-256
//! fingerprint (it comes in the pairing QR code) and accepts that certificate and no other,
//! while still verifying the handshake signature, so a server must hold the matching private
//! key. [`connect_pairing`] makes the one unauthenticated exchange; [`connect_tcp`] then
//! authenticates every connection with the device token it returned.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jsonrpsee::async_client::ClientBuilder;
use jsonrpsee::client_transport::ws::{Url, WsHandshakeError, WsTransportClientBuilder};
use jsonrpsee::core::middleware::RpcServiceBuilder;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::{TcpStream, UnixStream};
use tokio_rustls::TlsConnector;

pub mod access;
mod endpoints;
pub mod identity;
pub mod machines;
mod picture;
pub mod relay;
pub mod route;
#[cfg(test)]
mod tailnet_tests;
mod trace;
mod tunnel;
mod wait;

pub use endpoints::{fresh_addresses, store_addresses};
pub use jsonrpsee::async_client::Client;
pub use jsonrpsee::core::ClientError;
pub use jsonrpsee::core::client::Subscription;
pub use ot_api::TriagePrepared;
pub use ot_api::version;
pub use ot_api::well_known_dirs;
pub use ot_api::{
    AGENT_PATH, AGENT_TOKEN_ENV, AUTOMATION_OVERTAKEN_RUNS, AUTOMATION_RECENT_RUNS, AccessOutcome,
    AccessRequest, AccessTicket, AgentPullRequestWrite, AgentSessionChange, AgentWork,
    AllowedCommandGrant, AttachmentData, AutomationField, AutomationGrantOffer,
    AutomationGrantScope, AutomationListChanged, AutomationListItem, AutomationPreview,
    AutomationRunStarted, AutomationWorktree, AutomationWorktreeSize, AutomationWorktreeState,
    AutomationWorktreeSummary, BROWSER_GRANT_ENV, Base64Bytes, BrowserAgentOwner,
    BrowserAgentPresence, BrowserAgentTab, BrowserAgentTabReport, BrowserAgentTabs,
    BrowserCaptured, BrowserColorScheme, BrowserFound, BrowserImportSite, BrowserImportSites,
    BrowserImportSource, BrowserImported, BrowserInput, BrowserInstall, BrowserKeyKind,
    BrowserLocation, BrowserMouseButton, BrowserMouseKind, BrowserOpened, BrowserPickAction,
    BrowserPickHover, BrowserPicked, BrowserPickedElement, BrowserProfile, BrowserRecording,
    BrowserRecordingStarted, BrowserStatus, BrowserTab, BrowserTabLive, BrowserTabStream,
    BrowserTabs, BrowserViewport, CHAT_FILE_TEXT_MAX, CHAT_PAGE_DEFAULT, CHAT_PAGE_MAX,
    CHAT_TURNS_DEFAULT, CHAT_TURNS_MAX, CHECKOUT_FILES_MAX, CHILD_STARTED_EVENT,
    CLEANUP_LOG_DEFAULT, CLEANUP_LOG_MAX, CatalogSkill, ChainDetail, ChainItem, ChainPlan,
    ChainSettingsPatch, ChainTreeRow, Change, ChangesBase, ChatAppCall, ChatAppResolution,
    ChatAppResource, ChatChanges, ChatCommit, ChatCommits, ChatFileChunk, ChatFileContent,
    ChatFileEntry, ChatFileList, ChatFileWritten, ChatSent, ChatSession, ChatStreamEvent,
    ChatTurnEvents, ChatTurnsPage, CheckoutFiles, CheckoutProblem, ChildStarted, CleanupAction,
    CleanupPolicy, CommandAsk, CommandAskState, CommandStepCall, CommandStepEnd, CommandStepStart,
    CommitsScope, CommittedChange, ComposerDraft, ComposerDraftEntry, ComposerDraftItem,
    ComposerDraftTarget, ComposerStash, ComposerStashContent, Conflict, ContextImage,
    ContextItemSummary, ContextSourceSummary, Cursor, DEFAULT_PHONE_BIND, DaemonInfo,
    DelegateTarget, DelegatedItem, DelegatedWork, DiffHunk, DiffLine, DiffLineKind, DirectoryEntry,
    DirectoryListing, DiscoveredSkill, DraftContext, DraftMarkup, DraftMarkupEntry, EditFromResult,
    Endpoint, EndpointKind, Endpoints, EntityChanged, FEED_PAGE_DEFAULT, FEED_PAGE_MAX, FeedEvent,
    FeedItem, FeedKind, FeedPage, FieldError, FileChangeKind, FileDiff, FileKind, FileMatch,
    FileSearchParams, FileSearchResult, ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate,
    ForgeRow, FreedFolder, GitActionError, GitActionStep, HostCpu, HostDisk, HostMemory,
    HostNotice, HostNoticeKind, HostNoticeRun, HostRun, HostStats, ITEM_RESOLVE_MAX, IdMatch,
    InputKind, IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuedAgentClient,
    IssuesStatus, ItemLimit, ItemSourceInfo, ItemTestResult, ItemWatchStatus, KeepAwakeSetting,
    KeepAwakeSettingUpdate, KeptWorktree, LocalEndpointConfig, LocalEndpointKey, LocalEndpointKind,
    LocalEndpointPreset, LocalEndpointState, LocalEndpointUpdate, LocalModelsTest, LoopChildren,
    LoopDelegated, LoopItem, LoopSettingsPatch, LoopStartOutcome, LoopStartResult, LoopStarted,
    LoopsOverview, MAX_COMPOSER_STASHES, MAX_RPC_MESSAGE_BYTES, MAX_RUNNING_SHELLS, Mark,
    MarkColor, MarkShape, McpCatalogEntry, McpCopy, McpDifferingSet, McpDuplicateSet,
    McpDuplicates, McpImportCandidateState, McpImportFileState, McpImportPick, McpImportScan,
    McpImported, McpInstancePatch, McpInstanceRef, McpInstanceState, McpOAuthStarted,
    McpRepositoryOverride, McpRepositoryTransport, McpResolved, McpSecretSaved, MemoryPressure,
    ModelCacheInfo, ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart,
    ModelFetchState, ModelStatus, NewAgentClient, NewBrowserProfile, NewChatSecret, NewMcpInstance,
    NewWorktree, OnePasswordConfig, OnePasswordFailure, OnePasswordMode, OnePasswordStatus,
    OnePasswordToken, OnePasswordTokenSource, OnePasswordUpdate, OtApiClient, PAIR_PATH,
    PLAN_PAGE_DEFAULT, PLAN_PAGE_MAX, Page, PairedDevice, PairedDevices, PairingInvite,
    PairingPayload, PathInfo, PathSource, PathUpdate, PayloadError, Permission, PermissionState,
    PermissionStatus, PhoneAccess, PhoneAccessUpdate, PlanActivity, PlanContext, PlanPage,
    PowerStatus, ProjectAvatar, ProjectOverrides, ProjectSummary, PrunedBranch, PublishedTheme,
    PublishedThemeFile, PublishedThemeImage, PublishedThemes, PullOutcome, PullResult,
    PushConfirmation, RECENT_LOOPS_DEFAULT, RECENT_LOOPS_MAX, RECENT_PROMPTS, RelayAccess,
    RelayUpdate, RemovedAutomationWorktree, RepoActionResult, RepoChanges, RepoDiff,
    RepositoryActivity, RepositoryGrantOffer, RepositoryOverrides, RepositoryPullStatus,
    RepositorySkills, Resolved, ResolvedItem, ResolvedKind, RetentionPreview, RewindConfirm,
    RewindPreview, RewindRepo, RewindResult, RewoundRepo, RunSettled, RunSubjectName, RunTarget,
    RunTargetSource, SKILL_CALLS_DEFAULT, SKILL_CALLS_MAX, SKILL_DEPTH_MAX, SKILL_FILE_MAX_BYTES,
    SKILL_FILES_MAX, SKILL_USAGE_DEFAULT_DAYS, SKILL_USAGE_MAX_DAYS, STATIC_PATH, ScreenshotData,
    SecretAnswer, SecretCheck, SecretCheckProblem, SecretField, SecretReferenceUse, SecretRequest,
    SecretRequestState, SecretTarget, SecretText, SessionActivity, SessionContext, SessionCost,
    SessionSettings, SessionTarget, SessionToolCall, SettingEntry, SettingsOverrides, ShadowKind,
    ShellFailure, ShellShadow, ShipMessages, SkillCatalog, SkillCopy, SkillCopyDifference,
    SkillDifferences, SkillEntry, SkillFileBody, SkillFileComparison, SkillFileContent,
    SkillFileDifference, SkillFileEntry, SkillFolder, SkillFrontmatterField, SkillLineDifference,
    SkillSource, SkillUsageDetail, SkillUsageSummary, SourceControlStatus, StorageReclaimState,
    StorageReclaimed, StorageRetention, StorageSummary, StorageUsage, TASK_BY_CATEGORY_DEFAULT,
    TASK_BY_CATEGORY_MAX, TERMINAL_FOREGROUND_IGNORED, TERMINAL_ID_ENV,
    TERMINAL_READ_MAX_SCROLLBACK, TERMINAL_SEARCH_MAX_MATCHES, TUNNEL_PATH, TURN_GRANT_ENV,
    TailscaleState, TailscaleStatus, TaskChanges, TaskCommit, TaskReview, TaskStatusChanged,
    TerminalEvent, TerminalExit, TerminalForeground, TerminalId, TerminalKind, TerminalOutput,
    TerminalScreenText, TerminalSearchMatch, TerminalSearchResult, TerminalStatus, TerminalSummary,
    TerminalUrlTarget, TextGenConfig, TextGenKey, TextGenMode, TextGenProvider, TextGenState,
    TextGenTest, TextGenUpdate, TextGeneration, ThemeDefault, ThemeImageChunk, ThemeProblem,
    TurnSettings, UpdateState, UpdateStatus, UsageCostByType, UsageDay, UsageDays, UsageLimits,
    UsageSourceDraft, UsageSourceTest, UsageSourceToken, UsageSummary, VcsRow, VcsState,
    WakeSetting, WakeSettingUpdate, WebhookCreated, WebhookInfo, WebhookRelayGap,
    WebhookRelayStatus, WebhookRelayUpdate, WebhookRotated, WebhookSenderUpdate, WebhookTestResult,
    WorktreeCleanupEntry, WorktreeCleanupEvent, WorktreePrepared, WorktreeRemoval,
    WorktreeSettingsState, automation_runs_limit, browser_modifiers, chat_page_limit,
    chat_turns_limit, check_advertise, cleanup_log_limit, codes, domain, feed_page_limit,
    fingerprint_of, http_host_port, id_resolve_limit, item_resolve_ids, normalize_fingerprint,
    parse_bind, plan_page_limit, skill_calls_limit, summarize_automation_worktrees,
};
pub use ot_api::{AutomationStateEntry, AutomationStateOf, SavedValue};
pub use ot_api::{
    COMMAND_LOG_PAGE_DEFAULT, COMMAND_LOG_PAGE_MAX, CommandLogEvent, CommandLogPage,
    CommandRunDetail, CommandRunEvent, CommandStepItem, CommandStepOutput, CommandStepState,
    OpenCommandQuestion,
};
pub use ot_api::{
    ChatContinuation, ContinuationDirection, ContinueResult, ContinueTarget, ReceivedChat,
};
pub use ot_api::{
    ChildProcess, Failure, FailureSource, Failures, LogCursor, LogFollow, LogLevel, LogLine,
    LogPage, LogQuery, ProcessList, ProcessOwner, ResourceHistory, ResourceSample, SlowSpan,
    SpanOutcome, TimeRange, TraceExportError, TraceExportSource, TraceExportState, TraceExportTest,
    TraceReport, TraceSummaryRow,
};
pub use ot_api::{
    DEVICES_GRANT_ENV, HostDevice, HostDeviceAccess, HostDeviceAction, HostDeviceAgentList,
    HostDeviceAgentUse, HostDeviceButton, HostDeviceChange, HostDeviceChoice, HostDeviceControl,
    HostDeviceControls, HostDeviceElement, HostDeviceHelper, HostDeviceHelperState,
    HostDeviceHelperStatus, HostDeviceInput, HostDeviceInspection, HostDeviceKind,
    HostDeviceKindStatus, HostDeviceModifiers, HostDeviceOutcome, HostDevicePermission,
    HostDeviceReply, HostDeviceRequirement, HostDeviceRotation, HostDeviceScreenshot,
    HostDeviceSetting, HostDeviceSize, HostDeviceSource, HostDeviceSourceCheck,
    HostDeviceSourceState, HostDeviceState, HostDeviceStream, HostDeviceTab, HostDeviceTabs,
    HostDeviceTool, HostDeviceToolState, HostDeviceToolVersion, HostDeviceTouch,
    HostDeviceVersions, HostDevicesStatus, host_of_device,
};
pub use ot_api::{Environment, SshStep, SshTest, clean_name};
pub use ot_api::{
    LinkState, LinkedMachine, LocalToken, MachineCredentials, MachineGrant, MachineOffer,
    OfferResult, PendingLink, clean_machine_name, machine_name_from,
};
pub use ot_api::{
    SessionImportProgress, SessionImportRequest, SessionImportRow, SessionImportRowKind,
    SessionImportScan, SessionImportSkip, SessionImportSourceCount, SessionImportState,
};
pub use picture::{Picture, PictureError, fetch_picture};
pub use trace::{Attempt, Cause, Stage, StageFailure, StageRecord, best, check_api};
pub use tunnel::{PreviewTunnel, TunnelEndpoint, open_port_forward, open_preview_tunnel};
pub use wait::{ChatWait, PendingInput, WaitError, pending_input, reply_text, wait_for_chat};

/// How long reaching a daemon over TCP (connect, TLS, WebSocket upgrade) may take before giving
/// up: a phone away from its network should fail fast, not hang.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What the daemon said of a refused call, for a person. A daemon that does not know the call
/// answers "Method not found", which says nothing about what to do.
#[must_use]
pub fn refusal_text(refused: &jsonrpsee::types::ErrorObjectOwned) -> String {
    if refused.code() == codes::METHOD_NOT_FOUND {
        return "The OpenThrottle daemon does not offer this: it is older than this copy of \
                OpenThrottle and needs an update, or this device or agent may not use it."
            .to_owned();
    }
    refused.message().to_owned()
}

/// Why a connection could not be made.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("could not reach the daemon at {0}: {1}")]
    Io(String, #[source] std::io::Error),
    /// The TLS handshake failed: most often the daemon's certificate is not the pinned one.
    #[error("secure connection to {0} failed: {1}")]
    Tls(String, #[source] std::io::Error),
    #[error("{0} is not a valid certificate fingerprint (expected 64 hex digits)")]
    Fingerprint(String),
    #[error("WebSocket handshake with the daemon failed: {0}")]
    Handshake(#[from] WsHandshakeError),
    #[error("timed out reaching the daemon at {0}")]
    Timeout(String),
    /// The daemon answered but will not carry this: the reason it gave.
    #[error("{0}")]
    Refused(String),
}

impl ConnectError {
    /// Whether the daemon refused the device token: it was revoked, or never valid.
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        matches!(
            self,
            Self::Handshake(WsHandshakeError::Rejected {
                status_code: 401 | 403
            })
        )
    }
}

/// Connect over the daemon's local Unix socket.
pub async fn connect_unix(path: &Path) -> Result<Client, ConnectError> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|err| ConnectError::Io(path.display().to_string(), err))?;
    over(stream, "/", None).await
}

/// Connect over the daemon's local Unix socket as an agent's tool server (`ot-mcp`). The daemon
/// then holds what the agent creates for the user's approval and refuses what only the user may do
/// (see [`AGENT_PATH`]).
///
/// `token` is the outside-agent client's token (see [`AGENT_TOKEN_ENV`]): the daemon limits the
/// connection to that client's tier, and refuses it (a 401, see
/// [`ConnectError::is_unauthorized`]) when the token is wrong, revoked or lapsed. Without one the
/// connection is a legacy install's, with the whole agent surface.
pub async fn connect_unix_as_agent(
    path: &Path,
    token: Option<&str>,
) -> Result<Client, ConnectError> {
    let headers = token
        .map(|token| bearer(token, &path.display().to_string()))
        .transpose()?;
    let stream = UnixStream::connect(path)
        .await
        .map_err(|err| ConnectError::Io(path.display().to_string(), err))?;
    over(stream, AGENT_PATH, headers).await
}

/// An `Authorization: Bearer <token>` header map, marked sensitive so it stays out of logs.
fn bearer(token: &str, address: &str) -> Result<http::HeaderMap, ConnectError> {
    let mut headers = http::HeaderMap::new();
    let mut value = http::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| ConnectError::Io(address.to_owned(), std::io::Error::other("bad token")))?;
    value.set_sensitive(true);
    headers.insert(http::header::AUTHORIZATION, value);
    Ok(headers)
}

/// Connect over TCP+TLS to `address` (`host:port`), pinned to the certificate `fingerprint`, as the
/// device that holds `token`.
pub async fn connect_tcp(
    address: &str,
    fingerprint: &str,
    token: &str,
) -> Result<Client, ConnectError> {
    let headers = bearer(token, address)?;
    pinned(address, fingerprint, "/", Some(headers)).await
}

/// Connect over TCP+TLS to the daemon's pairing path, pinned to `fingerprint`. The returned client
/// can call `pairing.complete` and nothing else.
pub async fn connect_pairing(address: &str, fingerprint: &str) -> Result<Client, ConnectError> {
    pinned(address, fingerprint, PAIR_PATH, None).await
}

/// [`connect_pairing`], saying how each stage went.
pub async fn connect_pairing_traced(
    address: &str,
    fingerprint: &str,
) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(address);
    let result = pinned_traced(address, fingerprint, PAIR_PATH, None, &mut attempt).await;
    (result, attempt)
}

/// Connect over TCP to a [`SocketAddr`]; see [`connect_tcp`].
pub async fn connect_socket_addr(
    addr: SocketAddr,
    fingerprint: &str,
    token: &str,
) -> Result<Client, ConnectError> {
    connect_tcp(&addr.to_string(), fingerprint, token).await
}

async fn pinned(
    address: &str,
    fingerprint: &str,
    path: &str,
    headers: Option<http::HeaderMap>,
) -> Result<Client, ConnectError> {
    pinned_traced(
        address,
        fingerprint,
        path,
        headers,
        &mut Attempt::new(address),
    )
    .await
}

/// Connect over TCP+TLS to `address` as the device that holds `token`, and say how each stage
/// went: resolve, connect, TLS and auth (plan 01a2a1cb, R8). The record holds no token.
pub async fn connect_tcp_traced(
    address: &str,
    fingerprint: &str,
    token: &str,
) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(address);
    let result = match bearer(token, address) {
        Ok(headers) => pinned_traced(address, fingerprint, "/", Some(headers), &mut attempt).await,
        Err(err) => {
            attempt.failed(Stage::Auth, Duration::ZERO, Cause::Other, err.to_string());
            Err(err)
        }
    };
    (result, attempt.redacted(token))
}

/// Connect through the relay at `address` (`wss://<relay>/c/<account>`): the relay carries the
/// bytes of a TLS session with the daemon, pinned to `fingerprint` exactly as on any route, and
/// the token is checked by the daemon (plan 01a2a1cb, R2). The relay sees only ciphertext.
pub async fn connect_relay_traced(
    address: &str,
    fingerprint: &str,
    token: &str,
) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(address);
    let result = match bearer(token, address) {
        Ok(headers) => relayed(address, fingerprint, "/", Some(headers), &mut attempt).await,
        Err(err) => {
            attempt.failed(Stage::Auth, Duration::ZERO, Cause::Other, err.to_string());
            Err(err)
        }
    };
    (result, attempt.redacted(token))
}

/// [`connect_relay_traced`] for the pairing exchange.
pub async fn connect_relay_pairing_traced(
    address: &str,
    fingerprint: &str,
) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(address);
    let result = relayed(address, fingerprint, PAIR_PATH, None, &mut attempt).await;
    (result, attempt)
}

async fn relayed(
    address: &str,
    fingerprint: &str,
    path: &str,
    headers: Option<http::HeaderMap>,
    attempt: &mut Attempt,
) -> Result<Client, ConnectError> {
    let (connector, _) = match pinned_connector_with(fingerprint, None) {
        Ok(found) => found,
        Err(err) => {
            attempt.failed(Stage::Tls, Duration::ZERO, Cause::Other, err.to_string());
            return Err(err);
        }
    };
    let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
    // The relay itself: its name, TCP, its own certificate and the WebSocket upgrade.
    let started = Instant::now();
    let socket = match relay::dial(address, CONNECT_TIMEOUT).await {
        Ok(socket) => socket,
        Err(err) => {
            let cause = if err.rejected() {
                Cause::Rejected
            } else {
                match &err {
                    relay::DialError::Io(io) => trace::connect_cause(io),
                    _ => Cause::Unreachable,
                }
            };
            attempt.failed(Stage::Relay, started.elapsed(), cause, err.to_string());
            return Err(ConnectError::Io(
                address.to_owned(),
                std::io::Error::other(err.to_string()),
            ));
        }
    };
    attempt.passed(Stage::Relay, started.elapsed());
    let (io, heard) = relay::into_io_tracked(socket);
    // The same pinned handshake as anywhere: the relay cannot take part in it.
    let name = ServerName::try_from("localhost".to_owned())
        .map_err(|err| ConnectError::Io(address.to_owned(), std::io::Error::other(err)))?;
    let started = Instant::now();
    let tls = match tokio::time::timeout_at(deadline, connector.connect(name, io)).await {
        Err(_) => {
            if heard.load(std::sync::atomic::Ordering::SeqCst) {
                attempt.passed(Stage::RelayPeer, Duration::ZERO);
                attempt.failed(
                    Stage::Tls,
                    started.elapsed(),
                    Cause::TimedOut,
                    "the secure handshake through the relay did not finish in time",
                );
            } else {
                attempt.failed(
                    Stage::RelayPeer,
                    started.elapsed(),
                    Cause::TimedOut,
                    "the relay is up, but nothing answered through it",
                );
            }
            return Err(ConnectError::Timeout(address.to_owned()));
        }
        Ok(Err(err)) => {
            let message = err.to_string();
            if !heard.load(std::sync::atomic::Ordering::SeqCst) {
                // The relay closed the stream before a byte came back: it had no Mac to splice to.
                attempt.failed(
                    Stage::RelayPeer,
                    started.elapsed(),
                    Cause::Unreachable,
                    "the relay is up, but this Mac is not connected to it",
                );
                return Err(ConnectError::Tls(address.to_owned(), err));
            }
            attempt.passed(Stage::RelayPeer, Duration::ZERO);
            let cause = if message.contains(trace::FINGERPRINT_MISMATCH) {
                Cause::CertificateChanged
            } else {
                Cause::TlsFailed
            };
            attempt.failed(Stage::Tls, started.elapsed(), cause, message);
            return Err(ConnectError::Tls(address.to_owned(), err));
        }
        Ok(Ok(tls)) => tls,
    };
    attempt.passed(Stage::RelayPeer, Duration::ZERO);
    attempt.passed(Stage::Tls, started.elapsed());
    let started = Instant::now();
    match tokio::time::timeout_at(deadline, over(tls, path, headers)).await {
        Err(_) => {
            attempt.failed(
                Stage::Auth,
                started.elapsed(),
                Cause::TimedOut,
                "the daemon did not answer the upgrade in time",
            );
            Err(ConnectError::Timeout(address.to_owned()))
        }
        Ok(Err(err)) => {
            attempt.failed(
                Stage::Auth,
                started.elapsed(),
                trace::auth_cause(&err),
                err.to_string(),
            );
            Err(err)
        }
        Ok(Ok(client)) => {
            attempt.passed(Stage::Auth, started.elapsed());
            Ok(client)
        }
    }
}

/// Connect over the daemon's local Unix socket, recording the connect stage.
pub async fn connect_unix_traced(path: &Path) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(path.display().to_string());
    let started = Instant::now();
    let stream = match UnixStream::connect(path).await {
        Ok(stream) => {
            attempt.passed(Stage::Connect, started.elapsed());
            stream
        }
        Err(err) => {
            attempt.failed(
                Stage::Connect,
                started.elapsed(),
                trace::connect_cause(&err),
                err.to_string(),
            );
            return (
                Err(ConnectError::Io(path.display().to_string(), err)),
                attempt,
            );
        }
    };
    let started = Instant::now();
    match over(stream, "/", None).await {
        Ok(client) => {
            attempt.passed(Stage::Auth, started.elapsed());
            (Ok(client), attempt)
        }
        Err(err) => {
            attempt.failed(
                Stage::Auth,
                started.elapsed(),
                trace::auth_cause(&err),
                err.to_string(),
            );
            (Err(err), attempt)
        }
    }
}

async fn pinned_traced(
    address: &str,
    fingerprint: &str,
    path: &str,
    headers: Option<http::HeaderMap>,
    attempt: &mut Attempt,
) -> Result<Client, ConnectError> {
    pinned_dialed(
        address,
        fingerprint,
        path,
        headers,
        attempt,
        &Dial::default(),
    )
    .await
}

/// How a dial differs from the ordinary one. The default is production; a test sets both fields.
#[derive(Default)]
struct Dial {
    /// What validates a `ts.net` certificate from a public authority; the platform's by default.
    tailnet: Option<Arc<dyn ServerCertVerifier>>,
    /// Connect here instead of resolving the address.
    resolve_to: Option<SocketAddr>,
}

/// The host of a `host:port` address.
fn host_of(address: &str) -> &str {
    address.rsplit_once(':').map_or(address, |(host, _)| host)
}

/// A MagicDNS name: the one kind of name whose certificate may come from a public authority.
fn is_tailnet_name(host: &str) -> bool {
    host.to_ascii_lowercase().ends_with(".ts.net")
}

async fn pinned_dialed(
    address: &str,
    fingerprint: &str,
    path: &str,
    headers: Option<http::HeaderMap>,
    attempt: &mut Attempt,
    dial: &Dial,
) -> Result<Client, ConnectError> {
    let host = host_of(address);
    let tailnet_name = is_tailnet_name(host);
    let tailnet = if tailnet_name {
        match dial.tailnet.clone() {
            Some(verifier) => Some(verifier),
            None => match platform_verifier() {
                Ok(verifier) => Some(verifier),
                Err(err) => {
                    attempt.failed(Stage::Tls, Duration::ZERO, Cause::Other, err.to_string());
                    return Err(err);
                }
            },
        }
    } else {
        None
    };
    let (connector, pin) = match pinned_connector_with(fingerprint, tailnet) {
        Ok(found) => found,
        Err(err) => {
            attempt.failed(Stage::Tls, Duration::ZERO, Cause::Other, err.to_string());
            return Err(err);
        }
    };
    let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
    let io = |err: std::io::Error| ConnectError::Io(address.to_owned(), err);

    // Resolve.
    let started = Instant::now();
    let resolved = match dial.resolve_to {
        Some(fixed) => Ok(Ok(vec![fixed])),
        None => tokio::time::timeout_at(deadline, tokio::net::lookup_host(address))
            .await
            .map(|found| found.map(Iterator::collect)),
    };
    let addrs: Vec<SocketAddr> = match resolved {
        Err(_) => {
            attempt.failed(
                Stage::Resolve,
                started.elapsed(),
                Cause::TimedOut,
                "the name did not resolve in time",
            );
            return Err(ConnectError::Timeout(address.to_owned()));
        }
        Ok(Err(err)) => {
            attempt.failed(
                Stage::Resolve,
                started.elapsed(),
                Cause::NameNotFound,
                err.to_string(),
            );
            return Err(io(err));
        }
        Ok(Ok(found)) => found,
    };
    if addrs.is_empty() {
        attempt.failed(
            Stage::Resolve,
            started.elapsed(),
            Cause::NameNotFound,
            "the name has no address",
        );
        return Err(io(std::io::Error::other("the name has no address")));
    }
    attempt.passed(Stage::Resolve, started.elapsed());

    // Connect.
    let started = Instant::now();
    let tcp = match tokio::time::timeout_at(deadline, TcpStream::connect(&addrs[..])).await {
        Err(_) => {
            attempt.failed(
                Stage::Connect,
                started.elapsed(),
                Cause::TimedOut,
                "nothing answered in time",
            );
            return Err(ConnectError::Timeout(address.to_owned()));
        }
        Ok(Err(err)) => {
            attempt.failed(
                Stage::Connect,
                started.elapsed(),
                trace::connect_cause(&err),
                err.to_string(),
            );
            return Err(io(err));
        }
        Ok(Ok(tcp)) => tcp,
    };
    attempt.passed(Stage::Connect, started.elapsed());
    let _ = tcp.set_nodelay(true);

    // TLS. A pinned route never checks the name (the pin is), but the handshake needs one to send.
    // A MagicDNS name is sent as is: it selects the daemon's `ts.net` certificate.
    let name = if tailnet_name {
        ServerName::try_from(host.to_ascii_lowercase())
    } else {
        ServerName::try_from("localhost".to_owned())
    }
    .map_err(|err| io(std::io::Error::other(err)))?;
    let started = Instant::now();
    let mut tls = match tokio::time::timeout_at(deadline, connector.connect(name, tcp)).await {
        Err(_) => {
            attempt.failed(
                Stage::Tls,
                started.elapsed(),
                Cause::TimedOut,
                "the secure handshake did not finish in time",
            );
            return Err(ConnectError::Timeout(address.to_owned()));
        }
        Ok(Err(err)) => {
            let message = err.to_string();
            let cause = if message.contains(trace::FINGERPRINT_MISMATCH) {
                Cause::CertificateChanged
            } else {
                Cause::TlsFailed
            };
            attempt.failed(Stage::Tls, started.elapsed(), cause, message);
            return Err(ConnectError::Tls(address.to_owned(), err));
        }
        Ok(Ok(tls)) => tls,
    };
    // A certificate that is not the pinned one is a `ts.net` certificate (the verifier let nothing
    // else through): the daemon must now prove it holds the pinned identity too.
    let pinned_cert = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|chain| chain.first())
        .is_some_and(|cert| bool::from(Sha256::digest(cert.as_ref())[..].ct_eq(&pin)));
    if !pinned_cert {
        let proved = tokio::time::timeout_at(deadline, identity::check(&mut tls, &pin)).await;
        let why = match proved {
            Ok(Ok(())) => None,
            Ok(Err(why)) => Some(why),
            Err(_) => Some("the daemon did not prove its identity in time".to_owned()),
        };
        if let Some(why) = why {
            let cause = if why.contains(trace::FINGERPRINT_MISMATCH) {
                Cause::CertificateChanged
            } else {
                Cause::TlsFailed
            };
            attempt.failed(Stage::Tls, started.elapsed(), cause, why.clone());
            return Err(ConnectError::Tls(
                address.to_owned(),
                std::io::Error::other(why),
            ));
        }
    }
    attempt.passed(Stage::Tls, started.elapsed());

    // Auth: the WebSocket upgrade is where the daemon checks the token.
    let started = Instant::now();
    match tokio::time::timeout_at(deadline, over(tls, path, headers)).await {
        Err(_) => {
            attempt.failed(
                Stage::Auth,
                started.elapsed(),
                Cause::TimedOut,
                "the daemon did not answer the upgrade in time",
            );
            Err(ConnectError::Timeout(address.to_owned()))
        }
        Ok(Err(err)) => {
            attempt.failed(
                Stage::Auth,
                started.elapsed(),
                trace::auth_cause(&err),
                err.to_string(),
            );
            Err(err)
        }
        Ok(Ok(client)) => {
            attempt.passed(Stage::Auth, started.elapsed());
            Ok(client)
        }
    }
}

async fn over<S>(
    stream: S,
    path: &str,
    headers: Option<http::HeaderMap>,
) -> Result<Client, ConnectError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    // The host only fills the HTTP upgrade request; the stream is already connected.
    let target = format!("ws://localhost{path}");
    let url = Url::parse(&target)
        .map_err(|err| ConnectError::Io(target.clone(), std::io::Error::other(err)))?;
    // Room for an attachment upload or read (plan b8f7f54e); jsonrpsee's default is 10 MiB.
    let mut builder = WsTransportClientBuilder::default()
        .max_request_size(ot_api::MAX_RPC_MESSAGE_BYTES)
        .max_response_size(ot_api::MAX_RPC_MESSAGE_BYTES);
    if let Some(headers) = headers {
        builder = builder.set_headers(headers);
    }
    let (sender, receiver) = builder.build_with_stream(url, stream).await?;
    // jsonrpsee logs the start of every request at trace level, and one may carry a secret
    // (`chat.secrets.answer`, `mcp.setSecret`): none of its text is logged.
    let quiet = RpcServiceBuilder::new().rpc_logger(0);
    Ok(ClientBuilder::default()
        .set_rpc_middleware(quiet)
        .build_with_tokio(sender, receiver))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn pinned_connector(fingerprint: &str) -> Result<TlsConnector, ConnectError> {
    pinned_connector_with(fingerprint, None).map(|(connector, _)| connector)
}

fn platform_verifier() -> Result<Arc<dyn ServerCertVerifier>, ConnectError> {
    rustls_platform_verifier::Verifier::new(provider())
        .map(|verifier| Arc::new(verifier) as Arc<dyn ServerCertVerifier>)
        .map_err(|err| ConnectError::Tls(String::new(), std::io::Error::other(err)))
}

/// A connector that accepts the pinned certificate, and, given `tailnet`, a certificate that
/// verifier accepts for the name connected to. The caller then makes the second kind prove the
/// pinned identity. Also returns the pin as bytes.
fn pinned_connector_with(
    fingerprint: &str,
    tailnet: Option<Arc<dyn ServerCertVerifier>>,
) -> Result<(TlsConnector, [u8; 32]), ConnectError> {
    let normalized = normalize_fingerprint(fingerprint)
        .ok_or_else(|| ConnectError::Fingerprint(fingerprint.to_owned()))?;
    let mut pin = [0u8; 32];
    for (byte, pair) in pin.iter_mut().zip(normalized.as_bytes().chunks(2)) {
        // `normalize_fingerprint` guarantees 64 hex digits.
        *byte = u8::from_str_radix(&String::from_utf8_lossy(pair), 16)
            .map_err(|_| ConnectError::Fingerprint(fingerprint.to_owned()))?;
    }
    let provider = provider();
    let verifier = PinnedVerifier {
        pin,
        algorithms: provider.signature_verification_algorithms,
        tailnet,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|err| ConnectError::Tls(String::new(), std::io::Error::other(err)))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok((TlsConnector::from(Arc::new(config)), pin))
}

/// Accepts exactly one certificate, named by the SHA-256 of its DER encoding, and still checks
/// that the server proves it holds that certificate's key. On a `ts.net` route it also accepts a
/// certificate `tailnet` validates for the name connected to (R6, which amends ADR-15); the
/// connection then has to pass the identity check before it is used.
struct PinnedVerifier {
    pin: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
    tailnet: Option<Arc<dyn ServerCertVerifier>>,
}

impl std::fmt::Debug for PinnedVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedVerifier").finish_non_exhaustive()
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let seen = Sha256::digest(end_entity.as_ref());
        if bool::from(seen[..].ct_eq(&self.pin)) {
            Ok(ServerCertVerified::assertion())
        } else if let Some(tailnet) = &self.tailnet {
            // Valid for exactly the name sent, or refused.
            tailnet.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        } else {
            Err(rustls::Error::General(format!(
                "the daemon's certificate {}",
                trace::FINGERPRINT_MISMATCH
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Read a whole file of a chat's checkout through `chat.files.bytes`, piece by piece: what a
/// download saves or an image previews from.
///
/// # Errors
/// The first error of a piece.
pub async fn read_chat_file_bytes<C: OtApiClient + Sync>(
    client: &C,
    chat_id: ot_api::domain::ChatId,
    checkout_id: ot_api::domain::CheckoutId,
    path: &str,
) -> Result<Vec<u8>, ClientError> {
    let mut bytes = Vec::new();
    loop {
        let piece = client
            .chat_files_bytes(chat_id, checkout_id, path.to_owned(), bytes.len() as u64)
            .await?;
        let done =
            piece.data.0.is_empty() || bytes.len() as u64 + piece.data.0.len() as u64 >= piece.size;
        bytes.extend(piece.data.0);
        if done {
            return Ok(bytes);
        }
    }
}

#[cfg(test)]
mod trace_tests {
    use super::*;

    #[tokio::test]
    async fn a_refused_port_fails_at_connect_after_resolving() {
        // A port that was just free and has nobody listening.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("addr").to_string();
        drop(listener);
        let fingerprint = "00".repeat(32);
        let (result, attempt) = connect_tcp_traced(&address, &fingerprint, "t.secret").await;
        assert!(result.is_err());
        let (record, failure) = attempt.failure().expect("a failure");
        assert_eq!(record.stage, Stage::Connect);
        assert_eq!(failure.cause, Cause::Unreachable);
        assert_eq!(
            attempt.stages.first().map(|r| r.stage),
            Some(Stage::Resolve)
        );
        assert!(!attempt.lines().join("\n").contains("t.secret"));
    }
}
