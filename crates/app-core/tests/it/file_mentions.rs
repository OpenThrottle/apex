//! The composer's `@` file menu headless: which `@` words open it (edge cases of the token rule),
//! the text a pick inserts (relative, absolute, quoted), and the whole flow through the driver
//! over the in-memory daemon: debounce, search, keys, insert.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::composer_editor::{MentionToken, mention_insert, mention_text, mention_token};
use ot_app_core::domain::CheckoutId;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ComposerView, FileMentionKind, Intent, MentionKey, ScreenView, Tab,
};

/// The token with the caret at the end of `text`.
fn at_end(text: &str) -> Option<MentionToken> {
    mention_token(text, u32::MAX)
}

fn query_at_end(text: &str) -> Option<String> {
    at_end(text).map(|t| t.query)
}

#[test]
fn an_at_word_at_the_start_or_after_whitespace_is_a_token() {
    assert_eq!(query_at_end("@"), Some(String::new()));
    assert_eq!(query_at_end("@src/li"), Some("src/li".to_owned()));
    assert_eq!(query_at_end("look at @src"), Some("src".to_owned()));
    assert_eq!(query_at_end("one\n@two"), Some("two".to_owned()));
    assert_eq!(query_at_end("tab\t@x"), Some("x".to_owned()));
    // The query is what precedes the caret; the word's end is where a pick replaces up to.
    let token = mention_token("see @src/lib.rs now", 7).expect("token");
    assert_eq!(token.query, "sr");
    assert_eq!(
        &"see @src/lib.rs now"[token.start..token.end],
        "@src/lib.rs"
    );
}

#[test]
fn an_at_after_an_opening_delimiter_is_a_token() {
    for opener in ["(", "[", "{", "<", "\"", "'", "`"] {
        let text = format!("see {opener}@src");
        assert_eq!(query_at_end(&text), Some("src".to_owned()), "{text:?}");
        let token = at_end(&text).expect("token");
        // The pick replaces from the `@`, so the delimiter stays.
        let (out, _) = mention_insert(&text, &token, "src/lib.rs");
        assert_eq!(out, format!("see {opener}@src/lib.rs "));
    }
    assert_eq!(query_at_end("((@x"), Some("x".to_owned()));
    // The token is anchored at its `@`, in UTF-16 units.
    let text = "😀 (@sr";
    assert_eq!(at_end(text).map(|t| t.anchor(text)), Some(4));
}

#[test]
fn emails_and_mid_word_ats_are_not_tokens() {
    for text in [
        "a@b.com",
        "mail me at a@b.com",
        "mid@word",
        "x@(src",
        "a.@b",
        "word@",
        "@a@b",
        "plain text",
        "",
    ] {
        assert_eq!(at_end(text), None, "{text:?}");
    }
    // The caret before the `@` is not in the word.
    assert_eq!(mention_token("x @src", 2), None);
}

#[test]
fn code_fences_and_spans_are_not_tokens() {
    for text in [
        "```\n@src",
        "```rust\nfn f() {}\n@src",
        "~~~\n@src",
        "```\nx\n```\nok\n```\n@src",
        "`@src`",
        "see `a` and `b @src c`",
        "``two ` ticks @src``",
        "``` @src",
    ] {
        assert_eq!(at_end(text), None, "{text:?}");
    }
    for text in [
        "```\nx\n```\n@src",
        "`done` @src",
        "`a` `b` @src",
        "a lone ` tick @src",
        "``x`` @src",
    ] {
        assert_eq!(query_at_end(text), Some("src".to_owned()), "{text:?}");
    }
}

#[test]
fn positions_are_utf16() {
    let text = "é😀 @sr";
    // é is one unit, the emoji two, then a space: the `@` is unit 4, "sr" ends at 7.
    assert_eq!(
        mention_token(text, 7).map(|t| t.query),
        Some("sr".to_owned())
    );
    assert_eq!(mention_token(text, 3), None);
    let token = mention_token(text, 7).expect("token");
    let (out, caret) = mention_insert(text, &token, "src/lib.rs");
    assert_eq!(out, "é😀 @src/lib.rs ");
    assert_eq!(caret, 4 + "@src/lib.rs ".len() as u32);
}

#[test]
fn what_a_pick_writes() {
    assert_eq!(mention_text("src/lib.rs"), "@src/lib.rs ");
    assert_eq!(
        mention_text("/Users/me/x y/lib.rs"),
        "@\"/Users/me/x y/lib.rs\" "
    );
    assert_eq!(mention_text("docs/a\tb"), "@\"docs/a\tb\" ");
    // A name with a quote cannot be quoted: left bare.
    assert_eq!(mention_text("a \"b\""), "@a \"b\" ");
    let token = mention_token("fix @li soon", 7).expect("token");
    assert_eq!(
        mention_insert("fix @li soon", &token, "src/lib.rs"),
        ("fix @src/lib.rs  soon".to_owned(), 16)
    );
}

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    (
        driver::spawn_with(daemon.clone(), config, options, sink, None),
        frames,
    )
}

fn composer(view: &AppView) -> Option<&ComposerView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref().map(|c| &c.composer),
        ScreenView::Chat { view, .. } => Some(&view.composer),
        _ => None,
    }
}

fn checkout(view: &ComposerView, label: &str) -> anyhow::Result<CheckoutId> {
    view.target_groups
        .iter()
        .flat_map(|g| &g.choices)
        .chain(&view.picked_targets)
        .find(|c| c.label == label)
        .ok_or_else(|| anyhow::anyhow!("no checkout {label}"))?
        .id
        .parse()
        .map_err(|_| anyhow::anyhow!("bad checkout id"))
}

#[tokio::test]
async fn the_menu_searches_after_the_debounce_and_inserts_relative_then_absolute_paths()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    let view = frames
        .until("a new chat composer", |v| {
            composer(v).is_some_and(|c| c.ready)
        })
        .await?;
    let setup = composer(&view).ok_or_else(|| anyhow::anyhow!("composer"))?;
    let apex = checkout(setup, "apex")?;
    let chat = checkout(setup, "apex-chat")?;
    daemon.set_files(apex, &["src/lib.rs", "src/my notes.md", "docs/"]);
    daemon.set_files(chat, &["src/chat.rs"]);

    // No target, no menu, no search.
    controller.intent(Intent::SetChatDraft {
        text: "@src".to_owned(),
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(daemon.file_searches().is_empty());

    // The working directory is the first one toggled.
    for id in [apex, chat] {
        controller.intent(Intent::ToggleChatTarget {
            checkout_id: id.to_string(),
        });
    }
    // Typing fast searches once, for the last word.
    for text in ["@s", "@sr", "@src"] {
        controller.intent(Intent::SetChatDraft {
            text: text.to_owned(),
        });
    }
    let view = frames
        .until("the menu", |v| {
            composer(v).is_some_and(|c| c.file_mentions.len() == 3)
        })
        .await?;
    let searches = daemon.file_searches();
    assert_eq!(searches, [(vec![apex, chat], "src".to_owned())]);
    let menu = &composer(&view)
        .ok_or_else(|| anyhow::anyhow!("composer"))?
        .file_mentions;
    assert_eq!(menu[0].label, "src/lib.rs");
    assert_eq!(menu[0].detail, "apex");
    assert_eq!(menu[1].label, "src/chat.rs");
    assert_eq!(menu[1].detail, "apex-chat");
    assert_eq!(menu[0].kind, FileMentionKind::File);
    assert!(menu[0].selected);

    // Down, Enter: the second target's file, absolute.
    controller.intent(Intent::MentionKey {
        key: MentionKey::Down,
    });
    controller.intent(Intent::MentionKey {
        key: MentionKey::Accept,
    });
    let view = frames
        .until("the inserted path", |v| {
            composer(v).is_some_and(|c| c.draft.starts_with("@/") && c.file_mentions.is_empty())
        })
        .await?;
    let inserted = composer(&view).ok_or_else(|| anyhow::anyhow!("composer"))?;
    assert_eq!(
        inserted.draft,
        "@/Users/demo/.openthrottle/worktrees/apex/apex-chat/src/chat.rs "
    );
    assert_eq!(inserted.draft_caret as usize, inserted.draft.len());

    // A file of the working directory is relative, quoted when its name has a space, and a
    // click picks as Enter does.
    controller.intent(Intent::SetChatDraft {
        text: "read @my".to_owned(),
    });
    frames
        .until("the second menu", |v| {
            composer(v).is_some_and(|c| c.file_mentions.len() == 1)
        })
        .await?;
    controller.intent(Intent::PickMention { index: 0 });
    let view = frames
        .until("the quoted path", |v| {
            composer(v).is_some_and(|c| c.draft.contains('"'))
        })
        .await?;
    assert_eq!(
        composer(&view).map(|c| c.draft.as_str()),
        Some("read @\"src/my notes.md\" ")
    );

    // Esc closes the menu for that word.
    controller.intent(Intent::SetChatDraft {
        text: "@docs".to_owned(),
    });
    frames
        .until("the third menu", |v| {
            composer(v).is_some_and(|c| !c.file_mentions.is_empty())
        })
        .await?;
    controller.intent(Intent::MentionKey {
        key: MentionKey::Dismiss,
    });
    frames
        .until("the menu closed", |v| {
            composer(v).is_some_and(|c| c.file_mentions.is_empty())
        })
        .await?;
    Ok(())
}
