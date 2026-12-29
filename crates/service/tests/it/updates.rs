//! `updates.*` (OT plan 01a2a1c2): against a fake release feed serving the `ot-update` fixtures,
//! the status moves Available, Downloading, Ready; other managers are named and never touched.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::version::InstallMethod;
use ot_api::{UpdateState, UpdateStatus};
use ot_service::{Config, Service, UpdatesConfig};
use ot_update::Platform;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../update/fixtures")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A tiny HTTP server: the release list at `/repos/o/r/releases`, each fixture at `/dl/<name>`.
pub(crate) async fn feed() -> anyhow::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    let mut assets = Vec::new();
    for name in [
        "OpenThrottle-1.4.0-macos-arm64.dmg",
        "ot-cli-1.4.0-macos-arm64.tar.gz",
        "release.json",
        "SHA256SUMS",
        "SHA256SUMS.sig",
    ] {
        let body = fixture(name);
        assets.push(serde_json::json!({
            "name": name,
            "size": body.len(),
            "browser_download_url": format!("{base}/dl/{name}"),
        }));
        files.insert(format!("/dl/{name}"), body);
    }
    let list = serde_json::json!([{
        "tag_name": "v1.4.0", "draft": false, "prerelease": false, "assets": assets,
    }]);
    files.insert(
        "/repos/o/r/releases".to_owned(),
        list.to_string().into_bytes(),
    );
    let files = Arc::new(files);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let files = Arc::clone(&files);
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
                    .and_then(|p| p.split('?').next())
                    .unwrap_or("/")
                    .to_owned();
                let (status, body) = match files.get(&path) {
                    Some(body) => (200, body.as_slice()),
                    None => (404, &b""[..]),
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Ok(base)
}

/// Version 1.3.0 on this feed, installed by `method`.
pub(crate) fn updates_config(
    dir: &std::path::Path,
    base: &str,
    method: InstallMethod,
) -> anyhow::Result<UpdatesConfig> {
    Ok(UpdatesConfig {
        repo: "o/r".to_owned(),
        api_base: Some(base.to_owned()),
        public_key: Some(String::from_utf8(fixture("test.pub"))?),
        dir: Some(dir.join("updates")),
        current_version: Some("1.3.0".to_owned()),
        install_method: Some(method),
        platform: Some(Platform::new("macos", "arm64")),
        ..UpdatesConfig::default()
    })
}

async fn open(
    dir: &std::path::Path,
    base: &str,
    method: InstallMethod,
) -> anyhow::Result<RpcModule<Service>> {
    let config = Config {
        model_dir: dir.join("no-model"),
        updates: updates_config(dir, base, method)?,
        ..Config::default()
    };
    let service = Service::open(&dir.join("otd.db"), config).await?;
    Ok(ot_api::OtApiServer::into_rpc(service))
}

fn none() -> ObjectParams {
    ObjectParams::new()
}

#[tokio::test]
async fn an_update_moves_from_available_through_downloading_to_ready() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = feed().await?;
    let module = open(dir.path(), &base, InstallMethod::Dmg).await?;
    let mut subscription = module
        .subscribe_unbounded("updates.subscribe", ObjectParams::new())
        .await?;

    let before: UpdateStatus = module.call("updates.status", none()).await?;
    assert_eq!(before.state, UpdateState::UpToDate);
    assert_eq!(before.current_version, "1.3.0");
    assert_eq!(before.track, "stable");
    assert!(before.check_automatically);

    let checked: UpdateStatus = module.call("updates.check", none()).await?;
    // The check answers once it found the update; the download goes on in the background.
    assert_eq!(
        checked.state.version(),
        Some("1.4.0"),
        "{:?}",
        checked.state
    );

    let mut seen = Vec::new();
    loop {
        let (status, _) = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            subscription.next::<UpdateStatus>(),
        )
        .await?
        .ok_or_else(|| anyhow::anyhow!("the stream ended"))??;
        let name = match status.state {
            UpdateState::UpToDate => "upToDate",
            UpdateState::Available { .. } => "available",
            UpdateState::Downloading { .. } => "downloading",
            UpdateState::Ready { .. } => "ready",
            other => anyhow::bail!("unexpected {other:?}"),
        };
        if seen.last() != Some(&name) {
            seen.push(name);
        }
        if name == "ready" {
            break;
        }
    }
    assert!(
        seen.ends_with(&["available", "downloading", "ready"]),
        "{seen:?}"
    );
    let ready: UpdateStatus = module.call("updates.status", none()).await?;
    assert_eq!(
        ready.state,
        UpdateState::Ready {
            version: "1.4.0".to_owned()
        }
    );
    // The download is in the updates folder, checked.
    assert!(
        dir.path()
            .join("updates/OpenThrottle-1.4.0-macos-arm64.dmg")
            .is_file()
    );
    Ok(())
}

#[tokio::test]
async fn a_current_version_is_up_to_date() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = feed().await?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        updates: UpdatesConfig {
            repo: "o/r".to_owned(),
            api_base: Some(base),
            public_key: Some(String::from_utf8(fixture("test.pub"))?),
            dir: Some(dir.path().join("updates")),
            current_version: Some("1.4.0".to_owned()),
            install_method: Some(InstallMethod::Dmg),
            platform: Some(Platform::new("macos", "arm64")),
            ..UpdatesConfig::default()
        },
        ..Config::default()
    };
    let module =
        ot_api::OtApiServer::into_rpc(Service::open(&dir.path().join("otd.db"), config).await?);
    let status: UpdateStatus = module.call("updates.check", none()).await?;
    assert_eq!(status.state, UpdateState::UpToDate);
    assert!(status.checked_at.is_some());
    Ok(())
}

#[tokio::test]
async fn another_manager_is_named_and_nothing_is_touched() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = feed().await?;
    let module = open(
        dir.path(),
        &base,
        InstallMethod::PackageManager {
            name: "winget".to_owned(),
        },
    )
    .await?;
    let checked: UpdateStatus = module.call("updates.check", none()).await?;
    assert!(matches!(checked.state, UpdateState::Available { .. }));
    let applied: UpdateStatus = module.call("updates.apply", none()).await?;
    let UpdateState::Failed { reason } = applied.state else {
        anyhow::bail!("expected a failure, got {:?}", applied.state);
    };
    assert!(
        reason.starts_with("Updated by winget: run winget upgrade"),
        "{reason}"
    );
    // Nothing was downloaded for it.
    assert!(!dir.path().join("updates").exists());
    Ok(())
}

#[tokio::test]
async fn apply_without_a_downloaded_update_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = feed().await?;
    let module = open(dir.path(), &base, InstallMethod::Dmg).await?;
    let result = module
        .call::<_, UpdateStatus>("updates.apply", none())
        .await;
    assert!(result.is_err());
    Ok(())
}
