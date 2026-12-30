//! Whether an action's preview URL answers yet (plan 01a2bf50, decision 15): after `actions.run`,
//! otd tries the URL's port until something listens there, so the app opens the page and not a
//! connection error. Only an address on this machine is tried.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::time::Instant;
use url::{Host, Url};

/// How long between two tries.
const INTERVAL: Duration = Duration::from_millis(250);
/// How long one try may take.
const TRY: Duration = Duration::from_secs(1);

const LOOPBACKS: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// Where to try `url` when its host is this machine (`localhost`, a `*.localhost` name, a loopback
/// address, or an unspecified one such as `0.0.0.0`); `None` for any other host.
pub(crate) fn loopback(url: &str) -> Option<Vec<SocketAddr>> {
    let url = Url::parse(url.trim()).ok()?;
    let port = url.port_or_known_default()?;
    let hosts = match url.host()? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if name != "localhost" && !name.ends_with(".localhost") {
                return None;
            }
            LOOPBACKS.to_vec()
        }
        Host::Ipv4(ip) if ip.is_unspecified() => LOOPBACKS.to_vec(),
        Host::Ipv6(ip) if ip.is_unspecified() => LOOPBACKS.to_vec(),
        Host::Ipv4(ip) if ip.is_loopback() => vec![IpAddr::V4(ip)],
        Host::Ipv6(ip) if ip.is_loopback() => vec![IpAddr::V6(ip)],
        Host::Ipv4(_) | Host::Ipv6(_) => return None,
    };
    Some(
        hosts
            .into_iter()
            .map(|host| SocketAddr::new(host, port))
            .collect(),
    )
}

/// Try `addresses` until one accepts a connection (true), `wait` is over or `goes_on` says there
/// is nothing to wait for any more (false).
pub(crate) async fn answers(
    addresses: &[SocketAddr],
    wait: Duration,
    goes_on: impl Fn() -> bool,
) -> bool {
    let deadline = Instant::now() + wait;
    while goes_on() {
        for address in addresses {
            if matches!(
                tokio::time::timeout(TRY, TcpStream::connect(address)).await,
                Ok(Ok(_))
            ) {
                // A server that could not take its port fails while another one answers there.
                return goes_on();
            }
        }
        if Instant::now() + INTERVAL > deadline {
            return false;
        }
        tokio::time::sleep(INTERVAL).await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_on_this_machine_are_tried() {
        let tried = |url: &str| {
            loopback(url).map(|all| all.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        let both = |port: u16| Some(vec![format!("127.0.0.1:{port}"), format!("[::1]:{port}")]);
        assert_eq!(tried("http://localhost:3000/app?x#y"), both(3000));
        assert_eq!(tried("HTTP://App.Localhost:1355"), both(1355));
        assert_eq!(tried("http://0.0.0.0:8000"), both(8000));
        assert_eq!(tried("http://localhost"), both(80));
        assert_eq!(tried("https://user@localhost/"), both(443));
        assert_eq!(
            tried("http://127.0.0.2:81"),
            Some(vec!["127.0.0.2:81".to_owned()])
        );
        assert_eq!(tried("http://[::1]:82"), Some(vec!["[::1]:82".to_owned()]));
        for elsewhere in [
            "https://example.com",
            "http://192.168.1.4:3000",
            "http://localhost.example.com",
            "not a url",
        ] {
            assert_eq!(tried(elsewhere), None, "{elsewhere}");
        }
    }

    #[tokio::test]
    async fn it_waits_for_the_port_and_gives_up_when_told_or_out_of_time() -> anyhow::Result<()> {
        // A port that was free a moment ago.
        let held = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = held.local_addr()?;
        drop(held);
        let wait = Duration::from_secs(20);
        assert!(!answers(&[address], Duration::from_millis(600), || true).await);
        assert!(!answers(&[address], wait, || false).await);

        let server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            tokio::net::TcpListener::bind(address).await
        });
        let started = Instant::now();
        assert!(answers(&[address], wait, || true).await);
        assert!(started.elapsed() >= Duration::from_millis(500));
        server.await??;
        Ok(())
    }
}
