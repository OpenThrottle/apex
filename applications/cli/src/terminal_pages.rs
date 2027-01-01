//! `ot terminal open-url` (OT plan 01a2bf4e): what the launcher in an OpenThrottle terminal's
//! `BROWSER` runs. It prints each address, asks otd to open it in the terminal's thread
//! (`terminals.openUrl`), and otherwise hands it to the computer's own browser, without waiting for
//! that to finish: programs run `$BROWSER <url>` and wait for it.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use ot_client::{OtApiClient, TERMINAL_ID_ENV, TerminalId, TerminalUrlTarget};
use ot_platform::process::OwnGroup as _;

use crate::daemon::{Where, call_timeout_or};

/// How long otd may take, the connection included, before the computer opens the page.
const PATIENCE: Duration = Duration::from_secs(2);
/// The program that stands in for `open` or `xdg-open`, so a test opens no browser.
const OPENER_ENV: &str = "OT_HOST_OPENER";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The addresses to open.
    #[arg(required = true, value_name = "URL")]
    urls: Vec<String>,
}

pub(crate) async fn open(args: &Args) -> anyhow::Result<()> {
    let mut failed = None;
    for url in &args.urls {
        let url = url.trim();
        eprintln!("Opening {}", printable(url));
        if !in_thread(&args.at, url).await
            && let Err(err) = on_computer(url)
        {
            failed = Some(err);
        }
    }
    failed.map_or(Ok(()), Err)
}

/// `url` with nothing in it that would drive the terminal it is printed in.
fn printable(url: &str) -> String {
    url.chars()
        .flat_map(|c| {
            let (escaped, plain) = if c.is_control() {
                (Some(c.escape_default()), None)
            } else {
                (None, Some(c))
            };
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

fn is_web_page(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Whether otd opened the page in the terminal's thread. Not when it cannot be asked, refuses or
/// takes too long: the computer opens the page then.
async fn in_thread(at: &Where, url: &str) -> bool {
    let terminal = std::env::var(TERMINAL_ID_ENV).unwrap_or_default();
    if terminal.is_empty() || !is_web_page(url) {
        return false;
    }
    let Ok(socket) = at.socket() else {
        return false;
    };
    let ask = async {
        let client = ot_client::connect_unix(&socket).await.ok()?;
        client
            .terminals_open_url(TerminalId(terminal), url.to_owned())
            .await
            .ok()
    };
    matches!(
        tokio::time::timeout(call_timeout_or(PATIENCE), ask).await,
        Ok(Some(TerminalUrlTarget::Thread { .. }))
    )
}

fn on_computer(url: &str) -> anyhow::Result<()> {
    if url.is_empty() || url.starts_with('-') {
        bail!("not an address to open");
    }
    let opener = std::env::var_os(OPENER_ENV)
        .filter(|opener| !opener.is_empty())
        .unwrap_or_else(|| {
            OsString::from(if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else if cfg!(windows) {
                // Opens an address in the default browser. `start` would need `cmd`, which reads
                // the `&` in one as the end of a command.
                "explorer.exe"
            } else {
                "xdg-open"
            })
        });
    ot_platform::program::command(&opener, None)
        .arg(url)
        // `xdg-open` runs what `BROWSER` names, which is what is running now.
        .env_remove("BROWSER")
        // Closing the terminal must not take the browser it started with it.
        .own_group()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| {
            format!(
                "could not run {} to open the page; open the address yourself",
                Path::new(&opener).display()
            )
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_printed_without_control_characters() {
        assert_eq!(
            printable("https://a.example/é?q=1"),
            "https://a.example/é?q=1"
        );
        assert_eq!(
            printable("https://a.example/\u{1b}]0;x\u{7}"),
            "https://a.example/\\u{1b}]0;x\\u{7}"
        );
    }

    #[test]
    fn only_http_and_https_are_web_pages() {
        assert!(is_web_page("https://a.example/") && is_web_page("HTTP://localhost:1"));
        for other in ["file:///etc/passwd", "vscode://x", "index.html", ""] {
            assert!(!is_web_page(other), "{other}");
        }
    }

    #[test]
    fn an_option_is_never_handed_to_the_opener() {
        assert!(on_computer("-a").is_err());
        assert!(on_computer("").is_err());
    }
}
