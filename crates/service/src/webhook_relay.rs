//! otd's end of the webhook relay (plan 01a2a1b8, W3 to W6; it amends ADR-15 for webhook ingress
//! only).
//!
//! otd never listens on a public port. It registers an account at the relay (an Ed25519 key signs
//! every request, an X25519 key receives sealed deliveries; both live in the secret store), keeps
//! one long poll going, and for each delivery it pulls: opens the sealed box, writes the request to
//! the inbox, and only then tells the relay to drop its copy. A pull repeated because that
//! acknowledgement was lost inserts nothing the second time, so nothing fires twice.
//!
//! The keys are the data folder's own (`folder_secrets`), so a second otd on this Mac is another
//! account. When the keys are missing, the relay forgot the account (unseen for 30 days) or the relay URL
//! changed, otd registers a new account, issues a new token and secret for every webhook automation
//! and marks each as needing its sender updated (W5).
//!
//! The relay URL is a setting (`webhook-relay.json` beside the database); [`DEFAULT_URL`] is the
//! one OpenThrottle runs. otd contacts it only while there is a webhook automation (or a deleted
//! one's token still to revoke): a Mac that uses none never registers.

use std::path::PathBuf;
use std::sync::{Mutex as StdMutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use ot_agents::secrets::{SecretError, SecretValue};
use ot_api::domain::{AutomationId, UnixMillis, WebhookConfig};
use ot_api::{
    ApiError, RpcResult, WebhookRelayGap, WebhookRelayStatus, WebhookRelayUpdate,
    WebhookSenderUpdate,
};
use ot_relay_wire::{account_id, from_hex, to_hex};
use ot_store::{NewInboxDelivery, NewWebhookEndpoint, StoreError};
use ot_webhook_wire::sign;
use ot_webhook_wire::{
    Pull, PulledDelivery, RegisterAccount, SealedRequest, new_token, seal, token_hash,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::Service;
use crate::rpc::store_error;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "webhook-relay.json";

/// The relay OpenThrottle runs, used unless the user sets another (`docs/relay.md`).
pub const DEFAULT_URL: &str = "https://openthrottle-relay.openthrottle.workers.dev";

const SIGN_SEED_REF: &str = "webhook-relay/sign-seed";
const SEAL_SECRET_REF: &str = "webhook-relay/seal-secret";
/// The long poll's wait: the relay caps it at 25 seconds.
const POLL_WAIT_SECS: u64 = 25;
/// How long one request may take: the poll's wait and a margin.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(40);
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// What is saved. Missing fields take their defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Empty is [`DEFAULT_URL`].
    url: String,
}

#[derive(Debug, Default)]
struct Live {
    connected: bool,
    error: Option<String>,
}

/// The webhook relay setting and what the connection reports. Shared by every clone of the
/// [`Service`].
#[derive(Debug)]
pub(crate) struct WebhookRelayState {
    file: PathBuf,
    saved: StdMutex<Saved>,
    live: StdMutex<Live>,
    changed: Notify,
}

impl WebhookRelayState {
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = load_json(&file, "webhook relay file");
        Self {
            file,
            saved: StdMutex::new(saved),
            live: StdMutex::new(Live::default()),
            changed: Notify::new(),
        }
    }

    /// The relay in use, and whether that is the default.
    fn url(&self) -> (String, bool) {
        let saved = self.saved.lock().unwrap_or_else(PoisonError::into_inner);
        if saved.url.is_empty() {
            (DEFAULT_URL.to_owned(), true)
        } else {
            (saved.url.clone(), false)
        }
    }

    fn set_live(&self, connected: bool, error: Option<String>) {
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Live { connected, error };
    }
}

/// A relay URL the user may set: `https`, or `http` on this machine (a relay under test).
fn check_url(text: &str) -> Result<String, String> {
    let url = url::Url::parse(text).map_err(|err| format!("{text} is not a URL: {err}"))?;
    let host = url.host_str().unwrap_or_default();
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1");
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => return Err("the relay's address must start with https://".to_owned()),
    }
    if host.is_empty() {
        return Err("the relay's address needs a host".to_owned());
    }
    Ok(text.trim_end_matches('/').to_owned())
}

/// Why a request to the relay failed.
#[derive(Debug)]
enum RelayError {
    /// The relay has no account for otd's key: it forgot it, or it was never made there.
    NoAccount,
    Other(String),
}

impl RelayError {
    fn message(self) -> String {
        match self {
            Self::NoAccount => "the relay has no account for this Mac".to_owned(),
            Self::Other(message) => message,
        }
    }
}

impl From<StoreError> for RelayError {
    fn from(err: StoreError) -> Self {
        Self::Other(err.to_string())
    }
}

/// The signing seed and the sealing secret.
type Keys = ([u8; 32], [u8; 32]);

/// otd's two keys at the relay and the account they make.
#[derive(Clone)]
struct Credentials {
    sign_seed: [u8; 32],
    seal_secret: [u8; 32],
    account: String,
}

/// Signed requests to one relay.
struct RelayHttp {
    http: reqwest::Client,
    base: String,
    sign_seed: [u8; 32],
}

impl RelayHttp {
    async fn call(
        &self,
        method: reqwest::Method,
        target: &str,
        body: Vec<u8>,
        now: UnixMillis,
    ) -> Result<(u16, Vec<u8>), RelayError> {
        let signed = sign::sign_request(
            &self.sign_seed,
            method.as_str(),
            target,
            u64::try_from(now.0).unwrap_or(0),
            &body,
        );
        let mut request = self
            .http
            .request(method, format!("{}{target}", self.base))
            .body(body);
        for (name, value) in signed.pairs() {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|err| RelayError::Other(format!("the relay could not be reached: {err}")))?;
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| RelayError::Other(format!("the relay's answer broke off: {err}")))?;
        if status == 401 && String::from_utf8_lossy(&bytes).contains("no account") {
            return Err(RelayError::NoAccount);
        }
        if !(200..300).contains(&status) {
            let reason = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                .unwrap_or_default();
            return Err(RelayError::Other(format!(
                "the relay answered {status} {reason}"
            )));
        }
        Ok((status, bytes.to_vec()))
    }

    async fn register(&self, seal_key: &[u8; 32], now: UnixMillis) -> Result<(), RelayError> {
        let body = serde_json::to_vec(&RegisterAccount {
            seal_key: to_hex(seal_key),
        })
        .map_err(|err| RelayError::Other(err.to_string()))?;
        self.call(reqwest::Method::PUT, "/v1/account", body, now)
            .await
            .map(|_| ())
    }

    async fn put_token(&self, hash: &str, now: UnixMillis) -> Result<(), RelayError> {
        self.call(
            reqwest::Method::PUT,
            &format!("/v1/tokens/{hash}"),
            Vec::new(),
            now,
        )
        .await
        .map(|_| ())
    }

    async fn delete_token(&self, hash: &str, now: UnixMillis) -> Result<(), RelayError> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/v1/tokens/{hash}"),
            Vec::new(),
            now,
        )
        .await
        .map(|_| ())
    }

    async fn pull(&self, now: UnixMillis) -> Result<Pull, RelayError> {
        let (_, body) = self
            .call(
                reqwest::Method::GET,
                &format!("/v1/deliveries?wait={POLL_WAIT_SECS}"),
                Vec::new(),
                now,
            )
            .await?;
        serde_json::from_slice(&body)
            .map_err(|err| RelayError::Other(format!("the relay's pull was unreadable: {err}")))
    }

    async fn ack(&self, id: u64, now: UnixMillis) -> Result<(), RelayError> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/v1/deliveries/{id}"),
            Vec::new(),
            now,
        )
        .await
        .map(|_| ())
    }
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|err| format!("no randomness: {err}"))?;
    Ok(bytes)
}

impl Service {
    /// Where a webhook automation's URL token is kept. Per data folder like the relay keys: a copied
    /// database has the same automation ids, and must not replace the original's token and secret.
    pub(crate) fn webhook_token_ref(&self, automation_id: AutomationId) -> String {
        self.folder_secrets
            .name(&format!("webhook/{automation_id}/token"))
    }

    /// Where a webhook automation's signing secret is kept.
    fn webhook_secret_ref(&self, automation_id: AutomationId) -> String {
        self.folder_secrets
            .name(&format!("webhook/{automation_id}/secret"))
    }

    /// A webhook's saved token or signing secret; one that cannot be read is none.
    async fn webhook_secret(&self, secret_ref: String) -> Option<String> {
        ot_agents::secrets::get(&self.mcp.secrets, secret_ref)
            .await
            .ok()
            .flatten()
            .map(|value| value.expose().to_owned())
    }

    /// The relay setting and connection, for Settings and `ot doctor`.
    pub(crate) async fn webhook_relay_status(&self) -> RpcResult<WebhookRelayStatus> {
        let (url, default_url) = self.webhook_relay.url();
        let (connected, error) = {
            let live = self
                .webhook_relay
                .live
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (live.connected, live.error.clone())
        };
        let account = self
            .store
            .webhook_relay_account()
            .await
            .map_err(store_error)?;
        let gap = account
            .as_ref()
            .filter(|a| a.gap_expired > 0 || a.gap_dropped > 0)
            .map(|a| WebhookRelayGap {
                expired: a.gap_expired,
                dropped: a.gap_dropped,
                at: a.gap_at,
            });
        let mut sender_updates = Vec::new();
        for (automation_id, name) in self
            .store
            .webhook_sender_updates()
            .await
            .map_err(store_error)?
        {
            sender_updates.push(WebhookSenderUpdate {
                automation_id,
                name,
                url: self
                    .webhook_secret(self.webhook_token_ref(automation_id))
                    .await
                    .map(|token| format!("{url}/h/{token}")),
                secret: self
                    .webhook_secret(self.webhook_secret_ref(automation_id))
                    .await,
            });
        }
        Ok(WebhookRelayStatus {
            idle: !self.webhook_relay_needed().await.map_err(store_error)?,
            url,
            default_url,
            account: account.as_ref().map(|a| a.account.clone()),
            connected,
            last_pull_at: account.as_ref().and_then(|a| a.last_pull_at),
            error,
            gap,
            inbox_pending: self
                .store
                .webhook_inbox_pending_count()
                .await
                .map_err(store_error)?,
            sender_updates,
        })
    }

    /// Change the relay URL (empty is the default) and reconnect.
    pub(crate) async fn webhook_relay_update(
        &self,
        update: WebhookRelayUpdate,
    ) -> RpcResult<WebhookRelayStatus> {
        if let Some(url) = update.url {
            let url = url.trim();
            let url = if url.is_empty() {
                String::new()
            } else {
                check_url(url).map_err(ApiError::Invalid)?
            };
            let saved = {
                let mut saved = self
                    .webhook_relay
                    .saved
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                saved.url = url;
                saved.clone()
            };
            save_json(&self.webhook_relay.file, &saved).map_err(|err| {
                ApiError::Internal(format!(
                    "the relay setting changed but could not be saved to {}: {err}",
                    self.webhook_relay.file.display()
                ))
            })?;
            self.webhook_relay.changed.notify_one();
        }
        self.webhook_relay_status().await
    }

    /// Dismiss the gap notice, or one automation's "update the sender" notice.
    pub(crate) async fn dismiss_webhook_notice(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<WebhookRelayStatus> {
        match automation_id {
            Some(id) => self
                .store
                .set_webhook_sender_update(id, false)
                .await
                .map_err(store_error)?,
            None => self
                .store
                .dismiss_webhook_gap()
                .await
                .map_err(store_error)?,
        }
        self.webhook_relay_status().await
    }

    /// Run the relay client on its own task until `shutdown` is `true`.
    pub fn spawn_webhook_relay(&self, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move { service.webhook_relay_loop(shutdown).await })
    }

    /// Whether there is anything to reach the relay for: a webhook automation, or the token of a
    /// deleted one that the relay still accepts.
    async fn webhook_relay_needed(&self) -> Result<bool, StoreError> {
        Ok(!self.store.webhook_automations().await?.is_empty()
            || !self.store.pending_webhook_revocations().await?.is_empty())
    }

    /// Keep one long poll going while a webhook automation needs it: register, pull, and again after
    /// a growing wait when the relay is unreachable. A changed setting or a new webhook restarts
    /// it at once.
    pub(crate) async fn webhook_relay_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let state = &self.webhook_relay;
        let mut backoff = FIRST_BACKOFF;
        while !*shutdown.borrow() {
            let (url, _) = state.url();
            // A store that cannot say is left to the session, which reports its error.
            if matches!(self.webhook_relay_needed().await, Ok(false)) {
                state.set_live(false, None);
                backoff = FIRST_BACKOFF;
                tokio::select! {
                    () = state.changed.notified() => {}
                    _ = shutdown.changed() => {}
                }
                continue;
            }
            let mut progressed = false;
            let failure = tokio::select! {
                failure = self.webhook_relay_session(&url, &mut progressed) => failure,
                () = state.changed.notified() => None,
                _ = shutdown.changed() => None,
            };
            let Some(failure) = failure else {
                state.set_live(false, None);
                backoff = FIRST_BACKOFF;
                continue;
            };
            if progressed {
                backoff = FIRST_BACKOFF;
            }
            tracing::warn!(error = %failure, "the webhook relay connection ended");
            state.set_live(false, Some(failure));
            tokio::select! {
                () = tokio::time::sleep(backoff) => {}
                () = state.changed.notified() => { backoff = FIRST_BACKOFF; }
                _ = shutdown.changed() => {}
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
        state.set_live(false, None);
    }

    /// One connection's life: register, then pull until something fails. Returns why it ended;
    /// `None` when the last webhook automation is gone.
    async fn webhook_relay_session(&self, url: &str, progressed: &mut bool) -> Option<String> {
        let http = match ot_oauth::https_client(REQUEST_TIMEOUT) {
            Ok(http) => http,
            Err(err) => return Some(format!("could not set up TLS: {err}")),
        };
        let mut forced = false;
        loop {
            let credentials = match self.webhook_relay_register(&http, url, forced).await {
                Ok(credentials) => credentials,
                Err(err) => return Some(err.message()),
            };
            let relay = RelayHttp {
                http: http.clone(),
                base: url.to_owned(),
                sign_seed: credentials.sign_seed,
            };
            match self
                .webhook_relay_pull_loop(&relay, &credentials, url, progressed)
                .await
            {
                Ok(()) => return None,
                Err(RelayError::NoAccount) => forced = true,
                Err(RelayError::Other(message)) => return Some(message),
            }
        }
    }

    /// Pull and take deliveries until a request fails, or until no webhook automation is left.
    async fn webhook_relay_pull_loop(
        &self,
        relay: &RelayHttp,
        credentials: &Credentials,
        url: &str,
        progressed: &mut bool,
    ) -> Result<(), RelayError> {
        // Deliveries a stopped otd wrote down but did not decide on.
        self.process_webhook_inbox().await;
        loop {
            self.flush_webhook_revocations(relay, credentials).await?;
            if !self.webhook_relay_needed().await? {
                return Ok(());
            }
            let pull = relay.pull(self.now()).await?;
            *progressed = true;
            self.webhook_relay.set_live(true, None);
            self.take_pull(relay, credentials, url, pull).await?;
            // Each delivery is written down and acknowledged: now decide what each one does. A
            // failure here is the store's, not the relay's, so it never drops the connection; the
            // deliveries stay pending and are decided on the next pass.
            self.process_webhook_inbox().await;
        }
    }

    /// Note the pull's counts, then write each delivery down and acknowledge it.
    async fn take_pull(
        &self,
        relay: &RelayHttp,
        credentials: &Credentials,
        url: &str,
        pull: Pull,
    ) -> Result<(), RelayError> {
        self.store
            .note_webhook_pull(pull.expired_total, pull.dropped_total, self.now())
            .await?;
        for delivery in pull.deliveries {
            let id = delivery.id;
            if let Some(new) = open_delivery(&credentials.seal_secret, delivery) {
                // Written before the relay is told to drop its copy; a repeat inserts nothing.
                self.store
                    .record_pulled_delivery(url, &credentials.account, &new, self.now())
                    .await?;
            } else {
                // Sealed to a key this otd no longer holds, or altered: it can never be read, and
                // keeping it at the relay would only make every pull return it.
                tracing::warn!(id, "a webhook delivery could not be opened and was dropped");
            }
            // A lost acknowledgement is harmless: the next pull returns it and the inbox ignores
            // the repeat.
            match relay.ack(id, self.now()).await {
                Ok(()) => {}
                Err(RelayError::NoAccount) => return Err(RelayError::NoAccount),
                Err(RelayError::Other(error)) => {
                    tracing::warn!(id, %error, "acknowledging a webhook delivery failed");
                }
            }
        }
        Ok(())
    }

    /// Tell the relay to stop accepting the tokens that were deleted or rotated away.
    async fn flush_webhook_revocations(
        &self,
        relay: &RelayHttp,
        credentials: &Credentials,
    ) -> Result<(), RelayError> {
        for revocation in self.store.pending_webhook_revocations().await? {
            // A token of an account that is gone died with it.
            if revocation.relay_endpoint_id == credentials.account {
                relay
                    .delete_token(&revocation.token_hash, self.now())
                    .await?;
            }
            self.store
                .complete_webhook_revocation(&revocation.token_hash)
                .await?;
        }
        Ok(())
    }

    /// otd's keys, made the first time and kept in the secret store. `None` when either is
    /// missing: the account is then lost.
    async fn webhook_relay_keys(&self) -> Result<Option<Keys>, String> {
        let read = async |name: &str| -> Result<Option<[u8; 32]>, String> {
            let name = self.folder_secrets.name(name);
            match ot_agents::secrets::get(&self.mcp.secrets, name).await {
                Ok(Some(value)) => Ok(from_hex(value.expose()).and_then(|b| b.try_into().ok())),
                Ok(None) => Ok(None),
                Err(SecretError::Unsupported) => Err(unsupported()),
                Err(err) => Err(format!("reading the webhook relay keys: {err}")),
            }
        };
        Ok(read(SIGN_SEED_REF).await?.zip(read(SEAL_SECRET_REF).await?))
    }

    /// otd's keys: the ones in the secret store, or new ones saved there.
    async fn webhook_relay_ensure_keys(&self) -> Result<Keys, RelayError> {
        if let Some(keys) = self.webhook_relay_keys().await.map_err(RelayError::Other)? {
            return Ok(keys);
        }
        let keys = (
            random::<32>().map_err(RelayError::Other)?,
            random::<32>().map_err(RelayError::Other)?,
        );
        for (name, key) in [(SIGN_SEED_REF, keys.0), (SEAL_SECRET_REF, keys.1)] {
            self.mcp
                .secrets
                .put(
                    &self.folder_secrets.name(name),
                    &SecretValue::new(to_hex(&key)),
                )
                .map_err(|err| match err {
                    SecretError::Unsupported => RelayError::Other(unsupported()),
                    err => RelayError::Other(format!("saving the webhook relay keys: {err}")),
                })?;
        }
        Ok(keys)
    }

    /// Give a webhook automation its endpoint without waiting for the relay: a new token and/or
    /// secret (an existing one is kept unless asked to change, or missing from the secret
    /// store), saved in the secret store, with the token's hash and the config in the store. A
    /// replaced token is queued for revoking, so the old URL stops at once: `otd` no longer maps
    /// it to an automation, and the relay is told on the connection's next pass (a restart of it
    /// registers the new token). Returns the URL when the token is new and the secret when it is.
    pub(crate) async fn issue_webhook_locally(
        &self,
        automation_id: AutomationId,
        config: WebhookConfig,
        new_token_wanted: bool,
        new_secret_wanted: bool,
    ) -> Result<(Option<String>, Option<String>), String> {
        let (sign_seed, _) = self
            .webhook_relay_ensure_keys()
            .await
            .map_err(RelayError::message)?;
        let account = account_id(&sign::public_key(&sign_seed));
        let existing = self
            .store
            .get_automation_webhook(automation_id)
            .await
            .map_err(|err| err.to_string())?;
        let same_account = existing
            .as_ref()
            .is_some_and(|endpoint| endpoint.relay_endpoint_id == account);
        let kept_token = if !new_token_wanted && same_account {
            self.webhook_secret(self.webhook_token_ref(automation_id))
                .await
        } else {
            None
        };
        let kept_secret = if !new_secret_wanted && same_account {
            self.webhook_secret(self.webhook_secret_ref(automation_id))
                .await
        } else {
            None
        };
        let token_is_new = kept_token.is_none();
        let secret_is_new = kept_secret.is_none();
        let token = match kept_token {
            Some(token) => token,
            None => new_token(&account, &random::<24>()?),
        };
        let secret = match kept_secret {
            Some(secret) => secret,
            None => to_hex(&random::<32>()?),
        };
        for (name, value, changed) in [
            (self.webhook_token_ref(automation_id), &token, token_is_new),
            (
                self.webhook_secret_ref(automation_id),
                &secret,
                secret_is_new,
            ),
        ] {
            if changed {
                self.mcp
                    .secrets
                    .put(&name, &SecretValue::new(value))
                    .map_err(|err| match err {
                        SecretError::Unsupported => unsupported(),
                        err => format!("saving a webhook secret: {err}"),
                    })?;
            }
        }
        self.store
            .set_automation_webhook(
                automation_id,
                NewWebhookEndpoint {
                    relay_endpoint_id: account,
                    token_hash: token_hash(&token),
                    secret_ref: self.webhook_secret_ref(automation_id),
                    config,
                },
                self.now(),
            )
            .await
            .map_err(|err| err.to_string())?;
        if token_is_new {
            // The relay learns the new token when the connection registers again.
            self.webhook_relay.changed.notify_one();
        }
        let (url, _) = self.webhook_relay.url();
        Ok((
            token_is_new.then(|| format!("{url}/h/{token}")),
            secret_is_new.then_some(secret),
        ))
    }

    /// The relay's base URL as the setting has it now, for the URLs shown to senders.
    pub(crate) fn webhook_relay_base_url(&self) -> String {
        self.webhook_relay.url().0
    }

    /// Make sure there is an account at the relay for these keys, and that every webhook automation
    /// has a token on it. `forced` says the relay refused the account.
    async fn webhook_relay_register(
        &self,
        http: &reqwest::Client,
        url: &str,
        forced: bool,
    ) -> Result<Credentials, RelayError> {
        let (sign_seed, seal_secret) = self.webhook_relay_ensure_keys().await?;
        let credentials = Credentials {
            account: account_id(&sign::public_key(&sign_seed)),
            sign_seed,
            seal_secret,
        };
        let relay = RelayHttp {
            http: http.clone(),
            base: url.to_owned(),
            sign_seed,
        };
        relay
            .register(&seal::public_key(&seal_secret), self.now())
            .await?;
        let previous = self.store.webhook_relay_account().await?;
        let known = previous
            .as_ref()
            .is_some_and(|p| p.account == credentials.account && p.url == url);
        let automations = self.store.webhook_automations().await?;
        if known && !forced {
            // The same account as before: make sure the relay still accepts every token.
            for (id, _) in &automations {
                if let Some(endpoint) = self.store.get_automation_webhook(*id).await? {
                    relay.put_token(&endpoint.token_hash, self.now()).await?;
                }
            }
        } else {
            // A new account, on a new relay or after the relay forgot it: nothing the old one
            // held works. Every URL changes, so every sender needs the new one, unless there was
            // never an old one.
            let flag = previous.is_some() || forced;
            for (id, name) in &automations {
                // The first registration there has been (the relay was not reached before): an
                // automation made meanwhile already shows a URL and secret of this account.
                if previous.is_none()
                    && !forced
                    && let Some(endpoint) = self.store.get_automation_webhook(*id).await?
                    && endpoint.relay_endpoint_id == credentials.account
                {
                    relay.put_token(&endpoint.token_hash, self.now()).await?;
                    continue;
                }
                self.issue_webhook_endpoint(&relay, &credentials, *id, flag)
                    .await
                    .map_err(|err| {
                        RelayError::Other(format!(
                            "issuing a new URL for {name}: {}",
                            err.message()
                        ))
                    })?;
            }
            // Last: a failure above leaves this undone, so the next attempt issues again.
            self.store
                .set_webhook_relay_account(&credentials.account, url, self.now())
                .await?;
        }
        Ok(credentials)
    }

    /// Give a webhook automation a new token and secret: the token is accepted at the relay first,
    /// then both are kept in the secret store and the store points at them. The old token is
    /// queued for revoking. `needs_sender_update` marks the automation as one whose sender must be
    /// told.
    async fn issue_webhook_endpoint(
        &self,
        relay: &RelayHttp,
        credentials: &Credentials,
        automation_id: AutomationId,
        needs_sender_update: bool,
    ) -> Result<(), RelayError> {
        let other = RelayError::Other;
        let token = new_token(&credentials.account, &random::<24>().map_err(other)?);
        let secret = to_hex(&random::<32>().map_err(RelayError::Other)?);
        let hash = token_hash(&token);
        relay.put_token(&hash, self.now()).await?;
        for (name, value) in [
            (self.webhook_token_ref(automation_id), &token),
            (self.webhook_secret_ref(automation_id), &secret),
        ] {
            self.mcp
                .secrets
                .put(&name, &SecretValue::new(value))
                .map_err(|err| RelayError::Other(format!("saving a webhook secret: {err}")))?;
        }
        let config = self
            .store
            .get_automation_webhook(automation_id)
            .await?
            .map(|endpoint| endpoint.config)
            .unwrap_or_default();
        self.store
            .set_automation_webhook(
                automation_id,
                NewWebhookEndpoint {
                    relay_endpoint_id: credentials.account.clone(),
                    token_hash: hash,
                    secret_ref: self.webhook_secret_ref(automation_id),
                    config,
                },
                self.now(),
            )
            .await?;
        if needs_sender_update {
            self.store
                .set_webhook_sender_update(automation_id, true)
                .await?;
        }
        Ok(())
    }
}

fn unsupported() -> String {
    "this platform has no secure secret store, so the webhook relay's keys cannot be kept \
     (they are saved in the macOS Keychain or Windows Credential Manager)"
        .to_owned()
}

/// A pulled delivery, opened: `None` when it is not sealed to `secret` or is not a request.
fn open_delivery(secret: &[u8; 32], delivery: PulledDelivery) -> Option<NewInboxDelivery> {
    let sealed = base64::engine::general_purpose::STANDARD
        .decode(&delivery.sealed)
        .ok()?;
    let plain = seal::open(secret, &sealed)?;
    serde_json::from_slice::<SealedRequest>(&plain).ok()?;
    Some(NewInboxDelivery {
        relay_delivery_id: delivery.id,
        token_hash: delivery.token_hash,
        received_at: UnixMillis(i64::try_from(delivery.received_at).unwrap_or(i64::MAX)),
        status: match delivery.status {
            ot_webhook_wire::DeliveryStatus::Accepted => "accepted",
            ot_webhook_wire::DeliveryStatus::TooLarge => "tooLarge",
            ot_webhook_wire::DeliveryStatus::RateLimited => "rateLimited",
        }
        .to_owned(),
        size: delivery.size,
        request: plain,
    })
}
