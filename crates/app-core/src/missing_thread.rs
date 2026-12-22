//! The screen a thread shows in place of its conversation when this app cannot show it: the
//! thread is not on this daemon (deleted, or a link to an id it never had), or a thread link
//! named a linked machine (`openthrottle://chat/<uuid>?machine=<name>`). The app reads only its
//! own daemon's threads, so a linked machine's thread cannot open here: the screen says where it
//! is and offers Copy Link, for an agent here to read it with ot-mcp's `get_chat`, or for that
//! machine's app.

use ot_client::domain::ChatId;

use crate::chat_ref::{CopyActionView, chat_link};

/// What the screen says. Its Copy Link sends `Intent::CopyText` with `copy`'s text and label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingThreadView {
    /// "This thread is not here", "This thread is on studio".
    pub title: String,
    pub message: String,
    /// The link to the thread on its machine: set for a linked machine's thread only.
    pub copy: Option<CopyActionView>,
}

/// The screen for `chat_id`, when it needs one: `machine` names the linked machine a link said
/// it is on (shown at once, whatever the daemon answers), `not_found` says the daemon has no
/// such thread.
#[must_use]
pub(crate) fn view(
    chat_id: &ChatId,
    not_found: bool,
    machine: Option<&str>,
) -> Option<MissingThreadView> {
    if let Some(machine) = machine {
        return Some(MissingThreadView {
            title: format!("This thread is on {machine}"),
            message: format!(
                "The link is to a thread on the linked machine {machine}, which this app cannot \
                 open. Open it in OpenThrottle on {machine}, or give the link to an agent here: \
                 it can read the thread."
            ),
            copy: Some(CopyActionView {
                label: "Copy Link".to_owned(),
                text: format!("{}?machine={machine}", chat_link(chat_id)),
                toast_label: "chat link".to_owned(),
            }),
        });
    }
    not_found.then(|| MissingThreadView {
        title: "This thread is not here".to_owned(),
        message: "It may have been deleted, or the link is from another machine.".to_owned(),
        copy: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn id() -> ChatId {
        ID.parse().expect("chat id")
    }

    #[test]
    fn a_thread_the_daemon_has_needs_no_screen() {
        assert_eq!(view(&id(), false, None), None);
    }

    #[test]
    fn a_deleted_or_unknown_thread_says_it_is_not_here() {
        let screen = view(&id(), true, None).expect("a screen");
        assert_eq!(screen.title, "This thread is not here");
        assert_eq!(screen.copy, None);
    }

    #[test]
    fn a_linked_machines_thread_names_it_and_copies_its_link() {
        // Whatever the daemon answers: the id may even exist here under another thread.
        for not_found in [false, true] {
            let screen = view(&id(), not_found, Some("studio")).expect("a screen");
            assert_eq!(screen.title, "This thread is on studio");
            assert!(screen.message.contains("studio"));
            let copy = screen.copy.expect("Copy Link");
            assert_eq!(copy.label, "Copy Link");
            assert_eq!(
                copy.text,
                format!("openthrottle://chat/{ID}?machine=studio")
            );
        }
    }
}
