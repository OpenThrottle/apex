//! Phone pairing and the TCP+TLS transport (ADR-10, ADR-15), against a real `otd`.

use crate::common;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use anyhow::{Context, bail};
use ot_client::{ConnectError, OtApiClient, PairingPayload, codes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

#[cfg(unix)]
fn mode(path: &std::path::Path) -> anyhow::Result<Option<u32>> {
    Ok(ot_platform::files::mode(&std::fs::metadata(path)?))
}

/// A fingerprint that is well formed but is not the daemon's.
fn other_fingerprint(real: &str) -> String {
    let mut other: Vec<char> = real.chars().collect();
    other[0] = if other[0] == '0' { '1' } else { '0' };
    other.into_iter().collect()
}

/// A client paired with one address learns the others on its next connect (plan 01a2a1cb, R7):
/// the daemon advertises a tailnet address, and the client keeps it, in memory and in its file.
#[tokio::test]
async fn a_client_learns_new_addresses_when_it_connects() -> anyhow::Result<()> {
    use ot_app_core::client::{Connector as _, RemoteConnector};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), TIMING, &["--advertise", "100.64.0.9:7420"]).await?;
    let paired = otd.pair("phone").await?;
    let file = dir.path().join("remote.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "token": paired.token,
            "deviceId": paired.device.id.to_string(),
            "deviceName": "phone",
            "fingerprint": otd.fingerprint,
            "addresses": [otd.tcp.to_string()],
        })
        .to_string(),
    )?;
    ot_platform::files::set_mode(&file, 0o600)?;

    let connector = RemoteConnector::new(
        vec![otd.tcp.to_string()],
        otd.fingerprint.clone(),
        paired.token.clone(),
        Some(file.clone()),
    );
    let _client = connector
        .connect()
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    let expected = ["100.64.0.9:7420".to_owned(), otd.tcp.to_string()];
    assert_eq!(connector.addresses(), expected);
    let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
    assert_eq!(stored["addresses"], serde_json::json!(expected));
    assert_eq!(stored["token"], paired.token.as_str());

    // `endpoints.get` says what each address is, to a phone with the `read` scope.
    let answer = otd.tcp_as(&paired.token).await?.endpoints_get().await?;
    assert_eq!(answer.endpoints[0].kind, ot_client::EndpointKind::Tailscale);
    Ok(())
}

/// A first route that accepts the connection and never answers costs the stagger, not a connect
/// timeout: the second route wins, and so does pairing over it (plan 01a2a1cb, R7).
#[tokio::test]
async fn a_stalled_first_route_costs_the_stagger_not_a_timeout() -> anyhow::Result<()> {
    use ot_app_core::client::{Connector as _, RemoteConnector};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let paired = otd.pair("phone").await?;
    let stalled = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let dead = stalled.local_addr()?.to_string();
    let _hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = stalled.accept().await {
            held.push(socket);
        }
    });

    let connector = RemoteConnector::new(
        vec![dead.clone(), otd.tcp.to_string()],
        otd.fingerprint.clone(),
        paired.token.clone(),
        None,
    );
    let started = std::time::Instant::now();
    let _client = connector
        .connect()
        .await
        .map_err(|f| anyhow::anyhow!("{f:?}"))?;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(connector.route(), Some(ot_client::route::RouteKind::Lan));
    // The stalled route did not finish, so only the winner is on record.
    let attempts = connector.attempts();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].address, otd.tcp.to_string());

    // Pairing races the same way.
    let invite = otd.unix().await?.pairing_begin(None).await?;
    let mut payload = PairingPayload::parse(&invite.payload)?;
    payload.addresses.insert(0, dead);
    payload.kinds.clear();
    let started = std::time::Instant::now();
    let event = ot_app_core::pairing::complete(ot_app_core::pairing::Effect::Complete {
        payload,
        device_name: "tablet".to_owned(),
    })
    .await;
    assert!(
        matches!(event, ot_app_core::pairing::Event::Succeeded(_)),
        "{event:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    Ok(())
}

#[tokio::test]
async fn the_whole_flow_pairs_lists_and_authenticates() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;

    let invite = local.pairing_begin(None).await?;
    let payload = PairingPayload::parse(&invite.payload)?;
    assert_eq!(payload.fingerprint, otd.fingerprint);
    assert_eq!(payload.addresses, [otd.tcp.to_string()]);
    assert!(invite.expires_at.0 > ot_client::domain::UnixMillis::now().0);

    let paired = otd.complete(&invite.payload, "Matt's iPhone").await?;
    assert_eq!(paired.device.name, "Matt's iPhone");

    let devices = local.device_list().await?;
    assert_eq!(devices, std::slice::from_ref(&paired.device));
    let info = local.system_info().await?;
    assert_eq!(info.paired_devices.count, 1);
    assert!(info.paired_devices.supported);

    // The token works on any new connection, subscriptions included.
    let phone = otd.tcp_as(&paired.token).await?;
    assert_eq!(phone.ping().await?, "pong");
    assert!(
        phone
            .plan_page(None, None, None, None, None, None, None, None)
            .await?
            .page
            .items
            .is_empty()
    );
    let mut changes = phone.task_subscribe_status(None, None).await?;
    let _ = tokio::time::timeout(Duration::from_millis(50), changes.next()).await;

    // It was seen just now.
    let seen = local.device_list().await?;
    assert!(seen[0].last_seen_at.is_some(), "{seen:?}");

    // Only the hash of the token is stored: the secret half appears nowhere in the database files.
    let secret = paired.token.split_once('.').context("token shape")?.1;
    for file in ["otd.db", "otd.db-wal"] {
        if let Ok(bytes) = std::fs::read(dir.path().join(file)) {
            let hay = String::from_utf8_lossy(&bytes);
            assert!(
                !hay.contains(secret),
                "the token secret is stored in {file}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_client_pinned_to_another_fingerprint_fails_the_handshake() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let wrong = other_fingerprint(&otd.fingerprint);
    let addr = otd.tcp.to_string();

    // The pairing path and an authenticated connection are both pinned.
    let pairing = ot_client::connect_pairing(&addr, &wrong).await;
    assert!(
        matches!(&pairing, Err(ConnectError::Tls(_, err)) if err.to_string().contains("pinned")),
        "{pairing:?}"
    );
    let (token_a, _) = (otd.pair("a").await?.token, ());
    let authed = ot_client::connect_tcp(&addr, &wrong, &token_a).await;
    assert!(matches!(authed, Err(ConnectError::Tls(..))), "{authed:?}");

    // The right fingerprint, in the colon-separated upper-case form tools print, works.
    let colons = otd
        .fingerprint
        .as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(":");
    let ok = ot_client::connect_tcp(&addr, &colons, &token_a).await?;
    assert_eq!(ok.ping().await?, "pong");
    // A malformed pin is refused before anything is sent.
    assert!(matches!(
        ot_client::connect_pairing(&addr, "abc").await,
        Err(ConnectError::Fingerprint(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_device_may_do_only_what_its_scopes_allow_and_a_change_drops_its_connections()
-> anyhow::Result<()> {
    use ot_client::domain::DevicePreset;
    const METHOD_NOT_FOUND: i32 = -32601;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;

    // A pairing code made for a Read-only device pairs one.
    let invite = local
        .pairing_begin(Some(DevicePreset::ReadOnly.scopes()))
        .await?;
    let paired = otd.complete(&invite.payload, "tablet").await?;
    assert_eq!(paired.device.scopes, DevicePreset::ReadOnly.scopes());
    // With no scopes asked for, a device is Full.
    let full = otd.pair("laptop").await?;
    assert_eq!(full.device.scopes, DevicePreset::Full.scopes());

    let read_only = otd.tcp_as(&paired.token).await?;
    assert_eq!(read_only.ping().await?, "pong");
    assert!(
        read_only
            .plan_page(None, None, None, None, None, None, None, None)
            .await
            .is_ok()
    );
    let refused = read_only.terminals_list().await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    let refused = read_only
        .chat_send(None, "hello".to_owned(), None, None, None)
        .await
        .map(drop);
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // Standard: still no terminals, and no settings or devices.
    let changed = local
        .device_set_scopes(paired.device.id, DevicePreset::Standard.scopes())
        .await?;
    assert_eq!(changed.scopes.preset(), Some(DevicePreset::Standard));
    // The open connection was dropped; the token still works on a new one.
    let mut closed = false;
    for _ in 0..50 {
        if read_only.ping().await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        closed,
        "the device's connection survived a change of its scopes"
    );
    let standard = otd.tcp_as(&paired.token).await?;
    let refused = standard.terminals_list().await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    let refused = standard
        .device_set_scopes(paired.device.id, DevicePreset::Full.scopes())
        .await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // The list says so.
    let listed = local.device_list().await?;
    assert!(
        listed
            .iter()
            .any(|d| d.id == paired.device.id && d.scopes.preset() == Some(DevicePreset::Standard))
    );
    Ok(())
}

#[tokio::test]
async fn a_revoked_device_stops_working_at_once_on_open_and_new_connections() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let paired = otd.pair("phone").await?;
    let open = otd.tcp_as(&paired.token).await?;
    assert_eq!(open.ping().await?, "pong");

    local.device_revoke(paired.device.id).await?;

    // A new connection is refused at the upgrade.
    let refused =
        ot_client::connect_tcp(&otd.tcp.to_string(), &otd.fingerprint, &paired.token).await;
    assert!(
        matches!(&refused, Err(err) if err.is_unauthorized()),
        "{refused:?}"
    );
    // The connection that was already open is closed.
    let mut closed = false;
    for _ in 0..50 {
        if open.ping().await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(closed, "the revoked device's open connection kept working");

    assert!(local.device_list().await?.is_empty());
    assert_eq!(local.system_info().await?.paired_devices.count, 0);
    // Revoking again says it is gone.
    let again = local.device_revoke(paired.device.id).await;
    assert!(is_code(&again, codes::NOT_FOUND), "{again:?}");
    Ok(())
}

#[tokio::test]
async fn a_token_works_only_for_its_own_device() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let a = otd.pair("phone A").await?;
    let b = otd.pair("phone B").await?;
    let as_a = otd.tcp_as(&a.token).await?;

    // A phone sees only itself.
    let seen: Vec<_> = as_a.device_list().await?.iter().map(|d| d.id).collect();
    assert_eq!(seen, [a.device.id]);
    // It cannot revoke another device, and B is unharmed.
    let attempt = as_a.device_revoke(b.device.id).await;
    assert!(is_code(&attempt, codes::FORBIDDEN), "{attempt:?}");
    let as_b = otd.tcp_as(&b.token).await?;
    assert_eq!(as_b.ping().await?, "pong");
    // Nor start a pairing, nor stop the daemon.
    assert!(is_code(&as_a.pairing_begin(None).await, codes::FORBIDDEN));
    assert!(is_code(&as_a.system_shutdown().await, codes::FORBIDDEN));

    // A's secret under B's id, or B's secret under A's id, authenticates as neither.
    let secret_a = a.token.split_once('.').context("shape")?.1;
    let secret_b = b.token.split_once('.').context("shape")?.1;
    for forged in [
        format!("{}.{secret_a}", b.device.id),
        format!("{}.{secret_b}", a.device.id),
    ] {
        let result = ot_client::connect_tcp(&otd.tcp.to_string(), &otd.fingerprint, &forged).await;
        assert!(
            matches!(&result, Err(err) if err.is_unauthorized()),
            "{result:?}"
        );
    }

    // A may revoke itself, and only A is affected.
    as_a.device_revoke(a.device.id).await?;
    let left: Vec<_> = otd
        .unix()
        .await?
        .device_list()
        .await?
        .iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(left, [b.device.id]);
    assert_eq!(as_b.ping().await?, "pong");
    Ok(())
}

#[tokio::test]
async fn a_pairing_secret_works_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let invite = otd.unix().await?.pairing_begin(None).await?;
    otd.complete(&invite.payload, "first").await?;
    let reused = otd.complete(&invite.payload, "second").await;
    let err = reused.err().context("a reused secret was accepted")?;
    assert!(
        err.to_string().contains("invalid or has expired"),
        "{err:#}"
    );
    assert_eq!(otd.unix().await?.device_list().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_expired_pairing_secret_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(dir.path(), TIMING, &["--pairing-ttl-ms", "100"]).await?;
    let invite = otd.unix().await?.pairing_begin(None).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let late = otd.complete(&invite.payload, "late").await;
    let err = late.err().context("an expired secret was accepted")?;
    assert!(
        err.to_string().contains("invalid or has expired"),
        "{err:#}"
    );
    assert!(otd.unix().await?.device_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn guessing_secrets_locks_pairing_out() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let invite = otd.unix().await?.pairing_begin(None).await?;
    let payload = PairingPayload::parse(&invite.payload)?;
    let pairing = ot_client::connect_pairing(&otd.tcp.to_string(), &otd.fingerprint).await?;
    for _ in 0..5 {
        let guess = pairing
            .pairing_complete("00".repeat(32), "guesser".to_owned())
            .await;
        assert!(is_code(&guess, codes::INVALID), "{guess:?}");
    }
    // The real secret no longer works either: the lockout dropped it.
    let real = pairing
        .pairing_complete(payload.secret, "owner".to_owned())
        .await;
    assert!(is_code(&real, codes::FORBIDDEN), "{real:?}");
    assert!(otd.unix().await?.device_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn tcp_without_a_valid_token_reaches_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let addr = otd.tcp.to_string();

    // No token, a malformed one, and a well-formed one nobody holds.
    let unknown = format!(
        "{}.{}",
        ot_client::domain::DeviceId::new_v7(),
        "ab".repeat(32)
    );
    for token in ["", "garbage", unknown.as_str()] {
        let result = ot_client::connect_tcp(&addr, &otd.fingerprint, token).await;
        assert!(
            matches!(&result, Err(err) if err.is_unauthorized()),
            "{token:?}: {result:?}"
        );
    }

    // The pairing path can complete a pairing and nothing else.
    let pairing = ot_client::connect_pairing(&addr, &otd.fingerprint).await?;
    for result in [
        pairing
            .plan_page(None, None, None, None, None, None, None, None)
            .await
            .map(drop),
        pairing.system_info().await.map(drop),
        pairing.device_list().await.map(drop),
        pairing.pairing_begin(None).await.map(drop),
    ] {
        assert!(
            matches!(&result, Err(ot_client::ClientError::Call(e)) if e.code() == -32601),
            "{result:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn plain_text_on_the_tcp_port_gets_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let mut raw = tokio::net::TcpStream::connect(otd.tcp).await?;
    raw.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
        .await?;
    let mut reply = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), raw.read_to_end(&mut reply)).await;
    if let Ok(Ok(_)) | Ok(Err(_)) = read {
        assert!(
            !String::from_utf8_lossy(&reply).contains("HTTP/1.1"),
            "answered plain HTTP on the TLS port"
        );
    } else {
        bail!("the connection was left open");
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn the_socket_is_owner_only_and_the_tls_key_is_private() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    assert_eq!(
        mode(&otd.socket)?,
        Some(0o600),
        "the Unix socket must be 0600"
    );
    assert_eq!(mode(&dir.path().join("tls/key.pem"))?, Some(0o600));
    assert_eq!(mode(&dir.path().join("tls"))?, Some(0o700));

    // The certificate is kept: a restart presents the same fingerprint, so phones stay paired.
    let fingerprint = otd.fingerprint.clone();
    otd.kill9().await?;
    let again = Daemon::start(dir.path(), TIMING).await?;
    assert_eq!(again.fingerprint, fingerprint);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_data_folder_the_daemon_creates_is_private() -> anyhow::Result<()> {
    // A folder the daemon creates is 0700.
    let root = tempfile::tempdir()?;
    let fresh = root.path().join("fresh/data");
    let otd = Daemon::start(&fresh, TIMING).await?;
    assert_eq!(
        mode(&fresh)?.map(|mode| mode & 0o077),
        Some(0),
        "the data folder is accessible to others"
    );
    assert_eq!(mode(&fresh.join("tls"))?.map(|mode| mode & 0o077), Some(0));
    drop(otd);
    Ok(())
}

/// Start `otd` under `umask 022` with `HOME` at `home`, without TCP, and wait for its ready line.
/// `db` of `None` leaves the database at its default place under `home`. Returns the child, with
/// stderr piped for the caller to read once it is killed.
#[cfg(unix)]
async fn spawn_with_umask_022(
    home: &std::path::Path,
    db: Option<&std::path::Path>,
) -> anyhow::Result<tokio::process::Child> {
    let mut command = tokio::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(r#"umask 022; exec "$0" "$@""#)
        .arg(env!("CARGO_BIN_EXE_otd"))
        .env("HOME", home)
        .env("OTD_SIGN_IN", "off")
        .env_remove("OTD_DB")
        .env_remove("OTD_SOCKET")
        .arg("--socket")
        .arg(home.join("otd.sock"))
        .arg("--model-dir")
        .arg(home.join("no-model"))
        .env("RUST_LOG", "warn")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(db) = db {
        command.arg("--db").arg(db);
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().context("stdout")?;
    let mut lines = tokio::io::BufReader::new(stdout);
    let mut ready = String::new();
    tokio::time::timeout(
        Duration::from_secs(30),
        tokio::io::AsyncBufReadExt::read_line(&mut lines, &mut ready),
    )
    .await
    .context("otd never printed its ready line")??;
    anyhow::ensure!(!ready.is_empty(), "otd exited before it was ready");
    Ok(child)
}

#[cfg(unix)]
#[tokio::test]
async fn the_default_data_folder_is_private_under_a_loose_umask() -> anyhow::Result<()> {
    // Under umask 022 a plain `create_dir` would give 0755; the default folder must come out 0700.
    let home = tempfile::tempdir()?;
    let data = ot_client::domain::data_dir(home.path());
    assert!(!data.exists());
    let mut child = spawn_with_umask_022(home.path(), None).await?;
    assert_eq!(
        mode(&data)?,
        Some(0o700),
        "the default data folder must be 0700"
    );
    child.kill().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_shared_custom_data_folder_is_left_alone_with_the_command_to_fix_it() -> anyhow::Result<()>
{
    let home = tempfile::tempdir()?;
    let custom = home.path().join("custom");
    std::fs::create_dir(&custom)?;
    ot_platform::files::set_mode(&custom, 0o755)?;
    let mut child = spawn_with_umask_022(home.path(), Some(&custom.join("otd.db"))).await?;
    child.kill().await?;
    let out = child.wait_with_output().await?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        mode(&custom)?,
        Some(0o755),
        "a folder chosen with --db is not ours to change"
    );
    assert!(
        stderr.contains(&format!("chmod 700 {}", custom.display())),
        "the warning names the exact command: {stderr}"
    );
    Ok(())
}

#[tokio::test]
async fn pairing_is_off_without_tcp() -> anyhow::Result<()> {
    // `Daemon::start` always passes `--tcp`; a later `--tcp` would override, so spawn by hand.
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_otd"))
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
        .arg("--db")
        .arg(dir.path().join("otd.db"))
        .arg("--socket")
        .arg(&socket)
        .args(["--model-dir"])
        .arg(dir.path().join("no-model"))
        .env("RUST_LOG", "warn")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().context("stdout")?;
    let mut lines = tokio::io::BufReader::new(stdout);
    let mut ready = String::new();
    tokio::io::AsyncBufReadExt::read_line(&mut lines, &mut ready).await?;
    assert!(ready.contains("tcp=- fp=-"), "{ready}");
    let local = ot_client::connect_unix(&socket).await?;
    let info = local.system_info().await?;
    assert!(!info.paired_devices.supported);
    let begin = local.pairing_begin(None).await;
    assert!(is_code(&begin, codes::INVALID), "{begin:?}");
    assert!(
        !dir.path().join("tls").exists(),
        "no certificate without TCP"
    );
    child.kill().await?;
    Ok(())
}

/// `ot pair`, `ot devices` and `ot doctor` against a daemon serving phones.
#[tokio::test(flavor = "multi_thread")]
async fn the_cli_pairs_lists_and_revokes() -> anyhow::Result<()> {
    use std::process::Command;

    let ot = common::bins::ot()?;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let db = dir.path().join("otd.db");
    let run = |args: &[&str]| -> anyhow::Result<String> {
        let out = Command::new(&ot)
            .args(args)
            .arg("--db")
            .arg(&db)
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            // A loaded machine (the whole suite at once) can answer slower than the CLI's 3 s.
            .env("OT_CALL_TIMEOUT_MS", "30000")
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "ot {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };

    // The human form shows the QR code and the payload; the payload completes a pairing.
    let shown = tokio::task::block_in_place(|| run(&["pair"]))?;
    assert!(shown.contains("ot-pair://"), "{shown}");
    assert!(shown.contains(&otd.fingerprint), "{shown}");
    assert!(
        shown.contains('\u{2580}') || shown.contains('\u{2584}') || shown.contains('\u{2588}'),
        "no QR drawn:\n{shown}"
    );
    let payload = tokio::task::block_in_place(|| run(&["pair", "--payload-only"]))?;
    otd.complete(payload.trim(), "Matt's iPhone").await?;

    let listed = tokio::task::block_in_place(|| run(&["devices", "list"]))?;
    assert!(listed.contains("Matt's iPhone"), "{listed}");
    let report = tokio::task::block_in_place(|| run(&["doctor"]))?;
    assert!(report.contains("paired devices: 1"), "{report}");
    assert!(
        report.contains(&format!("sha256:{}", otd.fingerprint)),
        "{report}"
    );

    let id = listed
        .split_whitespace()
        .next()
        .context("no id")?
        .to_owned();
    let revoked = tokio::task::block_in_place(|| run(&["devices", "revoke", &id]))?;
    assert!(revoked.contains("revoked Matt's iPhone"), "{revoked}");
    let listed = tokio::task::block_in_place(|| run(&["devices", "list"]))?;
    assert!(listed.contains("no paired devices"), "{listed}");
    Ok(())
}

/// The phone's side, end to end: the app-core pairing model exchanges a real code, and the app
/// driver then runs over TCP+TLS as that device until it is revoked.
#[tokio::test]
async fn the_phone_app_pairs_runs_over_tcp_and_notices_when_it_is_unpaired() -> anyhow::Result<()> {
    use std::sync::{Arc, Mutex};

    use ot_app_core::driver::{self, Options, Source, ViewSink};
    use ot_app_core::pairing::{self, PairScreen};
    use ot_app_core::{AppView, ConnectionStatus};

    /// Every view the driver rendered, in order, so a state that was shown and then replaced
    /// (a later reconnect's error over the "no longer paired" detail) cannot be missed by a
    /// poll that only looks at the latest.
    #[derive(Default)]
    struct Last {
        views: Mutex<Vec<AppView>>,
        rendered: tokio::sync::Notify,
    }
    impl ViewSink for Last {
        fn render(&self, view: AppView) {
            if let Ok(mut views) = self.views.lock() {
                views.push(view);
            }
            self.rendered.notify_waiters();
        }
    }
    /// Waits, up to a wall-clock deadline that does not depend on the machine's speed, for a
    /// rendered view (from `from` on) that satisfies `ok`. Returns it and the index after it.
    async fn until(
        last: &Last,
        what: &str,
        from: usize,
        ok: impl Fn(&AppView) -> bool,
    ) -> anyhow::Result<(AppView, usize)> {
        let wait = async {
            let mut seen = from;
            loop {
                let notified = last.rendered.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let views = last.views.lock().map_err(|_| anyhow::anyhow!("poisoned"))?;
                    if let Some(at) = views.iter().skip(seen).position(&ok) {
                        return anyhow::Ok((views[seen + at].clone(), seen + at + 1));
                    }
                    seen = views.len();
                }
                notified.await;
            }
        };
        match tokio::time::timeout(Duration::from_secs(30), wait).await {
            Ok(found) => found,
            Err(_) => {
                let seen: Vec<_> = last
                    .views
                    .lock()
                    .map(|v| {
                        v.iter()
                            .map(|v| (v.connection.online, v.connection.detail.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                bail!("timed out waiting for {what}; rendered connections: {seen:?}")
            }
        }
    }

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;

    // A code that is wrong is refused with the daemon's words.
    let mut screen = PairScreen::new("Matt's iPhone");
    let bogus = PairingPayload {
        secret: "00".repeat(32),
        fingerprint: otd.fingerprint.clone(),
        addresses: vec![otd.tcp.to_string()],
        kinds: Vec::new(),
    };
    screen.update(pairing::Event::PayloadChanged(bogus.encode()));
    let effect = screen.update(pairing::Event::Submit).remove(0);
    let event = pairing::complete(effect).await;
    assert!(
        matches!(&event, pairing::Event::Failed(msg) if msg.contains("invalid or has expired")),
        "{event:?}"
    );
    screen.update(event);

    // The real code works. The first address is dead, so it falls through to the second.
    let invite = local.pairing_begin(None).await?;
    let mut real = PairingPayload::parse(&invite.payload)?;
    real.addresses.insert(0, "127.0.0.1:1".to_owned());
    screen.update(pairing::Event::PayloadChanged(real.encode()));
    let effect = screen.update(pairing::Event::Submit).remove(0);
    let event = pairing::complete(effect).await;
    screen.update(event);
    let credentials = screen
        .credentials()
        .context("pairing did not produce credentials")?
        .clone();
    assert_eq!(credentials.device_name, "Matt's iPhone");
    assert_eq!(local.device_list().await?.len(), 1);

    // An unreachable daemon is reported as such.
    let nowhere = PairingPayload {
        addresses: vec!["127.0.0.1:1".to_owned()],
        ..PairingPayload::parse(&local.pairing_begin(None).await?.payload)?
    };
    let mut lost = PairScreen::new("iPad");
    lost.update(pairing::Event::PayloadChanged(nowhere.encode()));
    let effect = lost.update(pairing::Event::Submit).remove(0);
    assert!(matches!(
        pairing::complete(effect).await,
        pairing::Event::Failed(msg) if msg.contains("Could not reach the daemon")
    ));

    // The app runs over the pinned, authenticated TCP connection.
    let last = Arc::new(Last::default());
    let sink: Arc<dyn ViewSink> = last.clone();
    let options = Options {
        reconnect_delay: Duration::from_millis(20),
        ..Options::default()
    };
    let _controller = driver::spawn(
        Source::Remote {
            addresses: credentials.addresses.clone(),
            fingerprint: credentials.fingerprint.clone(),
            token: credentials.token.clone(),
            credentials_path: None,
        },
        options,
        sink,
    );
    let (view, seen) = until(&last, "online", 0, |v| v.connection.online).await?;
    assert_eq!(view.connection.status, ConnectionStatus::Online);

    // Revoked on the Mac: the phone's connection closes and it says it was unpaired.
    local
        .device_revoke(local.device_list().await?[0].id)
        .await?;
    let (view, _) = until(&last, "unpaired", seen, |v| {
        !v.connection.online
            && v.connection
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("no longer paired"))
    })
    .await?;
    assert_eq!(view.connection.status, ConnectionStatus::Offline);
    Ok(())
}

#[tokio::test]
async fn each_failing_stage_is_recorded_against_a_real_daemon() -> anyhow::Result<()> {
    use ot_client::{Cause, Stage};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let addr = otd.tcp.to_string();
    let paired = otd.pair("phone").await?;

    // Everything passes through the version check.
    let (result, mut ok) =
        ot_client::connect_tcp_traced(&addr, &otd.fingerprint, &paired.token).await;
    let client = result?;
    ot_client::check_api(&client, &mut ok)
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(ok.succeeded(), "{:?}", ok.lines());
    let stages: Vec<Stage> = ok.stages.iter().map(|r| r.stage).collect();
    assert_eq!(
        stages,
        [
            Stage::Resolve,
            Stage::Connect,
            Stage::Tls,
            Stage::Auth,
            Stage::ApiVersion
        ]
    );

    // Another certificate: the TLS stage, "certificate changed".
    let wrong = other_fingerprint(&otd.fingerprint);
    let (result, attempt) = ot_client::connect_tcp_traced(&addr, &wrong, &paired.token).await;
    assert!(result.is_err());
    let (record, failure) = attempt.failure().expect("failed");
    assert_eq!(
        (record.stage, failure.cause),
        (Stage::Tls, Cause::CertificateChanged)
    );

    // A removed device: the auth stage, and the token is in no line.
    otd.unix().await?.device_revoke(paired.device.id).await?;
    let (result, attempt) =
        ot_client::connect_tcp_traced(&addr, &otd.fingerprint, &paired.token).await;
    assert!(result.is_err());
    let (record, failure) = attempt.failure().expect("failed");
    assert_eq!((record.stage, failure.cause), (Stage::Auth, Cause::Revoked));
    assert!(!attempt.lines().join("\n").contains(&paired.token));
    Ok(())
}

#[tokio::test]
async fn renaming_the_environment_reaches_every_connected_device_and_a_device_renames_itself()
-> anyhow::Result<()> {
    use ot_client::domain::DevicePreset;
    use ot_client::{Change, EntityChanged, Subscription};
    const METHOD_NOT_FOUND: i32 = -32601;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;

    let invite = local
        .pairing_begin(Some(DevicePreset::ReadOnly.scopes()))
        .await?;
    let paired = otd.complete(&invite.payload, "tablet").await?;
    let other = otd.pair("laptop").await?;
    let tablet = otd.tcp_as(&paired.token).await?;
    let laptop = otd.tcp_as(&other.token).await?;

    // Until it is named, an environment is the host.
    let first = tablet.environment_get().await?;
    assert_eq!(first.name, first.host_name);
    assert!(!first.name.is_empty());

    let mut seen: Subscription<EntityChanged> = tablet.entity_subscribe_changes(None).await?;
    let renamed = local
        .environment_rename(Some("  Studio Mac ".to_owned()))
        .await?;
    assert_eq!(renamed.name, "Studio Mac");
    // Every connected client is told, and reads the same name without a restart.
    let told = loop {
        let item = tokio::time::timeout(Duration::from_secs(5), seen.next())
            .await
            .map_err(|_| anyhow::anyhow!("no entity change in time"))?
            .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
        if item.change == Change::EnvironmentChanged {
            break item;
        }
    };
    assert!(told.event_id > 0);
    assert_eq!(tablet.environment_get().await?.name, "Studio Mac");
    assert_eq!(laptop.environment_get().await?.name, "Studio Mac");

    // A Read-only device cannot rename the environment; a Full one can (admin).
    let refused = tablet.environment_rename(Some("x".to_owned())).await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    let back = laptop.environment_rename(None).await?;
    assert_eq!(back.name, back.host_name);
    assert!(
        local
            .environment_rename(Some("   ".to_owned()))
            .await
            .is_err()
    );

    // A device renames itself after pairing, but not another device without admin.
    let me = tablet
        .device_rename(paired.device.id, "Kitchen iPad".to_owned())
        .await?;
    assert_eq!(me.name, "Kitchen iPad");
    let refused = tablet
        .device_rename(other.device.id, "mine now".to_owned())
        .await;
    assert!(is_code(&refused, codes::FORBIDDEN), "{refused:?}");
    // An admin device and a local client may rename any.
    laptop
        .device_rename(paired.device.id, "Hall iPad".to_owned())
        .await?;
    let listed = local.device_list().await?;
    assert!(
        listed
            .iter()
            .any(|d| d.id == paired.device.id && d.name == "Hall iPad")
    );
    Ok(())
}

/// A device asks to be let in by a code (plan 01a2a1cb, R4): the request is approved from the
/// Mac or from a paired device with `admin`, never from one without.
#[tokio::test]
async fn a_device_is_let_in_by_a_code_an_admin_approves() -> anyhow::Result<()> {
    use ot_client::access::{await_access, request_access};
    use ot_client::domain::DevicePreset;
    const METHOD_NOT_FOUND: i32 = -32601;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let address = otd.tcp.to_string();

    // A Standard device holds no `admin`: it cannot see or settle requests.
    let invite = local
        .pairing_begin(Some(DevicePreset::Standard.scopes()))
        .await?;
    let standard = otd.complete(&invite.payload, "phone").await?;
    let standard_client = otd.tcp_as(&standard.token).await?;
    let refused = standard_client.pairing_requests().await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    let refused = standard_client
        .pairing_approve("ABCD-EFGH".to_owned(), None)
        .await
        .map(drop);
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // The new device asks, and shows a code and the certificate it saw.
    let requested = request_access(&address, "new iPad").await?;
    assert_eq!(requested.fingerprint, otd.fingerprint);
    assert_eq!(requested.ticket.code.len(), 9, "{:?}", requested.ticket);

    // A Mac sees it on a subscription, with the code to check.
    let mut feed = local.pairing_subscribe_requests().await?;
    let waiting = tokio::time::timeout(Duration::from_secs(5), feed.next())
        .await?
        .context("the feed ended")??;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].name, "new iPad");
    assert_eq!(waiting[0].code, requested.ticket.code);
    assert_eq!(waiting[0].fingerprint, otd.fingerprint);

    // Still waiting.
    let pairing = ot_client::connect_pairing(&address, &requested.fingerprint).await?;
    let state = pairing
        .pairing_poll(requested.ticket.id.clone(), requested.ticket.secret.clone())
        .await?;
    assert_eq!(state, ot_client::AccessOutcome::Pending);

    // A wrong code is refused and the request keeps waiting.
    let wrong = local.pairing_approve("ZZZZ-ZZZZ".to_owned(), None).await;
    assert!(is_code(&wrong, codes::INVALID), "{wrong:?}");

    // The right code, with a chosen scope: the waiting device gets its token.
    let waiter = {
        let address = address.clone();
        let requested = requested.clone();
        tokio::spawn(
            async move { await_access(&address, &requested, Duration::from_millis(50)).await },
        )
    };
    let approved = local
        .pairing_approve(
            requested.ticket.code.to_lowercase(),
            Some(DevicePreset::ReadOnly.scopes()),
        )
        .await?;
    assert_eq!(approved.name, "new iPad");
    let paired = tokio::time::timeout(Duration::from_secs(10), waiter)
        .await??
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    assert_eq!(paired.device.id, approved.id);
    assert_eq!(paired.device.scopes, DevicePreset::ReadOnly.scopes());
    let ipad = otd.tcp_as(&paired.token).await?;
    assert_eq!(ipad.ping().await?, "pong");
    let refused = ipad
        .chat_send(None, "hello".to_owned(), None, None, None)
        .await
        .map(drop);
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    // The request is spent: the code cannot be used again.
    let again = local
        .pairing_approve(requested.ticket.code.clone(), None)
        .await;
    assert!(is_code(&again, codes::INVALID), "{again:?}");
    assert!(
        local.pairing_requests().await?.is_empty(),
        "nothing waits any more"
    );

    // A paired device with `admin` may approve, and a denial is told to the device.
    let admin = otd.pair("laptop").await?;
    let admin_client = otd.tcp_as(&admin.token).await?;
    let second = request_access(&address, "guest tablet").await?;
    let seen = admin_client.pairing_requests().await?;
    assert_eq!(seen.len(), 1);
    admin_client.pairing_deny(seen[0].id.clone()).await?;
    let denied = await_access(&address, &second, Duration::from_millis(50)).await;
    assert!(
        matches!(&denied, Err(err) if err.to_string().contains("turned down")),
        "{denied:?}"
    );
    let third = request_access(&address, "kitchen display").await?;
    let by_admin = admin_client
        .pairing_approve(third.ticket.code.clone(), None)
        .await?;
    assert_eq!(by_admin.scopes.preset(), Some(DevicePreset::Standard));
    Ok(())
}

#[tokio::test]
async fn pending_requests_are_limited_and_wrong_codes_lock_approval() -> anyhow::Result<()> {
    use ot_client::access::request_access;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let address = otd.tcp.to_string();
    let mut tickets = Vec::new();
    for n in 0..8 {
        tickets.push(request_access(&address, &format!("device {n}")).await?);
    }
    let ninth = request_access(&address, "one too many")
        .await
        .err()
        .context("a ninth request was accepted")?;
    assert!(ninth.to_string().contains("too many"), "{ninth}");
    assert_eq!(local.pairing_requests().await?.len(), 8);

    for _ in 0..5 {
        let wrong = local.pairing_approve("ZZZZ-ZZZZ".to_owned(), None).await;
        assert!(is_code(&wrong, codes::INVALID), "{wrong:?}");
    }
    // Locked: even the right code is refused for the rest of the minute.
    let locked = local
        .pairing_approve(tickets[0].ticket.code.clone(), None)
        .await;
    assert!(is_code(&locked, codes::FORBIDDEN), "{locked:?}");
    assert!(local.device_list().await?.is_empty());
    Ok(())
}

/// Settings edited from another machine (plan 01a2bf4f, decision 8): a device with `admin` writes
/// what the scoped pages show; other keys, and clearing every override, take the machine itself.
#[tokio::test]
async fn an_admin_device_writes_the_scoped_settings_and_no_others() -> anyhow::Result<()> {
    use ot_client::domain::{DevicePreset, ScopedSetting, SettingKey, SettingsScope};
    const METHOD_NOT_FOUND: i32 = -32601;
    const GLOBAL: SettingsScope = SettingsScope::Global;
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path(), TIMING).await?;
    let local = daemon.unix().await?;
    let pair = async |scopes, name: &str| {
        let invite = local.pairing_begin(Some(scopes)).await?;
        let device = daemon.complete(&invite.payload, name).await?;
        daemon.tcp_as(&device.token).await
    };
    let admin = pair(DevicePreset::Full.scopes(), "studio").await?;
    let phone = pair(DevicePreset::Standard.scopes(), "phone").await?;

    let remote = SettingKey::SourceControlRemote;
    let value = serde_json::json!("upstream");
    admin.settings_set(GLOBAL, remote, value.clone()).await?;
    assert_eq!(local.settings_get(GLOBAL, remote).await?.value, value);
    admin.settings_clear(GLOBAL, remote).await?;
    assert_ne!(local.settings_get(GLOBAL, remote).await?.value, value);

    let shell = admin
        .settings_set(
            GLOBAL,
            SettingKey::TerminalShell,
            serde_json::json!("/bin/sh"),
        )
        .await;
    assert!(is_code(&shell, codes::FORBIDDEN), "{shell:?}");
    let cleared = admin
        .settings_clear_overrides(ScopedSetting::Key(remote))
        .await;
    assert!(cleared.is_err(), "{cleared:?}");
    let refused = phone.settings_set(GLOBAL, remote, value).await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    Ok(())
}

/// Account-wide connect (plan 01a2a1cb, R3): a phone paired with Mac A, which is linked to Mac B,
/// is offered B, and once it accepts it holds a token on B with the scopes of its token on A.
#[tokio::test]
async fn a_paired_phone_gets_a_token_for_every_linked_machine() -> anyhow::Result<()> {
    use ot_client::LinkState;
    use ot_client::domain::{DevicePreset, DeviceScope};
    const METHOD_NOT_FOUND: i32 = -32601;
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let a = Daemon::start(dir_a.path(), TIMING).await?;
    let b = Daemon::start(dir_b.path(), TIMING).await?;
    let a_local = a.unix().await?;
    let b_local = b.unix().await?;

    // A is linked to B as a Full device, so it may mint tokens there.
    let pending = a_local
        .machines_request_link(b.tcp.to_string(), Some("studio".to_owned()))
        .await?;
    b_local
        .pairing_approve(pending.code.clone(), Some(DevicePreset::Full.scopes()))
        .await?;
    for _ in 0..100 {
        let all = a_local.machines_pending().await?;
        if all
            .iter()
            .any(|p| p.id == pending.id && matches!(p.state, LinkState::Linked { .. }))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // A Standard phone paired with A is offered B.
    let invite = a_local
        .pairing_begin(Some(DevicePreset::Standard.scopes()))
        .await?;
    let phone = a.complete(&invite.payload, "phone").await?;
    let phone_on_a = a.tcp_as(&phone.token).await?;
    let offers = phone_on_a.machines_offers().await?;
    assert_eq!(offers.len(), 1, "{offers:?}");
    assert_eq!(offers[0].name, "studio");
    // The Mac's own app is offered nothing.
    assert!(a_local.machines_offers().await?.is_empty());

    // Something not on offer fails and changes nothing.
    let results = phone_on_a
        .machines_accept_offers(vec!["nowhere".to_owned()])
        .await?;
    assert!(matches!(results[0], ot_client::OfferResult::Failed { .. }));

    let results = phone_on_a
        .machines_accept_offers(vec!["studio".to_owned()])
        .await?;
    let ot_client::OfferResult::Granted { grant } = &results[0] else {
        anyhow::bail!("not granted: {results:?}");
    };
    assert_eq!(grant.fingerprint, b.fingerprint);
    // The token carries the phone's scope on A, not A's own on B.
    assert_eq!(grant.scopes, DevicePreset::Standard.scopes());
    let phone_on_b = ot_client::connect_tcp(&b.tcp.to_string(), &b.fingerprint, &grant.token)
        .await
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    assert!(phone_on_b.machines_list().await.is_ok());
    let refused = phone_on_b.pairing_requests().await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    let devices = b_local.device_list().await?;
    let minted = devices
        .iter()
        .find(|d| d.id == grant.device_id)
        .ok_or_else(|| anyhow::anyhow!("no minted device on B"))?;
    assert!(minted.name.starts_with("phone (via "));
    assert!(minted.scopes.contains(DeviceScope::Operate));
    assert!(!minted.scopes.contains(DeviceScope::Admin));

    // Answered: not offered again.
    assert!(phone_on_a.machines_offers().await?.is_empty());

    // A machine linked later is offered to the phone that is already paired, which may decline.
    let dir_c = tempfile::tempdir()?;
    let c = Daemon::start(dir_c.path(), TIMING).await?;
    let c_local = c.unix().await?;
    let pending = a_local
        .machines_request_link(c.tcp.to_string(), Some("attic".to_owned()))
        .await?;
    c_local
        .pairing_approve(pending.code, Some(DevicePreset::Full.scopes()))
        .await?;
    let mut offered = Vec::new();
    for _ in 0..100 {
        offered = phone_on_a.machines_offers().await?;
        if !offered.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(offered.len(), 1, "{offered:?}");
    assert_eq!(offered[0].name, "attic");
    phone_on_a
        .machines_decline_offers(vec!["attic".to_owned()])
        .await?;
    assert!(phone_on_a.machines_offers().await?.is_empty());
    assert_eq!(c_local.device_list().await?.len(), 1);
    Ok(())
}

/// A machine that granted A less than `admin` cannot mint a token, so it is not offered; a device
/// cannot mint more than it holds.
#[tokio::test]
async fn a_token_is_never_minted_with_more_than_the_caller_holds() -> anyhow::Result<()> {
    use ot_client::domain::{DevicePreset, DeviceScope, DeviceScopes};
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    // The Mac itself may mint anything.
    let minted = local
        .device_mint("linked".to_owned(), DevicePreset::Standard.scopes())
        .await?;
    assert!(minted.device.scopes.contains(DeviceScope::Operate));
    // A device holding only `admin` and `read` cannot mint `operate`.
    let invite = local
        .pairing_begin(Some(DeviceScopes::new([DeviceScope::Admin])))
        .await?;
    let admin = otd.complete(&invite.payload, "admin only").await?;
    let client = otd.tcp_as(&admin.token).await?;
    let refused = client
        .device_mint("x".to_owned(), DeviceScopes::new([DeviceScope::Operate]))
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(
        client
            .device_mint("y".to_owned(), DeviceScopes::new([DeviceScope::Admin]))
            .await
            .is_ok()
    );
    Ok(())
}

/// A headless host asks the machine it wants to join for access (`ot pair --request --link`): its
/// own daemon makes the request, an admin device of the other machine approves the code, and the
/// host is then linked to it.
#[tokio::test]
async fn a_headless_host_is_linked_once_a_device_approves_its_code() -> anyhow::Result<()> {
    use ot_client::LinkState;
    use ot_client::domain::DevicePreset;
    let dir_a = tempfile::tempdir()?;
    let dir_h = tempfile::tempdir()?;
    let a = Daemon::start(dir_a.path(), TIMING).await?;
    let host = Daemon::start(dir_h.path(), TIMING).await?;
    let host_local = host.unix().await?;

    let pending = host_local
        .machines_request_link(a.tcp.to_string(), Some("mac".to_owned()))
        .await?;
    // Approved from a paired device with `admin`, not from the Mac itself.
    let invite = a
        .unix()
        .await?
        .pairing_begin(Some(DevicePreset::Full.scopes()))
        .await?;
    let phone = a.complete(&invite.payload, "phone").await?;
    a.tcp_as(&phone.token)
        .await?
        .pairing_approve(pending.code.clone(), Some(DevicePreset::Standard.scopes()))
        .await?;
    let mut linked = false;
    for _ in 0..100 {
        let all = host_local.machines_pending().await?;
        if all
            .iter()
            .any(|p| p.id == pending.id && matches!(p.state, LinkState::Linked { .. }))
        {
            linked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(linked, "the host was not linked");
    let machines = host_local.machines_list().await?;
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].name, "mac");
    assert_eq!(machines[0].scopes, Some(DevicePreset::Standard.scopes()));
    Ok(())
}
