//! Broadcast mode (plan 01a2c5ba decision 16, beta): hides sensitive text while the user shares their
//! screen. What is sensitive is app-core's ([`ot_app_core::broadcast`]); `assets/broadcast.js` finds it in
//! the page and paints over it, changing no text, so copying gives the real one. What is drawn outside
//! the page (the window's title, system notifications) gets a masked text instead ([`shown`],
//! [`masking`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dioxus::prelude::*;
use ot_app_core::broadcast::{SENSITIVE_PATTERNS, mask};
use ot_app_core::{AppearancePrefs, Notification, Notifier};

use crate::appearance::update;
use crate::common::Icon;
use crate::settings_rows::{PlainRow, SettingsSection};

const SCRIPT: &str = include_str!("../assets/broadcast.js");
/// An eye, struck through.
const ICON_HIDDEN: &str = "M3 3l18 18M10.6 5.1A9.8 9.8 0 0 1 12 5c5 0 8.5 4.5 9.5 7a13 13 0 0 1-2.7 3.8M6.5 6.5C4.3 8 3 10.5 2.5 12c1 2.5 4.5 7 9.5 7a9.6 9.6 0 0 0 4.5-1.1M10 10a3 3 0 0 0 4 4";
/// What the switch says, and so what the user can count on.
const HELP: &str = "Covers email and IP addresses, keys, tokens, passwords and money amounts while you share your screen. Copying still gives the real text. Not covered: the terminal, the Browser pane, device screens, visual replies, images, and menus and dialogs your system draws. It goes by patterns, so it can miss a secret. Check before you share.";

/// Whether it is on, for the notifier, which the drivers call from their own threads. The setting is
/// this device's, so every window has the same.
static ON: AtomicBool = AtomicBool::new(false);

/// Whether broadcast mode is on, apart from the rest of the appearance.
#[derive(Clone, Copy, PartialEq)]
struct Hiding(Memo<bool>);

/// The page's call: with the patterns to turn it on, without to turn it off.
fn page_script(on: bool) -> String {
    let patterns = if on {
        serde_json::to_string(SENSITIVE_PATTERNS).unwrap_or_else(|_| "null".to_owned())
    } else {
        "null".to_owned()
    };
    // The file's leading comment ends in a newline, so the function can follow a parenthesis.
    format!("(\n{SCRIPT}\n)({patterns});")
}

/// Follows the setting in this window. Called once, by `use_appearance`.
pub(crate) fn use_broadcast_mode(appearance: Signal<AppearancePrefs>) {
    let hiding = use_memo(move || appearance.read().broadcast_mode);
    use_context_provider(|| Hiding(hiding));
    // Before anything is drawn or posted, not after the first render.
    use_hook(|| ON.store(*hiding.peek(), Ordering::Relaxed));
    use_effect(move || {
        let on = hiding();
        ON.store(on, Ordering::Relaxed);
        document::eval(&page_script(on));
    });
}

/// Whether broadcast mode is on; false in an app without the user's appearance.
pub(crate) fn use_hiding() -> ReadSignal<bool> {
    let hiding = try_use_context::<Hiding>();
    use_memo(move || hiding.is_some_and(|hiding| (hiding.0)())).into()
}

/// Turns it on or off, and says which; `None` in an app without the user's appearance.
pub(crate) fn toggle() -> Option<bool> {
    let appearance = try_consume_context::<Signal<AppearancePrefs>>()?;
    let on = !appearance.peek().broadcast_mode;
    update(appearance, |prefs| prefs.with_broadcast_mode(on));
    Some(on)
}

/// `text` as it is drawn outside the page.
pub(crate) fn shown(text: &str, hiding: bool) -> String {
    if hiding {
        mask(text).into_owned()
    } else {
        text.to_owned()
    }
}

/// `notifier`, posting masked text while broadcast mode is on.
pub(crate) fn masking(notifier: &Arc<dyn Notifier>) -> Arc<dyn Notifier> {
    Arc::new(Masking(Arc::clone(notifier)))
}

struct Masking(Arc<dyn Notifier>);

impl Notifier for Masking {
    fn notify(&self, notification: Notification) {
        let hiding = ON.load(Ordering::Relaxed);
        self.0.notify(Notification {
            title: shown(&notification.title, hiding),
            body: shown(&notification.body, hiding),
            ..notification
        });
    }

    fn prepare(&self) {
        self.0.prepare();
    }

    fn app_is_focused(&self) -> bool {
        self.0.app_is_focused()
    }
}

/// Says in the window that broadcast mode is on: in the tab strip, or with `narrow` in the header of a
/// window that has none.
#[component]
pub(crate) fn BroadcastBadge(#[props(default)] narrow: bool) -> Element {
    if !use_hiding()() {
        return rsx! {};
    }
    rsx! {
        div {
            class: if narrow { "broadcast-badge narrow" } else { "broadcast-badge" },
            role: "status",
            aria_label: "Broadcast mode is on",
            "data-tip": "Broadcast mode is on",
            "data-tip-detail": "Sensitive text is hidden. Turn it off in Settings › Appearance or with \u{2318}K.",
            Icon { d: ICON_HIDDEN }
            if !narrow {
                span { "Broadcast" }
            }
        }
    }
}

/// Settings › Appearance › Screen sharing.
#[component]
pub(crate) fn ScreenSharingSection(appearance: Signal<AppearancePrefs>) -> Element {
    let on = appearance.read().broadcast_mode;
    rsx! {
        SettingsSection { title: "Screen sharing".to_owned(),
            PlainRow {
                id: "ap-broadcast",
                label: "Broadcast mode (beta)".to_owned(),
                description: HELP.to_owned(),
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: on,
                    aria_checked: if on { "true" } else { "false" },
                    aria_labelledby: "ap-broadcast-title",
                    aria_describedby: "ap-broadcast-desc",
                    onchange: move |event| {
                        let on = event.checked();
                        update(appearance, |prefs| prefs.with_broadcast_mode(on));
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Posted(Mutex<Vec<Notification>>);

    impl Notifier for Posted {
        fn notify(&self, notification: Notification) {
            if let Ok(mut posted) = self.0.lock() {
                posted.push(notification);
            }
        }

        fn prepare(&self) {}
    }

    #[test]
    fn a_notification_is_masked_only_while_it_is_on() {
        let posted = Arc::new(Posted::default());
        let inner: Arc<dyn Notifier> = posted.clone();
        let notifier = masking(&inner);
        for on in [true, false] {
            ON.store(on, Ordering::Relaxed);
            notifier.notify(Notification {
                id: "1".to_owned(),
                title: "Mail ada@example.com".to_owned(),
                body: "password=hunter2".to_owned(),
                chat_id: Some("c".to_owned()),
            });
        }
        let posted = posted.0.lock().expect("posted");
        assert_eq!(posted[0].title, "Mail \u{2022}\u{2022}\u{2022}\u{2022}");
        assert_eq!(posted[0].body, "password=\u{2022}\u{2022}\u{2022}\u{2022}");
        assert_eq!(posted[0].chat_id.as_deref(), Some("c"));
        assert_eq!(posted[1].title, "Mail ada@example.com");
    }

    #[test]
    fn the_help_names_everything_that_is_not_covered() {
        for name in [
            "terminal",
            "Browser pane",
            "device screens",
            "visual replies",
            "images",
            "miss a secret",
        ] {
            assert!(HELP.contains(name), "{name}");
        }
        assert_eq!(mask(HELP), HELP, "it reads while it is on");
    }

    #[test]
    fn the_page_is_given_every_pattern() {
        let script = page_script(true);
        assert_eq!(
            script.matches("\"needsDigit\"").count(),
            SENSITIVE_PATTERNS.len()
        );
        assert!(page_script(false).ends_with(")(null);"));
    }
}
