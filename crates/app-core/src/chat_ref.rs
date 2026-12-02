//! References to a chat: what a chat's "Copy" actions put on the clipboard, and the chip a chat
//! link becomes when it is pasted into a composer.
//!
//! A chat link is `openthrottle://chat/<uuid>`. Pasted into the composer it becomes a Markdown
//! link titled with the chat's name, `[Fix flaky test](openthrottle://chat/<uuid>)`, which the
//! editor draws as one chip (see [`chips`]) and deletes as one unit. The draft stays plain
//! Markdown, so the agent receives the title and a link it can resolve: ot-mcp's `get_chat`
//! accepts the link or the bare id.
//!
//! This is the composer's chip model. Plan b8f7f54e's `@` mentions are meant to share it: a
//! mention is another link scheme that [`chips`] would recognise.

use std::ops::Range;

use ot_client::domain::ChatId;
use ot_markdown::{Block, Document, Inline};

/// What every chat link starts with.
pub const CHAT_LINK_PREFIX: &str = "openthrottle://chat/";

/// The label a chip gets when the chat's title is not known.
const UNTITLED_CHIP: &str = "Chat";

/// The link to a chat.
#[must_use]
pub fn chat_link(id: &ChatId) -> String {
    format!("{CHAT_LINK_PREFIX}{id}")
}

/// The chat a link names, when `text` (trimmed) is a chat link and nothing else. The scheme is
/// matched without regard to case, as URL schemes are.
#[must_use]
pub fn parse_chat_link(text: &str) -> Option<ChatId> {
    let text = text.trim();
    let prefix = text.get(..CHAT_LINK_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(CHAT_LINK_PREFIX) {
        return None;
    }
    let id = text[CHAT_LINK_PREFIX.len()..].trim_end_matches('/');
    if id.len() != 36 {
        return None;
    }
    id.parse().ok()
}

/// One of a chat's "Copy …" actions: the menu label and the text it copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyActionView {
    /// "Copy PR Link", "Copy Link", "Copy ID".
    pub label: String,
    pub text: String,
}

/// A chat's copy actions, in menu order: the PR link (when the chat has one), the chat link, the
/// raw id.
#[must_use]
pub fn copy_actions(id: &ChatId, pr_url: Option<&str>) -> Vec<CopyActionView> {
    let action = |label: &str, text: String| CopyActionView {
        label: label.to_owned(),
        text,
    };
    pr_url
        .map(|url| action("Copy PR Link", url.to_owned()))
        .into_iter()
        .chain([
            action("Copy Link", chat_link(id)),
            action("Copy ID", id.to_string()),
        ])
        .collect()
}

/// The pull request a chat produced: the last GitHub pull request URL in its agent's text, if
/// any (`https://github.com/<owner>/<repo>/pull/<n>`). Trailing punctuation is not part of it.
#[must_use]
pub fn last_pr_url(text: &str) -> Option<String> {
    const START: &str = "https://github.com/";
    let mut found = None;
    let mut rest = text;
    while let Some(at) = rest.find(START) {
        let candidate = &rest[at..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`'))
            .unwrap_or(candidate.len());
        let url = candidate[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if is_pr_url(url) {
            found = Some(url.to_owned());
        }
        rest = &candidate[START.len()..];
    }
    found
}

/// [`last_pr_url`] over a parsed message: its text and its links' targets, in order.
#[must_use]
pub fn last_pr_url_in(doc: &Document) -> Option<String> {
    fn inlines(content: &[Inline], out: &mut String) {
        for inline in content {
            match inline {
                Inline::Text { text } | Inline::Code { text } => {
                    out.push_str(text);
                    out.push(' ');
                }
                Inline::Link { url, content, .. } => {
                    inlines(content, out);
                    out.push_str(url);
                    out.push(' ');
                }
                Inline::Emphasis { content }
                | Inline::Strong { content }
                | Inline::Strikethrough { content } => inlines(content, out),
                Inline::Reference { .. } | Inline::SoftBreak | Inline::HardBreak => out.push(' '),
            }
        }
    }
    fn blocks(content: &[Block], out: &mut String) {
        for block in content {
            match block {
                Block::Heading { content, .. } | Block::Paragraph { content } => {
                    inlines(content, out);
                }
                Block::List { items, .. } => {
                    items.iter().for_each(|item| blocks(&item.blocks, out));
                }
                Block::Quote { blocks: inner } => blocks(inner, out),
                Block::Code { text, .. } => {
                    out.push_str(text);
                    out.push(' ');
                }
                Block::Table { header, rows, .. } => std::iter::once(header)
                    .chain(rows)
                    .flat_map(|row| &row.cells)
                    .for_each(|cell| inlines(&cell.content, out)),
                Block::Rule => {}
            }
        }
    }
    let mut text = String::new();
    blocks(&doc.blocks, &mut text);
    last_pr_url(&text)
}

fn is_pr_url(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        [owner, repo, "pull", number]
            if !owner.is_empty()
                && !repo.is_empty()
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
    )
}

/// A chat the composer can name a chip after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRefView {
    pub id: String,
    pub title: String,
}

/// The Markdown a chat link becomes in the draft: a link titled with the chat's name, the
/// characters that would end the label escaped.
#[must_use]
pub fn chip_markdown(id: &ChatId, title: &str) -> String {
    let title = title.trim();
    let title = if title.is_empty() {
        UNTITLED_CHIP
    } else {
        title
    };
    let mut label = String::with_capacity(title.len());
    for c in title.chars() {
        match c {
            '[' | ']' | '\\' => {
                label.push('\\');
                label.push(c);
            }
            '\n' | '\r' => label.push(' '),
            _ => label.push(c),
        }
    }
    format!("[{label}]({})", chat_link(id))
}

/// What pasting `pasted` over `start..end` (byte offsets) does when it is a chat link: the draft
/// with a titled chip in its place, and the caret after the chip. `None` for anything else, which
/// pastes as usual.
#[must_use]
pub fn paste_chip(
    text: &str,
    start: usize,
    end: usize,
    pasted: &str,
    chats: &[ChatRefView],
) -> Option<(String, usize)> {
    let id = parse_chat_link(pasted)?;
    let key = id.to_string();
    let title = chats
        .iter()
        .find(|chat| chat.id.eq_ignore_ascii_case(&key))
        .map_or(UNTITLED_CHIP, |chat| chat.title.as_str());
    let chip = chip_markdown(&id, title);
    let mut out = String::with_capacity(text.len() + chip.len());
    out.push_str(&text[..start]);
    out.push_str(&chip);
    let caret = out.len();
    out.push_str(&text[end..]);
    Some((out, caret))
}

/// Where the chips are in `text`, in bytes, in order: every Markdown link whose target is a chat
/// link, and every bare chat link outside one. Code spans and blocks are left alone.
#[must_use]
pub fn chips(text: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    let lower = text.to_ascii_lowercase();
    let code: Vec<Range<usize>> = ot_markdown::highlight(text)
        .into_iter()
        .filter(|run| run.style.code || run.style.code_block)
        .map(|run| run.range)
        .collect();
    let in_code = |at: usize| code.iter().any(|range| range.contains(&at));
    let mut from = 0;
    while let Some(at) = lower[from..].find(CHAT_LINK_PREFIX).map(|i| from + i) {
        let id_end = at + CHAT_LINK_PREFIX.len() + 36;
        from = at + CHAT_LINK_PREFIX.len();
        let Some(link) = text.get(at..id_end) else {
            continue;
        };
        if parse_chat_link(link).is_none() || in_code(at) {
            continue;
        }
        let range = titled_range(text, at, id_end).unwrap_or(at..id_end);
        if found.last().is_none_or(|last| last.end <= range.start) {
            found.push(range);
        }
    }
    found
}

/// `[label](link)` around the link at `at..id_end`, when it is one.
fn titled_range(text: &str, at: usize, id_end: usize) -> Option<Range<usize>> {
    if !text[..at].ends_with("](") || !text[id_end..].starts_with(')') {
        return None;
    }
    let close = at - 2;
    let line_start = text[..close].rfind('\n').map_or(0, |i| i + 1);
    let bytes = text.as_bytes();
    // Walk back to the `[` that opens the label, skipping escaped brackets.
    let mut depth = 0usize;
    let mut i = close;
    while i > line_start {
        i -= 1;
        let escaped = i > 0 && bytes[i - 1] == b'\\';
        match bytes[i] {
            b']' if !escaped => depth += 1,
            b'[' if !escaped => {
                if depth == 0 {
                    return Some(i..id_end + 1);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn id() -> ChatId {
        ID.parse().expect("a uuid")
    }

    #[test]
    fn links_round_trip() {
        let link = chat_link(&id());
        assert_eq!(link, format!("openthrottle://chat/{ID}"));
        assert_eq!(parse_chat_link(&link), Some(id()));
        assert_eq!(parse_chat_link(&format!("  {link}/\n")), Some(id()));
        assert_eq!(
            parse_chat_link(&format!("OpenThrottle://Chat/{}", ID.to_uppercase())),
            Some(id())
        );
        assert_eq!(parse_chat_link(ID), None);
        assert_eq!(parse_chat_link("openthrottle://chat/nope"), None);
        assert_eq!(parse_chat_link(&format!("see {link}")), None);
        assert_eq!(parse_chat_link(&format!("{link}x")), None);
    }

    #[test]
    fn copy_actions_lead_with_the_pr_when_there_is_one() {
        let labels = |actions: Vec<CopyActionView>| -> Vec<String> {
            actions.into_iter().map(|a| a.label).collect()
        };
        assert_eq!(labels(copy_actions(&id(), None)), ["Copy Link", "Copy ID"]);
        let with_pr = copy_actions(&id(), Some("https://github.com/o/r/pull/7"));
        assert_eq!(with_pr[0].text, "https://github.com/o/r/pull/7");
        assert_eq!(with_pr[1].text, chat_link(&id()));
        assert_eq!(with_pr[2].text, ID);
    }

    #[test]
    fn the_last_pr_url_wins() {
        let text = "Opened https://github.com/o/r/pull/12. Then (https://github.com/o/r/pull/13).";
        assert_eq!(
            last_pr_url(text).as_deref(),
            Some("https://github.com/o/r/pull/13")
        );
        assert_eq!(
            last_pr_url("[PR](https://github.com/OpenThrottle/apex/pull/35)").as_deref(),
            Some("https://github.com/OpenThrottle/apex/pull/35")
        );
        assert_eq!(last_pr_url("https://github.com/o/r/issues/3"), None);
        assert_eq!(last_pr_url("https://github.com/o/r/pull/3/files"), None);
        assert_eq!(last_pr_url("https://github.com/o/r/pull/x"), None);
        assert_eq!(last_pr_url("nothing"), None);
    }

    #[test]
    fn a_pr_link_behind_link_text_is_found() {
        let doc = ot_markdown::parse("Opened [the PR](https://github.com/o/r/pull/9).\n\n- done");
        assert_eq!(
            last_pr_url_in(&doc).as_deref(),
            Some("https://github.com/o/r/pull/9")
        );
        assert_eq!(last_pr_url_in(&ot_markdown::parse("no pr")), None);
    }

    #[test]
    fn chip_labels_escape_brackets() {
        assert_eq!(
            chip_markdown(&id(), "Fix [flaky] test"),
            format!("[Fix \\[flaky\\] test](openthrottle://chat/{ID})")
        );
        assert_eq!(
            chip_markdown(&id(), "  "),
            format!("[Chat](openthrottle://chat/{ID})")
        );
    }

    #[test]
    fn pasting_a_chat_link_inserts_a_titled_chip() {
        let chats = [ChatRefView {
            id: ID.to_owned(),
            title: "Fix flaky test".to_owned(),
        }];
        let (text, caret) =
            paste_chip("see  now", 4, 4, &chat_link(&id()), &chats).expect("a chip");
        let chip = format!("[Fix flaky test](openthrottle://chat/{ID})");
        assert_eq!(text, format!("see {chip} now"));
        assert_eq!(caret, 4 + chip.len());
        assert!(paste_chip("x", 0, 1, "plain text", &chats).is_none());
        let (unknown, _) = paste_chip("", 0, 0, &chat_link(&id()), &[]).expect("a chip");
        assert!(unknown.starts_with("[Chat]("));
    }

    #[test]
    fn chips_are_titled_links_and_bare_links_outside_code() {
        let link = chat_link(&id());
        let titled = format!("[A \\] b]({link})");
        let text = format!("x {titled} and {link} but `{link}` no\n```\n{link}\n```\n{link}");
        let found: Vec<&str> = chips(&text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, [titled.as_str(), link.as_str(), link.as_str()]);
        assert!(chips("no links").is_empty());
        assert!(chips(&format!("{CHAT_LINK_PREFIX}short")).is_empty());
    }
}
