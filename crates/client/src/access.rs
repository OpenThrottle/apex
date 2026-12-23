//! Asking to be let in by code (plan 01a2a1cb, R4): the new device's side.
//!
//! Without a QR code the device has no fingerprint to pin. [`request_access`] connects to the
//! address it was given, takes whatever certificate the daemon shows (and still checks the
//! handshake signature), asks, and returns the ticket with that certificate's fingerprint. The
//! device shows the code and the fingerprint's start; the person approving sees the same
//! fingerprint on their card, so a request that came through someone else's connection stands out.
//! [`await_access`] then connects pinned to it and polls until the request is settled.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ot_api::{AccessOutcome, AccessTicket, OtApiClient as _, PAIR_PATH, PairedDevice, to_hex};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::{CONNECT_TIMEOUT, ConnectError, provider};

/// How often a waiting device asks whether it was approved.
pub const POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// A request that was made: show `ticket.code`, and pin `fingerprint` from now on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requested {
    pub ticket: AccessTicket,
    /// The certificate the daemon showed, 64 lower-case hex digits.
    pub fingerprint: String,
}

/// Why a request or the wait for it failed.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("{0}")]
    Connect(#[from] ConnectError),
    #[error("{0}")]
    Rpc(#[from] super::ClientError),
    /// The request was turned down, or ran out of its ten minutes.
    #[error("{0}")]
    Settled(&'static str),
}

/// Accepts any certificate and remembers its fingerprint; the signature is still verified.
struct Learning {
    seen: Arc<Mutex<Option<String>>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl std::fmt::Debug for Learning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Learning").finish_non_exhaustive()
    }
}

impl ServerCertVerifier for Learning {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(to_hex(&Sha256::digest(end_entity.as_ref())));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Ask the daemon at `address` (`host:port`) to let a device called `name` in.
///
/// # Errors
/// The daemon cannot be reached, or refuses (phone access off, too many waiting, a lockout).
pub async fn request_access(address: &str, name: &str) -> Result<Requested, AccessError> {
    let provider = provider();
    let seen = Arc::new(Mutex::new(None));
    let verifier = Learning {
        seen: seen.clone(),
        algorithms: provider.signature_verification_algorithms,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|err| ConnectError::Tls(address.to_owned(), std::io::Error::other(err)))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = || {
        ServerName::try_from("localhost".to_owned())
            .map_err(|err| ConnectError::Io(address.to_owned(), std::io::Error::other(err)))
    };
    let client = if crate::relay::is_relay_address(address) {
        // Through a relay (plan 01a2a1cb, R2): the same handshake inside the splice, so a device
        // can ask to be let in with the Mac nowhere near it.
        let socket = crate::relay::dial(address, CONNECT_TIMEOUT)
            .await
            .map_err(|err| {
                ConnectError::Io(address.to_owned(), std::io::Error::other(err.to_string()))
            })?;
        let stream = crate::relay::into_io(socket);
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name()?, stream))
            .await
            .map_err(|_| ConnectError::Timeout(address.to_owned()))?
            .map_err(|err| ConnectError::Tls(address.to_owned(), err))?;
        super::over(tls, PAIR_PATH, None).await?
    } else {
        let io = |err: std::io::Error| ConnectError::Io(address.to_owned(), err);
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address))
            .await
            .map_err(|_| ConnectError::Timeout(address.to_owned()))?
            .map_err(io)?;
        let _ = tcp.set_nodelay(true);
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name()?, tcp))
            .await
            .map_err(|_| ConnectError::Timeout(address.to_owned()))?
            .map_err(|err| ConnectError::Tls(address.to_owned(), err))?;
        super::over(tls, PAIR_PATH, None).await?
    };
    let ticket = client.pairing_request(name.to_owned()).await?;
    let fingerprint = seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_else(|| ticket.fingerprint.clone());
    // The daemon names its own certificate too: a mismatch means something sits in between.
    if fingerprint != ticket.fingerprint {
        return Err(AccessError::Settled(
            "the certificate on this connection is not the daemon's own; do not approve it",
        ));
    }
    Ok(Requested {
        ticket,
        fingerprint,
    })
}

/// Wait for `requested` to be approved, polling every `interval`. A dropped connection is dialled
/// again; the wait ends when the request is approved, denied, or expires.
///
/// # Errors
/// The request was denied or expired, or the daemon stayed unreachable for a minute.
pub async fn await_access(
    address: &str,
    requested: &Requested,
    interval: Duration,
) -> Result<PairedDevice, AccessError> {
    let mut client = None;
    let mut unreachable_since = None;
    loop {
        if client.is_none() {
            let connected = if crate::relay::is_relay_address(address) {
                super::connect_relay_pairing_traced(address, &requested.fingerprint)
                    .await
                    .0
            } else {
                super::connect_pairing(address, &requested.fingerprint).await
            };
            match connected {
                Ok(connected) => client = Some(connected),
                Err(err) => {
                    let since = *unreachable_since.get_or_insert_with(tokio::time::Instant::now);
                    if since.elapsed() > Duration::from_secs(60) {
                        return Err(err.into());
                    }
                    tokio::time::sleep(interval).await;
                    continue;
                }
            }
        }
        let Some(connected) = client.as_ref() else {
            continue;
        };
        match connected
            .pairing_poll(requested.ticket.id.clone(), requested.ticket.secret.clone())
            .await
        {
            Ok(AccessOutcome::Approved { paired }) => return Ok(paired),
            Ok(AccessOutcome::Denied) => {
                return Err(AccessError::Settled("the request was turned down"));
            }
            Ok(AccessOutcome::Expired) => {
                return Err(AccessError::Settled(
                    "the request ran out of time; ask again",
                ));
            }
            Ok(AccessOutcome::Pending) => unreachable_since = None,
            Err(_) => client = None,
        }
        tokio::time::sleep(interval).await;
    }
}
