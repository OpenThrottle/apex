//! Reading a web page as text, for the snapshot of a URL context item (plan 3ec070a7).

use std::error::Error as _;
use std::time::Duration;

use ot_api::domain::CONTEXT_TEXT_MAX_BYTES;
use reqwest::header::{ACCEPT, CONTENT_ENCODING, CONTENT_TYPE};

/// The most one fetch may take, redirects and body included.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The most that is downloaded. A page's markup is often many times its text, so this is larger
/// than what a snapshot keeps.
const DOWNLOAD_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The column the text of an HTML page wraps at.
const WIDTH: usize = 100;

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
}

impl From<reqwest::Error> for PageError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            return Self::TimedOut;
        }
        let err = err.without_url();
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

/// Fetch `url` and give its text, at most [`CONTEXT_TEXT_MAX_BYTES`] of it.
pub(crate) async fn fetch_text(url: &str) -> Result<String, PageError> {
    let http = ot_oauth::https_client(TIMEOUT).map_err(|err| PageError::Setup(err.to_string()))?;
    let mut response = http
        .get(url)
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

#[cfg(test)]
mod tests {
    use super::*;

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
