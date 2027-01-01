//! Automations and their runs against a real SQLite file (plan 9be2c046).

use ot_api::domain::{
    AgentSessionEnd, Automation, AutomationDraft, AutomationRunStatus, AutomationRunTrigger,
    AutomationSpec, ChatAccess, ChatRunOutcome, CheckoutKind, Destination, IntervalUnit,
    MisfirePolicy, NewAutomation, NewCheckout, NewRepository, TurnStatus, UnixMillis, Weekday,
    Workspace,
};
use ot_api::domain::{CheckoutId, RepositoryId};
use ot_automation::AutomationError;
use ot_store::{CHAT_TURN_JOB, Change, LimitResolution, Refusal, Store, StoreError};

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: UnixMillis = UnixMillis(1_796_126_400_000);
const MINUTE: i64 = 60_000;
/// Wednesday 2026-12-02 09:00 UTC.
const WED_NINE: UnixMillis = UnixMillis(1_796_202_000_000);

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

struct World {
    repository: RepositoryId,
    checkout: CheckoutId,
    checkout_path: String,
}

async fn world(store: &Store) -> anyhow::Result<World> {
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/work/apex".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(World {
        repository: repository.id,
        checkout: checkout.id,
        checkout_path: checkout.path,
    })
}

fn draft(world: &World) -> AutomationDraft {
    AutomationDraft {
        name: "Triage".to_owned(),
        prompt: "Look at the open issues".to_owned(),
        driver: "claude".to_owned(),
        model: Some("sonnet".to_owned()),
        effort: None,
        access: ChatAccess::AutoAcceptEdits,
        destination: Destination::NewChat,
        when_busy: Default::default(),
        compact_between_runs: true,
        workspace: Workspace::Checkout {
            repository_id: world.repository,
            checkout_id: world.checkout,
        },
        spec: AutomationSpec::AtTime {
            time: "09:00".to_owned(),
            weekdays: Weekday::WEEKDAYS.to_vec(),
        },
        timezone: "UTC".to_owned(),
        misfire: MisfirePolicy::RunOnce,
        action: Default::default(),
        overlap: Default::default(),
        if_interrupted: Default::default(),
        agent_access: Default::default(),
        timeout_minutes: 15,
        notify_on_success: false,
        allowed_commands: Vec::new(),
        keep_worktrees: 5,
        keep_days: None,
        tags: Vec::new(),
    }
}

fn new(draft: AutomationDraft) -> NewAutomation {
    NewAutomation {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
        idempotency_key: None,
    }
}

fn every_30_minutes(world: &World) -> AutomationDraft {
    AutomationDraft {
        spec: AutomationSpec::Interval {
            every: 30,
            unit: IntervalUnit::Minutes,
        },
        ..draft(world)
    }
}

async fn make(store: &Store, draft: AutomationDraft) -> anyhow::Result<Automation> {
    Ok(store.create_automation(new(draft), NOW).await?)
}

fn refused(err: &StoreError) -> Option<&AutomationError> {
    match err {
        StoreError::Refused(Refusal::Automation(err)) => Some(err),
        _ => None,
    }
}

#[tokio::test]
async fn create_computes_the_next_fire_and_records_an_event() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let start = store.latest_event_id().await?;

    let weekdays = make(&store, draft(&world)).await?;
    assert_eq!(weekdays.next_fire_at, Some(WED_NINE));
    assert_eq!(weekdays.anchor_at, NOW);
    assert!(weekdays.enabled && weekdays.chat_id.is_none());

    let interval = make(&store, every_30_minutes(&world)).await?;
    assert_eq!(interval.next_fire_at, Some(UnixMillis(NOW.0 + 30 * MINUTE)));

    let off = store
        .create_automation(
            NewAutomation {
                enabled: false,
                imported_cron: Some("0 9 * * 1-5".to_owned()),
                ..new(draft(&world))
            },
            NOW,
        )
        .await?;
    assert_eq!((off.enabled, off.next_fire_at), (false, None));
    assert_eq!(off.imported_cron.as_deref(), Some("0 9 * * 1-5"));

    assert_eq!(
        store.get_automation(weekdays.id).await?,
        Some(weekdays.clone())
    );
    let events = store.changes_after(start, 10).await?;
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].change, Change::AutomationChanged(weekdays.id));
    Ok(())
}

#[tokio::test]
async fn create_refuses_what_cannot_work() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    let mut blank = draft(&world);
    blank.name = " ".to_owned();
    let err = store.create_automation(new(blank), NOW).await.unwrap_err();
    assert_eq!(refused(&err), Some(&AutomationError::EmptyName));

    let mut chat_in_worktree = draft(&world);
    chat_in_worktree.destination = Destination::Chat;
    chat_in_worktree.workspace = Workspace::NewWorktree {
        repository_id: world.repository,
        base_branch: None,
        additional_repositories: Vec::new(),
    };
    let err = store
        .create_automation(new(chat_in_worktree), NOW)
        .await
        .unwrap_err();
    assert_eq!(refused(&err), Some(&AutomationError::ChatNeedsCheckout));

    let ghost = RepositoryId::new_v7();
    let mut unknown_repo = draft(&world);
    unknown_repo.workspace = Workspace::NewWorktree {
        repository_id: ghost,
        base_branch: None,
        additional_repositories: Vec::new(),
    };
    let err = store
        .create_automation(new(unknown_repo), NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&AutomationError::UnknownRepository(ghost))
    );

    let missing = CheckoutId::new_v7();
    let mut unknown_checkout = draft(&world);
    unknown_checkout.workspace = Workspace::Checkout {
        repository_id: world.repository,
        checkout_id: missing,
    };
    let err = store
        .create_automation(new(unknown_checkout), NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&AutomationError::UnknownCheckout(missing))
    );

    // A checkout of another repository.
    let other = store
        .register_repository(NewRepository {
            id: None,
            name: "other".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let mut foreign = draft(&world);
    foreign.workspace = Workspace::Checkout {
        repository_id: other.id,
        checkout_id: world.checkout,
    };
    let err = store
        .create_automation(new(foreign), NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&AutomationError::CheckoutNotInRepository {
            repository_id: other.id,
            checkout_id: world.checkout
        })
    );
    assert!(store.list_automations().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn update_resets_the_anchor_and_recomputes() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;

    let later = UnixMillis(NOW.0 + 10 * MINUTE);
    let mut edit = every_30_minutes(&world);
    edit.name = "Renamed".to_owned();
    let edited = store.update_automation(automation.id, edit, later).await?;
    assert_eq!(edited.draft.name, "Renamed");
    assert_eq!(edited.anchor_at, later);
    assert_eq!(edited.next_fire_at, Some(UnixMillis(later.0 + 30 * MINUTE)));
    assert_eq!(edited.created_at, NOW);

    // An edit that breaks a rule changes nothing.
    let mut bad = every_30_minutes(&world);
    bad.timeout_minutes = 0;
    let err = store
        .update_automation(automation.id, bad, later)
        .await
        .unwrap_err();
    assert!(matches!(
        refused(&err),
        Some(AutomationError::BadTimeout { .. })
    ));
    assert_eq!(store.get_automation(automation.id).await?, Some(edited));
    Ok(())
}

#[tokio::test]
async fn enabling_and_disabling() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;

    let off = store
        .set_automation_enabled(automation.id, false, NOW)
        .await?;
    assert_eq!((off.enabled, off.next_fire_at), (false, None));
    assert!(
        store
            .due_automations(UnixMillis(i64::MAX))
            .await?
            .is_empty()
    );
    assert_eq!(store.earliest_next_fire().await?, None);

    let later = UnixMillis(NOW.0 + 90 * MINUTE);
    let on = store
        .set_automation_enabled(automation.id, true, later)
        .await?;
    assert_eq!(on.anchor_at, later);
    assert_eq!(on.next_fire_at, Some(UnixMillis(later.0 + 30 * MINUTE)));

    // A one-off in the past cannot be switched back on.
    let once = make(
        &store,
        AutomationDraft {
            spec: AutomationSpec::Once {
                at: "2026-12-03T14:00".to_owned(),
            },
            ..draft(&world)
        },
    )
    .await?;
    assert_eq!(once.next_fire_at, Some(UnixMillis(1_796_306_400_000)));
    let after = UnixMillis(1_796_306_400_000 + MINUTE);
    store.set_automation_enabled(once.id, false, NOW).await?;
    let err = store
        .set_automation_enabled(once.id, true, after)
        .await
        .unwrap_err();
    assert_eq!(refused(&err), Some(&AutomationError::OnceInPast));
    Ok(())
}

#[tokio::test]
async fn duplicate_is_disabled_and_named_copy() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;

    let copy = store.duplicate_automation(automation.id, NOW).await?;
    assert_ne!(copy.id, automation.id);
    assert_eq!(copy.draft.name, "Triage (copy)");
    assert!(!copy.enabled && copy.next_fire_at.is_none() && copy.chat_id.is_none());
    assert_eq!(
        AutomationDraft {
            name: "Triage".to_owned(),
            ..copy.draft
        },
        automation.draft
    );
    Ok(())
}

#[tokio::test]
async fn notify_on_success_is_saved_edited_and_copied() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let mut loud = draft(&world);
    assert!(!loud.notify_on_success, "off unless asked for");
    loud.notify_on_success = true;
    let automation = make(&store, loud.clone()).await?;
    assert!(automation.draft.notify_on_success);

    let copy = store.duplicate_automation(automation.id, NOW).await?;
    assert!(copy.draft.notify_on_success);

    let quiet = AutomationDraft {
        notify_on_success: false,
        allowed_commands: Vec::new(),
        ..loud
    };
    let edited = store.update_automation(automation.id, quiet, NOW).await?;
    assert!(!edited.draft.notify_on_success);
    let listed = store.get_automation(automation.id).await?;
    assert!(listed.is_some_and(|s| !s.draft.notify_on_success));
    Ok(())
}

#[tokio::test]
async fn worktree_limits_default_save_edit_copy_and_stay_in_bounds() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let plain = make(&store, draft(&world)).await?;
    assert_eq!(plain.draft.keep_worktrees, 5);
    assert_eq!(plain.draft.keep_days, None);

    let tight = AutomationDraft {
        keep_worktrees: 2,
        keep_days: Some(14),
        ..draft(&world)
    };
    let automation = make(&store, tight.clone()).await?;
    assert_eq!(
        (automation.draft.keep_worktrees, automation.draft.keep_days),
        (2, Some(14))
    );
    let copy = store.duplicate_automation(automation.id, NOW).await?;
    assert_eq!(
        (copy.draft.keep_worktrees, copy.draft.keep_days),
        (2, Some(14))
    );

    let edited = store
        .update_automation(
            automation.id,
            AutomationDraft {
                keep_worktrees: 50,
                keep_days: None,
                ..tight.clone()
            },
            NOW,
        )
        .await?;
    assert_eq!(
        (edited.draft.keep_worktrees, edited.draft.keep_days),
        (50, None)
    );

    for bad in [0, 51] {
        let refused = store
            .update_automation(
                automation.id,
                AutomationDraft {
                    keep_worktrees: bad,
                    ..tight.clone()
                },
                NOW,
            )
            .await;
        assert!(refused.is_err(), "{bad} worktrees");
    }
    let refused = store
        .update_automation(
            automation.id,
            AutomationDraft {
                keep_days: Some(0),
                ..tight
            },
            NOW,
        )
        .await;
    assert!(refused.is_err());
    Ok(())
}

#[tokio::test]
async fn delete_is_soft_and_stops_firing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let start = store.latest_event_id().await?;

    let deleted = store.delete_automation(automation.id, NOW).await?;
    assert_eq!(deleted.deleted_at, Some(NOW));
    assert!(store.list_automations().await?.is_empty());
    assert!(
        store
            .due_automations(UnixMillis(i64::MAX))
            .await?
            .is_empty()
    );
    assert_eq!(
        store
            .get_automation(automation.id)
            .await?
            .map(|s| s.deleted_at),
        Some(Some(NOW))
    );
    let events = store.changes_after(start, 10).await?;
    assert_eq!(events[0].change, Change::AutomationDeleted(automation.id));
    // Gone for every write.
    assert!(matches!(
        store.set_automation_enabled(automation.id, true, NOW).await,
        Err(StoreError::NotFound("automation"))
    ));
    Ok(())
}

#[tokio::test]
async fn due_and_earliest() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let soon = make(&store, every_30_minutes(&world)).await?;
    let weekdays = make(&store, draft(&world)).await?;

    assert_eq!(store.earliest_next_fire().await?, soon.next_fire_at);
    assert!(store.due_automations(NOW).await?.is_empty());
    let due = store
        .due_automations(UnixMillis(NOW.0 + 30 * MINUTE))
        .await?;
    assert_eq!(due.iter().map(|s| s.id).collect::<Vec<_>>(), vec![soon.id]);
    let both = store.due_automations(WED_NINE).await?;
    assert_eq!(
        both.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![soon.id, weekdays.id]
    );
    Ok(())
}

#[tokio::test]
async fn firing_writes_the_run_chat_turn_job_and_advances() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let fire_at = automation.next_fire_at.unwrap_or(NOW);
    let start = store.latest_event_id().await?;
    let job_wake = store.job_wake().subscribe();

    let fired = store
        .fire_automation(
            automation.id,
            AutomationRunTrigger::Schedule,
            fire_at,
            fire_at,
        )
        .await?;
    // The queued turn job wakes the idle workers once it is committed.
    assert!(job_wake.has_changed()?);

    assert_eq!(fired.run.status, AutomationRunStatus::Queued);
    assert_eq!(fired.run.trigger, AutomationRunTrigger::Schedule);
    assert_eq!(fired.run.scheduled_for, fire_at);
    assert_eq!(fired.run.chat_id, Some(fired.chat.id));
    assert_eq!(fired.run.turn_id, Some(fired.turn.id));
    assert_eq!(fired.run.checkout_id, Some(world.checkout));
    assert_eq!(
        fired.run.checkout_path.as_deref(),
        Some(world.checkout_path.as_str())
    );
    assert_eq!(fired.chat.automation_id, Some(automation.id));
    assert_eq!(fired.chat.targets, vec![world.checkout]);
    assert!(fired.chat.title.starts_with("Triage · 2026-12-01 "));
    assert!(
        fired
            .turn
            .prompt
            .starts_with(ot_api::domain::QUIET_PREAMBLE)
    );
    assert!(fired.turn.prompt.ends_with("Look at the open issues"));
    assert_eq!(fired.turn.access, ChatAccess::AutoAcceptEdits);
    assert_eq!(fired.turn.status, TurnStatus::Queued);
    assert!(fired.turn.job_id.is_some());
    assert_eq!(store.chat_turn_worktree(fired.turn.id).await?, None);

    let kinds: Vec<String> = sqlx_jobs(&store).await?;
    assert_eq!(kinds, vec![CHAT_TURN_JOB.to_owned()]);

    let after = store
        .get_automation(automation.id)
        .await?
        .map(|s| (s.next_fire_at, s.last_fired_at, s.enabled));
    assert_eq!(
        after,
        Some((
            Some(UnixMillis(fire_at.0 + 30 * MINUTE)),
            Some(fire_at),
            true
        ))
    );
    let events: Vec<Change> = store
        .changes_after(start, 20)
        .await?
        .into_iter()
        .map(|e| e.change)
        .collect();
    assert_eq!(
        events,
        vec![
            Change::AutomationChanged(automation.id),
            Change::AutomationRunChanged(automation.id)
        ]
    );
    // The chat is in the chat history too.
    assert_eq!(
        store.list_chat_turns(fired.chat.id).await?,
        vec![fired.turn.clone()]
    );

    // A second fire is a second chat.
    let again = store
        .fire_automation(
            automation.id,
            AutomationRunTrigger::CatchUp,
            fire_at,
            fire_at,
        )
        .await?;
    assert_ne!(again.chat.id, fired.chat.id);
    Ok(())
}

async fn sqlx_jobs(store: &Store) -> anyhow::Result<Vec<String>> {
    Ok(
        sqlx::query_scalar::<_, String>("SELECT kind FROM jobs ORDER BY created_at, id")
            .fetch_all(store.pool())
            .await?,
    )
}

#[tokio::test]
async fn a_once_automation_disables_itself_and_run_now_leaves_the_clock() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let once = make(
        &store,
        AutomationDraft {
            spec: AutomationSpec::Once {
                at: "2026-12-03T14:00".to_owned(),
            },
            ..draft(&world)
        },
    )
    .await?;
    let at = once.next_fire_at.unwrap_or(NOW);

    // Run now first: the automation fire is still ahead.
    let manual = store
        .fire_automation(once.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_eq!(manual.run.trigger, AutomationRunTrigger::RunNow);
    let kept = store.get_automation(once.id).await?;
    assert_eq!(
        kept.map(|s| (s.next_fire_at, s.last_fired_at, s.enabled)),
        Some((Some(at), Some(NOW), true))
    );

    store
        .fire_automation(once.id, AutomationRunTrigger::Schedule, at, at)
        .await?;
    let done = store.get_automation(once.id).await?;
    assert_eq!(
        done.map(|s| (s.next_fire_at, s.enabled)),
        Some((None, false))
    );
    Ok(())
}

#[tokio::test]
async fn a_steered_run_follows_the_turn_it_joined() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            when_busy: ot_api::domain::WhenBusy::Steer,
            compact_between_runs: true,
            ..every_30_minutes(&world)
        },
    )
    .await?;
    assert_eq!(automation.draft.when_busy, ot_api::domain::WhenBusy::Steer);

    let first = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    store.start_chat_turn(first.turn.id).await?;
    let second = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    store
        .set_run_queued_reason(second.run.id, "queued behind the running turn: no")
        .await?;
    store.request_steer(second.turn.id, first.turn.id).await?;
    assert!(store.take_steer(second.turn.id, first.turn.id).await?);

    // The run now follows the running turn and is running with it.
    let joined = store.get_automation_run(second.run.id).await?;
    assert_eq!(joined.as_ref().and_then(|r| r.turn_id), Some(first.turn.id));
    assert_eq!(
        joined.as_ref().map(|r| r.status),
        Some(AutomationRunStatus::Running)
    );
    assert_eq!(
        joined.and_then(|r| r.queued_reason).as_deref(),
        Some("queued behind the running turn: no")
    );

    // It settles when that turn ends.
    store
        .finish_chat_turn(first.turn.id, TurnStatus::Completed, None, None)
        .await?;
    assert_eq!(
        store
            .get_automation_run(second.run.id)
            .await?
            .map(|r| r.status),
        Some(AutomationRunStatus::Completed)
    );
    Ok(())
}

#[tokio::test]
async fn a_continuing_chat_is_reused_and_queues_behind_a_running_turn() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;

    let first = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_eq!(first.chat.title, "Triage");
    assert_eq!(
        store
            .get_automation(automation.id)
            .await?
            .and_then(|s| s.chat_id),
        Some(first.chat.id)
    );
    assert_eq!(first.turn.seq, 1);

    // The turn starts: its run is RUNNING.
    store.start_chat_turn(first.turn.id).await?;
    let running = store.get_automation_run(first.run.id).await?;
    assert_eq!(
        running.as_ref().map(|r| r.status),
        Some(AutomationRunStatus::Running)
    );
    assert!(running.and_then(|r| r.started_at).is_some());

    // A fire while it runs is a turn in the same chat, queued without a job.
    let second = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_eq!(second.chat.id, first.chat.id);
    assert_eq!(second.turn.seq, 2);
    assert!(second.turn.job_id.is_none());
    assert_eq!(second.run.status, AutomationRunStatus::Queued);

    // Finishing the first settles its run in the same step; the queued one is untouched.
    store
        .finish_chat_turn(first.turn.id, TurnStatus::Completed, None, Some(0.5))
        .await?;
    let settled = store.get_automation_run(first.run.id).await?;
    assert_eq!(
        settled.as_ref().map(|r| r.status),
        Some(AutomationRunStatus::Completed)
    );
    // The run carries its turn's cost, so the list needs no read of the turns.
    assert_eq!(settled.as_ref().and_then(|r| r.cost_usd), Some(0.5));
    assert!(settled.and_then(|r| r.finished_at).is_some());
    assert_eq!(
        store
            .get_automation_run(second.run.id)
            .await?
            .map(|r| r.status),
        Some(AutomationRunStatus::Queued)
    );

    // The user deletes the automation's chat: the next fire makes a new one.
    store.delete_chat(first.chat.id).await?;
    let third = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_ne!(third.chat.id, first.chat.id);
    assert_eq!(
        store
            .get_automation(automation.id)
            .await?
            .and_then(|s| s.chat_id),
        Some(third.chat.id)
    );
    Ok(())
}

#[tokio::test]
async fn a_new_worktree_run_carries_its_request() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let more = vec![ot_api::domain::WorktreeRepository {
        repository_id: ot_api::domain::RepositoryId::new_v7(),
        base: Some("main".to_owned()),
    }];
    let automation = make(
        &store,
        AutomationDraft {
            access: ChatAccess::FullAccess,
            workspace: Workspace::NewWorktree {
                repository_id: world.repository,
                base_branch: Some("develop".to_owned()),
                additional_repositories: more.clone(),
            },
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let reread = store.get_automation(automation.id).await?;
    assert_eq!(
        reread.map(|s| s.draft.workspace),
        Some(automation.draft.workspace.clone()),
        "the extra repositories persist"
    );
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert!(fired.turn.targets.is_empty());
    assert_eq!(
        (fired.run.checkout_id, fired.run.checkout_path.clone()),
        (None, None)
    );
    let request = store.chat_turn_worktree(fired.turn.id).await?;
    let request = request.ok_or_else(|| anyhow::anyhow!("no worktree request"))?;
    assert_eq!(request.repository_id, world.repository);
    assert_eq!(request.base.as_deref(), Some("develop"));
    assert_eq!(request.branch, "automation/triage/20261201-1200");
    assert_eq!(request.additional_repositories, more);

    // The runner records the worktree once it exists.
    let run = store
        .set_automation_run_checkout(fired.run.id, world.checkout, "/work/apex-wt")
        .await?;
    assert_eq!(run.checkout_id, Some(world.checkout));
    assert_eq!(run.checkout_path.as_deref(), Some("/work/apex-wt"));
    Ok(())
}

#[tokio::test]
async fn the_access_cap_is_checked_again_at_fire() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    // A hand edit the save-time check never saw.
    sqlx::query("UPDATE automations SET access = 'fullAccess' WHERE id = ?1")
        .bind(automation.id.to_string())
        .execute(store.pool())
        .await?;
    let err = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&AutomationError::FullAccessNeedsNewWorktree)
    );
    assert!(
        store
            .page_automation_runs(automation.id, None, 10)
            .await?
            .items
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_deregistered_checkout_refuses_the_fire() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let worktree = store
        .register_checkout(NewCheckout {
            repository_id: world.repository,
            kind: CheckoutKind::Worktree,
            path: "/work/apex-wt".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let automation = make(
        &store,
        AutomationDraft {
            workspace: Workspace::Checkout {
                repository_id: world.repository,
                checkout_id: worktree.id,
            },
            ..every_30_minutes(&world)
        },
    )
    .await?;
    store.deregister_checkout(&worktree.path).await?;
    let err = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&AutomationError::UnknownCheckout(worktree.id))
    );
    Ok(())
}

#[tokio::test]
async fn skipping_records_one_run_and_moves_on() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let late = UnixMillis(NOW.0 + 5 * 60 * MINUTE);

    let run = store
        .record_skipped(
            automation.id,
            automation.next_fire_at.unwrap_or(NOW),
            "missed while the Mac slept",
            late,
        )
        .await?;
    assert_eq!(run.status, AutomationRunStatus::Skipped);
    assert_eq!(run.outcome.as_deref(), Some("missed while the Mac slept"));
    assert!(run.chat_id.is_none() && run.turn_id.is_none());
    assert_eq!(run.finished_at, Some(late));

    // The next fire is the first one after `late`, on the interval's grid (anchor NOW).
    let next = store
        .get_automation(automation.id)
        .await?
        .and_then(|s| s.next_fire_at);
    assert_eq!(next, Some(UnixMillis(NOW.0 + 330 * MINUTE)));
    assert!(next > Some(late));
    Ok(())
}

#[tokio::test]
async fn settling_a_turn_settles_its_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let fire = |n: i64| {
        let store = store.clone();
        async move {
            store
                .fire_automation(
                    automation.id,
                    AutomationRunTrigger::RunNow,
                    UnixMillis(NOW.0 + n),
                    UnixMillis(NOW.0 + n),
                )
                .await
        }
    };

    // FAILED with a message.
    let failed = fire(1).await?;
    store.start_chat_turn(failed.turn.id).await?;
    store
        .finish_chat_turn(failed.turn.id, TurnStatus::Failed, Some("boom"), None)
        .await?;
    let run = store.get_automation_run(failed.run.id).await?;
    assert_eq!(
        run.as_ref().map(|r| r.status),
        Some(AutomationRunStatus::Failed)
    );
    assert_eq!(run.and_then(|r| r.outcome).as_deref(), Some("boom"));

    // A usage limit: the turn is FAILED, the run USAGE_LIMITED with the window and reset time.
    let limited = fire(2).await?;
    store.start_chat_turn(limited.turn.id).await?;
    let payload = serde_json::json!({
        "kind": "finished",
        "outcome": serde_json::to_value(ChatRunOutcome::UsageLimited {
            window: Some("five_hour".to_owned()),
            resets_at: Some(1_796_140_000),
        })?,
    });
    store
        .append_chat_event(limited.chat.id, Some(limited.turn.id), "finished", &payload)
        .await?;
    store
        .finish_chat_turn(
            limited.turn.id,
            TurnStatus::Failed,
            Some("usage limit reached (five_hour)"),
            None,
        )
        .await?;
    let run = store.get_automation_run(limited.run.id).await?;
    let run = run.ok_or_else(|| anyhow::anyhow!("no run"))?;
    assert_eq!(run.status, AutomationRunStatus::UsageLimited);
    assert_eq!(run.usage_limit_window.as_deref(), Some("five_hour"));
    assert_eq!(run.usage_limit_resets_at, Some(1_796_140_000));

    // Cancelled before it started.
    let cancelled = fire(3).await?;
    store.request_chat_cancel(cancelled.chat.id).await?;
    assert_eq!(
        store
            .get_automation_run(cancelled.run.id)
            .await?
            .map(|r| r.status),
        Some(AutomationRunStatus::Cancelled)
    );
    Ok(())
}

#[tokio::test]
async fn a_run_with_nothing_to_report_is_quiet_and_settles_its_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    // (reply, status, quiet?)
    let cases = [
        (None, TurnStatus::Completed, true),
        (Some("  [[quiet]]\n"), TurnStatus::Completed, true),
        (
            Some("[[quiet]] but one thing broke"),
            TurnStatus::Completed,
            false,
        ),
        (Some("All good."), TurnStatus::Completed, false),
        (Some("[[quiet]]"), TurnStatus::Failed, false),
    ];
    for (n, (reply, status, quiet)) in (1..).zip(cases) {
        let fired = store
            .fire_automation(
                automation.id,
                AutomationRunTrigger::RunNow,
                UnixMillis(NOW.0 + n),
                UnixMillis(NOW.0 + n),
            )
            .await?;
        store.start_chat_turn(fired.turn.id).await?;
        if let Some(text) = reply {
            store
                .append_chat_event(
                    fired.chat.id,
                    Some(fired.turn.id),
                    "text",
                    &serde_json::json!({ "kind": "text", "text": text }),
                )
                .await?;
        }
        store
            .finish_chat_turn(fired.turn.id, status, None, None)
            .await?;
        let run = store
            .get_automation_run(fired.run.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no run"))?;
        assert_eq!(run.quiet, quiet, "{reply:?} {status:?}");
        let chat = store
            .get_chat(fired.chat.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no chat"))?;
        assert_eq!(chat.settled_at.is_some(), quiet, "{reply:?} {status:?}");
        // A settle like any other: its worktree's `runOnSettle` actions are owed.
        let owed = store.due_settles().await?;
        assert_eq!(
            owed.iter().any(|settle| settle.chat_id == chat.id),
            quiet,
            "{reply:?} {status:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_settled_run_awaits_one_compaction_check() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let mut fired = Vec::new();
    for n in 1..=2 {
        let at = UnixMillis(NOW.0 + n);
        let run = store
            .fire_automation(automation.id, AutomationRunTrigger::RunNow, at, at)
            .await?;
        store.start_chat_turn(run.turn.id).await?;
        fired.push(run);
    }
    let awaiting = || async {
        let runs = store.runs_awaiting_compact_check().await?;
        Ok::<_, StoreError>(runs.iter().map(|r| r.id).collect::<Vec<_>>())
    };
    // Still running: nothing to decide.
    assert_eq!(awaiting().await?, vec![]);

    // A failed run is listed too (the scheduler decides), in the order they settled.
    for (run, status) in [
        (&fired[1], TurnStatus::Failed),
        (&fired[0], TurnStatus::Completed),
    ] {
        store
            .finish_chat_turn(run.turn.id, status, None, None)
            .await?;
        // `finished_at` is in milliseconds: keep the two apart.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(awaiting().await?, vec![fired[1].run.id, fired[0].run.id]);

    store.mark_run_compact_checked(fired[1].run.id).await?;
    assert_eq!(awaiting().await?, vec![fired[0].run.id]);
    store.mark_run_compact_checked(fired[0].run.id).await?;
    assert_eq!(awaiting().await?, vec![]);
    Ok(())
}

#[tokio::test]
async fn turn_context_tokens_is_the_last_model_calls_prompt() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    // (the turn's `finished` events, oldest first, and the tokens expected)
    let cases = [
        (vec![], None),
        // Input plus both cache counts; output and the turn's total usage are not context.
        (
            vec![serde_json::json!({
                "kind": "finished",
                "lastCallUsage": {"input": 2, "cacheRead": 13_000, "cacheCreation": 14_000, "output": 9},
                "usage": {"input": 900_000},
            })],
            Some(27_002),
        ),
        // A driver with no cache counts.
        (
            vec![serde_json::json!({"kind": "finished", "lastCallUsage": {"input": 500}})],
            Some(500),
        ),
        // None reported.
        (
            vec![serde_json::json!({"kind": "finished", "usage": {"input": 500}})],
            None,
        ),
        // The newest event wins.
        (
            vec![
                serde_json::json!({"kind": "finished", "lastCallUsage": {"input": 1}}),
                serde_json::json!({"kind": "finished", "lastCallUsage": {"input": 2}}),
            ],
            Some(2),
        ),
    ];
    for (n, (events, expected)) in (1..).zip(cases) {
        let at = UnixMillis(NOW.0 + n);
        let fired = store
            .fire_automation(automation.id, AutomationRunTrigger::RunNow, at, at)
            .await?;
        store.start_chat_turn(fired.turn.id).await?;
        for payload in &events {
            store
                .append_chat_event(fired.chat.id, Some(fired.turn.id), "finished", payload)
                .await?;
        }
        assert_eq!(
            store.turn_context_tokens(fired.turn.id).await?,
            expected,
            "{events:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn session_conversation_bytes_counts_what_was_said_since_the_session_began()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let run = |n: i64, events: Vec<serde_json::Value>| {
        let store = &store;
        let id = automation.id;
        async move {
            let at = UnixMillis(NOW.0 + n);
            let fired = store
                .fire_automation(id, AutomationRunTrigger::RunNow, at, at)
                .await?;
            store.start_chat_turn(fired.turn.id).await?;
            store.set_chat_resume_session(fired.chat.id, "s").await?;
            for payload in &events {
                let kind = payload["kind"].as_str().unwrap_or_default();
                store
                    .append_chat_event(fired.chat.id, Some(fired.turn.id), kind, payload)
                    .await?;
            }
            store
                .finish_chat_turn(fired.turn.id, TurnStatus::Completed, None, None)
                .await?;
            let prompt = u64::try_from(fired.turn.prompt.len())?;
            Ok::<_, anyhow::Error>((fired.chat.id, prompt))
        }
    };
    let text = |text: &str| serde_json::json!({"kind": "text", "text": text});

    // Bytes, not characters; a call's input and its output; not the thinking, the result (the last
    // text again) or the usage.
    let (chat, prompt) = run(
        1,
        vec![
            serde_json::json!({"kind": "thinking", "text": "hmm"}),
            serde_json::json!({"kind": "toolCall", "id": "1", "name": "Bash", "input": {"a": 1}}),
            serde_json::json!({"kind": "toolResult", "id": "1", "output": "12345", "isError": false}),
            text("é"),
            serde_json::json!({"kind": "finished", "result": "é", "lastCallUsage": {"input": 27_975}}),
        ],
    )
    .await?;
    let first = prompt + 7 + 5 + 2;
    assert_eq!(store.session_conversation_bytes(chat).await?, first);

    // A restart carries the driver's session on, and the conversation with it.
    store
        .begin_agent_session(chat, AgentSessionEnd::Restarted, true, None)
        .await?;
    let (_, prompt) = run(2, vec![text("1234")]).await?;
    assert_eq!(
        store.session_conversation_bytes(chat).await?,
        first + prompt + 4
    );

    // The agent's own fork starts from a copy of it all; one through the handoff does not.
    let fork = store.fork_chat(chat).await?;
    assert_eq!(
        store.session_conversation_bytes(fork.id).await?,
        first + prompt + 4
    );
    let fork = store.fork_chat_with_history(chat).await?;
    assert_eq!(store.session_conversation_bytes(fork.id).await?, 0);

    // A compaction leaves its summary, though the driver's session goes on under the same id.
    store
        .begin_agent_session(chat, AgentSessionEnd::Compacted, true, Some("summary"))
        .await?;
    assert_eq!(store.session_conversation_bytes(chat).await?, 7);
    let (_, prompt) = run(3, vec![text("123")]).await?;
    assert_eq!(
        store.session_conversation_bytes(chat).await?,
        7 + prompt + 3
    );

    // The CLI compacted by itself mid-turn: its summary and what followed.
    run(
        4,
        vec![
            text("long gone"),
            serde_json::json!({"kind": "compacted", "summary": "short"}),
            text("12"),
        ],
    )
    .await?;
    assert_eq!(store.session_conversation_bytes(chat).await?, 5 + 2);

    // `/clear`: nothing is left.
    store
        .begin_agent_session(chat, AgentSessionEnd::Cleared, false, None)
        .await?;
    assert_eq!(store.session_conversation_bytes(chat).await?, 0);
    Ok(())
}

#[tokio::test]
async fn removing_a_queued_automation_turn_cancels_its_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let first = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    store.start_chat_turn(first.turn.id).await?;
    let second = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert!(second.turn.job_id.is_none());

    store.remove_queued_turn(second.turn.id).await?;
    let run = store.get_automation_run(second.run.id).await?;
    assert_eq!(
        run.as_ref().map(|r| r.status),
        Some(AutomationRunStatus::Cancelled)
    );
    assert_eq!(run.and_then(|r| r.turn_id), None);
    Ok(())
}

#[tokio::test]
async fn overlap_queries() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let a = make(&store, every_30_minutes(&world)).await?;
    let b = make(&store, every_30_minutes(&world)).await?;
    assert_eq!(store.open_automation_run(a.id).await?, None);

    let run_a = store
        .fire_automation(a.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_eq!(
        store.open_automation_run(a.id).await?.map(|r| r.id),
        Some(run_a.run.id)
    );
    assert_eq!(store.open_automation_run(b.id).await?, None);

    // Another automation asking about the checkout sees a's run; a itself does not.
    let seen = store
        .open_runs_on_checkout(world.checkout, Some(b.id))
        .await?;
    assert_eq!(
        seen.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![run_a.run.id]
    );
    assert!(
        store
            .open_runs_on_checkout(world.checkout, Some(a.id))
            .await?
            .is_empty()
    );
    assert_eq!(store.open_automation_runs().await?.len(), 1);

    // Settled, it no longer counts.
    store.start_chat_turn(run_a.turn.id).await?;
    store
        .finish_chat_turn(run_a.turn.id, TurnStatus::Completed, None, None)
        .await?;
    assert_eq!(store.open_automation_run(a.id).await?, None);
    assert!(
        store
            .open_runs_on_checkout(world.checkout, None)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn run_history_is_keyset_paged_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, every_30_minutes(&world)).await?;
    let mut ids = Vec::new();
    for n in 0..5 {
        let at = UnixMillis(NOW.0 + n * MINUTE);
        ids.push(
            store
                .record_skipped(automation.id, at, "skipped", at)
                .await?
                .id,
        );
    }

    let first = store.page_automation_runs(automation.id, None, 2).await?;
    assert_eq!(
        first.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[4], ids[3]]
    );
    let second = store
        .page_automation_runs(automation.id, first.next, 2)
        .await?;
    assert_eq!(
        second.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[2], ids[1]]
    );
    let last = store
        .page_automation_runs(automation.id, second.next, 2)
        .await?;
    assert_eq!(
        last.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[0]]
    );
    assert_eq!(last.next, None);
    Ok(())
}

/// An automation whose oldest run completed, followed by `skips` skipped runs a minute apart.
async fn completed_then_skipped(
    store: &Store,
    world: &World,
    skips: i64,
) -> anyhow::Result<Automation> {
    let automation = make(store, every_30_minutes(world)).await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    store.start_chat_turn(fired.turn.id).await?;
    store
        .finish_chat_turn(fired.turn.id, TurnStatus::Completed, None, None)
        .await?;
    for n in 1..=skips {
        let at = UnixMillis(NOW.0 + n * MINUTE);
        store
            .record_skipped(automation.id, at, "skipped", at)
            .await?;
    }
    Ok(automation)
}

#[tokio::test]
async fn recent_run_statuses_are_the_newest_seven_oldest_first() -> anyhow::Result<()> {
    use AutomationRunStatus::{Completed, Skipped};

    // None yet.
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let empty = make(&store, every_30_minutes(&world)).await?;
    assert!(
        store
            .recent_automation_run_statuses(empty.id, 7)
            .await?
            .is_empty()
    );

    // Fewer than seven: all of them, the newest last.
    let automation = completed_then_skipped(&store, &world, 2).await?;
    assert_eq!(
        store
            .recent_automation_run_statuses(automation.id, 7)
            .await?,
        vec![Completed, Skipped, Skipped]
    );

    // Exactly seven.
    let automation = completed_then_skipped(&store, &world, 6).await?;
    assert_eq!(
        store
            .recent_automation_run_statuses(automation.id, 7)
            .await?,
        [vec![Completed], vec![Skipped; 6]].concat()
    );

    // More than seven: the oldest falls off.
    let automation = completed_then_skipped(&store, &world, 7).await?;
    assert_eq!(
        store
            .recent_automation_run_statuses(automation.id, 7)
            .await?,
        vec![Skipped; 7]
    );
    Ok(())
}

// ----- agent-made automations: the guardrails (OT plan 9be2c046) -----

fn agent_new(draft: AutomationDraft, key: &str) -> NewAutomation {
    NewAutomation {
        // Whatever an agent sends for these is ignored.
        id: Some(ot_api::domain::AutomationId::new_v7()),
        enabled: true,
        imported_cron: Some("* * * * *".to_owned()),
        idempotency_key: Some(key.to_owned()),
        ..new(draft)
    }
}

fn guard(err: &StoreError) -> Option<ot_store::AutomationGuard> {
    match err {
        StoreError::Refused(Refusal::AutomationGuard(guard)) => Some(*guard),
        _ => None,
    }
}

#[tokio::test]
async fn an_agent_automation_starts_disabled_and_pending_whatever_it_asks() -> anyhow::Result<()> {
    use ot_api::domain::{ApprovalState, AutomationCreatedVia};
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    let user = make(&store, draft(&world)).await?;
    assert_eq!(user.created_via, AutomationCreatedVia::App);
    assert_eq!(user.approval_state, ApprovalState::Approved);
    assert!(user.enabled);

    let given = agent_new(draft(&world), "k1");
    let asked_id = given.id;
    let made = store.create_automation_as_agent(given, NOW).await?;
    assert_eq!(made.created_via, AutomationCreatedVia::Mcp);
    assert_eq!(made.approval_state, ApprovalState::Pending);
    assert!(!made.enabled);
    assert_eq!(made.next_fire_at, None);
    assert_eq!(made.imported_cron, None);
    assert_ne!(Some(made.id), asked_id, "an agent does not pick the id");
    Ok(())
}

#[tokio::test]
async fn an_agent_create_needs_a_key_and_a_retry_returns_the_first_automation() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    for key in [None, Some("   ".to_owned())] {
        let err = store
            .create_automation_as_agent(
                NewAutomation {
                    idempotency_key: key,
                    ..new(draft(&world))
                },
                NOW,
            )
            .await
            .expect_err("a key is required");
        assert_eq!(guard(&err), Some(ot_store::AutomationGuard::KeyRequired));
    }

    let first = store
        .create_automation_as_agent(agent_new(draft(&world), "retry"), NOW)
        .await?;
    let again = store
        .create_automation_as_agent(agent_new(every_30_minutes(&world), "retry"), NOW)
        .await?;
    assert_eq!(again, first, "the same key returns the first automation");
    assert_eq!(store.list_automations().await?.len(), 1);

    // A deleted automation frees its key.
    store.delete_automation_as_agent(first.id, NOW).await?;
    let fresh = store
        .create_automation_as_agent(agent_new(draft(&world), "retry"), NOW)
        .await?;
    assert_ne!(fresh.id, first.id);
    Ok(())
}

#[tokio::test]
async fn an_agent_may_not_use_full_access_and_is_capped() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    let full = AutomationDraft {
        access: ChatAccess::FullAccess,
        workspace: Workspace::NewWorktree {
            repository_id: world.repository,
            base_branch: None,
            additional_repositories: Vec::new(),
        },
        ..draft(&world)
    };
    let err = store
        .create_automation_as_agent(agent_new(full.clone(), "full"), NOW)
        .await
        .expect_err("full access is refused");
    assert_eq!(guard(&err), Some(ot_store::AutomationGuard::FullAccess));
    // Auto is refused the same way.
    let auto = AutomationDraft {
        access: ChatAccess::Auto,
        ..full.clone()
    };
    let err = store
        .create_automation_as_agent(agent_new(auto, "auto"), NOW)
        .await
        .expect_err("auto is refused");
    assert_eq!(guard(&err), Some(ot_store::AutomationGuard::Auto));
    // The same automation is fine for a person (a new worktree per run, D4).
    make(&store, full.clone()).await?;

    let cap = ot_store::AGENT_AUTOMATION_CAP;
    let mut made = Vec::new();
    for n in 0..cap {
        made.push(
            store
                .create_automation_as_agent(agent_new(draft(&world), &format!("k{n}")), NOW)
                .await?,
        );
    }
    let err = store
        .create_automation_as_agent(agent_new(draft(&world), "one-too-many"), NOW)
        .await
        .expect_err("over the cap");
    assert_eq!(
        guard(&err),
        Some(ot_store::AutomationGuard::CapReached { max: cap })
    );
    // The user's own automations do not count against it, and deleting one makes room.
    make(&store, draft(&world)).await?;
    store.delete_automation_as_agent(made[0].id, NOW).await?;
    store
        .create_automation_as_agent(agent_new(draft(&world), "room-again"), NOW)
        .await?;

    // An edit cannot grant full access either.
    let err = store
        .update_automation_as_agent(made[1].id, full, NOW)
        .await
        .expect_err("full access is refused on update");
    assert_eq!(guard(&err), Some(ot_store::AutomationGuard::FullAccess));
    Ok(())
}

#[tokio::test]
async fn an_agent_changes_or_deletes_only_what_agents_created() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let users = make(&store, draft(&world)).await?;
    let agents = store
        .create_automation_as_agent(agent_new(draft(&world), "mine"), NOW)
        .await?;

    let renamed = AutomationDraft {
        name: "Renamed".to_owned(),
        ..draft(&world)
    };
    let err = store
        .update_automation_as_agent(users.id, renamed.clone(), NOW)
        .await
        .expect_err("not agent-made");
    assert_eq!(guard(&err), Some(ot_store::AutomationGuard::NotAgentOwned));
    let err = store
        .delete_automation_as_agent(users.id, NOW)
        .await
        .expect_err("not agent-made");
    assert_eq!(guard(&err), Some(ot_store::AutomationGuard::NotAgentOwned));
    assert_eq!(store.get_automation(users.id).await?, Some(users.clone()));

    let updated = store
        .update_automation_as_agent(agents.id, renamed, NOW)
        .await?;
    assert_eq!(updated.draft.name, "Renamed");
    store.delete_automation_as_agent(agents.id, NOW).await?;
    assert!(
        store
            .get_automation(agents.id)
            .await?
            .is_some_and(|s| s.deleted_at.is_some())
    );
    Ok(())
}

#[tokio::test]
async fn nothing_enables_or_runs_a_pending_automation_but_approval() -> anyhow::Result<()> {
    use ot_api::domain::ApprovalState;
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let pending = store
        .create_automation_as_agent(agent_new(draft(&world), "gate"), NOW)
        .await?;

    // Enabling is refused, for anyone.
    let err = store
        .set_automation_enabled(pending.id, true, NOW)
        .await
        .expect_err("pending cannot be enabled");
    assert_eq!(
        guard(&err),
        Some(ot_store::AutomationGuard::ApprovalPending)
    );
    // So is running it, now or by the clock.
    for trigger in [AutomationRunTrigger::RunNow, AutomationRunTrigger::Schedule] {
        let err = store
            .fire_automation(pending.id, trigger, NOW, NOW)
            .await
            .expect_err("pending cannot run");
        assert_eq!(
            guard(&err),
            Some(ot_store::AutomationGuard::ApprovalPending)
        );
    }
    assert!(
        store
            .due_automations(UnixMillis(NOW.0 + 7 * 86_400_000))
            .await?
            .is_empty()
    );
    // A user's edit keeps it pending.
    let edited = store
        .update_automation(pending.id, every_30_minutes(&world), NOW)
        .await?;
    assert_eq!(edited.approval_state, ApprovalState::Pending);
    assert!(!edited.enabled);

    let approved = store.approve_automation(pending.id, NOW).await?;
    assert_eq!(approved.approval_state, ApprovalState::Approved);
    assert!(approved.enabled);
    assert_eq!(approved.next_fire_at, Some(UnixMillis(NOW.0 + 30 * MINUTE)));
    // Approving twice changes nothing.
    assert_eq!(
        store
            .approve_automation(pending.id, UnixMillis(NOW.0 + 5))
            .await?,
        approved
    );
    store
        .fire_automation(pending.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;

    // An agent's edit of an approved automation takes approval back.
    let edited = store
        .update_automation_as_agent(pending.id, draft(&world), NOW)
        .await?;
    assert_eq!(edited.approval_state, ApprovalState::Pending);
    assert!(!edited.enabled && edited.next_fire_at.is_none());
    Ok(())
}

// ---- usage limits: resume after the reset, or hold (plan 9be2c046) ----

/// Seconds, as the agent reports a reset: `hours` after `NOW`.
fn reset_in(hours: i64) -> i64 {
    (NOW.0 + hours * 3_600_000) / 1000
}

/// Settle `turn` the way the chat runner does for a usage limit.
async fn limit_turn(
    store: &Store,
    chat: ot_api::domain::ChatId,
    turn: ot_api::domain::ChatTurnId,
    resets_at: Option<i64>,
) -> anyhow::Result<()> {
    store.start_chat_turn(turn).await?;
    let payload = serde_json::json!({
        "kind": "finished",
        "outcome": serde_json::to_value(ChatRunOutcome::UsageLimited {
            window: Some("five_hour".to_owned()),
            resets_at,
        })?,
    });
    store
        .append_chat_event(chat, Some(turn), "finished", &payload)
        .await?;
    store
        .finish_chat_turn(
            turn,
            TurnStatus::Failed,
            Some("usage limit reached (five_hour)"),
            None,
        )
        .await?;
    Ok(())
}

/// A run of `automation` that ended on a usage limit resetting at `resets_at`.
async fn limited_run(
    store: &Store,
    automation: &Automation,
    resets_at: Option<i64>,
) -> anyhow::Result<ot_api::domain::AutomationRun> {
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    limit_turn(store, fired.chat.id, fired.turn.id, resets_at).await?;
    let run = store.get_automation_run(fired.run.id).await?;
    run.ok_or_else(|| anyhow::anyhow!("no run"))
}

fn resolved(r: Option<LimitResolution>) -> anyhow::Result<LimitResolution> {
    r.ok_or_else(|| anyhow::anyhow!("nothing to resolve"))
}

#[tokio::test]
async fn a_limited_run_resumes_a_minute_after_the_reset_in_the_same_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let limited = limited_run(&store, &automation, Some(reset_in(2))).await?;
    assert_eq!(limited.status, AutomationRunStatus::UsageLimited);
    assert_eq!(store.undecided_limited_runs().await?.len(), 1);

    let resolution = resolved(store.resolve_limited_run(limited.id, NOW).await?)?;
    let LimitResolution::Resumed(resume) = resolution else {
        anyhow::bail!("expected a continuation, got {resolution:?}");
    };
    let at = UnixMillis(reset_in(2) * 1000 + MINUTE);
    assert_eq!(resume.trigger, AutomationRunTrigger::Resume);
    assert_eq!(resume.status, AutomationRunStatus::Queued);
    assert_eq!(resume.resume_of, Some(limited.id));
    assert_eq!(resume.scheduled_for, at);
    assert_eq!(resume.chat_id, limited.chat_id);
    assert_eq!(resume.checkout_path, limited.checkout_path);
    // A new turn in the same chat (so the session resumes), with a delayed job.
    let turn_id = resume.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
    let turn = store
        .get_chat_turn(turn_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no turn"))?;
    assert_eq!(
        turn.chat_id,
        limited.chat_id.ok_or_else(|| anyhow::anyhow!("no chat"))?
    );
    assert_eq!(turn.status, TurnStatus::Queued);
    let job = turn
        .job_id
        .ok_or_else(|| anyhow::anyhow!("no job"))?
        .to_string();
    let run_after: i64 = sqlx::query_scalar("SELECT run_after FROM jobs WHERE id = ?1")
        .bind(&job)
        .fetch_one(store.pool())
        .await?;
    assert_eq!(run_after, at.0);

    // Decided once: not again, and the limited run is not marked held.
    assert!(store.undecided_limited_runs().await?.is_empty());
    assert!(store.resolve_limited_run(limited.id, NOW).await?.is_none());
    let after = store.get_automation_run(limited.id).await?;
    assert_eq!(after.and_then(|r| r.held_reason), None);
    Ok(())
}

#[tokio::test]
async fn cancelling_the_continuation_removes_its_delayed_job() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let limited = limited_run(&store, &automation, Some(reset_in(2))).await?;
    let LimitResolution::Resumed(resume) =
        resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a continuation");
    };
    let chat = resume.chat_id.ok_or_else(|| anyhow::anyhow!("no chat"))?;
    store.request_chat_cancel(chat).await?;
    let run = store.get_automation_run(resume.id).await?;
    assert_eq!(run.map(|r| r.status), Some(AutomationRunStatus::Cancelled));
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = ?1 AND status = 'QUEUED' AND run_after = ?2",
    )
    .bind(CHAT_TURN_JOB)
    .bind(reset_in(2) * 1000 + MINUTE)
    .fetch_one(store.pool())
    .await?;
    assert_eq!(open, 0);
    // The limited run stays as it was: it was resumed once, and the user cancelled that.
    assert!(store.undecided_limited_runs().await?.is_empty());
    Ok(())
}

/// Resolve a fresh limited run of `automation` with `resets_at` and return why it was held.
async fn hold_of(
    store: &Store,
    automation: &Automation,
    resets_at: Option<i64>,
) -> anyhow::Result<Option<String>> {
    let limited = limited_run(store, automation, resets_at).await?;
    match resolved(store.resolve_limited_run(limited.id, NOW).await?)? {
        LimitResolution::Held(run) => Ok(run.held_reason),
        LimitResolution::Resumed(_) => Ok(None),
    }
}

#[tokio::test]
async fn a_limited_run_is_held_when_the_reset_is_unknown_far_or_long_past() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let unknown = hold_of(&store, &automation, None).await?;
    assert_eq!(
        unknown.as_deref(),
        Some("not resumed: the reset time is unknown")
    );
    let far = hold_of(&store, &automation, Some(reset_in(25))).await?;
    assert_eq!(
        far.as_deref(),
        Some("not resumed: the limit resets more than 24 hours from now")
    );
    let old = hold_of(&store, &automation, Some(NOW.0 / 1000 - 16 * 60)).await?;
    assert_eq!(
        old.as_deref(),
        Some("not resumed: the limit reset more than 15 minutes ago")
    );
    // A held run is shown with its reason and is not looked at again.
    assert!(store.undecided_limited_runs().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_limited_run_is_held_when_its_automation_cannot_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    let disabled = make(&store, draft(&world)).await?;
    let limited = limited_run(&store, &disabled, Some(reset_in(2))).await?;
    store
        .set_automation_enabled(disabled.id, false, NOW)
        .await?;
    let LimitResolution::Held(run) = resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a hold");
    };
    assert_eq!(
        run.held_reason.as_deref(),
        Some("not resumed: the automation is disabled")
    );

    let deleted = make(&store, draft(&world)).await?;
    let limited = limited_run(&store, &deleted, Some(reset_in(2))).await?;
    store.delete_automation(deleted.id, NOW).await?;
    let LimitResolution::Held(run) = resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a hold");
    };
    assert_eq!(
        run.held_reason.as_deref(),
        Some("not resumed: the automation was deleted")
    );

    Ok(())
}

#[tokio::test]
async fn a_limited_run_of_an_unapproved_automation_is_held() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let agent = store
        .create_automation_as_agent(agent_new(draft(&world), "limited"), NOW)
        .await?;
    store.approve_automation(agent.id, NOW).await?;
    let limited = limited_run(&store, &agent, Some(reset_in(2))).await?;
    // The agent edits it afterwards: pending and disabled again.
    store
        .update_automation_as_agent(agent.id, draft(&world), NOW)
        .await?;
    let LimitResolution::Held(run) = resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a hold");
    };
    assert_eq!(
        run.held_reason.as_deref(),
        Some("not resumed: the automation is waiting for approval")
    );
    Ok(())
}

#[tokio::test]
async fn a_limited_run_is_held_when_the_next_fire_comes_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    // Every 30 minutes: the next fire is long before a reset two hours away.
    let automation = make(&store, every_30_minutes(&world)).await?;
    let held = hold_of(&store, &automation, Some(reset_in(2))).await?;
    assert_eq!(
        held.as_deref(),
        Some("not resumed: the automation's next run comes first")
    );
    Ok(())
}

#[tokio::test]
async fn a_chain_is_held_after_three_limits() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let mut limited = limited_run(&store, &automation, Some(reset_in(2))).await?;
    // The first and second limits resume; each continuation is limited again.
    for _ in 0..2 {
        let LimitResolution::Resumed(resume) =
            resolved(store.resolve_limited_run(limited.id, NOW).await?)?
        else {
            anyhow::bail!("expected a continuation");
        };
        let chat = resume.chat_id.ok_or_else(|| anyhow::anyhow!("no chat"))?;
        let turn = resume.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
        limit_turn(&store, chat, turn, Some(reset_in(2))).await?;
        limited = store
            .get_automation_run(resume.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no run"))?;
        assert_eq!(limited.status, AutomationRunStatus::UsageLimited);
    }
    // The third limit in the chain is held.
    let LimitResolution::Held(run) = resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a hold");
    };
    assert_eq!(
        run.held_reason.as_deref(),
        Some("not resumed: this run was already limited 3 times in a row")
    );
    Ok(())
}

#[tokio::test]
async fn a_limited_run_is_held_when_its_chat_is_busy_or_gone() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            ..draft(&world)
        },
    )
    .await?;
    let limited = limited_run(&store, &automation, Some(reset_in(2))).await?;
    // The automation's own chat is running another turn.
    let next = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    store.start_chat_turn(next.turn.id).await?;
    let LimitResolution::Held(run) = resolved(store.resolve_limited_run(limited.id, NOW).await?)?
    else {
        anyhow::bail!("expected a hold");
    };
    assert_eq!(
        run.held_reason.as_deref(),
        Some("not resumed: the chat has another turn running")
    );
    Ok(())
}

#[tokio::test]
async fn allowed_commands_are_checked_saved_copied_and_ride_the_turn() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let commands = vec![
        "pnpm run social:x-post *".to_owned(),
        "git status".to_owned(),
    ];
    let automation = make(
        &store,
        AutomationDraft {
            allowed_commands: commands.clone(),
            ..draft(&world)
        },
    )
    .await?;
    assert_eq!(automation.draft.allowed_commands, commands);
    let copy = store.duplicate_automation(automation.id, NOW).await?;
    assert_eq!(copy.draft.allowed_commands, commands);

    // The fire writes them onto the turn, so the runner needs nothing else (D2).
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_eq!(
        store.chat_turn_allowed_commands(fired.turn.id).await?,
        commands
    );
    // A turn nobody automation has none.
    let plain = make(&store, draft(&world)).await?;
    let fired_plain = store
        .fire_automation(plain.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert!(
        store
            .chat_turn_allowed_commands(fired_plain.turn.id)
            .await?
            .is_empty()
    );

    // The continuation after a usage limit keeps them.
    limit_turn(&store, fired.chat.id, fired.turn.id, Some(reset_in(2))).await?;
    let resolution = resolved(store.resolve_limited_run(fired.run.id, NOW).await?)?;
    let LimitResolution::Resumed(resume) = resolution else {
        anyhow::bail!("expected a continuation, got {resolution:?}");
    };
    let turn_id = resume.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
    assert_eq!(store.chat_turn_allowed_commands(turn_id).await?, commands);

    // Edited, and refused when a pattern would break out of its rule.
    let edited = store
        .update_automation(
            automation.id,
            AutomationDraft {
                allowed_commands: Vec::new(),
                ..draft(&world)
            },
            NOW,
        )
        .await?;
    assert!(edited.draft.allowed_commands.is_empty());
    for bad in ["", "git status)", "bash -c *", "git a\nb", "*"] {
        let refused = store
            .update_automation(
                automation.id,
                AutomationDraft {
                    allowed_commands: vec![bad.to_owned()],
                    ..draft(&world)
                },
                NOW,
            )
            .await;
        assert!(refused.is_err(), "{bad:?}");
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_may_propose_allowed_commands_but_an_edit_needs_approval_again()
-> anyhow::Result<()> {
    use ot_api::domain::ApprovalState;
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let made = store
        .create_automation_as_agent(
            agent_new(
                AutomationDraft {
                    allowed_commands: vec!["pnpm run report".to_owned()],
                    ..draft(&world)
                },
                "k-commands",
            ),
            NOW,
        )
        .await?;
    assert_eq!(made.draft.allowed_commands, ["pnpm run report"]);
    assert_eq!(made.approval_state, ApprovalState::Pending);
    assert!(!made.enabled);

    let approved = store.approve_automation(made.id, NOW).await?;
    assert_eq!(approved.approval_state, ApprovalState::Approved);
    let changed = store
        .update_automation_as_agent(
            made.id,
            AutomationDraft {
                allowed_commands: vec!["pnpm run report".to_owned(), "git push *".to_owned()],
                ..draft(&world)
            },
            NOW,
        )
        .await?;
    assert_eq!(changed.approval_state, ApprovalState::Pending);
    assert!(!changed.enabled);
    Ok(())
}

#[tokio::test]
async fn a_completed_run_counts_the_tool_calls_the_cli_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    store.start_chat_turn(fired.turn.id).await?;
    let denied = serde_json::json!({
        "kind": "permissionDenied", "tool": "Bash", "message": "needs approval"
    });
    for _ in 0..2 {
        store
            .append_chat_event(
                fired.chat.id,
                Some(fired.turn.id),
                "permissionDenied",
                &denied,
            )
            .await?;
    }
    store
        .finish_chat_turn(fired.turn.id, TurnStatus::Completed, None, None)
        .await?;
    let run = store
        .get_automation_run(fired.run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no run"))?;
    assert_eq!(run.status, AutomationRunStatus::Completed);
    assert_eq!(run.permission_denials, 2);

    // A clean run has none.
    let clean = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    store.start_chat_turn(clean.turn.id).await?;
    store
        .finish_chat_turn(clean.turn.id, TurnStatus::Completed, None, None)
        .await?;
    let run = store.get_automation_run(clean.run.id).await?;
    assert_eq!(run.map(|r| r.permission_denials), Some(0));
    Ok(())
}

#[tokio::test]
async fn an_automation_run_never_adds_a_turn_to_an_archived_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let first = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    store.archive_chat(first.chat.id).await?;
    let turns = store.list_chat_turns(first.chat.id).await?.len();

    let second = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_ne!(
        second.chat.id, first.chat.id,
        "a new chat, as for a deleted one"
    );
    assert_eq!(store.list_chat_turns(first.chat.id).await?.len(), turns);
    Ok(())
}

#[tokio::test]
async fn saved_allowed_commands_are_rewritten_into_ots_format_on_open() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let untouched = make(&store, draft(&world)).await?;
    // Saved before OT's format, when `:*` and a `*` inside a word were accepted.
    sqlx::query("UPDATE automations SET allowed_commands = ?2 WHERE id = ?1")
        .bind(automation.id.to_string())
        .bind(r#"["git diff:*","git diff *","pnpm run social:x-post:*","git status","git log * --oneline"]"#)
        .execute(store.pool())
        .await?;
    sqlx::query("UPDATE automations SET allowed_commands = ?2 WHERE id = ?1")
        .bind(untouched.id.to_string())
        .bind(r#"["git status","ls *"]"#)
        .execute(store.pool())
        .await?;
    store.pool().close().await;

    let store = Store::open(&path).await?;
    let rewritten = store
        .get_automation(automation.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the automation is gone"))?;
    // Rewritten in order, deduplicated, and the one that cannot be rewritten dropped.
    assert_eq!(
        rewritten.draft.allowed_commands,
        ["git diff *", "pnpm run social:x-post *", "git status"]
    );
    // A user's own data change: the approval, switch and edit time are as they were.
    assert_eq!(rewritten.approval_state, automation.approval_state);
    assert_eq!(rewritten.enabled, automation.enabled);
    assert_eq!(rewritten.updated_at, automation.updated_at);
    let kept = store
        .get_automation(untouched.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the automation is gone"))?;
    assert_eq!(kept.draft.allowed_commands, ["git status", "ls *"]);
    Ok(())
}

/// Ask, in turn `turn`, before running `command` in the shell, and read the request back.
async fn ask_shell(
    store: &Store,
    turn: ot_api::domain::ChatTurnId,
    id: &str,
    command: &str,
) -> anyhow::Result<ot_api::domain::PermissionRequest> {
    store
        .record_permission_request(
            turn,
            id,
            "Bash",
            &serde_json::json!({ "command": command }),
            None,
            None,
        )
        .await?;
    store
        .get_permission_request(turn, id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("{id} was not recorded"))
}

#[tokio::test]
async fn an_automation_turn_is_allowed_what_its_automation_allows_unasked() -> anyhow::Result<()> {
    use ot_api::domain::{ChatAgentEvent, PermissionAnswer, PermissionResolvedBy};

    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            allowed_commands: vec![
                "git status".to_owned(),
                "pnpm run social:x-post *".to_owned(),
            ],
            ..draft(&world)
        },
    )
    .await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    let turn = fired.turn.id;
    store.start_chat_turn(turn).await?;

    // A match is answered at once: nothing waits, and the transcript says the automation allowed it.
    for (id, command) in [
        ("a", "pnpm run social:x-post --dry-run"),
        ("b", "pnpm run social:x-post"),
        ("c", "git status && pnpm run social:x-post"),
    ] {
        let request = ask_shell(&store, turn, id, command).await?;
        assert_eq!(request.answer, Some(PermissionAnswer::Allow), "{command}");
        assert_eq!(request.decided_by, Some(PermissionResolvedBy::Automation));
    }
    assert_eq!(store.pending_permission_request(turn).await?, None);
    let events = store.chat_events_after(fired.chat.id, 0, 200).await?;
    let by_automation = events
        .iter()
        .filter(|e| e.kind == "permissionResolved")
        .map(|e| serde_json::from_value::<ChatAgentEvent>(e.payload.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(by_automation.len(), 3);
    assert!(by_automation.iter().all(|event| matches!(
        event,
        ChatAgentEvent::PermissionResolved {
            decision: PermissionAnswer::Allow,
            by: PermissionResolvedBy::Automation,
            ..
        }
    )));

    // A non-match, a compound command with one part outside the list, a call outside the
    // thread's folders and one out of the sandbox each wait for the user, as a card.
    for (id, command) in [
        ("d", "pnpm run social:x-delete"),
        ("e", "git status && rm -rf x"),
        ("f", "git status $(rm -rf x)"),
    ] {
        let request = ask_shell(&store, turn, id, command).await?;
        assert!(request.answer.is_none(), "{command}");
    }
    store
        .record_permission_request(
            turn,
            "g",
            "Bash",
            &serde_json::json!({ "command": "git status" }),
            None,
            Some("/etc"),
        )
        .await?;
    store
        .record_permission_request(
            turn,
            "h",
            "Bash",
            &serde_json::json!({ "command": "git status", "dangerouslyDisableSandbox": true }),
            None,
            None,
        )
        .await?;
    for id in ["g", "h"] {
        let request = store.get_permission_request(turn, id).await?;
        assert!(request.is_some_and(|r| r.answer.is_none()), "{id}");
    }
    let pending = store.pending_permission_request(turn).await?;
    assert_eq!(pending.map(|r| r.request_id).as_deref(), Some("d"));
    Ok(())
}

#[tokio::test]
async fn a_follow_up_turn_is_never_allowed_by_the_automation() -> anyhow::Result<()> {
    use ot_api::domain::NewChatTurn;

    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(
        &store,
        AutomationDraft {
            destination: Destination::Chat,
            allowed_commands: vec!["git status".to_owned()],
            ..draft(&world)
        },
    )
    .await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await?;
    store.start_chat_turn(fired.turn.id).await?;
    // The automation's own turn is allowed it.
    let automation = ask_shell(&store, fired.turn.id, "r0", "git status").await?;
    assert_eq!(
        automation.decided_by,
        Some(ot_api::domain::PermissionResolvedBy::Automation)
    );
    store
        .finish_chat_turn(fired.turn.id, TurnStatus::Completed, None, None)
        .await?;

    // The user's own turn in the automation's thread asks, whatever the automation allows.
    let follow_up = store
        .append_turn(NewChatTurn {
            chat_id: fired.chat.id,
            prompt: "and now?".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(follow_up.id).await?;
    let request = ask_shell(&store, follow_up.id, "r1", "git status").await?;
    assert!(request.answer.is_none());
    Ok(())
}

/// Refuse request `id` of `turn` as the runner does when nobody answered it in time.
async fn nobody_answers(
    store: &Store,
    turn: ot_api::domain::ChatTurnId,
    id: &str,
) -> anyhow::Result<()> {
    use ot_api::domain::{PermissionAnswer, PermissionResolvedBy};

    let answer = PermissionAnswer::Deny {
        message: Some("Nobody answered".to_owned()),
    };
    store
        .answer_permission_request(turn, id, answer, PermissionResolvedBy::Unanswered)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_run_nobody_answered_counts_and_names_what_it_was_refused() -> anyhow::Result<()> {
    use ot_api::domain::{PermissionAnswer, PermissionResolvedBy, Question};

    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?;
    let (chat, turn) = (fired.chat.id, fired.turn.id);
    store.start_chat_turn(turn).await?;
    let event = async |kind: &str, payload: serde_json::Value| {
        store
            .append_chat_event(chat, Some(turn), kind, &payload)
            .await
    };
    let denied = |tool: &str| serde_json::json!({ "kind": "permissionDenied", "tool": tool, "message": "no" });
    let call = || serde_json::json!({ "kind": "toolCall", "id": "c", "name": "Bash", "input": {} });

    // Refused by otd, and reported by the CLI as well: one refusal.
    let long = format!("git fetch origin;\n  git log {}", "x".repeat(200));
    ask_shell(&store, turn, "a", &long).await?;
    nobody_answers(&store, turn, "a").await?;
    event("permissionDenied", denied("Bash")).await?;
    // Another tool's refusal and one of a later call are their own.
    ask_shell(&store, turn, "b", "gh pr list").await?;
    nobody_answers(&store, turn, "b").await?;
    event("permissionDenied", denied("Write")).await?;
    event("toolCall", call()).await?;
    event("permissionDenied", denied("Bash")).await?;
    // A question counts too; what the user refused does not.
    let question = Question {
        question: "Which branch?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    store
        .record_question(turn, "c", &[question], &serde_json::json!({}))
        .await?;
    nobody_answers(&store, turn, "c").await?;
    ask_shell(&store, turn, "d", "rm -rf x").await?;
    store
        .answer_permission_request(
            turn,
            "d",
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::User,
        )
        .await?;
    ask_shell(&store, turn, "e", "ls").await?;
    nobody_answers(&store, turn, "e").await?;

    // An empty reply, which would be quiet had nothing been refused.
    store
        .finish_chat_turn(turn, TurnStatus::Completed, None, None)
        .await?;
    let run = store
        .get_automation_run(fired.run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no run"))?;
    assert_eq!(run.status, AutomationRunStatus::Completed);
    assert!(!run.quiet);
    assert_eq!(run.permission_denials, 6);
    // The first three, each on one short line.
    assert_eq!(run.refused_commands.len(), 3);
    let first = &run.refused_commands[0];
    assert!(
        first.starts_with("git fetch origin; git log xxx") && first.ends_with('…'),
        "{first}"
    );
    assert_eq!(first.chars().count(), 100);
    assert_eq!(
        run.refused_commands[1..],
        ["gh pr list", "question: Which branch?"]
    );
    assert_eq!(run.refused_unnamed(), 3);
    // The history reads the same.
    let page = store.page_automation_runs(automation.id, None, 10).await?;
    assert_eq!(page.items, [run]);
    Ok(())
}

#[tokio::test]
async fn a_run_that_times_out_says_what_it_was_waiting_for() -> anyhow::Result<()> {
    use ot_api::domain::{NewChat, NewChatTurn, PermissionAnswer, PermissionResolvedBy};

    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let automation = make(&store, draft(&world)).await?;
    let time_out = async |ask: Option<bool>| -> anyhow::Result<ot_api::domain::AutomationRun> {
        let fired = store
            .fire_automation(automation.id, AutomationRunTrigger::RunNow, NOW, NOW)
            .await?;
        let turn = fired.turn.id;
        store.start_chat_turn(turn).await?;
        let mut asking = turn;
        if ask == Some(false) {
            // A thread the run's agent delegated to asks, and the run waits for it.
            let child = NewChat {
                id: None,
                title: "Child".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            };
            let child = store.create_child_chat(child, fired.chat.id).await?;
            let child = store
                .append_turn(NewChatTurn {
                    chat_id: child.id,
                    prompt: "go".to_owned(),
                    model: None,
                    effort: None,
                    access: ChatAccess::Supervised,
                    targets: Vec::new(),
                    enqueue: false,
                    subject: None,
                    attachments: Vec::new(),
                })
                .await?;
            store.start_chat_turn(child.id).await?;
            asking = child.id;
        }
        if ask.is_some() {
            ask_shell(&store, asking, "a", "git fetch; git log").await?;
        }
        store.time_out_automation_run(fired.run.id, 240).await?;
        if ask.is_some() {
            store
                .answer_permission_request(
                    asking,
                    "a",
                    PermissionAnswer::Deny { message: None },
                    PermissionResolvedBy::Cancel,
                )
                .await?;
        }
        store
            .finish_chat_turn(turn, TurnStatus::Cancelled, None, None)
            .await?;
        store
            .get_automation_run(fired.run.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no run"))
    };

    let waiting = "timed out after 240 minutes, waiting for permission to run `git fetch; git log`";
    for (ask, outcome) in [
        (None, "timed out after 240 minutes"),
        (Some(true), waiting),
        (Some(false), waiting),
    ] {
        let run = time_out(ask).await?;
        assert_eq!(run.status, AutomationRunStatus::Failed, "{ask:?}");
        assert_eq!(run.outcome.as_deref(), Some(outcome), "{ask:?}");
    }
    Ok(())
}
