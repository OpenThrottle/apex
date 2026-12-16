//! An import against a seeded Firefox store and a fake DevTools server: no real browser, and no
//! real user data.

use std::path::Path;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt as _, StreamExt as _};
use ot_browser::cdp::Cdp;
use ot_cookie_import::{Environment, Platform};
use serde_json::{Value, json};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions as _, Connection as _};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every request the fake received: its session, method and params.
type Log = Arc<Mutex<Vec<(Option<String>, String, Value)>>>;

/// A fake browser: one blank target `T1` with session `S-T1`, `Network.setCookies` refusing any
/// cookie named `bad` (and so any call carrying one), and every call logged.
async fn fake_browser() -> std::io::Result<(String, Log)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
                    let method = request["method"].as_str().unwrap_or_default().to_owned();
                    let params = request["params"].clone();
                    let session = request["sessionId"].as_str().map(str::to_owned);
                    seen.lock().expect("lock").push((
                        session.clone(),
                        method.clone(),
                        params.clone(),
                    ));
                    let result = match method.as_str() {
                        "Target.setDiscoverTargets" | "Target.closeTarget" => Some(json!({})),
                        "Target.createTarget" => Some(json!({ "targetId": "T1" })),
                        "Target.attachToTarget" => Some(json!({ "sessionId": "S-T1" })),
                        "Network.setCookies" if session.as_deref() == Some("S-T1") => {
                            let bad = params["cookies"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .any(|cookie| cookie["name"] == "bad");
                            (!bad).then(|| json!({}))
                        }
                        _ => None,
                    };
                    let reply = match result {
                        Some(result) => json!({ "id": request["id"], "result": result }),
                        None => json!({
                            "id": request["id"],
                            "error": { "code": -32000, "message": "Invalid cookie fields" },
                        }),
                    };
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Ok((format!("ws://127.0.0.1:{port}/devtools/browser/fake"), log))
}

/// A stored cookie: `name, value, host, path, expiry, isSecure, isHttpOnly, sameSite`.
type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i64,
    i64,
    i64,
    i64,
);

/// A Linux home with one Firefox profile whose store holds `rows`.
async fn firefox_home(home: &Path, rows: &[Row]) -> TestResult {
    let root = home.join(".mozilla/firefox");
    std::fs::create_dir_all(root.join("abc.default"))?;
    std::fs::write(
        root.join("profiles.ini"),
        "[Profile0]\nName=default\nIsRelative=1\nPath=abc.default\n",
    )?;
    let mut conn = SqliteConnectOptions::new()
        .filename(root.join("abc.default/cookies.sqlite"))
        .create_if_missing(true)
        .connect()
        .await?;
    sqlx::raw_sql(
        "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '',
            name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER, lastAccessed INTEGER,
            creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0,
            sameSite INTEGER DEFAULT 0, rawSameSite INTEGER DEFAULT 0, schemeMap INTEGER DEFAULT 0)",
    )
    .execute(&mut conn)
    .await?;
    for row in rows {
        sqlx::query(
            "INSERT INTO moz_cookies (name, value, host, path, expiry, isSecure, isHttpOnly, sameSite)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.0)
        .bind(row.1)
        .bind(row.2)
        .bind(row.3)
        .bind(row.4)
        .bind(row.5)
        .bind(row.6)
        .bind(row.7)
        .execute(&mut conn)
        .await?;
    }
    conn.close().await?;
    Ok(())
}

fn importer(home: &TempDir, scratch: &TempDir) -> Importer {
    Importer::new(
        Environment {
            platform: Platform::Linux,
            home: Some(home.path().to_path_buf()),
            app_data: None,
            local_app_data: None,
        },
        Vec::new(),
    )
    .with_scratch(scratch.path().to_path_buf())
}

/// The cookies the fake was sent with `Network.setCookies`, by name, from every call.
fn set_cookies(log: &Log) -> Vec<Value> {
    log.lock()
        .expect("lock")
        .iter()
        .filter(|(_, method, _)| method == "Network.setCookies")
        .flat_map(|(_, _, params)| params["cookies"].as_array().cloned().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn only_the_ticked_hosts_and_their_subdomains_reach_set_cookies() -> TestResult {
    let (home, scratch) = (TempDir::new()?, TempDir::new()?);
    // 1893456000 is 2030-01-01; 1000000000 is 2001, long expired.
    firefox_home(
        home.path(),
        &[
            ("sid", "one", ".ticked.test", "/", 1_893_456_000, 1, 1, 0),
            ("pref", "two", "www.ticked.test", "/app", 0, 0, 0, 1),
            ("old", "three", "ticked.test", "/", 1_000_000_000, 1, 0, 2),
            ("other", "four", "other.test", "/", 1_893_456_000, 1, 1, 1),
            (
                "lookalike",
                "five",
                "notticked.test",
                "/",
                1_893_456_000,
                1,
                1,
                1,
            ),
            (
                "mail",
                "six",
                "mail.picked.example",
                "/",
                1_893_456_000,
                1,
                0,
                2,
            ),
        ],
    )
    .await?;
    let importer = importer(&home, &scratch);
    let source = importer.sources().into_iter().next().ok_or("no source")?;
    let (url, log) = fake_browser().await?;
    let tabs = TabSession::new(Arc::new(Cdp::connect(&url).await?)).await?;

    let imported = copy_sign_ins(
        &importer,
        &source,
        &["ticked.test".to_owned(), "picked.example".to_owned()],
        &tabs,
    )
    .await
    .map_err(|err| err.message().to_owned())?;

    assert_eq!(
        imported,
        BrowserImported {
            copied: 3,
            skipped: 1
        },
        "the expired cookie is skipped"
    );
    let sent = set_cookies(&log);
    let mut names: Vec<&str> = sent
        .iter()
        .filter_map(|cookie| cookie["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["mail", "pref", "sid"],
        "other.test and notticked.test were not ticked, and none of their cookies was sent"
    );
    let by_name = |name: &str| {
        sent.iter()
            .find(|cookie| cookie["name"] == name)
            .cloned()
            .unwrap_or_default()
    };
    // A domain cookie keeps its domain; a host-only one is set by its URL, so it stays host-only.
    assert_eq!(
        by_name("sid"),
        json!({ "name": "sid", "value": "one", "domain": ".ticked.test", "path": "/",
                "secure": true, "httpOnly": true, "sameSite": "None", "expires": 1_893_456_000.0 })
    );
    assert_eq!(
        by_name("pref"),
        json!({ "name": "pref", "value": "two", "url": "http://www.ticked.test/", "path": "/app",
                "secure": false, "httpOnly": false, "sameSite": "Lax" }),
        "a session cookie has no expiry"
    );
    // Set on a blank tab of its own, which is closed again.
    let calls: Vec<String> = log
        .lock()
        .expect("lock")
        .iter()
        .map(|(_, method, _)| method.clone())
        .collect();
    assert_eq!(
        calls,
        [
            "Target.setDiscoverTargets",
            "Target.createTarget",
            "Target.attachToTarget",
            "Network.setCookies",
            "Target.closeTarget",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_cookie_is_counted_and_the_rest_are_set_one_by_one() -> TestResult {
    let (home, scratch) = (TempDir::new()?, TempDir::new()?);
    firefox_home(
        home.path(),
        &[
            ("good", "one", ".site.test", "/", 1_893_456_000, 1, 1, 1),
            ("bad", "two", ".site.test", "/", 1_893_456_000, 1, 1, 1),
            ("fine", "three", "site.test", "/", 1_893_456_000, 1, 1, 1),
        ],
    )
    .await?;
    let importer = importer(&home, &scratch);
    let source = importer.sources().into_iter().next().ok_or("no source")?;
    let (url, log) = fake_browser().await?;
    let tabs = TabSession::new(Arc::new(Cdp::connect(&url).await?)).await?;

    let imported = copy_sign_ins(&importer, &source, &["site.test".to_owned()], &tabs)
        .await
        .map_err(|err| err.message().to_owned())?;

    assert_eq!(
        imported,
        BrowserImported {
            copied: 2,
            skipped: 1
        }
    );
    let calls = log
        .lock()
        .expect("lock")
        .iter()
        .filter(|(_, method, _)| method == "Network.setCookies")
        .count();
    assert_eq!(calls, 4, "one call with all three, then one each");
    Ok(())
}

#[tokio::test]
async fn nothing_is_sent_when_no_ticked_host_has_cookies() -> TestResult {
    let (home, scratch) = (TempDir::new()?, TempDir::new()?);
    firefox_home(
        home.path(),
        &[("sid", "one", ".other.test", "/", 1_893_456_000, 1, 1, 1)],
    )
    .await?;
    let importer = importer(&home, &scratch);
    let source = importer.sources().into_iter().next().ok_or("no source")?;
    let (url, log) = fake_browser().await?;
    let tabs = TabSession::new(Arc::new(Cdp::connect(&url).await?)).await?;

    let imported = copy_sign_ins(&importer, &source, &["ticked.test".to_owned()], &tabs)
        .await
        .map_err(|err| err.message().to_owned())?;

    assert_eq!(imported, BrowserImported::default());
    assert!(set_cookies(&log).is_empty());
    assert!(
        !log.lock()
            .expect("lock")
            .iter()
            .any(|(_, method, _)| method == "Target.createTarget"),
        "no tab is made for nothing"
    );
    Ok(())
}
