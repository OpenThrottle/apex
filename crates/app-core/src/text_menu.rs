//! The text context menu: what a right-click on reading text offers (the selection, and the link
//! under the pointer). The UI only draws [`text_menu`]'s items.

use crate::Intent;
use crate::default_browser::{DefaultBrowserStatus, open_in_label, other_browser};
use crate::markdown::is_safe_link;

/// What was right-clicked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextTarget {
    /// The selected text, exactly as it would be copied.
    pub selection: Option<String>,
    /// The link the target is inside.
    pub link: Option<TextLink>,
    /// The path of the file the target is a link to, as a reply wrote it: a code span or a link
    /// to a path in a thread. It offers Download.
    pub file: Option<String>,
}

/// A link in text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLink {
    pub href: String,
    pub text: String,
}

/// What choosing an item does.
#[derive(Clone, Debug, PartialEq)]
pub enum TextAction {
    Send(Box<Intent>),
    /// Hand the page to the other browser: the launcher does it, not the model.
    OpenInOtherBrowser {
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextMenuItem {
    pub label: String,
    pub action: TextAction,
}

/// The menu for `target`; empty when there is nothing to offer, and no menu is then drawn. A link
/// the app would not open (a relative path, an unknown scheme) offers nothing of its own.
#[must_use]
pub fn text_menu(
    target: &TextTarget,
    default_browser: Option<&DefaultBrowserStatus>,
) -> Vec<TextMenuItem> {
    let mut items = Vec::new();
    let send = |label: &str, intent: Intent| TextMenuItem {
        label: label.to_owned(),
        action: TextAction::Send(Box::new(intent)),
    };
    let copy = |label: &str, text: &str, what: &str| {
        send(
            label,
            Intent::CopyText {
                text: text.to_owned(),
                label: what.to_owned(),
            },
        )
    };
    if let Some(selection) = target.selection.as_deref()
        && !selection.trim().is_empty()
    {
        items.push(copy("Copy", selection, "selection"));
    }
    if let Some(link) = &target.link
        && is_safe_link(&link.href)
    {
        let url = link.href.clone();
        items.push(send("Open link", Intent::OpenLink { url: url.clone() }));
        items.push(copy("Copy link", &url, "link"));
        // A browser is offered pages only, not mail.
        let page = !url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"));
        if page && let Some(browser) = default_browser.and_then(other_browser) {
            items.push(TextMenuItem {
                label: open_in_label(&browser),
                action: TextAction::OpenInOtherBrowser { url },
            });
        }
    }
    if let Some(path) = &target.file {
        items.push(send(
            "Download",
            Intent::DownloadFilePath { path: path.clone() },
        ));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://example.com/a?b=1";

    fn elsewhere() -> DefaultBrowserStatus {
        DefaultBrowserStatus {
            is_default: false,
            current: Some("Firefox".into()),
            previous: None,
            can_register: true,
        }
    }

    fn link(href: &str) -> Option<TextLink> {
        Some(TextLink {
            href: href.into(),
            text: "the docs".into(),
        })
    }

    fn labels(items: &[TextMenuItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    fn copied(item: &TextMenuItem) -> Option<&str> {
        match &item.action {
            TextAction::Send(intent) => match intent.as_ref() {
                Intent::CopyText { text, .. } => Some(text),
                _ => None,
            },
            TextAction::OpenInOtherBrowser { .. } => None,
        }
    }

    #[test]
    fn a_file_link_offers_download_of_its_path() {
        let target = TextTarget {
            file: Some("src/lib.rs:4".into()),
            selection: None,
            link: None,
        };
        let items = text_menu(&target, None);
        assert_eq!(labels(&items), ["Download"]);
        assert!(matches!(
            &items[0].action,
            TextAction::Send(intent)
                if **intent == Intent::DownloadFilePath { path: "src/lib.rs:4".into() }
        ));
    }

    #[test]
    fn a_selection_offers_copy_of_exactly_that_text() {
        let target = TextTarget {
            file: None,
            selection: Some("  two\nlines ".into()),
            link: None,
        };
        let items = text_menu(&target, Some(&elsewhere()));
        assert_eq!(labels(&items), ["Copy"]);
        assert_eq!(copied(&items[0]), Some("  two\nlines "));
    }

    #[test]
    fn a_link_offers_open_copy_and_the_other_browser() {
        let target = TextTarget {
            file: None,
            selection: None,
            link: link(URL),
        };
        let items = text_menu(&target, Some(&elsewhere()));
        assert_eq!(
            labels(&items),
            ["Open link", "Copy link", "Open in Firefox"]
        );
        assert_eq!(
            items[0].action,
            TextAction::Send(Box::new(Intent::OpenLink { url: URL.into() }))
        );
        assert_eq!(copied(&items[1]), Some(URL));
        assert_eq!(
            items[2].action,
            TextAction::OpenInOtherBrowser { url: URL.into() }
        );
    }

    #[test]
    fn a_link_with_a_selection_also_offers_copy() {
        let target = TextTarget {
            file: None,
            selection: Some("docs".into()),
            link: link(URL),
        };
        let items = text_menu(&target, Some(&elsewhere()));
        assert_eq!(
            labels(&items),
            ["Copy", "Open link", "Copy link", "Open in Firefox"]
        );
    }

    #[test]
    fn with_no_other_browser_known_it_is_left_out() {
        let target = TextTarget {
            file: None,
            selection: None,
            link: link(URL),
        };
        let default = DefaultBrowserStatus {
            is_default: true,
            current: Some("OpenThrottle".into()),
            previous: None,
            can_register: true,
        };
        for status in [None, Some(&default)] {
            assert_eq!(
                labels(&text_menu(&target, status)),
                ["Open link", "Copy link"]
            );
        }
    }

    #[test]
    fn mail_has_no_browser_item_and_other_hrefs_no_menu() {
        let at = |href: &str| TextTarget {
            file: None,
            selection: None,
            link: link(href),
        };
        assert_eq!(
            labels(&text_menu(&at("mailto:a@b.c"), Some(&elsewhere()))),
            ["Open link", "Copy link"]
        );
        assert!(text_menu(&at("#section"), Some(&elsewhere())).is_empty());
        let blank = TextTarget {
            file: None,
            selection: Some("  \n".into()),
            link: None,
        };
        assert!(text_menu(&blank, None).is_empty());
    }
}
