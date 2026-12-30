//! Multi-repository projects (OT plan a2a61f62) headless: the driver over the in-memory daemon,
//! through a project's folders, a thread's changes, its repositories, rewind and the worktree
//! command approvals.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::domain::{ChatTurnKind, WorktreeCommandKind};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ChangesInput, ChatView, FolderInput, Intent, ProjectDetailView,
    RewindInput, RewindStage, ScreenView, Tab, ThreadRepositoriesInput, WorktreeInput,
};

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
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

fn quick() -> MemoryDaemon {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(5));
    daemon
}

fn project(view: &AppView) -> Option<&ProjectDetailView> {
    match &view.screen {
        ScreenView::ProjectDetail { view } => Some(view),
        _ => None,
    }
}

fn chat(view: &AppView) -> Option<&ChatView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    }
}

async fn open_project(controller: &Controller, frames: &Frames) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    let view = frames
        .until(
            "the projects",
            |v| matches!(&v.screen, ScreenView::Projects { view } if !view.rows.is_empty()),
        )
        .await?;
    let ScreenView::Projects { view } = &view.screen else {
        anyhow::bail!("projects");
    };
    let row = view
        .rows
        .iter()
        .find(|r| r.name == "OpenThrottle Apex")
        .ok_or_else(|| anyhow::anyhow!("no apex project"))?;
    controller.intent(Intent::OpenProject {
        project_id: row.id.clone(),
    });
    frames
        .until("the project's folders", |v| {
            project(v).is_some_and(|p| !p.folders.folders.is_empty())
        })
        .await
}

async fn open_thread(controller: &Controller, frames: &Frames) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until(
            "the chat list",
            |v| matches!(&v.screen, ScreenView::ChatList { view, .. } if view.row_count > 0),
        )
        .await?;
    let ScreenView::ChatList { view, .. } = &view.screen else {
        anyhow::bail!("list");
    };
    let id = view
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .find(|r| r.title == "Move the shared types into one crate")
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no multi-repository thread"))?;
    controller.intent(Intent::SelectChat { chat_id: Some(id) });
    frames
        .until("the thread's changes", |v| {
            chat(v).is_some_and(|c| !c.turns.is_empty() && !c.changes.groups.is_empty())
        })
        .await
}

#[tokio::test]
async fn folders_are_added_imported_removed_and_rescanned_with_their_results() -> anyhow::Result<()>
{
    let daemon = quick();
    daemon.set_folder_cap(4);
    let (controller, frames) = start(&daemon);
    let view = open_project(&controller, &frames).await?;
    let folders = &project(&view)
        .ok_or_else(|| anyhow::anyhow!("project"))?
        .folders;
    let kinds: Vec<&str> = folders
        .folders
        .iter()
        .map(|f| f.kind_label.as_str())
        .collect();
    assert_eq!(kinds, ["Root", "External"]);
    assert!(folders.uses_panel && folders.can_add);

    // The shell's panel: the request counter changes, and the shell answers with a path.
    let before = folders.add_panel_request;
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::AddFolder,
    });
    frames
        .until("the panel request", |v| {
            project(v).is_some_and(|p| p.folders.add_panel_request != before)
        })
        .await?;
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::FolderChosen {
            path: "/Users/demo/Code/tools".to_owned(),
        },
    });
    let view = frames
        .until("the added folder", |v| {
            project(v).is_some_and(|p| p.folders.folders.len() == 3)
        })
        .await?;
    assert!(
        view.toasts.iter().any(|t| t.title == "Folder added"),
        "{:?}",
        view.toasts.iter().map(|t| &t.title).collect::<Vec<_>>()
    );

    // A workspace file: two folders added, one entry refused with its reason.
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::WorkspaceChosen {
            path: "/Users/demo/work/apex.code-workspace".to_owned(),
        },
    });
    let view = frames
        .until("the refused list", |v| {
            project(v).is_some_and(|p| p.folders.result.is_some())
        })
        .await?;
    let folders = &project(&view)
        .ok_or_else(|| anyhow::anyhow!("project"))?
        .folders;
    let result = folders
        .result
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("result"))?;
    // The folder that is gone, and the one past the cap of four.
    assert_eq!(result.refused.len(), 2);
    assert!(result.refused.iter().any(|r| r.path.ends_with("old-notes")));
    assert!(result.refused.iter().all(|r| !r.reason.is_empty()));

    // The cap (4 folders) turns the next add into a plain sentence.
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::FolderChosen {
            path: "/Users/demo/Code/more".to_owned(),
        },
    });
    let view = frames
        .until("the cap message", |v| {
            v.toasts.iter().any(|t| {
                t.body
                    .as_deref()
                    .is_some_and(|b| b.contains("most folders it can hold"))
            })
        })
        .await?;
    assert!(!view.toasts.is_empty());

    // Remove asks first, naming the folder.
    let first = project(&view)
        .and_then(|p| p.folders.folders.first())
        .map(|f| f.id.clone())
        .ok_or_else(|| anyhow::anyhow!("folder"))?;
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::RemoveFolder { folder_id: first },
    });
    frames
        .until("the confirmation", |v| {
            project(v).is_some_and(|p| p.folders.remove_confirm.is_some())
        })
        .await?;
    controller.intent(Intent::ProjectFolders {
        input: FolderInput::ConfirmRemoveFolder,
    });
    frames
        .until("the folder gone", |v| {
            project(v)
                .is_some_and(|p| p.folders.remove_confirm.is_none() && p.folders.folders.len() == 3)
        })
        .await?;

    controller.intent(Intent::ProjectFolders {
        input: FolderInput::Rescan,
    });
    for _ in 0..200 {
        if daemon.rescans() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(daemon.rescans(), 1);
    Ok(())
}

#[tokio::test]
async fn a_repository_with_a_missing_checkout_is_marked_and_left_out_of_the_pickers()
-> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_project(&controller, &frames).await?;
    let detail = project(&view).ok_or_else(|| anyhow::anyhow!("project"))?;
    let name = detail.repositories[0].name.clone();
    assert!(detail.repositories.iter().all(|r| !r.missing));
    let linkable_before = detail.linkable_repositories.len();
    daemon.set_repository_missing(&name, true);
    controller.intent(Intent::Refresh);
    let view = frames
        .until("the missing mark", |v| {
            project(v).is_some_and(|p| {
                p.repositories
                    .iter()
                    .any(|r| r.name == name && r.missing_label.as_deref() == Some("Missing"))
            })
        })
        .await?;
    let detail = project(&view).ok_or_else(|| anyhow::anyhow!("project"))?;
    assert!(detail.linkable_repositories.iter().all(|r| r.name != name));
    assert!(detail.linkable_repositories.len() <= linkable_before);
    Ok(())
}

#[tokio::test]
async fn a_threads_changes_commit_push_and_open_a_pull_request_per_repository() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_thread(&controller, &frames).await?;
    let changes = &chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?.changes;
    assert_eq!(changes.groups.len(), 2);
    assert!(changes.groups[0].files.len() >= 2);
    assert!(changes.can_ship_all);

    // Commit the first group with its own message.
    let key = changes.groups[0].key.clone();
    controller.intent(Intent::Changes {
        input: ChangesInput::SetCommitMessage {
            key: key.clone(),
            text: "feat: share the types".to_owned(),
        },
    });
    controller.intent(Intent::Changes {
        input: ChangesInput::Commit { key: key.clone() },
    });
    let view = frames
        .until("the commit result", |v| {
            chat(v).is_some_and(|c| {
                c.changes.groups.first().is_some_and(|g| {
                    g.result
                        .as_ref()
                        .is_some_and(|r| r.lines.iter().any(|l| l.starts_with("Committed")))
                })
            })
        })
        .await?;
    assert!(
        view.toasts
            .iter()
            .any(|t| t.title.starts_with("Committed in"))
    );

    // Ship everything: each group ends with a pull request.
    controller.intent(Intent::Changes {
        input: ChangesInput::ShipAll,
    });
    let view = frames
        .until("the pull requests", |v| {
            chat(v).is_some_and(|c| {
                !c.changes.shipping
                    && c.changes.groups.len() == 2
                    && c.changes.groups.iter().all(|g| g.pull_request.is_some())
            })
        })
        .await?;
    let changes = &chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?.changes;
    assert!(changes.groups.iter().all(|g| !g.can_open_pull_request));
    Ok(())
}

#[tokio::test]
async fn a_failed_ship_all_step_is_reported_for_its_repository_only() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_thread(&controller, &frames).await?;
    let changes = &chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?.changes;
    let second = changes.groups[1]
        .checkout_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("checkout"))?
        .parse::<ot_app_core::domain::CheckoutId>()?;
    daemon.fail_git_action(second, Some(ot_api::GitActionStep::Push));
    controller.intent(Intent::Changes {
        input: ChangesInput::ShipAll,
    });
    let view = frames
        .until("the partial result", |v| {
            chat(v).is_some_and(|c| {
                c.changes
                    .groups
                    .get(1)
                    .and_then(|g| g.result.as_ref())
                    .is_some_and(|r| r.error.is_some())
            })
        })
        .await?;
    let changes = &chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?.changes;
    assert!(changes.groups[0].pull_request.is_some());
    assert!(changes.groups[1].pull_request.is_none());
    assert!(
        view.toasts
            .iter()
            .any(|t| t.title.starts_with("Shipped 1 of 2"))
    );
    Ok(())
}

#[tokio::test]
async fn repositories_are_queued_for_the_next_turn_and_taken_back() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.add_repository_with_checkout("design-system");
    let (controller, frames) = start(&daemon);
    open_thread(&controller, &frames).await?;
    controller.intent(Intent::ThreadRepositories {
        input: ThreadRepositoriesInput::OpenPicker,
    });
    let view = frames
        .until("the picker", |v| {
            chat(v).is_some_and(|c| {
                c.thread_repositories
                    .picker
                    .as_ref()
                    .is_some_and(|p| !p.options.is_empty())
            })
        })
        .await?;
    let picker = chat(&view)
        .and_then(|c| c.thread_repositories.picker.as_ref())
        .ok_or_else(|| anyhow::anyhow!("picker"))?;
    let choice = picker.options[0].clone();
    controller.intent(Intent::ThreadRepositories {
        input: ThreadRepositoriesInput::Toggle {
            repository_id: choice.id.clone(),
        },
    });
    controller.intent(Intent::ThreadRepositories {
        input: ThreadRepositoriesInput::Confirm,
    });
    let view = frames
        .until("the chip", |v| {
            chat(v).is_some_and(|c| c.thread_repositories.pending.len() == 1)
        })
        .await?;
    let chip = &chat(&view)
        .ok_or_else(|| anyhow::anyhow!("chat"))?
        .thread_repositories
        .pending[0];
    assert_eq!(chip.name, choice.name);
    assert_eq!(chip.status_label.as_deref(), Some("Applies next turn"));

    controller.intent(Intent::ThreadRepositories {
        input: ThreadRepositoriesInput::RemovePending {
            repository_id: chip.repository_id.clone(),
        },
    });
    frames
        .until("the chip gone", |v| {
            chat(v).is_some_and(|c| c.thread_repositories.pending.is_empty())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_rewind_confirms_then_restores_and_leaves_a_marker_row() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_thread(&controller, &frames).await?;
    let turn = chat(&view)
        .and_then(|c| c.turns.first())
        .map(|t| t.id.clone())
        .ok_or_else(|| anyhow::anyhow!("turn"))?;
    controller.intent(Intent::Rewind {
        input: RewindInput::Start { turn_id: turn },
    });
    let view = frames
        .until("the confirmation", |v| {
            chat(v)
                .and_then(|c| c.rewind.as_ref())
                .is_some_and(|r| r.stage == RewindStage::Confirm)
        })
        .await?;
    let rewind = chat(&view)
        .and_then(|c| c.rewind.as_ref())
        .ok_or_else(|| anyhow::anyhow!("rewind"))?;
    assert_eq!(rewind.repos.len(), 2);
    assert!(rewind.can_confirm || rewind.requires_primary_checkouts || rewind.requires_drop_pushed);
    if rewind.requires_drop_pushed {
        controller.intent(Intent::Rewind {
            input: RewindInput::SetDropPushed { value: true },
        });
    }
    if rewind.requires_primary_checkouts {
        controller.intent(Intent::Rewind {
            input: RewindInput::SetPrimaryCheckouts { value: true },
        });
    }
    controller.intent(Intent::Rewind {
        input: RewindInput::Confirm,
    });
    let view = frames
        .until("the marker row", |v| {
            chat(v).is_some_and(|c| c.turns.iter().any(|t| t.is_rewind_marker))
        })
        .await?;
    assert_eq!(daemon.rewinds(), 1);
    let thread = chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    let result = thread
        .rewind
        .as_ref()
        .and_then(|r| r.result.as_ref())
        .ok_or_else(|| anyhow::anyhow!("result"))?;
    assert!(result.applied && !result.undo_failed);
    let _ = ChatTurnKind::RewindMarker;
    Ok(())
}

#[tokio::test]
async fn an_unapproved_create_command_is_approved_in_the_repositorys_settings() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = open_project(&controller, &frames).await?;
    let repository = project(&view)
        .and_then(|p| p.repositories.first())
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("repository"))?;
    controller.intent(Intent::OpenWorktreeApproval {
        repository_id: repository.clone(),
    });
    let view = frames
        .until("the commands", |v| match &v.screen {
            ScreenView::Settings { view } => {
                view.worktrees.commands.as_ref().is_some_and(|c| c.loaded)
            }
            _ => false,
        })
        .await?;
    let ScreenView::Settings { view } = &view.screen else {
        anyhow::bail!("settings");
    };
    let commands = view
        .worktrees
        .commands
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("commands"))?;
    let _ = WorktreeCommandKind::Create;
    if let Some(row) = commands
        .rows
        .iter()
        .find(|r| r.kind == "create" && !r.approved)
    {
        assert!(row.can_approve);
        controller.intent(Intent::Worktrees {
            input: WorktreeInput::ApproveCommand {
                kind: row.kind.clone(),
            },
        });
        frames
            .until("the approval", |v| match &v.screen {
                ScreenView::Settings { view } => view
                    .worktrees
                    .commands
                    .as_ref()
                    .is_some_and(|c| c.rows.iter().any(|r| r.kind == "create" && r.approved)),
                _ => false,
            })
            .await?;
    }
    Ok(())
}
