//! show_visual (plan 01a2344c): publish HTML into the chat, rendered sandboxed above the reply.
//!
//! The tool needs no daemon call: the agent's call is stored with the turn as its `toolCall` event,
//! and the apps render the input from there. It validates the input the way the apps read it, so
//! "shown" is true.

use std::sync::Arc;

use ot_client::domain::{VISUAL_HTML_MAX_BYTES, VISUAL_TITLE_MAX, Visual};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Show, _, _>(
        ot_client::domain::VISUAL_TOOL,
        format!(
            "Show the user a visual in the OpenThrottle chat: HTML (a chart, a diagram, a table, a \
             mockup) rendered inline above your reply and kept with the conversation. It renders \
             sandboxed: no network (no CDNs, fetches or remote images; inline everything, images as \
             data: URLs), inline <script> and <style> only, no forms or frames. The app's design \
             tokens are CSS variables (--ot-color-text, --ot-color-surface-raised, \
             --ot-color-border, --ot-color-tone-active, --ot-space-md, --ot-font-size-body, ...) \
             and follow light and dark mode; the page background is transparent. The frame is as \
             wide as the reply and as tall as the content. html is at most {} KiB; title (one \
             line, at most {VISUAL_TITLE_MAX} characters) labels it. Outside an OpenThrottle chat \
             nothing is shown.",
            VISUAL_HTML_MAX_BYTES / 1024
        ),
        show_visual,
    )]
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

async fn show_visual(_shared: Arc<Shared>, args: Show) -> ToolResult {
    let input = serde_json::to_value(&args)?;
    let visual = Visual::from_input(&input).map_err(|err| ToolError::new(err.to_string()))?;
    let bytes = visual.html.len();
    Ok(Outcome::new(
        match &visual.title {
            Some(title) => format!("Shown above your reply: {title} ({bytes} bytes of HTML)."),
            None => format!("Shown above your reply ({bytes} bytes of HTML)."),
        },
        json!({ "shown": true, "title": visual.title, "bytes": bytes }),
    ))
}
