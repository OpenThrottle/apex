//! A tool's name as the user reads it. Agents call tools by machine names (`mcp__<server>__<tool>`,
//! `spawn_agent`, `TodoWrite`); a step row, an approval card and the live line say them in words
//! ("Register plan run", with the server "openthrottle" apart).
//!
//! Display only: rules, allowed commands, matching and stored data keep the agent's own name.

use ot_client::domain::mcp_tool_parts;

use crate::conversation::ToolCategory;

/// A tool's name in words, and the MCP server it comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolName {
    /// "Register plan run".
    pub name: String,
    /// "openthrottle", as the agent names it; none for a tool of the agent's own.
    pub server: Option<String>,
}

impl ToolName {
    /// The words for the tool an agent calls `raw`. A malformed `mcp__` name has no server and loses
    /// only the prefix; a name that is not plain letters, digits and separators stays as it is.
    #[must_use]
    pub fn of(raw: &str) -> Self {
        let (server, tool) = match mcp_tool_parts(raw) {
            Some((server, tool)) => (Some(server.to_owned()), tool),
            None => (None, raw.strip_prefix("mcp__").unwrap_or(raw)),
        };
        Self {
            name: words(tool)
                .unwrap_or_else(|| if server.is_some() { tool } else { raw }.to_owned()),
            server,
        }
    }

    /// Both in one line: "Register plan run (openthrottle)".
    #[must_use]
    pub fn label(&self) -> String {
        match &self.server {
            Some(server) => format!("{} ({server})", self.name),
            None => self.name.clone(),
        }
    }
}

/// How a line of text names the tool `raw`: in words for an MCP or custom tool, and by the agent's
/// own name for a kind the app knows ("Bash", "WebFetch").
#[must_use]
pub fn tool_label(raw: &str) -> String {
    if ToolCategory::of_tool(raw) == ToolCategory::Other {
        ToolName::of(raw).label()
    } else {
        raw.to_owned()
    }
}

/// `name` in sentence case, split at separators and at camelCase humps. An all-capitals word of
/// several letters is an abbreviation and stays. None when there is no word, or a character that is no
/// part of an identifier.
fn words(name: &str) -> Option<String> {
    let separator = |c: char| matches!(c, '_' | '-' | '.' | '/' | ':');
    if !name.chars().all(|c| c.is_alphanumeric() || separator(c)) {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for part in name.split(separator) {
        let chars: Vec<char> = part.chars().collect();
        let mut word = String::new();
        for (i, &c) in chars.iter().enumerate() {
            let hump = c.is_uppercase()
                && i > 0
                && (!chars[i - 1].is_uppercase()
                    || chars.get(i + 1).is_some_and(|next| next.is_lowercase()));
            if hump {
                out.push(std::mem::take(&mut word));
            }
            word.push(c);
        }
        out.push(word);
    }
    out.retain(|word| !word.is_empty());
    for (i, word) in out.iter_mut().enumerate() {
        let abbreviation = word.chars().count() > 1 && !word.chars().any(char::is_lowercase);
        if abbreviation {
            continue;
        }
        let lower = word.to_lowercase();
        let mut chars = lower.chars();
        *word = match chars.next() {
            Some(first) if i == 0 => first.to_uppercase().chain(chars).collect(),
            _ => lower,
        };
    }
    (!out.is_empty()).then(|| out.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_reads_in_words_with_its_server_apart() {
        for (raw, name, server) in [
            (
                "mcp__openthrottle__register_plan_run",
                "Register plan run",
                Some("openthrottle"),
            ),
            // The server's own name is kept; a tool may have separators of its own.
            (
                "mcp__claude_ai_Linear__get-issue__v2",
                "Get issue v2",
                Some("claude_ai_Linear"),
            ),
            ("mcp__x__health", "Health", Some("x")),
            // One word.
            ("Task", "Task", None),
            ("task", "Task", None),
            // Custom names.
            ("spawn_agent", "Spawn agent", None),
            ("TodoWrite", "Todo write", None),
            ("fetchPageHTML", "Fetch page HTML", None),
            ("readURLNow", "Read URL now", None),
            ("SQL", "SQL", None),
            // Malformed `mcp__` names.
            ("mcp__openthrottle", "Openthrottle", None),
            ("mcp____show_visual", "Show visual", None),
            ("mcp__server__", "Server", None),
            ("mcp__", "mcp__", None),
            ("", "", None),
            // Not an identifier: as it is.
            ("Run the tests!", "Run the tests!", None),
            ("mcp__x__do it", "do it", Some("x")),
        ] {
            let got = ToolName::of(raw);
            assert_eq!(
                (got.name.as_str(), got.server.as_deref()),
                (name, server),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_line_keeps_the_names_of_the_kinds_the_app_knows() {
        assert_eq!(tool_label("Bash"), "Bash");
        assert_eq!(tool_label("WebFetch"), "WebFetch");
        assert_eq!(tool_label("spawn_agent"), "Spawn agent");
        assert_eq!(
            tool_label("mcp__openthrottle__register_plan_run"),
            "Register plan run (openthrottle)"
        );
    }
}
