//! The "Phone access" setting (ADR-10, ADR-15), against a real `otd`: it is saved in the data
//! folder and survives a restart, turning it on and off opens and closes the TCP port without a
//! restart (and closes open phone connections), command-line flags override it, and a phone
//! cannot change it.

use crate::common;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use anyhow::Context;
use ot_client::{OtApiClient, PairingPayload, PhoneAccess, PhoneAccessUpdate, codes};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

fn on(bind: &str) -> PhoneAccessUpdate {
    PhoneAccessUpdate {
        enabled: Some(true),
        bind: Some(bind.to_owned()),
        advertise: None,
    }
}

fn off() -> PhoneAccessUpdate {
    PhoneAccessUpdate {
        enabled: Some(false),
        ..PhoneAccessUpdate::default()
    }
}

/// Whether something accepts TCP connections on `addr`.
async fn port_open(addr: &str) -> bool {
    tokio::net::TcpStream::connect(addr).await.is_ok()
}

/// Wait for `check` to hold, up to five seconds.
async fn eventually<F, Fut>(what: &str, mut check: F) -> anyhow::Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..250 {
        if check().await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("timed out waiting for {what}")
}

/// Pair a phone against the listening daemon described by `state`, and connect it.
async fn phone(
    local: &ot_client::Client,
    state: &PhoneAccess,
) -> anyhow::Result<(String, ot_client::Client)> {
    let listening = state.listening.clone().context("not listening")?;
    let fingerprint = state.fingerprint.clone().context("no fingerprint")?;
    let invite = local.pairing_begin(None).await?;
    let payload = PairingPayload::parse(&invite.payload)?;
    let pairing = ot_client::connect_pairing(&listening, &fingerprint).await?;
    let paired = pairing
        .pairing_complete(payload.secret, "test phone".to_owned())
        .await?;
    let client = ot_client::connect_tcp(&listening, &fingerprint, &paired.token).await?;
    Ok((paired.token, client))
}

#[tokio::test]
async fn it_is_off_by_default_and_the_setting_survives_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;

    let first = local.phone_access_get().await?;
    assert!(!first.enabled && first.listening.is_none(), "{first:?}");
    assert!(
        local.pairing_begin(None).await.is_err(),
        "nowhere to pair yet"
    );
    assert!(!dir.path().join("phone-access.json").exists());

    let set = local
        .phone_access_set(PhoneAccessUpdate {
            advertise: Some(vec!["my-mac.tailnet.ts.net:7420".to_owned()]),
            ..on("127.0.0.1:0")
        })
        .await?;
    assert!(set.enabled && set.listening.is_some(), "{set:?}");
    assert_eq!(set.addresses, ["my-mac.tailnet.ts.net:7420"]);
    let invite = local.pairing_begin(None).await?;
    assert_eq!(invite.addresses, ["my-mac.tailnet.ts.net:7420"]);

    // system.info reflects it.
    let info = local.system_info().await?;
    assert!(info.phone_access.enabled && info.paired_devices.supported);
    assert_eq!(info.phone_access.listening, set.listening);

    // The file is private to the user and says what was set.
    let file = dir.path().join("phone-access.json");
    assert_eq!(
        ot_platform::files::mode(&std::fs::metadata(&file)?),
        cfg!(unix).then_some(0o600)
    );
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["bind"], "127.0.0.1:0");

    // A graceful restart with no flags: the setting alone brings the listener back, with the
    // same certificate (so paired phones still pin it).
    local.system_shutdown().await?;
    tokio::time::timeout(Duration::from_secs(20), otd.child.wait()).await??;
    drop(local);
    let mut again = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    assert_ne!(
        again.tcp.port(),
        0,
        "the saved setting did not bring TCP back"
    );
    assert_eq!(
        again.fingerprint,
        set.fingerprint.clone().unwrap_or_default()
    );
    let local = again.unix().await?;
    let back = local.phone_access_get().await?;
    assert!(back.enabled && back.listening.is_some(), "{back:?}");
    assert_eq!(back.advertise, ["my-mac.tailnet.ts.net:7420"]);

    // Off is remembered too.
    local.phone_access_set(off()).await?;
    local.system_shutdown().await?;
    tokio::time::timeout(Duration::from_secs(20), again.child.wait()).await??;
    drop(local);
    let last = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = last.unix().await?;
    let state = local.phone_access_get().await?;
    assert!(!state.enabled && state.listening.is_none(), "{state:?}");
    assert_eq!(
        state.bind, "127.0.0.1:0",
        "the address is kept for next time"
    );
    last.kill9().await
}

#[tokio::test]
async fn toggling_opens_and_closes_the_port_and_drops_open_phone_connections() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;

    let up = local.phone_access_set(on("127.0.0.1:0")).await?;
    let addr = up.listening.clone().context("not listening")?;
    assert!(port_open(&addr).await);
    let (token, phone) = phone(&local, &up).await?;
    assert_eq!(phone.ping().await?, "pong");

    // Off: the port closes, the open phone connection goes with it, pairing has nowhere to go.
    let down = local.phone_access_set(off()).await?;
    assert!(!down.enabled && down.listening.is_none() && down.addresses.is_empty());
    assert!(!port_open(&addr).await, "the port is still open");
    eventually("the open phone connection to close", || async {
        phone.ping().await.is_err()
    })
    .await?;
    assert!(local.pairing_begin(None).await.is_err());
    // The local client is untouched, and the device is still paired.
    assert_eq!(local.ping().await?, "pong");
    assert_eq!(local.device_list().await?.len(), 1);
    let info = local.system_info().await?;
    assert!(!info.phone_access.enabled && !info.paired_devices.supported);

    // On again: the same phone token works on a new connection, pinned to the same certificate.
    let again = local
        .phone_access_set(PhoneAccessUpdate {
            enabled: Some(true),
            ..PhoneAccessUpdate::default()
        })
        .await?;
    let addr = again.listening.clone().context("not listening again")?;
    assert_eq!(again.fingerprint, up.fingerprint);
    let reconnected =
        ot_client::connect_tcp(&addr, &up.fingerprint.clone().unwrap_or_default(), &token).await?;
    assert_eq!(reconnected.ping().await?, "pong");

    // A new bind address moves the listener; phones on the old one are dropped.
    let free = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0")?;
        probe.local_addr()?.to_string()
    };
    let moved = local.phone_access_set(on(&free)).await?;
    assert_eq!(moved.listening.as_deref(), Some(free.as_str()));
    eventually("the old listener's connection to close", || async {
        reconnected.ping().await.is_err()
    })
    .await?;

    // A bind that cannot work is refused and leaves phone access as it was.
    let busy = std::net::TcpListener::bind("127.0.0.1:0")?;
    let taken = busy.local_addr()?.to_string();
    let refused = local.phone_access_set(on(&taken)).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    let still = local.phone_access_get().await?;
    assert_eq!(
        still.listening, moved.listening,
        "the old listener was lost"
    );
    assert!(port_open(&still.listening.clone().unwrap_or_default()).await);
    let bad = local.phone_access_set(on("not an address")).await;
    assert!(is_code(&bad, codes::INVALID), "{bad:?}");
    otd.kill9().await
}

#[tokio::test]
async fn a_phone_cannot_change_phone_access() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;
    let up = local.phone_access_set(on("127.0.0.1:0")).await?;
    let (_, phone) = phone(&local, &up).await?;

    // It may look...
    let seen = phone.phone_access_get().await?;
    assert_eq!(seen.listening, up.listening);
    // ...but not touch: turning it off, re-pointing it or advertising elsewhere are all refused.
    for update in [
        off(),
        on("127.0.0.1:0"),
        PhoneAccessUpdate {
            advertise: Some(vec!["evil.example:1".to_owned()]),
            ..PhoneAccessUpdate::default()
        },
    ] {
        let result = phone.phone_access_set(update).await;
        assert!(is_code(&result, codes::FORBIDDEN), "{result:?}");
    }
    let after = local.phone_access_get().await?;
    // `phoneAccess.get` also looks Tailscale up; `phoneAccess.set` does not.
    assert!(after.tailscale.is_some());
    let after = PhoneAccess {
        tailscale: None,
        ..after
    };
    assert_eq!(after, up, "a phone changed it");
    assert_eq!(phone.ping().await?, "pong", "the phone was disconnected");

    // Nor can a connection that has not paired yet.
    let pairing = ot_client::connect_pairing(
        &up.listening.clone().unwrap_or_default(),
        &up.fingerprint.clone().unwrap_or_default(),
    )
    .await?;
    assert!(pairing.phone_access_set(off()).await.is_err());
    otd.kill9().await
}

#[tokio::test]
async fn command_line_flags_override_the_saved_setting_and_pin_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Saved: off. The flag: on.
    std::fs::write(
        dir.path().join("phone-access.json"),
        r#"{"enabled":false,"bind":"127.0.0.1:1"}"#,
    )?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let state = local.phone_access_get().await?;
    assert!(state.enabled && state.listening.is_some(), "{state:?}");
    assert!(state.fixed_by.is_some(), "{state:?}");

    // Changing it is refused with a reason, even for the local user, and the file is untouched.
    let refused = local.phone_access_set(off()).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(refused.is_err_and(|err| err.to_string().contains("OTD_TCP")));
    assert!(local.phone_access_get().await?.listening.is_some());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("phone-access.json"))?,
        r#"{"enabled":false,"bind":"127.0.0.1:1"}"#
    );
    otd.kill9().await
}

#[tokio::test]
async fn a_saved_address_that_cannot_bind_does_not_stop_the_daemon() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let busy = std::net::TcpListener::bind("127.0.0.1:0")?;
    std::fs::write(
        dir.path().join("phone-access.json"),
        format!(r#"{{"enabled":true,"bind":"{}"}}"#, busy.local_addr()?),
    )?;
    // The login item must come up even if the port is taken.
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;
    let state = local.phone_access_get().await?;
    assert!(state.enabled && state.listening.is_none(), "{state:?}");
    assert!(state.error.is_some(), "{state:?}");
    assert_eq!(local.ping().await?, "pong");

    // Fixing it from the API works, and clears the problem.
    let fixed = local.phone_access_set(on("127.0.0.1:0")).await?;
    assert!(
        fixed.listening.is_some() && fixed.error.is_none(),
        "{fixed:?}"
    );
    otd.kill9().await
}

/// `ot phone-access`, `ot pair` and `ot doctor` against a daemon started without `--tcp`.
#[tokio::test(flavor = "multi_thread")]
async fn the_cli_turns_phone_access_on_and_off() -> anyhow::Result<()> {
    use std::process::Command;

    let ot = common::bins::ot()?;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let db = dir.path().join("otd.db");
    let run = |args: &[&str]| -> anyhow::Result<(bool, String)> {
        let out = Command::new(&ot)
            .args(args)
            .arg("--db")
            .arg(&db)
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .output()?;
        Ok((
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ))
    };
    let run = |args: &[&str]| tokio::task::block_in_place(|| run(args));

    let (ok, text) = run(&["phone-access", "status"])?;
    assert!(ok && text.contains("phone access: off"), "{text}");
    let (ok, text) = run(&["pair"])?;
    assert!(!ok && text.contains("phone access is off"), "{text}");
    let (_, doctor) = run(&["doctor"])?;
    assert!(doctor.contains("phone access:   off"), "{doctor}");

    let (ok, text) = run(&[
        "phone-access",
        "on",
        "--bind",
        "127.0.0.1:0",
        "--advertise",
        "a.example:7420,b.example:7420",
    ])?;
    assert!(ok && text.contains("phone access: on"), "{text}");
    assert!(text.contains("a.example:7420, b.example:7420"), "{text}");
    let (ok, text) = run(&["pair", "--payload-only"])?;
    assert!(
        ok && text.contains("addr=a.example:7420&kind=public&addr=b.example:7420&kind=public"),
        "{text}"
    );
    let (_, doctor) = run(&["doctor"])?;
    assert!(
        doctor.contains("phone access:   on, listening on 127.0.0.1:"),
        "{doctor}"
    );

    let (ok, text) = run(&["phone-access", "off"])?;
    assert!(ok && text.contains("phone access: off"), "{text}");
    let (ok, text) = run(&["phone-access", "on", "--bind", "nope"])?;
    assert!(!ok && text.contains("not an address"), "{text}");
    let (ok, json) = run(&["phone-access", "status", "--json"])?;
    assert!(ok, "{json}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json)?["enabled"],
        false
    );
    otd.kill9().await
}

/// What the Dioxus app does on a Linux or Windows desktop: `OT_SOURCE=remote` plus the pairing
/// code from `ot pair` pairs this machine, saves private credentials, and from then on the
/// credentials alone connect it to the daemon, as a device that cannot change phone access.
#[tokio::test]
async fn a_remote_desktop_pairs_from_a_payload_then_connects_from_its_credentials()
-> anyhow::Result<()> {
    use std::sync::{Arc, Mutex};

    use ot_app_core::driver::{self, Options, Source, ViewSink};
    use ot_app_core::{AppView, ScreenView, Tab, source_from_env};

    #[derive(Default)]
    struct Last(Mutex<Option<AppView>>);
    impl ViewSink for Last {
        fn render(&self, view: AppView) {
            if let Ok(mut last) = self.0.lock() {
                *last = Some(view);
            }
        }
    }

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;
    // The daemon must serve phones first; with it off there is no code to give.
    assert!(local.pairing_begin(None).await.is_err());
    local.phone_access_set(on("127.0.0.1:0")).await?;
    let payload = local.pairing_begin(None).await?.payload;

    let home = tempfile::tempdir()?;
    let creds = home.path().join("config/remote.json");
    let env = {
        let creds = creds.display().to_string();
        let payload = payload.clone();
        move |with_payload: bool| {
            let creds = creds.clone();
            let payload = payload.clone();
            move |name: &str| match name {
                "OT_SOURCE" => Some("remote".to_owned()),
                "OT_REMOTE_CREDENTIALS" => Some(creds.clone()),
                "OT_DEVICE_NAME" => Some("Linux desktop".to_owned()),
                "OT_PAIRING_PAYLOAD" if with_payload => Some(payload.clone()),
                _ => None,
            }
        }
    };
    // Blocking, as in `main`: on its own thread, outside this test's runtime.
    let paired = {
        let (env, home) = (env(true), home.path().to_owned());
        std::thread::spawn(move || source_from_env(&env, &home)).join()
    }
    .map_err(|_| anyhow::anyhow!("pairing thread panicked"))??;
    assert!(matches!(paired, Source::Remote { .. }));
    assert_eq!(
        ot_platform::files::mode(&std::fs::metadata(&creds)?),
        cfg!(unix).then_some(0o600)
    );
    let devices = local.device_list().await?;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Linux desktop");

    // The code was spent; the stored credentials now carry it.
    let again = {
        let (env, home) = (env(false), home.path().to_owned());
        std::thread::spawn(move || source_from_env(&env, &home)).join()
    }
    .map_err(|_| anyhow::anyhow!("thread panicked"))??;
    assert_eq!(again, paired);

    // Run the app on it: it is online, shows Settings without phone access to change, and cannot pair.
    let last = Arc::new(Last::default());
    let sink: Arc<dyn ViewSink> = last.clone();
    let controller = driver::spawn(again, Options::default(), sink);
    controller.intent(ot_app_core::Intent::OpenTab { tab: Tab::Settings });
    let mut settings = None;
    for _ in 0..500 {
        let view = last.0.lock().ok().and_then(|v| v.clone());
        if let Some(AppView {
            screen: ScreenView::Settings { view },
            ..
        }) = view
            && view.online
        {
            settings = Some(view);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let settings = settings.context("the remote app never showed online settings")?;
    assert!(settings.phone_access.is_none() && !settings.can_pair);

    // A credentials file that other users can read is refused, naming the fix.
    #[cfg(unix)]
    {
        ot_platform::files::set_mode(&creds, 0o644)?;
        let refused = source_from_env(&env(false), home.path());
        assert!(
            refused.is_err_and(|err| err.to_string().contains("chmod 600")),
            "a world-readable token file was accepted"
        );
    }
    otd.kill9().await
}

#[tokio::test]
async fn a_phone_can_read_settings_but_not_change_what_runs_here() -> anyhow::Result<()> {
    use ot_client::domain::{SettingKey, SettingsScope};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;
    let up = local.phone_access_set(on("127.0.0.1:0")).await?;
    let (_, phone) = phone(&local, &up).await?;
    // The scoped pages' keys are open to an admin device (`pairing.rs`); this one is not.
    let key = SettingKey::TerminalShell;

    assert!(!phone.settings_get(SettingsScope::Global, key).await?.is_set);
    let set = phone
        .settings_set(SettingsScope::Global, key, json!("/bin/evil"))
        .await;
    assert!(is_code(&set, codes::FORBIDDEN), "{set:?}");
    let shell = std::env::var("ComSpec").unwrap_or_else(|_| "/bin/sh".to_owned());
    local
        .settings_set(SettingsScope::Global, key, json!(shell))
        .await?;
    let clear = phone.settings_clear(SettingsScope::Global, key).await;
    assert!(is_code(&clear, codes::FORBIDDEN), "{clear:?}");
    assert!(local.settings_get(SettingsScope::Global, key).await?.is_set);
    Ok(())
}

#[tokio::test]
async fn a_phone_cannot_save_or_clear_a_forge_credential() -> anyhow::Result<()> {
    use ot_client::ForgeCredentialUpdate;
    use ot_client::domain::ForgeKind;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_saved(dir.path(), TIMING, &[]).await?;
    let local = otd.unix().await?;
    let up = local.phone_access_set(on("127.0.0.1:0")).await?;
    let (_, phone) = phone(&local, &up).await?;
    let update = |username: &str| ForgeCredentialUpdate {
        kind: ForgeKind::Bitbucket,
        host: "bitbucket.org".to_owned(),
        repository_id: None,
        username: username.to_owned(),
        secret: "ATBB-secret".to_owned(),
    };

    let set = phone.forge_set_credential(update("phone")).await;
    assert!(is_code(&set, codes::FORBIDDEN), "{set:?}");
    let saved = local.forge_set_credential(update("me")).await?;
    assert!(saved.is_set);
    assert_eq!(saved.username.as_deref(), Some("me"));
    let clear = phone
        .forge_clear_credential(ForgeKind::Bitbucket, "bitbucket.org".to_owned(), None)
        .await;
    assert!(is_code(&clear, codes::FORBIDDEN), "{clear:?}");
    let cleared = local
        .forge_clear_credential(ForgeKind::Bitbucket, "bitbucket.org".to_owned(), None)
        .await?;
    assert!(!cleared.is_set);
    Ok(())
}
