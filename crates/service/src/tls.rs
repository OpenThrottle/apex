//! The daemon's self-signed TLS certificate (ADR-15).
//!
//! It is generated once and kept in the data folder: `tls/cert.pem` and `tls/key.pem`, the key
//! readable by the owner only. Nothing validates it through a certificate authority; phones pin
//! its SHA-256 fingerprint, which the pairing QR code carries. Deleting the folder makes a new
//! identity, and every phone must pair again.
//!
//! One exception, for the `ts.net` route only (plan 01a2a1cb, R6, which amends ADR-15): when the
//! tailnet has HTTPS on, the daemon also holds a certificate from a public authority for its
//! MagicDNS name, and serves it to a client whose SNI is exactly that name. Every other name gets
//! the pinned certificate. A client on that route then makes the daemon prove it holds the pinned
//! key too ([`TlsIdentity::prove`]).

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use ot_api::{
    IdentityProof, TailscaleState, TailscaleStatus, fingerprint_of, identity_message, to_hex,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, SignatureScheme};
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
    pinned: Arc<CertifiedKey>,
    /// The `ts.net` certificate, when there is one; filled and renewed by `tailscale_cert`.
    pub(crate) tailscale: Arc<TailscaleCerts>,
}

/// The certificate for this machine's MagicDNS name, from `tailscale cert`.
#[derive(Debug, Default)]
pub struct TailscaleCerts {
    held: RwLock<Option<(String, Arc<CertifiedKey>)>>,
    reason: RwLock<Option<String>>,
}

impl TailscaleCerts {
    /// The name the held certificate is for.
    pub(crate) fn name(&self) -> Option<String> {
        let held = self.held.read().ok()?;
        held.as_ref().map(|(name, _)| name.clone())
    }

    /// The held certificate when `sni` is exactly its name (case and a trailing dot aside).
    fn select(&self, sni: &str) -> Option<Arc<CertifiedKey>> {
        let held = self.held.read().ok()?;
        let (name, key) = held.as_ref()?;
        sni.trim_end_matches('.')
            .eq_ignore_ascii_case(name)
            .then(|| key.clone())
    }

    /// Hold the certificate chain and key in PEM for `name`.
    pub(crate) fn install(
        &self,
        name: &str,
        cert_pem: &[u8],
        key_pem: &[u8],
    ) -> Result<(), String> {
        let chain = CertificateDer::pem_slice_iter(cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("reading the certificate: {err}"))?;
        if chain.is_empty() {
            return Err("the certificate file holds no certificate".to_owned());
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem)
            .map_err(|err| format!("reading the key: {err}"))?;
        let signing = rustls::crypto::ring::sign::any_supported_type(&key)
            .map_err(|err| format!("the key is not usable: {err}"))?;
        let certified = Arc::new(CertifiedKey::new(chain, signing));
        if let Ok(mut held) = self.held.write() {
            *held = Some((name.to_ascii_lowercase(), certified));
        }
        if let Ok(mut reason) = self.reason.write() {
            *reason = None;
        }
        Ok(())
    }

    /// Hold nothing, and say why.
    pub(crate) fn clear(&self, why: impl Into<String>) {
        if let Ok(mut held) = self.held.write() {
            *held = None;
        }
        if let Ok(mut reason) = self.reason.write() {
            *reason = Some(why.into());
        }
    }

    /// Keep what is held, but note why the last renewal failed.
    pub(crate) fn note_failure(&self, why: impl Into<String>) {
        if let Ok(mut reason) = self.reason.write() {
            *reason = Some(why.into());
        }
    }

    fn last_reason(&self) -> Option<String> {
        self.reason.read().ok()?.clone()
    }

    /// Make `status` say what is true here: HTTPS is on only for a name whose certificate is held.
    pub(crate) fn overlay(&self, status: &mut TailscaleStatus) {
        if status.state != TailscaleState::Up {
            return;
        }
        if let Some(name) = self.name() {
            status.https_name = Some(name);
            status.https_off = None;
        } else {
            status.https_name = None;
            status.https_off = self.last_reason().or_else(|| {
                status
                    .https_off
                    .take()
                    .or_else(|| Some("the certificate has not been fetched yet".to_owned()))
            });
        }
    }
}

/// Picks the certificate by SNI: the `ts.net` one for its exact name, the pinned one otherwise.
#[derive(Debug)]
struct Resolver {
    pinned: Arc<CertifiedKey>,
    tailscale: Arc<TailscaleCerts>,
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        hello
            .server_name()
            .and_then(|sni| self.tailscale.select(sni))
            .or_else(|| Some(self.pinned.clone()))
    }
}

impl TlsIdentity {
    /// Sign the client's `nonce` with the pinned certificate's key, and send the certificate with
    /// it: the proof, on a `ts.net` route, that this is the daemon the device paired with.
    pub(crate) fn prove(&self, nonce: &[u8]) -> Option<IdentityProof> {
        let signer = self
            .pinned
            .key
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])?;
        let signature = signer.sign(&identity_message(nonce)).ok()?;
        Some(IdentityProof {
            certificate: to_hex(self.pinned.cert.first()?.as_ref()),
            signature: to_hex(&signature),
        })
    }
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
    let signing = rustls::crypto::ring::sign::any_supported_type(&key)?;
    let pinned = Arc::new(CertifiedKey::new(vec![cert], signing));
    let tailscale = Arc::new(TailscaleCerts::default());
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Resolver {
                pinned: pinned.clone(),
                tailscale: tailscale.clone(),
            }));
    Ok(TlsIdentity {
        fingerprint,
        acceptor: TlsAcceptor::from(Arc::new(config)),
        pinned,
        tailscale,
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

    use rustls::DigitallySignedStruct;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::ServerName;
    use tokio::net::{TcpListener, TcpStream};

    const NAME: &str = "studio.tail1234.ts.net";

    /// Accepts anything and remembers the certificate it was shown.
    #[derive(Debug)]
    struct Records(std::sync::Mutex<Option<Vec<u8>>>);

    impl ServerCertVerifier for Records {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            *self.0.lock().expect("lock") = Some(end_entity.as_ref().to_vec());
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ECDSA_NISTP256_SHA256]
        }
    }

    /// Install a certificate for `NAME` from a test CA, and return it as DER.
    fn install_ca_certificate(identity: &TlsIdentity) -> anyhow::Result<Vec<u8>> {
        let ca_key = rcgen::KeyPair::generate()?;
        let mut ca_params = rcgen::CertificateParams::new(Vec::new())?;
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.self_signed(&ca_key)?;
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let leaf_key = rcgen::KeyPair::generate()?;
        let leaf =
            rcgen::CertificateParams::new(vec![NAME.to_owned()])?.signed_by(&leaf_key, &issuer)?;
        identity
            .tailscale
            .install(
                NAME,
                leaf.pem().as_bytes(),
                leaf_key.serialize_pem().as_bytes(),
            )
            .map_err(anyhow::Error::msg)?;
        Ok(leaf.der().to_vec())
    }

    /// The certificate a client that sends `sni` is shown.
    async fn shown_for(identity: &TlsIdentity, sni: &str) -> anyhow::Result<Vec<u8>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let acceptor = identity.acceptor.clone();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = acceptor.accept(stream).await;
            }
        });
        let seen = Arc::new(Records(std::sync::Mutex::new(None)));
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(seen.clone())
        .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let _ = connector
            .connect(
                ServerName::try_from(sni.to_owned())?,
                TcpStream::connect(addr).await?,
            )
            .await?;
        let shown = seen.0.lock().expect("lock").clone();
        shown.ok_or_else(|| anyhow::anyhow!("no certificate was shown"))
    }

    #[tokio::test]
    async fn the_ts_net_name_gets_the_ca_certificate_and_any_other_name_the_pinned_one()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let identity = load_or_create(&dir.path().join("tls"))?;
        let ca = install_ca_certificate(&identity)?;
        let pinned = pinned_der(&identity);

        assert_eq!(shown_for(&identity, NAME).await?, ca);
        assert_eq!(shown_for(&identity, "STUDIO.tail1234.ts.net.").await?, ca);
        assert_eq!(shown_for(&identity, "localhost").await?, pinned);
        assert_eq!(shown_for(&identity, "other.tail1234.ts.net").await?, pinned);
        assert_eq!(shown_for(&identity, "192.168.1.5").await?, pinned);
        Ok(())
    }

    #[tokio::test]
    async fn without_a_ts_net_certificate_every_name_gets_the_pinned_one() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let identity = load_or_create(&dir.path().join("tls"))?;
        assert_eq!(shown_for(&identity, NAME).await?, pinned_der(&identity));
        Ok(())
    }

    fn pinned_der(identity: &TlsIdentity) -> Vec<u8> {
        identity.pinned.cert[0].as_ref().to_vec()
    }

    #[test]
    fn the_identity_proof_verifies_against_the_pinned_fingerprint_and_nothing_else()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let identity = load_or_create(&dir.path().join("tls"))?;
        let mut pin = [0u8; 32];
        pin.copy_from_slice(&hex_bytes(&identity.fingerprint));
        let nonce = [7u8; 32];
        let proof = identity.prove(&nonce).expect("a proof");
        ot_client::identity::verify(&pin, &nonce, &proof).map_err(anyhow::Error::msg)?;
        // Another nonce, or another pin, does not verify.
        assert!(ot_client::identity::verify(&pin, &[8u8; 32], &proof).is_err());
        assert!(ot_client::identity::verify(&[0u8; 32], &nonce, &proof).is_err());
        Ok(())
    }

    fn hex_bytes(hex: &str) -> Vec<u8> {
        ot_api::from_hex(hex).expect("hex")
    }

    #[test]
    fn tailscale_https_is_on_only_for_a_name_whose_certificate_is_held() {
        let certs = TailscaleCerts::default();
        let mut status = TailscaleStatus::of(TailscaleState::Up);
        status.https_name = Some(NAME.to_owned());
        certs.overlay(&mut status);
        assert_eq!(status.https_name, None);
        assert!(status.https_off.is_some());
        certs.clear("HTTPS is not enabled for your tailnet");
        let mut status = TailscaleStatus::of(TailscaleState::Up);
        certs.overlay(&mut status);
        assert_eq!(
            status.https_off.as_deref(),
            Some("HTTPS is not enabled for your tailnet")
        );
    }
}
