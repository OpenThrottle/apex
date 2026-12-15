//! The window's title (plans 01a2344c and 01a2785b): the active tab's title, so the Window menu
//! and Mission Control tell several windows apart, after what the focused chat needs, so a
//! waiting agent shows in the Dock, Mission Control and the window switchers. Both apps set their
//! window title to [`crate::AppView::window_title`].

use ot_client::domain::ChatAttention;

/// The title while the active tab has none yet, and the app's name in every other title.
pub const APP_NAME: &str = "OpenThrottle";

/// `<state> · <tab title>` while the focused chat needs something (`Needs approval · Fix flaky
/// test`), the active tab's title alone otherwise (`Fix flaky test`, `Plans`). When other chats
/// wait on the user, ` · <n> waiting` follows. An empty tab title is the app's name.
#[must_use]
pub fn window_title(tab_title: &str, attention: ChatAttention, others_waiting: usize) -> String {
    let tab_title = tab_title.trim();
    let tab_title = if tab_title.is_empty() {
        APP_NAME
    } else {
        tab_title
    };
    let mut title = match attention.label() {
        "" => tab_title.to_owned(),
        state => format!("{state} \u{b7} {tab_title}"),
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
    fn the_title_is_the_active_tabs_after_what_the_focused_chat_needs() {
        assert_eq!(window_title("", ChatAttention::Idle, 0), "OpenThrottle");
        assert_eq!(window_title("Plans", ChatAttention::Idle, 0), "Plans");
        assert_eq!(
            window_title("Fix flaky test", ChatAttention::Idle, 0),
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
            assert_eq!(window_title("Fix flaky test", attention, 0), want);
        }
        assert_eq!(
            window_title("  ", ChatAttention::Working, 2),
            "Working · OpenThrottle · 2 waiting"
        );
        assert_eq!(
            window_title("Plans", ChatAttention::Idle, 1),
            "Plans · 1 waiting"
        );
    }
}
