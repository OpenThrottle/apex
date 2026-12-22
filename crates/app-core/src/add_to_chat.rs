//! Add to chat (plan 01a29ab9): a side chat's or a subagent's reply brought back to the thread it
//! came from. A thread with a `forked_from_chat_id` or a `parent_chat_id` offers it on each
//! finished reply and in its menu (the latest reply). It puts a quote chip of the reply (or of the
//! part selected in it) and a link chip to this thread at the end of the parent's draft, and
//! focuses the parent: the split's other pane when it is beside, else its tab, else a new tab.
//!
//! Whether the parent can take it is read from the thread list, or from `chat.get` when the list
//! does not hold the parent ([`ParentState`]); an archived or deleted parent disables the action
//! with the reason as its tooltip.

use ot_client::domain::{Chat, ChatId};

/// The action's label, on a reply and in the thread's menu.
pub const LABEL: &str = "Add to chat";

/// What the app knows of a parent the thread list does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParentState {
    /// `chat.get` is on its way.
    Loading,
    Found(Box<Chat>),
    /// `chat.get` found nothing: the parent was deleted for good.
    Gone,
}

/// Add to chat on a thread's replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddToChatView {
    /// "Add to chat".
    pub label: String,
    /// "Add this reply to <parent>'s message", or the reason it is disabled.
    pub tooltip: String,
    /// Why it cannot be used; `None` when it can.
    pub disabled_reason: Option<String>,
    /// The finished turns with a reply, which each show the action.
    pub turn_ids: Vec<String>,
}

/// The thread `chat` came from: the one it was forked from, else the one that delegated it.
#[must_use]
pub const fn parent_of(chat: &Chat) -> Option<ChatId> {
    match chat.forked_from_chat_id {
        Some(id) => Some(id),
        None => chat.parent_chat_id,
    }
}

/// Why the parent cannot take a reply, from its row (`None` when the app has none yet).
#[must_use]
pub fn parent_refusal(parent: Option<&Chat>, gone: bool) -> Option<String> {
    if gone || parent.is_some_and(|p| p.deleted_at.is_some()) {
        return Some("The thread this came from was deleted".to_owned());
    }
    parent.filter(|p| p.archived_at.is_some()).map(|p| {
        format!(
            "\u{201c}{}\u{201d} is archived: unarchive it first",
            title(p)
        )
    })
}

/// The action for a thread whose parent is `parent` (its row when known), with `turn_ids` the
/// finished replies. `blocked` is a reason that comes before the parent's (offline, a send on its
/// way).
#[must_use]
pub fn view(
    parent: Option<&Chat>,
    gone: bool,
    blocked: Option<&str>,
    turn_ids: Vec<String>,
) -> AddToChatView {
    let disabled_reason = parent_refusal(parent, gone)
        .or_else(|| blocked.map(str::to_owned))
        .or_else(|| {
            turn_ids
                .is_empty()
                .then(|| "No finished reply yet".to_owned())
        });
    let tooltip = disabled_reason.clone().unwrap_or_else(|| match parent {
        Some(parent) => format!("Add this reply to \u{201c}{}\u{201d}", title(parent)),
        None => "Add this reply to the thread it came from".to_owned(),
    });
    AddToChatView {
        label: LABEL.to_owned(),
        tooltip,
        disabled_reason,
        turn_ids,
    }
}

fn title(chat: &Chat) -> &str {
    let title = chat.title.trim();
    if title.is_empty() {
        "the thread"
    } else {
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_client::domain::UnixMillis;

    fn parent() -> Chat {
        let mut chat = crate::testing::chat();
        chat.title = "Fix the lexer".to_owned();
        chat
    }

    #[test]
    fn a_fork_or_a_delegated_chat_has_a_parent() {
        let mut chat = crate::testing::chat();
        assert_eq!(parent_of(&chat), None);
        let delegator = ChatId::new_v7();
        chat.parent_chat_id = Some(delegator);
        assert_eq!(parent_of(&chat), Some(delegator));
        let source = ChatId::new_v7();
        chat.forked_from_chat_id = Some(source);
        assert_eq!(parent_of(&chat), Some(source), "the fork's source first");
    }

    #[test]
    fn an_archived_or_deleted_parent_disables_it_with_the_reason() {
        let ids = vec!["t1".to_owned()];
        let mut chat = parent();
        let open = view(Some(&chat), false, None, ids.clone());
        assert_eq!(open.disabled_reason, None);
        assert_eq!(
            open.tooltip,
            "Add this reply to \u{201c}Fix the lexer\u{201d}"
        );

        chat.archived_at = Some(UnixMillis(1));
        let archived = view(Some(&chat), false, None, ids.clone());
        assert_eq!(
            archived.disabled_reason.as_deref(),
            Some("\u{201c}Fix the lexer\u{201d} is archived: unarchive it first")
        );
        assert_eq!(Some(archived.tooltip), archived.disabled_reason);

        chat.deleted_at = Some(UnixMillis(2));
        assert_eq!(
            view(Some(&chat), false, None, ids.clone())
                .disabled_reason
                .as_deref(),
            Some("The thread this came from was deleted")
        );
        assert!(view(None, true, None, ids).disabled_reason.is_some());
    }

    #[test]
    fn no_finished_reply_or_a_block_disables_it() {
        let chat = parent();
        assert_eq!(
            view(Some(&chat), false, None, Vec::new())
                .disabled_reason
                .as_deref(),
            Some("No finished reply yet")
        );
        assert_eq!(
            view(Some(&chat), false, Some("Offline"), vec!["t".to_owned()])
                .disabled_reason
                .as_deref(),
            Some("Offline")
        );
    }
}
