//! The agent CLI's own `/` commands (plan 01a29437): its built-ins and the user's and the
//! repository's custom ones, as each CLI reports them, and what keeps one first in a prompt.

use serde::{Deserialize, Serialize};

/// The most characters of a command's description that are kept.
const DESCRIPTION_MAX: usize = 300;

/// One command an agent CLI runs when a prompt starts with `/<name>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommand {
    /// Without the slash.
    pub name: String,
    /// One line; empty when the CLI gives none.
    pub description: String,
}

impl AgentCommand {
    /// A command as a CLI reports it, or `None` for a name that cannot be typed after a `/`.
    /// A leading slash is dropped and only the description's first line is kept.
    #[must_use]
    pub fn reported(name: &str, description: &str) -> Option<Self> {
        let name = name.strip_prefix('/').unwrap_or(name);
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c == '/') {
            return None;
        }
        Some(Self {
            name: name.to_owned(),
            description: description
                .trim()
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(DESCRIPTION_MAX)
                .collect(),
        })
    }
}

/// Whether `prompt` starts with a `/command`, which a CLI runs only while it is first. A path
/// (`/usr/bin`) is not one.
#[must_use]
pub fn starts_with_command(prompt: &str) -> bool {
    prompt
        .strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// `prompt` with `preamble` ahead of it, or after it when the prompt is a `/command`, so the
/// command stays first and the preamble reaches the agent among its arguments.
#[must_use]
pub fn with_preamble(preamble: &str, prompt: &str) -> String {
    if starts_with_command(prompt) {
        format!("{}\n\n{preamble}", prompt.trim_end())
    } else {
        format!("{preamble}\n\n{prompt}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_stays_first() {
        assert_eq!(with_preamble("note", "/probe a b"), "/probe a b\n\nnote");
        assert_eq!(with_preamble("note", "hello"), "note\n\nhello");
        assert_eq!(
            with_preamble("note", "/usr/bin is gone"),
            "note\n\n/usr/bin is gone"
        );
        assert!(starts_with_command("/plugin:skill"));
        assert!(!starts_with_command(" /probe"));
        assert!(!starts_with_command("/ probe"));
    }

    #[test]
    fn a_reported_name_must_be_typeable() {
        let command = AgentCommand::reported("/probe", "One\nTwo");
        assert_eq!(
            command.map(|c| (c.name, c.description)),
            Some(("probe".into(), "One".into()))
        );
        assert_eq!(AgentCommand::reported("two words", ""), None);
        assert_eq!(AgentCommand::reported("", ""), None);
    }
}
