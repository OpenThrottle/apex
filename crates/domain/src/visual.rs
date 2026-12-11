//! Visual replies (plan 01a2344c): HTML an agent publishes into the chat with ot-mcp's
//! [`VISUAL_TOOL`], rendered sandboxed above its reply.
//!
//! The tool call is the record: its input is stored with the turn as the `toolCall` chat event
//! (ADR-24), so a visual re-renders from history like any other part of the reply. ot-mcp
//! validates the input with [`Visual::from_input`] before it says "shown", and the apps read it
//! back with the same function.
//!
//! **Inlined local images.** ot-mcp rewrites the local images a visual names into `data:` URLs,
//! which the input cannot carry: it is the agent's own HTML, with the paths. So ot-mcp keeps the
//! rewritten HTML in otd (`visual.record`, under its SHA-256) and its result names it as
//! `ot-visual:<id>` ([`visual_record_ref`]). The apps draw that HTML when a call's result names
//! one, and the input otherwise (a visual with no local image, or one shown before this). The
//! result stays a few words for the agent, whatever the images weigh.

mod checks;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use checks::{VisualWarning, VisualWarningKind};

/// The ot-mcp tool that publishes a visual. Agents see it as `mcp__<server>__show_visual`.
pub const VISUAL_TOOL: &str = "show_visual";

/// The largest visual, in bytes of HTML. Inline scripts, styles and `data:` images count.
pub const VISUAL_HTML_MAX_BYTES: usize = 512 * 1024;

/// What names kept visual HTML in a `show_visual` result: `ot-visual:<id>`, the id being the
/// SHA-256 of the HTML in lowercase hex.
pub const VISUAL_RECORD_PREFIX: &str = "ot-visual:";

/// The longest visual title, in characters.
pub const VISUAL_TITLE_MAX: usize = 120;

/// A visual reply, as the tool's input carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visual {
    /// An HTML fragment or a whole document.
    pub html: String,
    /// One line naming it, for the frame's label; none when the agent gave none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Why a visual's input was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VisualError {
    #[error("html is required")]
    MissingHtml,
    #[error("html is {bytes} bytes; the most a visual may be is {VISUAL_HTML_MAX_BYTES}")]
    TooLarge { bytes: usize },
    #[error("title is longer than {VISUAL_TITLE_MAX} characters")]
    TitleTooLong,
}

impl Visual {
    /// The visual in a tool call's `input`: `html` (required, not blank, at most
    /// [`VISUAL_HTML_MAX_BYTES`]) and `title` (optional; blank is none, at most
    /// [`VISUAL_TITLE_MAX`] characters, whitespace collapsed).
    pub fn from_input(input: &Value) -> Result<Self, VisualError> {
        let html = input
            .get("html")
            .and_then(Value::as_str)
            .filter(|html| !html.trim().is_empty())
            .ok_or(VisualError::MissingHtml)?;
        if html.len() > VISUAL_HTML_MAX_BYTES {
            return Err(VisualError::TooLarge { bytes: html.len() });
        }
        let title = input
            .get("title")
            .and_then(Value::as_str)
            .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|title| !title.is_empty());
        if title
            .as_ref()
            .is_some_and(|title| title.chars().count() > VISUAL_TITLE_MAX)
        {
            return Err(VisualError::TitleTooLong);
        }
        Ok(Self {
            html: html.to_owned(),
            title,
        })
    }
}

/// An MCP tool's server and tool name, from the name an agent calls it by
/// (`mcp__<server>__<tool>`, Claude Code's form). `None` for a built-in tool.
#[must_use]
pub fn mcp_tool_parts(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

/// Whether the tool an agent called `name` is [`VISUAL_TOOL`], from any MCP server, or bare.
#[must_use]
pub fn is_visual_tool(name: &str) -> bool {
    mcp_tool_parts(name).map_or(name, |(_, tool)| tool) == VISUAL_TOOL
}

/// The first `ui://` URI in a tool result's text: where a server names the MCP App resource that
/// shows the result (plan 01a2344c).
#[must_use]
pub fn ui_resource_uri(text: &str) -> Option<&str> {
    let start = text.find("ui://")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '`'))
        .unwrap_or(rest.len());
    let uri = rest[..end].trim_end_matches(['.', ',', ';']);
    (uri.len() > "ui://".len()).then_some(uri)
}

/// Whether `id` can be a kept visual's id: 64 lowercase hex digits.
#[must_use]
pub fn is_visual_record_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The kept visual a `show_visual` result's text names (`ot-visual:<id>`), wherever it is in the
/// text: a driver may report the result's text, or its structured content as JSON.
#[must_use]
pub fn visual_record_ref(text: &str) -> Option<&str> {
    text.match_indices(VISUAL_RECORD_PREFIX)
        .find_map(|(at, _)| {
            let id = text.get(at + VISUAL_RECORD_PREFIX.len()..)?.get(..64)?;
            is_visual_record_id(id).then_some(id)
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_tool_is_known_by_any_server_prefix() {
        assert!(is_visual_tool("show_visual"));
        assert!(is_visual_tool("mcp__openthrottle-apex__show_visual"));
        assert!(is_visual_tool("mcp__ot__show_visual"));
        assert!(!is_visual_tool("mcp__ot__show_visuals"));
        assert!(!is_visual_tool("Bash"));
        assert!(!is_visual_tool("mcp____show_visual"));
        assert_eq!(
            mcp_tool_parts("mcp__github__create_issue"),
            Some(("github", "create_issue"))
        );
        assert_eq!(mcp_tool_parts("Read"), None);
    }

    #[test]
    fn a_result_names_its_app_by_uri() {
        assert_eq!(
            ui_resource_uri("Open {\"uri\":\"ui://weather/forecast\"} now"),
            Some("ui://weather/forecast")
        );
        assert_eq!(ui_resource_uri("see ui://chart/42."), Some("ui://chart/42"));
        assert_eq!(ui_resource_uri("no app here"), None);
        assert_eq!(ui_resource_uri("ui:// "), None);
    }

    #[test]
    fn input_is_validated() {
        let visual = Visual::from_input(&json!({"html": "<svg/>", "title": "  Build\n times "}));
        assert_eq!(
            visual,
            Ok(Visual {
                html: "<svg/>".to_owned(),
                title: Some("Build times".to_owned()),
            })
        );
        assert_eq!(
            Visual::from_input(&json!({"html": "<p>x</p>", "title": " "})).map(|v| v.title),
            Ok(None)
        );
        assert_eq!(
            Visual::from_input(&json!({"html": "  "})),
            Err(VisualError::MissingHtml)
        );
        assert_eq!(
            Visual::from_input(&json!({"title": "t"})),
            Err(VisualError::MissingHtml)
        );
        let big = "x".repeat(VISUAL_HTML_MAX_BYTES + 1);
        assert_eq!(
            Visual::from_input(&json!({ "html": big })),
            Err(VisualError::TooLarge {
                bytes: VISUAL_HTML_MAX_BYTES + 1
            })
        );
        let long = "t".repeat(VISUAL_TITLE_MAX + 1);
        assert_eq!(
            Visual::from_input(&json!({"html": "x", "title": long})),
            Err(VisualError::TitleTooLong)
        );
    }

    #[test]
    fn a_result_names_its_kept_html() {
        let id = "ab".repeat(32);
        let text =
            format!("Shown above your reply (1 local image inlined, kept as ot-visual:{id}).");
        assert_eq!(visual_record_ref(&text), Some(id.as_str()));
        let json = format!(r#"{{"shown":true,"visual":"ot-visual:{id}"}}"#);
        assert_eq!(visual_record_ref(&json), Some(id.as_str()));
        assert_eq!(
            visual_record_ref("Shown above your reply (12 bytes of HTML)."),
            None
        );
        assert_eq!(visual_record_ref("ot-visual:abc"), None);
        assert_eq!(
            visual_record_ref(&format!("ot-visual:{}", "AB".repeat(32))),
            None
        );
        assert!(is_visual_record_id(&id));
        assert!(!is_visual_record_id(&id[1..]));
    }
}
