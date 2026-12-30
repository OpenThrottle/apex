//! Scheduled runs headless (plan 9be2c046): the driver over the in-memory daemon, through the
//! list, a schedule's detail with its runs, Run now, Duplicate, Delete, the editor with its
//! inline field errors and preview, and the chat sidebar's "Scheduled" marker.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, Intent, ScheduleDetailView, ScheduleEditorView, ScheduleExample,
    ScheduleKind, ScheduledInput, ScheduledTab, ScheduledView, ScreenView, Tab,
};

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        timezone: "Europe/London".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        cache_dir: None,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

fn quick() -> MemoryDaemon {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(5));
    daemon
}

fn list(view: &AppView) -> Option<&ScheduledView> {
    match &view.screen {
        ScreenView::Scheduled { view } => Some(view),
        _ => None,
    }
}

fn detail(view: &AppView) -> Option<&ScheduleDetailView> {
    match &view.screen {
        ScreenView::ScheduleDetail { view, .. } => Some(view),
        _ => None,
    }
}

/// The list drawn beside a schedule's detail.
fn beside(view: &AppView) -> Option<&ScheduledView> {
    match &view.screen {
        ScreenView::ScheduleDetail { list, .. } => Some(list),
        _ => None,
    }
}

fn editor(view: &AppView) -> Option<&ScheduleEditorView> {
    match &view.screen {
        ScreenView::ScheduleEditor { view, .. } => Some(view),
        _ => None,
    }
}

fn row_id(view: &AppView, name: &str) -> anyhow::Result<String> {
    list(view)
        .and_then(|l| l.rows.iter().find(|r| r.name == name))
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no schedule {name}"))
}

async fn open_list(controller: &Controller, frames: &Frames) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenTab {
        tab: Tab::Scheduled,
    });
    frames
        .until("the schedules", |v| {
            v.tab == Tab::Scheduled && list(v).is_some_and(|l| l.rows.len() == 5)
        })
        .await
}

#[tokio::test]
async fn the_list_says_when_each_schedule_runs_and_how_its_last_run_went() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let schedules = list(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert!(schedules.can_create);
    assert_eq!(schedules.enabled_count, 3);
    let find = |name: &str| schedules.rows.iter().find(|r| r.name == name);
    let digest = find("Daily digest").ok_or_else(|| anyhow::anyhow!("digest"))?;
    assert_eq!(digest.schedule_label, "Weekdays at 09:00");
    assert!(digest.next_run_label.starts_with("Next run in "));
    assert_eq!(
        digest.last_run.as_ref().map(|r| r.status_label.as_str()),
        Some("Completed")
    );
    assert_eq!(
        find("Dependency check").map(|r| r.schedule_label.as_str()),
        Some("Every 6 hours")
    );
    // The demo's once schedule is two days out, so only its shape is fixed.
    let once = find("Release notes").ok_or_else(|| anyhow::anyhow!("once"))?;
    assert!(
        once.schedule_label.starts_with("Once on "),
        "{}",
        once.schedule_label
    );
    assert!(
        once.schedule_label.ends_with(" at 14:00"),
        "{}",
        once.schedule_label
    );
    assert!(once.next_run_label.ends_with(" d") || once.next_run_label.ends_with(" h"));
    let imported = find("Nightly sweep (v1)").ok_or_else(|| anyhow::anyhow!("imported"))?;
    assert!(!imported.enabled);
    assert_eq!(imported.imported_cron.as_deref(), Some("0 3 1 * *"));
    assert_eq!(imported.next_run_label, "Disabled");

    // The toggle is live: the daemon's answer and its stream both land.
    let id = row_id(&view, "Dependency check")?;
    controller.intent(Intent::SetScheduleEnabled {
        schedule_id: id.clone(),
        enabled: false,
    });
    frames
        .until("disabled", |v| {
            list(v).is_some_and(|l| {
                l.rows
                    .iter()
                    .any(|r| r.id == id && !r.enabled && !r.toggling)
            })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_list_filters_by_tab_and_a_rows_menu_runs_it_now() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Dependency check")?;
    controller.intent(Intent::Scheduled {
        input: ScheduledInput::SetTab {
            tab: ScheduledTab::Paused,
        },
    });
    let paused = frames
        .until("the Paused tab", |v| {
            list(v).is_some_and(|l| l.tab == ScheduledTab::Paused)
        })
        .await?;
    let paused = list(&paused).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert!(paused.rows.iter().all(|r| !r.enabled));
    assert_eq!(paused.tabs[3].count, Some(paused.rows.len() as u32));

    controller.intent(Intent::Scheduled {
        input: ScheduledInput::SetTab {
            tab: ScheduledTab::All,
        },
    });
    let all = frames
        .until("the All tab", |v| {
            list(v).is_some_and(|l| l.tab == ScheduledTab::All)
        })
        .await?;
    let never_ran = list(&all)
        .and_then(|l| l.rows.iter().find(|r| r.id == id))
        .is_some_and(|r| r.last_run.is_none() && r.menu[1].label == "Run now");
    assert!(never_ran, "the demo's dependency check has not run yet");
    controller.intent(Intent::Scheduled {
        input: ScheduledInput::RunNow {
            schedule_id: id.clone(),
        },
    });
    frames
        .until("a run started from the row", |v| {
            list(v).is_some_and(|l| {
                l.rows
                    .iter()
                    .any(|r| r.id == id && r.last_run.is_some() && r.menu[1].enabled())
            })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_detail_shows_runs_that_open_their_chats_and_run_now_adds_one() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Daily digest")?;
    controller.intent(Intent::OpenSchedule {
        schedule_id: id.clone(),
    });
    let view = frames
        .until("the detail with its runs", |v| {
            detail(v)
                .is_some_and(|d| d.runs.len() == 4 && d.runs.iter().any(|r| r.cost_label.is_some()))
        })
        .await?;
    let d = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert_eq!(d.name, "Daily digest");
    assert_eq!(d.description, "Weekdays at 09:00 (Europe/London)");
    assert_eq!(d.workspace_label, "New worktree each run");
    assert_eq!(
        d.workspace_detail.as_deref(),
        Some("from origin/main (latest)")
    );
    assert_eq!(d.repository_name, "apex");
    assert_eq!(d.runs_on, "Runs on this Mac");
    assert!(d.can_run_now && d.can_edit && d.can_duplicate && d.can_delete);
    // The shell's route toolbar is the detail's: Scheduled / name, with Run now as the primary.
    let toolbar = view
        .toolbar
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("toolbar"))?;
    assert_eq!(toolbar, &d.toolbar);
    assert_eq!(
        toolbar.breadcrumb.as_ref().map(|b| b.current.as_str()),
        Some("Daily digest")
    );
    let skipped = d
        .runs
        .iter()
        .find(|r| r.status_label == "Skipped")
        .ok_or_else(|| anyhow::anyhow!("skipped run"))?;
    assert_eq!(
        skipped.reason.as_deref(),
        Some("missed while the Mac slept or otd was off")
    );
    assert!(!skipped.can_open_chat);
    assert!(
        d.runs
            .iter()
            .any(|r| r.can_open_chat && r.chat_id.is_some())
    );

    controller.intent(Intent::RunScheduleNow);
    let view = frames
        .until("a fifth run", |v| {
            detail(v).is_some_and(|d| d.runs.len() == 5)
        })
        .await?;
    let newest = &detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?.runs[0];
    assert_eq!(newest.trigger_label, "Run now");
    // The run settles on its own.
    frames
        .until("it completes", |v| {
            detail(v).is_some_and(|d| d.runs[0].status_label == "Completed")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_list_beside_a_detail_is_live_even_when_the_detail_opened_first() -> anyhow::Result<()>
{
    let daemon = quick();
    // One session learns an id; a fresh one opens that schedule without ever showing the list.
    let (first, first_frames) = start(&daemon);
    let id = row_id(
        &*open_list(&first, &first_frames).await?,
        "Dependency check",
    )?;
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenSchedule {
        schedule_id: id.clone(),
    });
    frames
        .until("the list beside the detail", |v| {
            detail(v).is_some_and(|d| d.name == "Dependency check")
                && beside(v).is_some_and(|l| l.rows.len() == 5)
        })
        .await?;

    // A toggle in the detail shows in the list beside it, with no trip back.
    controller.intent(Intent::SetScheduleEnabled {
        schedule_id: id.clone(),
        enabled: false,
    });
    frames
        .until("the list follows the detail's toggle", |v| {
            beside(v).is_some_and(|l| l.rows.iter().any(|r| r.id == id && !r.enabled))
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_schedule_an_agent_made_is_marked_and_the_user_approves_it() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let schedules = list(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    let row = schedules
        .rows
        .iter()
        .find(|r| r.name == "Triage new issues")
        .ok_or_else(|| anyhow::anyhow!("the agent's schedule"))?;
    assert!(row.approval_pending && !row.enabled && !row.can_toggle);
    assert_eq!(row.next_run_label, "Waiting for your approval");
    assert!(
        schedules
            .rows
            .iter()
            .filter(|r| r.name != "Triage new issues")
            .all(|r| !r.approval_pending)
    );

    let id = row.id.clone();
    controller.intent(Intent::OpenSchedule { schedule_id: id });
    let view = frames
        .until("the pending detail", |v| {
            detail(v).is_some_and(|d| d.name == "Triage new issues" && d.approval_pending)
        })
        .await?;
    let d = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(d.can_approve && !d.can_run_now && !d.can_toggle);
    assert_eq!(d.created_by_label.as_deref(), Some("Created by an agent"));

    controller.intent(Intent::ApproveSchedule);
    let view = frames
        .until("approved", |v| {
            detail(v).is_some_and(|d| !d.approval_pending && d.enabled)
        })
        .await?;
    let d = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(d.can_run_now && d.can_toggle && !d.can_approve);
    assert!(
        d.next_run_label.starts_with("Next run"),
        "{}",
        d.next_run_label
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_opens_a_disabled_copy_and_delete_asks_first() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Release notes")?;
    controller.intent(Intent::OpenSchedule { schedule_id: id });
    frames
        .until("the detail", |v| {
            detail(v).is_some_and(|d| d.name == "Release notes" && d.can_duplicate)
        })
        .await?;
    controller.intent(Intent::DuplicateSchedule);
    let view = frames
        .until("the copy", |v| {
            detail(v).is_some_and(|d| d.name == "Release notes (copy)")
        })
        .await?;
    let copy = detail(&view).ok_or_else(|| anyhow::anyhow!("copy"))?;
    assert!(!copy.enabled, "a copy is created disabled");
    assert!(view.can_go_back);

    // Delete asks, then goes back to where it came from, without the schedule.
    controller.intent(Intent::DeleteSchedule);
    frames
        .until("the confirmation", |v| {
            detail(v).is_some_and(|d| d.confirming_delete)
        })
        .await?;
    controller.intent(Intent::CancelDeleteSchedule);
    frames
        .until("cancelled", |v| {
            detail(v).is_some_and(|d| !d.confirming_delete)
        })
        .await?;
    controller.intent(Intent::DeleteSchedule);
    controller.intent(Intent::ConfirmDeleteSchedule);
    let view = frames
        .until("back on a detail without the copy", |v| {
            detail(v).is_some_and(|d| d.name == "Release notes")
        })
        .await?;
    assert!(daemon.schedules_named("Release notes (copy)").is_empty());
    controller.intent(Intent::Back);
    let view2 = frames
        .until("the list without the copy", |v| {
            list(v).is_some_and(|l| l.rows.len() == 5)
        })
        .await?;
    assert!(list(&view2).is_some_and(|l| l.rows.iter().all(|r| r.name != "Release notes (copy)")));
    drop(view);
    Ok(())
}

async fn open_editor(
    controller: &Controller,
    frames: &Frames,
    schedule_id: Option<String>,
) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenScheduleEditor { schedule_id });
    frames
        .until("the editor, ready", |v| {
            editor(v)
                .is_some_and(|e| e.ready && !e.repositories.is_empty() && !e.preview.is_empty())
        })
        .await
}

#[tokio::test]
async fn an_example_opens_the_editor_prefilled_and_saves_nothing_until_saved() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    open_list(&controller, &frames).await?;
    let example = ScheduleExample::DependencyCheck;
    controller.intent(Intent::OpenScheduleExample { example });
    let view = frames
        .until("the prefilled editor", |v| {
            editor(v).is_some_and(|e| e.ready && !e.preview.is_empty())
        })
        .await?;
    let e = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert!(e.is_new && e.schedule_id.is_none());
    assert_eq!(e.name, example.name());
    assert_eq!(e.prompt, example.prompt());
    assert_eq!(e.kind, ScheduleKind::AtTime);
    assert_eq!(
        e.preview_description.as_deref(),
        Some("Mondays at 10:00 (Europe/London)")
    );

    // Leaving without saving creates nothing.
    controller.intent(Intent::Back);
    let view = frames
        .until("back on the list", |v| list(v).is_some())
        .await?;
    assert_eq!(list(&view).map(|l| l.rows.len()), Some(5));
    Ok(())
}

#[tokio::test]
async fn the_editor_creates_a_schedule_with_a_preview_and_inline_errors() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    open_list(&controller, &frames).await?;
    let view = open_editor(&controller, &frames, None).await?;
    let e = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert!(e.is_new && !e.can_save);
    assert_eq!(e.timezone, "Europe/London");
    assert_eq!(e.preview.len(), 5, "the next five fires");
    assert_eq!(
        e.preview_description.as_deref(),
        Some("Weekdays at 09:00 (Europe/London)")
    );
    assert_eq!(e.runs_on, "Runs on this Mac");
    let apex = e
        .repositories
        .iter()
        .find(|r| r.name == "apex")
        .ok_or_else(|| anyhow::anyhow!("apex"))?
        .id
        .clone();

    controller.intent(Intent::SetScheduleName {
        name: "Stale branches".to_owned(),
    });
    controller.intent(Intent::SetSchedulePrompt {
        prompt: "List branches with no commits in 30 days".to_owned(),
    });
    controller.intent(Intent::SetScheduleRepository {
        repository_id: apex,
    });
    // A timing the daemon refuses shows beside the timing, with no preview.
    controller.intent(Intent::SetScheduleKind {
        kind: ScheduleKind::Interval,
    });
    controller.intent(Intent::SetScheduleInterval {
        every: "2".to_owned(),
    });
    let view = frames
        .until("the spec error", |v| {
            editor(v).is_some_and(|e| {
                e.spec_error.as_deref() == Some("an interval is at least 5 minutes")
            })
        })
        .await?;
    assert!(editor(&view).is_some_and(|e| e.preview.is_empty()));
    controller.intent(Intent::SetScheduleInterval {
        every: "45".to_owned(),
    });
    frames
        .until("a preview again", |v| {
            editor(v).is_some_and(|e| e.spec_error.is_none() && e.preview.len() == 5 && e.can_save)
        })
        .await?;

    // The daemon refuses the base branch at save: beside the field, not a banner.
    controller.intent(Intent::SetScheduleBaseBranch {
        branch: "missing".to_owned(),
    });
    controller.intent(Intent::SaveSchedule);
    let view = frames
        .until("the field error", |v| {
            editor(v).is_some_and(|e| e.base_branch_error.is_some() && !e.saving)
        })
        .await?;
    let e = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert_eq!(
        e.base_branch_error.as_deref(),
        Some("no branch named missing")
    );
    assert_eq!(e.banner, None);

    controller.intent(Intent::SetScheduleBaseBranch {
        branch: String::new(),
    });
    controller.intent(Intent::SaveSchedule);
    // A new schedule opens on its own detail.
    let view = frames
        .until("the new schedule's detail", |v| {
            detail(v).is_some_and(|d| d.name == "Stale branches")
        })
        .await?;
    assert_eq!(
        detail(&view).map(|d| d.description.as_str()),
        Some("Every 45 minutes")
    );
    assert_eq!(daemon.schedules_named("Stale branches").len(), 1);
    Ok(())
}

#[tokio::test]
async fn editing_changes_a_schedule_and_the_access_cap_follows_the_workspace() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Dependency check")?;
    controller.intent(Intent::OpenSchedule {
        schedule_id: id.clone(),
    });
    frames
        .until("the detail", |v| detail(v).is_some_and(|d| d.can_edit))
        .await?;
    let view = open_editor(&controller, &frames, Some(id.clone())).await?;
    let e = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert!(!e.is_new);
    assert_eq!(e.name, "Dependency check");
    assert_eq!(
        e.save_disabled_reason.as_deref(),
        Some("No changes to save")
    );
    // "Continue one chat": the new worktree is disabled, and full access is capped.
    let new_worktree = e
        .workspaces
        .first()
        .ok_or_else(|| anyhow::anyhow!("workspaces"))?;
    assert!(!new_worktree.can_select && new_worktree.disabled_reason.is_some());
    assert!(
        e.access_modes
            .iter()
            .any(|a| a.access == ot_app_core::domain::ChatAccess::FullAccess && !a.can_select)
    );

    controller.intent(Intent::SetScheduleName {
        name: "Dependency audit".to_owned(),
    });
    controller.intent(Intent::SaveSchedule);
    // An edit goes back to the detail it came from, which reloads with the new name.
    frames
        .until("the renamed detail", |v| {
            detail(v).is_some_and(|d| d.name == "Dependency audit")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_schedule_pinned_to_a_deleted_checkout_shows_it_missing_and_cannot_save()
-> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Dependency check")?;
    let item = daemon
        .schedule_ids()
        .into_iter()
        .filter_map(|i| daemon.schedule_now(i))
        .find(|i| i.schedule.id.to_string() == id)
        .ok_or_else(|| anyhow::anyhow!("schedule"))?;
    let ot_app_core::domain::Workspace::Checkout { checkout_id, .. } =
        item.schedule.draft.workspace
    else {
        anyhow::bail!("the demo schedule is pinned to a checkout");
    };
    daemon.remove_checkout(checkout_id);
    let view = open_editor(&controller, &frames, Some(id)).await?;
    let e = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    let selected: Vec<_> = e.workspaces.iter().filter(|w| w.selected).collect();
    let [missing] = selected.as_slice() else {
        anyhow::bail!("only the missing choice is selected: {selected:?}");
    };
    assert_eq!(missing.label, "Missing checkout");
    assert!(!missing.can_select);
    assert!(e.workspace_error.is_some());
    assert!(!e.can_save);
    Ok(())
}

#[tokio::test]
async fn chats_a_schedule_made_carry_a_scheduled_marker() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    // With the schedules loaded, the marker names the schedule.
    open_list(&controller, &frames).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("scheduled chats", |v| match &v.screen {
            ScreenView::ChatList { view, .. } => view
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .any(|r| r.scheduled),
            _ => false,
        })
        .await?;
    let ScreenView::ChatList { view, .. } = &view.screen else {
        anyhow::bail!("chat list");
    };
    let rows: Vec<_> = view
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .filter(|r| r.scheduled)
        .collect();
    assert!(rows.iter().all(|r| r.schedule_id.is_some()));
    let names: Vec<Option<&str>> = rows.iter().map(|r| r.schedule_name.as_deref()).collect();
    // Three finished runs of the digest, and the release notes run waiting on a prompt.
    assert_eq!(
        names.iter().filter(|n| **n == Some("Daily digest")).count(),
        3
    );
    assert_eq!(
        names
            .iter()
            .filter(|n| **n == Some("Release notes"))
            .count(),
        1
    );
    assert_eq!(rows.len(), 4);
    Ok(())
}

#[tokio::test]
async fn offline_the_schedules_are_read_only() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_list(&controller, &frames).await?;
    let id = row_id(&view, "Daily digest")?;
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| list(v).is_some_and(|l| l.stale))
        .await?;
    let l = list(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert!(!l.can_create && l.create_disabled_reason.is_some());
    assert_eq!(l.rows.len(), 5, "the last known state stays");
    assert!(l.rows.iter().all(|r| !r.can_toggle));
    controller.intent(Intent::OpenSchedule { schedule_id: id });
    let view = frames
        .until("a stale detail", |v| detail(v).is_some_and(|d| d.stale))
        .await?;
    let d = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(!d.can_run_now && !d.can_edit && !d.can_delete);
    Ok(())
}
