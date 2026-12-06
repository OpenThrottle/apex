//! The cards a running turn waits on (OT plan 5d8063eb): what a permission request and a question
//! say, how long they have waited, and which number key does what. A UI draws these and sends the
//! intent of the button a key stands for; it decides no wording and no key itself.
//!
//! Keys: `1` allows once, `2` always allows in this thread and `3` denies, and a
//! question's options are numbered `1` to `9` in the order they are drawn, across all of the
//! card's questions. A UI acts on a number key only while no text field has the keyboard.

use ot_client::domain::RuleSpec;
use serde_json::Value;

use crate::common::clip;

/// The key that allows a permission request once.
pub const ALLOW_KEY: &str = "1";
/// The key that always allows a permission request's command family in this thread. It has no
/// button, and so no key, when no safe rule can be formed ([`PermissionCardView::always_label`]).
pub const ALWAYS_ALLOW_KEY: &str = "2";
/// The key that denies a permission request.
pub const DENY_KEY: &str = "3";
/// A question's options are numbered up to this; later ones have no key.
const MAX_OPTION_KEYS: usize = 9;

/// Longest "why" line before it is cut.
const WHY_MAX: usize = 160;

/// A permission request's card, ready to draw: its title, the one line on why it is waiting, how
/// long it has waited, and its two buttons with their keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionCardView {
    /// "Wants to run a command".
    pub title: String,
    /// One line on why the request is waiting.
    pub why: String,
    /// "Waiting 18 minutes"; empty when the request's time is not known.
    pub waiting_label: String,
    /// "Allow once", and the number key that presses it.
    pub allow_label: String,
    pub allow_key: String,
    /// "Always allow cargo test in this thread": the rule exactly as the daemon will match it
    /// (`RuleSpec::subject`, never wider than the request shown). Empty, with `always_key`, when
    /// no safe rule can be formed: draw no button.
    pub always_label: String,
    pub always_key: String,
    /// "Deny", and its key.
    pub deny_label: String,
    pub deny_key: String,
}

/// A question's card, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionCardView {
    /// "The agent asks" or "The agent asks 3 questions".
    pub title: String,
    /// "Waiting 2 minutes"; empty when the question's time is not known.
    pub waiting_label: String,
    /// What the number keys do: "Press a number to pick an option".
    pub key_hint: String,
}

/// The verb phrase a tool's request is titled with.
fn title(tool: &str) -> String {
    match tool {
        "Bash" => "Wants to run a command".to_owned(),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "Wants to change a file".to_owned(),
        "Read" => "Wants to read a file".to_owned(),
        "Glob" | "Grep" => "Wants to search the files".to_owned(),
        "WebFetch" => "Wants to fetch a page".to_owned(),
        "WebSearch" => "Wants to search the web".to_owned(),
        other => format!("Wants to use {other}"),
    }
}

/// How long a request has waited, in words a card shows: "Waiting 12 seconds", "Waiting 18
/// minutes", "Waiting 1 hour 5 minutes". Empty before the first second, so a request that has
/// just arrived does not flash "0 seconds".
#[must_use]
pub fn waiting_label(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    let unit = |n: i64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match secs {
        0 => String::new(),
        1..=59 => format!("Waiting {}", unit(secs, "second", "seconds")),
        60..=3599 => format!("Waiting {}", unit(secs / 60, "minute", "minutes")),
        _ => {
            let (hours, minutes) = (secs / 3600, secs % 3600 / 60);
            if minutes == 0 {
                format!("Waiting {}", unit(hours, "hour", "hours"))
            } else {
                format!(
                    "Waiting {} {}",
                    unit(hours, "hour", "hours"),
                    unit(minutes, "minute", "minutes")
                )
            }
        }
    }
}

/// The permission card for `tool` called with `input`. `description` is the agent's own account of
/// why it asks and `blocked_path` the path outside the thread's folders the call needs;
/// `waited_ms` is how long the request has waited, when its time is known.
#[must_use]
pub fn permission_card(
    tool: &str,
    input: &Value,
    description: Option<&str>,
    blocked_path: Option<&str>,
    waited_ms: Option<i64>,
) -> PermissionCardView {
    let why = match (blocked_path, description.map(str::trim)) {
        (Some(path), _) => format!("Needs access to {path}, outside this thread's folders."),
        (None, Some(text)) if !text.is_empty() => {
            clip(text.lines().next().unwrap_or_default(), WHY_MAX)
        }
        _ => "It runs only if you allow it; the thread's access mode asks first.".to_owned(),
    };
    let (always_label, always_key) = RuleSpec::for_request(tool, input, blocked_path)
        .map(|rule| {
            (
                format!("Always allow {} in this thread", rule.subject()),
                ALWAYS_ALLOW_KEY.to_owned(),
            )
        })
        .unwrap_or_default();
    PermissionCardView {
        title: title(tool),
        why,
        waiting_label: waited_ms.map(waiting_label).unwrap_or_default(),
        allow_label: "Allow once".to_owned(),
        allow_key: ALLOW_KEY.to_owned(),
        always_label,
        always_key,
        deny_label: "Deny".to_owned(),
        deny_key: DENY_KEY.to_owned(),
    }
}

/// The card of a request a sandboxed surface (an app or a visual) makes: "Allow {action}?", and who
/// asks as the one line on why it waits. It has no known start, so it shows no waiting time.
#[must_use]
pub fn app_ask_card(action: &str, asker: &str) -> PermissionCardView {
    PermissionCardView {
        title: format!("Allow {action}?"),
        why: asker.to_owned(),
        ..permission_card("", &Value::Null, None, None, None)
    }
}

/// The question card for `count` questions.
#[must_use]
pub fn question_card(count: usize, waited_ms: Option<i64>) -> QuestionCardView {
    QuestionCardView {
        title: if count == 1 {
            "The agent asks".to_owned()
        } else {
            format!("The agent asks {count} questions")
        },
        waiting_label: waited_ms.map(waiting_label).unwrap_or_default(),
        key_hint: "Press a number to pick an option".to_owned(),
    }
}

/// The key of the `index`th option (from 0) counted across the card's questions, when it has one.
#[must_use]
pub fn option_key(index: usize) -> Option<String> {
    (index < MAX_OPTION_KEYS).then(|| (index + 1).to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_allow_once_and_deny_are_one_and_three() {
        let card = permission_card("Bash", &json!({"command": "ls"}), None, None, None);
        assert_eq!(
            (card.allow_key.as_str(), card.deny_key.as_str()),
            ("1", "3")
        );
        assert_eq!(
            (card.allow_label.as_str(), card.deny_label.as_str()),
            ("Allow once", "Deny")
        );
    }

    #[test]
    fn always_allow_is_key_two_and_says_the_rule_it_makes() {
        let card = permission_card(
            "Bash",
            &json!({"command": "cargo test -p ot-chat"}),
            None,
            None,
            None,
        );
        assert_eq!(card.always_label, "Always allow cargo test in this thread");
        assert_eq!(card.always_key, "2");
        let edit = permission_card("Edit", &json!({"file_path": "/w/a.rs"}), None, None, None);
        assert_eq!(
            edit.always_label,
            "Always allow Edit on /w/a.rs in this thread"
        );
        let exact = permission_card(
            "Bash",
            &json!({"command": "git push origin x"}),
            None,
            None,
            None,
        );
        assert_eq!(
            exact.always_label,
            "Always allow git push origin x (this exact command) in this thread"
        );
    }

    #[test]
    fn no_always_allow_when_no_safe_rule_can_be_formed() {
        for (tool, input, blocked) in [
            ("Bash", json!({"command": "rm -rf target"}), None),
            ("Bash", json!({"command": "cargo test"}), Some("/etc")),
            (
                "Bash",
                json!({"command": "cargo test", "dangerouslyDisableSandbox": true}),
                None,
            ),
            ("Bash", json!({}), None),
            ("ExitPlanMode", json!({"plan": "x"}), None),
        ] {
            let card = permission_card(tool, &input, None, blocked, None);
            assert_eq!(
                (card.always_label.as_str(), card.always_key.as_str()),
                ("", ""),
                "{input}"
            );
        }
        assert_eq!(
            app_ask_card("opening a link", "The visual asks").always_label,
            ""
        );
    }

    #[test]
    fn option_keys_run_one_to_nine_and_stop() {
        assert_eq!(option_key(0).as_deref(), Some("1"));
        assert_eq!(option_key(8).as_deref(), Some("9"));
        assert_eq!(option_key(9), None);
    }

    #[test]
    fn waiting_reads_in_seconds_minutes_and_hours() {
        assert_eq!(waiting_label(0), "");
        assert_eq!(waiting_label(999), "");
        assert_eq!(waiting_label(1_000), "Waiting 1 second");
        assert_eq!(waiting_label(12_000), "Waiting 12 seconds");
        assert_eq!(waiting_label(60_000), "Waiting 1 minute");
        assert_eq!(waiting_label(18 * 60_000 + 59_000), "Waiting 18 minutes");
        assert_eq!(waiting_label(3_600_000), "Waiting 1 hour");
        assert_eq!(
            waiting_label(3_600_000 + 5 * 60_000),
            "Waiting 1 hour 5 minutes"
        );
        assert_eq!(waiting_label(-5), "");
    }

    #[test]
    fn the_title_names_what_the_tool_wants() {
        assert_eq!(title("Bash"), "Wants to run a command");
        assert_eq!(title("Edit"), "Wants to change a file");
        assert_eq!(title("mcp__x__y"), "Wants to use mcp__x__y");
    }

    #[test]
    fn the_why_line_prefers_a_blocked_path_then_the_agents_own_words() {
        let blocked = permission_card(
            "Read",
            &json!({"file_path": "/etc/hosts"}),
            Some("Look"),
            Some("/etc/hosts"),
            None,
        );
        assert!(blocked.why.contains("/etc/hosts"));
        let said = permission_card(
            "Bash",
            &json!({}),
            Some("Run the tests\nsecond line"),
            None,
            None,
        );
        assert_eq!(said.why, "Run the tests");
        let none = permission_card("Bash", &json!({}), Some("  "), None, None);
        assert!(none.why.contains("asks first"));
    }

    #[test]
    fn a_waiting_request_carries_its_time_and_a_new_one_none() {
        assert_eq!(
            permission_card("Bash", &json!({}), None, None, Some(120_000)).waiting_label,
            "Waiting 2 minutes"
        );
        assert_eq!(
            permission_card("Bash", &json!({"command": "ls"}), None, None, None).waiting_label,
            ""
        );
        assert_eq!(
            question_card(1, Some(5_000)).waiting_label,
            "Waiting 5 seconds"
        );
    }

    #[test]
    fn a_surfaces_ask_names_the_action_and_who_asks() {
        let card = app_ask_card("opening a link", "The visual asks");
        assert_eq!(card.title, "Allow opening a link?");
        assert_eq!(card.why, "The visual asks");
        assert_eq!(card.allow_key, "1");
        assert_eq!(card.waiting_label, "");
    }

    #[test]
    fn the_question_title_counts_the_questions() {
        assert_eq!(question_card(1, None).title, "The agent asks");
        assert_eq!(question_card(3, None).title, "The agent asks 3 questions");
    }
}
