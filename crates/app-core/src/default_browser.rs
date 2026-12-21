//! OpenThrottle as the browser macOS opens links in (plan 01a27bad, "Links open in OpenThrottle").
//!
//! The launcher asks macOS what opens web links and, on **Make OpenThrottle the default
//! browser**, asks it to make the app that (macOS confirms in its own dialog), remembering the
//! browser that was the default before. [`DefaultBrowserStatus`] is what it found; [`row`] is the
//! Settings › Browser row both UIs draw from it. Pure, so the copy is tested here.

use crate::link_prefs::OpenLinksIn;

/// The browser that opened web links before OpenThrottle, remembered when the user made the app
/// the default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviousBrowser {
    /// Its bundle id (`com.apple.Safari`), what hands a link back to it.
    pub bundle_id: String,
    /// Its name as Finder shows it (`Safari`).
    pub name: String,
}

/// What the launcher found about the system's default browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultBrowserStatus {
    /// This build is an app bundle that declares http and https, so macOS can make it the default.
    /// A bare `cargo run` binary is not.
    pub can_register: bool,
    /// OpenThrottle opens web links now.
    pub is_default: bool,
    /// The name of the app that opens web links now, when macOS says.
    pub current: Option<String>,
    /// The browser before OpenThrottle, once the user made the app the default.
    pub previous: Option<PreviousBrowser>,
}

/// The Settings › Browser row for the default browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultBrowserRow {
    pub label: String,
    pub description: String,
    /// What opens web links now.
    pub value: String,
    /// The button that asks macOS, while there is something to ask.
    pub action: Option<String>,
}

/// The button's label.
pub const MAKE_DEFAULT_LABEL: &str = "Make OpenThrottle the default browser";

/// The browser a tab's **Open in …** hands its page to: the one before OpenThrottle while the app
/// is the default, else the default itself. `None` while OpenThrottle is the default and the one
/// before it is unknown, and when macOS names none.
#[must_use]
pub fn other_browser(status: &DefaultBrowserStatus) -> Option<String> {
    if status.is_default {
        status
            .previous
            .as_ref()
            .map(|previous| previous.name.clone())
    } else {
        status.current.clone()
    }
}

/// A browser tab's menu item that hands its page to `browser`: "Open in Safari".
#[must_use]
pub fn open_in_label(browser: &str) -> String {
    format!("Open in {browser}")
}

/// Settings › Browser's **Open links in** row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenLinksRow {
    pub label: String,
    pub description: String,
    /// The two choices, in order, each with whether it is the current one.
    pub options: [(OpenLinksIn, String, bool); 2],
}

/// The **Open links in** row for `current`. `status` is `None` where nothing tells which browser
/// is the default.
#[must_use]
pub fn open_links_row(current: OpenLinksIn, status: Option<&DefaultBrowserStatus>) -> OpenLinksRow {
    let system = status
        .and_then(other_browser)
        .unwrap_or_else(|| "System browser".to_owned());
    let mut description = "Where a web page you click in OpenThrottle opens.".to_owned();
    if status.is_some_and(|status| status.is_default) {
        description.push_str(" Links other apps send to OpenThrottle still open here.");
    }
    let option = |choice, label| (choice, label, choice == current);
    OpenLinksRow {
        label: "Open links in".to_owned(),
        description,
        options: [
            option(OpenLinksIn::OpenThrottle, "OpenThrottle".to_owned()),
            option(OpenLinksIn::SystemBrowser, system),
        ],
    }
}

/// The row for `status`.
#[must_use]
pub fn row(status: &DefaultBrowserStatus) -> DefaultBrowserRow {
    let label = "Default browser".to_owned();
    if status.is_default {
        let description = match &status.previous {
            Some(previous) => format!(
                "Links you open on this Mac open here: a thread link on its thread, any other \
                 page in an in-app browser tab. {} was the default before.",
                previous.name
            ),
            None => "Links you open on this Mac open here: a thread link on its thread, any other \
                     page in an in-app browser tab."
                .to_owned(),
        };
        return DefaultBrowserRow {
            label,
            description,
            value: "OpenThrottle".to_owned(),
            action: None,
        };
    }
    let value = status.current.clone().unwrap_or_else(|| "None".to_owned());
    if !status.can_register {
        return DefaultBrowserRow {
            label,
            description: "Only the installed app can be the default browser: this build runs \
                          outside an app bundle."
                .to_owned(),
            value,
            action: None,
        };
    }
    DefaultBrowserRow {
        label,
        description: "Open the links you click anywhere on this Mac in OpenThrottle: a thread \
                      link on its thread, any other page in an in-app browser tab. macOS asks you to \
                      confirm."
            .to_owned(),
        value,
        action: Some(MAKE_DEFAULT_LABEL.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safari() -> PreviousBrowser {
        PreviousBrowser {
            bundle_id: "com.apple.Safari".to_owned(),
            name: "Safari".to_owned(),
        }
    }

    #[test]
    fn another_browser_is_the_default_offers_the_button() {
        let row = row(&DefaultBrowserStatus {
            can_register: true,
            current: Some("Safari".to_owned()),
            ..DefaultBrowserStatus::default()
        });
        assert_eq!(row.value, "Safari");
        assert_eq!(row.action.as_deref(), Some(MAKE_DEFAULT_LABEL));
        assert!(row.description.contains("macOS asks you to confirm"));
    }

    #[test]
    fn the_default_names_the_browser_before_it_and_asks_nothing() {
        let row = row(&DefaultBrowserStatus {
            can_register: true,
            is_default: true,
            current: Some("OpenThrottle".to_owned()),
            previous: Some(safari()),
        });
        assert_eq!(row.value, "OpenThrottle");
        assert_eq!(row.action, None);
        assert!(row.description.ends_with("Safari was the default before."));
        let unknown = super::row(&DefaultBrowserStatus {
            can_register: true,
            is_default: true,
            ..DefaultBrowserStatus::default()
        });
        assert!(!unknown.description.contains("before"));
    }

    #[test]
    fn open_in_names_the_browser_before_openthrottle_or_the_default() {
        let elsewhere = DefaultBrowserStatus {
            current: Some("Firefox".to_owned()),
            previous: Some(safari()),
            ..DefaultBrowserStatus::default()
        };
        assert_eq!(other_browser(&elsewhere).as_deref(), Some("Firefox"));
        let default = DefaultBrowserStatus {
            is_default: true,
            current: Some("OpenThrottle".to_owned()),
            ..elsewhere
        };
        assert_eq!(other_browser(&default).as_deref(), Some("Safari"));
        let unknown = DefaultBrowserStatus {
            previous: None,
            ..default
        };
        assert_eq!(other_browser(&unknown), None);
        assert_eq!(open_in_label("Safari"), "Open in Safari");
    }

    #[test]
    fn a_build_outside_a_bundle_says_why_it_cannot_register() {
        let row = row(&DefaultBrowserStatus::default());
        assert_eq!(row.value, "None");
        assert_eq!(row.action, None);
        assert!(row.description.contains("outside an app bundle"));
    }

    #[test]
    fn open_links_in_names_the_system_browser_and_notes_links_from_other_apps() {
        let elsewhere = DefaultBrowserStatus {
            current: Some("Chrome".to_owned()),
            ..DefaultBrowserStatus::default()
        };
        let row = open_links_row(OpenLinksIn::SystemBrowser, Some(&elsewhere));
        assert_eq!(row.options[1].1, "Chrome");
        assert!(row.options[1].2 && !row.options[0].2);
        assert!(!row.description.contains("other apps"));

        let default = DefaultBrowserStatus {
            is_default: true,
            previous: Some(safari()),
            ..DefaultBrowserStatus::default()
        };
        let row = open_links_row(OpenLinksIn::OpenThrottle, Some(&default));
        assert_eq!(row.options[1].1, "Safari");
        assert!(row.options[0].2);
        assert!(row.description.contains("other apps"));

        let row = open_links_row(OpenLinksIn::OpenThrottle, None);
        assert_eq!(row.options[1].1, "System browser");
    }
}
