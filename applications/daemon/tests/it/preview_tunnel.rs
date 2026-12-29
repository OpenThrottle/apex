//! The preview tunnel (plan 01a27bad), against a real `otd`: a paired phone reaches a dev server
//! its thread showed, with `Host` and `Origin` rewritten, a WebSocket upgrade included, and is
//! refused any other port.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context as _;

use crate::common::{Daemon, Timing};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository};
use ot_client::{OtApiClient, TunnelEndpoint, open_preview_tunnel};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

/// A dev server on a loopback port that answers each request with the `Host` and `Origin` it
/// received, and switches a WebSocket-style upgrade to echoing bytes. `seen` is set by any
/// connection.
async fn dev_server() -> anyhow::Result<(u16, Arc<AtomicBool>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            flag.store(true, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(head) = read_head(&mut stream).await else {
                    return;
                };
                let header = |name: &str| {
                    head.lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case(name)
                                .then(|| value.trim().to_owned())
                        })
                        .unwrap_or_default()
                };
                if header("upgrade").eq_ignore_ascii_case("websocket") {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                              Connection: Upgrade\r\n\r\n",
                        )
                        .await;
                    let (mut read, mut write) = stream.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                    return;
                }
                let body = format!("host={} origin={}", header("host"), header("origin"));
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    Ok((port, seen))
}

async fn read_head(stream: &mut TcpStream) -> anyhow::Result<String> {
    let mut buf = Vec::new();
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut chunk = [0_u8; 1024];
        let n = stream.read(&mut chunk).await?;
        anyhow::ensure!(n > 0, "closed before the head ended");
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// A GET through the tunnel at `local`, as a webview on the phone sends it; the whole answer.
async fn get(local: std::net::SocketAddr) -> anyhow::Result<String> {
    let mut stream = TcpStream::connect(local).await?;
    stream
        .write_all(
            format!(
                "GET /page HTTP/1.1\r\nHost: {local}\r\nOrigin: http://{local}\r\n\
                 Connection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await?;
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_string(&mut answer)).await??;
    Ok(answer)
}

#[tokio::test]
async fn a_phone_reaches_its_threads_dev_server_and_no_other_port() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let phone = otd.pair("phone").await?;
    let (allowed, _) = dev_server().await?;
    let (other, other_seen) = dev_server().await?;

    let repository = local
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = local
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = local
        .chat_create(None, None, None, None, None, Some(vec![checkout.id]), None)
        .await?;
    let tab = local
        .browser_tabs_open(chat.id, format!("http://localhost:{allowed}/"))
        .await?;
    let endpoint = TunnelEndpoint {
        addresses: vec![otd.tcp.to_string()],
        fingerprint: otd.fingerprint.clone(),
        token: phone.token.clone(),
    };

    // The tab's own port: the dev server sees the address the user opened, not the phone's.
    let tunnel = open_preview_tunnel(&endpoint, tab.id, allowed).await?;
    let answer = get(tunnel.local()).await.context("the allowed port")?;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        answer.ends_with(&format!(
            "host=localhost:{allowed} origin=http://localhost:{allowed}"
        )),
        "{answer}"
    );

    // A WebSocket upgrade (hot reload) passes through and carries bytes both ways.
    let mut socket = TcpStream::connect(tunnel.local()).await?;
    socket
        .write_all(
            b"GET /hmr HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
        )
        .await?;
    let head = tokio::time::timeout(Duration::from_secs(20), read_head(&mut socket))
        .await?
        .context("the upgrade's answer")?;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    socket.write_all(b"ping").await?;
    let mut echoed = [0_u8; 4];
    tokio::time::timeout(Duration::from_secs(20), socket.read_exact(&mut echoed)).await??;
    assert_eq!(&echoed, b"ping");

    // A port the thread never showed: refused, and the server there is never reached.
    let refused_tunnel = open_preview_tunnel(&endpoint, tab.id, other).await?;
    let refused = get(refused_tunnel.local())
        .await
        .context("a port not allowed")?;
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    assert!(refused.contains(&format!("Port {other}")), "{refused}");
    assert!(!other_seen.load(Ordering::SeqCst));

    // Once the thread opens it in its pane, the same port is allowed.
    local
        .browser_tabs_open(chat.id, format!("http://127.0.0.1:{other}/"))
        .await?;
    let now = get(refused_tunnel.local())
        .await
        .context("the port once opened")?;
    assert!(now.starts_with("HTTP/1.1 200"), "{now}");

    // Without a valid device token nothing gets through.
    let stranger = TunnelEndpoint {
        token: "not.a-token".to_owned(),
        ..endpoint.clone()
    };
    let unauthorized = open_preview_tunnel(&stranger, tab.id, allowed).await?;
    let answer = get(unauthorized.local()).await.context("a bad token")?;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    Ok(())
}

/// A port forward (plan 01a2a1cb, R14): a device with `terminal` reaches any loopback port from
/// outside the app, a Standard device is refused a port its thread did not print, and stopping the
/// forward closes its listener.
#[tokio::test]
async fn a_forwarded_port_answers_outside_the_app_and_needs_terminal() -> anyhow::Result<()> {
    use ot_client::domain::DevicePreset;
    use ot_client::open_port_forward;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let (port, _) = dev_server().await?;
    let endpoint = |token: &str| TunnelEndpoint {
        addresses: vec![otd.tcp.to_string()],
        fingerprint: otd.fingerprint.clone(),
        token: token.to_owned(),
    };

    // A Full device: the forward answers a plain HTTP client on this machine.
    let full = otd.pair("laptop").await?;
    let forward = open_port_forward(&endpoint(&full.token), None, port).await?;
    let answer = get(forward.local()).await.context("the forwarded port")?;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        answer.ends_with(&format!(
            "host=localhost:{port} origin=http://localhost:{port}"
        )),
        "{answer}"
    );

    // Stopping it closes the listener.
    let address = forward.local();
    drop(forward);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(address).await.is_err());

    // A Standard device has no `terminal`: a port its thread did not print is refused, and the
    // server there is never reached.
    let (other, other_seen) = dev_server().await?;
    let invite = local
        .pairing_begin(Some(DevicePreset::Standard.scopes()))
        .await?;
    let standard = otd.complete(&invite.payload, "tablet").await?;
    let refused = open_port_forward(&endpoint(&standard.token), None, other)
        .await
        .err()
        .context("a Standard device forwarded a port its thread did not print")?;
    assert!(refused.to_string().contains("`terminal`"), "{refused}");
    assert!(!other_seen.load(Ordering::SeqCst));
    Ok(())
}
