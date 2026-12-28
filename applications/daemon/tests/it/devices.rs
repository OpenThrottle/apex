//! `devices.*` against `otd --devices fake` (plan 01a2a1bd): streams, input and screenshots of made-up
//! devices, and what a paired device may do. The fake logs what its devices are told, a line each.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, SettingKey, SettingsScope};
use ot_client::{
    Client, HostDeviceAccess, HostDeviceAction, HostDeviceButton, HostDeviceChange,
    HostDeviceControl, HostDeviceControls, HostDeviceHelperState, HostDeviceInput, HostDeviceKind,
    HostDeviceOutcome, HostDevicePoolState, HostDeviceRotation, HostDeviceSetting, HostDeviceSize,
    HostDeviceSourceState, HostDeviceState, HostDeviceStream, HostDeviceTabs, OtApiClient as _,
    Subscription, codes,
};

use crate::common::{Daemon, PATIENCE, Timing, is_code};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};
const IPHONE: &str = "ios:FAKE-IPHONE-17";
const EMULATOR: &str = "avd:Pixel_9";
const PHONE: &str = "adb:FAKEPHONE";
/// The same iPhone on a machine added over SSH.
const STUDIO_IPHONE: &str = "ssh://me@studio/ios:FAKE-IPHONE-17";

const fn size(width: u32, height: u32) -> HostDeviceSize {
    HostDeviceSize { width, height }
}

async fn start(dir: &Path) -> anyhow::Result<(Daemon, Log)> {
    let log = dir.join("devices.log");
    let path = log.to_str().context("a UTF-8 path")?;
    let args = ["--devices", "fake", "--devices-log", path];
    let daemon = Daemon::start_with(dir, TIMING, &args).await?;
    Ok((daemon, Log(log)))
}

struct Log(PathBuf);

impl Log {
    /// What `device` was told, without its frames.
    fn told(&self, device: &str) -> Vec<String> {
        let mut lines = self.lines(device);
        lines.retain(|line| line != "frame");
        lines
    }

    fn frames(&self, device: &str) -> usize {
        let lines = self.lines(device);
        lines.iter().filter(|line| *line == "frame").count()
    }

    fn lines(&self, device: &str) -> Vec<String> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix(device)?.strip_prefix(' '))
            .map(str::to_owned)
            .collect()
    }

    /// Wait until the last thing `device` was told is `what`.
    async fn wait(&self, device: &str, what: &str) -> anyhow::Result<()> {
        let waited = tokio::time::timeout(PATIENCE, async {
            while self.told(device).last().is_none_or(|last| last != what) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        if waited.await.is_err() {
            bail!("{device} was not told {what:?}: {:?}", self.told(device));
        }
        Ok(())
    }
}

type Stream = Subscription<HostDeviceStream>;

async fn next(stream: &mut Stream) -> anyhow::Result<HostDeviceStream> {
    let item = tokio::time::timeout(PATIENCE, stream.next()).await?;
    Ok(item.context("the stream ended")??)
}

/// Open a stream and take what comes before its frames.
async fn watch(
    client: &Client,
    device: &str,
    size: HostDeviceSize,
) -> anyhow::Result<(Stream, u64)> {
    let mut stream = client.devices_stream(device.to_owned(), size).await?;
    let HostDeviceStream::Attached { viewer } = next(&mut stream).await? else {
        bail!("not attached first");
    };
    let HostDeviceStream::State { device: shown } = next(&mut stream).await? else {
        bail!("no state second");
    };
    ensure!(shown.id == device && shown.state == HostDeviceState::Booted);
    Ok((stream, viewer))
}

async fn frame(stream: &mut Stream) -> anyhow::Result<()> {
    match next(stream).await? {
        HostDeviceStream::Frame {
            data,
            width,
            height,
            ..
        } => {
            // A base64 JPEG.
            ensure!(data.starts_with("/9j/") && (width, height) == (390, 844));
            Ok(())
        }
        other => bail!("not a frame: {other:?}"),
    }
}

async fn state_of(client: &Client, device: &str) -> anyhow::Result<HostDeviceState> {
    let devices = client.devices_list().await?;
    let found = devices.into_iter().find(|found| found.id == device);
    Ok(found.context("listed")?.state)
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_stop_with_the_last_viewer_and_the_device_runs_on() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let (one, two) = (daemon.unix().await?, daemon.unix().await?);
    let device = "FAKE-IPHONE-17";

    let (mut small, viewer) = watch(&one, IPHONE, size(300, 700)).await?;
    frame(&mut small).await?;
    log.wait(device, "show 300 700 60").await?;
    // Everyone gets the largest viewer's size, whoever changes it.
    let (mut large, _) = watch(&two, IPHONE, size(600, 1400)).await?;
    frame(&mut large).await?;
    log.wait(device, "show 600 1400 60").await?;
    one.devices_resize(viewer, size(900, 1000)).await?;
    log.wait(device, "show 900 1400 60").await?;

    // The first to leave takes only its size along.
    small.unsubscribe().await?;
    log.wait(device, "show 600 1400 60").await?;
    frame(&mut large).await?;
    let gone = one.devices_resize(viewer, size(1, 1)).await;
    assert!(is_code(&gone, codes::NOT_FOUND), "{gone:?}");

    // The last one leaves without a word, and nothing else holds the device: its helper ends.
    drop(large);
    drop(two);
    log.wait(device, "disconnected").await?;
    let frames = log.frames(device);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(log.frames(device), frames, "frames without a viewer");
    assert_eq!(state_of(&one, IPHONE).await?, HostDeviceState::Booted);
    assert!(!log.told(device).contains(&"shutdown".to_owned()));

    // And it can be watched again.
    let (mut again, _) = watch(&one, IPHONE, size(300, 700)).await?;
    frame(&mut again).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_threads_device_tabs_survive_a_restart_and_leave_devices_running() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let targets = Some(vec![checkout.id]);
    let chat = client
        .chat_create(None, None, None, None, None, targets)
        .await?
        .id;
    let open = |id: &str, name: &str, kind| {
        client.devices_tabs_open(chat, id.to_owned(), name.to_owned(), kind)
    };
    let shown = |list: &HostDeviceTabs| -> Vec<(String, bool)> {
        let tabs = list.tabs.iter();
        tabs.map(|tab| (tab.device_id.clone(), tab.selected))
            .collect()
    };

    let mut tabs = client.devices_tabs_subscribe(chat).await?;
    let first = tokio::time::timeout(PATIENCE, tabs.next()).await?;
    assert_eq!(shown(&first.context("the tabs")??), []);
    open(IPHONE, "iPhone 17", HostDeviceKind::IosSimulator).await?;
    open(PHONE, "Pixel 8", HostDeviceKind::AndroidPhysical).await?;
    // Opening an open one only shows it.
    let answer = open(IPHONE, "iPhone 17", HostDeviceKind::IosSimulator).await?;
    let both = [(IPHONE.to_owned(), true), (PHONE.to_owned(), false)];
    assert_eq!(shown(&answer), both);
    tokio::time::timeout(PATIENCE, async {
        while let Some(list) = tabs.next().await {
            if shown(&list?) == both {
                return Ok(());
            }
        }
        bail!("the tabs ended");
    })
    .await??;
    drop(tabs);
    drop(client);
    daemon.kill9().await?;

    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    let mut tabs = client.devices_tabs_subscribe(chat).await?;
    let kept = tokio::time::timeout(PATIENCE, tabs.next()).await?;
    assert_eq!(shown(&kept.context("the tabs")??), both);
    let left = client.devices_tabs_close(chat, IPHONE.to_owned()).await?;
    assert_eq!(shown(&left), [(PHONE.to_owned(), true)]);
    assert_eq!(state_of(&client, IPHONE).await?, HostDeviceState::Booted);
    assert!(!log.told("FAKE-IPHONE-17").contains(&"shutdown".to_owned()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_starts_streams_and_stops() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;

    let status = client.devices_status().await?;
    let kinds: Vec<_> = status.kinds.iter().map(|k| (k.kind, k.ready)).collect();
    assert_eq!(
        kinds,
        [
            (HostDeviceKind::IosSimulator, true),
            (HostDeviceKind::AndroidEmulator, true),
            (HostDeviceKind::AndroidPhysical, true),
        ]
    );

    assert_eq!(
        state_of(&client, EMULATOR).await?,
        HostDeviceState::Shutdown
    );
    let refused = client
        .devices_stream(EMULATOR.to_owned(), size(300, 700))
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");

    let started = client.devices_start(EMULATOR.to_owned()).await?;
    assert_eq!(started.state, HostDeviceState::Booting);
    let ready = client.devices_attach(EMULATOR.to_owned()).await?;
    assert_eq!(ready.state, HostDeviceState::Booted);

    // Input needs no stream, and starts no frames.
    client
        .devices_button(EMULATOR.to_owned(), HostDeviceButton::Back)
        .await?;
    log.wait("emulator-5554", "key 4 0").await?;
    assert_eq!(log.frames("emulator-5554"), 0);
    let refused = client
        .devices_button(IPHONE.to_owned(), HostDeviceButton::Back)
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");

    // Only the foldable emulator folds.
    client.devices_fold(EMULATOR.to_owned(), true).await?;
    log.wait("emulator-5554", "fold").await?;
    client.devices_fold(EMULATOR.to_owned(), false).await?;
    log.wait("emulator-5554", "unfold").await?;
    for device in [IPHONE, PHONE] {
        let refused = client.devices_fold(device.to_owned(), true).await;
        assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    }

    // The connection the input made is kept a while, so here the last viewer only hides the screen.
    let (mut stream, _) = watch(&client, EMULATOR, size(300, 700)).await?;
    frame(&mut stream).await?;
    stream.unsubscribe().await?;
    log.wait("emulator-5554", "hide").await?;
    let frames = log.frames("emulator-5554");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(log.frames("emulator-5554"), frames);

    let (mut stream, _) = watch(&client, EMULATOR, size(300, 700)).await?;
    frame(&mut stream).await?;
    client.devices_stop(EMULATOR.to_owned()).await?;
    let reason = loop {
        match next(&mut stream).await? {
            HostDeviceStream::Closed { reason } => break reason,
            HostDeviceStream::Frame { .. } => {}
            other => bail!("unexpected: {other:?}"),
        }
    };
    assert_eq!(reason, "it was shut down");
    assert_eq!(
        state_of(&client, EMULATOR).await?,
        HostDeviceState::Shutdown
    );

    let phone = client.devices_stop(PHONE.to_owned()).await;
    assert!(is_code(&phone, codes::INVALID), "{phone:?}");
    let unknown = client.devices_attach("ios:nobody".to_owned()).await;
    assert!(is_code(&unknown, codes::NOT_FOUND), "{unknown:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_follows_a_turned_device() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    for (id, device) in [(IPHONE, "FAKE-IPHONE-17"), (PHONE, "FAKEPHONE")] {
        let (mut stream, _) = watch(&client, id, size(300, 700)).await?;
        frame(&mut stream).await?;
        for (rotation, told, shape) in [
            (HostDeviceRotation::Left, "turn left", (844, 390)),
            (HostDeviceRotation::Right, "turn right", (390, 844)),
        ] {
            client.devices_rotate(id.to_owned(), rotation).await?;
            log.wait(device, told).await?;
            let turned = tokio::time::timeout(PATIENCE, async {
                loop {
                    if let HostDeviceStream::Frame { width, height, .. } = next(&mut stream).await?
                        && (width, height) == shape
                    {
                        return anyhow::Ok(());
                    }
                }
            });
            turned.await??;
        }
    }
    Ok(())
}

fn control(
    controls: &HostDeviceControls,
    setting: HostDeviceSetting,
) -> anyhow::Result<&HostDeviceControl> {
    let mut controls = controls.controls.iter();
    controls
        .find(|control| control.setting == setting)
        .context("offered")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_devices_settings_are_read_and_changed() -> anyhow::Result<()> {
    use HostDeviceSetting::{DarkMode, LayoutBounds, TextSize, Wifi};
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    let change = |device: &str, change| client.devices_change(device.to_owned(), change);

    let before = client.devices_controls(IPHONE.to_owned()).await?;
    let app = before.app.clone().context("an app is in front")?;
    ensure!(control(&before, DarkMode)?.on == Some(false));
    ensure!(control(&before, LayoutBounds)?.unavailable.is_some());
    ensure!(control(&before, TextSize)?.choices.len() == 12);
    let dark = HostDeviceChange::Switch {
        setting: DarkMode,
        on: true,
    };
    change(IPHONE, dark.clone()).await?;
    let after = client.devices_controls(IPHONE.to_owned()).await?;
    ensure!(control(&after, DarkMode)?.on == Some(true));
    let payload = r#"{"aps":{"alert":"Hi"}}"#.to_owned();
    let push = HostDeviceChange::Push {
        app: app.clone(),
        payload: payload.clone(),
    };
    change(IPHONE, push.clone()).await?;
    log.wait("FAKE-IPHONE-17", &format!("push {app} {payload}"))
        .await?;

    // The phone has a network and no push, and its permissions say how they stand.
    let wifi = |on| HostDeviceChange::Switch { setting: Wifi, on };
    change(PHONE, wifi(false)).await?;
    let phone = client.devices_controls(PHONE.to_owned()).await?;
    ensure!(control(&phone, Wifi)?.on == Some(false));
    let permission = phone.permissions.first().context("a permission")?;
    ensure!(permission.granted.is_some());
    change(
        PHONE,
        HostDeviceChange::Permission {
            app,
            permission: permission.id.clone(),
            access: HostDeviceAccess::Revoke,
        },
    )
    .await?;
    for (device, wrong) in [(PHONE, push), (IPHONE, wifi(true))] {
        let refused = change(device, wrong).await;
        assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    }
    let off = change(EMULATOR, dark).await;
    assert!(is_code(&off, codes::INVALID), "{off:?}");

    for device in [IPHONE, PHONE] {
        let seen = client.devices_inspect(device.to_owned()).await?;
        ensure!((seen.width, seen.height) == (390.0, 844.0) && seen.app.is_some());
        ensure!(seen.elements.iter().any(|element| element.label == "Green"));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_over_ssh_lends_its_devices_and_is_kept() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    assert!(client.devices_sources_list().await?.is_empty());
    let bad = client
        .devices_sources_add("-oProxyCommand=x".to_owned())
        .await;
    assert!(is_code(&bad, codes::INVALID), "{bad:?}");

    let checks = client.devices_sources_test("me@studio".to_owned()).await?;
    assert!(checks.iter().all(|check| check.ok), "{checks:?}");
    let checks = client.devices_sources_test("locked".to_owned()).await?;
    assert!(!checks[0].ok && checks[0].fix.is_some(), "{checks:?}");
    assert!(
        client.devices_sources_list().await?.is_empty(),
        "only tested"
    );

    let added = client.devices_sources_add(" me@studio ".to_owned()).await?;
    assert_eq!(added.target, "me@studio");
    assert_eq!(
        (added.state, added.devices),
        (HostDeviceSourceState::Connected, 3)
    );
    client.devices_sources_add("me@studio".to_owned()).await?;
    let away = client.devices_sources_add("nowhere".to_owned()).await?;
    assert_eq!(away.state, HostDeviceSourceState::Offline);
    assert!(away.problem.is_some());
    assert_eq!(client.devices_sources_list().await?.len(), 2);

    // Its devices work as this machine's do.
    let devices = client.devices_list().await?;
    let of = devices
        .iter()
        .filter(|device| device.host.as_deref() == Some("me@studio"));
    assert_eq!(of.count(), 3);
    let (mut stream, _) = watch(&client, STUDIO_IPHONE, size(390, 844)).await?;
    frame(&mut stream).await?;
    let tap = HostDeviceInput::Tap { x: 0.5, y: 0.25 };
    client.devices_input(STUDIO_IPHONE.to_owned(), tap).await?;
    log.wait("me@studio/FAKE-IPHONE-17", "touch up 0.50000 0.25000")
        .await?;
    assert!(log.told("FAKE-IPHONE-17").is_empty(), "not this machine's");
    drop(stream);
    let studio_pro = "ssh://me@studio/ios:FAKE-IPHONE-17-PRO";
    client.devices_start(studio_pro.to_owned()).await?;
    assert_eq!(
        state_of(&client, studio_pro).await?,
        HostDeviceState::Booted
    );
    assert_eq!(
        state_of(&client, "ios:FAKE-IPHONE-17-PRO").await?,
        HostDeviceState::Shutdown
    );

    // A paired client uses them and changes nothing about the machines.
    let paired = daemon.tcp().await?;
    assert_eq!(paired.devices_sources_list().await?.len(), 2);
    let target = || "me@studio".to_owned();
    let refused = [
        paired.devices_sources_add(target()).await.map(|_| ()),
        paired.devices_sources_remove(target()).await,
        paired.devices_sources_test(target()).await.map(|_| ()),
    ];
    for refused in refused {
        assert!(is_code(&refused, codes::FORBIDDEN), "{refused:?}");
    }
    drop((client, paired));
    daemon.kill9().await?;

    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    assert_eq!(
        state_of(&client, STUDIO_IPHONE).await?,
        HostDeviceState::Booted
    );
    client.devices_sources_remove(target()).await?;
    let gone = client.devices_sources_remove(target()).await;
    assert!(is_code(&gone, codes::NOT_FOUND), "{gone:?}");
    let left = client.devices_list().await?;
    assert!(left.iter().all(|device| device.host.is_none()), "{left:?}");
    let used = client.devices_screenshot(STUDIO_IPHONE.to_owned()).await;
    assert!(is_code(&used, codes::INVALID), "{used:?}");
    Ok(())
}

/// A Simlock pool, one of its iPhones, and what the log calls the device it leases.
const POOL: &str = "https://pool.example.com";
const POOL_IPHONE: &str = "pool:pool.example.com/ios/26.4/iPhone+17+Pro";
const LEASED: &str = "pool.example.com/FAKE-IPHONE-17-PRO";
const POOL_TOKEN: &str = "slk_agent_7f3a";

async fn switch_simlock(client: &Client, on: bool) -> anyhow::Result<()> {
    let key = SettingKey::DevicesSimlockEnabled;
    client
        .settings_set(SettingsScope::Global, key, serde_json::Value::Bool(on))
        .await?;
    Ok(())
}

/// Every file under `dir` that has `text` in it.
fn files_with(dir: &Path, text: &str) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.extend(files_with(&entry.path(), text)?);
        } else if entry.file_type()?.is_file() {
            let bytes = std::fs::read(entry.path())?;
            if bytes.windows(text.len()).any(|at| at == text.as_bytes()) {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_is_added_over_https_alone_and_its_token_is_told_to_nobody() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    let add = async |url: &str, token: &str| {
        let added = client.devices_pools_add(url.to_owned(), token.to_owned());
        added.await
    };

    let off = add(POOL, POOL_TOKEN).await;
    assert!(is_code(&off, codes::INVALID), "off by default: {off:?}");
    switch_simlock(&client, true).await?;
    for url in [
        "http://pool.example.com",
        "pool.example.com",
        "wss://pool.example.com",
    ] {
        let refused = add(url, POOL_TOKEN).await;
        assert!(is_code(&refused, codes::INVALID), "{url}: {refused:?}");
    }
    let refused = add(POOL, "slk_wrong").await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(!format!("{refused:?}").contains("slk_wrong"));
    assert!(client.devices_pools_list().await?.is_empty());

    let added = add(POOL, POOL_TOKEN).await?;
    assert_eq!(added.name, "pool.example.com");
    assert_eq!(added.state, HostDevicePoolState::Connected);

    // The user's own phone sees it, and can neither add, remove nor turn the switch.
    let paired = daemon.tcp().await?;
    assert_eq!(paired.devices_pools_list().await?.len(), 1);
    let refused = [
        paired
            .devices_pools_add(POOL.to_owned(), POOL_TOKEN.to_owned())
            .await
            .map(|_| ()),
        paired.devices_pools_remove(POOL.to_owned()).await,
        paired
            .settings_set(
                SettingsScope::Global,
                SettingKey::DevicesSimlockEnabled,
                serde_json::Value::Bool(false),
            )
            .await
            .map(|_| ()),
        paired
            .devices_start(POOL_IPHONE.to_owned())
            .await
            .map(|_| ()),
        paired.devices_stop(POOL_IPHONE.to_owned()).await,
    ];
    for refused in refused {
        assert!(is_code(&refused, codes::FORBIDDEN), "{refused:?}");
    }

    // Neither an answer nor a file has the token: it is in the secret store alone.
    let answers = format!(
        "{:?} {:?} {:?} {:?}",
        client.devices_pools_list().await?,
        client.devices_list().await?,
        client.devices_status().await?,
        client.devices_agent_list(None).await?,
    );
    assert!(!answers.contains(POOL_TOKEN), "{answers}");
    drop((client, paired));
    daemon.kill9().await?;
    let told = files_with(dir.path(), POOL_TOKEN)?;
    assert!(told.is_empty(), "{told:?}");

    // This store forgets with the process, so the pool is kept and says what it lacks.
    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    let pools = client.devices_pools_list().await?;
    assert_eq!(pools[0].state, HostDevicePoolState::Offline);
    let problem = pools[0].problem.as_deref().unwrap_or_default();
    assert!(problem.contains("token"), "{problem}");
    client.devices_pools_remove(POOL.to_owned()).await?;
    let gone = client.devices_pools_remove(POOL.to_owned()).await;
    assert!(is_code(&gone, codes::NOT_FOUND), "{gone:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_device_is_leased_streamed_touched_and_returned() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    switch_simlock(&client, true).await?;
    client
        .devices_pools_add(POOL.to_owned(), POOL_TOKEN.to_owned())
        .await?;

    // Beside this machine's devices, and off until it is leased.
    let devices = client.devices_list().await?;
    assert!(devices.iter().any(|device| device.id == IPHONE));
    assert_eq!(
        state_of(&client, POOL_IPHONE).await?,
        HostDeviceState::Shutdown
    );
    client.devices_start(POOL_IPHONE.to_owned()).await?;
    let (mut stream, _) = watch(&client, POOL_IPHONE, size(390, 844)).await?;
    frame(&mut stream).await?;
    let tap = HostDeviceInput::Tap { x: 0.5, y: 0.25 };
    client.devices_input(POOL_IPHONE.to_owned(), tap).await?;
    log.wait(LEASED, "input 03 {\"type\":\"end\",\"x\":0.5,\"y\":0.25}")
        .await?;

    // Closing the last view of it keeps the lease.
    drop(stream);
    log.wait(LEASED, "stream closed").await?;
    let leased = client.devices_pools_list().await?.remove(0).leased;
    assert_eq!(leased, ["iPhone 17 Pro"]);

    // What the pane does not offer works for an agent.
    let act = async |action| {
        let reply = client.devices_agent_act(None, POOL_IPHONE.to_owned(), action);
        reply.await
    };
    act(HostDeviceAction::Open).await?;
    let shot = act(HostDeviceAction::Screenshot).await?.outcome;
    let HostDeviceOutcome::Screenshot { mime, data } = &shot else {
        bail!("no screenshot: {shot:?}");
    };
    assert!(mime.starts_with("image/") && !data.0.is_empty(), "{mime}");
    act(HostDeviceAction::Rotate {
        rotation: HostDeviceRotation::Left,
    })
    .await?;
    log.wait(LEASED, "input 07 {\"orientation\":\"landscape_left\"}")
        .await?;

    client.devices_stop(POOL_IPHONE.to_owned()).await?;
    let returned = log.told(LEASED);
    assert!(returned.iter().any(|line| line == "return"), "{returned:?}");
    assert!(client.devices_pools_list().await?[0].leased.is_empty());

    // Removing a pool returns what is leased from it, and turned off it lends nothing.
    client.devices_start(POOL_IPHONE.to_owned()).await?;
    let (stream, _) = watch(&client, POOL_IPHONE, size(390, 844)).await?;
    drop(stream);
    client.devices_pools_remove(POOL.to_owned()).await?;
    let returns = log.told(LEASED);
    let returns = returns.iter().filter(|line| *line == "return").count();
    assert_eq!(returns, 2);
    client
        .devices_pools_add(POOL.to_owned(), POOL_TOKEN.to_owned())
        .await?;
    switch_simlock(&client, false).await?;
    let pools = client.devices_pools_list().await?;
    assert_eq!(pools[0].state, HostDevicePoolState::Off);
    let left = client.devices_list().await?;
    assert!(left.iter().all(|device| device.id != POOL_IPHONE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_are_checked_and_a_stale_helper_is_updated() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    client.devices_sources_add("nowhere".to_owned()).await?;
    let phone = async || -> anyhow::Result<_> {
        let machines = client.devices_versions_check().await?;
        ensure!(machines.len() == 2 && machines[1].problem.is_some());
        ensure!(machines[0].tools.iter().all(|tool| tool.version.is_some()));
        let mut helpers = machines[0].helpers.iter();
        let on = helpers.find(|helper| helper.device_id.as_deref() == Some(PHONE));
        on.cloned().context("the phone's helper")
    };
    let stale = phone().await?;
    assert_eq!(stale.state, HostDeviceHelperState::Stale);
    assert!(
        stale
            .installed
            .is_some_and(|installed| installed != stale.wanted)
    );

    let paired = daemon.tcp().await?;
    paired.devices_versions_check().await?;
    let device = || Some(PHONE.to_owned());
    let refused = paired
        .devices_versions_update(None, stale.helper, device())
        .await;
    assert!(is_code(&refused, codes::FORBIDDEN), "{refused:?}");
    let elsewhere = client
        .devices_versions_update(Some("nowhere".to_owned()), stale.helper, device())
        .await;
    assert!(is_code(&elsewhere, codes::INVALID), "{elsewhere:?}");

    let done = client
        .devices_versions_update(None, stale.helper, device())
        .await?;
    assert!(done);
    let current = phone().await?;
    assert_eq!(current.state, HostDeviceHelperState::Current);
    assert_eq!(current.installed, Some(current.wanted));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_machine_shows_what_it_had_offline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, _) = start(dir.path()).await?;
    let client = daemon.unix().await?;
    // `attic` is switched off once it was listed and got a helper.
    client.devices_sources_add("attic".to_owned()).await?;
    let offline = async || -> anyhow::Result<Vec<_>> {
        let devices = client.devices_list().await?;
        Ok(devices
            .into_iter()
            .filter(|device| device.offline)
            .collect())
    };
    let devices = tokio::time::timeout(PATIENCE, async {
        loop {
            let devices = offline().await?;
            if !devices.is_empty() {
                return anyhow::Ok(devices);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(devices.len(), 3);
    for device in &devices {
        assert_eq!(device.state, HostDeviceState::Shutdown);
        assert!(device.problem.is_some(), "{device:?}");
    }
    let started = client.devices_start(devices[0].id.clone()).await;
    assert!(is_code(&started, codes::INVALID), "{started:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_watches_and_touches_but_changes_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    // With every scope there is.
    let paired = daemon.tcp().await?;

    assert_eq!(state_of(&paired, PHONE).await?, HostDeviceState::Booted);
    let (mut stream, viewer) = watch(&paired, PHONE, size(300, 700)).await?;
    frame(&mut stream).await?;
    paired.devices_resize(viewer, size(200, 400)).await?;
    log.wait("FAKEPHONE", "show 200 400 60").await?;
    let tap = HostDeviceInput::Tap { x: 0.5, y: 0.25 };
    paired.devices_input(PHONE.to_owned(), tap).await?;
    log.wait("FAKEPHONE", "touch up 0.50000 0.25000").await?;
    paired
        .devices_button(PHONE.to_owned(), HostDeviceButton::Home)
        .await?;
    log.wait("FAKEPHONE", "key 3 0").await?;
    for device in [PHONE, IPHONE] {
        let shot = paired.devices_screenshot(device.to_owned()).await?;
        assert_eq!((shot.width, shot.height), (390, 844));
        assert!(shot.data.0.starts_with(b"\x89PNG"));
    }

    let started = paired.devices_start(EMULATOR.to_owned()).await;
    assert!(is_code(&started, codes::FORBIDDEN), "{started:?}");
    let stopped = paired.devices_stop(IPHONE.to_owned()).await;
    assert!(is_code(&stopped, codes::FORBIDDEN), "{stopped:?}");
    let set = paired
        .settings_set(
            SettingsScope::Global,
            SettingKey::DevicesAgentsAllowed,
            serde_json::Value::Bool(true),
        )
        .await;
    assert!(is_code(&set, codes::FORBIDDEN), "{set:?}");
    assert_eq!(state_of(&paired, IPHONE).await?, HostDeviceState::Booted);
    assert_eq!(
        state_of(&paired, EMULATOR).await?,
        HostDeviceState::Shutdown
    );
    Ok(())
}

/// How many frames come within `time`.
async fn frames_within(stream: &mut Stream, time: Duration) -> anyhow::Result<u32> {
    let end = tokio::time::Instant::now() + time;
    let mut count = 0;
    while let Ok(item) = tokio::time::timeout_at(end, stream.next()).await {
        let item = item.context("the stream ended")??;
        ensure!(matches!(item, HostDeviceStream::Frame { .. }));
        count += 1;
    }
    Ok(count)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_gets_smaller_and_fewer_frames_than_a_local_client() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (daemon, log) = start(dir.path()).await?;
    let (local, paired) = (daemon.unix().await?, daemon.tcp().await?);
    let told = |what: &'static str| log.wait("FAKEPHONE", what);

    // However large a size it asks for, on opening the stream and later.
    let (mut far, far_viewer) = watch(&paired, PHONE, size(3000, 3000)).await?;
    told("show 1280 1280 60").await?;
    paired.devices_resize(far_viewer, size(600, 1200)).await?;
    told("show 600 1200 60").await?;
    paired.devices_resize(far_viewer, size(600, 4000)).await?;
    told("show 600 1280 60").await?;
    // A local viewer gets what it asks for, and the stream follows the larger of the two.
    let (mut near, near_viewer) = watch(&local, PHONE, size(1500, 3000)).await?;
    told("show 1500 3000 60").await?;
    local.devices_resize(near_viewer, size(300, 700)).await?;
    told("show 600 1280 60").await?;

    // The made-up phone sends 40 frames a second; a paired device gets 20 of them.
    let time = Duration::from_secs(3);
    let (near, far) = tokio::try_join!(
        frames_within(&mut near, time),
        frames_within(&mut far, time)
    )?;
    assert!((10..=62).contains(&far), "{far} frames in 3 s");
    assert!(near > far + far / 4, "{near} frames here, {far} there");
    Ok(())
}
