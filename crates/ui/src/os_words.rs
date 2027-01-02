//! [`words`]: what the app says, in the words of the system it runs on. For text the app wrote, where it
//! is drawn; never for what a user or an agent wrote.

use ot_app_core::{SettingsPage, host_os};

pub(crate) fn words(text: &(impl AsRef<str> + ?Sized)) -> String {
    host_os::words(text.as_ref(), host_os::os()).into_owned()
}

/// Only the key combinations, for text that may quote a person: a tooltip with a thread's title.
pub(crate) fn keys(text: &str) -> String {
    host_os::keys(text, host_os::os()).into_owned()
}

/// Whether the card or row `title` of `page` can be on this system.
pub(crate) fn has_setting(page: SettingsPage, title: &str) -> bool {
    host_os::os().has_setting(page, title)
}
