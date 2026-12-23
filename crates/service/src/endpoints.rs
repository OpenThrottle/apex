//! The addresses phones are told to use (plan 01a2a1cb, R6 and R7): every LAN address of this
//! machine, its Tailscale addresses and MagicDNS name when Tailscale is up, and whatever the user
//! typed. The list is worked out when asked, not once at start, so a phone that asks again after
//! this Mac moved networks, or after Tailscale came up, hears the new addresses.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use ot_api::{
    Endpoint, EndpointKind, TailscaleState, TailscaleStatus, check_advertise, ordered_endpoints,
};

/// Where Tailscale's command line tool is on macOS when it is the App Store or standalone app.
const MACOS_APP_CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
/// How long `tailscale status` may take before it counts as not answering.
const STATUS_TIMEOUT: Duration = Duration::from_secs(3);

/// The `tailscale` command: on `PATH`, else the macOS app's.
pub(crate) fn tailscale_cli() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("tailscale"))
            .find(|candidate| candidate.is_file())
    });
    on_path.or_else(|| {
        let app = PathBuf::from(MACOS_APP_CLI);
        (cfg!(target_os = "macos") && app.is_file()).then_some(app)
    })
}

/// Tailscale on this machine, from `tailscale status --json`.
pub(crate) async fn tailscale_status() -> TailscaleStatus {
    let Some(cli) = tailscale_cli() else {
        return TailscaleStatus::of(TailscaleState::NotInstalled);
    };
    let run = tokio::process::Command::new(cli)
        .args(["status", "--json"])
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .output();
    match tokio::time::timeout(STATUS_TIMEOUT, run).await {
        // A stopped or logged-out tailscaled still prints its state as JSON, with a failing exit.
        Ok(Ok(output)) => parse_status(&String::from_utf8_lossy(&output.stdout)),
        _ => TailscaleStatus::of(TailscaleState::Unknown),
    }
}

/// Read `tailscale status --json`.
pub(crate) fn parse_status(json: &str) -> TailscaleStatus {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return TailscaleStatus::of(TailscaleState::Unknown);
    };
    let state = match value.get("BackendState").and_then(|s| s.as_str()) {
        Some("Running") => TailscaleState::Up,
        Some("NeedsLogin" | "NeedsMachineAuth" | "NoState") => TailscaleState::LoggedOut,
        Some("Stopped") => TailscaleState::Stopped,
        _ => return TailscaleStatus::of(TailscaleState::Unknown),
    };
    if state != TailscaleState::Up {
        return TailscaleStatus::of(state);
    }
    let me = value.get("Self");
    let ips = value
        .get("TailscaleIPs")
        .or_else(|| me.and_then(|me| me.get("TailscaleIPs")))
        .and_then(|ips| ips.as_array())
        .into_iter()
        .flatten()
        .filter_map(|ip| ip.as_str()?.parse::<Ipv4Addr>().ok())
        .map(|ip| ip.to_string())
        .collect();
    let dns_name = me
        .and_then(|me| me.get("DNSName"))
        .and_then(|name| name.as_str())
        .map(|name| name.trim_end_matches('.').to_owned())
        .filter(|name| !name.is_empty());
    // `CertDomains` lists the names the tailnet can get a certificate for: empty while HTTPS is
    // not enabled in the admin console.
    let https_name = value
        .get("CertDomains")
        .and_then(|domains| domains.as_array())
        .and_then(|domains| domains.iter().find_map(|d| d.as_str()))
        .map(|name| name.trim_end_matches('.').to_owned())
        .filter(|name| !name.is_empty());
    let https_off = https_name.is_none().then(|| {
        "HTTPS is not enabled for your tailnet (turn it on in the Tailscale admin console, DNS page)"
            .to_owned()
    });
    TailscaleStatus {
        state,
        dns_name,
        ips,
        https_name,
        https_off,
    }
}

/// A network interface's address, with the interface's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: String,
    pub(crate) ip: IpAddr,
}

/// The addresses of this machine's interfaces. Empty where they cannot be listed.
#[cfg(unix)]
pub(crate) fn interfaces() -> Vec<Interface> {
    let Ok(addresses) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    addresses
        .filter_map(|entry| {
            let storage = entry.address?;
            let ip = if let Some(v4) = storage.as_sockaddr_in() {
                IpAddr::V4(v4.ip())
            } else {
                IpAddr::V6(storage.as_sockaddr_in6()?.ip())
            };
            Some(Interface {
                name: entry.interface_name,
                ip,
            })
        })
        .collect()
}

#[cfg(not(unix))]
pub(crate) fn interfaces() -> Vec<Interface> {
    Vec::new()
}

/// The address of the interface that routes to the internet, if any. Connecting a UDP socket sends
/// nothing; it only makes the OS pick a source address.
fn primary_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// The kind of an interface address worth advertising, or `None` for one that is not (loopback,
/// link-local, public).
fn interface_kind(interface: &Interface) -> Option<EndpointKind> {
    let ip = interface.ip;
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let by_address = EndpointKind::of_address(&format!("{ip}:0"));
    let link_local = match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.segments()[0] & 0xffc0 == 0xfe80,
    };
    if link_local {
        return None;
    }
    match by_address {
        EndpointKind::Tailscale => Some(EndpointKind::Tailscale),
        // A tunnel interface's private address is a VPN's, not the local network's.
        EndpointKind::Lan if is_tunnel(&interface.name) => Some(EndpointKind::Vpn),
        EndpointKind::Lan => Some(EndpointKind::Lan),
        // A public address on an interface is never advertised unless the user typed it.
        _ => None,
    }
}

fn is_tunnel(name: &str) -> bool {
    ["utun", "tun", "tap", "wg", "ppp", "ipsec"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Put the pieces together: pure, so a test can give it canned interfaces and a canned Tailscale.
///
/// A listener bound to one address is advertised as that address, plus what the user typed. One
/// bound to every address is advertised at each LAN address of this machine, its Tailscale
/// addresses and MagicDNS name, and what the user typed first.
pub(crate) fn compose(
    bound: SocketAddr,
    typed: &[String],
    interfaces: &[Interface],
    primary: Option<IpAddr>,
    tailscale: &TailscaleStatus,
) -> Vec<Endpoint> {
    let port = bound.port();
    let mut found: Vec<Endpoint> = typed
        .iter()
        .map(|address| Endpoint {
            kind: EndpointKind::of_address(address),
            address: address.clone(),
            https: false,
        })
        .collect();
    if !bound.ip().is_unspecified() {
        if typed.is_empty() {
            found.push(Endpoint {
                kind: EndpointKind::of_address(&bound.to_string()),
                address: bound.to_string(),
                https: false,
            });
        }
        return dedupe(found);
    }
    let mut auto: Vec<Endpoint> = interfaces
        .iter()
        .filter_map(|interface| {
            Some(Endpoint {
                kind: interface_kind(interface)?,
                address: SocketAddr::new(interface.ip, port).to_string(),
                https: false,
            })
        })
        .collect();
    if auto.is_empty()
        && let Some(ip) = primary
    {
        auto.push(Endpoint {
            kind: EndpointKind::of_address(&format!("{ip}:0")),
            address: SocketAddr::new(ip, port).to_string(),
            https: false,
        });
    }
    if tailscale.state == TailscaleState::Up {
        for ip in &tailscale.ips {
            auto.push(Endpoint {
                kind: EndpointKind::Tailscale,
                address: format!("{ip}:{port}"),
                https: false,
            });
        }
        if let Some(name) = &tailscale.dns_name {
            auto.push(Endpoint {
                kind: EndpointKind::Tailscale,
                address: format!("{name}:{port}"),
                // Only when a certificate for exactly this name is held.
                https: tailscale.https_name.as_deref() == Some(name.as_str()),
            });
        }
    }
    found.extend(ordered_endpoints(auto));
    if found.is_empty() {
        found.push(Endpoint {
            kind: EndpointKind::of_address(&bound.to_string()),
            address: bound.to_string(),
            https: false,
        });
    }
    dedupe(found)
}

/// Drop repeats of an address, keeping the first.
fn dedupe(found: Vec<Endpoint>) -> Vec<Endpoint> {
    let mut seen = std::collections::HashSet::new();
    found
        .into_iter()
        .filter(|endpoint| seen.insert(endpoint.address.clone()))
        .collect()
}

/// The endpoints to advertise now, for a listener bound to `bound`.
pub(crate) async fn advertised(
    bound: SocketAddr,
    typed: &[String],
    certs: &crate::tls::TailscaleCerts,
) -> Vec<Endpoint> {
    // Only a listener on every address has anything to find.
    let tailscale = if bound.ip().is_unspecified() {
        let mut status = tailscale_status().await;
        certs.overlay(&mut status);
        status
    } else {
        TailscaleStatus::of(TailscaleState::Unknown)
    };
    advertised_with(bound, typed, &tailscale)
}

/// [`advertised`], given Tailscale's status already looked up.
pub(crate) fn advertised_with(
    bound: SocketAddr,
    typed: &[String],
    tailscale: &TailscaleStatus,
) -> Vec<Endpoint> {
    let interfaces = if bound.ip().is_unspecified() {
        interfaces()
    } else {
        Vec::new()
    };
    let typed: Vec<String> = typed
        .iter()
        .filter(|address| check_advertise(address).is_ok())
        .cloned()
        .collect();
    compose(bound, &typed, &interfaces, primary_address(), tailscale)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: &str = r#"{
        "Version": "1.80.0",
        "BackendState": "Running",
        "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"],
        "Self": {
            "DNSName": "studio.tail1234.ts.net.",
            "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"]
        }
    }"#;

    fn iface(name: &str, ip: &str) -> Interface {
        Interface {
            name: name.to_owned(),
            ip: ip.parse().expect("an address"),
        }
    }

    fn all(port: u16) -> SocketAddr {
        SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port)
    }

    #[test]
    fn tailscale_status_gives_the_tailnet_addresses_and_name() {
        let status = parse_status(UP);
        assert_eq!(status.state, TailscaleState::Up);
        assert_eq!(status.ips, ["100.101.102.103"]);
        assert_eq!(status.dns_name.as_deref(), Some("studio.tail1234.ts.net"));
    }

    #[test]
    fn tailscale_that_is_not_up_is_a_state_not_an_error() {
        let logged_out = parse_status(r#"{"BackendState":"NeedsLogin"}"#);
        assert_eq!(logged_out.state, TailscaleState::LoggedOut);
        let stopped = parse_status(r#"{"BackendState":"Stopped"}"#);
        assert_eq!(stopped.state, TailscaleState::Stopped);
        assert_eq!(parse_status("not json").state, TailscaleState::Unknown);
    }

    #[test]
    fn tailscale_is_advertised_without_a_typed_address() {
        let list = compose(
            all(7420),
            &[],
            &[
                iface("lo0", "127.0.0.1"),
                iface("en0", "192.168.1.20"),
                iface("en1", "10.0.0.7"),
                iface("utun4", "100.101.102.103"),
                iface("utun5", "172.16.0.9"),
                iface("en0", "169.254.3.4"),
                iface("en2", "203.0.113.5"),
            ],
            None,
            &parse_status(UP),
        );
        let shown: Vec<_> = list
            .iter()
            .map(|e| (e.kind.as_str(), e.address.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("lan", "192.168.1.20:7420"),
                ("lan", "10.0.0.7:7420"),
                ("tailscale", "100.101.102.103:7420"),
                ("tailscale", "studio.tail1234.ts.net:7420"),
                ("vpn", "172.16.0.9:7420"),
            ]
        );
    }

    #[test]
    fn a_typed_address_comes_first_and_public_only_when_typed() {
        let list = compose(
            all(7420),
            &["home.example.com:7420".to_owned()],
            &[iface("en0", "192.168.1.20")],
            None,
            &TailscaleStatus::of(TailscaleState::NotInstalled),
        );
        assert_eq!(list[0].address, "home.example.com:7420");
        assert_eq!(list[0].kind, EndpointKind::Public);
        assert_eq!(list[1].kind, EndpointKind::Lan);
        assert!(
            list.iter()
                .filter(|e| e.kind == EndpointKind::Public)
                .count()
                == 1
        );
    }

    #[test]
    fn a_listener_on_one_address_is_that_address() {
        let bound: SocketAddr = "127.0.0.1:7420".parse().expect("an address");
        let list = compose(
            bound,
            &[],
            &[iface("en0", "192.168.1.20")],
            None,
            &parse_status(UP),
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, "127.0.0.1:7420");
    }
}
