//! The `chat.*` API through a real `otd` and the typed client (ADR-24).

mod common;

use std::time::Duration;

use common::{Daemon, Timing, is_code};
use ot_client::domain::{
    ChatAccess, CheckoutId, CheckoutKind, NewCheckout, NewRepository, TurnEdit, TurnStatus,
};
use ot_client::{ChatStreamEvent, Client, OtApiClient, Subscription, TurnSettings, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn checkout(client: &Client, path: &std::path::Path) -> anyhow::Result<CheckoutId> {
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    Ok(client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id)
}

/// Start `otd` with `OT_CLAUDE_BIN` pointing at a stand-in that blocks without a word. The daemon's
/// chat workers claim every turn these tests send, so a claimed turn sits `RUNNING` until it is
/// cancelled, and no test ever spends real usage on the real CLI.
async fn start(dir: &std::path::Path) -> anyhow::Result<Daemon> {
    use std::os::unix::fs::PermissionsExt as _;
    let fake = dir.join("fake-claude");
    std::fs::write(&fake, "#!/bin/sh\nexec sleep 30\n")?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Daemon::start_with_env(dir, FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await
}

/// Wait until the chat's turns have these statuses, oldest first: the runner settles them on its
/// own time.
async fn wait_for_statuses(
    client: &Client,
    chat: ot_client::domain::ChatId,
    expect: &[TurnStatus],
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        let statuses: Vec<_> = turns.iter().map(|t| t.turn.status).collect();
        if statuses == expect {
            return Ok(());
        }
        if tokio::time::Instant::now() > deadline {
            anyhow::bail!("turns are {statuses:?}, expected {expect:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn on(target: CheckoutId) -> Option<TurnSettings> {
    Some(TurnSettings {
        targets: Some(vec![target]),
        ..TurnSettings::default()
    })
}

async fn next_event(sub: &mut Subscription<ChatStreamEvent>) -> anyhow::Result<ChatStreamEvent> {
    Ok(tokio::time::timeout(Duration::from_secs(10), sub.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

#[tokio::test]
async fn capabilities_come_from_the_driver() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let caps = client.chat_capabilities().await?;
    let claude = caps
        .iter()
        .find(|c| c.id == "claude")
        .ok_or_else(|| anyhow::anyhow!("no claude driver"))?;
    assert!(claude.models.iter().any(|m| m.is_default));
    assert!(claude.efforts.contains(&claude.default_effort));
    assert!(claude.target_required && claude.max_targets >= 1);
    Ok(())
}

#[tokio::test]
async fn send_validates_against_the_driver_and_the_registry() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let caps = client.chat_capabilities().await?;
    let max = caps[0].max_targets as usize;

    let send = |model: Option<&str>, effort: Option<&str>, targets: Vec<CheckoutId>| {
        client.chat_send(
            None,
            "hi".to_owned(),
            None,
            Some(TurnSettings {
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                access: None,
                targets: Some(targets),
            }),
        )
    };
    // No target when one is required, an unknown checkout, too many, an unlisted model or effort.
    assert!(is_code(&send(None, None, vec![]).await, codes::INVALID));
    assert!(is_code(
        &send(None, None, vec![CheckoutId::new_v7()]).await,
        codes::INVALID
    ));
    let many = vec![target; max + 1];
    assert!(is_code(&send(None, None, many).await, codes::INVALID));
    assert!(is_code(
        &send(Some("gpt-9"), None, vec![target]).await,
        codes::INVALID
    ));
    assert!(is_code(
        &send(None, Some("turbo"), vec![target]).await,
        codes::INVALID
    ));
    let blank = client
        .chat_send(None, "  ".to_owned(), None, on(target))
        .await;
    assert!(is_code(&blank, codes::INVALID));

    // None of those left a chat behind.
    assert!(client.chat_list(None, None).await?.items.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_first_send_creates_and_titles_the_chat_and_later_sends_queue() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;

    let long = format!("explain {}", "the build pipeline ".repeat(10));
    let first = client.chat_send(None, long, None, on(target)).await?;
    assert!(!first.queued && first.turn.job_id.is_some());
    assert_eq!(first.turn.seq, 1);
    assert!(first.chat.title.chars().count() <= 80 && first.chat.title.starts_with("explain the"));
    assert!(!first.chat.title.ends_with(' '));
    assert_eq!(first.chat.targets, [target]);
    assert_eq!(first.turn.access, ChatAccess::Supervised);

    // A turn is in flight, so the follow-up waits; the chat's settings carry over.
    let second = client
        .chat_send(
            Some(first.chat.id),
            "and then?".to_owned(),
            None,
            Some(TurnSettings {
                access: Some(ChatAccess::AutoAcceptEdits),
                ..TurnSettings::default()
            }),
        )
        .await?;
    assert!(second.queued && second.turn.job_id.is_none());
    assert_eq!(second.turn.seq, 2);
    assert_eq!(second.turn.targets, [target]);
    assert_eq!(
        second.chat.title, first.chat.title,
        "the title is the first prompt's"
    );
    let listed = client.chat_list(None, None).await?;
    assert_eq!(listed.items.len(), 1);
    assert!(listed.items[0].running);

    // Edit and remove a queued turn; a started or job-holding turn cannot be.
    let edited = client
        .chat_queue_edit(
            second.turn.id,
            TurnEdit {
                prompt: Some("and after that?".to_owned()),
                ..TurnEdit::default()
            },
        )
        .await?;
    assert_eq!(edited.prompt, "and after that?");
    let bad = client
        .chat_queue_edit(
            second.turn.id,
            TurnEdit {
                model: Some(Some("gpt-9".to_owned())),
                ..TurnEdit::default()
            },
        )
        .await;
    assert!(is_code(&bad, codes::INVALID));
    let running = client.chat_queue_remove(first.turn.id).await;
    assert!(is_code(&running, codes::INVALID));
    client.chat_queue_remove(second.turn.id).await?;

    // The history is in `chat.turns`, with the events that describe it.
    let page = client.chat_turns(first.chat.id, None, None).await?;
    assert_eq!(page.turns.len(), 1);
    assert_eq!(page.earlier, None);
    let kinds: Vec<_> = page.turns[0]
        .events
        .iter()
        .map(|e| e.kind.as_str())
        .collect();
    // The API wrote turnAdded; the runner adds turnUpdated once it has started the turn.
    assert_eq!(kinds.first(), Some(&"turnAdded"));
    assert!(kinds[1..].iter().all(|k| *k == "turnUpdated"), "{kinds:?}");
    Ok(())
}

#[tokio::test]
async fn cancel_and_send_now() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let first = client
        .chat_send(None, "one".to_owned(), None, on(target))
        .await?;
    let id = first.chat.id;

    // The runner claims the turn and the stand-in CLI never answers, so it runs until cancelled.
    wait_for_statuses(&client, id, &[TurnStatus::Running]).await?;
    let cancelled = client.chat_cancel(id).await?;
    assert_eq!(cancelled.map(|t| t.id), Some(first.turn.id));
    wait_for_statuses(&client, id, &[TurnStatus::Cancelled]).await?;
    assert_eq!(client.chat_cancel(id).await?, None);
    assert!(!client.chat_get(id).await?.is_some_and(|c| c.running));

    // Idle again: the next send runs now; a follow-up queues; send-now takes the job and
    // cancels the one in flight, then runs.
    let two = client
        .chat_send(Some(id), "two".to_owned(), None, None)
        .await?;
    assert!(!two.queued);
    let three = client
        .chat_send(Some(id), "three".to_owned(), None, None)
        .await?;
    assert!(three.queued);
    let now = client.chat_queue_send_now(three.turn.id).await?;
    assert!(now.job_id.is_some());
    wait_for_statuses(
        &client,
        id,
        &[
            TurnStatus::Cancelled,
            TurnStatus::Cancelled,
            TurnStatus::Running,
        ],
    )
    .await?;
    // A turn that has its job can no longer be edited or removed.
    assert!(is_code(
        &client.chat_queue_remove(three.turn.id).await,
        codes::INVALID
    ));
    Ok(())
}

#[tokio::test]
async fn rename_pin_delete_restore_and_the_sidebar_stream() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let mut list = client.chat_subscribe_list().await?;

    let a = client
        .chat_create(
            Some("alpha".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![target]),
        )
        .await?;
    let b = client
        .chat_create(None, None, None, None, None, Some(vec![target]))
        .await?;
    assert!(a.title_set_by_user && !b.title_set_by_user && b.title == "New chat");
    assert!(is_code(
        &client
            .chat_create(None, Some("codex".to_owned()), None, None, None, None)
            .await,
        codes::INVALID
    ));
    assert_eq!(next_list(&mut list).await?, (a.id, false));
    assert_eq!(next_list(&mut list).await?, (b.id, false));

    client.chat_pin(a.id, true).await?;
    client.chat_rename(a.id, "Alpha".to_owned()).await?;
    client.chat_delete(b.id).await?;
    assert!(is_code(
        &client.chat_rename(a.id, " ".to_owned()).await,
        codes::INVALID
    ));
    for expect in [a.id, a.id, b.id] {
        assert_eq!(next_list(&mut list).await?.0, expect);
    }
    let page = client.chat_list(None, None).await?;
    assert_eq!(
        page.items
            .iter()
            .map(|i| (i.chat.id, i.chat.pinned))
            .collect::<Vec<_>>(),
        [(a.id, true)]
    );
    // A deleted chat still opens by id, and comes back where it was.
    assert!(
        client
            .chat_get(b.id)
            .await?
            .is_some_and(|i| i.chat.deleted_at.is_some())
    );
    client.chat_restore(b.id).await?;
    let ids: Vec<_> = client
        .chat_list(None, None)
        .await?
        .items
        .iter()
        .map(|i| i.chat.id)
        .collect();
    assert_eq!(ids, [a.id, b.id]);

    // Keyset paging.
    let first = client.chat_list(None, Some(1)).await?;
    assert_eq!(first.items.len(), 1);
    let second = client.chat_list(first.next, Some(1)).await?;
    assert_eq!(second.items[0].chat.id, b.id);
    assert!(second.next.is_none());
    Ok(())
}

async fn next_list(
    sub: &mut Subscription<ot_client::domain::ChatListItem>,
) -> anyhow::Result<(ot_client::domain::ChatId, bool)> {
    let item = tokio::time::timeout(Duration::from_secs(10), sub.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    Ok((item.chat.id, item.running))
}

#[tokio::test]
async fn a_chat_subscription_replays_over_both_transports() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let writer = otd.unix().await?;
    let target = checkout(&writer, dir.path()).await?;
    let first = writer
        .chat_send(None, "hello".to_owned(), None, on(target))
        .await?;
    let id = first.chat.id;
    let missing = writer
        .chat_subscribe(ot_client::domain::ChatId::new_v7(), None)
        .await;
    let missing = missing.map(|_| ());
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");

    // A phone replays the history from the start, then sees a later event live, once.
    let phone = otd.tcp().await?;
    let mut events = phone.chat_subscribe(id, Some(0)).await?;
    let ChatStreamEvent::Event { event } = next_event(&mut events).await? else {
        anyhow::bail!("expected the replayed turnAdded");
    };
    assert_eq!(event.kind, "turnAdded");

    writer
        .chat_send(Some(id), "again".to_owned(), None, None)
        .await?;
    // The runner's turnUpdated for the first turn may come first; the second turn's turnAdded
    // arrives live, after the replay, exactly once.
    let live = loop {
        if let ChatStreamEvent::Event { event: live } = next_event(&mut events).await?
            && live.kind == "turnAdded"
        {
            break live;
        }
    };
    assert!(live.id > event.id);
    Ok(())
}

/// Wait until the chat's newest turn has settled, and return its status and stored events.
async fn settled_last_turn(
    client: &Client,
    chat: ot_client::domain::ChatId,
) -> anyhow::Result<ot_client::ChatTurnEvents> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        let mut turns = client.chat_turns(chat, None, None).await?.turns;
        if let Some(last) = turns.pop()
            && last.turn.status.is_settled()
        {
            return Ok(last);
        }
        if tokio::time::Instant::now() > deadline {
            anyhow::bail!("the turn did not settle in time");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The text of a turn's stored `text` events.
fn text_of(turn: &ot_client::ChatTurnEvents) -> String {
    turn.events
        .iter()
        .filter(|e| e.kind == "text")
        .filter_map(|e| e.payload.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The real-agent chat check: the installed `claude` (`sonnet`, low effort) answers a turn, the
/// next turn resumes its session, and after `otd` restarts a third turn still remembers. Costs real
/// usage, so never part of the gate:
/// `cargo nextest run -p otd --test chat --run-ignored only --no-capture`.
#[tokio::test]
#[ignore = "runs the real claude CLI (costs usage); run it by hand"]
async fn a_real_claude_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let settings = |target| {
        Some(TurnSettings {
            model: Some("sonnet".to_owned()),
            effort: Some("low".to_owned()),
            access: None,
            targets: Some(vec![target]),
        })
    };

    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, &work).await?;
    let mut live = None;
    let first = client
        .chat_send(
            None,
            "Remember the word ZEPHYR. Reply with only the word OK.".to_owned(),
            None,
            settings(target),
        )
        .await?;
    let id = first.chat.id;
    // Deltas stream while the turn runs.
    let mut sub = client.chat_subscribe(id, Some(0)).await?;
    let one = settled_last_turn(&client, id).await?;
    assert_eq!(
        one.turn.status,
        TurnStatus::Completed,
        "{:?}",
        one.turn.outcome
    );
    assert!(
        text_of(&one).to_uppercase().contains("OK"),
        "{}",
        text_of(&one)
    );
    while let Ok(Some(item)) = tokio::time::timeout(Duration::from_millis(200), sub.next()).await {
        if matches!(item?, ChatStreamEvent::Delta { .. }) {
            live = Some(true);
        }
    }
    assert_eq!(live, Some(true), "no text delta was streamed");
    let session = client
        .chat_get(id)
        .await?
        .and_then(|c| c.chat.resume_session_id)
        .ok_or_else(|| anyhow::anyhow!("no resume session id stored"))?;

    let _ = client
        .chat_send(
            Some(id),
            "Which word did I ask you to remember? Reply with only that word.".to_owned(),
            None,
            None,
        )
        .await?;
    let two = settled_last_turn(&client, id).await?;
    assert_eq!(
        two.turn.status,
        TurnStatus::Completed,
        "{:?}",
        two.turn.outcome
    );
    assert!(
        text_of(&two).to_uppercase().contains("ZEPHYR"),
        "{}",
        text_of(&two)
    );

    // Restart the daemon on the same data: the chat resumes from the stored session.
    drop(client);
    otd.kill9().await?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let _ = client
        .chat_send(
            Some(id),
            "Say the remembered word once more, only the word.".to_owned(),
            None,
            None,
        )
        .await?;
    let three = settled_last_turn(&client, id).await?;
    assert_eq!(
        three.turn.status,
        TurnStatus::Completed,
        "{:?}",
        three.turn.outcome
    );
    assert!(
        text_of(&three).to_uppercase().contains("ZEPHYR"),
        "{}",
        text_of(&three)
    );
    let after = client
        .chat_get(id)
        .await?
        .and_then(|c| c.chat.resume_session_id);
    assert_eq!(
        after.as_deref(),
        Some(session.as_str()),
        "the session changed"
    );
    Ok(())
}
