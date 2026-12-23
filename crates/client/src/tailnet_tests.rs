//! The `ts.net` route against a test CA (plan 01a2a1cb, R6): a certificate from an authority is
//! accepted for a MagicDNS name only, and only from a server that proves the pinned identity.

use std::net::SocketAddr;
use std::sync::Arc;

use ot_api::{IdentityProof, fingerprint_of, identity_message, to_hex};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use rustls::RootCertStore;
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use super::*;

const NAME: &str = "studio.tail1234.ts.net";

struct World {
    pinned_der: Vec<u8>,
    pinned_key: KeyPair,
    other_key: KeyPair,
    ca_der: Vec<u8>,
    leaf_der: Vec<u8>,
    leaf_key: KeyPair,
}

fn world(leaf_name: &str) -> World {
    let pinned_key = KeyPair::generate().expect("key");
    let pinned_der = CertificateParams::new(vec!["localhost".to_owned()])
        .expect("params")
        .self_signed(&pinned_key)
        .expect("cert")
        .der()
        .to_vec();
    let ca_key = KeyPair::generate().expect("key");
    let mut ca_params = CertificateParams::new(Vec::new()).expect("params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca_der = ca_params.self_signed(&ca_key).expect("ca").der().to_vec();
    let issuer = Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate().expect("key");
    let leaf_der = CertificateParams::new(vec![leaf_name.to_owned()])
        .expect("params")
        .signed_by(&leaf_key, &issuer)
        .expect("leaf")
        .der()
        .to_vec();
    World {
        pinned_der,
        pinned_key,
        other_key: KeyPair::generate().expect("key"),
        ca_der,
        leaf_der,
        leaf_key,
    }
}

impl World {
    fn fingerprint(&self) -> String {
        fingerprint_of(&self.pinned_der)
    }

    fn verifier(&self) -> Arc<dyn ServerCertVerifier> {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(self.ca_der.clone()))
            .expect("root");
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
            .build()
            .expect("verifier")
    }

    /// A server with the CA's certificate that answers `/identity` signed by `signer`.
    async fn serve(&self, signer: &KeyPair) -> SocketAddr {
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.leaf_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.leaf_key.serialize_der())),
            )
            .expect("config");
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let certificate = to_hex(&self.pinned_der);
        let signing = signer.serialize_der();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut tls) = acceptor.accept(stream).await else {
                return;
            };
            let mut seen = Vec::new();
            let mut chunk = [0u8; 512];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                match tls.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => seen.extend_from_slice(&chunk[..n]),
                }
            }
            let text = String::from_utf8_lossy(&seen).into_owned();
            let nonce = text
                .split("nonce=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(ot_api::from_hex)
                .expect("a nonce");
            let rng = SystemRandom::new();
            let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &signing, &rng)
                .expect("signing key");
            let signature = pair.sign(&rng, &identity_message(&nonce)).expect("sign");
            let body = serde_json::to_string(&IdentityProof {
                certificate,
                signature: to_hex(signature.as_ref()),
            })
            .expect("json");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = tls.write_all(response.as_bytes()).await;
            let _ = tls.flush().await;
            // Then nothing: there is no daemon behind it to upgrade to a WebSocket.
            let _ = tls.read(&mut chunk).await;
        });
        addr
    }
}

async fn dial(
    world: &World,
    address: &str,
    to: SocketAddr,
) -> (Result<Client, ConnectError>, Attempt) {
    let mut attempt = Attempt::new(address);
    let result = pinned_dialed(
        address,
        &world.fingerprint(),
        "/",
        None,
        &mut attempt,
        &Dial {
            tailnet: Some(world.verifier()),
            resolve_to: Some(to),
        },
    )
    .await;
    (result, attempt)
}

fn tls_passed(attempt: &Attempt) -> bool {
    attempt
        .stages
        .iter()
        .any(|record| record.stage == Stage::Tls && record.failure.is_none())
}

#[tokio::test]
async fn a_ca_certificate_is_accepted_for_its_ts_net_name_when_the_server_proves_the_pinned_identity()
 {
    let world = world(NAME);
    let addr = world.serve(&world.pinned_key).await;
    let (_, attempt) = dial(&world, &format!("{NAME}:7420"), addr).await;
    assert!(tls_passed(&attempt), "{attempt:?}");
}

#[tokio::test]
async fn a_ts_net_route_whose_server_cannot_prove_the_pinned_identity_is_refused() {
    let world = world(NAME);
    // A valid certificate for the name, but the answer is signed by another key.
    let addr = world.serve(&world.other_key).await;
    let (result, attempt) = dial(&world, &format!("{NAME}:7420"), addr).await;
    assert!(result.is_err());
    assert!(!tls_passed(&attempt), "{attempt:?}");
    let tls = attempt
        .stages
        .iter()
        .find(|r| r.stage == Stage::Tls)
        .and_then(|r| r.failure.as_ref())
        .expect("a TLS failure");
    assert!(tls.message.contains("pinned key"), "{}", tls.message);
}

#[tokio::test]
async fn a_certificate_for_another_name_is_refused() {
    let world = world("other.tail1234.ts.net");
    let addr = world.serve(&world.pinned_key).await;
    let (result, attempt) = dial(&world, &format!("{NAME}:7420"), addr).await;
    assert!(result.is_err());
    assert!(!tls_passed(&attempt), "{attempt:?}");
}

#[tokio::test]
async fn only_a_ts_net_name_may_use_a_ca_certificate() {
    let world = world("home.example.com");
    let addr = world.serve(&world.pinned_key).await;
    let (result, attempt) = dial(&world, "home.example.com:7420", addr).await;
    assert!(result.is_err());
    assert!(!tls_passed(&attempt), "{attempt:?}");
}

#[test]
fn a_proof_for_another_certificate_is_refused() {
    let world = world(NAME);
    let pin: [u8; 32] = {
        let mut pin = [0u8; 32];
        pin.copy_from_slice(&sha2::Sha256::digest(&world.leaf_der));
        pin
    };
    let proof = IdentityProof {
        certificate: to_hex(&world.pinned_der),
        signature: String::new(),
    };
    let err = identity::verify(&pin, b"nonce", &proof).expect_err("wrong certificate");
    assert!(err.contains("pinned fingerprint"), "{err}");
}
