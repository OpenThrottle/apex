//! The window's title (plan 01a2344c): what the focused chat needs, so a waiting agent shows in
//! the Dock, Mission Control and the window switchers. Both apps set their window title to
//! [`crate::AppView::window_title`].

use ot_client::domain::ChatAttention;

/// The title when no chat is in focus, and the app's name in every other title.
pub const APP_NAME: &str = "OpenThrottle";

/// `<state> · <chat title>` for the focused chat (`Needs approval · Fix flaky test`), the chat's
/// title alone while it is idle, and the app's name with no chat in focus. When other chats wait
/// on the user, ` · <n> waiting` follows. A chat without a title yet counts as "New thread".
#[must_use]
pub fn window_title(focused: Option<(&str, ChatAttention)>, others_waiting: usize) -> String {
    let mut title = match focused {
        None => APP_NAME.to_owned(),
        Some((chat, attention)) => {
            let chat = chat.trim();
            let chat = if chat.is_empty() { "New thread" } else { chat };
            match attention.label() {
                "" => chat.to_owned(),
                state => format!("{state} \u{b7} {chat}"),
            }
        }
    };
    if others_waiting > 0 {
        title.push_str(&format!(" \u{b7} {others_waiting} waiting"));
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_focused_chats_state_and_the_others_waiting() {
        assert_eq!(window_title(None, 0), "OpenThrottle");
        assert_eq!(
            window_title(Some(("Fix flaky test", ChatAttention::Idle)), 0),
            "Fix flaky test"
        );
        for (attention, want) in [
            (ChatAttention::Working, "Working · Fix flaky test"),
            (
                ChatAttention::NeedsApproval,
                "Needs approval · Fix flaky test",
            ),
            (ChatAttention::NeedsInput, "Needs input · Fix flaky test"),
        ] {
            assert_eq!(window_title(Some(("Fix flaky test", attention)), 0), want);
        }
        assert_eq!(
            window_title(Some(("  ", ChatAttention::Working)), 2),
            "Working · New thread · 2 waiting"
        );
        assert_eq!(window_title(None, 1), "OpenThrottle · 1 waiting");
    }
}
