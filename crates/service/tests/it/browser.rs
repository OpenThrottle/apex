//! The dedicated browser profile (`browser.status`, `browser.open`, `browser.clearProfile`, plan
//! 01a25310): where it lives, the missing-browser state, opening it without launching a real browser,
//! and clearing it only while no browser runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_browser::{Browser, BrowserHost, Child, Finder, LaunchArgs, Launcher};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn call(module: &RpcModule<Service>, method: &str, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call(method, object).await?)
}

struct Found(Option<Browser>);

impl Finder for Found {
    fn find(&self) -> Option<Browser> {
        self.0.clone()
    }
}

#[derive(Default)]
struct Fake {
    launches: Mutex<Vec<LaunchArgs>>,
    quit: Arc<AtomicBool>,
    count: AtomicUsize,
    /// The DevTools port a launched browser reports (0: it writes none).
    port: AtomicUsize,
    /// Added to `port` after each browser that reports one, so browsers get ports of their own.
    port_step: AtomicUsize,
}

struct Running {
    quit: Arc<AtomicBool>,
    stopped: bool,
}

impl Child for Running {
    fn is_running(&mut self) -> bool {
        !self.stopped && !self.quit.load(Ordering::SeqCst)
    }

    fn stop(&mut self) {
        self.stopped = true;
    }
}

struct Shared(Arc<Fake>);

impl Launcher for Shared {
    fn launch(&self, launch: &LaunchArgs) -> std::io::Result<Box<dyn Child>> {
        self.0.count.fetch_add(1, Ordering::SeqCst);
        self.0.launches.lock().expect("lock").push(launch.clone());
        let port = self.0.port.load(Ordering::SeqCst);
        // Like Chrome: only a browser with a debugging port writes the file.
        let debugging = launch
            .args
            .iter()
            .any(|arg| arg.starts_with("--remote-debugging-port"));
        if port != 0 && debugging {
            let folder = launch
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--user-data-dir="))
                .expect("a profile folder");
            std::fs::write(
                Path::new(folder).join("DevToolsActivePort"),
                format!("{port}\n/devtools/browser/fake\n"),
            )?;
            self.0
                .port
                .fetch_add(self.0.port_step.load(Ordering::SeqCst), Ordering::SeqCst);
        }
        Ok(Box::new(Running {
            quit: Arc::clone(&self.0.quit),
            stopped: false,
        }))
    }
}

fn chrome() -> Browser {
    Browser {
        name: "Google Chrome".to_owned(),
        path: PathBuf::from("/fake/chrome"),
    }
}

async fn open(
    dir: &Path,
    browser: Option<Browser>,
) -> anyhow::Result<(RpcModule<Service>, Arc<Fake>)> {
    let fake = Arc::new(Fake::default());
    let config = Config {
        model_dir: dir.join("no-model"),
        browser: BrowserHost::new(
            Arc::new(Found(browser)),
            Arc::new(Shared(Arc::clone(&fake))),
        )
        .with_settle(Duration::ZERO),
        ..Config::default()
    };
    let service = Service::open(&dir.join("otd.db"), config).await?;
    Ok((service.into_rpc(), fake))
}

async fn set_location(module: &RpcModule<Service>, folder: &Path) -> anyhow::Result<()> {
    call(
        module,
        "settings.set",
        json!({
            "scope": { "kind": "global" },
            "key": "browser.location",
            "value": folder.display().to_string(),
        }),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_profile_defaults_under_openthrottle_and_a_missing_browser_is_a_state_not_an_error()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (module, fake) = open(dir.path(), None).await?;

    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(status["installed"], Value::Null);
    // No `running` check: the default folder is the real `~/.openthrottle/browser`, which a real
    // browser on this machine may hold.
    assert_eq!(status["profile"]["stored"], Value::Null);
    assert_eq!(status["profile"]["effective"], "~/.openthrottle/browser");
    assert_eq!(status["profile"]["default"], "~/.openthrottle/browser");
    let folder = status["profile"]["folder"].as_str().unwrap_or_default();
    assert!(folder.ends_with(".openthrottle/browser"), "{folder}");
    assert!(!folder.starts_with('~'), "{folder}");

    let refused = call(&module, "browser.open", json!({})).await;
    let message = refused.expect_err("no browser").to_string();
    assert!(message.contains("no Chromium-based browser"), "{message}");
    assert_eq!(fake.count.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn opening_launches_on_the_overridden_folder_and_a_second_open_reuses_the_browser()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("signed-in");
    let (module, fake) = open(dir.path(), Some(chrome())).await?;
    set_location(&module, &profile).await?;

    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(status["installed"]["name"], "Google Chrome");
    assert_eq!(status["profile"]["folder"], profile.display().to_string());
    assert_eq!(status["running"], false);

    let opened = call(&module, "browser.open", json!({})).await?;
    assert_eq!(opened["newWindow"], false);
    assert_eq!(opened["status"]["running"], true);
    assert!(profile.is_dir());
    let again = call(&module, "browser.open", json!({})).await?;
    assert_eq!(again["newWindow"], true);

    let launches = fake.launches.lock().expect("lock");
    assert_eq!(launches.len(), 2);
    assert!(
        launches[0]
            .args
            .contains(&format!("--user-data-dir={}", profile.display()))
    );
    Ok(())
}

#[tokio::test]
async fn clearing_is_refused_while_the_browser_runs_then_empties_the_folder() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("signed-in");
    let (module, fake) = open(dir.path(), Some(chrome())).await?;
    set_location(&module, &profile).await?;
    call(&module, "browser.open", json!({})).await?;
    std::fs::write(profile.join("Local State"), "{}")?;

    let refused = call(&module, "browser.clearProfile", json!({})).await;
    let message = refused.expect_err("running").to_string();
    assert!(message.contains("quit it"), "{message}");
    assert!(profile.join("Local State").exists());

    fake.quit.store(true, Ordering::SeqCst);
    let cleared = call(&module, "browser.clearProfile", json!({})).await?;
    assert_eq!(cleared["running"], false);
    assert!(profile.is_dir());
    assert_eq!(std::fs::read_dir(&profile)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn the_location_is_global_only_and_must_be_a_location() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (module, _) = open(dir.path(), None).await?;
    let relative = call(
        &module,
        "settings.set",
        json!({ "scope": { "kind": "global" }, "key": "browser.location", "value": "relative" }),
    )
    .await;
    assert!(relative.is_err());
    Ok(())
}

#[tokio::test]
async fn ensure_without_a_browser_says_what_to_install() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (module, fake) = open(dir.path(), None).await?;
    let refused = call(&module, "browser.ensure", json!({})).await;
    let message = refused.expect_err("no browser").to_string();
    assert!(message.contains("install Google Chrome"), "{message}");
    assert_eq!(fake.count.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn ensure_starts_the_browser_once_and_returns_its_port() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("signed-in");
    let (module, fake) = open(dir.path(), Some(chrome())).await?;
    set_location(&module, &profile).await?;
    fake.port.store(9333, Ordering::SeqCst);
    // A port file left by a browser that quit must not be taken for the new one.
    std::fs::create_dir_all(&profile)?;
    std::fs::write(
        profile.join("DevToolsActivePort"),
        "1111\n/devtools/browser/old\n",
    )?;

    let first = call(&module, "browser.ensure", json!({})).await?;
    assert_eq!(first["port"], 9333);
    let second = call(&module, "browser.ensure", json!({})).await?;
    assert_eq!(second["port"], 9333);
    assert_eq!(fake.count.load(Ordering::SeqCst), 1, "started once");
    Ok(())
}

async fn set_sites(module: &RpcModule<Service>, sites: Value) -> anyhow::Result<Value> {
    call(
        module,
        "settings.set",
        json!({
            "scope": { "kind": "global" },
            "key": "browser.allowedSites",
            "value": sites,
        }),
    )
    .await
}

#[tokio::test]
async fn allowed_sites_default_empty_are_normalized_and_come_back_with_the_port()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("signed-in");
    let (module, fake) = open(dir.path(), Some(chrome())).await?;
    set_location(&module, &profile).await?;
    fake.port.store(9444, Ordering::SeqCst);

    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(status["allowedSites"], json!([]));
    assert_eq!(
        status["profileUsed"], false,
        "the folder does not exist yet"
    );
    let ensured = call(&module, "browser.ensure", json!({})).await?;
    assert_eq!(ensured["allowedSites"], json!([]));
    assert_eq!(ensured["port"], 9444);
    // A launched browser wrote its profile: a site could be signed in now.
    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(status["profileUsed"], true);

    set_sites(
        &module,
        json!(["https://WWW.Claude.ai/a", "claude.ai", "example.com:8080"]),
    )
    .await?;
    let ensured = call(&module, "browser.ensure", json!({})).await?;
    assert_eq!(
        ensured["allowedSites"],
        json!(["www.claude.ai", "claude.ai", "example.com"])
    );
    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(status["allowedSites"], ensured["allowedSites"]);

    for bad in [json!(["bad host"]), json!([""]), json!("claude.ai")] {
        assert!(set_sites(&module, bad).await.is_err());
    }
    let global_only = call(
        &module,
        "settings.set",
        json!({
            "scope": { "kind": "repository", "repositoryId": "01a2c0de-0000-7000-8000-000000000001" },
            "key": "browser.allowedSites",
            "value": ["a.com"],
        }),
    )
    .await;
    assert!(global_only.is_err());

    // Clearing the setting is the default again: no limit.
    call(
        &module,
        "settings.clear",
        json!({ "scope": { "kind": "global" }, "key": "browser.allowedSites" }),
    )
    .await?;
    let ensured = call(&module, "browser.ensure", json!({})).await?;
    assert_eq!(ensured["allowedSites"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_runs_grant_brings_its_sites_until_it_is_dropped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = Arc::new(Fake::default());
    fake.port.store(9222, Ordering::SeqCst);
    let config = Config {
        model_dir: dir.path().join("no-model"),
        browser: BrowserHost::new(
            Arc::new(Found(Some(chrome()))),
            Arc::new(Shared(Arc::clone(&fake))),
        )
        .with_settle(Duration::ZERO),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let grants = service.browser_grants();
    let module = service.into_rpc();
    set_location(&module, &dir.path().join("profile")).await?;

    let run = ot_api::domain::RunId::new_v7();
    let grant = grants.issue(run, vec!["claude.ai".to_owned()])?;
    let other = grants.issue(run, vec!["other.test".to_owned()])?;
    let token = grant.token().to_owned();
    let ensured = call(&module, "browser.ensure", json!({ "grant": token })).await?;
    assert_eq!(ensured["runSites"], json!(["claude.ai"]));
    assert_eq!(ensured["allowedSites"], json!([]));
    let others = call(&module, "browser.ensure", json!({ "grant": other.token() })).await?;
    assert_eq!(others["runSites"], json!(["other.test"]));
    // A thread's answer has no list of its own.
    let thread = call(&module, "browser.ensure", json!({})).await?;
    assert!(thread.get("runSites").is_none(), "{thread}");

    let live = |token: &str| call(&module, "browser.checkGrant", json!({ "grant": token }));
    assert_eq!(live(&token).await?, json!(true));
    assert_eq!(live("made-up").await?, json!(false));
    drop(grant);
    assert_eq!(live(&token).await?, json!(false));
    let refused = call(&module, "browser.ensure", json!({ "grant": token })).await;
    let why = refused.expect_err("an ended grant").to_string();
    assert!(why.contains("has ended"), "{why}");
    assert_eq!(live(other.token()).await?, json!(true));
    Ok(())
}

/// Browser profiles (plan 01a27bad-f70c): the original folder is the Default profile, a new one
/// lives under `browser-profiles`, the default is what the browser runs on, and deleting a
/// profile quits its browser and removes its folder.
#[tokio::test]
async fn profiles_list_create_switch_the_default_and_delete_with_their_folder() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let original = dir.path().join("signed-in");
    let (module, fake) = open(dir.path(), Some(chrome())).await?;
    set_location(&module, &original).await?;

    let listed = call(&module, "browserProfiles.list", json!({})).await?;
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    assert_eq!(listed[0]["name"], "Default");
    assert_eq!(listed[0]["isDefault"], true);
    assert_eq!(listed[0]["original"], true);
    assert_eq!(
        listed[0]["location"]["folder"],
        original.display().to_string()
    );
    assert_eq!(listed[0]["location"]["default"], "~/.openthrottle/browser");
    let original_id = listed[0]["id"].clone();

    let plain = call(
        &module,
        "browserProfiles.create",
        json!({ "profile": { "name": "Personal" } }),
    )
    .await?;
    assert_eq!(plain["location"]["stored"], Value::Null);
    assert_eq!(
        plain["location"]["effective"],
        format!(
            "~/.openthrottle/browser-profiles/{}",
            plain["id"].as_str().unwrap_or_default()
        )
    );
    let work_folder = dir.path().join("work");
    let work = call(
        &module,
        "browserProfiles.create",
        json!({ "profile": { "name": "Work", "folder": work_folder.display().to_string() } }),
    )
    .await?;
    assert_eq!(
        work["location"]["folder"],
        work_folder.display().to_string()
    );
    let renamed = call(
        &module,
        "browserProfiles.rename",
        json!({ "id": work["id"], "name": "Work account" }),
    )
    .await?;
    assert_eq!(renamed["name"], "Work account");

    // The default is the one the browser runs on.
    call(
        &module,
        "browserProfiles.setDefault",
        json!({ "id": work["id"] }),
    )
    .await?;
    let status = call(&module, "browser.status", json!({})).await?;
    assert_eq!(
        status["profile"]["folder"],
        work_folder.display().to_string()
    );
    let refused = call(
        &module,
        "browserProfiles.delete",
        json!({ "id": work["id"] }),
    )
    .await;
    let message = refused.expect_err("the default").to_string();
    assert!(message.contains("default"), "{message}");

    // A browser runs on the work profile; deleting it asks that browser to quit first.
    call(&module, "browser.open", json!({})).await?;
    assert_eq!(fake.count.load(Ordering::SeqCst), 1);
    std::fs::write(work_folder.join("Local State"), "{}")?;
    call(
        &module,
        "browserProfiles.setDefault",
        json!({ "id": original_id }),
    )
    .await?;
    let left = call(
        &module,
        "browserProfiles.delete",
        json!({ "id": work["id"] }),
    )
    .await?;
    assert!(!work_folder.exists());
    let names: Vec<_> = left
        .as_array()
        .into_iter()
        .flatten()
        .map(|profile| profile["name"].clone())
        .collect();
    assert_eq!(names, [json!("Default"), json!("Personal")]);
    Ok(())
}

/// One browser per profile (plan 01a27bad-f70c): two profiles run at once, each on its own folder
/// with its own DevTools port, and a thread's grant reaches its thread's profile while a run's
/// reaches the default.
#[tokio::test]
async fn two_profiles_run_at_once_with_their_own_devtools_ports() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = Arc::new(Fake::default());
    fake.port.store(9300, Ordering::SeqCst);
    fake.port_step.store(1, Ordering::SeqCst);
    let config = Config {
        model_dir: dir.path().join("no-model"),
        browser: BrowserHost::new(
            Arc::new(Found(Some(chrome()))),
            Arc::new(Shared(Arc::clone(&fake))),
        )
        .with_settle(Duration::ZERO),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let grants = service.browser_grants();
    let module = service.clone().into_rpc();
    let original = dir.path().join("signed-in");
    set_location(&module, &original).await?;
    let work_folder = dir.path().join("work");
    let work = call(
        &module,
        "browserProfiles.create",
        json!({ "profile": { "name": "Work", "folder": work_folder.display().to_string() } }),
    )
    .await?;

    let default = call(&module, "browser.ensure", json!({})).await?;
    let other = call(
        &module,
        "browser.ensure",
        json!({ "profileId": work["id"] }),
    )
    .await?;
    assert_eq!(default["port"], 9300);
    assert_eq!(other["port"], 9301, "its own browser, not the default's");
    assert_eq!(fake.count.load(Ordering::SeqCst), 2);

    // Both still run: neither launch quit the other, and asking again starts nothing.
    let status = call(&module, "browser.status", json!({})).await?;
    let work_status = call(
        &module,
        "browser.status",
        json!({ "profileId": work["id"] }),
    )
    .await?;
    assert_eq!(status["running"], true);
    assert_eq!(status["debuggingPort"], 9300);
    assert_eq!(status["profile"]["folder"], original.display().to_string());
    assert_eq!(work_status["running"], true);
    assert_eq!(work_status["debuggingPort"], 9301);
    assert_eq!(
        work_status["profile"]["folder"],
        work_folder.display().to_string()
    );
    assert_eq!(
        call(&module, "browser.ensure", json!({})).await?["port"],
        9300
    );
    assert_eq!(
        call(
            &module,
            "browser.ensure",
            json!({ "profileId": work["id"] })
        )
        .await?["port"],
        9301
    );
    assert_eq!(fake.count.load(Ordering::SeqCst), 2, "each started once");
    let folders: Vec<String> = fake
        .launches
        .lock()
        .expect("lock")
        .iter()
        .filter_map(|launch| {
            launch
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--user-data-dir=").map(str::to_owned))
        })
        .collect();
    assert_eq!(
        folders,
        [
            original.display().to_string(),
            work_folder.display().to_string()
        ]
    );

    // A thread that picked Work gets Work's browser through its grant; a run gets the default.
    let new_chat: ot_api::domain::NewChat =
        serde_json::from_value(json!({ "title": "t", "driver": "claude-code" }))?;
    let chat = service.store().create_chat(new_chat).await?;
    call(
        &module,
        "chat.setBrowserProfile",
        json!({ "id": chat.id, "profileId": work["id"] }),
    )
    .await?;
    let thread = grants.issue_for_chat(chat.id)?;
    let threads = call(
        &module,
        "browser.ensure",
        json!({ "grant": thread.token() }),
    )
    .await?;
    assert_eq!(threads["port"], 9301);
    let run = grants.issue(ot_api::domain::RunId::new_v7(), Vec::new())?;
    let runs = call(&module, "browser.ensure", json!({ "grant": run.token() })).await?;
    assert_eq!(runs["port"], 9300);
    let both = call(
        &module,
        "browser.ensure",
        json!({ "grant": run.token(), "profileId": work["id"] }),
    )
    .await;
    assert!(both.is_err(), "a grant decides the profile");
    assert_eq!(fake.count.load(Ordering::SeqCst), 2);

    let unknown = call(
        &module,
        "browser.status",
        json!({ "profileId": ot_api::domain::BrowserProfileId::new_v7() }),
    )
    .await;
    assert!(unknown.is_err(), "an unknown profile is not the default");
    Ok(())
}
