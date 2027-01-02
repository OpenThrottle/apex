//! The system the app runs on, as the user sees it: what is offered there, and what things are called.
//!
//! The view models speak of a Mac, as most of the app was written on one. [`words`] says the same for
//! another system. Only a UI calls it, on text it draws and never on what a user or an agent wrote, so
//! the models say the same everywhere, and keys made from a title ([`crate::setting_key`]) stay.

use std::borrow::Cow;
use std::sync::OnceLock;

use crate::settings::SettingsPage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Ios,
    Windows,
    Linux,
}

impl Os {
    const fn built_for() -> Self {
        if cfg!(target_os = "ios") {
            Self::Ios
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    #[must_use]
    pub const fn is_apple(self) -> bool {
        matches!(self, Self::Mac | Self::Ios)
    }

    /// Whether Settings lists `page` here: dictation and SnapShots are built on macOS alone.
    #[must_use]
    pub const fn has_page(self, page: SettingsPage) -> bool {
        self.is_apple() || !matches!(page, SettingsPage::Dictation | SettingsPage::SnapShots)
    }

    /// Whether the card or row `title` of `page` can be there.
    #[must_use]
    pub fn has_setting(self, page: SettingsPage, title: &str) -> bool {
        self.has_page(page)
            && (self.is_apple()
                || !matches!(
                    (page, title),
                    (SettingsPage::Automations, "Wake")
                        | (SettingsPage::Worktrees, "Fast worktree clone (beta)")
                        | (SettingsPage::Devices, "iOS Simulators")
                ))
    }
}

/// The system this app runs on. A debug build takes `OT_APP_LOOK=windows`, `linux` or `mac` instead, so
/// that what another system shows can be looked at from a Mac (`cargo xtask verify-app`).
#[must_use]
pub fn os() -> Os {
    static OS: OnceLock<Os> = OnceLock::new();
    *OS.get_or_init(|| {
        let look = std::env::var("OT_APP_LOOK").ok();
        match look.as_deref().filter(|_| cfg!(debug_assertions)) {
            Some("windows") => Os::Windows,
            Some("linux") => Os::Linux,
            Some("mac") => Os::Mac,
            _ => Os::built_for(),
        }
    })
}

/// `(on a Mac, elsewhere)`, in the order they are replaced: a longer one before what is in it.
type Words = &'static [(&'static str, &'static str)];

const KEYS: Words = &[
    ("\u{2325}\u{21e7}\u{2318}", "Ctrl+Alt+Shift+"),
    ("\u{2325}\u{2318}", "Ctrl+Alt+"),
    ("\u{21e7}\u{2318}", "Ctrl+Shift+"),
    ("\u{2318}\u{21b5}", "Ctrl+Enter"),
    ("\u{2318}", "Ctrl+"),
];

/// What only macOS has is left out of a sentence.
const LEFT_OUT: Words = &[
    ("Waking this Mac, notifications, and", "Notifications and"),
    ("iOS Simulators, Android emulators", "Android emulators"),
    ("Xcode, Android SDK", "Android SDK"),
    ("the Mac app", "the desktop app"),
    ("The Mac app", "The desktop app"),
];

const WINDOWS: Words = &[
    (
        "macOS asks you to confirm.",
        "Windows opens Settings, where you choose it.",
    ),
    (
        "this build runs outside an app bundle",
        "this build is not installed",
    ),
    ("from its menu bar icon", "from its icon in the taskbar"),
    ("macOS has not started", "Windows has not started"),
    ("the Keychain", "Windows Credential Manager"),
    ("Keychain", "Windows Credential Manager"),
    ("Reveal in Finder", "Show in File Explorer"),
    ("Show in Finder", "Show in File Explorer"),
    ("Finder", "File Explorer"),
    ("This Mac", "This PC"),
    ("this Mac", "this PC"),
    ("The Mac", "The PC"),
    ("the Mac", "the PC"),
];

const LINUX: Words = &[
    ("macOS has not started", "The system has not started"),
    ("Reveal in Finder", "Show in folder"),
    ("Show in Finder", "Show in folder"),
    ("This Mac", "This computer"),
    ("this Mac", "this computer"),
    ("The Mac", "The computer"),
    ("the Mac", "the computer"),
];

/// `text` with its key combinations as the keyboard of `os` names them. Safe on text that may quote a
/// person, which [`words`] is not.
#[must_use]
pub fn keys(text: &str, os: Os) -> Cow<'_, str> {
    if os.is_apple() {
        return Cow::Borrowed(text);
    }
    replaced(text, KEYS.iter())
}

fn replaced<'a>(
    text: &'a str,
    words: impl Iterator<Item = &'static (&'static str, &'static str)>,
) -> Cow<'a, str> {
    let mut text = Cow::Borrowed(text);
    for (mac, here) in words {
        if text.contains(mac) {
            text = Cow::Owned(replaced_word(&text, mac, here));
        }
    }
    text
}

/// `text` with `here` for each `mac` that is not the start of a longer word: "the Machines page" stays.
fn replaced_word(text: &str, mac: &str, here: &str) -> String {
    let is_word = mac.ends_with(char::is_alphanumeric);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(mac) {
        let (before, after) = (&rest[..at], &rest[at + mac.len()..]);
        out.push_str(before);
        let goes_on = is_word && after.starts_with(char::is_alphanumeric);
        out.push_str(if goes_on { mac } else { here });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `text`, which the app wrote, as it reads on `os`.
#[must_use]
pub fn words(text: &str, os: Os) -> Cow<'_, str> {
    let own = match os {
        Os::Mac | Os::Ios => return Cow::Borrowed(text),
        Os::Windows => WINDOWS,
        Os::Linux => LINUX,
    };
    replaced(text, KEYS.iter().chain(LEFT_OUT).chain(own))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_reads_what_was_written() {
        let text = "Keep this Mac awake (\u{21e7}\u{2318}S), saved in the Keychain";
        assert_eq!(words(text, Os::Mac), text);
        assert_eq!(words(text, Os::Ios), text);
    }

    #[test]
    fn windows_has_its_own_names_and_keys() {
        for (mac, windows) in [
            ("Keep this Mac awake", "Keep this PC awake"),
            ("Only the Mac app can", "Only the desktop app can"),
            (
                "moves to the Keychain",
                "moves to Windows Credential Manager",
            ),
            ("Show in Finder", "Show in File Explorer"),
            (
                "\u{21e7}\u{2318}E edits the latest",
                "Ctrl+Shift+E edits the latest",
            ),
            ("\u{2318}\u{21b5} queues it", "Ctrl+Enter queues it"),
            (
                "on the Machines page, or this Mac's",
                "on the Machines page, or this PC's",
            ),
        ] {
            assert_eq!(words(mac, Os::Windows), windows);
        }
    }

    /// Whatever the pages and the search say must not speak of a Mac on Windows.
    #[test]
    fn nothing_on_the_settings_pages_speaks_of_a_mac_on_windows() {
        let foreign = [
            "Mac", "macOS", "Finder", "Keychain", "\u{2318}", "\u{2325}", "iOS Sim",
        ];
        let said = |text: &str| {
            let text = words(text, Os::Windows).replace("Machine", "");
            assert!(!foreign.iter().any(|word| text.contains(word)), "{text}");
        };
        for page in SettingsPage::ALL {
            if Os::Windows.has_page(page) {
                said(page.label());
                said(page.description());
            }
        }
        for (title, description) in crate::settings_search::texts_on(Os::Windows) {
            said(title);
            said(description);
        }
    }

    #[test]
    fn what_only_macos_has_is_not_listed_elsewhere() {
        for os in [Os::Windows, Os::Linux] {
            assert!(!os.has_page(SettingsPage::Dictation));
            assert!(!os.has_page(SettingsPage::SnapShots));
            assert!(!os.has_setting(SettingsPage::Automations, "Wake"));
            assert!(os.has_setting(SettingsPage::Automations, "Notifications"));
            assert!(os.has_setting(SettingsPage::General, "Keep this Mac awake"));
        }
        assert!(Os::Mac.has_setting(SettingsPage::Automations, "Wake"));
    }
}
