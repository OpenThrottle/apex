//! Asking an HTTP quota source and reading its answer, T3 Code's `version` 1 JSON (plan 01a2d21c).
//!
//! The request may carry the user's bearer token, so it goes to the source's own host and nowhere
//! else: redirects are followed here and not by the client, and plain `http` only reaches this computer
//! or a private address, whatever a name resolves to. No error repeats the URL, the token or the body.

use std::error::Error as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use ot_agents::SecretValue;
use ot_api::domain::{LimitWindow, LimitWindowKind, SourceAccount, UnixMillis, clamp_percent};
use reqwest::StatusCode;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue, LOCATION};
use reqwest::redirect::Policy;
use serde_json::Value;
use url::{Host, Url};

use crate::web_page::is_near;

/// The most one fetch may take, redirects and body included.
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
/// The longest label kept.
const MAX_LABEL: usize = 200;

/// Why a source could not be read. For people.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SourceError {
    #[error("The address must be a URL such as https://quota.example.com/limits.")]
    BadUrl,
    #[error("The address must not hold a user name or password. Use the token field.")]
    Credentials,
    #[error(
        "Plain http:// is only for this computer or a private address, and this address is public. Use https://."
    )]
    PublicHttp,
    #[error("The source redirected to another host, which OpenThrottle does not follow.")]
    Redirected,
    #[error("The source redirected too many times.")]
    TooManyRedirects,
    #[error("The source sent more than 1 MiB.")]
    TooLarge,
    #[error("The source did not answer within 10 seconds.")]
    TimedOut,
    #[error("The source refused the request ({0}). Check its token.")]
    Refused(u16),
    #[error("The source answered with status {0}.")]
    Status(u16),
    #[error("The source could not be reached: {0}.")]
    Unreachable(String),
    #[error("The source did not send the quota format: {0}.")]
    NotTheFormat(&'static str),
    #[error("The source uses {0} of the quota format, and OpenThrottle reads only version 1.")]
    Version(String),
    #[error("The token could not be read: {0}")]
    Token(String),
}

/// `text` as the URL of a source.
pub(crate) fn check_url(text: &str) -> Result<Url, SourceError> {
    let mut url = Url::parse(text.trim()).map_err(|_| SourceError::BadUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(SourceError::BadUrl);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(SourceError::Credentials);
    }
    // Never sent.
    url.set_fragment(None);
    check_address(&url)?;
    Ok(url)
}

/// Refuse plain `http` to an address that is written out and public. A name is checked when it is
/// resolved ([`NearResolver`]), which a written address never is.
fn check_address(url: &Url) -> Result<(), SourceError> {
    let address = match url.host() {
        Some(Host::Ipv4(v4)) => IpAddr::V4(v4),
        Some(Host::Ipv6(v6)) => IpAddr::V6(v6),
        Some(Host::Domain(_)) | None => return Ok(()),
    };
    if url.scheme() == "http" && !is_near(address) {
        return Err(SourceError::PublicHttp);
    }
    Ok(())
}

/// Resolves names for plain `http`: refused when any address of one is public, as which one the
/// connection would pick is not ours to know.
struct NearResolver {
    hosts: Vec<(String, IpAddr)>,
}

impl Resolve for NearResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let known: Vec<IpAddr> = self
            .hosts
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(&host))
            .map(|(_, address)| *address)
            .collect();
        Box::pin(async move {
            let found: Vec<IpAddr> = if known.is_empty() {
                let found = tokio::net::lookup_host((host.as_str(), 0)).await?;
                found.map(|socket| socket.ip()).collect()
            } else {
                known
            };
            if !found.iter().copied().all(is_near) {
                return Err(SourceError::PublicHttp.into());
            }
            // Port 0 becomes the URL's port, or the scheme's.
            let sockets = found.into_iter().map(|address| SocketAddr::new(address, 0));
            Ok(Box::new(sockets.collect::<Vec<_>>().into_iter()) as Addrs)
        })
    }
}

/// Whether a redirect from one to the other stays with the host the token is for: the same origin, or
/// its `https` on the usual port.
fn same_host(from: &Url, to: &Url) -> bool {
    from.origin() == to.origin()
        || (from.host() == to.host()
            && (from.scheme(), to.scheme()) == ("http", "https")
            && from.port().is_none()
            && to.port().is_none())
}

fn unreachable(err: reqwest::Error) -> SourceError {
    if err.is_timeout() {
        return SourceError::TimedOut;
    }
    let err = err.without_url();
    // The outermost message only says that the request failed; the innermost says why.
    let mut message = err.to_string();
    let mut cause = err.source();
    while let Some(inner) = cause {
        if let Some(refused) = inner.downcast_ref::<SourceError>() {
            return refused.clone();
        }
        message = inner.to_string();
        cause = inner.source();
    }
    SourceError::Unreachable(message)
}

/// Asks sources.
pub(crate) struct Fetcher {
    timeout: Duration,
    /// Names a test resolves without DNS.
    hosts: Vec<(String, IpAddr)>,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self {
            timeout: TIMEOUT,
            hosts: Vec::new(),
        }
    }
}

impl Fetcher {
    /// GET `url` with `token` and read the accounts in the answer.
    pub(crate) async fn accounts(
        &self,
        url: &str,
        token: Option<&SecretValue>,
    ) -> Result<Vec<SourceAccount>, SourceError> {
        let url = check_url(url)?;
        let token = token
            .map(|token| {
                let mut value = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                    .map_err(|_| {
                        SourceError::Token("it has characters a request cannot carry.".to_owned())
                    })?;
                value.set_sensitive(true);
                Ok(value)
            })
            .transpose()?;
        let body = tokio::time::timeout(self.timeout, self.body(url, token.as_ref()))
            .await
            .map_err(|_| SourceError::TimedOut)??;
        read_accounts(&body, UnixMillis::now())
    }

    fn client(&self, url: &Url) -> Result<reqwest::Client, SourceError> {
        let setup = |err: &dyn std::fmt::Display| SourceError::Unreachable(err.to_string());
        let mut builder = ot_oauth::https_client_builder(self.timeout)
            .map_err(|err| setup(&err))?
            .redirect(Policy::none());
        if url.scheme() == "http" {
            // A proxy would be handed the token, and would resolve the name itself.
            builder = builder.no_proxy().dns_resolver(Arc::new(NearResolver {
                hosts: self.hosts.clone(),
            }));
        }
        builder.build().map_err(|err| setup(&err))
    }

    async fn body(
        &self,
        mut url: Url,
        token: Option<&HeaderValue>,
    ) -> Result<Vec<u8>, SourceError> {
        for _ in 0..=MAX_REDIRECTS {
            let mut request = self
                .client(&url)?
                .get(url.clone())
                .header(ACCEPT, "application/json");
            if let Some(token) = token {
                request = request.header(AUTHORIZATION, token.clone());
            }
            let mut response = request.send().await.map_err(unreachable)?;
            let status = response.status();
            if let Some(to) = redirect(&response, &url) {
                let to = to?;
                if !same_host(&url, &to) {
                    return Err(SourceError::Redirected);
                }
                url = to;
                continue;
            }
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Err(SourceError::Refused(status.as_u16()));
            }
            if !status.is_success() {
                return Err(SourceError::Status(status.as_u16()));
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
                if body.len() + chunk.len() > MAX_BYTES {
                    return Err(SourceError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            return Ok(body);
        }
        Err(SourceError::TooManyRedirects)
    }
}

/// Where `response` redirects to, when it does.
fn redirect(response: &reqwest::Response, from: &Url) -> Option<Result<Url, SourceError>> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let to = response.headers().get(LOCATION)?.to_str().ok();
    Some(
        to.and_then(|to| from.join(to).ok())
            .ok_or(SourceError::Redirected),
    )
}

fn read_accounts(body: &[u8], at: UnixMillis) -> Result<Vec<SourceAccount>, SourceError> {
    let body: Value =
        serde_json::from_slice(body).map_err(|_| SourceError::NotTheFormat("it is not JSON"))?;
    match body.get("version") {
        None => return Err(SourceError::NotTheFormat("it has no version")),
        Some(version) if version.as_f64() == Some(1.0) => {}
        Some(Value::Number(version)) => {
            return Err(SourceError::Version(format!("version {version}")));
        }
        Some(_) => return Err(SourceError::Version("an unknown version".to_owned())),
    }
    let accounts = body
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or(SourceError::NotTheFormat("it has no list of accounts"))?;
    let mut read: Vec<SourceAccount> = Vec::with_capacity(accounts.len());
    for (index, account) in accounts.iter().enumerate() {
        let id = text(account, "id");
        let label = text(account, "label");
        let windows = match (&id, &label) {
            (None, _) => Err("it has no id".to_owned()),
            (_, None) => Err("it has no label".to_owned()),
            (Some(id), Some(_)) if read.iter().any(|other| other.id.as_ref() == Some(id)) => {
                Err("another account has the same id".to_owned())
            }
            _ => read_windows(account),
        };
        let (windows, problem) = match windows {
            Ok(windows) => (windows, None),
            Err(why) => (Vec::new(), Some(format!("Skipped: {why}."))),
        };
        read.push(SourceAccount {
            label: cut(label
                .or_else(|| id.clone())
                .unwrap_or_else(|| format!("Account {}", index + 1))),
            // A second account of one id is not that account.
            id: id.filter(|id| !read.iter().any(|other| other.id.as_ref() == Some(id))),
            agent: text(account, "providerInstanceId"),
            read_at: problem.is_none().then_some(at),
            windows,
            problem,
        });
    }
    Ok(read)
}

fn read_windows(account: &Value) -> Result<Vec<LimitWindow>, String> {
    let windows = account
        .get("windows")
        .and_then(Value::as_array)
        .ok_or("it has no list of windows")?;
    let mut read: Vec<LimitWindow> = Vec::with_capacity(windows.len());
    for (index, window) in windows.iter().enumerate() {
        let id = text(window, "id").ok_or(format!("window {} has no id", index + 1))?;
        let name = cut(id.clone());
        if read.iter().any(|other| other.id == id) {
            return Err(format!("two windows have the id {name}"));
        }
        let kind = match window.get("kind").and_then(Value::as_str) {
            Some("session") => LimitWindowKind::Session,
            Some("weekly") => LimitWindowKind::Weekly,
            Some("monthly") => LimitWindowKind::Monthly,
            Some("other") => LimitWindowKind::Other,
            _ => {
                return Err(format!(
                    "the kind of window {name} is not session, weekly, monthly or other"
                ));
            }
        };
        let resets_at = match window.get("resetsAt") {
            None | Some(Value::Null) => None,
            Some(at) => Some(
                at.as_str()
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                    .map(|at| UnixMillis(at.as_millisecond()))
                    .ok_or(format!("resetsAt of window {name} is not a date and time"))?,
            ),
        };
        read.push(LimitWindow {
            label: cut(text(window, "label").ok_or(format!("window {name} has no label"))?),
            kind,
            duration_minutes: None,
            used_percent: window
                .get("usedPercent")
                .and_then(Value::as_f64)
                .and_then(clamp_percent)
                .ok_or(format!("usedPercent of window {name} is not a number"))?,
            resets_at,
            id,
        });
    }
    Ok(read)
}

/// The text under `key`, when there is any.
fn text(value: &Value, key: &str) -> Option<String> {
    let text = value.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn cut(mut label: String) -> String {
    if label.len() > MAX_LABEL {
        label.truncate(label.floor_char_boundary(MAX_LABEL));
        label.push('…');
    }
    label
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;
    use crate::web_page::test_server::{redirect, serve};

    /// The example of T3's guide, `docs/user/usage.md`.
    const EXAMPLE: &str = include_str!("../../../fixtures/limits/http-source.json");

    fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    async fn ask(url: &str) -> Result<Vec<SourceAccount>, SourceError> {
        Fetcher::default().accounts(url, None).await
    }

    #[test]
    fn the_guides_example_is_an_account_with_a_monthly_window() -> anyhow::Result<()> {
        let accounts = read_accounts(EXAMPLE.as_bytes(), UnixMillis(7))?;
        assert_eq!(
            accounts,
            [SourceAccount {
                id: Some("primary".to_owned()),
                label: "My coding plan".to_owned(),
                agent: Some("work-codex".to_owned()),
                read_at: Some(UnixMillis(7)),
                windows: vec![LimitWindow {
                    id: "monthly".to_owned(),
                    label: "Monthly budget".to_owned(),
                    kind: LimitWindowKind::Monthly,
                    duration_minutes: None,
                    used_percent: 35.0,
                    resets_at: Some(UnixMillis(1_796_083_200_000)),
                }],
                problem: None,
            }]
        );
        Ok(())
    }

    #[test]
    fn a_malformed_account_is_named_and_the_others_are_kept() -> anyhow::Result<()> {
        let window = |extra: &str| {
            format!(r#"[{{"id":"w","kind":"weekly","label":"Week","usedPercent":5{extra}}}]"#)
        };
        let body = format!(
            r#"{{"version":1,"extra":true,"accounts":[
                {{"id":"a","label":"A","windows":{good}}},
                {{"id":"b","label":"B","windows":[{{"id":"w","kind":"weekly","label":"Week"}}]}},
                {{"label":"C","windows":[]}},
                7,
                {{"id":"a","label":"Again","windows":{good}}},
                {{"id":"d","label":"D","windows":{bad_reset}}},
                {{"id":"e","label":"E","windows":[{{"id":"w","kind":"daily","label":"Day","usedPercent":1}}]}},
                {{"id":"f","label":"F","new":1,"windows":{unknown}}}
            ]}}"#,
            good = window(""),
            bad_reset = window(r#","resetsAt":"soon""#),
            unknown = window(r#","resetsAt":null,"color":"red""#),
        );
        let accounts = read_accounts(body.as_bytes(), UnixMillis(7))?;
        let seen: Vec<(&str, usize, Option<&str>)> = accounts
            .iter()
            .map(|a| (a.label.as_str(), a.windows.len(), a.problem.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("A", 1, None),
                (
                    "B",
                    0,
                    Some("Skipped: usedPercent of window w is not a number.")
                ),
                ("C", 0, Some("Skipped: it has no id.")),
                ("Account 4", 0, Some("Skipped: it has no id.")),
                (
                    "Again",
                    0,
                    Some("Skipped: another account has the same id.")
                ),
                (
                    "D",
                    0,
                    Some("Skipped: resetsAt of window w is not a date and time.")
                ),
                (
                    "E",
                    0,
                    Some("Skipped: the kind of window w is not session, weekly, monthly or other.")
                ),
                ("F", 1, None),
            ]
        );
        assert_eq!(accounts[4].id, None);
        assert!(accounts[1].read_at.is_none());
        Ok(())
    }

    #[test]
    fn another_version_and_another_format_are_refused() {
        let read = |body: &str| read_accounts(body.as_bytes(), UnixMillis(0)).unwrap_err();
        for (body, version) in [
            (r#"{"version":2,"accounts":[]}"#, "version 2"),
            (r#"{"version":"1","accounts":[]}"#, "an unknown version"),
        ] {
            assert_eq!(read(body), SourceError::Version(version.to_owned()));
        }
        for body in ["<html>", "[]", r#"{"accounts":[]}"#, r#"{"version":1}"#] {
            assert!(matches!(read(body), SourceError::NotTheFormat(_)), "{body}");
        }
    }

    #[test]
    fn plain_http_is_for_near_addresses() {
        for url in [
            "https://quota.example.com/v1?plan=a",
            "https://8.8.8.8/",
            "http://127.0.0.1:8080/",
            "http://[::1]/",
            "http://192.168.1.4/",
            "http://nas.local/",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
        for (url, why) in [
            ("http://8.8.8.8/", SourceError::PublicHttp),
            ("http://169.254.169.254/", SourceError::PublicHttp),
            ("http://0.0.0.0/", SourceError::PublicHttp),
            ("https://me:hunter2@example.com/", SourceError::Credentials),
            ("ftp://example.com/", SourceError::BadUrl),
            ("quota.example.com", SourceError::BadUrl),
        ] {
            assert_eq!(check_url(url), Err(why), "{url}");
        }
    }

    #[tokio::test]
    async fn a_name_with_a_public_address_gets_no_plain_http() -> anyhow::Result<()> {
        let server = serve(ok(EXAMPLE)).await?;
        let fetcher = Fetcher {
            hosts: vec![
                ("near.test".to_owned(), IpAddr::V4(Ipv4Addr::LOCALHOST)),
                ("mixed.test".to_owned(), IpAddr::V4(Ipv4Addr::LOCALHOST)),
                (
                    "mixed.test".to_owned(),
                    IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
                ),
            ],
            ..Fetcher::default()
        };
        let url = |host: &str| format!("http://{host}:{}/", server.port());
        assert_eq!(fetcher.accounts(&url("near.test"), None).await?.len(), 1);
        assert_eq!(
            fetcher.accounts(&url("mixed.test"), None).await,
            Err(SourceError::PublicHttp)
        );
        Ok(())
    }

    /// Serve `response` and give back what was asked, headers included.
    async fn listen(
        response: String,
    ) -> anyhow::Result<(u16, tokio::sync::mpsc::Receiver<String>)> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                let _ = tx
                    .send(String::from_utf8_lossy(&request).into_owned())
                    .await;
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        Ok((port, rx))
    }

    #[tokio::test]
    async fn the_token_stays_with_its_host() -> anyhow::Result<()> {
        let (other, mut asked) = listen(ok(EXAMPLE)).await?;
        let token = SecretValue::new("quota-token");
        for location in [
            format!("http://127.0.0.1:{other}/"),
            format!("http://localhost:{other}/"),
            "https://example.com/".to_owned(),
        ] {
            let from = serve(redirect(&location)).await?;
            let url = format!("http://127.0.0.1:{}/", from.port());
            let answer = Fetcher::default().accounts(&url, Some(&token)).await;
            assert_eq!(answer, Err(SourceError::Redirected), "{location}");
        }
        assert!(asked.try_recv().is_err(), "the other host was asked");

        let url = format!("http://127.0.0.1:{other}/limits?plan=a");
        Fetcher::default().accounts(&url, Some(&token)).await?;
        let request = asked.recv().await.unwrap_or_default();
        assert!(
            request.starts_with("GET /limits?plan=a HTTP/1.1"),
            "{request}"
        );
        assert!(
            request.contains("authorization: Bearer quota-token"),
            "{request}"
        );
        Ok(())
    }

    #[test]
    fn a_redirect_may_only_move_up_to_https_on_its_own_host() -> anyhow::Result<()> {
        for (from, to, same) in [
            ("https://a.test/x", "https://a.test/y", true),
            ("http://a.test/", "https://a.test/", true),
            ("https://a.test/", "http://a.test/", false),
            ("https://a.test/", "https://b.test/", false),
            ("https://a.test/", "https://a.test:8443/", false),
            ("http://a.test:80/", "https://a.test:8443/", false),
            ("http://a.test:8080/", "https://a.test/", false),
        ] {
            assert_eq!(same_host(&from.parse()?, &to.parse()?), same, "{from} {to}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn each_failure_has_its_own_reason() -> anyhow::Result<()> {
        let at = async |response: String| -> anyhow::Result<String> {
            Ok(format!(
                "http://127.0.0.1:{}/",
                serve(response).await?.port()
            ))
        };
        let large = at(ok(&" ".repeat(MAX_BYTES + 1))).await?;
        assert_eq!(ask(&large).await, Err(SourceError::TooLarge));
        // At the cap it is read, and is not JSON.
        let full = at(ok(&" ".repeat(MAX_BYTES))).await?;
        assert!(matches!(
            ask(&full).await,
            Err(SourceError::NotTheFormat(_))
        ));
        let status = |line: &str| {
            format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        };
        let refused = at(status("401 Unauthorized")).await?;
        assert_eq!(ask(&refused).await, Err(SourceError::Refused(401)));
        let broken = at(status("500 Oops")).await?;
        assert_eq!(ask(&broken).await, Err(SourceError::Status(500)));
        let circle = at(redirect("/again")).await?;
        assert_eq!(ask(&circle).await, Err(SourceError::TooManyRedirects));
        assert_eq!(ask("http://8.8.8.8/").await, Err(SourceError::PublicHttp));

        // One that takes the connection and says nothing.
        let silent = TcpListener::bind(("127.0.0.1", 0)).await?;
        let fetcher = Fetcher {
            timeout: Duration::from_millis(200),
            ..Fetcher::default()
        };
        let url = format!(
            "http://127.0.0.1:{}/secret-path",
            silent.local_addr()?.port()
        );
        assert_eq!(
            fetcher.accounts(&url, None).await,
            Err(SourceError::TimedOut)
        );
        drop(silent);
        let Err(gone) = fetcher.accounts(&url, None).await else {
            anyhow::bail!("nothing listens there");
        };
        assert!(matches!(gone, SourceError::Unreachable(_)), "{gone:?}");
        assert!(!gone.to_string().contains("secret-path"), "{gone}");
        Ok(())
    }
}
