//! Side chats (plan 01a29ab9): `/side <text>` and `/btw <text>` ask something on the side without
//! disturbing the thread. Either forks the thread (`chat.fork`, through the handoff while a turn
//! runs or on an agent that cannot fork itself), sends the text with the draft's attachments and
//! chips as the fork's first message, and shows the fork beside its parent. The parent's turn, queue
//! and draft are left as they were.
//!
//! A side chat is a fork, so any thread with a `forked_from_chat_id` says whose fork it is above its
//! turns ([`SideChatOfView`]), with a link back.

use ot_client::TurnSettings;
use ot_client::domain::{AttachmentId, Chat};

/// The command names, without the slash, in the `/` menu's order.
pub const NAMES: [&str; 2] = ["side", "btw"];

/// What the `/` menu says of each.
#[must_use]
pub const fn description(name: &str) -> &'static str {
    match name.as_bytes() {
        b"btw" => "By the way: the same as /side",
        _ => "Ask on the side: a fork beside this thread, which keeps working",
    }
}

/// The text after `/side` or `/btw` when the draft is one of them (any case, spaces around); `""`
/// for the command alone. `None` for any other draft, `/sidebar` included.
#[must_use]
pub fn parse(draft: &str) -> Option<&str> {
    let name = draft.trim().strip_prefix('/')?;
    let (name, rest) = name.split_once(char::is_whitespace).unwrap_or((name, ""));
    NAMES
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
        .then(|| rest.trim())
}

/// The fork's first message: the text after the command with the draft's chips, its files, and
/// the turn settings the composer had picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideMessage {
    pub prompt: String,
    pub settings: TurnSettings,
    pub attachments: Vec<AttachmentId>,
}

/// "Side chat of <parent>" above a fork's turns: the parent's title opens it
/// (`Intent::OpenParentChat`), bringing forward the tab or split pane that already shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideChatOfView {
    /// "Side chat of".
    pub label: String,
    pub parent_title: String,
    pub parent_chat_id: String,
}

/// What a fork's title is named after its parent ("Fork of <title>", as `chat.fork` names it).
const FORK_TITLE_PREFIX: &str = "Fork of ";

/// The line for `chat` when it is a fork. `parent_title` is the parent's title when the app holds
/// its row; otherwise the fork's own title says it, or a plain phrase does.
#[must_use]
pub fn side_chat_of(chat: &Chat, parent_title: Option<&str>) -> Option<SideChatOfView> {
    let parent = chat.forked_from_chat_id?;
    let parent_title = parent_title
        .map(str::to_owned)
        .or_else(|| {
            chat.title
                .strip_prefix(FORK_TITLE_PREFIX)
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "the thread it came from".to_owned());
    Some(SideChatOfView {
        label: "Side chat of".to_owned(),
        parent_title,
        parent_chat_id: parent.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_and_btw_take_the_rest_of_the_draft() {
        for (draft, rest) in [
            ("/side what does this return?", "what does this return?"),
            (" /BTW  is this safe ", "is this safe"),
            ("/side", ""),
            ("/btw\nfirst\nsecond", "first\nsecond"),
        ] {
            assert_eq!(parse(draft), Some(rest), "{draft}");
        }
        for draft in ["/sidebar", "side note", "/fork x", "ask /side x", ""] {
            assert_eq!(parse(draft), None, "{draft}");
        }
    }

    #[test]
    fn a_fork_names_its_parent() {
        let parent = ot_client::domain::ChatId::new_v7();
        let mut chat = crate::testing::chat();
        chat.title = "Fork of Fix the lexer".to_owned();
        assert_eq!(side_chat_of(&chat, Some("x")), None, "not a fork");
        chat.forked_from_chat_id = Some(parent);
        let view = side_chat_of(&chat, Some("Fix the lexer (renamed)")).expect("a fork");
        assert_eq!(view.parent_title, "Fix the lexer (renamed)");
        assert_eq!(view.parent_chat_id, parent.to_string());
        assert_eq!(
            side_chat_of(&chat, None).map(|v| v.parent_title).as_deref(),
            Some("Fix the lexer"),
            "from the fork's own title"
        );
        chat.title = "Renamed fork".to_owned();
        assert_eq!(
            side_chat_of(&chat, None).map(|v| v.parent_title).as_deref(),
            Some("the thread it came from")
        );
    }
}
