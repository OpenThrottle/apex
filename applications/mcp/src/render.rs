//! The render check behind `check_visual` (plan 01a2344c): draw a visual the way a reply in the
//! chat shows it, light and dark, and report what came out.
//!
//! The renderer is WebKit, the engine the macOS app draws its sandboxed frames with: an off-screen
//! `WKWebView` in a helper process, this same binary started as `ot-mcp --render-visual`
//! ([`webkit`]). AppKit wants the main thread, which the MCP server's runtime holds, and a helper
//! that WebKit takes down cannot take the server with it. It loads app-core's host page, so the
//! policy, sandbox flags, prelude and design tokens are the apps' own. No Node and no Chromium:
//! elsewhere there is no renderer, and the check says so ([`Rendered::Unavailable`]).
//!
//! The helper speaks JSON: a [`Job`] on stdin, a [`Shot`] per page on stdout.

#[cfg(target_os = "macos")]
pub(crate) mod webkit;

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Light or dark: the two appearances a visual is checked in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    pub(crate) const BOTH: [Self; 2] = [Self::Light, Self::Dark];

    pub(crate) fn is_dark(self) -> bool {
        self == Self::Dark
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// What to render: whole pages (app-core's preview of the visual), each at `width` CSS pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Job {
    pub(crate) width: u32,
    pub(crate) pages: Vec<Page>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Page {
    pub(crate) scheme: Scheme,
    pub(crate) html: String,
}

/// One page as it rendered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Shot {
    pub(crate) scheme: Scheme,
    /// The height the content reported, in CSS pixels; `None` when it never reported one.
    pub(crate) height: Option<u32>,
    /// The snapshot, base64 PNG, at most [`ot_app_core::sandbox::MAX_HEIGHT`] tall; `None` when
    /// there was nothing to take (zero height) or the snapshot failed.
    pub(crate) png: Option<String>,
    /// Every pixel of the snapshot is the same colour: the content drew nothing.
    pub(crate) blank: bool,
    pub(crate) console_errors: Vec<String>,
    /// Requests and elements the sandbox refused.
    pub(crate) blocked: Vec<String>,
    /// The page loaded and its scripts settled within the time allowed.
    pub(crate) settled: bool,
}

/// The renderer's answer.
#[derive(Debug, PartialEq)]
pub(crate) enum Rendered {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Shots(Vec<Shot>),
    /// There is no renderer here; the reason, for the agent. Never on macOS outside tests.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unavailable(String),
    /// There is one, and it failed.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Failed(String),
}

pub(crate) type RenderFuture<'a> = Pin<Box<dyn Future<Output = Rendered> + Send + 'a>>;

/// Something that renders a [`Job`]. Tests use a fake one.
pub(crate) trait Renderer: Send + Sync {
    fn render<'a>(&'a self, job: &'a Job) -> RenderFuture<'a>;
}

/// The platform's renderer: the WebKit helper on macOS, none elsewhere.
pub(crate) struct Platform;

impl Renderer for Platform {
    fn render<'a>(&'a self, job: &'a Job) -> RenderFuture<'a> {
        Box::pin(async move {
            #[cfg(target_os = "macos")]
            {
                helper::run(job).await
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = job;
                Rendered::Unavailable(
                    "no renderer here: the render check draws with WebKit, which ot-mcp has on \
                     macOS only"
                        .to_owned(),
                )
            }
        })
    }
}

#[cfg(target_os = "macos")]
mod helper {
    use std::process::Stdio;
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    use super::{Job, Rendered, Shot};

    /// The longest a whole job may take: each page gets [`super::webkit`]'s own limits, this
    /// only stops a helper that hangs.
    const TIMEOUT: Duration = Duration::from_secs(60);

    pub(super) async fn run(job: &Job) -> Rendered {
        match tokio::time::timeout(TIMEOUT, spawn(job)).await {
            Ok(Ok(shots)) => Rendered::Shots(shots),
            Ok(Err(err)) => Rendered::Failed(format!("{err:#}")),
            Err(_) => Rendered::Failed(format!(
                "the renderer did not finish within {} s",
                TIMEOUT.as_secs()
            )),
        }
    }

    async fn spawn(job: &Job) -> anyhow::Result<Vec<Shot>> {
        use anyhow::Context;
        let exe = std::env::current_exe().context("finding ot-mcp to start the renderer")?;
        let mut child = tokio::process::Command::new(exe)
            .arg("--render-visual")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("starting the renderer")?;
        let input = serde_json::to_vec(job)?;
        let mut stdin = child.stdin.take().context("the renderer's stdin")?;
        stdin
            .write_all(&input)
            .await
            .context("sending the visual")?;
        drop(stdin);
        let output = child
            .wait_with_output()
            .await
            .context("waiting for the renderer")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let last = stderr.lines().rev().find(|line| !line.trim().is_empty());
            anyhow::bail!(
                "the renderer exited with {}{}",
                output.status,
                last.map(|line| format!(": {line}")).unwrap_or_default()
            );
        }
        serde_json::from_slice(&output.stdout).context("reading the renderer's answer")
    }
}

/// The most console errors or blocked requests one render reports.
const MAX_ITEMS: usize = 20;

/// The method the injected report script posts once the content settled ([`webkit::REPORT_JS`]).
const REPORT_METHOD: &str = "openthrottle/render-report";
/// The method the host page's own listener posts a refused request with.
const BLOCKED_METHOD: &str = "openthrottle/render-blocked";
const SIZE_METHOD: &str = "ui/notifications/size-changed";

/// What the messages a page sent while rendering add up to.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Collected {
    pub(crate) height: Option<u32>,
    pub(crate) console_errors: Vec<String>,
    pub(crate) blocked: Vec<String>,
    /// The report came: the content loaded and settled.
    pub(crate) settled: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Collected {
    /// Read `messages` (JSON text, as the host page relayed them, oldest first). The last size
    /// report wins; errors and blocked requests are kept once each, the first [`MAX_ITEMS`].
    pub(crate) fn from_messages<S: AsRef<str>>(messages: &[S]) -> Self {
        let mut collected = Self::default();
        for message in messages {
            let Ok(message) = serde_json::from_str::<Value>(message.as_ref()) else {
                continue;
            };
            let params = message.get("params");
            let height = || {
                params
                    .and_then(|params| params.get("height"))
                    .and_then(Value::as_f64)
                    .filter(|height| height.is_finite())
                    .map(|height| height.max(0.0).ceil() as u32)
            };
            match message.get("method").and_then(Value::as_str) {
                Some(SIZE_METHOD) => collected.height = height().or(collected.height),
                Some(REPORT_METHOD) => {
                    collected.settled = true;
                    if collected.height.is_none() {
                        collected.height = height();
                    }
                    for (key, into) in [
                        ("errors", &mut collected.console_errors),
                        ("blocked", &mut collected.blocked),
                    ] {
                        for item in strings(params, key) {
                            push_once(into, item);
                        }
                    }
                }
                Some(BLOCKED_METHOD) => {
                    for item in strings(params, "blocked") {
                        push_once(&mut collected.blocked, item);
                    }
                }
                _ => {}
            }
        }
        collected
    }
}

fn strings(params: Option<&Value>, key: &str) -> Vec<String> {
    params
        .and_then(|params| params.get(key))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn push_once(into: &mut Vec<String>, item: String) {
    if into.len() < MAX_ITEMS && !into.contains(&item) {
        into.push(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_add_up_to_the_last_height_and_each_problem_once() {
        let messages = [
            r#"{"jsonrpc":"2.0","method":"ui/notifications/size-changed","params":{"height":10}}"#,
            "not json",
            r#"{"method":"openthrottle/render-blocked","params":{"blocked":["frame-src https://x.test/"]}}"#,
            r#"{"jsonrpc":"2.0","method":"ui/notifications/size-changed","params":{"height":120.2}}"#,
            r#"{"method":"openthrottle/render-report","params":{"height":5,"errors":["boom"," boom ",""],"blocked":["img-src https://x.test/a.png","frame-src https://x.test/"]}}"#,
            r#"{"method":"ui/open-link","params":{"url":"https://x.test/"}}"#,
        ];
        assert_eq!(
            Collected::from_messages(&messages),
            Collected {
                height: Some(121),
                console_errors: vec!["boom".to_owned()],
                blocked: vec![
                    "frame-src https://x.test/".to_owned(),
                    "img-src https://x.test/a.png".to_owned(),
                ],
                settled: true,
            }
        );
    }

    #[test]
    fn a_page_that_never_reported_has_no_height_and_did_not_settle() {
        assert_eq!(Collected::from_messages::<&str>(&[]), Collected::default());
        let only_report = [r#"{"method":"openthrottle/render-report","params":{"height":0}}"#];
        let collected = Collected::from_messages(&only_report);
        assert_eq!(collected.height, Some(0));
        assert!(collected.settled);
    }

    #[test]
    fn the_job_and_shots_round_trip_as_json() {
        let shot = Shot {
            scheme: Scheme::Dark,
            height: Some(40),
            png: Some("iVBORw0KGgo=".to_owned()),
            blank: false,
            console_errors: vec![],
            blocked: vec![],
            settled: true,
        };
        let json = serde_json::to_value(&shot).expect("json");
        assert_eq!(json["scheme"], "dark");
        assert_eq!(json["consoleErrors"], serde_json::json!([]));
        assert_eq!(serde_json::from_value::<Shot>(json).expect("shot"), shot);
    }
}
