//! A fake GitHub: a tiny HTTP/1.1 server answering fixed paths, and the fixtures' release list.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ot_update::Feed;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) const TEST_KEY: &str = include_str!("../../fixtures/test.pub");
pub(crate) const DMG: &str = "OpenThrottle-1.4.0-macos-arm64.dmg";
pub(crate) const CLI: &str = "ot-cli-1.4.0-macos-arm64.tar.gz";

#[derive(Clone, Default)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    /// Promise more bytes than `body` holds, then close: a cut connection.
    pub(crate) declared_len: Option<usize>,
}

impl Reply {
    pub(crate) fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            ..Self::default()
        }
    }

    pub(crate) fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

pub(crate) struct FakeFeed {
    pub(crate) base: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    /// The `If-None-Match` of each request to the list, in order.
    pub(crate) seen_etags: Arc<Mutex<Vec<Option<String>>>>,
}

impl FakeFeed {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let seen_etags: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let (r, s) = (routes.clone(), seen_etags.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (r, s) = (r.clone(), s.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let path = text
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/")
                        .to_owned();
                    let etag = text.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("if-none-match")
                            .then(|| v.trim().to_owned())
                    });
                    let reply = {
                        if path.ends_with("/releases") {
                            s.lock().expect("lock").push(etag.clone());
                        }
                        let routes = r.lock().expect("lock");
                        let found = routes.get(&path).cloned();
                        match (found, etag) {
                            (Some(rep), Some(e))
                                if rep.headers.iter().any(|(k, v)| k == "etag" && *v == e) =>
                            {
                                Reply::status(304)
                            }
                            (Some(rep), _) => rep,
                            (None, _) => Reply::status(404),
                        }
                    };
                    let mut head = format!(
                        "HTTP/1.1 {} X\r\nconnection: close\r\ncontent-length: {}\r\n",
                        reply.status,
                        reply.declared_len.unwrap_or(reply.body.len())
                    );
                    for (k, v) in &reply.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&reply.body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            base,
            routes,
            seen_etags,
        }
    }

    pub(crate) fn route(&self, path: &str, reply: Reply) {
        self.routes
            .lock()
            .expect("lock")
            .insert(path.to_owned(), reply);
    }

    /// The `releases` list for `owner/repo`.
    pub(crate) fn set_releases(&self, json: serde_json::Value, etag: Option<&str>) {
        let mut reply = Reply::ok(json.to_string());
        if let Some(etag) = etag {
            reply = reply.header("etag", etag);
        }
        self.route("/repos/o/r/releases", reply);
    }

    pub(crate) fn feed(&self) -> Feed {
        Feed::new(client(), "o/r")
            .with_api_base(&self.base)
            .with_public_key(TEST_KEY)
    }

    /// Serve the fixtures as the assets of release 1.4.0 and return its list entry.
    pub(crate) fn serve_fixtures(&self) -> serde_json::Value {
        let mut assets = Vec::new();
        for name in [DMG, CLI, "release.json", "SHA256SUMS", "SHA256SUMS.sig"] {
            self.route(&format!("/dl/{name}"), Reply::ok(fixture(name)));
            assets.push(serde_json::json!({
                "name": name,
                "size": fixture(name).len(),
                "browser_download_url": format!("{}/dl/{name}", self.base),
            }));
        }
        serde_json::json!({
            "tag_name": "v1.4.0", "draft": false, "prerelease": false,
            "published_at": "2026-12-20T10:00:00Z", "assets": assets,
        })
    }
}

pub(crate) fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub(crate) fn bare(tag: &str, prerelease: bool) -> serde_json::Value {
    serde_json::json!({ "tag_name": tag, "draft": false, "prerelease": prerelease, "assets": [] })
}

/// An HTTP client: reqwest here builds with no TLS provider of its own, so install ring's once.
pub(crate) fn client() -> reqwest::Client {
    static PROVIDER: std::sync::Once = std::sync::Once::new();
    PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::Client::new()
}
