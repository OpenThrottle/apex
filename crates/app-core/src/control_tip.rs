//! The hover text and accessibility label of an icon-only control, shared by both UIs so they say
//! the same thing. A tooltip is the action plus its shortcut when the control has one, such as
//! "New thread (⌘N)": a shortcut is named here only if it is really bound (the menu, the page's key
//! listener and the commander's rows carry the same keys, see `commander.rs`).
//!
//! The shortcut is stored as its key and written for the platform asked for: ⌘ on macOS, `Ctrl+`
//! elsewhere (the Dioxus UI picks the platform at run time; SwiftUI always asks for macOS).

use crate::tooltip::Tip;

/// An icon-only control that has a tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The chat list's compose button: ⌘N starts a thread.
    NewThread,
    /// The chat list's folder-plus button. No shortcut.
    NewGroup,
    /// The sidebar toggle while the sidebar is showing: ⌘B.
    HideSidebar,
    /// The sidebar toggle while the sidebar is hidden: ⌘B.
    ShowSidebar,
    /// The session-details toggle while the details are showing: ⌘I.
    HideSessionDetails,
    /// The session-details toggle while the details are hidden: ⌘I.
    ShowSessionDetails,
}

impl Control {
    /// What the control does, as it is read aloud: the accessibility label.
    pub fn label(self) -> &'static str {
        match self {
            Self::NewThread => "New thread",
            Self::NewGroup => "New group",
            Self::HideSidebar => "Hide sidebar",
            Self::ShowSidebar => "Show sidebar",
            Self::HideSessionDetails => "Hide session details",
            Self::ShowSessionDetails => "Show session details",
        }
    }

    /// The key that runs the control together with the platform modifier, if one is bound.
    pub fn shortcut_key(self) -> Option<char> {
        match self {
            Self::NewThread => Some('N'),
            Self::NewGroup => None,
            Self::HideSidebar | Self::ShowSidebar => Some('B'),
            Self::HideSessionDetails | Self::ShowSessionDetails => Some('I'),
        }
    }

    /// The shortcut as written on `mac` ("⌘N") or elsewhere ("Ctrl+N").
    pub fn shortcut(self, mac: bool) -> Option<String> {
        self.shortcut_key().map(|key| shortcut_text(key, mac))
    }

    /// The tooltip: the label, with the shortcut as separate key caps when there is one.
    pub fn tooltip(self, mac: bool) -> Tip {
        let tip = Tip::new(self.label());
        match self.shortcut_key() {
            Some(key) => tip.shortcut([if mac { "⌘" } else { "Ctrl" }.to_owned(), key.to_string()]),
            None => tip,
        }
    }

    /// The tooltip as one plain line, "New thread (⌘N)", for a surface with no key caps (SwiftUI).
    pub fn tooltip_text(self, mac: bool) -> String {
        self.tooltip(mac).plain()
    }
}

/// `key` with the platform's command modifier.
pub fn shortcut_text(key: char, mac: bool) -> String {
    if mac {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_shortcut_is_split_into_key_caps() {
        let tip = Control::NewThread.tooltip(true);
        assert_eq!(tip.title, "New thread");
        assert_eq!(tip.shortcut, ["⌘", "N"]);
        assert_eq!(Control::NewThread.tooltip(false).shortcut, ["Ctrl", "N"]);
        assert_eq!(Control::HideSidebar.tooltip(true).shortcut, ["⌘", "B"]);
        assert_eq!(
            Control::ShowSessionDetails.tooltip(false).shortcut,
            ["Ctrl", "I"]
        );
    }

    #[test]
    fn the_plain_text_names_the_shortcut_in_the_platforms_modifier() {
        assert_eq!(Control::NewThread.tooltip_text(true), "New thread (⌘N)");
        assert_eq!(
            Control::NewThread.tooltip_text(false),
            "New thread (Ctrl+N)"
        );
        assert_eq!(Control::HideSidebar.tooltip_text(true), "Hide sidebar (⌘B)");
    }

    #[test]
    fn a_control_without_a_shortcut_names_none() {
        assert_eq!(Control::NewGroup.tooltip(true), Tip::new("New group"));
        assert_eq!(Control::NewGroup.shortcut(false), None);
    }
}
