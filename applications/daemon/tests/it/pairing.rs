//! Phone pairing and the TCP+TLS transport (ADR-10, ADR-15), against a real `otd`.

use crate::common;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use anyhow::{Context, bail};
use ot_client::{ConnectError, OtApiClient, PairingPayload, codes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

fn mode(path: &std::path::Path) -> anyhow::Result<u32> {
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
}

/// A fingerprint that is well formed but is not the daemon's.
fn other_fingerprint(real: &str) -> String {
    let mut other: Vec<char> = real.chars().collect();
    other[0] = if other[0] == '0' { '1' } else { '0' };
    other.into_iter().collect()
}

#[tokio::test]
async fn the_whole_flow_pairs_lists_and_authenticates() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;

    let invite = local.pairing_begin().await?;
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
    assert!(is_code(&as_a.pairing_begin().await, codes::FORBIDDEN));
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
    let invite = otd.unix().await?.pairing_begin().await?;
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
    let invite = otd.unix().await?.pairing_begin().await?;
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
    let invite = otd.unix().await?.pairing_begin().await?;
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
        pairing.pairing_begin().await.map(drop),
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

#[tokio::test]
async fn the_socket_is_owner_only_and_the_tls_key_is_private() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    assert_eq!(mode(&otd.socket)?, 0o600, "the Unix socket must be 0600");
    assert_eq!(mode(&dir.path().join("tls/key.pem"))?, 0o600);
    assert_eq!(mode(&dir.path().join("tls"))?, 0o700);

    // The certificate is kept: a restart presents the same fingerprint, so phones stay paired.
    let fingerprint = otd.fingerprint.clone();
    otd.kill9().await?;
    let again = Daemon::start(dir.path(), TIMING).await?;
    assert_eq!(again.fingerprint, fingerprint);
    Ok(())
}

#[tokio::test]
async fn a_data_folder_the_daemon_creates_is_private() -> anyhow::Result<()> {
    // A folder the daemon creates is 0700.
    let root = tempfile::tempdir()?;
    let fresh = root.path().join("fresh/data");
    let otd = Daemon::start(&fresh, TIMING).await?;
    assert_eq!(
        mode(&fresh)? & 0o077,
        0,
        "the data folder is accessible to others"
    );
    assert_eq!(mode(&fresh.join("tls"))? & 0o077, 0);
    drop(otd);
    Ok(())
}

/// Start `otd` under `umask 022` with `HOME` at `home`, without TCP, and wait for its ready line.
/// `db` of `None` leaves the database at its default place under `home`. Returns the child, with
/// stderr piped for the caller to read once it is killed.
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

#[tokio::test]
async fn the_default_data_folder_is_private_under_a_loose_umask() -> anyhow::Result<()> {
    // Under umask 022 a plain `create_dir` would give 0755; the default folder must come out 0700.
    let home = tempfile::tempdir()?;
    let data = ot_client::domain::data_dir(home.path());
    assert!(!data.exists());
    let mut child = spawn_with_umask_022(home.path(), None).await?;
    assert_eq!(mode(&data)?, 0o700, "the default data folder must be 0700");
    child.kill().await?;
    Ok(())
}

#[tokio::test]
async fn a_shared_custom_data_folder_is_left_alone_with_the_command_to_fix_it() -> anyhow::Result<()>
{
    let home = tempfile::tempdir()?;
    let custom = home.path().join("custom");
    std::fs::create_dir(&custom)?;
    std::fs::set_permissions(&custom, std::fs::Permissions::from_mode(0o755))?;
    let mut child = spawn_with_umask_022(home.path(), Some(&custom.join("otd.db"))).await?;
    child.kill().await?;
    let out = child.wait_with_output().await?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        mode(&custom)?,
        0o755,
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
    let begin = local.pairing_begin().await;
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
    let invite = local.pairing_begin().await?;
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
        ..PairingPayload::parse(&local.pairing_begin().await?.payload)?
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
