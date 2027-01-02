//! Threads' secrets (plan 01a2c5bb): the value is in nothing the store writes or publishes.

use std::path::Path;

use ot_api::domain::{
    AgentSessionEnd, Chat, ChatAccess, ChatId, ChatSecretFile, ChatSecretId, NewChat, NewChatTurn,
    PermissionAnswer, PermissionResolvedBy, Question, QuestionAnswers, RuleKind, RuleSpec,
    TurnEdit, TurnStatus, UnixMillis,
};
use ot_store::{ChatStreamItem, LiveOutput, Store, StoreError};
use serde_json::json;

/// With a quote and a line break, so its JSON form differs.
const VALUE: &str = "sk-\"live\"/9+Q\nsecond-line-of-it";
/// `printf %s VALUE | base64`.
const IN_BASE64: &str = "c2stImxpdmUiLzkrUQpzZWNvbmQtbGluZS1vZi1pdA==";

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn new_chat(title: &str) -> NewChat {
    NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: true,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    }
}

fn message(chat: ChatId, prompt: &str) -> NewChatTurn {
    NewChatTurn {
        chat_id: chat,
        prompt: prompt.to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue: false,
        subject: None,
        attachments: Vec::new(),
    }
}

async fn chat_with_secret(store: &Store) -> anyhow::Result<Chat> {
    let chat = store.create_chat(new_chat("t")).await?;
    let heirs = store.secret_heirs(chat.id).await?;
    store
        .live_secrets()
        .add(ChatSecretId::new_v7(), chat.id, "KEY", VALUE, heirs);
    Ok(chat)
}

/// Fails when a part of the value is in the database file or its write-ahead log.
fn assert_not_on_disk(dir: &Path) -> anyhow::Result<()> {
    let mut read = 0;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let bytes = std::fs::read(&path)?;
        read += bytes.len();
        // Each line, so no escaping of the break between them hides one.
        for part in [
            "live\"/9",
            "live\\\"/9",
            "second-line-of-it",
            &IN_BASE64[..40],
        ] {
            anyhow::ensure!(
                !bytes
                    .windows(part.len())
                    .any(|found| found == part.as_bytes()),
                "{part} is in {}",
                path.display()
            );
        }
    }
    anyhow::ensure!(read > 0, "no database to look in");
    Ok(())
}

#[tokio::test]
async fn nothing_the_store_writes_holds_the_value() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let chat = chat_with_secret(&store).await?;
    let echo = format!("got {VALUE} here");

    let turn = store.send_chat_turn(message(chat.id, &echo)).await?;
    assert_eq!(turn.prompt, "got [secret KEY] here");
    store.start_chat_turn(turn.id).await?;
    for payload in [
        json!({"kind": "toolResult", "id": "t", "output": echo, "isError": false}),
        json!({"kind": "toolResult", "id": "t", "output": IN_BASE64, "isError": false}),
        json!({"kind": "toolCall", "id": "t", "name": "Bash", "input": {"command": echo, VALUE: 1}}),
        // JSON in a string, as a tool prints it.
        json!({"kind": "text", "text": json!({ "key": VALUE }).to_string()}),
    ] {
        let kind = payload["kind"].as_str().unwrap_or_default().to_owned();
        store
            .append_chat_event(chat.id, Some(turn.id), &kind, &payload)
            .await?;
    }

    // A permission request and its refusal, a question and its answer.
    let input = json!({ "command": echo });
    let request = store
        .record_permission_request(turn.id, "r", "Bash", &input, Some(&echo), Some(VALUE))
        .await?;
    assert_eq!(request.input["command"], "got [secret KEY] here");
    store
        .answer_permission_request(
            turn.id,
            "r",
            PermissionAnswer::Deny {
                message: Some(echo.clone()),
            },
            PermissionResolvedBy::User,
        )
        .await?;
    let questions = [Question {
        question: format!("is it {VALUE}?"),
        header: None,
        options: Vec::new(),
        multi_select: false,
    }];
    let asked = store
        .record_question(turn.id, "q", &questions, &json!({ "questions": questions }))
        .await?;
    let shown = &asked.questions.as_ref().expect("a question")[0].question;
    assert_eq!(shown, "is it [secret KEY]?");
    store
        .answer_question(
            turn.id,
            "q",
            Some(QuestionAnswers::from([(shown.clone(), echo.clone())])),
        )
        .await?;

    // What a queued message becomes, what a turn ends with and what a compaction leaves.
    let queued = store.append_turn(message(chat.id, "next")).await?;
    let edit = TurnEdit {
        prompt: Some(echo.clone()),
        ..TurnEdit::default()
    };
    store.edit_queued_turn(queued.id, edit).await?;
    store
        .finish_chat_turn(turn.id, TurnStatus::Failed, Some(&echo), None)
        .await?;
    store
        .begin_agent_session(chat.id, AgentSessionEnd::Compacted, false, Some(&echo))
        .await?;

    // The threads that come from it.
    let (native, _) = store.create_native_subagent(chat.id, &echo, &echo).await?;
    let child = store.create_child_chat(new_chat(&echo), chat.id).await?;
    assert_eq!(child.title, "got [secret KEY] here");
    let fork = store.fork_chat_with_history(chat.id).await?;
    for id in [native.id, child.id, fork.id] {
        let event = store
            .append_chat_event(id, None, "text", &json!({"kind": "text", "text": echo}))
            .await?;
        assert_eq!(event.payload["text"], "got [secret KEY] here");
    }
    for title in [
        store.rename_chat(chat.id, &echo).await?.title,
        store.set_derived_title(fork.id, &echo).await?.title,
        native.title,
    ] {
        assert!(!title.contains("second-line"), "{title}");
    }
    let tab = store
        .add_browser_tab(chat.id, &format!("https://x.test/?k={VALUE}"))
        .await?;
    store
        .set_browser_tab_page(tab.id, "https://x.test/sk-%22live%22%2F9%2BQ", &echo)
        .await?;
    assert_not_on_disk(dir.path())
}

#[tokio::test]
async fn a_saved_rule_reads_the_command_as_it_was_asked() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = chat_with_secret(&store).await?;
    store
        .add_chat_rule(
            chat.id,
            &RuleSpec {
                tool: "Bash".to_owned(),
                kind: RuleKind::ExactCommand,
                value: "echo [secret KEY]".to_owned(),
            },
        )
        .await?;
    let turn = store.send_chat_turn(message(chat.id, "go")).await?;
    store.start_chat_turn(turn.id).await?;
    let input = json!({ "command": format!("echo {VALUE}") });
    let request = store
        .record_permission_request(turn.id, "r", "Bash", &input, None, None)
        .await?;
    // What is shown matches the rule; what would run does not.
    assert_eq!(request.input["command"], "echo [secret KEY]");
    assert_eq!(request.answer, None);
    Ok(())
}

#[tokio::test]
async fn live_text_split_anywhere_never_shows_the_value() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = chat_with_secret(&store).await?;
    let turn = store.append_turn(message(chat.id, "go")).await?;
    let mut live = store.subscribe_chat_list();
    let text = format!("a {VALUE} b");
    for piece in text.as_bytes().chunks(3) {
        store.publish_delta(chat.id, turn.id, std::str::from_utf8(piece)?);
    }
    let mut shown = String::new();
    while let Ok(item) = live.try_recv() {
        if let ChatStreamItem::TextDelta { text, .. } = item {
            shown.push_str(&text);
        }
    }
    assert_eq!(shown, "a [secret KEY] b");
    let joined = store.join_chat(chat.id).await;
    assert_eq!(joined.buffered.expect("text so far").text, shown);

    // The start of a value waits, and the complete text takes its place.
    store.publish_delta(chat.id, turn.id, " sk-\"li");
    let text = json!({"kind": "text", "text": "done"});
    store
        .append_chat_event(chat.id, Some(turn.id), "text", &text)
        .await?;
    store.publish_delta(chat.id, turn.id, "next");
    let joined = store.join_chat(chat.id).await;
    assert_eq!(joined.buffered.expect("new text").text, "next");

    for (output, want) in [
        (format!("x\n{VALUE}\ny"), "x\n[secret KEY]\ny"),
        ("x\nsk-\"live\"/9".to_owned(), "x\n"),
        ("line-of-it\nok".to_owned(), "[secret KEY]\nok"),
    ] {
        store.publish_tool_output(LiveOutput {
            chat_id: chat.id,
            turn_id: turn.id,
            call_id: "c".to_owned(),
            output,
        });
        let outputs = store.join_chat(chat.id).await.outputs;
        assert_eq!(outputs[0].output, want);
    }
    Ok(())
}

#[tokio::test]
async fn a_thread_without_a_secret_has_no_scrubber() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let other = store.create_chat(new_chat("o")).await?;
    assert!(store.chat_scrubber(other.id).is_none());
    let chat = chat_with_secret(&store).await?;
    assert!(store.chat_scrubber(chat.id).is_some());
    assert!(store.chat_scrubber(other.id).is_none());
    let text = json!({"kind": "text", "text": VALUE});
    let event = store
        .append_chat_event(other.id, None, "text", &text)
        .await?;
    assert_eq!(event.payload, text);
    Ok(())
}

#[tokio::test]
async fn a_second_file_of_a_name_closes_the_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("t")).await?;
    let file = |at: i64| ChatSecretFile {
        id: ChatSecretId::new_v7(),
        chat_id: chat.id,
        name: "KEY".to_owned(),
        path: "/x/KEY".to_owned(),
        created_at: UnixMillis(at),
        expires_at: UnixMillis(at + 10),
        removed_at: None,
    };
    let (first, second) = (file(1), file(2));
    assert_eq!(store.add_chat_secret_file(&first).await?, None);
    assert_eq!(store.add_chat_secret_file(&second).await?, Some(first.id));
    let closed = store.chat_secret_file(first.id).await?.expect("kept");
    assert_eq!(closed.removed_at, Some(UnixMillis(2)));
    assert_eq!(
        store.live_chat_secret_files().await?,
        [(second.clone(), false)]
    );
    store.archive_chat(chat.id).await?;
    assert_eq!(store.live_chat_secret_files().await?, [(second, true)]);
    let refused = store.add_chat_secret_file(&file(3)).await;
    assert!(matches!(refused, Err(StoreError::Invalid(_))));
    Ok(())
}

#[tokio::test]
async fn a_chat_lists_its_own_files_until_they_are_closed() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("one")).await?;
    let other = store.create_chat(new_chat("two")).await?;
    let file = |chat: ChatId, name: &str| ChatSecretFile {
        id: ChatSecretId::new_v7(),
        chat_id: chat,
        name: name.to_owned(),
        path: format!("/s/{name}"),
        created_at: UnixMillis(1),
        expires_at: UnixMillis(2),
        removed_at: None,
    };
    let (mine, theirs) = (file(chat.id, "MINE"), file(other.id, "THEIRS"));
    for file in [&mine, &theirs] {
        store.add_chat_secret_file(file).await?;
    }
    assert_eq!(
        store.chat_secret_files(chat.id).await?,
        std::slice::from_ref(&mine)
    );
    store.close_chat_secret_file(mine.id, UnixMillis(5)).await?;
    store.close_chat_secret_file(mine.id, UnixMillis(9)).await?;
    assert_eq!(store.chat_secret_files(chat.id).await?, []);
    let closed = store.chat_secret_file(mine.id).await?;
    assert_eq!(
        closed.and_then(|f| f.removed_at),
        Some(UnixMillis(5)),
        "the first time stays"
    );
    Ok(())
}

/// A fork, and a thread moved to another machine, ask for a secret themselves.
#[tokio::test]
async fn a_copy_of_a_thread_does_not_say_where_its_files_are() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("t")).await?;
    let path = format!("/x/{}/KEY", chat.id);
    let file = ChatSecretFile {
        id: ChatSecretId::new_v7(),
        chat_id: chat.id,
        name: "KEY".to_owned(),
        path: path.clone(),
        created_at: UnixMillis(1),
        expires_at: UnixMillis(2),
        removed_at: None,
    };
    store.add_chat_secret_file(&file).await?;
    let prompt = format!("read `{path}`");
    let turn = store.append_turn(message(chat.id, &prompt)).await?;
    store.start_chat_turn(turn.id).await?;
    let ran = json!({"kind": "toolCall", "input": {"command": format!("cat {path}")}});
    store
        .append_chat_event(chat.id, Some(turn.id), "toolCall", &ran)
        .await?;
    store
        .finish_chat_turn(turn.id, TurnStatus::Completed, Some(&path), None)
        .await?;
    // A later file of that name would be in the same place.
    store.close_chat_secret_file(file.id, UnixMillis(3)).await?;

    let fork = store.fork_chat_with_history(chat.id).await?;
    let copied = format!("{:?}", store.page_chat_turns(fork.id, None, 10).await?);
    let moved = serde_json::to_string(&store.export_chat_history(chat.id).await?)?;
    for copy in [&copied, &moved] {
        assert!(!copy.contains(&path), "{copy}");
        assert!(copy.contains("cat (not in this thread: ask for KEY)"));
        assert!(copy.contains("read `(not in this thread: ask for KEY)`"));
    }
    let kept = format!("{:?}", store.page_chat_turns(chat.id, None, 10).await?);
    assert!(kept.contains(&prompt), "the thread itself keeps it");
    Ok(())
}
