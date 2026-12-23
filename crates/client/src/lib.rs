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
use std::time::Duration;

use jsonrpsee::async_client::ClientBuilder;
use jsonrpsee::client_transport::ws::{Url, WsHandshakeError, WsTransportClientBuilder};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::{TcpStream, UnixStream};
use tokio_rustls::TlsConnector;

pub mod machines;
mod tunnel;
mod wait;

pub use jsonrpsee::async_client::Client;
pub use jsonrpsee::core::ClientError;
pub use jsonrpsee::core::client::Subscription;
pub use ot_api::{
    AGENT_PATH, AGENT_TOKEN_ENV, AgentSessionChange, AgentWork, AllowedCommandGrant,
    AttachmentData, BROWSER_GRANT_ENV, Base64Bytes, BrowserAgentOwner, BrowserAgentPresence,
    BrowserAgentTab, BrowserAgentTabReport, BrowserAgentTabs, BrowserCaptured, BrowserColorScheme,
    BrowserFound, BrowserImportSite, BrowserImportSites, BrowserImportSource, BrowserImported,
    BrowserInput, BrowserInstall, BrowserKeyKind, BrowserLocation, BrowserMouseButton,
    BrowserMouseKind, BrowserOpened, BrowserPickAction, BrowserPickHover, BrowserPicked,
    BrowserPickedElement, BrowserProfile, BrowserRecording, BrowserRecordingStarted, BrowserStatus,
    BrowserTab, BrowserTabLive, BrowserTabStream, BrowserTabs, BrowserViewport, CHAT_FILE_TEXT_MAX,
    CHAT_PAGE_DEFAULT, CHAT_PAGE_MAX, CHAT_TURNS_DEFAULT, CHAT_TURNS_MAX, CHECKOUT_FILES_MAX,
    CHILD_STARTED_EVENT, CLEANUP_LOG_DEFAULT, CLEANUP_LOG_MAX, CatalogSkill, ChainDetail,
    ChainItem, ChainPlan, ChainSettingsPatch, ChainTreeRow, Change, ChangesBase, ChatAppCall,
    ChatAppResolution, ChatAppResource, ChatChanges, ChatCommit, ChatCommits, ChatFileChunk,
    ChatFileContent, ChatFileEntry, ChatFileList, ChatFileWritten, ChatSent, ChatSession,
    ChatStreamEvent, ChatTurnEvents, ChatTurnsPage, CheckoutFiles, CheckoutProblem, ChildStarted,
    CleanupAction, CleanupPolicy, CommitsScope, CommittedChange, ComposerDraft, ComposerDraftEntry,
    ComposerDraftItem, ComposerDraftTarget, ComposerStash, ComposerStashContent, Conflict,
    ContextImage, ContextItemSummary, ContextSourceSummary, Cursor, DEFAULT_PHONE_BIND, DaemonInfo,
    DelegateTarget, DelegatedItem, DelegatedWork, DiffHunk, DiffLine, DiffLineKind, DirectoryEntry,
    DirectoryListing, DiscoveredSkill, DraftContext, DraftMarkup, DraftMarkupEntry, EditFromResult,
    EntityChanged, FEED_PAGE_DEFAULT, FEED_PAGE_MAX, FeedEvent, FeedItem, FeedKind, FeedPage,
    FieldError, FileChangeKind, FileDiff, FileKind, FileMatch, FileSearchParams, FileSearchResult,
    ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, GitActionError,
    GitActionStep, ITEM_RESOLVE_MAX, IdMatch, InputKind, IssueCredentialStatus,
    IssueCredentialUpdate, IssueList, IssuedAgentClient, IssuesStatus, KeptWorktree,
    LocalEndpointConfig, LocalEndpointKey, LocalEndpointKind, LocalEndpointPreset,
    LocalEndpointState, LocalEndpointUpdate, LocalModelsTest, LoopChildren, LoopDelegated,
    LoopItem, LoopSettingsPatch, LoopStartOutcome, LoopStartResult, LoopStarted, LoopsOverview,
    MAX_COMPOSER_STASHES, MAX_RPC_MESSAGE_BYTES, MAX_RUNNING_SHELLS, Mark, MarkColor, MarkShape,
    McpCatalogEntry, McpImportCandidateState, McpImportFileState, McpImportPick, McpImportScan,
    McpImported, McpInstancePatch, McpInstanceRef, McpInstanceState, McpOAuthStarted,
    McpRepositoryOverride, McpRepositoryTransport, McpResolved, McpSecretSaved, ModelCacheInfo,
    ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart, ModelFetchState,
    ModelStatus, NewAgentClient, NewBrowserProfile, NewMcpInstance, NewWorktree, OtApiClient,
    PAIR_PATH, PLAN_PAGE_DEFAULT, PLAN_PAGE_MAX, Page, PairedDevice, PairedDevices, PairingInvite,
    PairingPayload, PathInfo, PathSource, PathUpdate, PayloadError, Permission, PermissionState,
    PermissionStatus, PhoneAccess, PhoneAccessUpdate, PlanActivity, PlanContext, PlanPage,
    ProjectAvatar, ProjectSummary, PrunedBranch, PushConfirmation, RECENT_LOOPS_DEFAULT,
    RECENT_LOOPS_MAX, RECENT_PROMPTS, RemovedScheduledWorktree, RepoActionResult, RepoChanges,
    RepoDiff, RepositoryActivity, RepositoryGrantOffer, RepositoryOverrides, RepositorySkills,
    Resolved, ResolvedItem, ResolvedKind, RewindConfirm, RewindPreview, RewindRepo, RewindResult,
    RewoundRepo, RunSettled, RunTarget, RunTargetSource, SCHEDULE_RECENT_RUNS, SKILL_CALLS_DEFAULT,
    SKILL_CALLS_MAX, SKILL_DEPTH_MAX, SKILL_FILE_MAX_BYTES, SKILL_FILES_MAX,
    SKILL_USAGE_DEFAULT_DAYS, SKILL_USAGE_MAX_DAYS, STATIC_PATH, ScheduleField, ScheduleGrantOffer,
    ScheduleGrantScope, ScheduleListChanged, ScheduleListItem, SchedulePreview, ScheduleRunStarted,
    ScheduledWorktree, ScheduledWorktreeSize, ScheduledWorktreeState, ScheduledWorktreeSummary,
    ScreenshotData, SessionActivity, SessionContext, SessionCost, SessionSettings, SessionTarget,
    SessionToolCall, SettingEntry, ShadowKind, ShellFailure, ShellShadow, ShipMessages,
    SkillCatalog, SkillCopy, SkillCopyDifference, SkillDifferences, SkillEntry, SkillFileBody,
    SkillFileComparison, SkillFileContent, SkillFileDifference, SkillFileEntry, SkillFolder,
    SkillFrontmatterField, SkillLineDifference, SkillSource, SkillUsageDetail, SkillUsageSummary,
    SourceControlStatus, TASK_BY_CATEGORY_DEFAULT, TASK_BY_CATEGORY_MAX,
    TERMINAL_FOREGROUND_IGNORED, TERMINAL_READ_MAX_SCROLLBACK, TERMINAL_SEARCH_MAX_MATCHES,
    TUNNEL_PATH, TaskChanges, TaskCommit, TaskReview, TaskStatusChanged, TerminalEvent,
    TerminalExit, TerminalForeground, TerminalId, TerminalKind, TerminalOutput, TerminalScreenText,
    TerminalSearchMatch, TerminalSearchResult, TerminalStatus, TerminalSummary, TextGenConfig,
    TextGenKey, TextGenMode, TextGenProvider, TextGenState, TextGenTest, TextGenUpdate,
    TextGeneration, TurnSettings, UsageCostByType, UsageSummary, VcsRow, VcsState, WakeSetting,
    WakeSettingUpdate, WorktreeCleanupEntry, WorktreeCleanupEvent, WorktreeRemoval,
    WorktreeSettingsState, browser_modifiers, chat_page_limit, chat_turns_limit, check_advertise,
    cleanup_log_limit, codes, domain, feed_page_limit, fingerprint_of, http_host_port,
    id_resolve_limit, item_resolve_ids, normalize_fingerprint, parse_bind, plan_page_limit,
    schedule_runs_limit, skill_calls_limit, summarize_scheduled_worktrees,
};
pub use ot_api::{
    SessionImportProgress, SessionImportRequest, SessionImportRow, SessionImportRowKind,
    SessionImportScan, SessionImportSkip, SessionImportSourceCount, SessionImportState,
};
pub use tunnel::{PreviewTunnel, TunnelEndpoint, open_preview_tunnel};
pub use wait::{ChatWait, PendingInput, WaitError, pending_input, reply_text, wait_for_chat};

/// How long reaching a daemon over TCP (connect, TLS, WebSocket upgrade) may take before giving
/// up: a phone away from its network should fail fast, not hang.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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
    let connector = pinned_connector(fingerprint)?;
    let attempt = async {
        let tcp = TcpStream::connect(address)
            .await
            .map_err(|err| ConnectError::Io(address.to_owned(), err))?;
        let _ = tcp.set_nodelay(true);
        // The name is never checked (the pin is), but the handshake needs one to send.
        let name = ServerName::try_from("localhost")
            .map_err(|err| ConnectError::Io(address.to_owned(), std::io::Error::other(err)))?;
        let tls = connector
            .connect(name, tcp)
            .await
            .map_err(|err| ConnectError::Tls(address.to_owned(), err))?;
        over(tls, path, headers).await
    };
    tokio::time::timeout(CONNECT_TIMEOUT, attempt)
        .await
        .map_err(|_| ConnectError::Timeout(address.to_owned()))?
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
    Ok(ClientBuilder::default().build_with_tokio(sender, receiver))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn pinned_connector(fingerprint: &str) -> Result<TlsConnector, ConnectError> {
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
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|err| ConnectError::Tls(String::new(), std::io::Error::other(err)))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Accepts exactly one certificate, named by the SHA-256 of its DER encoding, and still checks
/// that the server proves it holds that certificate's key.
#[derive(Debug)]
struct PinnedVerifier {
    pin: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let seen = Sha256::digest(end_entity.as_ref());
        if bool::from(seen[..].ct_eq(&self.pin)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "the daemon's certificate does not match the pinned fingerprint".to_owned(),
            ))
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
