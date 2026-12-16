//! `browser.agentTabs.*` without a browser: what a browser server may report and under whom, who
//! may list and stream an agent's tabs, and its tabs leaving when the process (or its grant) does.
//! Watching a tab against a browser is covered by `ot_browser::tabs`' fake-CDP tests.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{ChatId, RunId};
use ot_browser::{Browser, BrowserHost, Child, Finder, LaunchArgs, Launcher};
use serde_json::{Value, json};

use super::host_of;
use crate::{Caller, Config, Service};

struct NoBrowser;

impl Finder for NoBrowser {
    fn find(&self) -> Option<Browser> {
        None
    }
}

impl Launcher for NoBrowser {
    fn launch(&self, _: &LaunchArgs) -> std::io::Result<Box<dyn Child>> {
        Err(std::io::Error::other("no browser in tests"))
    }
}

async fn open(dir: &Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        browser: BrowserHost::new(Arc::new(NoBrowser), Arc::new(NoBrowser)),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

fn params(params: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn call(module: &RpcModule<Service>, method: &str, value: Value) -> anyhow::Result<Value> {
    Ok(module.call(method, params(value)?).await?)
}

/// Attach as `grant`'s browser server: the subscription (the process being there) and its key.
async fn attach(
    module: &RpcModule<Service>,
    grant: &str,
) -> anyhow::Result<(jsonrpsee::core::server::Subscription, u64)> {
    let mut presence = module
        .subscribe_unbounded(
            "browser.agentTabs.attach",
            params(json!({ "grant": grant }))?,
        )
        .await?;
    let (attached, _) = presence.next::<Value>().await.expect("attached")?;
    assert_eq!(attached["kind"], "attached");
    let process = attached["process"].as_u64().expect("a process key");
    Ok((presence, process))
}

async fn report_open(
    module: &RpcModule<Service>,
    grant: &str,
    process: u64,
    target: &str,
    url: &str,
) -> anyhow::Result<Value> {
    call(
        module,
        "browser.agentTabs.report",
        json!({
            "grant": grant,
            "process": process,
            "report": { "kind": "opened", "targetId": target, "url": url, "title": "T" },
        }),
    )
    .await
}

async fn targets(module: &RpcModule<Service>, owner: Value) -> anyhow::Result<Vec<String>> {
    let tabs = call(module, "browser.agentTabs.list", json!({ "owner": owner })).await?;
    Ok(tabs["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tab| tab["targetId"].as_str().unwrap_or_default().to_owned())
        .collect())
}

/// Wait until `owner` has no agent tabs.
async fn until_empty(module: &RpcModule<Service>, owner: Value) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !targets(module, owner.clone()).await?.is_empty() {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the tabs were not dropped"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

#[tokio::test]
async fn tabs_of_an_exited_browser_server_disappear() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = ChatId::new_v7();
    let grant = service.browser_grants().issue_for_chat(chat)?;
    let module = service.into_rpc();
    let owner = json!({ "chat": chat });

    let mut changes = module
        .subscribe_unbounded(
            "browser.agentTabs.subscribe",
            params(json!({ "owner": owner }))?,
        )
        .await?;
    let (first, _) = changes.next::<Value>().await.expect("the list")?;
    assert_eq!(first["tabs"], json!([]));

    let (presence, process) = attach(&module, grant.token()).await?;
    report_open(&module, grant.token(), process, "T1", "https://a.example/").await?;
    report_open(&module, grant.token(), process, "T2", "https://b.example/").await?;
    assert_eq!(targets(&module, owner.clone()).await?, ["T1", "T2"]);
    let (next, _) = changes.next::<Value>().await.expect("a change")?;
    assert_eq!(next["owner"], owner);
    assert_eq!(next["tabs"][0]["url"], "https://a.example/");

    // The page moved on; then one tab closed.
    report_open(
        &module,
        grant.token(),
        process,
        "T1",
        "https://a.example/next",
    )
    .await?;
    call(
        &module,
        "browser.agentTabs.report",
        json!({
            "grant": grant.token(),
            "process": process,
            "report": { "kind": "closed", "targetId": "T2" },
        }),
    )
    .await?;
    let tabs = call(&module, "browser.agentTabs.list", json!({ "owner": owner })).await?;
    assert_eq!(
        tabs["tabs"],
        json!([{ "targetId": "T1", "url": "https://a.example/next", "title": "T", "held": false }])
    );

    // The process exits: its connection, and so its presence, goes.
    drop(presence);
    until_empty(&module, owner.clone()).await?;
    // A report from a process that is no longer attached is refused.
    let late = report_open(&module, grant.token(), process, "T3", "https://c.example/").await;
    assert!(
        late.expect_err("not attached")
            .to_string()
            .contains("not attached")
    );
    Ok(())
}

#[tokio::test]
async fn a_grant_that_ends_takes_its_tabs_with_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = ChatId::new_v7();
    let grant = service.browser_grants().issue_for_chat(chat)?;
    let token = grant.token().to_owned();
    let module = service.into_rpc();
    let owner = json!({ "chat": chat });
    let (_presence, process) = attach(&module, &token).await?;
    report_open(&module, &token, process, "T1", "https://a.example/").await?;
    assert_eq!(targets(&module, owner.clone()).await?, ["T1"]);

    // The turn ended.
    drop(grant);
    assert!(targets(&module, owner).await?.is_empty());
    let refused = report_open(&module, &token, process, "T1", "https://a.example/").await;
    assert!(refused.expect_err("ended").to_string().contains("ended"));
    let attach_again = module
        .subscribe_unbounded(
            "browser.agentTabs.attach",
            params(json!({ "grant": token }))?,
        )
        .await;
    assert!(attach_again.is_err(), "an ended grant cannot attach");
    Ok(())
}

#[tokio::test]
async fn a_chat_lists_and_streams_only_its_own_agents_tabs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let (mine, theirs) = (ChatId::new_v7(), ChatId::new_v7());
    let grants = service.browser_grants();
    let my_grant = grants.issue_for_chat(mine)?;
    let their_grant = grants.issue_for_chat(theirs)?;
    let module = service.into_rpc();
    let (_mine_present, my_process) = attach(&module, my_grant.token()).await?;
    let (_theirs_present, their_process) = attach(&module, their_grant.token()).await?;
    report_open(
        &module,
        my_grant.token(),
        my_process,
        "MINE",
        "https://a.example/",
    )
    .await?;
    report_open(
        &module,
        their_grant.token(),
        their_process,
        "THEIRS",
        "https://b.example/",
    )
    .await?;

    assert_eq!(targets(&module, json!({ "chat": mine })).await?, ["MINE"]);
    assert_eq!(
        targets(&module, json!({ "chat": theirs })).await?,
        ["THEIRS"]
    );

    // A process cannot report under another grant's process: the owner is always its grant's.
    let crossed = report_open(
        &module,
        my_grant.token(),
        their_process,
        "SNEAKY",
        "https://a.example/",
    )
    .await;
    assert!(crossed.is_err());
    assert_eq!(
        targets(&module, json!({ "chat": theirs })).await?,
        ["THEIRS"]
    );

    // Streaming another chat's agent tab under this chat is not found, before any browser is
    // reached; this chat's own tab gets as far as the browser (none in this test).
    let viewport = json!({ "width": 800.0, "height": 600.0, "scale": 2.0 });
    let foreign = module
        .subscribe_unbounded(
            "browser.agentTabs.stream",
            params(
                json!({ "owner": { "chat": mine }, "targetId": "THEIRS", "viewport": viewport }),
            )?,
        )
        .await;
    let message = foreign.expect_err("not this chat's").to_string();
    assert!(message.contains("not found"), "{message}");
    let own = module
        .subscribe_unbounded(
            "browser.agentTabs.stream",
            params(json!({ "owner": { "chat": mine }, "targetId": "MINE", "viewport": viewport }))?,
        )
        .await;
    let message = own.expect_err("no browser").to_string();
    assert!(message.contains("no Chromium-based browser"), "{message}");
    Ok(())
}

#[tokio::test]
async fn a_runs_browser_server_reports_only_its_sites_under_its_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let run = RunId::new_v7();
    let grant = service
        .browser_grants()
        .issue(run, vec!["claude.ai".to_owned()])?;
    let module = service.into_rpc();
    let (_presence, process) = attach(&module, grant.token()).await?;

    report_open(
        &module,
        grant.token(),
        process,
        "T1",
        "https://www.claude.ai/x",
    )
    .await?;
    let off_list = report_open(&module, grant.token(), process, "T2", "https://evil.test/").await;
    assert!(off_list.is_err(), "a page off the run's sites");
    let scheme = report_open(&module, grant.token(), process, "T3", "file:///etc/passwd").await;
    assert!(scheme.is_err(), "only http and https pages");

    assert_eq!(targets(&module, json!({ "run": run })).await?, ["T1"]);
    Ok(())
}

#[tokio::test]
async fn only_a_live_grants_holder_reports_and_only_the_user_watches() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let module = service.clone().into_rpc();
    let made_up = module
        .subscribe_unbounded(
            "browser.agentTabs.attach",
            params(json!({ "grant": "made-up" }))?,
        )
        .await;
    assert!(made_up.is_err());
    let report = report_open(&module, "made-up", 1, "T1", "https://a.example/").await;
    assert!(report.is_err());

    let agent = service.methods_for(Caller::LEGACY_AGENT)?;
    let names: Vec<&str> = agent
        .method_names()
        .filter(|name| name.starts_with("browser.agentTabs."))
        .collect();
    for reported in ["browser.agentTabs.attach", "browser.agentTabs.report"] {
        assert!(names.contains(&reported), "{names:?}");
    }
    for watched in [
        "browser.agentTabs.takeControl",
        "browser.agentTabs.handBack",
        "browser.agentTabs.input",
        "browser.agentTabs.list",
        "browser.agentTabs.stream",
        "browser.agentTabs.subscribe",
        "browser.agentTabs.resize",
    ] {
        assert!(!names.contains(&watched), "{watched} is the user's");
    }
    Ok(())
}

async fn held(module: &RpcModule<Service>, owner: Value) -> anyhow::Result<Vec<bool>> {
    let tabs = call(module, "browser.agentTabs.list", json!({ "owner": owner })).await?;
    Ok(tabs["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tab| tab["held"].as_bool().unwrap_or_default())
        .collect())
}

#[tokio::test]
async fn the_user_takes_control_of_an_agent_tab_and_hands_it_back() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let (chat, other) = (ChatId::new_v7(), ChatId::new_v7());
    let grant = service.browser_grants().issue_for_chat(chat)?;
    let module = service.clone().into_rpc();
    let owner = json!({ "chat": chat });
    let (mut presence, process) = attach(&module, grant.token()).await?;
    report_open(&module, grant.token(), process, "T1", "https://a.example/").await?;
    report_open(&module, grant.token(), process, "T2", "https://b.example/").await?;
    let take = |target: &str, owner: &Value| json!({ "owner": owner, "targetId": target });
    let input = |target: &str| {
        json!({
            "owner": { "chat": chat }, "targetId": target,
            "viewport": { "width": 320.0, "height": 200.0, "scale": 1.0 },
            "input": { "kind": "text", "text": "hi" },
        })
    };

    // Input before taking control is refused, and another chat cannot take this one's tab.
    let early = call(&module, "browser.agentTabs.input", input("T1")).await;
    let message = early.expect_err("not held").to_string();
    assert!(message.contains("take control"), "{message}");
    let foreign = call(
        &module,
        "browser.agentTabs.takeControl",
        take("T1", &json!({ "chat": other })),
    )
    .await;
    assert!(
        foreign
            .expect_err("not that chat's")
            .to_string()
            .contains("not found")
    );

    call(&module, "browser.agentTabs.takeControl", take("T1", &owner)).await?;
    assert_eq!(held(&module, owner.clone()).await?, [true, false]);
    let (told, _) = presence.next::<Value>().await.expect("held")?;
    assert_eq!(told, json!({ "kind": "held", "targetId": "T1" }));
    // The agent's page moving on keeps the lock.
    report_open(&module, grant.token(), process, "T1", "https://a.example/2").await?;
    assert_eq!(held(&module, owner.clone()).await?, [true, false]);
    // Now input is the user's: it gets as far as the browser (none in this test).
    let message = call(&module, "browser.agentTabs.input", input("T1"))
        .await
        .expect_err("no browser")
        .to_string();
    assert!(message.contains("no Chromium-based browser"), "{message}");

    call(&module, "browser.agentTabs.handBack", take("T1", &owner)).await?;
    assert_eq!(held(&module, owner.clone()).await?, [false, false]);
    let (told, _) = presence.next::<Value>().await.expect("handed back")?;
    assert_eq!(
        told,
        json!({ "kind": "handedBack", "targetId": "T1", "url": "https://a.example/2" })
    );
    // Handing back what is not held tells the process nothing.
    call(&module, "browser.agentTabs.handBack", take("T1", &owner)).await?;

    // Archiving the thread hands back what the user still holds.
    call(&module, "browser.agentTabs.takeControl", take("T2", &owner)).await?;
    let (told, _) = presence.next::<Value>().await.expect("held")?;
    assert_eq!(told["targetId"], "T2");
    service
        .hand_back_agent_tabs(ot_api::BrowserAgentOwner::Chat(chat))
        .await;
    let (told, _) = presence.next::<Value>().await.expect("handed back")?;
    assert_eq!(told["kind"], "handedBack");
    assert_eq!(told["targetId"], "T2");
    assert_eq!(held(&module, owner.clone()).await?, [false, false]);

    // The agent closing a held tab takes its lock with it.
    call(&module, "browser.agentTabs.takeControl", take("T2", &owner)).await?;
    call(
        &module,
        "browser.agentTabs.report",
        json!({
            "grant": grant.token(),
            "process": process,
            "report": { "kind": "closed", "targetId": "T2" },
        }),
    )
    .await?;
    assert_eq!(held(&module, owner).await?, [false]);
    let gone = call(
        &module,
        "browser.agentTabs.handBack",
        take("T2", &json!({ "chat": chat })),
    )
    .await;
    assert!(gone.is_err());
    Ok(())
}

#[test]
fn a_reported_address_s_host_is_what_the_sites_match() {
    assert_eq!(host_of("https://WWW.Claude.ai/x?y#z"), "www.claude.ai");
    assert_eq!(host_of("https://user:pw@evil.test:8443/"), "evil.test");
    assert_eq!(host_of("http://claude.ai@evil.test/"), "evil.test");
    assert_eq!(host_of("http://[::1]:3000/"), "[::1]");
}
