//! Which engine draws a browser-pane tab (plan 01a27bad).
//!
//! A tab is **native** when its address's host is on this machine (`localhost`, `*.localhost`, a
//! loopback address, or the host's own name) and the client runs on the same machine as otd: the
//! app draws it in the system webview, crisp and with no lag, but without the profile's sign-ins.
//! Every other tab is **streamed** from otd's dedicated, signed-in browser profile.
//!
//! A paired client (a phone, a desktop reaching another machine's otd) cannot load the host's
//! `localhost` itself: `localhost` there is the client. With the preview tunnel
//! ([`EngineHost::tunneled`], `ot_client::open_preview_tunnel`) it still draws a local plain
//! `http://` tab natively, loading it through otd; an `https://` one stays streamed, as the tunnel
//! speaks plain HTTP to the dev server.
//!
//! The rule is pure so the pane model can apply it on every address change: typing a public
//! address into a native tab moves it to the streamed engine, and the reverse moves it back.

use std::net::IpAddr;

/// The engine that draws a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrowserEngine {
    /// The system webview in the app (WKWebView, WebView2, WebKitGTK). No profile sign-ins.
    Native,
    /// Frames streamed from otd's dedicated browser profile, with its sign-ins.
    Streamed,
}

impl BrowserEngine {
    /// The short mark the address bar shows, so the user knows which sign-ins a tab has.
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Local",
            Self::Streamed => "Signed-in profile",
        }
    }

    /// The mark's tooltip: what the engine means for the page.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Native => {
                "Drawn by this app's own webview. Sign-ins from the browser profile do not apply."
            }
            Self::Streamed => "Streamed from the dedicated browser profile, with its sign-ins.",
        }
    }
}

/// What the rule needs to know about where the client runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineHost {
    /// The client runs on the same machine as otd (the desktop app on a local daemon).
    pub same_machine: bool,
    /// The client is paired over the network and draws the host's local pages natively through
    /// otd's preview tunnel. Never set with `same_machine`: a local client loads `localhost`
    /// directly.
    pub tunnel: bool,
    /// That machine's own name (for example `studio` or `studio.local`), when known.
    pub host_name: Option<String>,
}

impl EngineHost {
    /// A client on otd's machine, whose name is `host_name`.
    pub fn local(host_name: Option<String>) -> Self {
        Self {
            same_machine: true,
            tunnel: false,
            host_name,
        }
    }

    /// A paired client on another machine whose webview loads the host's local pages through
    /// otd's preview tunnel.
    pub fn tunneled() -> Self {
        Self {
            tunnel: true,
            ..Self::default()
        }
    }

    /// Whether a native tab of this client loads through the preview tunnel.
    pub const fn via_tunnel(&self) -> bool {
        self.tunnel && !self.same_machine
    }

    /// Whether this client may draw a tab natively at all.
    pub const fn draws_natively(&self) -> bool {
        self.same_machine || self.tunnel
    }

    /// The mark's tooltip for a tab drawn by `engine` on this client.
    pub fn detail(&self, engine: BrowserEngine) -> &'static str {
        match engine {
            BrowserEngine::Native if self.via_tunnel() => {
                "Drawn by this device's own webview, from the host through its preview tunnel. \
                 Sign-ins from the browser profile do not apply."
            }
            _ => engine.detail(),
        }
    }

    /// A client on another machine (a paired phone, a remote daemon).
    pub fn remote() -> Self {
        Self::default()
    }

    /// The engine for a tab on `url`. Not an http or https address, or not a local host: streamed.
    pub fn engine_for(&self, url: &str) -> BrowserEngine {
        let local =
            url_host(url).is_some_and(|host| is_local_host(host, self.host_name.as_deref()));
        let local = if self.same_machine {
            local
        } else {
            // Through the tunnel: plain http only.
            self.tunnel && local && ot_client::http_host_port(url).is_some()
        };
        if local {
            BrowserEngine::Native
        } else {
            BrowserEngine::Streamed
        }
    }

    /// The engine a tab drawn by `current` moves to when its address becomes `url`, or `None`
    /// when it stays where it is.
    pub fn switch(&self, current: BrowserEngine, url: &str) -> Option<BrowserEngine> {
        let next = self.engine_for(url);
        (next != current).then_some(next)
    }
}

/// The host of an http or https `url`, without user info, port or IPv6 brackets. Anything else
/// (no scheme, `file:`, `about:`, an empty host): `None`.
pub fn url_host(url: &str) -> Option<&str> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once(']')?.0,
        None => authority.split(':').next().unwrap_or_default(),
    };
    (!host.is_empty()).then_some(host)
}

/// Whether `host` (no port, no brackets) is this machine: `localhost`, a `*.localhost` name, a
/// loopback or unspecified address (`127.0.0.0/8`, `::1`, `0.0.0.0`, `::`, or IPv4-mapped forms of
/// them), or `own_name`, with or without `.local`. Case and a trailing dot do not matter.
pub fn is_local_host(host: &str, own_name: Option<&str>) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_this_machine(ip);
    }
    own_name
        .map(|name| name.trim_end_matches('.').to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .is_some_and(|name| bare_name(&host) == bare_name(&name) && !bare_name(&host).is_empty())
}

/// `ip` reaches this machine: loopback, or the unspecified address dev servers print.
fn is_this_machine(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
    }
}

/// `name` without a `.local` (mDNS) suffix, so `studio` and `studio.local` match.
fn bare_name(name: &str) -> &str {
    name.strip_suffix(".local").unwrap_or(name)
}

#[cfg(test)]
mod tests;
