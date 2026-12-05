//! The pull request a chat's agent opened (plan 15cbc0a0): a GitHub pull request URL,
//! `https://github.com/<owner>/<repo>/pull/<n>`, found in what the agent did or said.
//!
//! otd runs [`TurnPrUrl`] over a turn's events as they are stored and records what it finds on
//! the chat when the turn settles. The apps share [`last_pr_url`] to read chats from before that.

use crate::ChatAgentEvent;

/// The command whose output names the pull request it opened.
const GH_PR_CREATE: &str = "gh pr create";

/// The last GitHub pull request URL in `text`, if any. Trailing punctuation is not part of it, and
/// a URL deeper than the pull request itself (`…/pull/3/files`) does not count.
#[must_use]
pub fn last_pr_url(text: &str) -> Option<String> {
    const START: &str = "https://github.com/";
    let mut found = None;
    let mut rest = text;
    while let Some(at) = rest.find(START) {
        let candidate = &rest[at..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`'))
            .unwrap_or(candidate.len());
        let url = candidate[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if is_pr_url(url) {
            found = Some(url.to_owned());
        }
        rest = &candidate[START.len()..];
    }
    found
}

/// The number of the GitHub pull request at `url` (`…/pull/<n>`), if it is one.
#[must_use]
pub fn pr_number(url: &str) -> Option<i64> {
    if !is_pr_url(url) {
        return None;
    }
    url.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

fn is_pr_url(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        [owner, repo, "pull", number]
            if !owner.is_empty()
                && !repo.is_empty()
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
    )
}

/// The pull request one turn opened, watched event by event. The output of a tool call that ran
/// `gh pr create` outranks the agent's text, which may only mention someone else's pull request;
/// within each, the last URL wins. The rule reads every driver's events alike: a call counts when
/// its input names the command, whatever the driver calls the tool.
#[derive(Clone, Debug, Default)]
pub struct TurnPrUrl {
    /// Ids of the turn's calls that ran `gh pr create`, until their result comes.
    gh_calls: Vec<String>,
    from_gh: Option<String>,
    from_text: Option<String>,
}

impl TurnPrUrl {
    /// Take in the turn's next event.
    pub fn observe(&mut self, event: &ChatAgentEvent) {
        match event {
            ChatAgentEvent::ToolCall { id, input, .. }
                if input.to_string().contains(GH_PR_CREATE) =>
            {
                self.gh_calls.push(id.clone());
            }
            ChatAgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                let Some(at) = self.gh_calls.iter().position(|call| call == id) else {
                    return;
                };
                self.gh_calls.swap_remove(at);
                if !is_error && let Some(url) = last_pr_url(output) {
                    self.from_gh = Some(url);
                }
            }
            ChatAgentEvent::Text { text } => {
                if let Some(url) = last_pr_url(text) {
                    self.from_text = Some(url);
                }
            }
            _ => {}
        }
    }

    /// The pull request the turn opened, once its events are in.
    #[must_use]
    pub fn found(&self) -> Option<&str> {
        self.from_gh.as_deref().or(self.from_text.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pull_request_url_names_its_number() {
        assert_eq!(pr_number("https://github.com/o/r/pull/42"), Some(42));
        assert_eq!(pr_number("https://github.com/o/r/pull/42/"), Some(42));
        assert_eq!(pr_number("https://github.com/o/r/issues/42"), None);
        assert_eq!(pr_number("https://gitlab.com/o/r/-/merge_requests/4"), None);
    }

    #[test]
    fn the_last_pr_url_wins() {
        let text = "Opened https://github.com/o/r/pull/12. Then (https://github.com/o/r/pull/13).";
        assert_eq!(
            last_pr_url(text).as_deref(),
            Some("https://github.com/o/r/pull/13")
        );
        assert_eq!(
            last_pr_url("[PR](https://github.com/OpenThrottle/apex/pull/35)").as_deref(),
            Some("https://github.com/OpenThrottle/apex/pull/35")
        );
        assert_eq!(last_pr_url("https://github.com/o/r/issues/3"), None);
        assert_eq!(last_pr_url("https://github.com/o/r/pull/3/files"), None);
        assert_eq!(last_pr_url("https://github.com/o/r/pull/x"), None);
        assert_eq!(last_pr_url("nothing"), None);
    }

    fn call(id: &str, command: &str) -> ChatAgentEvent {
        ChatAgentEvent::ToolCall {
            id: id.to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": command }),
        }
    }

    fn result(id: &str, output: &str, is_error: bool) -> ChatAgentEvent {
        ChatAgentEvent::ToolResult {
            id: id.to_owned(),
            output: output.to_owned(),
            is_error,
        }
    }

    fn text(text: &str) -> ChatAgentEvent {
        ChatAgentEvent::Text {
            text: text.to_owned(),
        }
    }

    fn scan(events: &[ChatAgentEvent]) -> Option<String> {
        let mut pr = TurnPrUrl::default();
        events.iter().for_each(|event| pr.observe(event));
        pr.found().map(str::to_owned)
    }

    #[test]
    fn gh_pr_create_output_outranks_the_agents_text() {
        let events = [
            call("a", "gh pr create --draft --fill"),
            result("a", "https://github.com/acme/app/pull/7\n", false),
            text("Opened it. It builds on https://github.com/acme/app/pull/3."),
        ];
        assert_eq!(
            scan(&events).as_deref(),
            Some("https://github.com/acme/app/pull/7")
        );
    }

    #[test]
    fn without_gh_the_agents_text_counts() {
        let events = [
            call("a", "gh pr view 3"),
            result("a", "https://github.com/acme/app/pull/3", false),
            text("Done: https://github.com/acme/app/pull/9"),
        ];
        assert_eq!(
            scan(&events).as_deref(),
            Some("https://github.com/acme/app/pull/9")
        );
    }

    #[test]
    fn a_failed_gh_call_and_a_turn_without_a_pr_find_nothing() {
        let events = [
            call("a", "gh pr create --fill"),
            result(
                "a",
                "a pull request already exists: https://github.com/acme/app/pull/4",
                true,
            ),
            text("All done."),
        ];
        assert_eq!(scan(&events), None);
    }
}
