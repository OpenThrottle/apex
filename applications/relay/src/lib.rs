//! The relay Worker (plan 01a2a1cb, R2, amending ADR-15): a **blind splice**.
//!
//! `/o/<account>` is `otd`'s one outbound WebSocket; `/c/<account>` is a paired client. The
//! Durable Object for the account pipes the client's bytes to `otd` and back as multiplexed frames
//! and never reads them: client and `otd` run the same pinned TLS session inside the splice, so
//! all the relay sees is ciphertext, sizes and timing. It holds no secret. Everything it decides
//! (framing, the stream and byte caps, the 30 days of idleness) is `ot-relay-wire`, tested
//! natively; this file is only the Cloudflare glue and is built with `worker-build`.
//!
//! The same Worker also serves the webhook mailbox (`hooks.rs`, plan 01a2a1b8): `POST /h/<token>`
//! and otd's signed `/v1/...` calls, in a second Durable Object class, `Mailbox`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

mod hooks;

use futures_util::StreamExt;
use ot_relay_wire::{
    Accepted, Action, Challenge, Frame, Hello, Hub, IDLE_DAYS, account_id, challenge_message,
    from_hex, is_account_id, to_hex,
};
use worker::*;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let path = req.path();
    // The webhook mailbox (plan 01a2a1b8): `POST /h/<token>` from a sender, `/v1/...` from otd.
    if path.starts_with("/h/") || path.starts_with("/v1/") {
        let Some(account) = hooks::account_of(&path, req.headers()) else {
            return Response::error("not found", 404);
        };
        return env
            .durable_object("MAILBOX")?
            .id_from_name(&account)?
            .get_stub()?
            .fetch_with_request(req)
            .await;
    }
    let mut parts = path.trim_start_matches('/').splitn(2, '/');
    let (role, account) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if !matches!(role, "o" | "c") || !is_account_id(account) {
        return Response::error("not found", 404);
    }
    if req.headers().get("Upgrade")?.as_deref() != Some("websocket") {
        return Response::error("a WebSocket upgrade is required", 426);
    }
    let namespace = env.durable_object("ACCOUNT")?;
    namespace
        .id_from_name(account)?
        .get_stub()?
        .fetch_with_request(req)
        .await
}

fn now() -> u64 {
    Date::now().as_millis()
}

/// The shared, single-threaded state of one account.
struct Shared {
    hub: Hub,
    otd: Option<WebSocket>,
    clients: HashMap<u32, WebSocket>,
}

#[durable_object]
pub struct Account {
    state: State,
    shared: Rc<RefCell<Shared>>,
}

impl DurableObject for Account {
    fn new(state: State, _env: Env) -> Self {
        Self {
            state,
            shared: Rc::new(RefCell::new(Shared {
                hub: Hub::new(now()),
                otd: None,
                clients: HashMap::new(),
            })),
        }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let path = req.path();
        let account = path.rsplit('/').next().unwrap_or("").to_owned();
        let pair = WebSocketPair::new()?;
        let (client, server) = (pair.client, pair.server);
        server.accept()?;
        let shared = self.shared.clone();
        let storage = self.state.storage();
        if path.starts_with("/o/") {
            wasm_bindgen_futures::spawn_local(serve_otd(shared, storage, server, account));
        } else {
            wasm_bindgen_futures::spawn_local(serve_client(shared, server));
        }
        Response::from_websocket(client)
    }

    /// The idle sweep: an account `otd` has not been here for 30 days is forgotten.
    async fn alarm(&self) -> Result<Response> {
        let expired = self.shared.borrow().hub.expired(now());
        if expired {
            self.state.storage().delete_all().await?;
        } else {
            let at = now() + DAY_MS as u64;
            self.state.storage().set_alarm(at as i64).await?;
        }
        Response::ok("ok")
    }
}

/// Apply what the hub decided.
fn perform(shared: &Rc<RefCell<Shared>>, actions: Vec<Action>) {
    let mut shared = shared.borrow_mut();
    for action in actions {
        match action {
            Action::ToOtd(frame) => {
                if let Some(otd) = &shared.otd {
                    let _ = otd.send_with_bytes(frame.encode());
                }
            }
            Action::ToClient { stream, data } => {
                if let Some(client) = shared.clients.get(&stream) {
                    let _ = client.send_with_bytes(data);
                }
            }
            Action::CloseClient { stream, reason } => {
                if let Some(client) = shared.clients.remove(&stream) {
                    let _ = client.close(Some(1000), Some(reason));
                }
            }
        }
    }
}

/// `otd`'s socket: challenge it, then carry frames.
async fn serve_otd(
    shared: Rc<RefCell<Shared>>,
    storage: Storage,
    socket: WebSocket,
    account: String,
) {
    let Ok(mut events) = socket.events() else {
        return;
    };
    let mut nonce = [0u8; 32];
    if getrandom::fill(&mut nonce).is_err() {
        let _ = socket.close(Some(1011), Some("no randomness"));
        return;
    }
    let challenge = Challenge {
        challenge: to_hex(&nonce),
    };
    let _ = socket.send_with_str(serde_json::to_string(&challenge).unwrap_or_default());
    // The first message answers it.
    let hello = match events.next().await {
        Some(Ok(WebsocketEvent::Message(message))) => message
            .text()
            .and_then(|text| serde_json::from_str::<Hello>(&text).ok()),
        _ => None,
    };
    let verified = match hello {
        Some(hello) => verify(&storage, &account, &nonce, &hello).await,
        None => false,
    };
    if !verified {
        let _ = socket.close(Some(4001), Some("not this account's key"));
        return;
    }
    let _ = socket.send_with_str(serde_json::to_string(&Accepted { ok: true }).unwrap_or_default());
    let _ = storage.set_alarm((now() + DAY_MS as u64 * IDLE_DAYS) as i64).await;
    {
        let mut inner = shared.borrow_mut();
        if let Some(previous) = inner.otd.replace(socket.clone()) {
            let _ = previous.close(Some(4002), Some("replaced by a newer connection"));
        }
    }
    let actions = shared.borrow_mut().hub.otd_connected(now());
    perform(&shared, actions);
    while let Some(event) = events.next().await {
        match event {
            Ok(WebsocketEvent::Message(message)) => {
                if let Some(bytes) = message.bytes()
                    && let Ok(frame) = Frame::decode(&bytes)
                {
                    let actions = shared.borrow_mut().hub.otd_frame(frame, now());
                    perform(&shared, actions);
                }
            }
            Ok(WebsocketEvent::Close(_)) | Err(_) => break,
        }
    }
    // Only the socket that is still current takes the account offline.
    let current = shared.borrow().otd.as_ref() == Some(&socket);
    if current {
        shared.borrow_mut().otd = None;
        let actions = shared.borrow_mut().hub.otd_disconnected(now());
        perform(&shared, actions);
    }
}

/// Check `hello` against the account: its key hashes to the account, matches the key kept the
/// first time, and signed the nonce. The first valid key is kept (trust on first use).
async fn verify(storage: &Storage, account: &str, nonce: &[u8], hello: &Hello) -> bool {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let Some(key) = hello.key_for(account) else {
        return false;
    };
    debug_assert_eq!(account_id(&key), account);
    // No key kept: the account is new. A failed read refuses rather than trusting again.
    match storage.get::<String>("key").await {
        Ok(None) => {}
        Ok(Some(kept)) if kept == hello.public_key => {}
        _ => return false,
    }
    let (Ok(key_bytes), Some(signature)) = (<[u8; 32]>::try_from(key.as_slice()), from_hex(&hello.signature))
    else {
        return false;
    };
    let (Ok(key), Ok(signature)) = (
        VerifyingKey::from_bytes(&key_bytes),
        Signature::from_slice(&signature),
    ) else {
        return false;
    };
    if key
        .verify(&challenge_message(account, nonce), &signature)
        .is_err()
    {
        return false;
    }
    let _ = storage.put("key", hello.public_key.clone()).await;
    true
}

/// A client's socket: its binary messages are TLS bytes, carried as they are.
async fn serve_client(shared: Rc<RefCell<Shared>>, socket: WebSocket) {
    let Ok(mut events) = socket.events() else {
        return;
    };
    let opened = shared.borrow_mut().hub.client_open(now());
    let stream = match opened {
        Ok((stream, actions)) => {
            shared.borrow_mut().clients.insert(stream, socket.clone());
            perform(&shared, actions);
            stream
        }
        Err(refusal) => {
            let _ = socket.close(Some(4003), Some(refusal.reason()));
            return;
        }
    };
    while let Some(event) = events.next().await {
        match event {
            Ok(WebsocketEvent::Message(message)) => {
                if let Some(bytes) = message.bytes() {
                    let actions = shared.borrow_mut().hub.client_data(stream, &bytes, now());
                    perform(&shared, actions);
                }
            }
            Ok(WebsocketEvent::Close(_)) | Err(_) => break,
        }
    }
    shared.borrow_mut().clients.remove(&stream);
    let actions = shared.borrow_mut().hub.client_closed(stream);
    perform(&shared, actions);
}
