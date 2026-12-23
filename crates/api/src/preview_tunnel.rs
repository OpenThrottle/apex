//! The preview tunnel (plan 01a27bad): how a paired client loads a dev server on the daemon's
//! machine in its own webview instead of a stream.
//!
//! The client opens a TCP+TLS connection to otd, as for the API, and sends one HTTP/1.1 request
//! to [`TUNNEL_PATH`] with its device token, the browser tab it is for ([`TUNNEL_TAB_HEADER`]),
//! the port on the daemon's machine ([`TUNNEL_PORT_HEADER`]) and `Upgrade: ot-tunnel`
//! ([`TUNNEL_PROTOCOL`]). otd answers `101 Switching Protocols` when the port is one the tab's
//! thread may reach, and otherwise refuses with a plain-text reason (403, 400). After the 101 the
//! connection carries plain HTTP/1.1, as a browser speaks it to a server: otd proxies each request,
//! a WebSocket upgrade included, to `127.0.0.1:<port>` with `Host` and `Origin` rewritten to the
//! address the user opened.

/// The path of a tunnel's upgrade request on otd's TCP listener.
pub const TUNNEL_PATH: &str = "/tunnel";
/// The `Upgrade` protocol a tunnel asks for.
pub const TUNNEL_PROTOCOL: &str = "ot-tunnel";
/// The browser tab (its id) whose page the tunnel serves.
pub const TUNNEL_TAB_HEADER: &str = "x-ot-tunnel-tab";
/// The port on the daemon's machine the tunnel reaches.
pub const TUNNEL_PORT_HEADER: &str = "x-ot-tunnel-port";
/// A port forward (plan 01a2a1cb, R14) instead of a tab's tunnel: the request names no tab, and
/// this header holds the thread (its id) whose printed dev servers the port may be one of, or
/// `any`. A detected dev server needs the `operate` scope, any other port `terminal`.
pub const TUNNEL_FORWARD_HEADER: &str = "x-ot-tunnel-forward";

/// The host and port of a plain `http://` address, the only kind a tunnel carries: the host as
/// written (lower-cased, an IPv6 address without its brackets), the port as written or 80.
/// `https://`, any other scheme, a missing host or a bad port: `None`.
#[must_use]
pub fn http_host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    if host.is_empty() {
        return None;
    }
    let port = match port {
        None | Some("") => 80,
        Some(port) => port.parse::<u16>().ok().filter(|port| *port != 0)?,
    };
    Some((host.to_ascii_lowercase(), port))
}

#[cfg(test)]
mod tests {
    use super::http_host_port;

    #[test]
    fn only_plain_http_addresses_have_a_host_and_port() {
        let host_port = |host: &str, port| Some((host.to_owned(), port));
        for (url, want) in [
            ("http://localhost:5173/", host_port("localhost", 5173)),
            ("http://LOCALHOST:5173", host_port("localhost", 5173)),
            ("http://localhost/", host_port("localhost", 80)),
            ("http://localhost:/a", host_port("localhost", 80)),
            ("http://127.0.0.1:3000/x?y#z", host_port("127.0.0.1", 3000)),
            ("http://[::1]:4000/", host_port("::1", 4000)),
            (
                "http://app.localhost:1355",
                host_port("app.localhost", 1355),
            ),
            (
                "http://user:pw@localhost:8080/",
                host_port("localhost", 8080),
            ),
            ("https://localhost:5173/", None),
            ("ws://localhost:5173/", None),
            ("localhost:5173", None),
            ("http://:5173/", None),
            ("http://localhost:0/", None),
            ("http://localhost:70000/", None),
            ("http://localhost:abc/", None),
        ] {
            assert_eq!(http_host_port(url), want, "{url}");
        }
    }
}
