//! Schedules and their runs against a real SQLite file (plan 9be2c046).

use ot_api::domain::{
    ChatAccess, ChatRunOutcome, CheckoutKind, Destination, IntervalUnit, MisfirePolicy,
    NewCheckout, NewRepository, NewSchedule, Schedule, ScheduleDraft, ScheduleRunStatus,
    ScheduleRunTrigger, ScheduleSpec, TurnStatus, UnixMillis, Weekday, Workspace,
};
use ot_api::domain::{CheckoutId, RepositoryId};
use ot_schedule::ScheduleError;
use ot_store::{CHAT_TURN_JOB, Change, Refusal, Store, StoreError};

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

fn draft(world: &World) -> ScheduleDraft {
    ScheduleDraft {
        name: "Triage".to_owned(),
        prompt: "Look at the open issues".to_owned(),
        driver: "claude".to_owned(),
        model: Some("sonnet".to_owned()),
        effort: None,
        access: ChatAccess::AutoAcceptEdits,
        destination: Destination::NewChat,
        workspace: Workspace::Checkout {
            repository_id: world.repository,
            checkout_id: world.checkout,
        },
        spec: ScheduleSpec::AtTime {
            time: "09:00".to_owned(),
            weekdays: Weekday::WEEKDAYS.to_vec(),
        },
        timezone: "UTC".to_owned(),
        misfire: MisfirePolicy::RunOnce,
        timeout_minutes: 15,
    }
}

fn new(draft: ScheduleDraft) -> NewSchedule {
    NewSchedule {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
    }
}

fn every_30_minutes(world: &World) -> ScheduleDraft {
    ScheduleDraft {
        spec: ScheduleSpec::Interval {
            every: 30,
            unit: IntervalUnit::Minutes,
        },
        ..draft(world)
    }
}

async fn make(store: &Store, draft: ScheduleDraft) -> anyhow::Result<Schedule> {
    Ok(store.create_schedule(new(draft), NOW).await?)
}

fn refused(err: &StoreError) -> Option<&ScheduleError> {
    match err {
        StoreError::Refused(Refusal::Schedule(err)) => Some(err),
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
        .create_schedule(
            NewSchedule {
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
        store.get_schedule(weekdays.id).await?,
        Some(weekdays.clone())
    );
    let events = store.changes_after(start, 10).await?;
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].change, Change::ScheduleChanged(weekdays.id));
    Ok(())
}

#[tokio::test]
async fn create_refuses_what_cannot_work() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;

    let mut blank = draft(&world);
    blank.name = " ".to_owned();
    let err = store.create_schedule(new(blank), NOW).await.unwrap_err();
    assert_eq!(refused(&err), Some(&ScheduleError::EmptyName));

    let mut chat_in_worktree = draft(&world);
    chat_in_worktree.destination = Destination::Chat;
    chat_in_worktree.workspace = Workspace::NewWorktree {
        repository_id: world.repository,
        base_branch: None,
    };
    let err = store
        .create_schedule(new(chat_in_worktree), NOW)
        .await
        .unwrap_err();
    assert_eq!(refused(&err), Some(&ScheduleError::ChatNeedsCheckout));

    let ghost = RepositoryId::new_v7();
    let mut unknown_repo = draft(&world);
    unknown_repo.workspace = Workspace::NewWorktree {
        repository_id: ghost,
        base_branch: None,
    };
    let err = store
        .create_schedule(new(unknown_repo), NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&ScheduleError::UnknownRepository(ghost))
    );

    let missing = CheckoutId::new_v7();
    let mut unknown_checkout = draft(&world);
    unknown_checkout.workspace = Workspace::Checkout {
        repository_id: world.repository,
        checkout_id: missing,
    };
    let err = store
        .create_schedule(new(unknown_checkout), NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&ScheduleError::UnknownCheckout(missing))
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
    let err = store.create_schedule(new(foreign), NOW).await.unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&ScheduleError::CheckoutNotInRepository {
            repository_id: other.id,
            checkout_id: world.checkout
        })
    );
    assert!(store.list_schedules().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn update_resets_the_anchor_and_recomputes() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, every_30_minutes(&world)).await?;

    let later = UnixMillis(NOW.0 + 10 * MINUTE);
    let mut edit = every_30_minutes(&world);
    edit.name = "Renamed".to_owned();
    let edited = store.update_schedule(schedule.id, edit, later).await?;
    assert_eq!(edited.draft.name, "Renamed");
    assert_eq!(edited.anchor_at, later);
    assert_eq!(edited.next_fire_at, Some(UnixMillis(later.0 + 30 * MINUTE)));
    assert_eq!(edited.created_at, NOW);

    // An edit that breaks a rule changes nothing.
    let mut bad = every_30_minutes(&world);
    bad.timeout_minutes = 0;
    let err = store
        .update_schedule(schedule.id, bad, later)
        .await
        .unwrap_err();
    assert!(matches!(
        refused(&err),
        Some(ScheduleError::BadTimeout { .. })
    ));
    assert_eq!(store.get_schedule(schedule.id).await?, Some(edited));
    Ok(())
}

#[tokio::test]
async fn enabling_and_disabling() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, every_30_minutes(&world)).await?;

    let off = store.set_schedule_enabled(schedule.id, false, NOW).await?;
    assert_eq!((off.enabled, off.next_fire_at), (false, None));
    assert!(store.due_schedules(UnixMillis(i64::MAX)).await?.is_empty());
    assert_eq!(store.earliest_next_fire().await?, None);

    let later = UnixMillis(NOW.0 + 90 * MINUTE);
    let on = store.set_schedule_enabled(schedule.id, true, later).await?;
    assert_eq!(on.anchor_at, later);
    assert_eq!(on.next_fire_at, Some(UnixMillis(later.0 + 30 * MINUTE)));

    // A one-off in the past cannot be switched back on.
    let once = make(
        &store,
        ScheduleDraft {
            spec: ScheduleSpec::Once {
                at: "2026-12-03T14:00".to_owned(),
            },
            ..draft(&world)
        },
    )
    .await?;
    assert_eq!(once.next_fire_at, Some(UnixMillis(1_796_306_400_000)));
    let after = UnixMillis(1_796_306_400_000 + MINUTE);
    store.set_schedule_enabled(once.id, false, NOW).await?;
    let err = store
        .set_schedule_enabled(once.id, true, after)
        .await
        .unwrap_err();
    assert_eq!(refused(&err), Some(&ScheduleError::OnceInPast));
    Ok(())
}

#[tokio::test]
async fn duplicate_is_disabled_and_named_copy() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, draft(&world)).await?;

    let copy = store.duplicate_schedule(schedule.id, NOW).await?;
    assert_ne!(copy.id, schedule.id);
    assert_eq!(copy.draft.name, "Triage (copy)");
    assert!(!copy.enabled && copy.next_fire_at.is_none() && copy.chat_id.is_none());
    assert_eq!(
        ScheduleDraft {
            name: "Triage".to_owned(),
            ..copy.draft
        },
        schedule.draft
    );
    Ok(())
}

#[tokio::test]
async fn delete_is_soft_and_stops_firing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, every_30_minutes(&world)).await?;
    let start = store.latest_event_id().await?;

    let deleted = store.delete_schedule(schedule.id, NOW).await?;
    assert_eq!(deleted.deleted_at, Some(NOW));
    assert!(store.list_schedules().await?.is_empty());
    assert!(store.due_schedules(UnixMillis(i64::MAX)).await?.is_empty());
    assert_eq!(
        store.get_schedule(schedule.id).await?.map(|s| s.deleted_at),
        Some(Some(NOW))
    );
    let events = store.changes_after(start, 10).await?;
    assert_eq!(events[0].change, Change::ScheduleDeleted(schedule.id));
    // Gone for every write.
    assert!(matches!(
        store.set_schedule_enabled(schedule.id, true, NOW).await,
        Err(StoreError::NotFound("schedule"))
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
    assert!(store.due_schedules(NOW).await?.is_empty());
    let due = store.due_schedules(UnixMillis(NOW.0 + 30 * MINUTE)).await?;
    assert_eq!(due.iter().map(|s| s.id).collect::<Vec<_>>(), vec![soon.id]);
    let both = store.due_schedules(WED_NINE).await?;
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
    let schedule = make(&store, every_30_minutes(&world)).await?;
    let fire_at = schedule.next_fire_at.unwrap_or(NOW);
    let start = store.latest_event_id().await?;

    let fired = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, fire_at, fire_at)
        .await?;

    assert_eq!(fired.run.status, ScheduleRunStatus::Queued);
    assert_eq!(fired.run.trigger, ScheduleRunTrigger::Schedule);
    assert_eq!(fired.run.scheduled_for, fire_at);
    assert_eq!(fired.run.chat_id, Some(fired.chat.id));
    assert_eq!(fired.run.turn_id, Some(fired.turn.id));
    assert_eq!(fired.run.checkout_id, Some(world.checkout));
    assert_eq!(
        fired.run.checkout_path.as_deref(),
        Some(world.checkout_path.as_str())
    );
    assert_eq!(fired.chat.schedule_id, Some(schedule.id));
    assert_eq!(fired.chat.targets, vec![world.checkout]);
    assert!(fired.chat.title.starts_with("Triage · 2026-12-01 "));
    assert_eq!(fired.turn.prompt, "Look at the open issues");
    assert_eq!(fired.turn.access, ChatAccess::AutoAcceptEdits);
    assert_eq!(fired.turn.status, TurnStatus::Queued);
    assert!(fired.turn.job_id.is_some());
    assert_eq!(store.chat_turn_worktree(fired.turn.id).await?, None);

    let kinds: Vec<String> = sqlx_jobs(&store).await?;
    assert_eq!(kinds, vec![CHAT_TURN_JOB.to_owned()]);

    let after = store
        .get_schedule(schedule.id)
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
            Change::ScheduleChanged(schedule.id),
            Change::ScheduleRunChanged(schedule.id)
        ]
    );
    // The chat is in the chat history too.
    assert_eq!(
        store.list_chat_turns(fired.chat.id).await?,
        vec![fired.turn.clone()]
    );

    // A second fire is a second chat.
    let again = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::CatchUp, fire_at, fire_at)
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
async fn a_once_schedule_disables_itself_and_run_now_leaves_the_clock() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let once = make(
        &store,
        ScheduleDraft {
            spec: ScheduleSpec::Once {
                at: "2026-12-03T14:00".to_owned(),
            },
            ..draft(&world)
        },
    )
    .await?;
    let at = once.next_fire_at.unwrap_or(NOW);

    // Run now first: the scheduled fire is still ahead.
    let manual = store
        .fire_schedule(once.id, ScheduleRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_eq!(manual.run.trigger, ScheduleRunTrigger::RunNow);
    let kept = store.get_schedule(once.id).await?;
    assert_eq!(
        kept.map(|s| (s.next_fire_at, s.last_fired_at, s.enabled)),
        Some((Some(at), Some(NOW), true))
    );

    store
        .fire_schedule(once.id, ScheduleRunTrigger::Schedule, at, at)
        .await?;
    let done = store.get_schedule(once.id).await?;
    assert_eq!(
        done.map(|s| (s.next_fire_at, s.enabled)),
        Some((None, false))
    );
    Ok(())
}

#[tokio::test]
async fn a_continuing_chat_is_reused_and_queues_behind_a_running_turn() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(
        &store,
        ScheduleDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;

    let first = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_eq!(first.chat.title, "Triage");
    assert_eq!(
        store
            .get_schedule(schedule.id)
            .await?
            .and_then(|s| s.chat_id),
        Some(first.chat.id)
    );
    assert_eq!(first.turn.seq, 1);

    // The turn starts: its run is RUNNING.
    store.start_chat_turn(first.turn.id).await?;
    let running = store.get_schedule_run(first.run.id).await?;
    assert_eq!(
        running.as_ref().map(|r| r.status),
        Some(ScheduleRunStatus::Running)
    );
    assert!(running.and_then(|r| r.started_at).is_some());

    // A fire while it runs is a turn in the same chat, queued without a job.
    let second = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert_eq!(second.chat.id, first.chat.id);
    assert_eq!(second.turn.seq, 2);
    assert!(second.turn.job_id.is_none());
    assert_eq!(second.run.status, ScheduleRunStatus::Queued);

    // Finishing the first settles its run in the same step; the queued one is untouched.
    store
        .finish_chat_turn(first.turn.id, TurnStatus::Completed, None, Some(0.5))
        .await?;
    let settled = store.get_schedule_run(first.run.id).await?;
    assert_eq!(
        settled.as_ref().map(|r| r.status),
        Some(ScheduleRunStatus::Completed)
    );
    assert!(settled.and_then(|r| r.finished_at).is_some());
    assert_eq!(
        store
            .get_schedule_run(second.run.id)
            .await?
            .map(|r| r.status),
        Some(ScheduleRunStatus::Queued)
    );

    // The user deletes the schedule's chat: the next fire makes a new one.
    store.delete_chat(first.chat.id).await?;
    let third = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_ne!(third.chat.id, first.chat.id);
    assert_eq!(
        store
            .get_schedule(schedule.id)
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
    let schedule = make(
        &store,
        ScheduleDraft {
            access: ChatAccess::FullAccess,
            workspace: Workspace::NewWorktree {
                repository_id: world.repository,
                base_branch: Some("develop".to_owned()),
            },
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let fired = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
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
    assert_eq!(request.branch, "schedule/triage/20261201-1200");

    // The runner records the worktree once it exists.
    let run = store
        .set_schedule_run_checkout(fired.run.id, world.checkout, "/work/apex-wt")
        .await?;
    assert_eq!(run.checkout_id, Some(world.checkout));
    assert_eq!(run.checkout_path.as_deref(), Some("/work/apex-wt"));
    Ok(())
}

#[tokio::test]
async fn the_access_cap_is_checked_again_at_fire() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, every_30_minutes(&world)).await?;
    // A hand edit the save-time check never saw.
    sqlx::query("UPDATE schedules SET access = 'fullAccess' WHERE id = ?1")
        .bind(schedule.id.to_string())
        .execute(store.pool())
        .await?;
    let err = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&ScheduleError::FullAccessNeedsNewWorktree)
    );
    assert!(
        store
            .page_schedule_runs(schedule.id, None, 10)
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
    let schedule = make(
        &store,
        ScheduleDraft {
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
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await
        .unwrap_err();
    assert_eq!(
        refused(&err),
        Some(&ScheduleError::UnknownCheckout(worktree.id))
    );
    Ok(())
}

#[tokio::test]
async fn skipping_records_one_run_and_moves_on() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(&store, every_30_minutes(&world)).await?;
    let late = UnixMillis(NOW.0 + 5 * 60 * MINUTE);

    let run = store
        .record_skipped(
            schedule.id,
            schedule.next_fire_at.unwrap_or(NOW),
            "missed while the Mac slept",
            late,
        )
        .await?;
    assert_eq!(run.status, ScheduleRunStatus::Skipped);
    assert_eq!(run.outcome.as_deref(), Some("missed while the Mac slept"));
    assert!(run.chat_id.is_none() && run.turn_id.is_none());
    assert_eq!(run.finished_at, Some(late));

    // The next fire is the first one after `late`, on the interval's grid (anchor NOW).
    let next = store
        .get_schedule(schedule.id)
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
    let schedule = make(&store, every_30_minutes(&world)).await?;
    let fire = |n: i64| {
        let store = store.clone();
        async move {
            store
                .fire_schedule(
                    schedule.id,
                    ScheduleRunTrigger::RunNow,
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
    let run = store.get_schedule_run(failed.run.id).await?;
    assert_eq!(
        run.as_ref().map(|r| r.status),
        Some(ScheduleRunStatus::Failed)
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
    let run = store.get_schedule_run(limited.run.id).await?;
    let run = run.ok_or_else(|| anyhow::anyhow!("no run"))?;
    assert_eq!(run.status, ScheduleRunStatus::UsageLimited);
    assert_eq!(run.usage_limit_window.as_deref(), Some("five_hour"));
    assert_eq!(run.usage_limit_resets_at, Some(1_796_140_000));

    // Cancelled before it started.
    let cancelled = fire(3).await?;
    store.request_chat_cancel(cancelled.chat.id).await?;
    assert_eq!(
        store
            .get_schedule_run(cancelled.run.id)
            .await?
            .map(|r| r.status),
        Some(ScheduleRunStatus::Cancelled)
    );
    Ok(())
}

#[tokio::test]
async fn removing_a_queued_scheduled_turn_cancels_its_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let world = world(&store).await?;
    let schedule = make(
        &store,
        ScheduleDraft {
            destination: Destination::Chat,
            ..every_30_minutes(&world)
        },
    )
    .await?;
    let first = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await?;
    store.start_chat_turn(first.turn.id).await?;
    let second = store
        .fire_schedule(schedule.id, ScheduleRunTrigger::RunNow, NOW, NOW)
        .await?;
    assert!(second.turn.job_id.is_none());

    store.remove_queued_turn(second.turn.id).await?;
    let run = store.get_schedule_run(second.run.id).await?;
    assert_eq!(
        run.as_ref().map(|r| r.status),
        Some(ScheduleRunStatus::Cancelled)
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
    assert_eq!(store.open_schedule_run(a.id).await?, None);

    let run_a = store
        .fire_schedule(a.id, ScheduleRunTrigger::Schedule, NOW, NOW)
        .await?;
    assert_eq!(
        store.open_schedule_run(a.id).await?.map(|r| r.id),
        Some(run_a.run.id)
    );
    assert_eq!(store.open_schedule_run(b.id).await?, None);

    // Another schedule asking about the checkout sees a's run; a itself does not.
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
    assert_eq!(store.open_schedule_runs().await?.len(), 1);

    // Settled, it no longer counts.
    store.start_chat_turn(run_a.turn.id).await?;
    store
        .finish_chat_turn(run_a.turn.id, TurnStatus::Completed, None, None)
        .await?;
    assert_eq!(store.open_schedule_run(a.id).await?, None);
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
    let schedule = make(&store, every_30_minutes(&world)).await?;
    let mut ids = Vec::new();
    for n in 0..5 {
        let at = UnixMillis(NOW.0 + n * MINUTE);
        ids.push(
            store
                .record_skipped(schedule.id, at, "skipped", at)
                .await?
                .id,
        );
    }

    let first = store.page_schedule_runs(schedule.id, None, 2).await?;
    assert_eq!(
        first.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[4], ids[3]]
    );
    let second = store.page_schedule_runs(schedule.id, first.next, 2).await?;
    assert_eq!(
        second.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[2], ids[1]]
    );
    let last = store
        .page_schedule_runs(schedule.id, second.next, 2)
        .await?;
    assert_eq!(
        last.items.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[0]]
    );
    assert_eq!(last.next, None);
    Ok(())
}
