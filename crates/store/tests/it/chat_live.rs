//! The chat live channel, the send/cancel writes and the paged turns.

use ot_api::domain::{ChatAccess, ChatId, ChatTurnId, NewChat, NewChatTurn, TurnStatus};
use ot_store::domain::{MAX_TAIL_BYTES, OutputTail};
use ot_store::{ChatStreamItem, KIND_TEXT, LiveOutput, Store, TOOL_OUTPUT_EVERY};
use serde_json::json;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn chat(store: &Store) -> anyhow::Result<ChatId> {
    Ok(store
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id)
}

fn turn(chat_id: ChatId, prompt: &str) -> NewChatTurn {
    NewChatTurn {
        chat_id,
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

#[tokio::test]
async fn a_late_join_gets_the_text_so_far_until_the_text_event_supersedes_it() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let turn_id = ChatTurnId::new_v7();

    store.publish_delta(chat_id, turn_id, "hel");
    let mut early = store.join_chat(chat_id).await;
    store.publish_delta(chat_id, turn_id, "lo");

    // The early joiner has the first piece buffered and sees the second live.
    assert_eq!(
        early.buffered.as_ref().map(|b| b.text.as_str()),
        Some("hel")
    );
    assert!(matches!(
        early.rx.recv().await?,
        ChatStreamItem::TextDelta { text, .. } if text == "lo"
    ));
    let late = store.join_chat(chat_id).await;
    assert_eq!(
        late.buffered.as_ref().map(|b| b.text.as_str()),
        Some("hello")
    );

    // Another chat's deltas are not this chat's buffer.
    let other = chat(&store).await?;
    store.publish_delta(other, ChatTurnId::new_v7(), "x");
    assert_eq!(
        store.join_chat(chat_id).await.buffered.map(|b| b.text),
        Some("hello".to_owned())
    );

    // The complete text event supersedes the buffer, and is published after its commit.
    let event = store
        .append_chat_event(chat_id, Some(turn_id), KIND_TEXT, &json!({"text": "hello"}))
        .await?;
    let after = store.join_chat(chat_id).await;
    assert_eq!(after.buffered, None);
    assert_eq!(after.published_up_to, event.id);
    // Other chats' items share the channel; the event is the one for this chat.
    let live = loop {
        if let ChatStreamItem::Event(e) = early.rx.recv().await? {
            break e;
        }
    };
    assert_eq!(live.id, event.id);
    Ok(())
}

#[tokio::test]
async fn the_buffer_is_dropped_when_the_turn_ends() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let turn = store.append_turn(turn(chat_id, "go")).await?;
    store.start_chat_turn(turn.id).await?;
    store.publish_delta(chat_id, turn.id, "partial");
    assert!(store.join_chat(chat_id).await.buffered.is_some());
    store
        .finish_chat_turn(turn.id, TurnStatus::Failed, Some("boom"), None)
        .await?;
    assert_eq!(store.join_chat(chat_id).await.buffered, None);
    Ok(())
}

#[tokio::test]
async fn the_first_join_starts_from_what_is_stored() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let stored = store
        .append_chat_event(chat_id, None, "turnAdded", &json!({}))
        .await?;
    drop(store);
    // A new run of the daemon: nothing was published yet, but the table has history.
    let store = Store::open(&dir.path().join("otd.db")).await?;
    assert_eq!(store.join_chat(chat_id).await.published_up_to, stored.id);
    Ok(())
}

#[tokio::test]
async fn list_changes_are_published_with_the_running_flag() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut rx = store.subscribe_chat_list();
    let chat_id = chat(&store).await?;
    store.rename_chat(chat_id, "named").await?;
    store.pin_chat(chat_id, true).await?;
    let sent = store.send_chat_turn(turn(chat_id, "go")).await?;
    store.start_chat_turn(sent.id).await?;
    store
        .finish_chat_turn(sent.id, TurnStatus::Completed, None, None)
        .await?;
    store.delete_chat(chat_id).await?;
    store.restore_chat(chat_id).await?;

    let mut seen = Vec::new();
    // Turn events share the channel; only the list items count.
    while seen.len() < 8 {
        let ChatStreamItem::ListChanged(item) = rx.recv().await? else {
            continue;
        };
        seen.push((item.chat.title, item.chat.pinned, item.running));
    }
    let named = |title: &str, pinned, running| (title.to_owned(), pinned, running);
    assert_eq!(
        seen,
        [
            named("t", false, false),     // created
            named("named", false, false), // renamed
            named("named", true, false),  // pinned
            named("named", true, true),   // sent: its job is written
            named("named", true, true),   // started
            named("named", true, false),  // finished
            named("named", true, false),  // deleted
            named("named", true, false),  // restored
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_send_runs_now_only_when_nothing_is_in_flight() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let first = store.send_chat_turn(turn(chat_id, "one")).await?;
    assert!(first.job_id.is_some());
    let second = store.send_chat_turn(turn(chat_id, "two")).await?;
    assert!(second.job_id.is_none() && second.status == TurnStatus::Queued);
    assert!(store.chat_is_running(chat_id).await?);
    assert_eq!(store.chat_attentions(&[chat_id]).await?.len(), 1);

    // Once the first turn fails, the chat is idle and the next send runs at once.
    store.start_chat_turn(first.id).await?;
    store
        .finish_chat_turn(first.id, TurnStatus::Failed, None, None)
        .await?;
    assert!(!store.chat_is_running(chat_id).await?);
    let third = store.send_chat_turn(turn(chat_id, "three")).await?;
    assert!(third.job_id.is_some());
    Ok(())
}

#[tokio::test]
async fn cancel_flags_a_running_turn_and_settles_one_not_yet_claimed() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    assert_eq!(store.request_chat_cancel(chat_id).await?, None);

    let running = store.send_chat_turn(turn(chat_id, "one")).await?;
    // About to run (job written, not claimed): settled at once.
    let cancelled = store.request_chat_cancel(chat_id).await?;
    assert_eq!(
        cancelled.as_ref().map(|t| (t.id, t.status)),
        Some((running.id, TurnStatus::Cancelled))
    );

    // Running: flagged, still RUNNING, and the first request's time is kept.
    let next = store.send_chat_turn(turn(chat_id, "two")).await?;
    store.start_chat_turn(next.id).await?;
    let flagged = store
        .request_chat_cancel(chat_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no turn"))?;
    assert_eq!(flagged.status, TurnStatus::Running);
    let at = flagged.cancel_requested_at;
    assert!(at.is_some());
    let again = store.request_chat_cancel(chat_id).await?;
    assert_eq!(again.and_then(|t| t.cancel_requested_at), at);
    Ok(())
}

#[tokio::test]
async fn turns_page_backwards_with_their_events() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let mut turns = Vec::new();
    for n in 1..=5 {
        let t = store.append_turn(turn(chat_id, &format!("p{n}"))).await?;
        store
            .append_chat_event(chat_id, Some(t.id), "text", &json!({"n": n}))
            .await?;
        turns.push(t);
    }
    let newest = store.page_chat_turns(chat_id, None, 2).await?;
    assert_eq!(
        newest.turns.iter().map(|(t, _)| t.seq).collect::<Vec<_>>(),
        [4, 5]
    );
    assert_eq!(newest.earlier, Some(4));
    assert!(newest.turns.iter().all(|(t, e)| e.len() == 2
        && e.iter().all(|e| e.turn_id == Some(t.id))
        && e[0].kind == "turnAdded"
        && e[1].kind == "text"));

    let middle = store.page_chat_turns(chat_id, newest.earlier, 2).await?;
    assert_eq!(
        middle.turns.iter().map(|(t, _)| t.seq).collect::<Vec<_>>(),
        [2, 3]
    );
    let first = store.page_chat_turns(chat_id, middle.earlier, 2).await?;
    assert_eq!(first.turns.len(), 1);
    assert_eq!(first.earlier, None);
    Ok(())
}

#[tokio::test]
async fn a_turns_events_are_written_with_the_change_in_causal_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let mut rx = store.join_chat(chat_id).await.rx;
    let sent = store.send_chat_turn(turn(chat_id, "go")).await?;
    let started = store.start_chat_turn(sent.id).await?;
    let done = store
        .finish_chat_turn(sent.id, TurnStatus::Completed, None, None)
        .await?;

    let stored = store.chat_events_after(chat_id, 0, 100).await?;
    let kinds: Vec<_> = stored.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["turnAdded", "turnUpdated", "turnUpdated"]);
    assert!(stored.windows(2).all(|w| w[0].id < w[1].id));
    assert_eq!(stored[0].payload, json!({ "turn": sent }));
    assert_eq!(stored[1].payload, json!({ "turn": started }));
    assert_eq!(stored[2].payload, json!({ "turn": done }));

    // Published in id order, after the commit.
    let mut published = Vec::new();
    while published.len() < 3 {
        if let ChatStreamItem::Event(event) = rx.recv().await? {
            published.push(event.id);
        }
    }
    assert_eq!(published, stored.iter().map(|e| e.id).collect::<Vec<_>>());
    Ok(())
}

#[tokio::test]
async fn a_noisy_command_is_sent_a_few_times_bounded_and_never_stored() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?;
    let turn_id = store.append_turn(turn(chat_id, "go")).await?.id;
    let mut join = store.join_chat(chat_id).await;
    let events_before = store.latest_chat_event_id(chat_id).await?;
    let live = |output: String| LiveOutput {
        chat_id,
        turn_id,
        call_id: "c1".to_owned(),
        output,
    };

    let started = std::time::Instant::now();
    let mut tail = OutputTail::default();
    for n in 0..20_000 {
        tail.push(&format!("line {n}\n"));
        store.publish_tool_output(live(tail.text()));
    }
    tokio::time::sleep(TOOL_OUTPUT_EVERY).await;
    store.flush_tool_output();

    let mut sent = Vec::new();
    while let Ok(ChatStreamItem::ToolOutput(output)) = join.rx.try_recv() {
        sent.push(output.output);
    }
    // One at once, one per interval after it, and the flush: nowhere near one per line.
    let most = started.elapsed().as_millis() / TOOL_OUTPUT_EVERY.as_millis() + 2;
    assert!(sent.len() as u128 <= most, "{} updates", sent.len());
    assert!(sent.iter().all(|output| output.len() <= MAX_TAIL_BYTES));
    assert!(sent.last().is_some_and(|last| last.ends_with("line 19999")));

    // A late subscriber gets the one current tail.
    let late = store.join_chat(chat_id).await;
    assert_eq!(late.outputs.len(), 1);
    assert_eq!(late.outputs[0].output, tail.text());
    assert_eq!(store.latest_chat_event_id(chat_id).await?, events_before);

    // The call's result supersedes it.
    let result = serde_json::json!({ "id": "c1", "output": "done", "isError": false });
    store
        .append_chat_event(chat_id, Some(turn_id), "toolResult", &result)
        .await?;
    assert!(store.join_chat(chat_id).await.outputs.is_empty());
    Ok(())
}
