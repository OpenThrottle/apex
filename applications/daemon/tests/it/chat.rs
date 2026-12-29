//! The `chat.*` API through a real `otd` and the typed client (ADR-24).

use crate::common;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    ChatAccess, ChatSubject, CheckoutId, CheckoutKind, NewCheckout, NewPlan, NewRepository, PlanId,
    SettingKey, SettingsScope, TurnEdit, TurnStatus,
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
    std::fs::write(
        &fake,
        format!("#!/bin/sh\n{}exec sleep 30\n", common::FAKE_CLI_PROBE),
    )?;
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
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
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
    Ok(tokio::time::timeout(common::PATIENCE, sub.next())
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
async fn a_new_chat_takes_the_default_access_and_existing_ones_keep_theirs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let repository = client
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| c.id == target)
        .ok_or_else(|| anyhow::anyhow!("no checkout"))?
        .repository_id;
    let key = SettingKey::ChatDefaultAccess;
    client
        .settings_set(SettingsScope::Global, key, serde_json::json!("fullAccess"))
        .await?;
    client
        .settings_set(
            SettingsScope::Repository(repository),
            key,
            serde_json::json!("autoAcceptEdits"),
        )
        .await?;

    let first = client
        .chat_send(None, "one".to_owned(), None, on(target), None)
        .await?;
    assert_eq!(first.chat.access, ChatAccess::AutoAcceptEdits);
    // The user's pick wins.
    let picked = client
        .chat_send(
            None,
            "two".to_owned(),
            None,
            Some(TurnSettings {
                access: Some(ChatAccess::Supervised),
                targets: Some(vec![target]),
                ..TurnSettings::default()
            }),
            None,
        )
        .await?;
    assert_eq!(picked.chat.access, ChatAccess::Supervised);

    client
        .settings_clear(SettingsScope::Repository(repository), key)
        .await?;
    let second = client
        .chat_send(Some(first.chat.id), "again".to_owned(), None, None, None)
        .await?;
    assert_eq!(second.chat.access, ChatAccess::AutoAcceptEdits);
    let third = client
        .chat_create(None, None, None, None, None, Some(vec![target]), None)
        .await?;
    assert_eq!(third.access, ChatAccess::FullAccess);
    Ok(())
}

#[tokio::test]
async fn agents_list_reports_every_registered_driver_without_failing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let agents = client.agents_list().await?;
    let claude = agents
        .iter()
        .find(|agent| agent.id == "claude")
        .ok_or_else(|| anyhow::anyhow!("no claude agent"))?;
    // Installed or not, the answer is consistent: an uninstalled CLI has no path and no login.
    assert_eq!(claude.installed, claude.path.is_some());
    assert!(
        claude.installed || claude.login == ot_client::domain::LoginStatus::Unknown,
        "{claude:?}"
    );
    Ok(())
}

#[tokio::test]
async fn refresh_looks_again_where_the_list_keeps_what_it_found() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    // Not there yet when the daemon starts.
    let codex = dir.path().join("late-codex");
    let otd =
        Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CODEX_BIN", codex.as_path())]).await?;
    let client = otd.unix().await?;
    let installed = |agents: &[ot_client::domain::AgentStatus]| {
        agents
            .iter()
            .find(|agent| agent.id == "codex")
            .is_some_and(|agent| agent.installed)
    };
    assert!(!installed(&client.agents_list().await?));

    // Installed after start: found on the next ask.
    std::fs::write(
        &codex,
        format!("#!/bin/sh\n{}exit 0\n", common::FAKE_CLI_PROBE),
    )?;
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755))?;
    assert!(installed(&client.agents_list().await?));

    // Removed: the list keeps the CLI it found and its cached status; Refresh looks again.
    std::fs::remove_file(&codex)?;
    assert!(installed(&client.agents_list().await?), "cached");
    assert!(!installed(&client.agents_refresh().await?), "refreshed");
    Ok(())
}

#[tokio::test]
async fn a_folder_added_to_extra_path_shows_its_agents_at_once() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let bin = dir.path().join("own-bin");
    std::fs::create_dir_all(&bin)?;
    // A CLI no PATH names: `opencode` under a folder of the user's own.
    let name = "opencode";
    let installed = |agents: &[ot_client::domain::AgentStatus]| {
        agents
            .iter()
            .find(|agent| agent.id == name)
            .and_then(|agent| agent.path.clone())
    };
    let before = installed(&client.agents_list().await?);
    std::fs::write(
        bin.join(name),
        format!("#!/bin/sh\n{}exit 0\n", common::FAKE_CLI_PROBE),
    )?;
    std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755))?;
    client
        .path_set(ot_client::PathUpdate {
            add: vec![bin.display().to_string()],
            remove: Vec::new(),
        })
        .await?;
    let after = installed(&client.agents_list().await?);
    // The added folder leads the PATH, so it wins even over an opencode installed elsewhere.
    assert_eq!(
        after.as_deref(),
        Some(bin.join(name).display().to_string().as_str()),
        "before: {before:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_subject_is_kept_on_the_turn_and_a_missing_plan_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let plan = client
        .plan_create(NewPlan {
            title: "A plan".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let about = |plan_id| {
        Some(TurnSettings {
            targets: Some(vec![target]),
            subject: Some(ChatSubject {
                plan_id,
                task_id: None,
            }),
            ..TurnSettings::default()
        })
    };
    let missing = client
        .chat_send(None, "hi".to_owned(), None, about(PlanId::new_v7()), None)
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND));
    assert!(
        client
            .chat_list(None, None, None, None, None, None, None, None)
            .await?
            .items
            .is_empty()
    );

    let sent = client
        .chat_send(None, "hi".to_owned(), None, about(plan.id), None)
        .await?;
    assert_eq!(sent.turn.subject.map(|s| s.plan_id), Some(plan.id));
    Ok(())
}

#[tokio::test]
async fn a_send_with_no_chat_and_a_plan_creates_the_plans_chat() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let plan = client
        .plan_create(NewPlan {
            title: "A plan".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let for_plan = |plan_id| {
        Some(TurnSettings {
            targets: Some(vec![target]),
            plan_id: Some(plan_id),
            ..TurnSettings::default()
        })
    };

    // An unknown plan is NOT_FOUND and nothing is created.
    let missing = client
        .chat_send(
            None,
            "hi".to_owned(),
            None,
            for_plan(PlanId::new_v7()),
            None,
        )
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND));
    assert!(
        client
            .chat_list(None, None, None, None, None, None, None, None)
            .await?
            .items
            .is_empty()
    );

    let sent = client
        .chat_send(None, "hi".to_owned(), None, for_plan(plan.id), None)
        .await?;
    assert_eq!(sent.chat.plan_id, Some(plan.id));
    assert_eq!(
        sent.turn.subject, None,
        "the plan is not the turn's subject"
    );
    let found = client.chat_for_plan(plan.id).await?;
    assert_eq!(found.map(|item| item.chat.id), Some(sent.chat.id));

    // Sending to an existing chat ignores the plan.
    let other = client
        .plan_create(NewPlan {
            title: "Another".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let again = client
        .chat_send(
            Some(sent.chat.id),
            "more".to_owned(),
            None,
            for_plan(other.id),
            None,
        )
        .await?;
    assert_eq!(again.chat.plan_id, Some(plan.id));
    assert!(client.chat_for_plan(other.id).await?.is_none());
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
                command_run_id: None,
                subject: None,
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                access: None,
                targets: Some(targets),
                worktree: None,
                plan_id: None,
                browser: None,
                browser_profile_id: None,
                devices: None,
                goal: None,
            }),
            None,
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
        .chat_send(None, "  ".to_owned(), None, on(target), None)
        .await;
    assert!(is_code(&blank, codes::INVALID));

    // None of those left a chat behind.
    assert!(
        client
            .chat_list(None, None, None, None, None, None, None, None)
            .await?
            .items
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn the_first_send_creates_and_titles_the_chat_and_later_sends_queue() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;

    let long = format!("explain {}", "the build pipeline ".repeat(10));
    let first = client.chat_send(None, long, None, on(target), None).await?;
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
            None,
        )
        .await?;
    assert!(second.queued && second.turn.job_id.is_none());
    assert_eq!(second.turn.seq, 2);
    assert_eq!(second.turn.targets, [target]);
    assert_eq!(
        second.chat.title, first.chat.title,
        "the title is the first prompt's"
    );
    let listed = client
        .chat_list(None, None, None, None, None, None, None, None)
        .await?;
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
        .chat_send(None, "one".to_owned(), None, on(target), None)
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
        .chat_send(Some(id), "two".to_owned(), None, None, None)
        .await?;
    assert!(!two.queued);
    let three = client
        .chat_send(Some(id), "three".to_owned(), None, None, None)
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
    let mut list = client.chat_subscribe_list(None).await?;

    let a = client
        .chat_create(
            Some("alpha".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![target]),
            None,
        )
        .await?;
    let b = client
        .chat_create(None, None, None, None, None, Some(vec![target]), None)
        .await?;
    assert!(a.title_set_by_user && !b.title_set_by_user && b.title == "New thread");
    assert!(is_code(
        &client
            .chat_create(None, Some("codex".to_owned()), None, None, None, None, None)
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
    let page = client
        .chat_list(None, None, None, None, None, None, None, None)
        .await?;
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
        .chat_list(None, None, None, None, None, None, None, None)
        .await?
        .items
        .iter()
        .map(|i| i.chat.id)
        .collect();
    assert_eq!(ids, [a.id, b.id]);

    // Keyset paging.
    let first = client
        .chat_list(None, Some(1), None, None, None, None, None, None)
        .await?;
    assert_eq!(first.items.len(), 1);
    let second = client
        .chat_list(first.next, Some(1), None, None, None, None, None, None)
        .await?;
    assert_eq!(second.items[0].chat.id, b.id);
    assert!(second.next.is_none());
    Ok(())
}

async fn next_list(
    sub: &mut Subscription<ot_client::domain::ChatListItem>,
) -> anyhow::Result<(ot_client::domain::ChatId, bool)> {
    let item = tokio::time::timeout(common::PATIENCE, sub.next())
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
        .chat_send(None, "hello".to_owned(), None, on(target), None)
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
        .chat_send(Some(id), "again".to_owned(), None, None, None)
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
/// `cargo nextest run -p otd --run-ignored only --no-capture -E 'test(/^chat::/)'`.
#[tokio::test]
#[ignore = "runs the real claude CLI (costs usage); run it by hand"]
async fn a_real_claude_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    real_chat_resumes("claude", "sonnet", Some("low")).await
}

/// The same check on the installed `cursor-agent` (`auto`; Cursor has no effort setting).
#[tokio::test]
#[ignore = "runs the real cursor-agent CLI (costs usage); run it by hand"]
async fn a_real_cursor_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    real_chat_resumes("cursor", "auto", None).await
}

/// The same check on the installed `opencode`, on OpenCode Zen's free model.
#[tokio::test]
#[ignore = "runs the real opencode CLI; run it by hand"]
async fn a_real_opencode_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    real_chat_resumes("opencode", "opencode/big-pickle", None).await
}

/// The same check on the installed `copilot`, on the free plan's `auto` model.
#[tokio::test]
#[ignore = "runs the real copilot CLI (costs usage); run it by hand"]
async fn a_real_copilot_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    real_chat_resumes("copilot", "auto", None).await
}

/// The same check on the installed `grok`.
#[tokio::test]
#[ignore = "runs the real grok CLI (costs usage); run it by hand"]
async fn a_real_grok_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    real_chat_resumes("grok", "grok-4.7", Some("low")).await
}

/// The same check on the installed `pi`, on `$OT_PI_TEST_MODEL` (Pi's own default when unset).
#[tokio::test]
#[ignore = "runs the real pi CLI (may cost usage); run it by hand"]
async fn a_real_pi_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    let model = std::env::var("OT_PI_TEST_MODEL").unwrap_or_else(|_| "default".to_owned());
    real_chat_resumes("pi", &model, None).await
}

/// The same check on the installed `goose`, on `$OT_GOOSE_TEST_MODEL` (Goose's own default when
/// unset).
#[tokio::test]
#[ignore = "runs the real goose CLI (may cost usage); run it by hand"]
async fn a_real_goose_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    let model = std::env::var("OT_GOOSE_TEST_MODEL").unwrap_or_else(|_| "default".to_owned());
    real_chat_resumes("goose", &model, None).await
}

/// The same check on the installed `cline`, on `$OT_CLINE_TEST_MODEL` (Cline's own default when
/// unset).
#[tokio::test]
#[ignore = "runs the real cline CLI (may cost usage); run it by hand"]
async fn a_real_cline_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    let model = std::env::var("OT_CLINE_TEST_MODEL").unwrap_or_else(|_| "default".to_owned());
    real_chat_resumes("cline", &model, None).await
}

/// The same check on the installed `hermes`, on `$OT_HERMES_TEST_MODEL` (Hermes' own default when
/// unset).
#[tokio::test]
#[ignore = "runs the real hermes CLI (may cost usage); run it by hand"]
async fn a_real_hermes_chat_resumes_across_turns_and_a_restart() -> anyhow::Result<()> {
    let model = std::env::var("OT_HERMES_TEST_MODEL").unwrap_or_else(|_| "default".to_owned());
    real_chat_resumes("hermes", &model, None).await
}

async fn real_chat_resumes(driver: &str, model: &str, effort: Option<&str>) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let settings = |target| {
        Some(TurnSettings {
            command_run_id: None,
            subject: None,
            model: Some(model.to_owned()),
            effort: effort.map(str::to_owned),
            // Goose, Cline and Hermes offer nothing less.
            access: matches!(driver, "goose" | "cline" | "hermes")
                .then_some(ChatAccess::FullAccess),
            targets: Some(vec![target]),
            worktree: None,
            plan_id: None,
            browser: None,
            browser_profile_id: None,
            devices: None,
            goal: None,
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
            Some(driver.to_owned()),
            settings(target),
            None,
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

/// The next sidebar item for `id` that satisfies `matches`, skipping everything else.
async fn list_item_where(
    sub: &mut Subscription<ot_client::domain::ChatListItem>,
    id: ot_client::domain::ChatId,
    matches: impl Fn(&ot_client::domain::ChatListItem) -> bool,
) -> anyhow::Result<ot_client::domain::ChatListItem> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let item = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
        if item.chat.id == id && matches(&item) {
            return Ok(item);
        }
    }
}

async fn list_ids(
    client: &Client,
    archived: bool,
) -> anyhow::Result<Vec<ot_client::domain::ChatId>> {
    let view = if archived {
        ot_client::domain::ChatListView::Archived
    } else {
        ot_client::domain::ChatListView::Active
    };
    Ok(client
        .chat_list(None, None, Some(view), None, None, None, None, None)
        .await?
        .items
        .iter()
        .map(|i| i.chat.id)
        .collect())
}

async fn new_chat(
    client: &Client,
    title: &str,
    target: CheckoutId,
) -> anyhow::Result<ot_client::domain::Chat> {
    Ok(client
        .chat_create(
            Some(title.to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![target]),
            None,
        )
        .await?)
}

#[tokio::test]
async fn archived_chats_have_their_own_list_and_leave_the_default_one() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let mut list = client.chat_subscribe_list(None).await?;
    let mut archived_view = client
        .chat_subscribe_list(Some(ot_client::domain::ChatListView::Archived))
        .await?;

    let a = new_chat(&client, "a", target).await?;
    let b = new_chat(&client, "b", target).await?;
    let c = new_chat(&client, "c", target).await?;

    let archived_a = client.chat_archive(a.id, None).await?;
    client.chat_archive(b.id, None).await?;
    assert!(archived_a.archived_at.is_some());
    assert_eq!(
        archived_a.updated_at, a.updated_at,
        "archiving keeps its place in time"
    );
    // The default list drops them; the archived one is by recency, newest first.
    assert_eq!(list_ids(&client, false).await?, [c.id]);
    assert_eq!(list_ids(&client, true).await?, [b.id, a.id]);
    // Both views hear that a chat entered the archive, and the item says so.
    for sub in [&mut list, &mut archived_view] {
        let item = list_item_where(sub, a.id, |i| i.chat.archived_at.is_some()).await?;
        assert!(item.chat.deleted_at.is_none());
    }

    // Pin is ignored in the archive.
    client.chat_pin(a.id, true).await?;
    assert_eq!(list_ids(&client, true).await?, [b.id, a.id]);
    assert_eq!(list_ids(&client, false).await?, [c.id]);

    // Keyset paging over the archive.
    let first = client
        .chat_list(
            None,
            Some(1),
            Some(ot_client::domain::ChatListView::Archived),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].chat.id, b.id);
    let second = client
        .chat_list(
            first.next,
            Some(1),
            Some(ot_client::domain::ChatListView::Archived),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(second.items[0].chat.id, a.id);
    assert!(second.next.is_none());

    // Soft delete and restore work on an archived chat, which stays archived.
    client.chat_delete(b.id).await?;
    assert_eq!(list_ids(&client, true).await?, [a.id]);
    client.chat_restore(b.id).await?;
    assert_eq!(list_ids(&client, true).await?, [b.id, a.id]);
    assert_eq!(list_ids(&client, false).await?, [c.id]);

    // Unarchive: back in the default list (pinned first), gone from the archive.
    let back = client.chat_unarchive(a.id).await?;
    assert!(back.archived_at.is_none());
    assert_eq!(back.updated_at, a.updated_at);
    assert_eq!(list_ids(&client, false).await?, [a.id, c.id]);
    assert_eq!(list_ids(&client, true).await?, [b.id]);
    for sub in [&mut list, &mut archived_view] {
        list_item_where(sub, a.id, |i| i.chat.archived_at.is_none() && i.chat.pinned).await?;
    }
    assert!(is_code(
        &client
            .chat_archive(ot_client::domain::ChatId::new_v7(), None)
            .await,
        codes::NOT_FOUND
    ));
    Ok(())
}

#[tokio::test]
async fn a_running_chat_can_be_archived_and_unarchived() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let mut list = client.chat_subscribe_list(None).await?;

    let sent = client
        .chat_send(None, "first".to_owned(), None, on(target), None)
        .await?;
    let id = sent.chat.id;
    wait_for_statuses(&client, id, &[TurnStatus::Running]).await?;
    let running = client
        .chat_get(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert!(running.running);

    let archived = client.chat_archive(id, None).await?;
    assert!(archived.archived_at.is_some());
    assert_eq!(archived.updated_at, running.chat.updated_at);
    let item = list_item_where(&mut list, id, |i| i.chat.archived_at.is_some()).await?;
    assert!(item.running, "the archived item still says it is running");
    assert_eq!(list_ids(&client, true).await?, [id]);

    // A send to an archived chat is refused; unarchiving brings it back.
    assert!(is_code(
        &client
            .chat_send(Some(id), "more".to_owned(), None, None, None)
            .await,
        codes::CHAT_ARCHIVED
    ));
    let back = client.chat_unarchive(id).await?;
    assert!(back.archived_at.is_none());
    list_item_where(&mut list, id, |i| i.chat.archived_at.is_none()).await?;
    assert!(list_ids(&client, true).await?.is_empty());
    assert_eq!(list_ids(&client, false).await?, [id]);
    Ok(())
}

#[tokio::test]
async fn unread_is_set_when_a_turn_settles_and_cleared_by_send_and_mark_read() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let mut list = client.chat_subscribe_list(None).await?;

    let sent = client
        .chat_send(None, "go".to_owned(), None, on(target), None)
        .await?;
    let id = sent.chat.id;
    assert!(!sent.chat.unread);
    wait_for_statuses(&client, id, &[TurnStatus::Running]).await?;
    assert!(
        !client
            .chat_get(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?
            .chat
            .unread,
        "a running turn is not unread"
    );

    // Any way a turn ends sets it, cancelled included.
    client.chat_cancel(id).await?;
    wait_for_statuses(&client, id, &[TurnStatus::Cancelled]).await?;
    let settled = list_item_where(&mut list, id, |i| i.chat.unread).await?;
    assert!(!settled.running);
    let settled = client
        .chat_get(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?
        .chat;
    assert!(settled.unread);

    // markRead and markUnread set the flag by hand and leave `updatedAt` alone.
    let read = client.chat_mark_read(id).await?;
    assert!(!read.unread);
    assert_eq!(read.updated_at, settled.updated_at);
    list_item_where(&mut list, id, |i| !i.chat.unread).await?;
    let unread = client.chat_mark_unread(id).await?;
    assert!(unread.unread);
    assert_eq!(unread.updated_at, settled.updated_at);
    list_item_where(&mut list, id, |i| i.chat.unread).await?;

    // Sending is looking: it clears the flag.
    let again = client
        .chat_send(Some(id), "again".to_owned(), None, on(target), None)
        .await?;
    assert!(!again.chat.unread);
    list_item_where(&mut list, id, |i| !i.chat.unread).await?;
    assert!(is_code(
        &client
            .chat_mark_read(ot_client::domain::ChatId::new_v7())
            .await,
        codes::NOT_FOUND
    ));
    Ok(())
}

/// The stdout of a recorded session as the CLI would print it.
fn recorded_stdout(name: &str) -> anyhow::Result<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude")
        .join(format!("{name}.ndjson"));
    let mut out = String::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let frame: serde_json::Value = serde_json::from_str(line)?;
        if frame["channel"] == "stdout"
            && let Some(data) = frame["data"].as_str()
        {
            out.push_str(data.trim_end());
            out.push('\n');
        }
    }
    Ok(out)
}

/// Start `otd` with a stand-in `claude` that logs its arguments to `argv.log` and replays a
/// recorded session: `simple-turn` for a new or resumed turn, `fork.turn-2` for a forked one.
async fn start_scripted(dir: &std::path::Path) -> anyhow::Result<Daemon> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(dir.join("plain.out"), recorded_stdout("simple-turn")?)?;
    std::fs::write(dir.join("forked.out"), recorded_stdout("fork.turn-2")?)?;
    let fake = dir.join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n  *--fork-session*) cat '{forked}' ;;\n  *) cat '{plain}' ;;\nesac\n",
            log = dir.join("argv.log").display(),
            forked = dir.join("forked.out").display(),
            plain = dir.join("plain.out").display(),
        ),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Daemon::start_with_env(dir, FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await
}

fn argv_log(dir: &std::path::Path) -> anyhow::Result<Vec<String>> {
    Ok(std::fs::read_to_string(dir.join("argv.log"))?
        .lines()
        .map(str::to_owned)
        .collect())
}

const PLAIN_SESSION: &str = "00000000-0000-4000-8000-000000000001";
const FORKED_SESSION: &str = "00000000-0000-4000-8000-00000000000f";

async fn wait_for_resume(
    client: &Client,
    chat: ot_client::domain::ChatId,
    session: &str,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let item = client.chat_get(chat).await?;
        if item.is_some_and(|i| i.chat.resume_session_id.as_deref() == Some(session)) {
            return Ok(());
        }
        if tokio::time::Instant::now() > deadline {
            anyhow::bail!("the chat never resumed {session}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn a_fork_copies_the_thread_and_its_first_turn_forks_the_session() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start_scripted(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;
    let mut list = client.chat_subscribe_list(None).await?;

    // Nothing to fork before a session exists.
    let fresh = new_chat(&client, "fresh", target).await?;
    assert!(is_code(&client.chat_fork(fresh.id).await, codes::INVALID));
    assert!(is_code(
        &client.chat_fork(ot_client::domain::ChatId::new_v7()).await,
        codes::NOT_FOUND
    ));

    let sent = client
        .chat_send(
            None,
            "Remember the word heron".to_owned(),
            None,
            on(target),
            None,
        )
        .await?;
    let source = sent.chat.id;
    wait_for_statuses(&client, source, &[TurnStatus::Completed]).await?;
    wait_for_resume(&client, source, PLAIN_SESSION).await?;
    // A settled turn leaves the chat unread, whatever its outcome.
    assert!(
        client
            .chat_get(source)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?
            .chat
            .unread
    );
    let source_chat = client
        .chat_get(source)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?
        .chat;
    let source_page = client.chat_turns(source, None, None).await?;

    let fork = client.chat_fork(source).await?;
    assert_ne!(fork.id, source);
    assert_eq!(fork.title, "Fork of Remember the word heron");
    assert!(fork.title_set_by_user);
    assert_eq!(fork.forked_from_chat_id, Some(source));
    assert_eq!(
        (
            &fork.driver,
            &fork.model,
            &fork.effort,
            fork.access,
            &fork.targets
        ),
        (
            &source_chat.driver,
            &source_chat.model,
            &source_chat.effort,
            source_chat.access,
            &source_chat.targets
        )
    );
    assert!(fork.resume_session_id.is_none());
    assert!(fork.archived_at.is_none() && !fork.unread && !fork.pinned);
    // The list stream announces it as a new chat.
    list_item_where(&mut list, fork.id, |i| {
        i.chat.forked_from_chat_id == Some(source)
    })
    .await?;

    // The thread reads the same: same turns and events in the same order, under new ids.
    let copy = client.chat_turns(fork.id, None, None).await?;
    assert_eq!(copy.turns.len(), source_page.turns.len());
    for (new, old) in copy.turns.iter().zip(&source_page.turns) {
        assert_ne!(new.turn.id, old.turn.id);
        assert_eq!(new.turn.chat_id, fork.id);
        assert_eq!(
            (
                &new.turn.prompt,
                new.turn.seq,
                new.turn.status,
                new.turn.cost_usd
            ),
            (
                &old.turn.prompt,
                old.turn.seq,
                old.turn.status,
                old.turn.cost_usd
            )
        );
        assert!(new.turn.job_id.is_none());
        let kinds = |t: &ot_client::ChatTurnEvents| {
            t.events.iter().map(|e| e.kind.clone()).collect::<Vec<_>>()
        };
        assert_eq!(kinds(new), kinds(old));
        assert!(!new.events.is_empty());
        assert!(new.events.windows(2).all(|w| w[0].id < w[1].id));
        for event in &new.events {
            assert_eq!(event.chat_id, fork.id);
            assert_eq!(event.turn_id, Some(new.turn.id));
        }
        // A turn change carries the turn itself: it is rewritten too.
        let updated = new
            .events
            .iter()
            .find(|e| e.kind == "turnUpdated")
            .ok_or_else(|| anyhow::anyhow!("no turnUpdated"))?;
        assert_eq!(
            updated.payload["turn"]["id"],
            serde_json::json!(new.turn.id)
        );
        assert_eq!(
            updated.payload["turn"]["chatId"],
            serde_json::json!(fork.id)
        );
    }
    assert_eq!(text_of(&copy.turns[0]), text_of(&source_page.turns[0]));
    // The source is untouched.
    let after = client
        .chat_get(source)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?
        .chat;
    assert_eq!(after, source_chat);

    // The fork's first turn forks the source's session; the CLI reports its own.
    client
        .chat_send(Some(fork.id), "And now?".to_owned(), None, on(target), None)
        .await?;
    wait_for_statuses(
        &client,
        fork.id,
        &[TurnStatus::Completed, TurnStatus::Completed],
    )
    .await?;
    wait_for_resume(&client, fork.id, FORKED_SESSION).await?;
    let log = argv_log(dir.path())?;
    let forked_run = log
        .last()
        .ok_or_else(|| anyhow::anyhow!("claude never ran"))?;
    assert!(
        forked_run.contains(&format!(
            "--resume {PLAIN_SESSION} --fork-session --session-id "
        )),
        "{forked_run}"
    );
    // The source's own next turn still resumes the source.
    assert_eq!(
        client
            .chat_get(source)
            .await?
            .and_then(|i| i.chat.resume_session_id)
            .as_deref(),
        Some(PLAIN_SESSION)
    );

    // From then on the fork resumes its own session, with no fork flag.
    client
        .chat_send(
            Some(fork.id),
            "Once more".to_owned(),
            None,
            on(target),
            None,
        )
        .await?;
    wait_for_statuses(
        &client,
        fork.id,
        &[
            TurnStatus::Completed,
            TurnStatus::Completed,
            TurnStatus::Completed,
        ],
    )
    .await?;
    let third = argv_log(dir.path())?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("claude never ran"))?;
    assert!(
        third.contains(&format!("--resume {FORKED_SESSION} ")),
        "{third}"
    );
    assert!(!third.contains("--fork-session"), "{third}");
    Ok(())
}

/// `/clear` and a restart over the wire, with the Claude driver: a clear makes the next turn open a
/// new session (`--session-id`, no `--resume`); a restart makes it resume the same one in a new
/// process; and `chat.turns` lists every session with why it ended.
#[tokio::test]
async fn clear_starts_a_new_session_and_restart_resumes_the_same_one() -> anyhow::Result<()> {
    use ot_client::domain::AgentSessionEnd;

    let dir = tempfile::tempdir()?;
    let otd = start_scripted(dir.path()).await?;
    let client = otd.unix().await?;
    let target = checkout(&client, dir.path()).await?;

    // Nothing to restart before a session exists; clearing is always allowed.
    let fresh = new_chat(&client, "fresh", target).await?;
    assert!(is_code(
        &client.chat_restart(fresh.id).await,
        codes::INVALID
    ));
    assert!(is_code(
        &client.chat_clear(ot_client::domain::ChatId::new_v7()).await,
        codes::NOT_FOUND
    ));

    let sent = client
        .chat_send(
            None,
            "Remember the word heron".to_owned(),
            None,
            on(target),
            None,
        )
        .await?;
    let chat = sent.chat.id;
    wait_for_statuses(&client, chat, &[TurnStatus::Completed]).await?;
    wait_for_resume(&client, chat, PLAIN_SESSION).await?;

    let cleared = client.chat_clear(chat).await?;
    assert_eq!(cleared.ended.end_reason, Some(AgentSessionEnd::Cleared));
    assert_eq!(cleared.ended.session_id.as_deref(), Some(PLAIN_SESSION));
    assert_eq!(
        (cleared.started.seq, cleared.started.after_turn_seq),
        (2, 1)
    );
    assert!(
        client
            .chat_get(chat)
            .await?
            .and_then(|i| i.chat.resume_session_id)
            .is_none()
    );
    client
        .chat_send(
            Some(chat),
            "What was the word?".to_owned(),
            None,
            on(target),
            None,
        )
        .await?;
    wait_for_statuses(
        &client,
        chat,
        &[TurnStatus::Completed, TurnStatus::Completed],
    )
    .await?;
    wait_for_resume(&client, chat, PLAIN_SESSION).await?;
    let after_clear = argv_log(dir.path())?
        .last()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("claude never ran"))?;
    assert!(
        after_clear.contains("--session-id ") && !after_clear.contains("--resume"),
        "{after_clear}"
    );

    let restarted = client.chat_restart(chat).await?;
    assert_eq!(restarted.ended.end_reason, Some(AgentSessionEnd::Restarted));
    assert_eq!(restarted.started.session_id.as_deref(), Some(PLAIN_SESSION));
    client
        .chat_send(Some(chat), "And now?".to_owned(), None, on(target), None)
        .await?;
    wait_for_statuses(
        &client,
        chat,
        &[
            TurnStatus::Completed,
            TurnStatus::Completed,
            TurnStatus::Completed,
        ],
    )
    .await?;
    let after_restart = argv_log(dir.path())?
        .last()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("claude never ran"))?;
    assert!(
        after_restart.contains(&format!("--resume {PLAIN_SESSION}")),
        "{after_restart}"
    );

    let page = client.chat_turns(chat, None, None).await?;
    assert_eq!(
        page.agent_sessions
            .iter()
            .map(|s| (s.seq, s.after_turn_seq, s.end_reason))
            .collect::<Vec<_>>(),
        [
            (1, 0, Some(AgentSessionEnd::Cleared)),
            (2, 1, Some(AgentSessionEnd::Restarted)),
            (3, 2, None)
        ]
    );
    Ok(())
}
