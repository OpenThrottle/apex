//! Which ports a thread's tunnel may reach, and what its requests say they are for.

use std::path::Path;
use std::sync::Arc;

use hyper::StatusCode;
use ot_api::domain::{BrowserTabId, ChatAccess, ChatId, NewChat};
use ot_browser::{Browser, BrowserHost, Child, Finder, LaunchArgs, Launcher};

use super::{TunnelTarget, allowed_ports, host_for, with_origin};
use crate::{Config, Service};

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

#[test]
fn only_local_http_addresses_allow_their_ports() {
    let allowed = allowed_ports(
        [
            "http://localhost:5173/",
            "http://0.0.0.0:8000",
            "https://localhost:8443/",
        ],
        [
            "http://127.0.0.1:3000/app",
            "http://[::1]:4000/",
            "http://app.localhost/",
            "https://example.com/",
            "http://example.com:9000/",
            "http://192.168.1.20:7000/",
        ],
    );
    assert_eq!(
        allowed.into_iter().collect::<Vec<_>>(),
        [80, 3000, 4000, 5173, 8000]
    );
}

#[test]
fn a_request_names_the_host_the_user_opened() {
    assert_eq!(host_for("http://localhost:5173/", 5173), "localhost:5173");
    assert_eq!(
        host_for("http://app.localhost:1355/x", 1355),
        "app.localhost:1355"
    );
    assert_eq!(host_for("http://127.0.0.1:3000", 3000), "127.0.0.1:3000");
    assert_eq!(host_for("http://[::1]:4000/", 4000), "[::1]:4000");
    assert_eq!(host_for("http://app.localhost/", 80), "app.localhost");
    // A server's listen address, another port, or a public tab: plain `localhost`.
    assert_eq!(host_for("http://0.0.0.0:8000/", 8000), "localhost:8000");
    assert_eq!(host_for("http://localhost:5173/", 5174), "localhost:5174");
    assert_eq!(host_for("https://example.com/", 3000), "localhost:3000");
}

#[test]
fn a_referer_moves_to_the_dev_servers_origin() {
    let origin = "http://localhost:5173";
    assert_eq!(
        with_origin("http://127.0.0.1:61234/a/b?c#d", origin),
        "http://localhost:5173/a/b?c#d"
    );
    assert_eq!(
        with_origin("http://127.0.0.1:61234", origin),
        "http://localhost:5173"
    );
    assert_eq!(with_origin("/relative", origin), "/relative");
}

#[tokio::test]
async fn a_tab_reaches_its_threads_ports_and_no_other() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let mine = chat(&service).await?;
    let other = chat(&service).await?;
    let tab = service
        .store
        .add_browser_tab(mine, "http://localhost:5173/")
        .await?;
    service
        .store
        .add_browser_tab(mine, "http://app.localhost:1355/")
        .await?;
    service
        .store
        .add_browser_tab(other, "http://localhost:6006/")
        .await?;

    assert_eq!(
        service.tunnel_target(tab.id, 5173).await,
        Ok(TunnelTarget {
            port: 5173,
            host: "localhost:5173".to_owned(),
            origin: "http://localhost:5173".to_owned(),
        })
    );
    // Another tab of the same thread opened this port.
    assert_eq!(
        service.tunnel_target(tab.id, 1355).await.map(|t| t.host),
        Ok("localhost:1355".to_owned())
    );
    // Another thread's tab, and a port nothing showed: refused.
    for port in [6006, 22, 5432] {
        let refused = service.tunnel_target(tab.id, port).await;
        assert_eq!(
            refused.as_ref().map_err(|r| r.status),
            Err(StatusCode::FORBIDDEN),
            "port {port}: {refused:?}"
        );
    }
    // A tab that is not kept reaches nothing.
    let gone = service.tunnel_target(BrowserTabId::new_v7(), 5173).await;
    assert_eq!(gone.map_err(|r| r.status), Err(StatusCode::NOT_FOUND));
    Ok(())
}
