//! The one-shot redirect listener of a sign-in (RFC 8252 § 7.3): `http://127.0.0.1:<random
//! port>/callback`, answering the browser and handing back the code once `state` matches.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::{OAuthError, Secret};

/// The path the provider redirects to.
pub const CALLBACK_PATH: &str = "/callback";

/// The most of a request the listener reads: the request line and headers of a redirect.
const MAX_REQUEST: usize = 16 * 1024;

/// A bound listener, waiting to be told the `state` to expect.
#[derive(Debug)]
pub struct Loopback {
    listener: TcpListener,
    redirect_uri: String,
}

impl Loopback {
    /// Listen on a random port of 127.0.0.1.
    ///
    /// # Errors
    /// [`OAuthError::Io`] when no port can be bound.
    pub async fn bind() -> Result<Self, OAuthError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
        })
    }

    /// The redirect URI to register and to send in the authorize URL.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Wait for the redirect carrying `state`, up to `timeout`, and return its code. A request
    /// for another path, or with another `state`, is answered and ignored: only the browser that
    /// went through this sign-in's authorize URL can finish it.
    ///
    /// # Errors
    /// [`OAuthError::Timeout`], or [`OAuthError::Denied`] when the provider redirected with an
    /// `error` (the user declined).
    pub async fn wait(self, state: &str, timeout: Duration) -> Result<Secret, OAuthError> {
        tokio::time::timeout(timeout, async {
            loop {
                let (stream, _) = self.listener.accept().await?;
                if let Some(result) = answer(stream, state).await {
                    return result;
                }
            }
        })
        .await
        .map_err(|_| OAuthError::Timeout)?
    }
}

/// Read one request and answer it. `Some` ends the wait.
async fn answer(mut stream: TcpStream, state: &str) -> Option<Result<Secret, OAuthError>> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < MAX_REQUEST {
        match tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk)).await {
            Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let target = head
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_default();
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        respond(
            &mut stream,
            "400 Bad Request",
            "That is not a sign-in redirect.",
        )
        .await;
        return None;
    };
    if url.path() != CALLBACK_PATH {
        respond(&mut stream, "404 Not Found", "Not found.").await;
        return None;
    }
    let param = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if param("state").as_deref() != Some(state) {
        respond(
            &mut stream,
            "400 Bad Request",
            "This sign-in link has expired or belongs to another sign-in. Start again from \
             OpenThrottle.",
        )
        .await;
        return None;
    }
    if let Some(error) = param("error") {
        let detail = param("error_description").unwrap_or_else(|| error.clone());
        respond(
            &mut stream,
            "200 OK",
            "Sign-in was not completed. You can close this tab.",
        )
        .await;
        return Some(Err(OAuthError::Denied(detail)));
    }
    let Some(code) = param("code") else {
        respond(
            &mut stream,
            "400 Bad Request",
            "The redirect carried no code.",
        )
        .await;
        return None;
    };
    respond(
        &mut stream,
        "200 OK",
        "Signed in. You can close this tab and go back to OpenThrottle.",
    )
    .await;
    Some(Ok(Secret::new(code)))
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>OpenThrottle</title>\
         <body style=\"font:16px system-ui;margin:4em\"><p>{message}</p></body>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if let Err(err) = stream.write_all(response.as_bytes()).await {
        tracing::debug!(%err, "could not answer the sign-in redirect");
    }
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get(uri: &str, path: &str) -> anyhow::Result<String> {
        let addr = Url::parse(uri)?
            .socket_addrs(|| None)?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no address"))?;
        let mut stream = TcpStream::connect(addr).await?;
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
            .await?;
        let mut out = String::new();
        stream.read_to_string(&mut out).await?;
        Ok(out)
    }

    #[tokio::test]
    async fn the_code_comes_back_only_with_the_right_state() -> anyhow::Result<()> {
        let loopback = Loopback::bind().await?;
        let uri = loopback.redirect_uri().to_owned();
        assert!(uri.starts_with("http://127.0.0.1:") && uri.ends_with("/callback"));
        let wait = tokio::spawn(async move { loopback.wait("s1", Duration::from_secs(10)).await });
        assert!(get(&uri, "/favicon.ico").await?.starts_with("HTTP/1.1 404"));
        assert!(
            get(&uri, "/callback?code=stolen&state=other")
                .await?
                .starts_with("HTTP/1.1 400")
        );
        assert!(
            get(&uri, "/callback?code=abc%2F1&state=s1")
                .await?
                .contains("Signed in")
        );
        assert_eq!(wait.await??.expose(), "abc/1");
        Ok(())
    }

    #[tokio::test]
    async fn a_declined_sign_in_and_a_timeout_end_the_wait() -> anyhow::Result<()> {
        let loopback = Loopback::bind().await?;
        let uri = loopback.redirect_uri().to_owned();
        let wait = tokio::spawn(async move { loopback.wait("s", Duration::from_secs(10)).await });
        get(&uri, "/callback?error=access_denied&state=s").await?;
        assert!(matches!(wait.await?, Err(OAuthError::Denied(e)) if e == "access_denied"));

        let idle = Loopback::bind().await?;
        assert!(matches!(
            idle.wait("s", Duration::from_millis(50)).await,
            Err(OAuthError::Timeout)
        ));
        Ok(())
    }
}
