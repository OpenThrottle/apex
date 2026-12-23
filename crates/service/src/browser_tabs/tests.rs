//! `browser.tabs.*` without a browser: what is kept of a thread's tabs, who may call the methods,
//! and archiving or deleting a thread closing them. Streaming against a browser is covered by
//! `ot_browser::tabs`' fake-CDP tests.

use std::path::Path;
use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{BrowserTabId, ChatAccess, ChatId, DeviceId, NewChat};
use ot_browser::{Browser, BrowserHost, Child, Finder, LaunchArgs, Launcher};
use serde_json::{Value, json};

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

async fn chat(service: &Service) -> anyhow::Result<ChatId> {
    Ok(service
        .store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id)
}

fn urls(tabs: &Value) -> Vec<String> {
    tabs["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tab| tab["url"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn selected(tabs: &Value) -> Option<String> {
    tabs["tabs"]
        .as_array()?
        .iter()
        .find(|tab| tab["selected"] == true)
        .and_then(|tab| tab["url"].as_str())
        .map(str::to_owned)
}

#[tokio::test]
async fn tabs_keep_their_order_and_selection_across_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let module = service.clone().into_rpc();

    let first = call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://a.example/" }),
    )
    .await?;
    assert_eq!(first["selected"], true);
    assert_eq!(first["title"], "");
    assert!(
        first.get("live").is_none(),
        "not open in a browser until streamed"
    );
    let second = call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "http://localhost:5173" }),
    )
    .await?;
    call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://c.example/" }),
    )
    .await?;

    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": chat })).await?;
    assert_eq!(
        urls(&tabs),
        [
            "https://a.example/",
            "http://localhost:5173",
            "https://c.example/"
        ]
    );
    assert_eq!(selected(&tabs).as_deref(), Some("https://c.example/"));

    let tabs = call(
        &module,
        "browser.tabs.move",
        json!({ "tabId": second["id"], "index": 0 }),
    )
    .await?;
    assert_eq!(
        urls(&tabs),
        [
            "http://localhost:5173",
            "https://a.example/",
            "https://c.example/"
        ]
    );
    let tabs = call(
        &module,
        "browser.tabs.select",
        json!({ "tabId": first["id"] }),
    )
    .await?;
    assert_eq!(selected(&tabs).as_deref(), Some("https://a.example/"));

    // Navigating a tab that is not open in a browser changes where it opens.
    call(
        &module,
        "browser.tabs.navigate",
        json!({ "tabId": first["id"], "url": "https://b.example/x" }),
    )
    .await?;
    drop(module);
    drop(service);

    let service = open(dir.path()).await?;
    let module = service.into_rpc();
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": chat })).await?;
    assert_eq!(
        urls(&tabs),
        [
            "http://localhost:5173",
            "https://b.example/x",
            "https://c.example/"
        ]
    );
    assert_eq!(selected(&tabs).as_deref(), Some("https://b.example/x"));

    // Closing the selected tab selects the next one; closing the last selects the one before.
    let tabs = call(
        &module,
        "browser.tabs.close",
        json!({ "tabId": first["id"] }),
    )
    .await?;
    assert_eq!(urls(&tabs), ["http://localhost:5173", "https://c.example/"]);
    assert_eq!(selected(&tabs).as_deref(), Some("https://c.example/"));
    let last = tabs["tabs"][1]["id"].clone();
    let tabs = call(&module, "browser.tabs.close", json!({ "tabId": last })).await?;
    assert_eq!(selected(&tabs).as_deref(), Some("http://localhost:5173"));
    Ok(())
}

#[tokio::test]
async fn only_http_and_https_open_and_unknown_tabs_and_chats_are_not_found() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let module = service.into_rpc();
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://",
        "about:blank",
    ] {
        let refused = call(
            &module,
            "browser.tabs.open",
            json!({ "chatId": chat, "url": url }),
        )
        .await;
        assert!(refused.is_err(), "{url}");
    }
    let missing = call(
        &module,
        "browser.tabs.list",
        json!({ "chatId": ChatId::new_v7() }),
    )
    .await;
    assert!(
        missing
            .expect_err("no chat")
            .to_string()
            .contains("not found")
    );
    let missing = call(
        &module,
        "browser.tabs.close",
        json!({ "tabId": BrowserTabId::new_v7() }),
    )
    .await;
    assert!(
        missing
            .expect_err("no tab")
            .to_string()
            .contains("not found")
    );
    Ok(())
}

#[tokio::test]
async fn archiving_or_deleting_a_thread_closes_its_tabs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let archived = chat(&service).await?;
    let deleted = chat(&service).await?;
    let kept = chat(&service).await?;
    let module = service.into_rpc();
    for chat in [archived, deleted, kept] {
        call(
            &module,
            "browser.tabs.open",
            json!({ "chatId": chat, "url": "https://a.example/" }),
        )
        .await?;
    }

    call(&module, "chat.archive", json!({ "id": archived })).await?;
    call(&module, "chat.delete", json!({ "id": deleted })).await?;

    for chat in [archived, deleted] {
        let tabs = call(&module, "browser.tabs.list", json!({ "chatId": chat })).await?;
        assert!(urls(&tabs).is_empty(), "{chat}");
        let refused = call(
            &module,
            "browser.tabs.open",
            json!({ "chatId": chat, "url": "https://b.example/" }),
        )
        .await;
        assert!(
            refused.is_err(),
            "no tab opens on an archived or deleted thread"
        );
    }
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": kept })).await?;
    assert_eq!(urls(&tabs), ["https://a.example/"]);

    // Unarchiving does not bring them back: they were closed.
    call(&module, "chat.unarchive", json!({ "id": archived })).await?;
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": archived })).await?;
    assert!(urls(&tabs).is_empty());
    Ok(())
}

#[tokio::test]
async fn a_browser_page_keeps_tabs_of_its_own_until_it_is_removed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let module = service.clone().into_rpc();
    let unknown = ChatId::new_v7();
    let refused = call(&module, "browser.tabs.list", json!({ "chatId": unknown })).await;
    assert!(refused.is_err(), "an id that names nothing has no tabs");

    let page: ChatId =
        serde_json::from_value(call(&module, "browser.pages.create", json!({})).await?)?;
    for url in ["https://a.example/", "https://b.example/"] {
        call(
            &module,
            "browser.tabs.open",
            json!({ "chatId": page, "url": url }),
        )
        .await?;
    }
    call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://c.example/" }),
    )
    .await?;
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": page })).await?;
    assert_eq!(urls(&tabs), ["https://a.example/", "https://b.example/"]);
    assert_eq!(selected(&tabs).as_deref(), Some("https://b.example/"));

    // Kept across a restart, as a thread's are.
    drop(module);
    drop(service);
    let service = open(dir.path()).await?;
    let module = service.into_rpc();
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": page })).await?;
    assert_eq!(urls(&tabs), ["https://a.example/", "https://b.example/"]);

    let removed = call(&module, "browser.pages.remove", json!({ "pageId": page })).await?;
    assert_eq!(removed, json!(true));
    let refused = call(&module, "browser.tabs.list", json!({ "chatId": page })).await;
    assert!(refused.is_err(), "a removed page is gone with its tabs");
    let again = call(&module, "browser.pages.remove", json!({ "pageId": page })).await?;
    assert_eq!(again, json!(false), "removing it again is not an error");
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": chat })).await?;
    assert_eq!(urls(&tabs), ["https://c.example/"], "a thread's tabs stay");
    Ok(())
}

#[tokio::test]
async fn a_paired_phone_may_use_the_tabs_but_not_open_the_sign_in_window() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let phone = service.as_caller(Caller::Device(DeviceId::new_v7()));
    let methods =
        service.methods_for_device(DeviceId::new_v7(), ot_api::domain::DeviceScopes::FULL);
    for method in [
        "browser.tabs.open",
        "browser.tabs.list",
        "browser.tabs.input",
        "browser.tabs.stream",
    ] {
        assert!(
            methods.method_names().any(|name| name == method),
            "{method}"
        );
    }
    let module = phone.into_rpc();

    let tab = call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://a.example/" }),
    )
    .await?;
    let tabs = call(&module, "browser.tabs.list", json!({ "chatId": chat })).await?;
    assert_eq!(urls(&tabs), ["https://a.example/"]);
    call(
        &module,
        "browser.tabs.select",
        json!({ "tabId": tab["id"] }),
    )
    .await?;

    let refused = call(&module, "browser.open", json!({})).await;
    let message = refused
        .expect_err("a phone may not open the sign-in window")
        .to_string();
    assert!(message.contains("only a local client"), "{message}");
    let refused = call(&module, "browser.clearProfile", json!({})).await;
    assert!(refused.is_err(), "nor clear the profile");
    Ok(())
}

#[tokio::test]
async fn agents_cannot_reach_a_threads_tabs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let agent = service.methods_for(Caller::LEGACY_AGENT)?;
    assert!(
        !agent
            .method_names()
            .any(|name| name.starts_with("browser.tabs."))
    );
    let anonymous = service.methods_for(Caller::Anonymous)?;
    assert!(
        !anonymous
            .method_names()
            .any(|name| name.starts_with("browser.tabs."))
    );
    Ok(())
}

#[tokio::test]
async fn streaming_says_why_when_no_browser_can_open_the_tab() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let module = service.into_rpc();
    let tab = call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://a.example/" }),
    )
    .await?;
    let viewport = json!({ "width": 800.0, "height": 600.0, "scale": 2.0 });

    let refused = module
        .subscribe_unbounded(
            "browser.tabs.stream",
            params(json!({ "tabId": tab["id"], "viewport": viewport }))?,
        )
        .await;
    let message = refused.expect_err("no browser").to_string();
    assert!(message.contains("no Chromium-based browser"), "{message}");

    let bad = module
        .subscribe_unbounded(
            "browser.tabs.stream",
            params(json!({ "tabId": tab["id"], "viewport": { "width": 0.0, "height": 600.0 } }))?,
        )
        .await;
    assert!(bad.is_err(), "an empty viewport is refused");

    // Input to a tab that is not open in the browser asks for it to be shown first.
    let input = call(
        &module,
        "browser.tabs.input",
        json!({ "tabId": tab["id"], "viewport": viewport, "input": { "kind": "text", "text": "hi" } }),
    )
    .await;
    assert!(
        input
            .expect_err("not open")
            .to_string()
            .contains("show it first")
    );
    Ok(())
}

#[tokio::test]
async fn subscribers_get_the_list_now_and_on_each_change() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let chat = chat(&service).await?;
    let other = self::chat(&service).await?;
    let module = service.into_rpc();
    let mut changes = module
        .subscribe_unbounded("browser.tabs.subscribe", params(json!({ "chatId": chat }))?)
        .await?;
    let (first, _) = changes.next::<Value>().await.expect("the list")?;
    assert!(urls(&first).is_empty());

    call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": other, "url": "https://other.example/" }),
    )
    .await?;
    call(
        &module,
        "browser.tabs.open",
        json!({ "chatId": chat, "url": "https://a.example/" }),
    )
    .await?;
    let (next, _) = changes.next::<Value>().await.expect("a change")?;
    assert_eq!(next["chatId"], json!(chat));
    assert_eq!(
        urls(&next),
        ["https://a.example/"],
        "another thread's change is not sent"
    );
    Ok(())
}
