//! A repository page's Loop validation section headless (decision 12 of the per-repository loop
//! commands plan): the driver over the in-memory daemon. The demo's apex repository has a setting
//! for the per-task list, an approved file list (setup) and an unapproved one (final); the other
//! repositories have nothing. Its file also has a `verify` block, not yet approved.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::client::AppClient as _;
use ot_app_core::domain::{LoopListKind, RepositoryId};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, Intent, LoopListView, LoopValidationInput, LoopValidationView,
    LoopVerifyView, Tab,
};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn apex() -> RepositoryId {
    RepositoryId::from(id(5_001))
}

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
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

fn section(view: &AppView) -> Option<&LoopValidationView> {
    common::repository(view).map(|r| &r.loop_validation)
}

fn list<'a>(view: &'a AppView, kind: &str) -> Option<&'a LoopListView> {
    section(view)?.lists.iter().find(|l| l.kind == kind)
}

fn verify(view: &AppView) -> Option<&LoopVerifyView> {
    section(view)?.verify.as_ref()
}

fn open_apex(controller: &Controller) {
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: apex().to_string(),
    });
}

fn send(controller: &Controller, input: LoopValidationInput) {
    controller.intent(Intent::LoopValidation {
        repository_id: apex().to_string(),
        input,
    });
}

#[tokio::test]
async fn each_list_says_where_its_commands_come_from() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("the lists", |v| section(v).is_some_and(|s| s.loaded))
        .await?;
    let labels: Vec<_> = section(&view)
        .map(|s| s.lists.iter().map(|l| l.label.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(labels, ["Setup", "Per task", "Final"]);
    assert_eq!(
        section(&view).map(|s| s.labels.title.as_str()),
        Some("Loop validation")
    );

    // The setting wins over the file for the per-task list.
    let task = list(&view, "validation").ok_or_else(|| anyhow::anyhow!("per task"))?;
    assert_eq!(task.source_label, "From this repository's setting");
    assert_eq!(task.commands.len(), 2);
    assert!(task.file.is_none());
    assert!(task.shadowed_note.is_some());
    assert!(task.timeout_label.contains("20 minutes"));

    // An approved file list can be withdrawn; an unapproved one says it will not run.
    let setup = list(&view, "setup").ok_or_else(|| anyhow::anyhow!("setup"))?;
    assert_eq!(setup.source_label, "From .openthrottle/ot-loop.json");
    let file = setup.file.as_ref().ok_or_else(|| anyhow::anyhow!("file"))?;
    assert!(file.approved && file.can_withdraw && !file.can_approve);
    assert!(file.notice.is_none());
    let last = list(&view, "final").ok_or_else(|| anyhow::anyhow!("final"))?;
    let file = last.file.as_ref().ok_or_else(|| anyhow::anyhow!("file"))?;
    assert!(!file.approved && file.can_approve);
    let notice = file.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("will not run") && notice.contains("refuses to start"));
    assert!(last.timeout_label.contains("45 minutes"));
    Ok(())
}

#[tokio::test]
async fn the_verify_block_is_shown_approved_withdrawn_and_reapproved_after_a_change()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("the verify block", |v| verify(v).is_some())
        .await?;
    let shown = verify(&view).ok_or_else(|| anyhow::anyhow!("verify"))?;
    assert_eq!(shown.title, "UI verification");
    assert_eq!(shown.commands, ["cargo xtask verify-app"]);
    assert!(
        shown
            .about
            .as_deref()
            .is_some_and(|about| about.contains("verify-app list"))
    );
    assert!(!shown.approval.approved && shown.approval.can_approve);
    assert!(shown.approval.notice.is_some());
    let old_hash = shown.approval.hash.clone();

    send(
        &controller,
        LoopValidationInput::ApproveVerify {
            hash: old_hash.clone(),
        },
    );
    let view = frames
        .until("approved", |v| {
            verify(v).is_some_and(|v| v.approval.approved)
        })
        .await?;
    let approved = verify(&view).ok_or_else(|| anyhow::anyhow!("verify"))?;
    assert!(approved.approval.can_withdraw && approved.approval.notice.is_none());

    send(&controller, LoopValidationInput::WithdrawVerify);
    frames
        .until("withdrawn", |v| {
            verify(v).is_some_and(|v| !v.approval.approved)
        })
        .await?;

    // A changed `about` is a new text: the old hash no longer approves it.
    daemon.set_loop_verify(apex(), &["cargo xtask verify-app"], "Something else.");
    let view = frames
        .until("the new text", |v| {
            verify(v).is_some_and(|v| v.about.as_deref() == Some("Something else."))
        })
        .await?;
    assert_ne!(
        verify(&view).map(|v| v.approval.hash.as_str()),
        Some(old_hash.as_str())
    );
    send(
        &controller,
        LoopValidationInput::ApproveVerify { hash: old_hash },
    );
    frames.until("a toast", |v| !v.toasts.is_empty()).await?;
    let view = frames.last().ok_or_else(|| anyhow::anyhow!("frame"))?;
    assert!(verify(&view).is_some_and(|v| !v.approval.approved));

    // Removing the block from the file removes it from the section.
    daemon.set_loop_verify(apex(), &[], "");
    frames
        .until("no verify block", |v| {
            section(v).is_some_and(|s| s.loaded && s.verify.is_none())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_repository_with_nothing_set_says_so() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let other = RepositoryId::from(id(5_002));
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: other.to_string(),
    });
    let view = frames
        .until("the lists", |v| section(v).is_some_and(|s| s.loaded))
        .await?;
    for kind in ["setup", "validation", "final"] {
        let shown = list(&view, kind).ok_or_else(|| anyhow::anyhow!("{kind}"))?;
        assert_eq!(shown.source_label, "Nothing set");
        assert!(shown.commands.is_empty() && shown.file.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn approve_and_withdraw_follow_the_file_and_a_changed_file_needs_a_new_look()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("the lists", |v| section(v).is_some_and(|s| s.loaded))
        .await?;
    let hash = list(&view, "final")
        .and_then(|l| l.file.as_ref())
        .map(|f| f.hash.clone())
        .ok_or_else(|| anyhow::anyhow!("hash"))?;
    send(
        &controller,
        LoopValidationInput::Approve {
            list: "final".to_owned(),
            hash,
        },
    );
    frames
        .until("approved", |v| {
            list(v, "final")
                .and_then(|l| l.file.as_ref())
                .is_some_and(|f| f.approved)
        })
        .await?;
    send(
        &controller,
        LoopValidationInput::Withdraw {
            list: "final".to_owned(),
        },
    );
    let view = frames
        .until("withdrawn", |v| {
            list(v, "final")
                .and_then(|l| l.file.as_ref())
                .is_some_and(|f| !f.approved)
        })
        .await?;

    // The file changes: the section reads it again, and the old text no longer approves.
    let old_hash = list(&view, "final")
        .and_then(|l| l.file.as_ref())
        .map(|f| f.hash.clone())
        .ok_or_else(|| anyhow::anyhow!("hash"))?;
    daemon.set_loop_file_list(
        apex(),
        LoopListKind::Final,
        &["cargo xtask ci --fast"],
        None,
    );
    let view = frames
        .until("the new text", |v| {
            list(v, "final").is_some_and(|l| l.commands == ["cargo xtask ci --fast"])
        })
        .await?;
    let new_hash = list(&view, "final")
        .and_then(|l| l.file.as_ref())
        .map(|f| f.hash.clone())
        .ok_or_else(|| anyhow::anyhow!("hash"))?;
    assert_ne!(old_hash, new_hash);
    send(
        &controller,
        LoopValidationInput::Approve {
            list: "final".to_owned(),
            hash: old_hash,
        },
    );
    frames.until("a toast", |v| !v.toasts.is_empty()).await?;
    let view = frames.last().ok_or_else(|| anyhow::anyhow!("frame"))?;
    assert!(
        list(&view, "final")
            .and_then(|l| l.file.as_ref())
            .is_some_and(|f| !f.approved),
        "an approval of text the file no longer has is refused"
    );
    Ok(())
}

#[tokio::test]
async fn the_setting_is_edited_in_place_and_clearing_it_returns_to_the_file() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.add_action(apex(), "Lint", "cargo clippy --workspace", None)?;
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    frames
        .until("the lists", |v| {
            section(v).is_some_and(|s| s.loaded)
                && list(v, "validation").is_some_and(|l| !l.setting.actions.is_empty())
        })
        .await?;

    // Add a typed command, then one of the saved actions, then reorder and remove.
    send(
        &controller,
        LoopValidationInput::SetDraft {
            list: "validation".to_owned(),
            text: "  cargo test -p ot-store  ".to_owned(),
        },
    );
    frames
        .until("add enabled", |v| {
            list(v, "validation").is_some_and(|l| l.setting.can_add)
        })
        .await?;
    send(
        &controller,
        LoopValidationInput::AddCommand {
            list: "validation".to_owned(),
        },
    );
    let view = frames
        .until("three commands", |v| {
            list(v, "validation").is_some_and(|l| l.commands.len() == 3)
        })
        .await?;
    let shown = list(&view, "validation").ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(shown.commands[2], "cargo test -p ot-store");
    assert!(!shown.setting.can_add, "the draft was cleared");
    let action_id = shown.setting.actions[0].action_id.clone();
    send(
        &controller,
        LoopValidationInput::AddAction {
            list: "validation".to_owned(),
            action_id,
        },
    );
    frames
        .until("four commands", |v| {
            list(v, "validation").is_some_and(|l| l.commands.len() == 4)
        })
        .await?;
    send(
        &controller,
        LoopValidationInput::MoveUp {
            list: "validation".to_owned(),
            index: 3,
        },
    );
    let view = frames
        .until("reordered", |v| {
            list(v, "validation").is_some_and(|l| l.commands[2] == "cargo clippy --workspace")
        })
        .await?;
    assert_eq!(
        list(&view, "validation").map(|l| l.commands[3].as_str()),
        Some("cargo test -p ot-store")
    );
    send(
        &controller,
        LoopValidationInput::Remove {
            list: "validation".to_owned(),
            index: 0,
        },
    );
    frames
        .until("removed", |v| {
            list(v, "validation").is_some_and(|l| l.commands.len() == 3)
        })
        .await?;

    // A time limit: a bad value is refused beside the box, a good one saved, empty cleared.
    send(
        &controller,
        LoopValidationInput::SetTimeout {
            list: "validation".to_owned(),
            text: "zero".to_owned(),
        },
    );
    frames
        .until("the error", |v| {
            list(v, "validation").is_some_and(|l| l.setting.timeout_error.is_some())
        })
        .await?;
    send(
        &controller,
        LoopValidationInput::SetTimeout {
            list: "validation".to_owned(),
            text: "7".to_owned(),
        },
    );
    frames
        .until("seven", |v| {
            list(v, "validation")
                .is_some_and(|l| l.setting.timeout == "7" && l.setting.timeout_error.is_none())
        })
        .await?;

    // The setting survives the section being read again from the daemon.
    let saved = daemon.loop_commands(apex()).await?;
    assert_eq!(
        saved
            .setting
            .validation
            .map(|l| (l.commands.len(), l.timeout_minutes)),
        Some((3, Some(7)))
    );

    // Removing every command (and the timeout) leaves the list to the file.
    for _ in 0..3 {
        send(
            &controller,
            LoopValidationInput::Remove {
                list: "validation".to_owned(),
                index: 0,
            },
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    send(
        &controller,
        LoopValidationInput::SetTimeout {
            list: "validation".to_owned(),
            text: String::new(),
        },
    );
    let view = frames
        .until("the file again", |v| {
            list(v, "validation").is_some_and(|l| l.source == "file")
        })
        .await?;
    let shown = list(&view, "validation").ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(shown.commands, ["cargo nextest run --workspace"]);
    assert!(shown.file.as_ref().is_some_and(|f| !f.approved));
    Ok(())
}
