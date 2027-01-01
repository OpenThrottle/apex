//! The relay route's `otd` end (plan 01a2a1cb, R2; it amends ADR-15).
//!
//! With "Reach this Mac from anywhere" on, `otd` holds one outbound WebSocket to the relay
//! (`wss://<relay>/o/<account>`), signing the relay's challenge with its own Ed25519 key. The
//! relay opens a stream for each client that dials `/c/<account>` and pipes bytes; each stream is
//! fed into the same TLS listener path a TCP connection takes ([`Relayed`]), so the pinned
//! handshake, the Bearer token, `/pair` and `/tunnel` work exactly as on the LAN. The relay sees
//! only ciphertext and holds no secret. Off by default: with the setting off `otd` opens no
//! relay connection.
//!
//! The setting lives in `relay.json` beside the database. The key is in the secret store (the
//! Keychain), or a 0600 file where there is none; the account is a hash of its public half. Each
//! data folder has its own key (`folder_secrets`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use jsonrpsee::server::StopHandle;
use ot_agents::secrets::{SecretError, SecretValue};
use ot_api::{ApiError, Endpoint, EndpointKind, RelayAccess, RelayUpdate};
use ot_client::relay;
use ot_relay_wire::{
    Accepted, Challenge, Frame, FrameKind, Hello, MAX_PAYLOAD, MAX_STREAMS, account_id,
    challenge_message, from_hex, to_hex,
};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::serve::Relayed;
use crate::settings_file::{load_json, save_json};
use crate::tls::load_or_create;

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "relay.json";
const KEY_SECRET: &str = "relay/account-key";
const KEY_FILE: &str = "relay-key";
/// How long dialing the relay and its handshake may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The wait before the first retry, doubled up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Bytes buffered per stream between the relay and the TLS session.
const STREAM_BUFFER: usize = 64 * 1024;
/// Frames waiting for one stream before it is dropped as too slow.
const STREAM_QUEUE: usize = 64;

/// What is saved. Missing fields take their defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    pub(crate) enabled: bool,
    pub(crate) url: String,
    /// Public information, kept so the setting can say what the account is while it is off.
    pub(crate) account: Option<String>,
}

/// What the running connection reports.
#[derive(Debug, Default)]
struct Live {
    connected: AtomicBool,
    error: StdMutex<Option<String>>,
}

impl Live {
    fn set_error(&self, error: Option<String>) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    fn error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

struct Running {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    running: Option<Running>,
    daemon_stop: Option<StopHandle>,
}

/// The relay setting and its connection. Shared by every clone of the [`Service`].
pub(crate) struct RelayState {
    file: PathBuf,
    inner: Mutex<Inner>,
    live: Arc<Live>,
    /// The address clients dial, while the relay is on. Read when endpoints are listed.
    endpoint: StdMutex<Option<Endpoint>>,
}

impl std::fmt::Debug for RelayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayState")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl RelayState {
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = Saved::load(&file);
        Self {
            file,
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
            live: Arc::default(),
            endpoint: StdMutex::new(None),
        }
    }

    /// The route to advertise, while the relay is on.
    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.endpoint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_endpoint(&self, endpoint: Option<Endpoint>) {
        *self.endpoint.lock().unwrap_or_else(PoisonError::into_inner) = endpoint;
    }

    /// Bring the connection up at daemon start when the saved setting is on. Never fatal.
    pub(crate) async fn start(&self, service: &Service, daemon_stop: StopHandle) {
        let mut inner = self.inner.lock().await;
        inner.daemon_stop = Some(daemon_stop);
        if inner.saved.enabled
            && let Err(err) = self.bring_up(service, &mut inner).await
        {
            tracing::warn!(%err, "the relay is on but could not start");
            self.live.set_error(Some(err.to_string()));
        }
    }

    pub(crate) async fn status(&self) -> RelayAccess {
        status_of(&*self.inner.lock().await, &self.live, self.endpoint())
    }

    /// Apply `update`: validate, open or close the connection, then save.
    pub(crate) async fn update(
        &self,
        service: &Service,
        update: RelayUpdate,
    ) -> Result<RelayAccess, ApiError> {
        let mut inner = self.inner.lock().await;
        let mut next = inner.saved.clone();
        if let Some(url) = update.url {
            let url = url.trim().trim_end_matches('/').to_owned();
            if !url.is_empty() {
                relay::check_url(&url).map_err(|err| ApiError::Invalid(err.to_string()))?;
            }
            next.url = url;
        }
        if let Some(enabled) = update.enabled {
            next.enabled = enabled;
        }
        if next.enabled && next.url.is_empty() {
            return Err(ApiError::Invalid(
                "set the relay's address (wss://…) before turning the relay on".to_owned(),
            ));
        }
        if inner.daemon_stop.is_none() {
            return Err(ApiError::Internal(
                "the daemon is not serving yet".to_owned(),
            ));
        }
        // Whatever ran is stopped; what the setting now says is started.
        if let Some(running) = inner.running.take() {
            running.cancel.cancel();
            let _ = running.task.await;
        }
        self.live.connected.store(false, Ordering::SeqCst);
        self.live.set_error(None);
        self.set_endpoint(None);
        inner.saved = next;
        if inner.saved.enabled {
            self.bring_up(service, &mut inner)
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?;
        }
        let saved = inner.saved.clone();
        let status = status_of(&inner, &self.live, self.endpoint());
        drop(inner);
        saved.save(&self.file).map_err(|err| {
            ApiError::Internal(format!(
                "the relay setting changed but could not be saved to {}: {err}",
                self.file.display()
            ))
        })?;
        tracing::info!(enabled = status.enabled, "relay setting changed");
        // The pairing code and `endpoints.get` list the relay route while it is on.
        service.phone.refreshed(service).await;
        Ok(status)
    }

    /// Open the key, record the account and start the connection task. `inner.saved` is on.
    async fn bring_up(&self, service: &Service, inner: &mut Inner) -> Result<(), String> {
        let daemon_stop = inner
            .daemon_stop
            .clone()
            .ok_or("the daemon is not serving yet")?;
        let key = service.relay_key().await?;
        let account = account_id(key.public_key().as_ref());
        inner.saved.account = Some(account.clone());
        let url = inner.saved.url.clone();
        let identity = load_or_create(&service.tls_dir()).map_err(|err| err.to_string())?;
        self.set_endpoint(Some(Endpoint {
            kind: EndpointKind::Relay,
            address: relay::client_address(&url, &account),
            https: false,
        }));
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run(
            Connection {
                service: service.clone(),
                identity,
                key: Arc::new(key),
                account,
                url,
                live: self.live.clone(),
            },
            cancel.clone(),
            daemon_stop,
        ));
        inner.running = Some(Running { cancel, task });
        Ok(())
    }
}

impl Saved {
    fn load(path: &Path) -> Self {
        load_json(path, "relay file")
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        save_json(path, self)
    }
}

fn status_of(inner: &Inner, live: &Live, endpoint: Option<Endpoint>) -> RelayAccess {
    RelayAccess {
        enabled: inner.saved.enabled,
        url: inner.saved.url.clone(),
        account: inner.saved.account.clone(),
        connected: live.connected.load(Ordering::SeqCst),
        error: live.error(),
        address: endpoint.map(|e| e.address),
    }
}

impl Service {
    /// This daemon's relay key, made the first time it is asked for. In the secret store when it
    /// has one, else a 0600 file beside the database.
    pub(crate) async fn relay_key(&self) -> Result<Ed25519KeyPair, String> {
        let file = self.db_path.parent().map(|dir| dir.join(KEY_FILE));
        let engine = base64::engine::general_purpose::STANDARD;
        let name = self.folder_secrets.name(KEY_SECRET);
        let stored = match ot_agents::secrets::get(&self.mcp.secrets, name.as_str()).await {
            Ok(Some(value)) => Some(value.expose().to_owned()),
            Ok(None) | Err(SecretError::Unsupported) => file
                .as_ref()
                .and_then(|file| std::fs::read_to_string(file).ok())
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty()),
            Err(err) => return Err(format!("reading the relay key: {err}")),
        };
        if let Some(text) = stored {
            let der = engine
                .decode(text)
                .map_err(|_| "the relay key is unreadable".to_owned())?;
            return Ed25519KeyPair::from_pkcs8(&der)
                .map_err(|_| "the relay key is unreadable".to_owned());
        }
        let der = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| "could not make a relay key".to_owned())?;
        let text = engine.encode(der.as_ref());
        match self.mcp.secrets.put(&name, &SecretValue::new(&text)) {
            Ok(()) => {}
            Err(SecretError::Unsupported) => {
                let file = file.ok_or("no data folder to keep the relay key in")?;
                crate::machines::write_private(&file, &text)
                    .map_err(|err| format!("saving the relay key: {err}"))?;
            }
            Err(err) => return Err(format!("saving the relay key: {err}")),
        }
        Ed25519KeyPair::from_pkcs8(der.as_ref())
            .map_err(|_| "the relay key is unreadable".to_owned())
    }
}

struct Connection {
    service: Service,
    identity: crate::tls::TlsIdentity,
    key: Arc<Ed25519KeyPair>,
    account: String,
    url: String,
    live: Arc<Live>,
}

/// Keep the connection up until cancelled: connect, serve, and again after a growing wait.
async fn run(conn: Connection, cancel: CancellationToken, daemon_stop: StopHandle) {
    let mut backoff = FIRST_BACKOFF;
    loop {
        let (stop, stop_handle) = jsonrpsee::server::stop_channel();
        let outcome = tokio::select! {
            outcome = session(&conn, stop, &cancel) => Some(outcome),
            () = cancel.cancelled() => None,
            () = daemon_stop.clone().shutdown() => None,
        };
        // Every stream of the session goes with it.
        let _ = stop_handle.stop();
        conn.live.connected.store(false, Ordering::SeqCst);
        let Some(outcome) = outcome else { return };
        match outcome {
            Ok(()) => {
                tracing::info!("the relay connection closed; connecting again");
                backoff = FIRST_BACKOFF;
            }
            Err(err) => {
                tracing::warn!(%err, "the relay connection failed");
                conn.live.set_error(Some(err));
            }
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            () = cancel.cancelled() => return,
            () = daemon_stop.clone().shutdown() => return,
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// One connection to the relay, from dial to close.
async fn session(
    conn: &Connection,
    stop: StopHandle,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let address = relay::otd_address(&conn.url, &conn.account);
    let mut socket = relay::dial(&address, CONNECT_TIMEOUT)
        .await
        .map_err(|err| err.to_string())?;
    tokio::time::timeout(CONNECT_TIMEOUT, handshake(&mut socket, conn))
        .await
        .map_err(|_| "the relay did not finish the handshake in time".to_owned())??;
    conn.live.connected.store(true, Ordering::SeqCst);
    conn.live.set_error(None);
    tracing::info!(account = %conn.account, "connected to the relay");

    let relayed = Relayed::new(conn.service.clone(), conn.identity.clone(), stop);
    let (mut sink, mut incoming) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(256);
    let mut streams: HashMap<u32, mpsc::Sender<Vec<u8>>> = HashMap::new();
    loop {
        tokio::select! {
            message = incoming.next() => match message {
                Some(Ok(Message::Binary(bytes))) => match Frame::decode(&bytes) {
                    Ok(frame) => handle(frame, &mut streams, &relayed, &out_tx),
                    Err(err) => tracing::debug!(%err, "ignoring a bad relay frame"),
                },
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(err)) => return Err(format!("the relay connection broke: {err}")),
                Some(Ok(_)) => {}
            },
            Some(frame) = out_rx.recv() => {
                sink.send(Message::binary(frame.encode()))
                    .await
                    .map_err(|err| format!("the relay connection broke: {err}"))?;
            }
            () = cancel.cancelled() => return Ok(()),
        }
    }
}

/// Answer the relay's challenge: prove this daemon holds the account's key.
async fn handshake(socket: &mut relay::Socket, conn: &Connection) -> Result<(), String> {
    let text = |message: Option<Result<Message, _>>| match message {
        Some(Ok(Message::Text(text))) => Ok(text.to_string()),
        Some(Ok(Message::Close(_))) | None => Err("the relay closed the connection".to_owned()),
        Some(Ok(_)) => Err("the relay sent something unexpected".to_owned()),
        Some(Err(err)) => Err(format!("the relay connection broke: {err}")),
    };
    let first = text(socket.next().await)?;
    let challenge: Challenge =
        serde_json::from_str(&first).map_err(|_| "the relay's challenge is unreadable")?;
    let nonce = from_hex(&challenge.challenge).ok_or("the relay's challenge is unreadable")?;
    let signature = conn.key.sign(&challenge_message(&conn.account, &nonce));
    let hello = Hello {
        public_key: to_hex(conn.key.public_key().as_ref()),
        signature: to_hex(signature.as_ref()),
    };
    let body = serde_json::to_string(&hello).map_err(|err| err.to_string())?;
    socket
        .send(Message::text(body))
        .await
        .map_err(|err| format!("the relay connection broke: {err}"))?;
    let answer = text(socket.next().await)
        .map_err(|err| format!("the relay did not accept this Mac's key ({err})"))?;
    let accepted: Accepted =
        serde_json::from_str(&answer).map_err(|_| "the relay's answer is unreadable")?;
    if accepted.ok {
        Ok(())
    } else {
        Err("the relay did not accept this Mac's key".to_owned())
    }
}

/// One frame from the relay.
fn handle(
    frame: Frame,
    streams: &mut HashMap<u32, mpsc::Sender<Vec<u8>>>,
    relayed: &Relayed,
    out: &mpsc::Sender<Frame>,
) {
    let id = frame.stream;
    match frame.kind {
        FrameKind::Open => {
            // A stream whose task ended is no longer one.
            streams.retain(|_, queue| !queue.is_closed());
            if streams.len() >= MAX_STREAMS || streams.contains_key(&id) {
                let _ = out.try_send(Frame::close(id));
                return;
            }
            let (mine, theirs) = tokio::io::duplex(STREAM_BUFFER);
            let (queue, inbox) = mpsc::channel(STREAM_QUEUE);
            streams.insert(id, queue);
            relayed.serve(theirs);
            tokio::spawn(pump(id, mine, inbox, out.clone()));
        }
        FrameKind::Data => {
            let Some(queue) = streams.get(&id) else {
                return;
            };
            // A stream that cannot keep up is dropped, not allowed to stall the others.
            if queue.try_send(frame.payload).is_err() {
                streams.remove(&id);
                let _ = out.try_send(Frame::close(id));
            }
        }
        FrameKind::Close => {
            streams.remove(&id);
        }
    }
}

/// Carry one stream's bytes between the relay and the TLS listener path.
async fn pump(
    id: u32,
    mut io: DuplexStream,
    mut inbox: mpsc::Receiver<Vec<u8>>,
    out: mpsc::Sender<Frame>,
) {
    let mut buffer = vec![0u8; MAX_PAYLOAD.min(16 * 1024)];
    loop {
        tokio::select! {
            data = inbox.recv() => match data {
                Some(data) => {
                    if io.write_all(&data).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            read = io.read(&mut buffer) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out.send(Frame::data(id, buffer[..n].to_vec())).await.is_err() {
                        return;
                    }
                }
            },
        }
    }
    let _ = io.shutdown().await;
    let _ = out.send(Frame::close(id)).await;
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::{MemorySecretStore, SecretStore};

    use super::*;
    use crate::Config;

    async fn open(
        dir: &Path,
        default: &Path,
        secrets: &Arc<MemorySecretStore>,
    ) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::clone(secrets) as Arc<dyn SecretStore>),
            default_data_dir: Some(default.to_owned()),
            run_scheduler: false,
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    async fn account(service: &Service) -> anyhow::Result<String> {
        let key = service.relay_key().await.map_err(anyhow::Error::msg)?;
        Ok(account_id(key.public_key().as_ref()))
    }

    #[tokio::test]
    async fn data_folders_on_one_keychain_have_relay_accounts_of_their_own() -> anyhow::Result<()> {
        let (default, other) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let secrets = Arc::new(MemorySecretStore::new());
        // The key of an install from before folders had their own.
        let der = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("no key"))?;
        let old = account_id(
            Ed25519KeyPair::from_pkcs8(der.as_ref())
                .map_err(|_| anyhow::anyhow!("a bad key"))?
                .public_key()
                .as_ref(),
        );
        let text = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        secrets.put("relay/account-key", &SecretValue::new(text))?;

        let first = open(default.path(), default.path(), &secrets).await?;
        let second = open(other.path(), default.path(), &secrets).await?;
        assert_eq!(account(&first).await?, old);
        let own = account(&second).await?;
        assert_ne!(own, old);
        assert_eq!(account(&second).await?, own, "kept once made");
        assert_eq!(account(&first).await?, old);
        Ok(())
    }
}
