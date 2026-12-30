//! Adding repositories headless: the driver over the in-memory daemon, through the Add menu's
//! Add folder, Clone and New project, and Publish on a repository's detail.

use std::sync::Arc;
use std::time::Duration;

use crate::common::{Frames, repositories, repository};
use ot_app_core::client::CloneSource;
use ot_app_core::domain::{CheckoutKind, CloneState, ForgeKind, PublishStep};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AddAction, AddFolderView, AddRepositoryInput, AddRepositoryView, AppConfig, AppView, CloneView,
    Intent, NewProjectView, OFFLINE_REASON, PublishInput, ScreenView, Tab,
};

fn start(daemon: &MemoryDaemon, same_host: bool) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        debounce: Duration::from_millis(10),
        same_host,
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

fn add(controller: &Controller, input: AddRepositoryInput) {
    controller.intent(Intent::AddRepository { input });
}

fn open(controller: &Controller, action: AddAction) {
    add(controller, AddRepositoryInput::Open { action });
}

fn sheet(view: &AppView) -> Option<&AddRepositoryView> {
    repositories(view)?.add.as_ref()
}

fn folder(view: &AppView) -> Option<&AddFolderView> {
    match sheet(view)? {
        AddRepositoryView::AddFolder { view } => Some(view),
        _ => None,
    }
}

fn clone_sheet(view: &AppView) -> Option<&CloneView> {
    match sheet(view)? {
        AddRepositoryView::Clone { view } => Some(view),
        _ => None,
    }
}

fn project(view: &AppView) -> Option<&NewProjectView> {
    match sheet(view)? {
        AddRepositoryView::NewProject { view } => Some(view),
        _ => None,
    }
}

async fn on_repositories(controller: &Controller, frames: &Frames) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    frames
        .until("the repositories list", |v| {
            repositories(v).is_some_and(|r| !r.stale)
        })
        .await
}

fn detail_of(view: &AppView) -> Option<&ot_app_core::RepositoryDetailView> {
    repository(view)
}

#[tokio::test]
async fn the_empty_list_offers_the_three_actions_and_the_menu_lists_them_too() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::empty();
    let (controller, frames) = start(&daemon, true);
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    let view = frames
        .until("the empty state", |v| {
            repositories(v).is_some_and(|r| !r.stale && r.empty_message.is_some())
        })
        .await?;
    let list = repositories(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(list.empty_message.as_deref(), Some("No repositories yet"));
    let actions: Vec<_> = list
        .empty_actions
        .iter()
        .map(|a| (a.action, a.label.as_str(), a.enabled))
        .collect();
    assert_eq!(
        actions,
        [
            (AddAction::AddFolder, "Add folder", true),
            (AddAction::Clone, "Clone repository", true),
            (AddAction::NewProject, "New project", true),
        ]
    );
    assert_eq!(list.add_actions, list.empty_actions);
    Ok(())
}

#[tokio::test]
async fn a_list_with_repositories_has_the_menu_but_no_empty_actions() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    let view = on_repositories(&controller, &frames).await?;
    let list = repositories(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert!(!list.rows.is_empty());
    assert!(list.empty_actions.is_empty());
    assert_eq!(list.add_actions.len(), 3);
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| {
            repositories(v).is_some_and(|r| r.stale && !r.add_actions[0].enabled)
        })
        .await?;
    let list = repositories(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(
        list.add_actions[1].disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );
    Ok(())
}

#[tokio::test]
async fn on_the_daemons_machine_add_folder_asks_for_the_native_panel_and_opens_the_choice()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    on_repositories(&controller, &frames).await?;
    open(&controller, AddAction::AddFolder);
    let view = frames
        .until("the folder sheet", |v| folder(v).is_some())
        .await?;
    let sheet = folder(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    assert!(sheet.uses_panel && sheet.browser.is_none());
    assert_eq!(sheet.panel_request, 1);

    add(
        &controller,
        AddRepositoryInput::FolderChosen {
            path: "/Users/demo/code/sketch".to_owned(),
        },
    );
    let view = frames
        .until("the new repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "sketch")
        })
        .await?;
    // The folder was added without asking to initialise, and it has no remote to publish to.
    assert_eq!(
        daemon.add_folder_calls(),
        [("/Users/demo/code/sketch".to_owned(), false)]
    );
    let detail = detail_of(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(detail.publish.is_some());
    Ok(())
}

#[tokio::test]
async fn cancelling_the_native_panel_closes_the_sheet() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    on_repositories(&controller, &frames).await?;
    open(&controller, AddAction::AddFolder);
    frames.until("the sheet", |v| folder(v).is_some()).await?;
    add(&controller, AddRepositoryInput::FolderPanelCancelled);
    frames
        .until("no sheet", |v| {
            repositories(v).is_some_and(|r| r.add.is_none())
        })
        .await?;
    assert!(daemon.add_folder_calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn from_another_machine_add_folder_browses_the_hosts_folders() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, false);
    on_repositories(&controller, &frames).await?;
    open(&controller, AddAction::AddFolder);
    let view = frames
        .until("the home folder", |v| {
            folder(v)
                .and_then(|f| f.browser.as_ref())
                .is_some_and(|b| !b.loading && !b.path.is_empty())
        })
        .await?;
    let browser = folder(&view)
        .and_then(|f| f.browser.clone())
        .ok_or_else(|| anyhow::anyhow!("browser"))?;
    assert_eq!(browser.path, "/Users/demo");
    assert_eq!(browser.parent.as_deref(), Some("/Users"));
    assert_eq!(
        browser
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["code", "notes"]
    );
    assert!(!folder(&view).is_some_and(|f| f.uses_panel));

    add(
        &controller,
        AddRepositoryInput::BrowseTo {
            path: Some("/Users/demo/code".to_owned()),
        },
    );
    let view = frames
        .until("the code folder", |v| {
            folder(v)
                .and_then(|f| f.browser.as_ref())
                .is_some_and(|b| b.path == "/Users/demo/code" && !b.loading)
        })
        .await?;
    let browser = folder(&view)
        .and_then(|f| f.browser.clone())
        .ok_or_else(|| anyhow::anyhow!("browser"))?;
    let notes: Vec<_> = browser
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.note.as_deref()))
        .collect();
    // A folder that is a registered checkout says so; one that is only a git folder says that.
    assert_eq!(
        notes,
        [
            ("apex", Some("Already added")),
            ("sketch", Some("Git repository"))
        ]
    );
    assert!(browser.can_choose);

    add(
        &controller,
        AddRepositoryInput::FolderChosen {
            path: browser.entries[1].path.clone(),
        },
    );
    frames
        .until("the repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "sketch")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_folder_that_is_not_a_repository_asks_before_it_is_initialised() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    on_repositories(&controller, &frames).await?;
    open(&controller, AddAction::AddFolder);
    frames.until("the sheet", |v| folder(v).is_some()).await?;
    let path = "/Users/demo/notes".to_owned();
    add(
        &controller,
        AddRepositoryInput::FolderChosen { path: path.clone() },
    );
    let view = frames
        .until("the question", |v| {
            folder(v).is_some_and(|f| f.initialise.is_some())
        })
        .await?;
    let question = folder(&view)
        .and_then(|f| f.initialise.clone())
        .ok_or_else(|| anyhow::anyhow!("question"))?;
    assert_eq!(
        (question.path.as_str(), question.file_count),
        (path.as_str(), 12)
    );
    assert_eq!(
        question.message,
        "Not a git repository. Initialise it and commit its 12 files?"
    );
    assert!(folder(&view).is_some_and(|f| f.error.is_none() && !f.adding));

    // Cancelling keeps the sheet and adds nothing.
    add(&controller, AddRepositoryInput::CancelInitialise);
    frames
        .until("no question", |v| {
            folder(v).is_some_and(|f| f.initialise.is_none())
        })
        .await?;
    assert_eq!(daemon.add_folder_calls().len(), 1);

    add(
        &controller,
        AddRepositoryInput::FolderChosen { path: path.clone() },
    );
    frames
        .until("the question again", |v| {
            folder(v).is_some_and(|f| f.initialise.is_some())
        })
        .await?;
    add(&controller, AddRepositoryInput::ConfirmInitialise);
    frames
        .until("the repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "notes")
        })
        .await?;
    assert_eq!(
        daemon.add_folder_calls(),
        [(path.clone(), false), (path.clone(), false), (path, true)]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_folder_shows_its_error_inline() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    on_repositories(&controller, &frames).await?;
    open(&controller, AddAction::AddFolder);
    frames.until("the sheet", |v| folder(v).is_some()).await?;
    add(
        &controller,
        AddRepositoryInput::FolderChosen {
            path: "relative/folder".to_owned(),
        },
    );
    let view = frames
        .until("the error", |v| {
            folder(v).is_some_and(|f| f.error.is_some())
        })
        .await?;
    assert_eq!(
        folder(&view).and_then(|f| f.error.as_deref()),
        Some("relative/folder is not an absolute path")
    );
    Ok(())
}

async fn open_clone(controller: &Controller, frames: &Frames) -> anyhow::Result<CloneView> {
    on_repositories(controller, frames).await?;
    open(controller, AddAction::Clone);
    let view = frames
        .until("the forges", |v| {
            clone_sheet(v).is_some_and(|c| {
                c.forge.as_deref() == Some("github")
                    && !c.owners.is_empty()
                    && !c.results_loading
                    && !c.results.is_empty()
            })
        })
        .await?;
    clone_sheet(&view)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("clone sheet"))
}

#[tokio::test]
async fn clone_lists_the_forges_enables_only_the_usable_ones_and_searches_after_a_pause()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    let sheet = open_clone(&controller, &frames).await?;
    // GitHub is signed in; the others say why not.
    let tabs: Vec<_> = sheet
        .forges
        .iter()
        .map(|f| (f.id.as_str(), f.enabled, f.reason.is_some()))
        .collect();
    assert_eq!(
        tabs,
        [
            ("github", true, false),
            ("gitlab", false, true),
            ("bitbucket", false, true),
            ("forgejo", false, true),
            ("azureDevOps", false, true),
        ]
    );
    assert_eq!(sheet.results.len(), 4);
    assert_eq!(sheet.owners.len(), 2);
    assert_eq!(sheet.owner, None);
    // The default destination is the repositories location (once settings read it).
    assert!(sheet.destination_is_default);

    // An unusable forge cannot be picked.
    add(
        &controller,
        AddRepositoryInput::SelectForge {
            forge: Some("gitlab".to_owned()),
        },
    );
    // An owner narrows the list at once.
    add(
        &controller,
        AddRepositoryInput::SelectOwner {
            owner: Some("OpenThrottle".to_owned()),
        },
    );
    let view = frames
        .until("the owner's repositories", |v| {
            clone_sheet(v).is_some_and(|c| {
                c.owner.as_deref() == Some("OpenThrottle")
                    && !c.results_loading
                    && c.results.len() == 2
            })
        })
        .await?;
    assert_eq!(
        clone_sheet(&view).and_then(|c| c.forge.as_deref()),
        Some("github")
    );

    // Typing searches after the pause, not on every key.
    add(
        &controller,
        AddRepositoryInput::SetQuery { text: "d".into() },
    );
    add(
        &controller,
        AddRepositoryInput::SetQuery {
            text: "docs".into(),
        },
    );
    let view = frames
        .until("the search", |v| {
            clone_sheet(v)
                .is_some_and(|c| c.query == "docs" && !c.results_loading && c.results.len() == 1)
        })
        .await?;
    assert_eq!(
        clone_sheet(&view).map(|c| c.results[0].full_name.as_str()),
        Some("OpenThrottle/docs-site")
    );
    let queries = daemon.list_repository_calls();
    assert!(queries.contains(&(
        ForgeKind::GitHub,
        Some("OpenThrottle".to_owned()),
        Some("docs".to_owned())
    )));
    assert!(
        !queries
            .iter()
            .any(|(_, _, query)| query.as_deref() == Some("d")),
        "the first key was superseded before the pause: {queries:?}"
    );
    Ok(())
}

#[tokio::test]
async fn cloning_a_pasted_url_shows_progress_and_opens_the_repository_when_it_finishes()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;

    // A pick fills the destination from the repositories location.
    add(
        &controller,
        AddRepositoryInput::PickRepository {
            owner: "octo".to_owned(),
            name: "rig".to_owned(),
        },
    );
    let view = frames
        .until("the pick", |v| {
            clone_sheet(v).is_some_and(|c| c.results.iter().any(|r| r.selected))
        })
        .await?;
    let sheet = clone_sheet(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    assert!(sheet.can_clone);
    assert_eq!(
        sheet.destination, "~/.openthrottle/repositories/octo/rig",
        "the default destination is <repositories location>/<owner>/<name>"
    );

    // A pasted URL wins over the pick, and the destination can be edited.
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://github.com/Octo/Cargo-Thing".to_owned(),
        },
    );
    let view = frames
        .until("the url", |v| {
            clone_sheet(v).is_some_and(|c| !c.url.is_empty())
        })
        .await?;
    let sheet = clone_sheet(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    assert!(sheet.results.iter().all(|r| !r.selected));
    assert_eq!(
        sheet.destination,
        "~/.openthrottle/repositories/octo/Cargo-Thing"
    );
    add(
        &controller,
        AddRepositoryInput::SetDestination {
            text: "/Users/demo/src/cargo-thing".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    let view = frames
        .until("a started clone", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.can_cancel)
        })
        .await?;
    let sheet = clone_sheet(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    assert!(!sheet.can_clone, "only one clone at a time");
    assert_eq!(
        daemon.clone_calls(),
        [(
            CloneSource::Url("https://github.com/Octo/Cargo-Thing".to_owned()),
            Some("/Users/demo/src/cargo-thing".to_owned())
        )]
    );

    let job = daemon.clone_jobs()[0].job_id;
    daemon.clone_progress(job, "Receiving objects", Some(40));
    daemon.clone_output(job, "remote: Counting objects: 100%");
    let view = frames
        .until("progress", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.percent == Some(40) && !p.output.is_empty())
        })
        .await?;
    let progress = clone_sheet(&view)
        .and_then(|c| c.progress.clone())
        .ok_or_else(|| anyhow::anyhow!("progress"))?;
    assert_eq!(progress.phase, "Receiving objects");
    assert_eq!(progress.output, ["remote: Counting objects: 100%"]);

    daemon.finish_clone(job);
    let view = frames
        .until("the cloned repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "Cargo-Thing")
        })
        .await?;
    // The sheet is gone and the list was refreshed with the new repository.
    assert!(detail_of(&view).is_some());
    controller.intent(Intent::Back);
    let view = frames
        .until("the list", |v| {
            repositories(v).is_some_and(|r| r.rows.iter().any(|row| row.name == "Cargo-Thing"))
        })
        .await?;
    assert!(repositories(&view).is_some_and(|r| r.add.is_none()));
    Ok(())
}

#[tokio::test]
async fn a_failed_clone_keeps_its_output_and_can_be_tried_again() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://example.com/team/broken".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    frames
        .until("started", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.can_cancel)
        })
        .await?;
    let job = daemon.clone_jobs()[0].job_id;
    daemon.clone_output(job, "fatal: repository not found");
    daemon.fail_clone(job, "repository not found");
    let view = frames
        .until("the failure", |v| {
            clone_sheet(v).is_some_and(|c| c.error.is_some())
        })
        .await?;
    let sheet = clone_sheet(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    assert_eq!(sheet.error.as_deref(), Some("repository not found"));
    let progress = sheet
        .progress
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("progress"))?;
    assert!(progress.failed && !progress.can_cancel);
    assert_eq!(progress.output, ["fatal: repository not found"]);
    assert!(sheet.can_clone);
    Ok(())
}

#[tokio::test]
async fn a_repository_cloned_already_says_where_and_opens_without_cloning() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://github.com/OpenThrottle/apex.git".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    let view = frames
        .until("the answer", |v| {
            clone_sheet(v).is_some_and(|c| c.already.is_some())
        })
        .await?;
    let sheet = clone_sheet(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    let already = sheet
        .already
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("already"))?;
    assert_eq!(already.message, "Already cloned at /Users/demo/code/apex");
    assert_eq!(already.open_label, "Open it");
    assert!(sheet.progress.is_none());
    assert!(daemon.clone_jobs().is_empty());

    add(&controller, AddRepositoryInput::OpenExisting);
    let view = frames
        .until("the repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "apex")
        })
        .await?;
    assert_eq!(
        detail_of(&view).map(|d| d.repository_id.clone()),
        Some(already.repository_id.clone())
    );
    Ok(())
}

#[tokio::test]
async fn cancelling_a_clone_stops_the_job_and_leaves_the_sheet_ready() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://github.com/octo/slow".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    frames
        .until("started", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.can_cancel)
        })
        .await?;
    add(&controller, AddRepositoryInput::CancelClone);
    let view = frames
        .until("cancelled", |v| {
            clone_sheet(v).is_some_and(|c| c.progress.is_none())
        })
        .await?;
    assert!(clone_sheet(&view).is_some_and(|c| c.can_clone && c.error.is_none()));
    assert_eq!(daemon.clone_jobs()[0].state, CloneState::Cancelled);
    Ok(())
}

#[tokio::test]
async fn closing_the_sheet_stops_a_running_clone() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://github.com/octo/slow".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    frames
        .until("started", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.can_cancel)
        })
        .await?;
    add(&controller, AddRepositoryInput::Close);
    frames
        .until("closed", |v| {
            repositories(v).is_some_and(|r| r.add.is_none())
        })
        .await?;
    let started = std::time::Instant::now();
    while daemon.clone_jobs()[0].state != CloneState::Cancelled {
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(5),
            "never cancelled"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

async fn open_new_project(
    controller: &Controller,
    frames: &Frames,
) -> anyhow::Result<NewProjectView> {
    on_repositories(controller, frames).await?;
    open(controller, AddAction::NewProject);
    let view = frames
        .until("the new project sheet", |v| {
            project(v).is_some_and(|p| !p.forges.is_empty())
        })
        .await?;
    project(&view)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("project sheet"))
}

#[tokio::test]
async fn a_new_project_without_a_remote_is_made_locally_and_opened() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    let sheet = open_new_project(&controller, &frames).await?;
    // Nothing to create yet; no remote by default, and private once there is one.
    assert!(!sheet.can_create);
    assert_eq!(
        sheet.create_disabled_reason.as_deref(),
        Some("Enter a name")
    );
    assert_eq!(sheet.forge, None);
    assert!(sheet.private);
    assert_eq!(sheet.no_remote_label, "No remote");

    add(
        &controller,
        AddRepositoryInput::SetName {
            text: "scratch".to_owned(),
        },
    );
    let view = frames
        .until("the default destination", |v| {
            project(v).is_some_and(|p| p.name == "scratch" && !p.destination.is_empty())
        })
        .await?;
    assert_eq!(
        project(&view).map(|p| p.destination.as_str()),
        Some("~/.openthrottle/repositories/scratch")
    );
    add(&controller, AddRepositoryInput::CreateProject);
    let view = frames
        .until("the project", |v| {
            detail_of(v).is_some_and(|d| d.name == "scratch")
        })
        .await?;
    assert_eq!(daemon.create_calls(), [("scratch".to_owned(), None, None)]);
    // It is local only, so it can be published from here.
    assert!(detail_of(&view).is_some_and(|d| d.publish.is_some()));
    Ok(())
}

#[tokio::test]
async fn a_new_project_can_publish_to_a_forge_owner_privately_by_default() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_new_project(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SelectForge {
            forge: Some("github".to_owned()),
        },
    );
    let view = frames
        .until("owners", |v| {
            project(v).is_some_and(|p| p.owners.len() == 2)
        })
        .await?;
    // The account's own namespace is the default owner.
    assert_eq!(
        project(&view).and_then(|p| p.owner.as_deref()),
        Some("octo")
    );
    add(
        &controller,
        AddRepositoryInput::SelectOwner {
            owner: Some("OpenThrottle".to_owned()),
        },
    );
    add(
        &controller,
        AddRepositoryInput::SetName {
            text: "scratch".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::CreateProject);
    let view = frames
        .until("the project", |v| {
            detail_of(v).is_some_and(|d| d.name == "scratch")
        })
        .await?;
    let calls = daemon.create_calls();
    let remote = calls[0]
        .2
        .clone()
        .ok_or_else(|| anyhow::anyhow!("remote"))?;
    assert_eq!(
        (remote.kind, remote.owner.as_deref(), remote.private),
        (ForgeKind::GitHub, Some("OpenThrottle"), Some(true))
    );
    // Published, so there is nothing left to publish.
    let detail = detail_of(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(detail.publish.is_none());
    assert_eq!(
        detail.remote_url.as_deref(),
        Some("https://github.com/OpenThrottle/scratch")
    );
    Ok(())
}

#[tokio::test]
async fn a_new_project_whose_publishing_failed_stays_local_and_retries() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.fail_next_publish(
        vec![PublishStep::CreateRemote, PublishStep::AddOrigin],
        PublishStep::Push,
        "the push was rejected",
    );
    let (controller, frames) = start(&daemon, true);
    open_new_project(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SelectForge {
            forge: Some("github".to_owned()),
        },
    );
    frames
        .until("owners", |v| {
            project(v).is_some_and(|p| p.owners.len() == 2)
        })
        .await?;
    add(
        &controller,
        AddRepositoryInput::SetName {
            text: "scratch".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::CreateProject);
    let view = frames
        .until("the partial failure", |v| {
            project(v).is_some_and(|p| p.incomplete.is_some())
        })
        .await?;
    let sheet = project(&view).ok_or_else(|| anyhow::anyhow!("sheet"))?;
    let incomplete = sheet
        .incomplete
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("incomplete"))?;
    assert_eq!(
        incomplete.message,
        "Created locally at ~/.openthrottle/repositories/scratch, publishing failed: the push was rejected"
    );
    assert_eq!(incomplete.finished, ["Remote created", "Origin added"]);
    assert_eq!(incomplete.failed, "Pushing the branch");
    assert_eq!(incomplete.retry_label, "Retry publish");
    assert!(incomplete.can_retry);
    assert!(
        !sheet.can_create,
        "the project exists: create is not offered again"
    );

    add(&controller, AddRepositoryInput::RetryPublish);
    let view = frames
        .until("the published project", |v| {
            detail_of(v).is_some_and(|d| d.name == "scratch")
        })
        .await?;
    assert_eq!(daemon.publish_calls().len(), 1);
    assert!(detail_of(&view).is_some_and(|d| d.remote_url.is_some()));
    // Creating it was asked for once.
    assert_eq!(daemon.create_calls().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_project_left_local_after_a_failure_can_be_opened_as_it_is() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.fail_next_publish(vec![], PublishStep::CreateRemote, "not allowed");
    let (controller, frames) = start(&daemon, true);
    open_new_project(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SelectForge {
            forge: Some("github".to_owned()),
        },
    );
    frames
        .until("owners", |v| {
            project(v).is_some_and(|p| p.owners.len() == 2)
        })
        .await?;
    add(
        &controller,
        AddRepositoryInput::SetName {
            text: "scratch".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::CreateProject);
    frames
        .until("the partial failure", |v| {
            project(v).is_some_and(|p| p.incomplete.is_some())
        })
        .await?;
    add(&controller, AddRepositoryInput::OpenExisting);
    let view = frames
        .until("the repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "scratch")
        })
        .await?;
    assert!(detail_of(&view).is_some_and(|d| d.remote_url.is_none()));
    Ok(())
}

#[tokio::test]
async fn publishing_a_local_repository_shows_what_finished_and_retries() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_new_project(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetName {
            text: "scratch".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::CreateProject);
    frames
        .until("the project", |v| {
            detail_of(v).is_some_and(|d| d.name == "scratch" && d.publish.is_some())
        })
        .await?;

    controller.intent(Intent::Publish {
        input: PublishInput::Open,
    });
    let view = frames
        .until("the publish form", |v| {
            detail_of(v)
                .and_then(|d| d.publish.as_ref())
                .is_some_and(|p| {
                    p.open && p.forge.as_deref() == Some("github") && p.owners.len() == 2
                })
        })
        .await?;
    let form = detail_of(&view)
        .and_then(|d| d.publish.clone())
        .ok_or_else(|| anyhow::anyhow!("form"))?;
    // Defaults: the first owner, the repository's name, private.
    assert_eq!(form.owner.as_deref(), Some("octo"));
    assert_eq!(form.name, "scratch");
    assert!(form.private);
    assert_eq!(form.submit_label, "Publish");
    assert!(form.can_submit);

    daemon.fail_next_publish(
        vec![PublishStep::CreateRemote],
        PublishStep::AddOrigin,
        "no access to the repository",
    );
    controller.intent(Intent::Publish {
        input: PublishInput::Submit,
    });
    let view = frames
        .until("the partial failure", |v| {
            detail_of(v)
                .and_then(|d| d.publish.as_ref())
                .is_some_and(|p| p.incomplete.is_some())
        })
        .await?;
    let form = detail_of(&view)
        .and_then(|d| d.publish.clone())
        .ok_or_else(|| anyhow::anyhow!("form"))?;
    let incomplete = form
        .incomplete
        .ok_or_else(|| anyhow::anyhow!("incomplete"))?;
    assert_eq!(
        incomplete.message,
        "Publishing failed: no access to the repository"
    );
    assert_eq!(incomplete.finished, ["Remote created"]);
    assert_eq!(form.submit_label, "Retry publish");
    assert!(form.open);

    controller.intent(Intent::Publish {
        input: PublishInput::Submit,
    });
    let view = frames
        .until("published", |v| {
            detail_of(v).is_some_and(|d| d.publish.is_none() && d.remote_url.is_some())
        })
        .await?;
    assert_eq!(
        detail_of(&view).and_then(|d| d.remote_url.as_deref()),
        Some("https://github.com/octo/scratch")
    );
    let calls = daemon.publish_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].1.kind, ForgeKind::GitHub);
    assert_eq!(calls[1].1.private, Some(true));
    Ok(())
}

#[tokio::test]
async fn a_repository_with_a_remote_has_no_publish() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    let view = on_repositories(&controller, &frames).await?;
    let id = repositories(&view)
        .and_then(|r| r.rows.iter().find(|row| row.name == "apex"))
        .map(|row| row.id.clone())
        .ok_or_else(|| anyhow::anyhow!("apex"))?;
    controller.intent(Intent::OpenRepository { repository_id: id });
    let view = frames
        .until("the detail", |v| {
            matches!(v.screen, ScreenView::RepositoryDetail { .. })
        })
        .await?;
    assert!(detail_of(&view).is_some_and(|d| d.publish.is_none()));
    Ok(())
}

#[tokio::test]
async fn a_typed_destination_clones_a_registered_repository_again_as_a_clone() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon, true);
    open_clone(&controller, &frames).await?;
    add(
        &controller,
        AddRepositoryInput::SetUrl {
            text: "https://github.com/OpenThrottle/apex.git".to_owned(),
        },
    );
    add(
        &controller,
        AddRepositoryInput::SetDestination {
            text: "/Users/demo/code/apex-second".to_owned(),
        },
    );
    add(&controller, AddRepositoryInput::StartClone);
    let view = frames
        .until("a started clone", |v| {
            clone_sheet(v)
                .and_then(|c| c.progress.as_ref())
                .is_some_and(|p| p.can_cancel)
        })
        .await?;
    assert!(clone_sheet(&view).is_some_and(|c| c.already.is_none()));

    let job = daemon.clone_jobs()[0].job_id;
    daemon.finish_clone(job);
    let view = frames
        .until("the repository", |v| {
            detail_of(v).is_some_and(|d| d.name == "apex")
        })
        .await?;
    assert!(detail_of(&view).is_some());
    let result = daemon.clone_jobs()[0]
        .result
        .clone()
        .ok_or_else(|| anyhow::anyhow!("result"))?;
    assert_eq!(result.checkout.kind, CheckoutKind::Clone);
    assert_eq!(result.checkout.path, "/Users/demo/code/apex-second");
    assert_eq!(result.repository.name, "apex", "the registered repository");
    Ok(())
}
