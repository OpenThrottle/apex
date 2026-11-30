//! The daemon's self-signed TLS certificate (ADR-15).
//!
//! It is generated once and kept in the data folder: `tls/cert.pem` and `tls/key.pem`, the key
//! readable by the owner only. Nothing validates it through a certificate authority; phones pin
//! its SHA-256 fingerprint, which the pairing QR code carries. Deleting the folder makes a new
//! identity, and every phone must pair again.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_api::fingerprint_of;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";

/// Why the TLS identity could not be loaded or made.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("making the certificate: {0}")]
    Generate(#[from] rcgen::Error),
    #[error("{0}: {1}")]
    Pem(PathBuf, String),
    #[error("building the TLS configuration: {0}")]
    Config(#[from] rustls::Error),
}

/// The certificate the daemon presents, ready to accept connections.
#[derive(Clone)]
pub struct TlsIdentity {
    /// SHA-256 of the certificate (DER), lower-case hex: what phones pin.
    pub fingerprint: String,
    pub(crate) acceptor: TlsAcceptor,
}

impl std::fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsIdentity")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

/// Load the identity in `dir`, making it (and `dir`, mode 0700) if there is none.
pub fn load_or_create(dir: &Path) -> Result<TlsIdentity, TlsError> {
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|err| TlsError::Io(dir.to_owned(), err))?;
    if !(cert_path.is_file() && key_path.is_file()) {
        generate(&cert_path, &key_path)?;
    }
    // A key that someone else can read is no key: tighten it rather than trust it.
    let mode = fs::metadata(&key_path)
        .map_err(|err| TlsError::Io(key_path.clone(), err))?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        tracing::warn!(path = %key_path.display(), mode = format!("{:o}", mode & 0o777), "TLS key was readable by others; setting 0600");
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))
            .map_err(|err| TlsError::Io(key_path.clone(), err))?;
    }

    let cert_pem = fs::read(&cert_path).map_err(|err| TlsError::Io(cert_path.clone(), err))?;
    let key_pem = fs::read(&key_path).map_err(|err| TlsError::Io(key_path.clone(), err))?;
    let cert = CertificateDer::from_pem_slice(&cert_pem)
        .map_err(|err| TlsError::Pem(cert_path, err.to_string()))?;
    let key = PrivateKeyDer::from_pem_slice(&key_pem)
        .map_err(|err| TlsError::Pem(key_path, err.to_string()))?;
    let fingerprint = fingerprint_of(cert.as_ref());
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?;
    Ok(TlsIdentity {
        fingerprint,
        acceptor: TlsAcceptor::from(Arc::new(config)),
    })
}

/// A new key pair and a self-signed certificate for it, written key first with mode 0600 from the
/// start (never briefly readable).
fn generate(cert_path: &Path, key_path: &Path) -> Result<(), TlsError> {
    let key_pair = rcgen::KeyPair::generate()?;
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_owned()])?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "OpenThrottle daemon");
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2125, 1, 1);
    let cert = params.self_signed(&key_pair)?;

    // Replace a half-written pair rather than fail on it.
    let _ = fs::remove_file(key_path);
    let _ = fs::remove_file(cert_path);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(key_path)
        .and_then(|mut file| file.write_all(key_pair.serialize_pem().as_bytes()))
        .map_err(|err| TlsError::Io(key_path.to_owned(), err))?;
    fs::write(cert_path, cert.pem()).map_err(|err| TlsError::Io(cert_path.to_owned(), err))?;
    tracing::info!(path = %cert_path.display(), fingerprint = %fingerprint_of(cert.der()), "made a self-signed TLS certificate");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_is_made_once_and_kept() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let tls = dir.path().join("tls");
        let first = load_or_create(&tls)?;
        let second = load_or_create(&tls)?;
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_eq!(first.fingerprint.len(), 64);
        let mode = |p: &Path| fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(&tls.join(KEY_FILE))?, 0o600);
        assert_eq!(mode(&tls)?, 0o700);
        Ok(())
    }

    #[test]
    fn a_key_others_can_read_is_tightened() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let tls = dir.path().join("tls");
        load_or_create(&tls)?;
        let key = tls.join(KEY_FILE);
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644))?;
        load_or_create(&tls)?;
        assert_eq!(fs::metadata(&key)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }
}
