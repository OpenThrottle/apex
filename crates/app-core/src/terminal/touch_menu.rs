//! The menu a long-press opens on a touch screen's terminal (plan 01a2bf4e, decision 12): its items
//! and why one is off. The UI draws it and does what an item says.

use super::TerminalView;

/// What an item of the menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalMenuAction {
    /// Copy the selection.
    Copy,
    /// Put the selection in the thread's message.
    AddToChat,
    /// Type the clipboard's text, as ⌘V does.
    Paste,
    /// Show the terminal's text where the system can select it.
    SelectText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalMenuItem {
    pub action: TerminalMenuAction,
    pub label: &'static str,
    /// Why the item is off; `None` when it can be chosen.
    pub disabled_reason: Option<String>,
}

/// Why nothing can be pasted into `terminal`; `None` when it takes input.
#[must_use]
pub fn paste_disabled_reason(terminal: &TerminalView) -> Option<String> {
    (!terminal.can_input).then(|| {
        terminal
            .input_disabled_reason
            .clone()
            .unwrap_or_else(|| "This terminal takes no input".to_owned())
    })
}

/// The menu's items. `selected` is whether something is selected in the terminal, `can_add_to_chat`
/// whether a thread is on screen to take it and `paste_off` is [`paste_disabled_reason`].
#[must_use]
pub fn terminal_menu(
    selected: bool,
    can_add_to_chat: bool,
    paste_off: Option<String>,
) -> Vec<TerminalMenuItem> {
    let item = |action, label, disabled_reason| TerminalMenuItem {
        action,
        label,
        disabled_reason,
    };
    let mut items = Vec::new();
    if selected {
        items.push(item(TerminalMenuAction::Copy, "Copy", None));
        if can_add_to_chat {
            items.push(item(TerminalMenuAction::AddToChat, "Add to chat", None));
        }
    }
    items.push(item(TerminalMenuAction::Paste, "Paste", paste_off));
    items.push(item(TerminalMenuAction::SelectText, "Select Text", None));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[TerminalMenuItem]) -> Vec<&str> {
        items.iter().map(|item| item.label).collect()
    }

    #[test]
    fn with_nothing_selected_it_pastes_or_selects() {
        let items = terminal_menu(false, true, None);
        assert_eq!(labels(&items), ["Paste", "Select Text"]);
        assert!(items.iter().all(|item| item.disabled_reason.is_none()));
    }

    #[test]
    fn a_selection_can_be_copied_and_added_to_the_thread_on_screen() {
        assert_eq!(
            labels(&terminal_menu(true, true, None)),
            ["Copy", "Add to chat", "Paste", "Select Text"]
        );
        assert_eq!(
            labels(&terminal_menu(true, false, None)),
            ["Copy", "Paste", "Select Text"]
        );
    }

    #[test]
    fn only_paste_is_off_in_a_terminal_that_takes_no_input() {
        for item in terminal_menu(true, true, Some("The process has ended".to_owned())) {
            let off = item.action == TerminalMenuAction::Paste;
            assert_eq!(
                item.disabled_reason.as_deref(),
                off.then_some("The process has ended"),
                "{}",
                item.label
            );
        }
    }
}
