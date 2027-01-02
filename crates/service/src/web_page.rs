//! Reading a web page as text, for the snapshot of a URL context item (plan 3ec070a7).

use std::error::Error as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use ot_api::domain::{CONTEXT_TEXT_MAX_BYTES, ContextCreator};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, CONTENT_ENCODING, CONTENT_TYPE};
use reqwest::redirect::Policy;
use url::{Host, Url};

/// The most one fetch may take, redirects and body included.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The most that is downloaded. A page's markup is often many times its text, so this is larger
/// than what a snapshot keeps.
const DOWNLOAD_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The column the text of an HTML page wraps at.
const WIDTH: usize = 100;

/// The most redirects one fetch follows, as [`ot_oauth::https_client`] does.
const MAX_REDIRECTS: usize = 5;

/// Ends a snapshot that was longer than the limit.
const CUT: &str = "\n\n[The page goes on; only its start is kept.]\n";

/// Why a page could not be read. The messages never repeat the URL, which may hold a token.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PageError {
    #[error("{0}")]
    Setup(String),
    #[error("it took more than {} seconds to answer", TIMEOUT.as_secs())]
    TimedOut,
    #[error("the request failed: {0}")]
    Request(String),
    #[error("the server answered {0}")]
    Status(reqwest::StatusCode),
    #[error("the page is larger than {} MB", DOWNLOAD_MAX_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("the page is too complex to read")]
    TooComplex,
    #[error("the server sent {0}, which is not text")]
    NotText(String),
    #[error("the page is not UTF-8 text")]
    NotUtf8,
    #[error("the page has no text (it may need a sign-in or JavaScript)")]
    Empty,
    #[error("{0}")]
    Blocked(Blocked),
}

/// An address a URL an agent added may not reach (plan 01a26736, decision 4): otd would fetch it
/// for the agent and hand back what it read, so a page could tell an agent of a service on this
/// Mac or its network.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{host} is {class} ({address}), which a URL an agent added may not reach")]
pub(crate) struct Blocked {
    /// The host as the URL or a redirect wrote it, or the name that resolved to `address`.
    host: String,
    address: IpAddr,
    class: &'static str,
}

/// Why `address` is not on the public internet, or `None` when it is. Only loopback, link-local,
/// private and unspecified addresses are named; any other address is the internet's.
fn non_public(address: IpAddr) -> Option<&'static str> {
    match address {
        IpAddr::V4(v4) => non_public_v4(v4),
        IpAddr::V6(v6) => non_public_v6(v6),
    }
}

/// Whether `address` is this computer or on a private network: where plain `http` may go.
pub(crate) fn is_near(address: IpAddr) -> bool {
    matches!(non_public(address), Some(LOOPBACK | PRIVATE))
}

const LOOPBACK: &str = "a loopback address";
const PRIVATE: &str = "a private address";

fn non_public_v4(address: Ipv4Addr) -> Option<&'static str> {
    let [first, second, ..] = address.octets();
    if address.is_loopback() {
        Some(LOOPBACK)
    } else if address.is_unspecified() || first == 0 {
        // A connection to 0.0.0.0 reaches this machine.
        Some("an unspecified address")
    } else if address.is_link_local() {
        Some("a link-local address")
    } else if address.is_private()
        // Shared address space (RFC 6598), a carrier's or a VPN's private network.
        || (first == 100 && (second & 0b1100_0000) == 64)
    {
        Some(PRIVATE)
    } else if address.is_broadcast() {
        Some("a broadcast address")
    } else {
        None
    }
}

fn non_public_v6(address: Ipv6Addr) -> Option<&'static str> {
    // An IPv4 address written as IPv6 (`::ffff:10.0.0.1`) or behind NAT64 (`64:ff9b::a00:1`)
    // is that IPv4 address.
    if let Some(v4) = address.to_ipv4_mapped() {
        return non_public_v4(v4);
    }
    let segments = address.segments();
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [.., high, low] = segments;
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        return non_public_v4(Ipv4Addr::new(a, b, c, d));
    }
    if address.is_loopback() {
        Some(LOOPBACK)
    } else if address.is_unspecified() {
        Some("an unspecified address")
    } else if address.is_unicast_link_local() {
        Some("a link-local address")
    } else if address.is_unique_local()
        // The retired site-local range, fec0::/10, which some networks still route.
        || (segments[0] & 0xffc0) == 0xfec0
    {
        Some(PRIVATE)
    } else {
        None
    }
}

/// Keeps a fetch to the public internet: every name is resolved here and each of its addresses
/// checked, the connection goes to those addresses and no others, and each redirect's target is
/// checked the same way.
#[derive(Debug, Default)]
struct Guard {
    /// Addresses a test treats as public, so that a local server can stand in for a site.
    exempt: Vec<IpAddr>,
    /// Names a test resolves without DNS.
    hosts: Vec<(String, IpAddr)>,
}

impl Guard {
    fn check(&self, host: &str, address: IpAddr) -> Result<(), Blocked> {
        if self.exempt.contains(&address) {
            return Ok(());
        }
        match non_public(address) {
            Some(class) => Err(Blocked {
                host: host.to_owned(),
                address,
                class,
            }),
            None => Ok(()),
        }
    }

    /// Check a URL whose host is an address. The connection to one never asks the resolver, so
    /// this is the only check it gets; a name is checked when it is resolved.
    fn check_literal(&self, url: &Url) -> Result<(), Blocked> {
        match url.host() {
            Some(Host::Ipv4(v4)) => self.check(&v4.to_string(), IpAddr::V4(v4)),
            Some(Host::Ipv6(v6)) => self.check(&format!("[{v6}]"), IpAddr::V6(v6)),
            Some(Host::Domain(_)) | None => Ok(()),
        }
    }

    async fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        let known: Vec<IpAddr> = self
            .hosts
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(host))
            .map(|(_, address)| *address)
            .collect();
        if !known.is_empty() {
            return Ok(known);
        }
        let found = tokio::net::lookup_host((host, 0)).await?;
        Ok(found.map(|socket| socket.ip()).collect())
    }
}

/// The resolver of a guarded client. A name is refused when any of its addresses is not public:
/// which one the connection would pick is not ours to know.
struct GuardedResolver(Arc<Guard>);

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = Arc::clone(&self.0);
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addresses = guard.lookup(&host).await?;
            for address in &addresses {
                guard.check(&host, *address)?;
            }
            // Port 0 becomes the URL's port, or the scheme's.
            let sockets: Vec<SocketAddr> = addresses
                .into_iter()
                .map(|address| SocketAddr::new(address, 0))
                .collect();
            Ok(Box::new(sockets.into_iter()) as Addrs)
        })
    }
}

/// The client a fetch uses: any address for the user's URL, only public ones behind `guard`.
fn client(guard: Option<&Arc<Guard>>) -> Result<reqwest::Client, PageError> {
    let setup = |err: &dyn std::fmt::Display| PageError::Setup(err.to_string());
    let builder = ot_oauth::https_client_builder(TIMEOUT).map_err(|err| setup(&err))?;
    let builder = match guard {
        None => builder,
        Some(guard) => {
            let redirects = Arc::clone(guard);
            builder
                // A proxy would resolve the name itself, out of the guard's sight.
                .no_proxy()
                .dns_resolver(Arc::new(GuardedResolver(Arc::clone(guard))))
                .redirect(Policy::custom(move |attempt| {
                    if attempt.previous().len() > MAX_REDIRECTS {
                        return attempt.error("too many redirects");
                    }
                    match redirects.check_literal(attempt.url()) {
                        Ok(()) => attempt.follow(),
                        Err(blocked) => attempt.error(blocked),
                    }
                }))
        }
    };
    builder.build().map_err(|err| setup(&err))
}

impl From<reqwest::Error> for PageError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            return Self::TimedOut;
        }
        let err = err.without_url();
        let mut cause = err.source();
        while let Some(inner) = cause {
            if let Some(blocked) = inner.downcast_ref::<Blocked>() {
                return Self::Blocked(blocked.clone());
            }
            cause = inner.source();
        }
        // The outermost message only says that the request failed; the cause says why.
        let mut cause = err.source();
        let mut message = err.to_string();
        while let Some(inner) = cause {
            message = inner.to_string();
            cause = inner.source();
        }
        Self::Request(message)
    }
}

/// Fetch the URL of an item `creator` made and give its text, at most
/// [`CONTEXT_TEXT_MAX_BYTES`] of it. An agent's URL reaches only the public internet; the user's
/// is not restricted.
pub(crate) async fn fetch_text(url: &str, creator: ContextCreator) -> Result<String, PageError> {
    let guard = creator.is_agent().then(|| Arc::new(Guard::default()));
    fetch(url, guard).await
}

async fn fetch(url: &str, guard: Option<Arc<Guard>>) -> Result<String, PageError> {
    let http = client(guard.as_ref())?;
    let parsed = Url::parse(url).map_err(|err| PageError::Request(err.to_string()))?;
    if let Some(guard) = &guard {
        guard.check_literal(&parsed).map_err(PageError::Blocked)?;
    }
    let mut response = http
        .get(parsed)
        .header(ACCEPT, "text/html, text/markdown, text/plain, */*;q=0.5")
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(PageError::Status(response.status()));
    }
    let header = |name| {
        let value = response.headers().get(name)?.to_str().ok()?;
        Some(value.trim().to_ascii_lowercase())
    };
    // None was asked for, and nothing here can undo one.
    if let Some(encoding) = header(CONTENT_ENCODING).filter(|value| value != "identity") {
        return Err(PageError::NotText(format!("{encoding} data")));
    }
    let mime = header(CONTENT_TYPE)
        .and_then(|value| value.split(';').next().map(|mime| mime.trim().to_owned()))
        .unwrap_or_default();
    if !is_text(&mime) {
        return Err(PageError::NotText(mime));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > DOWNLOAD_MAX_BYTES {
            return Err(PageError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    // Markup nested thousands deep takes minutes to lay out, so the caller stops waiting for it.
    let text = tokio::task::spawn_blocking(move || to_text(&mime, bytes));
    tokio::time::timeout(TIMEOUT, text)
        .await
        .map_err(|_| PageError::TooComplex)?
        .map_err(|err| PageError::Setup(err.to_string()))?
}

/// Whether a content type is worth reading. No type at all is: the bytes decide.
fn is_text(mime: &str) -> bool {
    mime.is_empty()
        || mime.starts_with("text/")
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
        || matches!(
            mime,
            "application/json" | "application/xml" | "application/yaml" | "application/x-yaml"
        )
}

fn is_html(mime: &str, text: &str) -> bool {
    match mime {
        "text/html" | "application/xhtml+xml" => true,
        "" => {
            let start: String = text.trim_start().chars().take(14).collect();
            let start = start.to_ascii_lowercase();
            start.starts_with("<!doctype html") || start.starts_with("<html")
        }
        _ => false,
    }
}

fn to_text(mime: &str, bytes: Vec<u8>) -> Result<String, PageError> {
    let text = String::from_utf8(bytes).map_err(|_| PageError::NotUtf8)?;
    let text = if is_html(mime, &text) {
        html2text::config::plain_no_decorate()
            .link_footnotes(false)
            .no_table_borders()
            .allow_width_overflow()
            .string_from_read(text.as_bytes(), WIDTH)
            .map_err(|err| PageError::Request(format!("reading the HTML: {err}")))?
    } else {
        text
    };
    let text = text.replace('\0', "");
    if text.trim().is_empty() {
        return Err(PageError::Empty);
    }
    Ok(cut(text))
}

/// `text`, or as much of its start as fits in the limit with [`CUT`] after it.
fn cut(mut text: String) -> String {
    if text.len() > CONTEXT_TEXT_MAX_BYTES {
        text.truncate(text.floor_char_boundary(CONTEXT_TEXT_MAX_BYTES - CUT.len()));
        text.push_str(CUT);
    }
    text
}

/// A local server for tests.
#[cfg(test)]
pub(crate) mod test_server {
    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    /// Answer every request on 127.0.0.1 with `response`, a whole HTTP/1.1 response.
    pub(crate) async fn serve(response: String) -> std::io::Result<SocketAddr> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let response = response.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.ends_with(b"\r\n\r\n") {
                        match stream.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Ok(address)
    }

    /// A page of plain text.
    pub(crate) fn page(text: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        )
    }

    /// A redirect to `location`.
    pub(crate) fn redirect(location: &str) -> String {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{page, redirect, serve};
    use super::*;

    const AGENT: ContextCreator = ContextCreator::Agent {
        plan_id: None,
        chat_id: None,
    };

    /// Addresses no URL an agent added may reach, as a URL writes them.
    const OFF_THE_INTERNET: [&str; 10] = [
        "127.0.0.1",
        "[::1]",
        "169.254.169.254",
        "[fe80::1]",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "[fd00::1]",
        "[::ffff:127.0.0.1]",
        "0.0.0.0",
    ];

    fn is_blocked<T: std::fmt::Debug>(result: &Result<T, PageError>) -> bool {
        matches!(result, Err(PageError::Blocked(_)))
    }

    #[test]
    fn addresses_off_the_internet_are_named() -> Result<(), std::net::AddrParseError> {
        for (address, class) in [
            ("127.0.0.1", "a loopback address"),
            ("127.8.9.10", "a loopback address"),
            ("::1", "a loopback address"),
            ("::ffff:127.0.0.1", "a loopback address"),
            ("169.254.169.254", "a link-local address"),
            ("fe80::1", "a link-local address"),
            ("10.1.2.3", "a private address"),
            ("172.16.0.1", "a private address"),
            ("172.31.255.255", "a private address"),
            ("192.168.1.1", "a private address"),
            ("100.64.0.1", "a private address"),
            ("fd12:3456::1", "a private address"),
            ("64:ff9b::c0a8:101", "a private address"),
            ("0.0.0.0", "an unspecified address"),
            ("::", "an unspecified address"),
        ] {
            assert_eq!(non_public(address.parse()?), Some(class), "{address}");
        }
        for address in [
            "93.184.215.14",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
        ] {
            assert_eq!(non_public(address.parse()?), None, "{address}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_agents_url_is_refused_off_the_internet() -> anyhow::Result<()> {
        let server = serve(page("hello")).await?;
        let port = server.port();
        let mut urls: Vec<String> = OFF_THE_INTERNET
            .iter()
            .map(|host| format!("http://{host}:{port}/"))
            .collect();
        // A name that resolves to one.
        urls.push(format!("http://localhost:{port}/"));
        for url in &urls {
            let fetched = fetch_text(url, AGENT).await;
            assert!(is_blocked(&fetched), "{url}: {fetched:?}");
        }
        let Err(PageError::Blocked(blocked)) = fetch_text(&urls[0], AGENT).await else {
            anyhow::bail!("not refused");
        };
        assert_eq!(
            blocked.to_string(),
            "127.0.0.1 is a loopback address (127.0.0.1), which a URL an agent added may not reach"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_users_url_is_not_restricted() -> anyhow::Result<()> {
        let server = serve(page("hello")).await?;
        let port = server.port();
        for url in [
            format!("http://127.0.0.1:{port}/"),
            format!("http://localhost:{port}/"),
        ] {
            assert_eq!(
                fetch_text(&url, ContextCreator::User).await?,
                "hello",
                "{url}"
            );
        }
        // Nothing listens at these: the fetch may fail or wait, but it is not refused.
        for host in OFF_THE_INTERNET {
            let url = format!("http://{host}:9/");
            let fetched = tokio::time::timeout(
                Duration::from_millis(300),
                fetch_text(&url, ContextCreator::User),
            )
            .await;
            if let Ok(fetched) = fetched {
                assert!(!is_blocked(&fetched), "{url}: {fetched:?}");
            }
        }
        // And redirects are followed anywhere.
        let to = serve(redirect(&format!("http://localhost:{port}/"))).await?;
        let url = format!("http://127.0.0.1:{}/", to.port());
        assert_eq!(fetch_text(&url, ContextCreator::User).await?, "hello");
        Ok(())
    }

    /// A guard that takes the local server for a public site, `site.test`, and resolves
    /// `intranet.test` to a private address.
    fn site_guard() -> Option<Arc<Guard>> {
        let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
        Some(Arc::new(Guard {
            exempt: vec![local],
            hosts: vec![
                ("site.test".to_owned(), local),
                (
                    "intranet.test".to_owned(),
                    IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
                ),
            ],
        }))
    }

    #[tokio::test]
    async fn a_name_is_checked_where_it_resolves() -> anyhow::Result<()> {
        let server = serve(page("hello")).await?;
        let port = server.port();
        // The connection goes to the address the guard checked.
        let url = format!("http://site.test:{port}/");
        assert_eq!(fetch(&url, site_guard()).await?, "hello");
        let url = format!("http://intranet.test:{port}/");
        let fetched = fetch(&url, site_guard()).await;
        let Err(PageError::Blocked(blocked)) = fetched else {
            anyhow::bail!("{fetched:?}");
        };
        assert_eq!(
            blocked.to_string(),
            "intranet.test is a private address (192.168.1.10), which a URL an agent added may not reach"
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_redirect_is_checked() -> anyhow::Result<()> {
        let target = serve(page("hello")).await?;
        let port = target.port();
        for location in [
            "http://10.0.0.1/".to_owned(),
            "http://169.254.169.254/latest/meta-data/".to_owned(),
            format!("http://[::1]:{port}/"),
            format!("http://intranet.test:{port}/"),
        ] {
            let from = serve(redirect(&location)).await?;
            let url = format!("http://site.test:{}/", from.port());
            let fetched = fetch(&url, site_guard()).await;
            assert!(is_blocked(&fetched), "{location}: {fetched:?}");
        }
        // A redirect to a public site is followed.
        let from = serve(redirect(&format!("http://site.test:{port}/"))).await?;
        let url = format!("http://site.test:{}/", from.port());
        assert_eq!(fetch(&url, site_guard()).await?, "hello");
        Ok(())
    }

    fn html(source: &str) -> Result<String, PageError> {
        to_text("text/html", source.as_bytes().to_vec())
    }

    #[test]
    fn html_becomes_readable_text() -> Result<(), PageError> {
        let text = html(
            "<!doctype html><html><head><title>T</title><style>p{color:red}</style>
             <script>alert(1)</script></head><body><h1>Spec</h1>
             <p>Build <b>this</b> &amp; <a href='https://e.com/x'>that</a>.</p>
             <ul><li>one</li><li>two</li></ul><pre>let a =\n    1;</pre>
             <table><tr><th>k</th><th>v</th></tr><tr><td>a</td><td>b</td></tr></table>
             <script>alert(2)</script></body></html>",
        )?;
        for wanted in [
            "# Spec",
            "Build this & [that].",
            "* one\n* two",
            "let a =\n    1;",
        ] {
            assert!(text.contains(wanted), "{wanted:?} in {text}");
        }
        for unwanted in ["alert", "color", "<"] {
            assert!(!text.contains(unwanted), "{unwanted:?} in {text}");
        }
        Ok(())
    }

    #[test]
    fn other_text_is_kept_as_it_is() -> Result<(), PageError> {
        let markdown = "# Hi\n<b>not html</b>\n";
        for mime in ["text/markdown", "application/json", ""] {
            assert!(is_text(mime));
            assert_eq!(to_text(mime, markdown.into())?, markdown);
        }
        // With no type, a page is told by how it starts.
        assert_eq!(to_text("", "\n<!DOCTYPE HTML><p>x".into())?.trim(), "x");
        Ok(())
    }

    #[test]
    fn what_is_not_text_is_refused() {
        for mime in ["application/pdf", "image/png", "application/octet-stream"] {
            assert!(!is_text(mime), "{mime}");
        }
        let bytes = vec![0xff, 0xfe, b'a'];
        assert!(matches!(
            to_text("text/plain", bytes),
            Err(PageError::NotUtf8)
        ));
        let empty = html("<body><script>app()</script></body>");
        assert!(matches!(empty, Err(PageError::Empty)), "{empty:?}");
    }

    #[test]
    fn a_long_page_is_cut_at_the_limit() -> Result<(), PageError> {
        let text = to_text("text/plain", "é".repeat(CONTEXT_TEXT_MAX_BYTES).into())?;
        assert!(text.len() <= CONTEXT_TEXT_MAX_BYTES);
        assert!(text.len() > CONTEXT_TEXT_MAX_BYTES - 4);
        assert!(text.starts_with('é') && text.ends_with(CUT));
        let whole = "x".repeat(CONTEXT_TEXT_MAX_BYTES);
        assert_eq!(to_text("text/plain", whole.clone().into())?, whole);
        Ok(())
    }

    /// The page comes from anyone, so its nesting must not overflow the daemon's stack.
    #[test]
    fn deep_nesting_does_not_crash() {
        assert!(html(&format!("{}x", "<div>".repeat(5_000))).is_ok());
    }
}
