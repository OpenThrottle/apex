//! A thread's running dev servers (plan 01a27bad): the local URLs its terminals printed, as the
//! properties column lists them under **Running dev servers**, each with an Open that shows it in
//! the thread's Browser pane, and a Stop that ends the terminal that printed it.
//!
//! The daemon finds the URLs on each terminal's parsed screen and drops them when the terminal
//! exits (`TerminalSummary::urls`). Here they become rows: running terminals only, each URL once,
//! and `0.0.0.0` (where a server listens, not an address a browser reaches) written as
//! `localhost`.

use ot_client::{TerminalStatus, TerminalSummary};

use crate::Intent;
use crate::browser_pane::{host_name, host_of, is_local};
use crate::route_toolbar::ToolbarActionView;

/// The section's heading in the properties column.
pub const DEV_SERVERS_TITLE: &str = "Running dev servers";

/// One running dev server in the properties column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevServerRowView {
    /// The URL as it opens (`http://localhost:5173/`), drawn in mono.
    pub url: String,
    /// The terminal that printed it: the action's name or the tab's title (`dev`, `zsh · apex`).
    pub source: String,
    /// "Open": the URL in the thread's Browser pane.
    pub open: ToolbarActionView,
    /// "Stop": `terminals.stop` for the terminal that printed the URL, so every row it printed
    /// goes once it exits. Its tooltip names the terminal ("Stop dev"); off while a stop is on its
    /// way or the daemon is away.
    pub stop: ToolbarActionView,
    /// "Forward port": makes the port reachable on this device (a remote desktop client only,
    /// plan 01a2a1cb, R14). `None` for an app on the daemon's own machine.
    pub forward: Option<ToolbarActionView>,
    /// Where it is forwarded to, once it is (`http://localhost:5173`).
    pub forwarded: Option<String>,
}

/// The URL as a browser on this machine opens it: a `0.0.0.0` host (a server listening on every
/// interface) becomes `localhost`; anything else is kept as it is.
#[must_use]
pub fn browsable_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let host = host_name(authority);
    if host != "0.0.0.0" {
        return url.to_owned();
    }
    format!("{scheme}://localhost{}{tail}", &authority[host.len()..])
}

/// Whether `url` is an http or https address on this machine (`localhost`, `*.localhost`,
/// `127.x`, `0.0.0.0`, `[::1]`): a link the terminal panel opens in the Browser pane.
#[must_use]
pub fn is_local_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && host_of(&lower)
            .map(host_name)
            .is_some_and(|host| !host.is_empty() && is_local(host))
}

/// What a click on a link in a terminal does: a local address opens in the thread's Browser pane,
/// another web address in the system browser, anything else (`file:`, `mailto:`) nothing.
#[must_use]
pub fn terminal_link_intent(url: &str) -> Option<Intent> {
    let url = url.trim();
    if is_local_link(url) {
        return Some(Intent::OpenInBrowserPane {
            url: url.to_owned(),
        });
    }
    let lower = url.to_ascii_lowercase();
    let web = lower.starts_with("https://") || lower.starts_with("http://");
    let has_host = host_of(&lower).is_some_and(|authority| !host_name(authority).is_empty());
    (web && has_host).then(|| Intent::OpenUrl {
        url: url.to_owned(),
    })
}

/// Give each row of a remote client its Forward port, or where it is already forwarded to
/// (plan 01a2a1cb, R14). `chat_id` is the thread, so the daemon knows a printed port is its dev
/// server and asks only for the `operate` access.
pub fn add_forwards(
    rows: &mut [DevServerRowView],
    chat_id: Option<&str>,
    forwards: &[crate::port_forwards::Forward],
) {
    for row in rows {
        let Some((_, port)) = ot_client::http_host_port(&row.url) else {
            continue;
        };
        if let Some(forward) = forwards.iter().find(|f| f.remote == port) {
            row.forwarded = Some(forward.url());
            row.forward = Some(ToolbarActionView::new(
                "Stop forward",
                Intent::StopForward {
                    local_port: forward.local,
                },
            ));
        } else {
            row.forward = Some(
                ToolbarActionView::new(
                    "Forward port",
                    Intent::ForwardPort {
                        port: port.to_string(),
                        chat_id: chat_id.map(str::to_owned),
                    },
                )
                .with_tooltip(format!(
                    "Reach port {port} at localhost on this device, outside the app"
                )),
            );
        }
    }
}

/// The rows of `terminals` (each with the title the UI gives it and why its Stop is off, if it
/// is), in their order: the URLs of the running ones, each once by the URL it opens.
#[must_use]
pub fn rows<'a>(
    terminals: impl IntoIterator<Item = (&'a TerminalSummary, String, Option<String>)>,
) -> Vec<DevServerRowView> {
    let mut rows: Vec<DevServerRowView> = Vec::new();
    for (terminal, source, stop_off) in terminals {
        if terminal.status != TerminalStatus::Running {
            continue;
        }
        for url in &terminal.urls {
            let url = browsable_url(url);
            if rows.iter().any(|row| row.url == url) {
                continue;
            }
            let stop = ToolbarActionView::new(
                "Stop",
                Intent::StopTerminal {
                    terminal_id: terminal.id.to_string(),
                },
            );
            let stop = match &stop_off {
                Some(reason) => stop.disabled(reason.clone()),
                None => stop.with_tooltip(format!("Stop {source}")),
            };
            rows.push(DevServerRowView {
                open: ToolbarActionView::new(
                    "Open",
                    Intent::OpenInBrowserPane { url: url.clone() },
                ),
                url,
                source: source.clone(),
                stop,
                forward: None,
                forwarded: None,
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use ot_client::{TerminalExit, TerminalId, TerminalKind};

    use super::*;

    #[test]
    fn zero_zero_zero_zero_becomes_localhost_and_nothing_else_changes() {
        for (url, want) in [
            ("http://0.0.0.0:8000/", "http://localhost:8000/"),
            ("http://0.0.0.0", "http://localhost"),
            ("https://0.0.0.0:8443/a?b#c", "https://localhost:8443/a?b#c"),
            ("http://localhost:5173/", "http://localhost:5173/"),
            ("http://127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("http://[::1]:4000/", "http://[::1]:4000/"),
            ("http://app.localhost:1355/", "http://app.localhost:1355/"),
            ("not a url", "not a url"),
        ] {
            assert_eq!(browsable_url(url), want, "{url}");
        }
    }

    #[test]
    fn local_links_open_in_the_pane_and_others_in_the_browser() {
        let pane = |url: &str| {
            Some(Intent::OpenInBrowserPane {
                url: url.to_owned(),
            })
        };
        let browser = |url: &str| {
            Some(Intent::OpenUrl {
                url: url.to_owned(),
            })
        };
        assert_eq!(
            terminal_link_intent("http://localhost:3000/"),
            pane("http://localhost:3000/")
        );
        assert_eq!(
            terminal_link_intent("http://0.0.0.0:8080"),
            pane("http://0.0.0.0:8080")
        );
        assert_eq!(
            terminal_link_intent("https://docs.rs/"),
            browser("https://docs.rs/")
        );
        assert_eq!(terminal_link_intent("file:///tmp/a.txt"), None);
        assert_eq!(terminal_link_intent("http://"), None);
    }

    fn terminal(title: &str, urls: &[&str], running: bool) -> (TerminalSummary, String) {
        let summary = TerminalSummary {
            id: TerminalId(title.to_owned()),
            kind: TerminalKind::Action,
            title: title.to_owned(),
            program: None,
            action_id: None,
            checkout_id: None,
            command: String::new(),
            cwd: "/".to_owned(),
            started_at: ot_client::domain::UnixMillis(0),
            status: if running {
                TerminalStatus::Running
            } else {
                TerminalStatus::Exited {
                    exit: TerminalExit::Code(0),
                }
            },
            busy: running,
            urls: urls.iter().map(|u| (*u).to_owned()).collect(),
        };
        (summary, title.to_owned())
    }

    #[test]
    fn rows_list_running_terminals_urls_once_each_with_open() {
        let web = terminal(
            "web",
            &["http://localhost:5173/", "http://0.0.0.0:9229"],
            true,
        );
        let api = terminal(
            "api",
            &["http://localhost:9229", "http://127.0.0.1:8000"],
            true,
        );
        let ended = terminal("old", &["http://localhost:1111"], false);
        let all = [&web, &api, &ended];
        let rows = rows(all.iter().map(|(t, title)| (t, title.clone(), None)));
        let urls: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.url.as_str(), r.source.as_str()))
            .collect();
        assert_eq!(
            urls,
            [
                ("http://localhost:5173/", "web"),
                ("http://localhost:9229", "web"),
                ("http://127.0.0.1:8000", "api"),
            ]
        );
        assert_eq!(rows[1].open.label, "Open");
        assert_eq!(
            rows[1].open.intent,
            Intent::OpenInBrowserPane {
                url: "http://localhost:9229".to_owned()
            }
        );
    }

    #[test]
    fn each_row_stops_the_terminal_that_printed_it_named_in_its_tooltip() {
        let web = terminal(
            "dev",
            &["http://localhost:5173/", "http://localhost:9229"],
            true,
        );
        let api = terminal("api", &["http://127.0.0.1:8000"], true);
        let rows = rows([
            (&web.0, web.1.clone(), None),
            (&api.0, api.1.clone(), Some("Stopping…".to_owned())),
        ]);
        let stop_dev = Intent::StopTerminal {
            terminal_id: "dev".to_owned(),
        };
        assert_eq!(rows[0].stop.label, "Stop");
        assert_eq!(rows[0].stop.intent, stop_dev);
        assert_eq!(rows[1].stop.intent, stop_dev, "one terminal, one stop");
        assert_eq!(rows[0].stop.tooltip.as_deref(), Some("Stop dev"));
        assert!(rows[0].stop.enabled());
        assert!(!rows[2].stop.enabled(), "a stop on its way");
        assert_eq!(rows[2].stop.disabled_reason.as_deref(), Some("Stopping…"));
    }
}
