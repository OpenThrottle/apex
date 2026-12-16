//! The user's tabs against a fake DevTools websocket server: no real browser.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request the fake received.
#[derive(Clone, Debug)]
struct Call {
    session: Option<String>,
    method: String,
    params: Value,
}

type Log = Arc<Mutex<Vec<Call>>>;

/// How many frames the fake draws per `Page.startScreencast`, each after the last one's ack.
const FRAMES_PER_CAST: usize = 3;

/// A tab of the fake: its history and screencast.
#[derive(Default)]
struct Page {
    history: Vec<String>,
    index: usize,
    width: f64,
    height: f64,
    frames_left: usize,
    drawn: u64,
}

fn title_for(url: &str) -> String {
    if url.contains("challenge") {
        "Just a moment...".to_owned()
    } else {
        format!("Page {url}")
    }
}

fn event(method: &str, session: Option<&str>, params: Value) -> Value {
    let mut event = json!({ "method": method, "params": params });
    if let (Some(session), Some(map)) = (session, event.as_object_mut()) {
        map.insert("sessionId".to_owned(), json!(session));
    }
    event
}

/// The events of a page load of `url` in target `target`.
fn loaded(target: &str, session: &str, url: &str) -> Vec<Value> {
    vec![
        event(
            "Page.frameStartedLoading",
            Some(session),
            json!({ "frameId": target }),
        ),
        event(
            "Page.frameNavigated",
            Some(session),
            json!({ "frame": { "id": target, "url": url } }),
        ),
        event("Page.loadEventFired", Some(session), json!({})),
        event(
            "Target.targetInfoChanged",
            None,
            json!({ "targetInfo": { "targetId": target, "url": url, "title": title_for(url) } }),
        ),
        event(
            "Page.frameStoppedLoading",
            Some(session),
            json!({ "frameId": target }),
        ),
    ]
}

fn frame(session: &str, page: &mut Page) -> Value {
    page.drawn += 1;
    page.frames_left = page.frames_left.saturating_sub(1);
    event(
        "Page.screencastFrame",
        Some(session),
        json!({
            "data": format!("JPEG{}", page.drawn),
            "sessionId": page.drawn,
            "metadata": { "deviceWidth": page.width, "deviceHeight": page.height, "timestamp": 1.5 },
        }),
    )
}

/// Serve the DevTools methods the tab session uses: targets `T1`, `T2`... with session `S-T1`...
async fn serve() -> std::io::Result<(String, Log)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(connection(stream, Arc::clone(&seen)));
        }
    });
    Ok((format!("ws://127.0.0.1:{port}/devtools/browser/fake"), log))
}

async fn connection(stream: tokio::net::TcpStream, seen: Log) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let mut targets = 0;
    let mut pages: HashMap<String, Page> = HashMap::new();
    // Find's isolated worlds: the frame each context id was made in.
    let mut worlds: Vec<String> = Vec::new();
    while let Some(Ok(Message::Text(text))) = ws.next().await {
        let request: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
        let id = request["id"].clone();
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let params = request["params"].clone();
        let session = request["sessionId"].as_str().map(str::to_owned);
        seen.lock().expect("lock").push(Call {
            session: session.clone(),
            method: method.clone(),
            params: params.clone(),
        });
        let on = session.clone().unwrap_or_default();
        let target = on.strip_prefix("S-").unwrap_or_default().to_owned();
        let mut events = Vec::new();
        let result = match method.as_str() {
            "Target.setDiscoverTargets"
            | "Target.detachFromTarget"
            | "Page.enable"
            | "Page.reload"
            | "Page.stopLoading" => Some(json!({})),
            "Target.createTarget" => {
                targets += 1;
                Some(json!({ "targetId": format!("T{targets}") }))
            }
            "Target.attachToTarget" => {
                let target = params["targetId"].as_str().unwrap_or_default();
                pages.insert(
                    format!("S-{target}"),
                    Page {
                        history: vec!["about:blank".to_owned()],
                        width: 1280.0,
                        height: 800.0,
                        ..Page::default()
                    },
                );
                Some(json!({ "sessionId": format!("S-{target}") }))
            }
            "Target.closeTarget" => {
                let target = params["targetId"].as_str().unwrap_or_default();
                pages.remove(&format!("S-{target}"));
                events.push(event(
                    "Target.targetDestroyed",
                    None,
                    json!({ "targetId": target }),
                ));
                Some(json!({ "success": true }))
            }
            "Page.navigate" => pages.get_mut(&on).map(|page| {
                let url = params["url"].as_str().unwrap_or_default().to_owned();
                page.history.truncate(page.index + 1);
                page.history.push(url.clone());
                page.index = page.history.len() - 1;
                events.extend(loaded(&target, &on, &url));
                json!({ "frameId": target })
            }),
            "Page.navigateToHistoryEntry" => pages.get_mut(&on).map(|page| {
                let entry = params["entryId"].as_u64().unwrap_or_default();
                page.index = usize::try_from(entry).unwrap_or_default();
                let url = page.history.get(page.index).cloned().unwrap_or_default();
                events.extend(loaded(&target, &on, &url));
                json!({})
            }),
            "Page.getNavigationHistory" => pages.get(&on).map(|page| {
                let entries: Vec<Value> = page
                    .history
                    .iter()
                    .enumerate()
                    .map(|(n, url)| json!({ "id": n, "url": url, "title": title_for(url) }))
                    .collect();
                json!({ "currentIndex": page.index, "entries": entries })
            }),
            "Emulation.setDeviceMetricsOverride" => pages.get_mut(&on).map(|page| {
                page.width = params["width"].as_f64().unwrap_or_default();
                page.height = params["height"].as_f64().unwrap_or_default();
                json!({})
            }),
            "Page.startScreencast" => pages.get_mut(&on).map(|page| {
                page.frames_left = FRAMES_PER_CAST;
                events.push(frame(&on, page));
                json!({})
            }),
            "Page.screencastFrameAck" => pages.get_mut(&on).map(|page| {
                if page.frames_left > 0 {
                    events.push(frame(&on, page));
                }
                json!({})
            }),
            "Emulation.setEmulatedMedia" => pages.contains_key(&on).then(|| json!({})),
            // A test's stand-in for a page that opens a window: `T1` opens `P<n>` at `url`.
            "Test.popup" => {
                let popup = params["target"].as_str().unwrap_or_default();
                for url in params["urls"].as_array().into_iter().flatten() {
                    events.push(event(
                        "Target.targetInfoChanged",
                        None,
                        json!({ "targetInfo": {
                            "targetId": popup, "openerId": "T1", "type": "page", "url": url,
                        } }),
                    ));
                }
                Some(json!({}))
            }
            "Page.stopScreencast" => pages.get_mut(&on).map(|page| {
                page.frames_left = 0;
                json!({})
            }),
            // A page with a same-origin frame and a cross-origin one, which has no world here.
            "Page.getFrameTree" => pages.contains_key(&on).then(|| {
                json!({ "frameTree": {
                    "frame": { "id": target },
                    "childFrames": [
                        { "frame": { "id": format!("{target}-same"), "parentId": target } },
                        { "frame": { "id": format!("{target}-cross"), "parentId": target } },
                    ],
                } })
            }),
            "Page.createIsolatedWorld" => {
                let frame = params["frameId"].as_str().unwrap_or_default().to_owned();
                (pages.contains_key(&on) && !frame.ends_with("-cross")).then(|| {
                    worlds.push(frame);
                    json!({ "executionContextId": worlds.len() - 1 })
                })
            }
            "Runtime.evaluate" => {
                let frame = params["contextId"]
                    .as_u64()
                    .and_then(|id| worlds.get(usize::try_from(id).ok()?))
                    .cloned()
                    .unwrap_or_default();
                Some(json!({ "result": { "value": find_reply(&frame, &params) } }))
            }
            "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" | "Input.insertText" => {
                pages.contains_key(&on).then(|| json!({}))
            }
            _ => None,
        };
        let reply = match result {
            Some(result) => json!({ "id": id, "result": result }),
            None => json!({ "id": id, "error": { "code": -32601, "message": "no such method" } }),
        };
        if ws.send(Message::text(reply.to_string())).await.is_err() {
            return;
        }
        for event in events {
            if ws.send(Message::text(event.to_string())).await.is_err() {
                return;
            }
        }
    }
}

/// What find's script answers in `frame`: the page has `MATCHES_IN_PAGE` matches of any query,
/// its same-origin frame `MATCHES_IN_FRAME`; the expression ends `(query, current)`.
fn find_reply(frame: &str, params: &Value) -> Value {
    let expression = params["expression"].as_str().unwrap_or_default();
    let (query, current) = expression
        .rsplit_once(")(")
        .and_then(|(_, args)| args.strip_suffix(')')?.rsplit_once(", "))
        .unwrap_or_default();
    let current: i64 = current.parse().unwrap_or(-1);
    let count = if query == "\"\"" {
        0
    } else if frame.ends_with("-same") {
        MATCHES_IN_FRAME
    } else {
        MATCHES_IN_PAGE
    };
    let current = if (0..count).contains(&current) {
        current
    } else {
        -1
    };
    json!({ "count": count, "current": current })
}

const MATCHES_IN_PAGE: i64 = 2;
const MATCHES_IN_FRAME: i64 = 3;

async fn session() -> Result<(TabSession, Log), Box<dyn std::error::Error>> {
    let (url, log) = serve().await?;
    let tabs = TabSession::new(Arc::new(Cdp::connect(&url).await?)).await?;
    Ok((tabs, log))
}

fn calls(log: &Log, method: &str) -> Vec<Call> {
    log.lock()
        .expect("lock")
        .iter()
        .filter(|call| call.method == method)
        .cloned()
        .collect()
}

/// Wait until the fake has received `count` calls of `method`.
async fn until_called(log: &Log, method: &str, count: usize) -> Vec<Call> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let found = calls(log, method);
        if found.len() >= count {
            return found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{method} was called {} times, not {count}",
            found.len()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn until_state(
    state: &mut watch::Receiver<TabState>,
    what: impl FnMut(&TabState) -> bool,
) -> TabState {
    tokio::time::timeout(Duration::from_secs(5), state.wait_for(what))
        .await
        .expect("the tab's state in time")
        .expect("the tab's state")
        .clone()
}

/// Nothing but the tab domains was spoken: no cookies or storage, and a script only in find's
/// own isolated worlds.
fn reads_nothing_private(log: &Log) {
    for call in log.lock().expect("lock").iter() {
        let allowed = ["Target.", "Page.", "Emulation.", "Input."]
            .iter()
            .any(|domain| call.method.starts_with(domain))
            || (call.method == "Runtime.evaluate" && call.params.get("contextId").is_some());
        assert!(allowed, "{} is outside the tab domains", call.method);
        assert!(!call.method.contains("Cookie"), "{}", call.method);
    }
}

const PHONE: Viewport = Viewport {
    width: 400.0,
    height: 300.0,
    scale: 3.0,
    mobile: false,
    dark: None,
};
const DESKTOP: Viewport = Viewport {
    width: 800.0,
    height: 600.0,
    scale: 2.0,
    mobile: false,
    dark: None,
};

#[tokio::test]
async fn opens_a_tab_and_follows_its_page_through_history() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    assert_eq!(id, "T1");
    let created = calls(&log, "Target.createTarget");
    assert_eq!(created[0].params["newWindow"], true);
    let attached = calls(&log, "Target.attachToTarget");
    assert_eq!(attached[0].params["flatten"], true);
    let mut state = tabs.state(&id)?;
    let first = until_state(&mut state, |s| {
        !s.loading && s.title == "Page https://a.test/"
    })
    .await;
    assert_eq!(first.url, "https://a.test/");
    // about:blank came first, as in a real new tab.
    assert!(first.can_go_back);
    assert!(!first.can_go_forward);
    assert!(!first.bot_check);

    tabs.navigate(&id, "https://b.test/").await?;
    until_state(&mut state, |s| s.url == "https://b.test/" && !s.loading).await;
    tabs.back(&id).await?;
    let back = until_state(&mut state, |s| {
        s.url == "https://a.test/" && s.can_go_forward
    })
    .await;
    assert_eq!(back.title, "Page https://a.test/");
    tabs.forward(&id).await?;
    until_state(&mut state, |s| {
        s.url == "https://b.test/" && !s.can_go_forward
    })
    .await;
    let entries: Vec<_> = calls(&log, "Page.navigateToHistoryEntry")
        .iter()
        .map(|call| call.params["entryId"].clone())
        .collect();
    assert_eq!(entries, [json!(1), json!(2)]);

    tabs.reload(&id).await?;
    tabs.stop(&id).await?;
    assert_eq!(calls(&log, "Page.reload").len(), 1);
    assert_eq!(calls(&log, "Page.stopLoading").len(), 1);
    assert_eq!(tabs.tab_ids(), ["T1"]);
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn a_bot_check_page_is_flagged() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://shop.test/").await?;
    let mut state = tabs.state(&id)?;
    until_state(&mut state, |s| s.title == "Page https://shop.test/").await;
    tabs.navigate(&id, "https://shop.test/challenge").await?;
    let checked = until_state(&mut state, |s| s.bot_check).await;
    assert_eq!(checked.title, "Just a moment...");
    tabs.back(&id).await?;
    until_state(&mut state, |s| {
        !s.bot_check && s.url == "https://shop.test/"
    })
    .await;
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn only_http_and_https_open() -> TestResult {
    let (tabs, log) = session().await?;
    for url in [
        "file:///etc/passwd",
        "chrome://settings",
        "javascript:alert(1)",
        "https://",
    ] {
        assert!(
            matches!(tabs.open(url).await, Err(TabError::Url(_))),
            "{url}"
        );
    }
    assert!(calls(&log, "Target.createTarget").is_empty());
    let id = tabs.open("http://localhost:3000").await?;
    assert!(matches!(
        tabs.navigate(&id, "file:///tmp").await,
        Err(TabError::Url(_))
    ));
    Ok(())
}

#[tokio::test]
async fn frames_flow_only_while_someone_is_watching() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let mut state = tabs.state(&id)?;
    until_state(&mut state, |s| !s.loading && !s.title.is_empty()).await;
    assert!(calls(&log, "Page.startScreencast").is_empty());

    let mut desktop = tabs.subscribe(&id, DESKTOP)?;
    let started = until_called(&log, "Page.startScreencast", 1).await;
    assert_eq!(started[0].session.as_deref(), Some("S-T1"));
    assert_eq!(started[0].params["format"], "jpeg");
    assert_eq!(started[0].params["maxWidth"], 1600);
    assert_eq!(started[0].params["maxHeight"], 1200);
    let layout = calls(&log, "Emulation.setDeviceMetricsOverride");
    assert_eq!(layout[0].params["width"], 800.0);
    assert_eq!(layout[0].params["deviceScaleFactor"], 2.0);
    let first = desktop.frame().await.expect("a frame");
    assert_eq!(&*first.data, "JPEG1");
    assert_eq!((first.page_width, first.page_height), (800.0, 600.0));
    // Each frame is acknowledged, which is what brings the next.
    let acks = until_called(&log, "Page.screencastFrameAck", FRAMES_PER_CAST).await;
    assert_eq!(acks[0].params["sessionId"], 1);

    // A second viewer joins: the stream is restarted at the larger of the two, the page laid out
    // to the newest.
    let mut phone = tabs.subscribe(&id, PHONE)?;
    let started = until_called(&log, "Page.startScreencast", 2).await;
    assert_eq!(calls(&log, "Page.stopScreencast").len(), 1);
    assert_eq!(started[1].params["maxWidth"], 1600);
    assert_eq!(started[1].params["maxHeight"], 1200);
    assert!(phone.frame().await.is_some());

    // One leaving keeps the stream going for the other.
    drop(phone);
    let started = until_called(&log, "Page.startScreencast", 3).await;
    assert_eq!(started[2].params["maxWidth"], 1600);
    assert_eq!(calls(&log, "Page.stopScreencast").len(), 2);
    assert!(desktop.frame().await.is_some());

    // The last one leaving stops it, and nothing starts it again.
    drop(desktop);
    until_called(&log, "Page.stopScreencast", 3).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let screencasts: Vec<String> = log
        .lock()
        .expect("lock")
        .iter()
        .filter(|call| call.method.ends_with("Screencast"))
        .map(|call| call.method.clone())
        .collect();
    assert_eq!(
        screencasts.last().map(String::as_str),
        Some("Page.stopScreencast")
    );
    assert_eq!(calls(&log, "Page.startScreencast").len(), 3);
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn an_agent_s_tab_is_watched_without_being_changed_or_closed() -> TestResult {
    let (tabs, log) = session().await?;
    // `A1` is a page someone else opened: the fake attaches to any target.
    tabs.watch("A1").await?;
    tabs.watch("A1").await?;
    assert_eq!(calls(&log, "Target.attachToTarget").len(), 1);
    let mut viewer = tabs.subscribe(
        "A1",
        Viewport {
            dark: Some(true),
            mobile: true,
            ..DESKTOP
        },
    )?;
    let started = until_called(&log, "Page.startScreencast", 1).await;
    assert_eq!(started[0].session.as_deref(), Some("S-A1"));
    assert_eq!(started[0].params["maxWidth"], 1600);
    assert!(viewer.frame().await.is_some());
    // The page keeps the agent's layout and colour scheme.
    assert!(calls(&log, "Emulation.setDeviceMetricsOverride").is_empty());
    assert!(calls(&log, "Emulation.setEmulatedMedia").is_empty());

    // Not released while someone watches; once the last viewer is gone, detached, not closed.
    tabs.release("A1").await;
    assert!(calls(&log, "Target.detachFromTarget").is_empty());
    drop(viewer);
    tabs.release("A1").await;
    let detached = calls(&log, "Target.detachFromTarget");
    assert_eq!(detached[0].params["sessionId"], "S-A1");
    assert!(calls(&log, "Target.closeTarget").is_empty());
    assert!(tabs.tab_ids().is_empty());
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn a_resized_viewer_relays_out_the_page() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let mut viewer = tabs.subscribe(&id, DESKTOP)?;
    until_called(&log, "Page.startScreencast", 1).await;
    viewer.resize(Viewport {
        width: 500.0,
        height: 400.0,
        scale: 2.0,
        mobile: false,
        dark: None,
    });
    let started = until_called(&log, "Page.startScreencast", 2).await;
    assert_eq!(started[1].params["maxWidth"], 1000);
    let layout = calls(&log, "Emulation.setDeviceMetricsOverride");
    assert_eq!(
        layout.last().map(|call| call.params["width"].clone()),
        Some(json!(500.0))
    );
    assert_eq!(
        layout.last().map(|call| call.params["mobile"].clone()),
        Some(json!(false))
    );

    // A phone preset: laid out as a phone, at its own scale.
    viewer.resize(Viewport {
        width: 375.0,
        height: 667.0,
        scale: 3.0,
        mobile: true,
        dark: None,
    });
    until_called(&log, "Page.startScreencast", 3).await;
    let layout = calls(&log, "Emulation.setDeviceMetricsOverride");
    let last = layout
        .last()
        .map(|call| call.params.clone())
        .unwrap_or_default();
    assert_eq!(last["width"], 375.0);
    assert_eq!(last["deviceScaleFactor"], 3.0);
    assert_eq!(last["mobile"], true);
    Ok(())
}

#[tokio::test]
async fn a_viewer_s_colour_scheme_is_emulated_once_and_cleared() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let mut viewer = tabs.subscribe(
        &id,
        Viewport {
            dark: Some(true),
            ..DESKTOP
        },
    )?;
    let media = until_called(&log, "Emulation.setEmulatedMedia", 1).await;
    assert_eq!(media[0].session.as_deref(), Some("S-T1"));
    assert_eq!(
        media[0].params["features"],
        json!([{ "name": "prefers-color-scheme", "value": "dark" }])
    );
    // A resize to the same scheme does not set it again.
    viewer.resize(Viewport {
        width: 640.0,
        dark: Some(true),
        ..DESKTOP
    });
    until_called(&log, "Page.startScreencast", 2).await;
    assert_eq!(calls(&log, "Emulation.setEmulatedMedia").len(), 1);
    // Back to the browser's own: the emulation is cleared.
    viewer.resize(DESKTOP);
    let media = until_called(&log, "Emulation.setEmulatedMedia", 2).await;
    assert_eq!(media[1].params["features"][0]["value"], "");
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn a_page_s_new_window_is_closed_and_its_address_kept() -> TestResult {
    let (url, log) = serve().await?;
    let cdp = Arc::new(Cdp::connect(&url).await?);
    let tabs = TabSession::new(Arc::clone(&cdp)).await?;
    let id = tabs.open("https://a.test/").await?;
    let mut state = tabs.state(&id)?;
    until_state(&mut state, |s| !s.loading && !s.title.is_empty()).await;
    // A blank window first, then its address, reported twice: caught once, at its address.
    cdp.send(
        None,
        "Test.popup",
        json!({ "target": "P1", "urls": ["about:blank", "https://b.test/x", "https://b.test/x"] }),
    )
    .await?;
    let caught = until_state(&mut state, |s| s.popup_count == 1).await;
    assert_eq!(caught.popups, ["https://b.test/x"]);
    let closed = until_called(&log, "Target.closeTarget", 1).await;
    assert_eq!(closed[0].params["targetId"], "P1");
    // Another tab's window is not this tab's.
    cdp.send(
        None,
        "Test.popup",
        json!({ "target": "T1", "urls": ["https://c.test/"] }),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(tabs.state(&id)?.borrow().popup_count, 1);
    Ok(())
}

#[test]
fn points_map_from_the_viewer_to_the_page() {
    // A phone showing an 800 × 600 page in 400 × 300 points: twice as far on the page.
    assert_eq!(
        to_page(PHONE, Some((800.0, 600.0)), 100.0, 50.0),
        (200.0, 100.0)
    );
    // The device scale is the viewer's pixels, not its points: it does not move the point.
    let retina = Viewport {
        scale: 1.0,
        ..PHONE
    };
    assert_eq!(
        to_page(retina, Some((800.0, 600.0)), 100.0, 50.0),
        (200.0, 100.0)
    );
    // No frame yet: the page is laid out to the viewer.
    assert_eq!(to_page(PHONE, None, 10.0, 20.0), (10.0, 20.0));
    // A page with no size is never divided by.
    assert_eq!(to_page(PHONE, Some((0.0, 0.0)), 10.0, 20.0), (10.0, 20.0));
    // The frame size follows the device scale.
    assert_eq!(PHONE.pixels(), (1200, 900));
}

#[tokio::test]
async fn input_is_forwarded_in_page_coordinates() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    // The desktop lays the page out at 800 × 600; the phone shows it at half that.
    let mut desktop = tabs.subscribe(&id, DESKTOP)?;
    desktop.frame().await.expect("a frame");

    let press = Mouse {
        kind: MouseKind::Press,
        x: 100.0,
        y: 50.0,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: modifiers::SHIFT,
    };
    tabs.mouse(&id, PHONE, press).await?;
    tabs.mouse(
        &id,
        DESKTOP,
        Mouse {
            kind: MouseKind::Move,
            ..press
        },
    )
    .await?;
    let mice = calls(&log, "Input.dispatchMouseEvent");
    assert_eq!(mice[0].session.as_deref(), Some("S-T1"));
    assert_eq!(mice[0].params["type"], "mousePressed");
    assert_eq!(
        (mice[0].params["x"].clone(), mice[0].params["y"].clone()),
        (json!(200.0), json!(100.0))
    );
    assert_eq!(mice[0].params["button"], "left");
    assert_eq!(mice[0].params["clickCount"], 1);
    assert_eq!(mice[0].params["modifiers"], 8);
    assert_eq!(mice[1].params["type"], "mouseMoved");
    assert_eq!(
        (mice[1].params["x"].clone(), mice[1].params["y"].clone()),
        (json!(100.0), json!(50.0))
    );
    assert!(mice[1].params.get("clickCount").is_none());

    tabs.wheel(
        &id,
        PHONE,
        Wheel {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 120.0,
            modifiers: 0,
        },
    )
    .await?;
    let wheel = calls(&log, "Input.dispatchMouseEvent");
    assert_eq!(wheel[2].params["type"], "mouseWheel");
    assert_eq!(wheel[2].params["deltaY"], 240.0);
    assert_eq!(wheel[2].params["x"], 20.0);

    let enter = Key {
        kind: KeyKind::Down,
        key: "Enter".to_owned(),
        code: "Enter".to_owned(),
        text: Some("\r".to_owned()),
        key_code: Some(13),
        modifiers: 0,
    };
    tabs.key(&id, &enter).await?;
    tabs.key(
        &id,
        &Key {
            kind: KeyKind::Up,
            text: None,
            ..enter.clone()
        },
    )
    .await?;
    tabs.text(&id, "héllo").await?;
    let keys = calls(&log, "Input.dispatchKeyEvent");
    assert_eq!(keys[0].params["type"], "keyDown");
    assert_eq!(keys[0].params["text"], "\r");
    assert_eq!(keys[0].params["windowsVirtualKeyCode"], 13);
    assert_eq!(keys[1].params["type"], "keyUp");
    assert!(keys[1].params.get("text").is_none());
    assert_eq!(calls(&log, "Input.insertText")[0].params["text"], "héllo");
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn closing_a_tab_ends_its_streams() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let other = tabs.open("https://b.test/").await?;
    let mut viewer = tabs.subscribe(&id, DESKTOP)?;
    viewer.frame().await.expect("a frame");
    let mut state = tabs.state(&id)?;

    tabs.close(&id).await;
    let closed = calls(&log, "Target.closeTarget");
    assert_eq!(closed[0].params["targetId"], "T1");
    // The frames left in the backlog drain, then the stream ends.
    let drained = tokio::time::timeout(Duration::from_secs(5), async {
        while viewer.frame().await.is_some() {}
    })
    .await;
    assert!(drained.is_ok(), "the viewer's stream did not end");
    assert!(until_state(&mut state, |s| s.closed).await.closed);
    assert!(matches!(
        tabs.navigate(&id, "https://c.test/").await,
        Err(TabError::NoTab(_))
    ));
    assert!(matches!(
        tabs.subscribe(&id, DESKTOP),
        Err(TabError::NoTab(_))
    ));
    assert_eq!(tabs.tab_ids(), [other]);
    // Closing twice is fine.
    tabs.close(&id).await;
    assert_eq!(calls(&log, "Target.closeTarget").len(), 1);
    reads_nothing_private(&log);
    Ok(())
}

#[tokio::test]
async fn a_tab_closed_in_the_browser_is_gone() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let mut state = tabs.state(&id)?;
    // Another client (an agent) closes it in the browser.
    tabs.cdp
        .send(None, "Target.closeTarget", json!({ "targetId": id }))
        .await?;
    until_state(&mut state, |s| s.closed).await;
    assert!(tabs.tab_ids().is_empty());
    reads_nothing_private(&log);
    Ok(())
}

#[test]
fn bot_checks_are_recognised() {
    assert!(is_bot_check("https://a.test/", "Just a moment..."));
    assert!(is_bot_check(
        "https://a.test/",
        "  Attention Required! | Cloudflare"
    ));
    assert!(is_bot_check("https://a.test/?__cf_chl_rt_tk=abc", "Shop"));
    assert!(is_bot_check(
        "https://a.test/cdn-cgi/challenge-platform/h/b",
        ""
    ));
    assert!(is_bot_check(
        "https://www.google.com/sorry/index?continue=x",
        ""
    ));
    assert!(!is_bot_check(
        "https://a.test/moment",
        "A moment in history"
    ));
    assert!(!is_bot_check("https://a.test/", "Example"));
}

#[tokio::test]
async fn find_counts_matches_through_same_origin_frames_and_marks_one() -> TestResult {
    let (tabs, log) = session().await?;
    let id = tabs.open("https://a.test/").await?;
    let mut state = tabs.state(&id)?;
    until_state(&mut state, |s| {
        !s.loading && s.title == "Page https://a.test/"
    })
    .await;

    // The page's 2 and its same-origin frame's 3; the cross-origin frame is left out.
    let found = tabs.find(&id, "needle", 0).await?;
    assert_eq!(
        found,
        Found {
            count: 5,
            current: Some(0)
        }
    );
    let worlds = calls(&log, "Page.createIsolatedWorld");
    let frames: Vec<_> = worlds.iter().map(|c| c.params["frameId"].clone()).collect();
    assert_eq!(frames, [json!("T1"), json!("T1-same"), json!("T1-cross")]);
    assert!(worlds.iter().all(|c| c.params["worldName"] == "ot-find"));
    let evaluated = calls(&log, "Runtime.evaluate");
    assert_eq!(evaluated.len(), 2, "a frame with no world is not evaluated");
    let expression = evaluated[0].params["expression"]
        .as_str()
        .unwrap_or_default();
    assert!(expression.ends_with(r#"("needle", 0)"#), "{expression}");

    // The fourth match is the frame's second: the page passes it on as the frame's index 1.
    assert_eq!(tabs.find(&id, "needle", 3).await?.current, Some(3));
    let last = calls(&log, "Runtime.evaluate");
    let frame_call = last.last().map(|c| c.params["expression"].clone());
    assert!(
        frame_call
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|e| e.ends_with(r#"("needle", 1)"#)),
        "{frame_call:?}"
    );
    // Past the end, as when the page lost matches: the first again.
    assert_eq!(
        tabs.find(&id, "needle", 9).await?,
        Found {
            count: 5,
            current: Some(0)
        }
    );
    // An empty query clears every frame and finds nothing.
    assert_eq!(tabs.find(&id, "", 0).await?, Found::default());
    let cleared = calls(&log, "Runtime.evaluate");
    assert!(cleared.iter().rev().take(2).all(|c| {
        c.params["expression"]
            .as_str()
            .is_some_and(|e| e.ends_with(r#"("", 0)"#))
    }));
    // A query is passed as a JSON string, whatever it holds.
    tabs.find(&id, "it's \"quoted\"", 0).await?;
    let quoted = calls(&log, "Runtime.evaluate");
    // The page's call: the frame after it is passed index -2, before its first match.
    let expression = quoted
        .iter()
        .rev()
        .nth(1)
        .and_then(|c| c.params["expression"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        expression.ends_with(r#"("it's \"quoted\"", 0)"#),
        "{expression}"
    );
    assert!(matches!(
        tabs.find("T9", "needle", 0).await,
        Err(TabError::NoTab(_))
    ));
    reads_nothing_private(&log);
    Ok(())
}
