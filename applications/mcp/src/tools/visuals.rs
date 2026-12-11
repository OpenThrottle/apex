//! show_visual (plan 01a2344c): publish HTML into the chat, rendered sandboxed above the reply.
//! check_visual: render it first, as the chat would, and see it without publishing it.
//!
//! show_visual needs no daemon call: the agent's call is stored with the turn as its `toolCall`
//! event, and the apps render the input from there. It validates the input the way the apps read
//! it, so "shown" is true. Local images are inlined as `data:` URLs first ([`images`]), so the
//! sandbox, which has no file access, can show them. check_visual prepares the input the same way
//! and hands it to the render check ([`crate::render`]).

mod check;
mod images;

use std::path::Path;
use std::sync::Arc;

use ot_client::domain::{VISUAL_HTML_MAX_BYTES, VISUAL_TITLE_MAX, Visual, VisualWarning};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, tool};

/// The render check's tool.
const CHECK_TOOL: &str = "check_visual";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Show, _, _>(
            ot_client::domain::VISUAL_TOOL,
            format!(
                "Show the user a visual in the OpenThrottle chat: HTML (a chart, a diagram, a \
                 table, a mockup) rendered inline above your reply and kept with the conversation. \
                 It renders sandboxed: no network (no CDNs, fetches or remote images), inline \
                 <script> and <style> only, no forms or frames. Local images are fine: an <img \
                 src>, srcset, inline SVG <image href> or CSS url() that names a local PNG, JPEG, \
                 GIF, WebP or SVG file (relative to your working folder, absolute, or file://) is \
                 inlined for you; remote image URLs still will not load. The app's design tokens \
                 are CSS variables (--ot-color-text, --ot-color-surface-raised, --ot-color-border, \
                 --ot-color-tone-active, --ot-space-md, --ot-font-size-body, ...) and follow light \
                 and dark mode; the page background is transparent. The frame is as wide as the \
                 reply and as tall as the content. html is at most {} KiB after images are \
                 inlined; title (one line, at most {VISUAL_TITLE_MAX} characters) labels it. The \
                 result's warnings name anything in the html the sandbox will block; fix them and \
                 call again. Before showing a visual, call {CHECK_TOOL} with the same arguments \
                 to see it rendered, light and dark, and fix what looks wrong: it publishes \
                 nothing. Outside an OpenThrottle chat nothing is shown.",
                VISUAL_HTML_MAX_BYTES / 1024
            ),
            show_visual,
        ),
        tool::<Show, _, _>(
            CHECK_TOOL,
            format!(
                "Render a visual exactly as {visual} would show it in the chat, without showing \
                 it to the user: the same sandbox, design tokens and reply width, light and dark. \
                 Takes the same arguments as {visual}. Returns a PNG of each appearance, the \
                 rendered height, console errors, and requests the sandbox blocked, plus the \
                 static warnings {visual} gives. A render that shows nothing (zero height, or \
                 blank) is called out. Look at the images, fix what is wrong, check again, then \
                 call {visual}. Rendering needs macOS; elsewhere only the static warnings come \
                 back.",
                visual = ot_client::domain::VISUAL_TOOL,
            ),
            check::check_visual,
        ),
    ]
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Show {
    /// The visual: an HTML fragment or a whole document.
    html: String,
    /// One line naming the visual.
    #[serde(default)]
    title: Option<String>,
}

async fn show_visual(shared: Arc<Shared>, args: Show) -> ToolResult {
    let cwd = shared.cwd().map(Path::to_path_buf);
    let (visual, images) = tokio::task::spawn_blocking(move || prepare(args, cwd.as_deref()))
        .await
        .map_err(|err| ToolError::new(format!("inlining local images failed: {err}")))??;
    let bytes = visual.html.len();
    let detail = match images {
        0 => format!("{bytes} bytes of HTML"),
        1 => format!("{bytes} bytes of HTML, 1 local image inlined"),
        n => format!("{bytes} bytes of HTML, {n} local images inlined"),
    };
    let warnings = visual.warnings();
    let mut text = match &visual.title {
        Some(title) => format!("Shown above your reply: {title} ({detail})."),
        None => format!("Shown above your reply ({detail})."),
    };
    text.push_str(&warning_line(&warnings));
    Ok(Outcome::new(
        text,
        json!({
            "shown": true,
            "title": visual.title,
            "bytes": bytes,
            "images": images,
            "warnings": warnings,
        }),
    ))
}

/// One short line naming what the sandbox will block, so the agent can fix it and call again;
/// empty when nothing will be.
fn warning_line(warnings: &[VisualWarning]) -> String {
    if warnings.is_empty() {
        return String::new();
    }
    let list = warnings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        " The sandbox will block {} thing{}: {list}. Fix and call show_visual again.",
        warnings.len(),
        if warnings.len() == 1 { "" } else { "s" }
    )
}

/// The visual with its local images inlined, validated, and how many images were inlined. The
/// size cap applies to the HTML after inlining.
fn prepare(args: Show, cwd: Option<&Path>) -> Result<(Visual, usize), ToolError> {
    let inlined = images::inline_local_images(&args.html, cwd)
        .map_err(|err| ToolError::new(err.to_string()))?;
    if inlined.images > 0 && inlined.html.len() > VISUAL_HTML_MAX_BYTES {
        return Err(ToolError::new(format!(
            "html is {} bytes after inlining {} local image{}, which added {} bytes; the most a \
             visual may be is {VISUAL_HTML_MAX_BYTES} bytes. Downscale or compress the images, \
             or show fewer.",
            inlined.html.len(),
            inlined.images,
            if inlined.images == 1 { "" } else { "s" },
            inlined.added_bytes,
        )));
    }
    let input = serde_json::to_value(Show {
        html: inlined.html,
        title: args.title,
    })
    .map_err(|err| ToolError::new(err.to_string()))?;
    let visual = Visual::from_input(&input).map_err(|err| ToolError::new(err.to_string()))?;
    Ok((visual, inlined.images))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(html: impl Into<String>) -> Show {
        Show {
            html: html.into(),
            title: Some("Logo".to_owned()),
        }
    }

    #[test]
    fn local_images_are_inlined_before_validation() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("a.gif"), b"GIF89a....").expect("gif");
        let (visual, images) =
            prepare(show("<img src=\"a.gif\">"), Some(dir.path())).expect("shown");
        assert_eq!(
            visual.html,
            "<img src=\"data:image/gif;base64,R0lGODlhLi4uLg==\">"
        );
        assert_eq!(images, 1);
    }

    #[test]
    fn warnings_are_listed_on_one_line() {
        let (visual, _) = prepare(
            show("<img src=\"https://x.test/a.png\"><form></form>"),
            None,
        )
        .expect("shown despite warnings");
        assert_eq!(
            warning_line(&visual.warnings()),
            " The sandbox will block 2 things: remote URL https://x.test/a.png will not load (no \
             network); <form> will not submit (forms are blocked). Fix and call show_visual again."
        );
        let (clean, _) = prepare(show("<p>hi</p>"), None).expect("shown");
        assert_eq!(warning_line(&clean.warnings()), "");
    }

    #[test]
    fn the_cap_applies_after_inlining() {
        let dir = tempfile::tempdir().expect("temp dir");
        // 300 KiB of PNG: under the cap on its own, over it once base64 encodes it twice over.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(300 * 1024, 0);
        std::fs::write(dir.path().join("big.png"), &png).expect("png");
        let html = "<img src=\"big.png\"><img src=\"big.png\">";
        assert!(html.len() < VISUAL_HTML_MAX_BYTES);
        let Err(err) = prepare(show(html), Some(dir.path())) else {
            panic!("over the cap after inlining");
        };
        let message = err.to_string();
        assert!(
            message.contains("after inlining 1 local image, which added"),
            "{message}"
        );
        assert!(
            message.contains(&format!("{VISUAL_HTML_MAX_BYTES} bytes")),
            "{message}"
        );
    }
}
