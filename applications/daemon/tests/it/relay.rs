//! The relay route (plan 01a2a1cb, R2), against a real `otd` and an in-process stand-in for the
//! relay's Durable Object. The stand-in is built on the same `ot-relay-wire` hub the Worker uses and,
//! like it, only frames and counts bytes.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::bail;
use futures_util::{SinkExt as _, StreamExt as _};
use ot_client::{ConnectError, OtApiClient, RelayUpdate};
use ot_relay_wire::{
    Accepted, Action, Challenge, Frame, Hello, Hub, challenge_message, from_hex, to_hex,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::common::{Daemon, PATIENCE, Timing};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

type Outbox = mpsc::UnboundedSender<Message>;

struct Shared {
    hub: Hub,
    otd: Option<Outbox>,
    clients: HashMap<u32, Outbox>,
}

/// The stand-in relay: accepts `otd` on `/o/<account>` and clients on `/c/<account>`.
struct StandIn {
    addr: SocketAddr,
    /// Connections accepted, of any kind.
    accepted: Arc<AtomicUsize>,
    /// Every byte a client sent to the relay, as the relay saw it.
    seen: Arc<Mutex<Vec<u8>>>,
}

impl StandIn {
    async fn start() -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let accepted = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let shared = Arc::new(Mutex::new(Shared {
            hub: Hub::new(0),
            otd: None,
            clients: HashMap::new(),
        }));
        let (counter, record) = (accepted.clone(), seen.clone());
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(connection(socket, shared.clone(), record.clone(), started));
            }
        });
        Ok(Self {
            addr,
            accepted,
            seen,
        })
    }

    fn url(&self) -> String {
        format!("ws://{}", self.addr)
    }
}

fn now(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Do what the hub decided. Bytes are passed on as they are.
fn perform(shared: &Mutex<Shared>, actions: Vec<Action>) {
    let mut shared = shared.lock().expect("lock");
    for action in actions {
        match action {
            Action::ToOtd(frame) => {
                if let Some(otd) = &shared.otd {
                    let _ = otd.send(Message::binary(frame.encode()));
                }
            }
            Action::ToClient { stream, data } => {
                if let Some(client) = shared.clients.get(&stream) {
                    let _ = client.send(Message::binary(data));
                }
            }
            Action::CloseClient { stream, .. } => {
                if let Some(client) = shared.clients.remove(&stream) {
                    let _ = client.send(Message::Close(None));
                }
            }
        }
    }
}

async fn connection(
    socket: TcpStream,
    shared: Arc<Mutex<Shared>>,
    seen: Arc<Mutex<Vec<u8>>>,
    started: Instant,
) {
    let mut path = String::new();
    #[allow(clippy::result_large_err)]
    let callback = |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                    response| {
        request.uri().path().clone_into(&mut path);
        Ok(response)
    };
    let Ok(ws) = tokio_tungstenite::accept_hdr_async(socket, callback).await else {
        return;
    };
    let mut parts = path.trim_start_matches('/').splitn(2, '/');
    let (role, account) = (
        parts.next().unwrap_or("").to_owned(),
        parts.next().unwrap_or("").to_owned(),
    );
    let (mut sink, mut incoming) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });
    if role == "o" {
        // Challenge `otd`, and check that it holds the account's key.
        let nonce = [0x42u8; 32];
        let challenge = serde_json::to_string(&Challenge {
            challenge: to_hex(&nonce),
        })
        .expect("json");
        let _ = tx.send(Message::text(challenge));
        let Some(Ok(Message::Text(text))) = incoming.next().await else {
            return;
        };
        let Ok(hello) = serde_json::from_str::<Hello>(&text) else {
            return;
        };
        let signed = hello.key_for(&account).is_some_and(|key| {
            from_hex(&hello.signature).is_some_and(|signature| {
                ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
                    .verify(&challenge_message(&account, &nonce), &signature)
                    .is_ok()
            })
        });
        if !signed {
            let _ = tx.send(Message::Close(None));
            return;
        }
        let _ = tx.send(Message::text(
            serde_json::to_string(&Accepted { ok: true }).expect("json"),
        ));
        shared.lock().expect("lock").otd = Some(tx.clone());
        let actions = shared.lock().expect("lock").hub.otd_connected(now(started));
        perform(&shared, actions);
        while let Some(Ok(message)) = incoming.next().await {
            if let Message::Binary(bytes) = message
                && let Ok(frame) = Frame::decode(&bytes)
            {
                let actions = shared
                    .lock()
                    .expect("lock")
                    .hub
                    .otd_frame(frame, now(started));
                perform(&shared, actions);
            }
        }
        shared.lock().expect("lock").otd = None;
        let actions = shared
            .lock()
            .expect("lock")
            .hub
            .otd_disconnected(now(started));
        perform(&shared, actions);
    } else {
        let opened = shared.lock().expect("lock").hub.client_open(now(started));
        let Ok((stream, actions)) = opened else {
            let _ = tx.send(Message::Close(None));
            return;
        };
        shared.lock().expect("lock").clients.insert(stream, tx);
        perform(&shared, actions);
        while let Some(Ok(message)) = incoming.next().await {
            if let Message::Binary(bytes) = message {
                seen.lock().expect("lock").extend_from_slice(&bytes);
                let actions =
                    shared
                        .lock()
                        .expect("lock")
                        .hub
                        .client_data(stream, &bytes, now(started));
                perform(&shared, actions);
            }
        }
        shared.lock().expect("lock").clients.remove(&stream);
        let actions = shared.lock().expect("lock").hub.client_closed(stream);
        perform(&shared, actions);
    }
    writer.abort();
}

/// Wait until `otd` says it is connected to the relay.
async fn connected(otd: &Daemon) -> anyhow::Result<ot_client::RelayAccess> {
    let unix = otd.unix().await?;
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = unix.relay_get().await?;
        if status.connected {
            return Ok(status);
        }
        if Instant::now() > deadline {
            bail!("otd never connected to the relay: {status:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn other_fingerprint(real: &str) -> String {
    let mut other: Vec<char> = real.chars().collect();
    other[0] = if other[0] == '0' { '1' } else { '0' };
    other.into_iter().collect()
}

/// A client completes pinned TLS and auth with `otd` through the relay; a wrong fingerprint and a
/// wrong token are refused as on the LAN; and the relay sees none of the plaintext.
#[tokio::test]
async fn a_client_reaches_otd_through_the_relay_pinned_and_authenticated() -> anyhow::Result<()> {
    use ot_app_core::client::{Connector as _, RemoteConnector};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let paired = otd.pair("phone").await?;
    let relay = StandIn::start().await?;

    let unix = otd.unix().await?;
    let off = unix.relay_get().await?;
    assert!(!off.enabled && !off.connected, "off by default: {off:?}");
    let set = unix
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: Some(relay.url()),
        })
        .await?;
    let address = set.address.clone().expect("the relay address");
    assert!(
        address.starts_with(&format!("{}/c/", relay.url())),
        "{address}"
    );
    connected(&otd).await?;

    // Pinned TLS, then the token, through the splice.
    let (client, attempt) =
        ot_client::connect_relay_traced(&address, &otd.fingerprint, &paired.token).await;
    let client = client.map_err(|err| anyhow::anyhow!("{err}: {attempt:?}"))?;
    client.endpoints_get().await?;

    // A wrong fingerprint is refused, as on the LAN.
    let (wrong, _) = ot_client::connect_relay_traced(
        &address,
        &other_fingerprint(&otd.fingerprint),
        &paired.token,
    )
    .await;
    assert!(matches!(wrong, Err(ConnectError::Tls(..))), "{wrong:?}");
    // A wrong token reaches otd and is refused by it.
    let (revoked, _) = ot_client::connect_relay_traced(
        &address,
        &otd.fingerprint,
        &format!("{}.{}", paired.device.id, "0".repeat(64)),
    )
    .await;
    assert!(revoked.is_err_and(|err| err.is_unauthorized()));

    // The relay carried bytes, and not one of them was the token.
    {
        let seen = relay.seen.lock().expect("lock");
        assert!(seen.len() > 100, "the relay carried the handshake");
        let needle = paired.token.as_bytes();
        assert!(
            !seen.windows(needle.len()).any(|window| window == needle),
            "the token crossed the relay in the clear"
        );
    }

    // LAN clients are told about the route, and the connector takes it as a route of its own.
    let listed = otd.tcp_as(&paired.token).await?.endpoints_get().await?;
    assert!(
        listed
            .endpoints
            .iter()
            .any(|e| e.kind == ot_client::EndpointKind::Relay && e.address == address),
        "{listed:?}"
    );
    let connector = RemoteConnector::new(
        vec![address.clone()],
        otd.fingerprint.clone(),
        paired.token.clone(),
        None,
    );
    let _client = connector
        .connect()
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    assert_eq!(connector.route(), Some(ot_client::route::RouteKind::Relay));

    // Turning it off drops the connection, and nothing can dial in any more.
    let status = unix
        .relay_set(RelayUpdate {
            enabled: Some(false),
            url: None,
        })
        .await?;
    assert!(!status.connected && status.address.is_none());
    let (gone, _) =
        ot_client::connect_relay_traced(&address, &otd.fingerprint, &paired.token).await;
    assert!(gone.is_err());
    Ok(())
}

/// With the setting off, `otd` opens no relay connection, even with a relay URL saved.
#[tokio::test]
async fn with_the_setting_off_otd_opens_no_relay_connection() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let relay = StandIn::start().await?;
    std::fs::write(
        dir.path().join("relay.json"),
        serde_json::json!({"enabled": false, "url": relay.url()}).to_string(),
    )?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(relay.accepted.load(Ordering::SeqCst), 0);
    let status = otd.unix().await?.relay_get().await?;
    assert!(!status.enabled && !status.connected);

    // On, it connects; and a saved "on" connects by itself at the next start.
    otd.unix()
        .await?
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: None,
        })
        .await?;
    connected(&otd).await?;
    assert!(relay.accepted.load(Ordering::SeqCst) >= 1);
    drop(otd);
    let again = Daemon::start(dir.path(), TIMING).await?;
    connected(&again).await?;
    Ok(())
}

/// A relay address that is not `wss://` (or loopback `ws://`) is refused.
#[tokio::test]
async fn a_plain_ws_relay_that_is_not_local_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let err = otd
        .unix()
        .await?
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: Some("ws://relay.example.com".to_owned()),
        })
        .await
        .expect_err("refused");
    assert!(err.to_string().contains("wss://"), "{err}");
    let err = otd
        .unix()
        .await?
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: None,
        })
        .await
        .expect_err("needs an address");
    assert!(err.to_string().contains("address"), "{err}");
    Ok(())
}

/// A device asks to be let in by a code with the relay as its only route (plan 01a2a1cb, R4 and
/// R2), is approved from the Mac, and then connects through the relay with its token.
#[tokio::test]
async fn a_device_asks_for_access_by_code_through_the_relay_alone() -> anyhow::Result<()> {
    use ot_client::access::{await_access, request_access};
    use ot_client::domain::DevicePreset;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let relay = StandIn::start().await?;
    let unix = otd.unix().await?;
    let set = unix
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: Some(relay.url()),
        })
        .await?;
    let address = set.address.clone().expect("the relay address");
    connected(&otd).await?;

    let requested = request_access(&address, "far away iPad").await?;
    assert_eq!(requested.fingerprint, otd.fingerprint);
    let waiter = {
        let (address, requested) = (address.clone(), requested.clone());
        tokio::spawn(
            async move { await_access(&address, &requested, Duration::from_millis(50)).await },
        )
    };
    let approved = unix
        .pairing_approve(
            requested.ticket.code.clone(),
            Some(DevicePreset::Standard.scopes()),
        )
        .await?;
    let paired = tokio::time::timeout(Duration::from_secs(10), waiter)
        .await??
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    assert_eq!(paired.device.id, approved.id);
    let (client, attempt) =
        ot_client::connect_relay_traced(&address, &otd.fingerprint, &paired.token).await;
    client.map_err(|err| anyhow::anyhow!("{err}: {attempt:?}"))?;
    Ok(())
}

/// The trace names the relay stage that failed: the relay down, or the Mac not connected to it.
#[tokio::test]
async fn the_trace_names_the_relay_stage_that_failed() -> anyhow::Result<()> {
    use ot_client::{Cause, Stage};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let paired = otd.pair("phone").await?;
    let relay = StandIn::start().await?;
    let unix = otd.unix().await?;
    let set = unix
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: Some(relay.url()),
        })
        .await?;
    let address = set.address.clone().expect("the relay address");
    connected(&otd).await?;

    // Everything up: every stage passes, in order.
    let (client, attempt) =
        ot_client::connect_relay_traced(&address, &otd.fingerprint, &paired.token).await;
    client.map_err(|err| anyhow::anyhow!("{err}"))?;
    let stages: Vec<_> = attempt.stages.iter().map(|s| s.stage).collect();
    assert_eq!(
        stages,
        [Stage::Relay, Stage::RelayPeer, Stage::Tls, Stage::Auth]
    );

    // The Mac switched the relay off: the relay is up, but has nobody to splice to.
    unix.relay_set(RelayUpdate {
        enabled: Some(false),
        url: None,
    })
    .await?;
    let deadline = Instant::now() + PATIENCE;
    let attempt = loop {
        let (result, attempt) =
            ot_client::connect_relay_traced(&address, &otd.fingerprint, &paired.token).await;
        if result.is_err() {
            break attempt;
        }
        if Instant::now() > deadline {
            bail!("the relay kept carrying a switched-off Mac");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let (record, failure) = attempt.failure().expect("it failed");
    assert_eq!(record.stage, Stage::RelayPeer, "{attempt:?}");
    assert_eq!(failure.cause, Cause::Unreachable);

    // The relay itself is down.
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?
    };
    let (result, attempt) = ot_client::connect_relay_traced(
        &format!("ws://{dead}/c/{}", "0".repeat(32)),
        &otd.fingerprint,
        &paired.token,
    )
    .await;
    assert!(result.is_err());
    let (record, _) = attempt.failure().expect("it failed");
    assert_eq!(record.stage, Stage::Relay, "{attempt:?}");
    Ok(())
}

/// With no LAN route a client runs over the relay, and moves back to the LAN once it is listed.
#[tokio::test]
async fn a_client_runs_over_the_relay_and_fails_back_to_the_lan() -> anyhow::Result<()> {
    use ot_app_core::client::{Connector as _, RemoteConnector};
    use ot_client::route::RouteKind;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let paired = otd.pair("phone").await?;
    let relay = StandIn::start().await?;
    let unix = otd.unix().await?;
    let set = unix
        .relay_set(RelayUpdate {
            enabled: Some(true),
            url: Some(relay.url()),
        })
        .await?;
    let address = set.address.clone().expect("the relay address");
    connected(&otd).await?;

    // The phone left home: its stored LAN address answers nothing.
    let dead = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?.to_string()
    };
    let connector = RemoteConnector::new(
        vec![dead.clone(), address.clone()],
        otd.fingerprint.clone(),
        paired.token.clone(),
        None,
    );
    let _client = connector
        .connect()
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    assert_eq!(connector.route(), Some(RouteKind::Relay));
    // Connecting taught it the Mac's current addresses, the LAN one among them: back it goes.
    let mut back = None;
    for _ in 0..20 {
        back = connector.failback().await;
        if back.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(back.is_some(), "it never failed back");
    assert_ne!(connector.route(), Some(RouteKind::Relay));
    Ok(())
}
