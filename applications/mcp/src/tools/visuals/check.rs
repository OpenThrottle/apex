//! check_visual: render a visual as show_visual would show it, and tell the agent what came out.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_app_core::sandbox::{self, MAX_HEIGHT};
use ot_client::domain::VisualWarning;
use serde_json::json;

use super::{Show, prepare, warning_line};
use crate::render::{Job, Page, Platform, Rendered, Renderer, Scheme, Shot};
use crate::state::Shared;
use crate::support::{Outcome, ToolError, ToolResult};

pub(super) async fn check_visual(shared: Arc<Shared>, args: Show) -> ToolResult {
    check(args, shared.cwd().map(Path::to_path_buf), &Platform).await
}

/// `ot-mcp --render-html`: the visual HTML on stdin drawn as the chat shows it, light, and the PNG
/// on stdout. The loop runs this to give an agent a picture of a design. Fails when nothing drew.
pub(crate) async fn render_html_to_stdout() -> anyhow::Result<()> {
    use std::io::{Read, Write};

    use anyhow::Context;
    use base64::Engine;

    let mut html = String::new();
    std::io::stdin()
        .read_to_string(&mut html)
        .context("reading the visual")?;
    let preview = sandbox::preview(&html, false);
    let job = Job {
        width: preview.width,
        pages: vec![Page {
            scheme: Scheme::Light,
            html: preview.page,
        }],
    };
    let shots = match Platform.render(&job).await {
        Rendered::Shots(shots) => shots,
        Rendered::Unavailable(reason) | Rendered::Failed(reason) => anyhow::bail!(reason),
    };
    let png = shots
        .into_iter()
        .find_map(|shot| shot.png)
        .context("nothing was drawn")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png)
        .context("reading the snapshot")?;
    std::io::stdout()
        .write_all(&bytes)
        .context("writing the snapshot")
}

/// The check, with the renderer to use: the platform's, or a test's fake.
async fn check(args: Show, cwd: Option<PathBuf>, renderer: &dyn Renderer) -> ToolResult {
    let (visual, images) = tokio::task::spawn_blocking(move || prepare(args, cwd.as_deref()))
        .await
        .map_err(|err| ToolError::new(format!("inlining local images failed: {err}")))??;
    let warnings = visual.warnings();
    let previews =
        Scheme::BOTH.map(|scheme| (scheme, sandbox::preview(&visual.html, scheme.is_dark())));
    let job = Job {
        width: previews[0].1.width,
        pages: previews
            .into_iter()
            .map(|(scheme, preview)| Page {
                scheme,
                html: preview.page,
            })
            .collect(),
    };
    let rendered = renderer.render(&job).await;
    Ok(report(&job, rendered, &warnings, visual.html.len(), images))
}

/// The result: one paragraph of text the agent can act on, the same facts as JSON, and a PNG per
/// appearance that rendered.
fn report(
    job: &Job,
    rendered: Rendered,
    warnings: &[VisualWarning],
    bytes: usize,
    images: usize,
) -> Outcome {
    let shots = match rendered {
        Rendered::Shots(shots) => shots,
        Rendered::Unavailable(reason) => return not_rendered(&reason, warnings, bytes, images),
        Rendered::Failed(err) => {
            return not_rendered(
                &format!("the renderer failed ({err})"),
                warnings,
                bytes,
                images,
            );
        }
    };
    let mut text = format!(
        "Rendered as a reply shows it, {} px wide; nothing was shown to the user.",
        job.width
    );
    for shot in &shots {
        let _ = write!(text, " {}", describe(shot));
    }
    let errors = union(shots.iter().map(|shot| &shot.console_errors));
    let blocked = union(shots.iter().map(|shot| &shot.blocked));
    if errors.is_empty() {
        text.push_str(" No console errors.");
    } else {
        let _ = write!(text, " Console errors: {}.", errors.join("; "));
    }
    if blocked.is_empty() {
        text.push_str(" The sandbox blocked nothing.");
    } else {
        let _ = write!(text, " The sandbox blocked: {}.", blocked.join("; "));
    }
    text.push_str(&warning_line(warnings).replace("show_visual again", "check_visual again"));
    let attached: Vec<&str> = shots
        .iter()
        .filter(|shot| shot.png.is_some())
        .map(|shot| shot.scheme.name())
        .collect();
    if !attached.is_empty() {
        let _ = write!(text, " Snapshots below: {}.", attached.join(", then "));
    }
    let mut outcome = Outcome::new(
        text,
        json!({
            "rendered": true,
            "width": job.width,
            "bytes": bytes,
            "images": images,
            "renders": shots.iter().map(|shot| json!({
                "scheme": shot.scheme,
                "height": shot.height,
                "blank": shot.blank,
                "settled": shot.settled,
                "consoleErrors": shot.console_errors,
                "blocked": shot.blocked,
            })).collect::<Vec<_>>(),
            "warnings": warnings,
        }),
    );
    for shot in shots {
        if let Some(png) = shot.png {
            outcome.add_image(png, "image/png");
        }
    }
    outcome
}

/// One sentence on how `shot` came out.
fn describe(shot: &Shot) -> String {
    let scheme = match shot.scheme {
        Scheme::Light => "Light",
        Scheme::Dark => "Dark",
    };
    let mut sentence = match shot.height {
        None | Some(0) => format!(
            "{scheme}: shows nothing (0 px tall: the content has no height; check for \
             display:none, absolute positioning or content that never rendered)."
        ),
        Some(_) if shot.blank => format!(
            "{scheme}: shows nothing (blank: every pixel is the background; check colours \
             and that scripts drew anything)."
        ),
        Some(height) if f64::from(height) > MAX_HEIGHT => format!(
            "{scheme}: {height} px tall; the chat cuts it at {MAX_HEIGHT} px, so the snapshot \
             shows only the top."
        ),
        Some(height) => format!("{scheme}: {height} px tall."),
    };
    if !shot.settled {
        sentence.push_str(" It had not finished loading when the time ran out.");
    }
    if shot.height.is_some_and(|height| height > 0) && shot.png.is_none() {
        sentence.push_str(" No snapshot could be taken.");
    }
    sentence
}

/// Each item of `lists` once, in the order first seen.
fn union<'a>(lists: impl Iterator<Item = &'a Vec<String>>) -> Vec<&'a str> {
    let mut all: Vec<&str> = Vec::new();
    for item in lists.flatten() {
        if !all.contains(&item.as_str()) {
            all.push(item);
        }
    }
    all
}

/// The result when nothing rendered: why, and the static warnings, which still apply.
fn not_rendered(reason: &str, warnings: &[VisualWarning], bytes: usize, images: usize) -> Outcome {
    let mut text = format!("Not rendered: {reason}. Only the static checks ran.");
    if warnings.is_empty() {
        text.push_str(" They found nothing the sandbox will block.");
    } else {
        text.push_str(&warning_line(warnings).replace("show_visual again", "check_visual again"));
    }
    Outcome::new(
        text,
        json!({
            "rendered": false,
            "reason": reason,
            "bytes": bytes,
            "images": images,
            "warnings": warnings,
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::render::RenderFuture;

    /// Answers with `answer`, made from the job it was given, and keeps the job.
    struct Fake {
        answer: fn(&Job) -> Rendered,
        seen: Mutex<Option<Job>>,
    }

    impl Fake {
        fn new(answer: fn(&Job) -> Rendered) -> Self {
            Self {
                answer,
                seen: Mutex::new(None),
            }
        }
    }

    impl Renderer for Fake {
        fn render<'a>(&'a self, job: &'a Job) -> RenderFuture<'a> {
            if let Ok(mut seen) = self.seen.lock() {
                *seen = Some(job.clone());
            }
            let answer = (self.answer)(job);
            Box::pin(async move { answer })
        }
    }

    fn show(html: &str) -> Show {
        Show {
            html: html.to_owned(),
            title: None,
        }
    }

    fn shot(scheme: Scheme, height: u32) -> Shot {
        Shot {
            scheme,
            height: Some(height),
            png: Some(format!("{}-png", scheme.name())),
            blank: false,
            console_errors: Vec::new(),
            blocked: Vec::new(),
            settled: true,
        }
    }

    fn both(height: u32) -> Rendered {
        Rendered::Shots(vec![
            shot(Scheme::Light, height),
            shot(Scheme::Dark, height),
        ])
    }

    fn images_of(outcome: &Outcome) -> Vec<String> {
        let result = format!("{outcome:?}");
        ["light-png", "dark-png"]
            .into_iter()
            .filter(|png| result.contains(png))
            .map(str::to_owned)
            .collect()
    }

    #[tokio::test]
    async fn renders_the_apps_sandbox_page_light_and_dark_and_attaches_both() {
        let fake = Fake::new(|_| both(120));
        let outcome = check(show("<p>hello</p>"), None, &fake)
            .await
            .expect("checked");
        let job = fake.seen.lock().expect("lock").take().expect("rendered");
        assert_eq!(job.width, 780);
        let schemes: Vec<Scheme> = job.pages.iter().map(|page| page.scheme).collect();
        assert_eq!(schemes, [Scheme::Light, Scheme::Dark]);
        // The apps' own host page: the sandboxed frame, its policy, the forced scheme.
        assert!(job.pages[0].html.contains("sandbox=\"allow-scripts\""));
        assert!(job.pages[0].html.contains("Content-Security-Policy"));
        assert!(job.pages[0].html.contains("hello"));
        assert!(job.pages[1].html.contains("data-scheme=&quot;dark&quot;"));

        assert_eq!(
            outcome.text,
            "Rendered as a reply shows it, 780 px wide; nothing was shown to the user. Light: \
             120 px tall. Dark: 120 px tall. No console errors. The sandbox blocked nothing. \
             Snapshots below: light, then dark."
        );
        assert_eq!(outcome.data["rendered"], true);
        assert_eq!(outcome.data["renders"][1]["height"], 120);
        assert_eq!(images_of(&outcome), ["light-png", "dark-png"]);
    }

    #[tokio::test]
    async fn an_empty_render_is_called_out() {
        let fake = Fake::new(|_| {
            let mut light = shot(Scheme::Light, 0);
            light.png = None;
            light.blank = true;
            let mut dark = shot(Scheme::Dark, 80);
            dark.blank = true;
            Rendered::Shots(vec![light, dark])
        });
        let outcome = check(show("<div hidden>x</div>"), None, &fake)
            .await
            .expect("checked");
        assert!(
            outcome.text.contains("Light: shows nothing (0 px tall"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("Dark: shows nothing (blank"),
            "{}",
            outcome.text
        );
        assert_eq!(outcome.data["renders"][0]["blank"], true);
        assert_eq!(outcome.data["renders"][1]["blank"], true);
        assert_eq!(images_of(&outcome), ["dark-png"]);
    }

    #[tokio::test]
    async fn console_errors_and_blocked_requests_are_listed_once() {
        let fake = Fake::new(|_| {
            let mut light = shot(Scheme::Light, 50);
            light.console_errors = vec!["ReferenceError: Chart is not defined".to_owned()];
            light.blocked = vec!["script-src refused https://cdn.test/chart.js".to_owned()];
            let mut dark = light.clone();
            dark.scheme = Scheme::Dark;
            dark.png = Some("dark-png".to_owned());
            dark.settled = false;
            Rendered::Shots(vec![light, dark])
        });
        let html = "<script src=\"https://cdn.test/chart.js\"></script>";
        let outcome = check(show(html), None, &fake).await.expect("checked");
        assert!(
            outcome.text.contains(
                " Console errors: ReferenceError: Chart is not defined. The sandbox blocked: \
                 script-src refused https://cdn.test/chart.js."
            ),
            "{}",
            outcome.text
        );
        assert!(
            outcome
                .text
                .contains("Dark: 50 px tall. It had not finished loading")
        );
        // The static warnings come too, pointing back at the check.
        assert!(
            outcome.text.contains("Fix and call check_visual again."),
            "{}",
            outcome.text
        );
        assert_eq!(outcome.data["warnings"].as_array().map(Vec::len), Some(1));
    }

    #[tokio::test]
    async fn taller_than_the_chat_allows_is_noted() {
        let fake = Fake::new(|_| both(5000));
        let outcome = check(show("<p>long</p>"), None, &fake)
            .await
            .expect("checked");
        assert!(
            outcome
                .text
                .contains("Light: 5000 px tall; the chat cuts it at 4000 px"),
            "{}",
            outcome.text
        );
    }

    #[tokio::test]
    async fn without_a_renderer_the_static_warnings_still_come_back() {
        let fake = Fake::new(|_| Rendered::Unavailable("no renderer here".to_owned()));
        let outcome = check(show("<form></form>"), None, &fake)
            .await
            .expect("checked");
        assert_eq!(
            outcome.text,
            "Not rendered: no renderer here. Only the static checks ran. The sandbox will block \
             1 thing: <form> will not submit (forms are blocked). Fix and call check_visual again."
        );
        assert_eq!(outcome.data["rendered"], false);
        assert!(images_of(&outcome).is_empty());

        let failed = Fake::new(|_| Rendered::Failed("it crashed".to_owned()));
        let outcome = check(show("<p>fine</p>"), None, &failed)
            .await
            .expect("checked");
        assert_eq!(
            outcome.text,
            "Not rendered: the renderer failed (it crashed). Only the static checks ran. They \
             found nothing the sandbox will block."
        );
    }

    #[tokio::test]
    async fn input_show_visual_refuses_is_refused_before_rendering() {
        let fake = Fake::new(|_| both(10));
        assert!(check(show("   "), None, &fake).await.is_err());
        assert!(fake.seen.lock().expect("lock").is_none());
    }
}
