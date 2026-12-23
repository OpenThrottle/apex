//! The addresses a client can reach this daemon at, each with the kind of route it is (plan
//! 01a2a1cb, R6 and R7). `endpoints.get` serves them, and a paired client refreshes its stored
//! list from it on every connect, so a phone that left home keeps working without pairing again.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// What sort of route an address is. The order is the order a client prefers them in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndpointKind {
    /// A private address on the local network.
    Lan,
    /// A Tailscale address or MagicDNS name.
    Tailscale,
    /// Another private address, such as a VPN's.
    Vpn,
    /// An address the user typed that is neither of the above. Never found automatically.
    Public,
    /// A host reached over SSH: the client opens a forward through the host's ControlMaster
    /// (`ssh://user@host:22?remote=7422`; plan 01a2a1cb, R9). Never advertised by a daemon.
    Ssh,
    /// The relay: `wss://<relay>/c/<account>`, a blind splice to the daemon's own outbound
    /// connection, with the same pinned TLS inside (plan 01a2a1cb, R2). The last resort.
    Relay,
}

impl EndpointKind {
    /// The word the pairing URL and the UI use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Vpn => "vpn",
            Self::Public => "public",
            Self::Ssh => "ssh",
            Self::Relay => "relay",
        }
    }

    /// The kind named `text`, if it is one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "lan" => Some(Self::Lan),
            "tailscale" => Some(Self::Tailscale),
            "vpn" => Some(Self::Vpn),
            "public" => Some(Self::Public),
            "ssh" => Some(Self::Ssh),
            "relay" => Some(Self::Relay),
            _ => None,
        }
    }

    /// The kind of a `host:port` address, from the host alone: what an address with no kind (an
    /// old pairing URL, one the user typed) is taken for.
    #[must_use]
    pub fn of_address(address: &str) -> Self {
        if address.starts_with("ssh://") {
            return Self::Ssh;
        }
        if address.starts_with("wss://") || address.starts_with("ws://") {
            return Self::Relay;
        }
        let host = address
            .rsplit_once(':')
            .map_or(address, |(host, _)| host)
            .trim_start_matches('[')
            .trim_end_matches(']');
        if host.ends_with(".ts.net") {
            return Self::Tailscale;
        }
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => of_v4(ip),
            Ok(IpAddr::V6(ip)) => of_v6(ip),
            Err(_) => {
                // A name: `.local` is the local network's, anything else is the user's own.
                if host.ends_with(".local") || !host.contains('.') {
                    Self::Lan
                } else {
                    Self::Public
                }
            }
        }
    }
}

fn of_v4(ip: Ipv4Addr) -> EndpointKind {
    let [a, b, ..] = ip.octets();
    if a == 100 && (64..128).contains(&b) {
        EndpointKind::Tailscale
    } else if ip.is_private() || ip.is_loopback() || ip.is_link_local() {
        EndpointKind::Lan
    } else {
        EndpointKind::Public
    }
}

fn of_v6(ip: Ipv6Addr) -> EndpointKind {
    let first = ip.segments()[0];
    if first == 0xfd7a && ip.segments()[1] == 0x115c {
        EndpointKind::Tailscale
    } else if ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 {
        EndpointKind::Lan
    } else {
        EndpointKind::Public
    }
}

/// One way to reach the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub kind: EndpointKind,
    /// `host:port`.
    pub address: String,
    /// The address is a MagicDNS name the daemon serves a real `ts.net` certificate for (R6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub https: bool,
}

/// `endpoints.get`: every address the daemon can be reached at right now, best route first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoints {
    pub endpoints: Vec<Endpoint>,
    /// The certificate fingerprint a client pins, while the daemon serves TCP.
    #[serde(default)]
    pub fingerprint: Option<String>,
}

impl Endpoints {
    /// The bare addresses, in order.
    #[must_use]
    pub fn addresses(&self) -> Vec<String> {
        self.endpoints.iter().map(|e| e.address.clone()).collect()
    }
}

/// Order `endpoints` by kind (the order a client prefers), keeping each kind's own order, and drop
/// repeats of an address.
#[must_use]
pub fn ordered(mut endpoints: Vec<Endpoint>) -> Vec<Endpoint> {
    let mut seen = std::collections::HashSet::new();
    endpoints.retain(|e| seen.insert(e.address.clone()));
    endpoints.sort_by_key(|e| e.kind);
    endpoints
}

/// Whether Tailscale is usable on the daemon's machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TailscaleState {
    /// No `tailscale` command was found.
    NotInstalled,
    /// Installed, but not signed in to a tailnet.
    LoggedOut,
    /// Signed in, but switched off.
    Stopped,
    /// Connected to a tailnet.
    Up,
    /// The command ran but its answer could not be read.
    Unknown,
}

/// What `tailscale status --json` said, as far as the daemon uses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatus {
    pub state: TailscaleState,
    /// This machine's MagicDNS name without the trailing dot, while up.
    #[serde(default)]
    pub dns_name: Option<String>,
    /// This machine's tailnet IPv4 addresses, while up.
    #[serde(default)]
    pub ips: Vec<String>,
    /// The name the tailnet's HTTPS certificate is for, when HTTPS is on and a certificate is held.
    #[serde(default)]
    pub https_name: Option<String>,
    /// Why Tailscale HTTPS is off while Tailscale is up: not enabled on the tailnet, or the
    /// certificate could not be fetched.
    #[serde(default)]
    pub https_off: Option<String>,
}

impl TailscaleStatus {
    #[must_use]
    pub fn of(state: TailscaleState) -> Self {
        Self {
            state,
            dns_name: None,
            ips: Vec::new(),
            https_name: None,
            https_off: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_classified_by_its_host() {
        let kind = EndpointKind::of_address;
        assert_eq!(kind("192.168.1.20:7420"), EndpointKind::Lan);
        assert_eq!(kind("10.0.0.5:7420"), EndpointKind::Lan);
        assert_eq!(kind("100.101.102.103:7420"), EndpointKind::Tailscale);
        assert_eq!(kind("mac.tail1234.ts.net:7420"), EndpointKind::Tailscale);
        assert_eq!(kind("[fd7a:115c:a1e0::1]:7420"), EndpointKind::Tailscale);
        assert_eq!(kind("mac.local:7420"), EndpointKind::Lan);
        assert_eq!(kind("home.example.com:7420"), EndpointKind::Public);
        assert_eq!(kind("203.0.113.9:7420"), EndpointKind::Public);
        assert_eq!(kind("wss://relay.example.com/c/ab12"), EndpointKind::Relay);
    }

    #[test]
    fn endpoints_are_ordered_by_kind_without_repeats() {
        let e = |kind, address: &str| Endpoint {
            kind,
            address: address.to_owned(),
            https: false,
        };
        let list = ordered(vec![
            e(EndpointKind::Public, "x.example:1"),
            e(EndpointKind::Tailscale, "100.1.1.1:1"),
            e(EndpointKind::Lan, "192.168.1.2:1"),
            e(EndpointKind::Lan, "192.168.1.2:1"),
        ]);
        let kinds: Vec<_> = list.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                EndpointKind::Lan,
                EndpointKind::Tailscale,
                EndpointKind::Public
            ]
        );
    }
}
