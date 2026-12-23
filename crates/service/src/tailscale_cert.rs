//! The `ts.net` certificate (plan 01a2a1cb, R6): fetched with `tailscale cert` when the tailnet
//! has HTTPS on, kept under `<tls dir>/tailscale/`, renewed daily and served by SNI (`tls.rs`).
//!
//! Every way this can fail is a normal state: the command missing, Tailscale signed out, HTTPS
//! not enabled on the tailnet. Each leaves nothing held and a reason that Settings shows; none
//! stops the listener, and the pinned certificate keeps working on every route.

use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::server::ServerHandle;
use ot_api::{TailscaleState, TailscaleStatus};
use tokio::task::JoinHandle;

use crate::endpoints::{tailscale_cli, tailscale_status};
use crate::tls::TailscaleCerts;

/// How long `tailscale cert` may take: the first one asks the authority for a certificate.
const CERT_TIMEOUT: Duration = Duration::from_secs(90);
/// How often the certificate is fetched again (the CLI only renews when it is near expiry).
const RENEW_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Fetch (or renew) the certificate once, and hold it. `dir` is the folder for the files.
pub(crate) async fn refresh(dir: &Path, certs: &TailscaleCerts) -> TailscaleStatus {
    let mut status = tailscale_status().await;
    refresh_with(dir, certs, &mut status, fetch).await;
    certs.overlay(&mut status);
    status
}

/// [`refresh`], given the status and the way to run `tailscale cert`.
pub(crate) async fn refresh_with<F, Fut>(
    dir: &Path,
    certs: &TailscaleCerts,
    status: &mut TailscaleStatus,
    fetch: F,
) where
    F: FnOnce(std::path::PathBuf, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    match status.state {
        TailscaleState::NotInstalled => {
            certs.clear("the tailscale command was not found");
            return;
        }
        TailscaleState::Up => {}
        _ => {
            certs.clear("Tailscale is not connected");
            return;
        }
    }
    let Some(name) = status.https_name.clone() else {
        certs.clear(
            status
                .https_off
                .clone()
                .unwrap_or_else(|| "HTTPS is not enabled for your tailnet".to_owned()),
        );
        return;
    };
    if let Err(err) = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        certs.clear(format!("{}: {err}", dir.display()));
        return;
    }
    let outcome = match fetch(dir.to_owned(), name.clone()).await {
        Ok(()) => read_and_install(dir, certs, &name),
        Err(err) => Err(err),
    };
    if let Err(why) = outcome {
        tracing::warn!(%name, %why, "no Tailscale HTTPS certificate");
        // A renewal that fails must not drop a certificate that is still good.
        if certs.name().as_deref() == Some(name.to_ascii_lowercase().as_str()) {
            certs.note_failure(why);
        } else {
            certs.clear(why);
        }
    } else {
        tracing::info!(%name, "serving the Tailscale HTTPS certificate");
    }
}

fn read_and_install(dir: &Path, certs: &TailscaleCerts, name: &str) -> Result<(), String> {
    let cert = std::fs::read(dir.join(format!("{name}.crt")))
        .map_err(|err| format!("reading the certificate: {err}"))?;
    let key = std::fs::read(dir.join(format!("{name}.key")))
        .map_err(|err| format!("reading the key: {err}"))?;
    certs.install(name, &cert, &key)
}

/// Run `tailscale cert` for `name`, writing `<name>.crt` and `<name>.key` into `dir`.
async fn fetch(dir: std::path::PathBuf, name: String) -> Result<(), String> {
    let cli = tailscale_cli().ok_or_else(|| "the tailscale command was not found".to_owned())?;
    let run = tokio::process::Command::new(cli)
        .arg("cert")
        .arg("--cert-file")
        .arg(dir.join(format!("{name}.crt")))
        .arg("--key-file")
        .arg(dir.join(format!("{name}.key")))
        .arg(&name)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .output();
    match tokio::time::timeout(CERT_TIMEOUT, run).await {
        Err(_) => Err("tailscale cert did not finish in time".to_owned()),
        Ok(Err(err)) => Err(format!("running tailscale cert: {err}")),
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => {
            let said = String::from_utf8_lossy(&output.stderr);
            let said = said.trim();
            Err(if said.is_empty() {
                "tailscale cert failed".to_owned()
            } else {
                said.lines().next().unwrap_or(said).to_owned()
            })
        }
    }
}

/// Fetch the certificate before the listener starts advertising, for at most this long.
pub(crate) const FIRST_FETCH: Duration = Duration::from_secs(15);

/// Keep the certificate fresh until the listener stops: again after `first_delay`, then daily.
pub(crate) fn spawn_renewal(
    dir: std::path::PathBuf,
    certs: Arc<TailscaleCerts>,
    handle: ServerHandle,
    first_delay: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut delay = first_delay;
        loop {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = handle.clone().stopped() => return,
            }
            tokio::select! {
                _ = refresh(&dir, &certs) => {}
                () = handle.clone().stopped() => return,
            }
            delay = RENEW_EVERY;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "studio.tail1234.ts.net";

    fn up(https: bool) -> TailscaleStatus {
        let mut status = TailscaleStatus::of(TailscaleState::Up);
        status.dns_name = Some(NAME.to_owned());
        if https {
            status.https_name = Some(NAME.to_owned());
        } else {
            status.https_off = Some("HTTPS is not enabled for your tailnet".to_owned());
        }
        status
    }

    /// A fetch that writes a self-signed certificate for the name, as `tailscale cert` would.
    async fn fake_fetch(dir: std::path::PathBuf, name: String) -> Result<(), String> {
        let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
        let cert = rcgen::CertificateParams::new(vec![name.clone()])
            .and_then(|p| p.self_signed(&key))
            .map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{name}.crt")), cert.pem()).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{name}.key")), key.serialize_pem())
            .map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn a_fetched_certificate_is_held_under_the_tailscale_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let folder = dir.path().join("tailscale");
        let certs = TailscaleCerts::default();
        let mut status = up(true);
        refresh_with(&folder, &certs, &mut status, fake_fetch).await;
        assert_eq!(certs.name().as_deref(), Some(NAME));
        assert!(folder.join(format!("{NAME}.crt")).is_file());
        certs.overlay(&mut status);
        assert_eq!(status.https_name.as_deref(), Some(NAME));
    }

    #[tokio::test]
    async fn https_off_on_the_tailnet_fails_nothing_and_says_why() {
        let dir = tempfile::tempdir().expect("dir");
        let certs = TailscaleCerts::default();
        let mut status = up(false);
        refresh_with(dir.path(), &certs, &mut status, fake_fetch).await;
        assert_eq!(certs.name(), None);
        certs.overlay(&mut status);
        assert_eq!(
            status.https_off.as_deref(),
            Some("HTTPS is not enabled for your tailnet")
        );
    }

    #[tokio::test]
    async fn a_missing_cli_is_a_reason_not_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let certs = TailscaleCerts::default();
        let mut status = TailscaleStatus::of(TailscaleState::NotInstalled);
        refresh_with(dir.path(), &certs, &mut status, fake_fetch).await;
        assert_eq!(certs.name(), None);
    }

    #[tokio::test]
    async fn a_failed_renewal_keeps_the_certificate_that_is_held() {
        let dir = tempfile::tempdir().expect("dir");
        let certs = TailscaleCerts::default();
        let mut status = up(true);
        refresh_with(dir.path(), &certs, &mut status, fake_fetch).await;
        refresh_with(dir.path(), &certs, &mut status, |_, _| async {
            Err("the authority is down".to_owned())
        })
        .await;
        assert_eq!(certs.name().as_deref(), Some(NAME));
    }

    #[tokio::test]
    async fn a_failed_first_fetch_holds_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let certs = TailscaleCerts::default();
        let mut status = up(true);
        refresh_with(dir.path(), &certs, &mut status, |_, _| async {
            Err("not allowed".to_owned())
        })
        .await;
        certs.overlay(&mut status);
        assert_eq!(status.https_name, None);
        assert_eq!(status.https_off.as_deref(), Some("not allowed"));
    }
}
