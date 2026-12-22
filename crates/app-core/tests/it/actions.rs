//! Project actions headless (plan 69db36ec): the driver over the in-memory daemon, through a
//! repository's actions editor, the palette's Actions group, the session drawer's Actions
//! section, which checkout a run goes to, shortcut dispatch, and suggestions from `package.json`.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::actions::{
    ActionRunState, ActionSuggestionsView, ActionWrite, ActionsInput, ActionsSettings,
    ActionsSettingsView,
};
use ot_app_core::chat_changes::SidePane;
use ot_app_core::domain::{
    ActionSuggestion, ActionSuggestionSource, CheckoutId, ProjectAction, ProjectActionId,
    RepositoryId, UnixMillis,
};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::effect::Effect;
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{AppConfig, AppView, ChatView, CommanderGroupView, Intent, ScreenView, Tab};
use ot_client::TerminalExit;
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

/// The demo's apex repository, its primary checkout and its `apex-chat` worktree.
fn apex() -> RepositoryId {
    RepositoryId::from(id(5_001))
}

/// The chat checkouts' ids start at 0x1_0000.
fn apex_main() -> CheckoutId {
    CheckoutId::from(id(0x1_0000 + 101))
}

fn apex_worktree() -> CheckoutId {
    CheckoutId::from(id(0x1_0000 + 102))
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

fn quick() -> MemoryDaemon {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(5));
    daemon
}

fn editor(view: &AppView) -> Option<&ActionsSettingsView> {
    common::repository(view).map(|r| &r.actions)
}

fn open_apex(controller: &Controller) {
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: apex().to_string(),
    });
}

fn input(controller: &Controller, input: ActionsInput) {
    controller.intent(Intent::Actions {
        repository_id: apex().to_string(),
        input,
    });
}

fn chat(view: &AppView) -> Option<&ChatView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    }
}

async fn open_thread(
    controller: &Controller,
    frames: &Frames,
    title: &str,
) -> anyhow::Result<AppView> {
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until(
            "the chat list",
            |v| matches!(&v.screen, ScreenView::ChatList { view, .. } if view.row_count > 0),
        )
        .await?;
    let ScreenView::ChatList { view: list, .. } = &view.screen else {
        anyhow::bail!("no list");
    };
    let row = list
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .find(|r| r.title == title)
        .ok_or_else(|| anyhow::anyhow!("no chat {title}"))?;
    controller.intent(Intent::SelectChat {
        chat_id: Some(row.id.clone()),
    });
    frames
        .until("the thread", |v| {
            chat(v).is_some_and(|c| c.drawer.is_some() && !c.turns.is_empty())
        })
        .await
}

fn actions_group(view: &AppView) -> Option<&CommanderGroupView> {
    view.commander
        .as_ref()?
        .groups
        .iter()
        .find(|g| g.title == "Actions")
}

#[tokio::test]
async fn the_editor_lists_validates_and_saves_with_the_count_against_the_cap() -> anyhow::Result<()>
{
    let daemon = quick();
    daemon.add_action(apex(), "Lint", "cargo clippy", Some("cmd+alt+l"))?;
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("the editor", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 1)
        })
        .await?;
    let shown = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert_eq!(shown.count_label, "1 of 50");
    assert_eq!(shown.rows[0].shortcut_hint.as_deref(), Some("⌥⌘L"));
    assert!(shown.can_add && shown.form.is_none());

    // A blank form shows nothing until it is touched or saved, then says what is wrong.
    input(&controller, ActionsInput::New);
    let view = frames
        .until("the form", |v| editor(v).is_some_and(|e| e.form.is_some()))
        .await?;
    let form = editor(&view).and_then(|e| e.form.as_ref());
    assert_eq!(form.map(|f| f.title.as_str()), Some("New action"));
    assert_eq!(form.and_then(|f| f.name_error.as_deref()), None);
    assert!(form.is_some_and(|f| !f.can_save));
    input(&controller, ActionsInput::Save);
    let view = frames
        .until("the errors", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .is_some_and(|f| f.name_error.is_some())
        })
        .await?;
    let form = editor(&view).and_then(|e| e.form.as_ref());
    assert_eq!(
        form.and_then(|f| f.name_error.as_deref()),
        Some("an action needs a name")
    );
    assert_eq!(
        form.and_then(|f| f.command_error.as_deref()),
        Some("an action needs a command")
    );

    // The domain's words for a bad chord, and a name or chord another action holds.
    input(
        &controller,
        ActionsInput::SetName {
            text: "lint".into(),
        },
    );
    input(
        &controller,
        ActionsInput::SetCommand {
            text: "cargo test".into(),
        },
    );
    input(
        &controller,
        ActionsInput::SetShortcut {
            text: "cmd+b".into(),
        },
    );
    let view = frames
        .until("the reserved chord", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .is_some_and(|f| f.shortcut_error.is_some() && f.name_error.is_some())
        })
        .await?;
    let form = editor(&view).and_then(|e| e.form.as_ref());
    assert!(
        form.and_then(|f| f.shortcut_error.as_deref())
            .is_some_and(|m| m.contains("reserved")),
        "{form:?}"
    );
    assert!(
        form.and_then(|f| f.name_error.as_deref())
            .is_some_and(|m| m.contains("already has an action named")),
        "a name taken ignoring case: {form:?}"
    );
    // ⌥⌘E is the app's (plan 01a29ab9): the refusal says what it does.
    input(
        &controller,
        ActionsInput::SetShortcut {
            text: "cmd+alt+e".into(),
        },
    );
    frames
        .until("the app's chord", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .and_then(|f| f.shortcut_error.as_deref())
                .is_some_and(|m| m.contains("the app uses cmd+alt+e") && m.contains("beside pane"))
        })
        .await?;
    input(
        &controller,
        ActionsInput::SetName {
            text: "Test".into(),
        },
    );
    input(
        &controller,
        ActionsInput::SetShortcut {
            text: "cmd+alt+l".into(),
        },
    );
    // The frame between the two inputs still has the reserved chord's error: wait past it.
    let view = frames
        .until("the taken chord", |v| {
            editor(v).and_then(|e| e.form.as_ref()).is_some_and(|f| {
                f.name_error.is_none()
                    && f.shortcut_error
                        .as_deref()
                        .is_some_and(|m| m.contains("Lint"))
            })
        })
        .await?;
    assert!(
        editor(&view)
            .and_then(|e| e.form.as_ref())
            .and_then(|f| f.shortcut_error.as_deref())
            .is_some_and(|m| m.contains("Lint")),
        "names the action that holds it"
    );

    input(
        &controller,
        ActionsInput::SetShortcut {
            text: "option+cmd+t".into(),
        },
    );
    let view = frames
        .until("a valid form", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .is_some_and(|f| f.can_save && f.shortcut_preview.is_some())
        })
        .await?;
    assert_eq!(
        editor(&view)
            .and_then(|e| e.form.as_ref())
            .and_then(|f| f.shortcut_preview.as_deref()),
        Some("⌥⌘T")
    );
    input(&controller, ActionsInput::Save);
    let view = frames
        .until("the saved action", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 2 && e.form.is_none())
        })
        .await?;
    let shown = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert_eq!(shown.count_label, "2 of 50");
    assert_eq!(shown.rows[1].name, "Test");
    // The canonical form is what the daemon keeps.
    assert_eq!(shown.rows[1].shortcut.as_deref(), Some("cmd+alt+t"));
    Ok(())
}

#[tokio::test]
async fn the_daemons_refusal_shows_beside_the_field_it_concerns() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    frames
        .until("the editor", |v| editor(v).is_some_and(|e| !e.loading))
        .await?;
    input(&controller, ActionsInput::New);
    input(
        &controller,
        ActionsInput::SetName {
            text: "Build".into(),
        },
    );
    input(
        &controller,
        ActionsInput::SetCommand {
            text: "cargo build".into(),
        },
    );
    // Another client takes the name before this one saves: only the daemon can refuse it.
    daemon.add_action(apex(), "Build", "make", None)?;
    input(&controller, ActionsInput::Save);
    let view = frames
        .until("the refusal", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .is_some_and(|f| f.name_error.is_some())
        })
        .await?;
    assert!(
        editor(&view)
            .and_then(|e| e.form.as_ref())
            .and_then(|f| f.name_error.as_deref())
            .is_some_and(|m| m.contains("Build"))
    );
    assert_eq!(daemon.actions_len(apex()), 1);
    Ok(())
}

#[tokio::test]
async fn edit_reorder_and_delete_follow_the_daemons_list() -> anyhow::Result<()> {
    let daemon = quick();
    for name in ["One", "Two", "Three"] {
        daemon.add_action(apex(), name, &format!("echo {name}"), None)?;
    }
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("three actions", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 3)
        })
        .await?;
    let rows = &editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?.rows;
    assert!(!rows[0].can_move_up && rows[0].can_move_down);
    assert!(rows[2].can_move_up && !rows[2].can_move_down);
    let names = |view: &AppView| -> Vec<String> {
        editor(view)
            .map(|e| e.rows.iter().map(|r| r.name.clone()).collect())
            .unwrap_or_default()
    };

    input(
        &controller,
        ActionsInput::MoveDown {
            action_id: rows[0].action_id.clone(),
        },
    );
    let view = frames
        .until("one moved down", |v| names(v) == ["Two", "One", "Three"])
        .await?;
    let rows = &editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?.rows;
    input(
        &controller,
        ActionsInput::Reorder {
            action_ids: vec![
                rows[2].action_id.clone(),
                rows[0].action_id.clone(),
                rows[1].action_id.clone(),
            ],
        },
    );
    let view = frames
        .until("reordered", |v| names(v) == ["Three", "Two", "One"])
        .await?;
    let rows = &editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?.rows;

    // Edit: the form starts from the action, and saving changes only that action.
    input(
        &controller,
        ActionsInput::Edit {
            action_id: rows[1].action_id.clone(),
        },
    );
    let view = frames
        .until("the edit form", |v| {
            editor(v)
                .and_then(|e| e.form.as_ref())
                .is_some_and(|f| f.name == "Two")
        })
        .await?;
    assert_eq!(
        editor(&view)
            .and_then(|e| e.form.as_ref())
            .map(|f| f.title.as_str()),
        Some("Edit action")
    );
    input(
        &controller,
        ActionsInput::SetName {
            text: "Second".into(),
        },
    );
    input(
        &controller,
        ActionsInput::SetShortcut {
            text: "cmd+shift+2".into(),
        },
    );
    input(&controller, ActionsInput::Save);
    let view = frames
        .until("renamed", |v| names(v) == ["Three", "Second", "One"])
        .await?;
    let rows = &editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?.rows;
    assert_eq!(rows[1].shortcut.as_deref(), Some("cmd+shift+2"));

    input(
        &controller,
        ActionsInput::Delete {
            action_id: rows[0].action_id.clone(),
        },
    );
    let view = frames
        .until("deleted", |v| names(v) == ["Second", "One"])
        .await?;
    assert_eq!(
        editor(&view).map(|e| e.count_label.as_str()),
        Some("2 of 50")
    );
    Ok(())
}

#[tokio::test]
async fn the_cap_disables_adding_and_a_change_elsewhere_refreshes_the_list() -> anyhow::Result<()> {
    let daemon = quick();
    for n in 0..49 {
        daemon.add_action(apex(), &format!("Action {n}"), "true", None)?;
    }
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    let view = frames
        .until("49 actions", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 49)
        })
        .await?;
    assert_eq!(editor(&view).map(|e| e.at_cap), Some(false));
    daemon.add_action(apex(), "The last", "true", None)?;
    let view = frames
        .until("50 actions", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 50)
        })
        .await?;
    let shown = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert_eq!(shown.count_label, "50 of 50");
    assert!(shown.at_cap && !shown.can_add);
    assert!(
        shown
            .add_disabled_reason
            .as_deref()
            .is_some_and(|r| r.contains("at most 50"))
    );
    input(&controller, ActionsInput::New);
    // Nothing opens, and the next view still has no form.
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| editor(v).is_some_and(|e| e.stale))
        .await?;
    assert!(editor(&view).is_some_and(|e| e.form.is_none() && !e.can_add));
    Ok(())
}

#[tokio::test]
async fn the_palette_lists_the_current_repositorys_actions_with_their_shortcuts()
-> anyhow::Result<()> {
    let daemon = quick();
    let test = daemon.add_action(apex(), "Run tests", "cargo nextest run", Some("cmd+alt+t"))?;
    daemon.add_action(apex(), "Build docs", "cargo doc", None)?;
    daemon.add_action(
        RepositoryId::from(id(5_002)),
        "Other repo",
        "echo other",
        None,
    )?;
    let (controller, frames) = start(&daemon);

    // No thread and no selected repository: no group.
    controller.intent(Intent::OpenCommander);
    let view = frames
        .until("the palette", |v| v.commander.is_some())
        .await?;
    assert!(actions_group(&view).is_none());
    controller.intent(Intent::CloseCommander);

    // The selected repository's.
    open_apex(&controller);
    frames
        .until("the repository", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 2)
        })
        .await?;
    controller.intent(Intent::OpenCommander);
    let view = frames
        .until("the group", |v| {
            actions_group(v).is_some_and(|g| g.rows.len() == 2)
        })
        .await?;
    let group = actions_group(&view).ok_or_else(|| anyhow::anyhow!("group"))?;
    let titles: Vec<&str> = group.rows.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["Run tests", "Build docs"]);
    assert_eq!(group.rows[0].shortcut_hint.as_deref(), Some("⌥⌘T"));
    assert_eq!(group.rows[1].shortcut_hint, None);
    assert!(group.rows.iter().all(|r| r.enabled));

    // It ranks with the rest, and activating a row runs the action and shows its terminal.
    controller.intent(Intent::SetCommanderQuery {
        query: "nextest".to_owned(),
    });
    let view = frames
        .until("ranked by the command", |v| {
            v.commander.as_ref().is_some_and(|c| {
                c.query == "nextest"
                    && c.groups
                        .iter()
                        .any(|g| g.rows.iter().any(|r| r.title == "Run tests"))
            })
        })
        .await?;
    let row = view
        .commander
        .iter()
        .flat_map(|c| &c.groups)
        .flat_map(|g| &g.rows)
        .find(|r| r.title == "Run tests")
        .ok_or_else(|| anyhow::anyhow!("row"))?;
    controller.intent(Intent::ActivateCommanderRow {
        row_id: row.id.clone(),
    });
    let view = frames
        .until("the terminal", |v| {
            v.commander.is_none() && v.terminal_panel.open && v.terminal_panel.tabs.len() == 1
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs[0].title, "Run tests");
    let started = daemon.terminals_now();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].action_id, Some(test.id));
    // On the repository's screen with no thread: the main checkout.
    assert_eq!(started[0].checkout_id, Some(apex_main()));
    Ok(())
}

#[tokio::test]
async fn the_drawer_shows_each_action_in_the_threads_checkout_and_runs_there() -> anyhow::Result<()>
{
    let daemon = quick();
    let test = daemon.add_action(apex(), "Run tests", "cargo nextest run", Some("cmd+alt+t"))?;
    daemon.add_action(apex(), "Build", "cargo build", None)?;
    let (controller, frames) = start(&daemon);
    // A thread in the apex-chat worktree.
    let view = open_thread(&controller, &frames, "Fix the flaky run screen test").await?;
    let view = if chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .is_some_and(|d| d.actions.is_some())
    {
        view
    } else {
        frames
            .until("the actions section", |v| {
                chat(v)
                    .and_then(|c| c.drawer.as_ref())
                    .is_some_and(|d| d.actions.is_some())
            })
            .await?
    };
    let rows = chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .and_then(|d| d.actions.clone())
        .ok_or_else(|| anyhow::anyhow!("actions"))?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "Run tests");
    assert_eq!(rows[0].shortcut_hint.as_deref(), Some("⌥⌘T"));
    assert_eq!(rows[0].state, ActionRunState::NotRun);
    assert!(rows[0].can_run && rows[0].terminal_id.is_none());

    controller.intent(Intent::RunAction {
        action_id: rows[0].action_id.clone(),
    });
    let view = frames
        .until("running in the drawer", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .and_then(|d| d.actions.as_ref())
                .is_some_and(|a| a[0].state == ActionRunState::Running)
        })
        .await?;
    // The thread's worktree, not the main checkout.
    let terminals = daemon.terminals_now();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].checkout_id, Some(apex_worktree()));
    assert!(view.terminal_panel.open);
    let terminal = terminals[0].id.clone();

    daemon.terminal_exit(&terminal, TerminalExit::Code(0));
    let view = frames
        .until("done", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .and_then(|d| d.actions.as_ref())
                .is_some_and(|a| a[0].state == ActionRunState::Succeeded)
        })
        .await?;
    let row = &chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .and_then(|d| d.actions.as_ref())
        .ok_or_else(|| anyhow::anyhow!("actions"))?[0];
    assert_eq!(row.state_label.as_deref(), Some("Done"));
    assert_eq!(
        row.terminal_id.as_deref(),
        Some(terminal.to_string().as_str())
    );

    // Running it again replaces the finished terminal; this one fails.
    controller.intent(Intent::RunAction {
        action_id: test.id.to_string(),
    });
    let view = frames
        .until("running again", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .and_then(|d| d.actions.as_ref())
                .is_some_and(|a| a[0].state == ActionRunState::Running)
        })
        .await?;
    let again = daemon
        .terminals_now()
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_ne!(again.id, terminal);
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    daemon.terminal_exit(&again.id, TerminalExit::Code(2));
    let view = frames
        .until("failed", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .and_then(|d| d.actions.as_ref())
                .is_some_and(|a| a[0].state == ActionRunState::Failed)
        })
        .await?;
    let row = &chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .and_then(|d| d.actions.as_ref())
        .ok_or_else(|| anyhow::anyhow!("actions"))?[0];
    assert_eq!(row.state_label.as_deref(), Some("Failed (2)"));
    Ok(())
}

#[tokio::test]
async fn a_dev_servers_stop_ends_its_terminal_and_a_refused_one_leaves_the_rows()
-> anyhow::Result<()> {
    let daemon = quick();
    daemon.add_action(apex(), "Dev", "npm run dev", None)?;
    let (controller, frames) = start(&daemon);
    open_thread(&controller, &frames, "Fix the flaky run screen test").await?;
    let dev_servers = |v: &AppView| {
        chat(v)
            .and_then(|c| c.drawer.as_ref())
            .and_then(|d| d.properties.as_ref())
            .map(|p| p.dev_servers.clone())
            .unwrap_or_default()
    };
    let view = frames
        .until("the actions section", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .is_some_and(|d| d.actions.is_some())
        })
        .await?;
    let action_id = chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .and_then(|d| d.actions.as_ref())
        .and_then(|a| a.first())
        .map(|a| a.action_id.clone())
        .ok_or_else(|| anyhow::anyhow!("no action"))?;
    controller.intent(Intent::RunAction { action_id });
    frames
        .until("the run", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    let terminal = daemon.terminals_now()[0].id.clone();
    daemon.terminal_urls(
        &terminal,
        &["http://localhost:5173/", "http://localhost:9229"],
    );
    let view = frames
        .until("the dev servers", |v| dev_servers(v).len() == 2)
        .await?;
    let rows = dev_servers(&view);
    assert_eq!(rows[0].stop.label, "Stop");
    assert_eq!(rows[0].stop.tooltip.as_deref(), Some("Stop Dev"));
    assert_eq!(rows[0].stop.intent, rows[1].stop.intent, "one terminal");

    // Refused: the toast carries the daemon's error, and both rows stay with Stop back on.
    daemon.refuse_terminal_stop(Some("the process would not die"));
    controller.intent(rows[1].stop.intent.clone());
    let view = frames
        .until("the toast", |v| {
            v.toasts
                .iter()
                .any(|t| format!("{t:?}").contains("the process would not die"))
        })
        .await?;
    let rows = dev_servers(&view);
    assert_eq!(rows.len(), 2);
    let view = frames
        .until("stop back on", |v| {
            dev_servers(v).first().is_some_and(|r| r.stop.enabled())
        })
        .await?;
    let rows = dev_servers(&view);

    // Stopped: off while it is on its way, then both rows go with the terminal.
    daemon.refuse_terminal_stop(None);
    daemon.set_stop_delay(std::time::Duration::from_millis(300));
    controller.intent(rows[1].stop.intent.clone());
    frames
        .until("stop off while stopping", |v| {
            dev_servers(v)
                .first()
                .is_some_and(|r| r.stop.disabled_reason.as_deref() == Some("Stopping…"))
        })
        .await?;
    frames
        .until("no dev servers", |v| {
            chat(v).is_some_and(|_| dev_servers(v).is_empty())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_threads_running_dev_servers_are_listed_and_open_in_its_browser_pane()
-> anyhow::Result<()> {
    let daemon = quick();
    daemon.add_action(apex(), "Dev", "npm run dev", None)?;
    let (controller, frames) = start(&daemon);
    let view = open_thread(&controller, &frames, "Fix the flaky run screen test").await?;
    let dev_servers = |v: &AppView| {
        chat(v)
            .and_then(|c| c.drawer.as_ref())
            .and_then(|d| d.properties.as_ref())
            .map(|p| p.dev_servers.clone())
            .unwrap_or_default()
    };
    assert!(dev_servers(&view).is_empty());
    let view = frames
        .until("the actions section", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .is_some_and(|d| d.actions.is_some())
        })
        .await?;
    let action_id = chat(&view)
        .and_then(|c| c.drawer.as_ref())
        .and_then(|d| d.actions.as_ref())
        .and_then(|a| a.first())
        .map(|a| a.action_id.clone())
        .ok_or_else(|| anyhow::anyhow!("no action"))?;
    controller.intent(Intent::RunAction { action_id });
    frames
        .until("the run", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    let terminal = daemon.terminals_now()[0].id.clone();

    // A server listening on every interface opens as localhost.
    daemon.terminal_urls(
        &terminal,
        &["http://0.0.0.0:5173/", "http://127.0.0.1:9229"],
    );
    let view = frames
        .until("the dev servers", |v| dev_servers(v).len() == 2)
        .await?;
    let rows = dev_servers(&view);
    assert_eq!(rows[0].url, "http://localhost:5173/");
    assert_eq!(rows[0].source, "Dev");
    assert_eq!(rows[1].url, "http://127.0.0.1:9229");
    assert_eq!(rows[0].open.label, "Open");

    controller.intent(rows[0].open.intent.clone());
    let view = frames
        .until("the pane with the tab", |v| {
            chat(v).is_some_and(|c| {
                c.changes.pane.side() == Some(SidePane::Browser)
                    && c.browser
                        .tabs
                        .iter()
                        .any(|t| t.url == "http://localhost:5173/")
            })
        })
        .await?;
    assert!(chat(&view).is_some_and(|c| c.browser.tabs.len() == 1));

    // Once the server's terminal ends, the section is gone.
    daemon.terminal_exit(&terminal, TerminalExit::Code(0));
    frames
        .until("no dev servers", |v| {
            chat(v).is_some_and(|_| dev_servers(v).is_empty())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_thread_on_the_main_checkout_runs_there_and_a_shortcut_runs_the_matching_action()
-> anyhow::Result<()> {
    let daemon = quick();
    let test = daemon.add_action(apex(), "Run tests", "cargo nextest run", Some("cmd+alt+t"))?;
    daemon.add_action(apex(), "Build", "cargo build", Some("cmd+shift+b"))?;
    let (controller, frames) = start(&daemon);
    let view = open_thread(&controller, &frames, "Plan the offline cache for iOS").await?;
    frames
        .until("the actions section", |v| {
            chat(v)
                .and_then(|c| c.drawer.as_ref())
                .is_some_and(|d| d.actions.is_some())
        })
        .await?;
    drop(view);
    // The view names exactly the chords a UI should claim.
    let chords = frames
        .until("the chords", |v| v.action_chords.len() == 2)
        .await?
        .action_chords;
    assert!(chords.contains(&"cmd+alt+t".to_owned()));
    assert!(chords.contains(&"cmd+shift+b".to_owned()));

    // A chord nobody holds does nothing.
    controller.intent(Intent::RunActionShortcut {
        chord: "cmd+alt+q".to_owned(),
    });
    // Aliases and any order are the same chord.
    controller.intent(Intent::RunActionShortcut {
        chord: "Option+Command+T".to_owned(),
    });
    frames
        .until("the run", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    let started = daemon.terminals_now();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].action_id, Some(test.id));
    // The thread works in the primary checkout, so that is where it runs.
    assert_eq!(started[0].checkout_id, Some(apex_main()));
    // The same chord again returns the running terminal instead of starting another.
    controller.intent(Intent::RunActionShortcut {
        chord: "cmd+alt+t".to_owned(),
    });
    frames
        .until("the second answer", |_| daemon.action_runs() == 2)
        .await?;
    assert_eq!(daemon.terminals_now().len(), 1);
    Ok(())
}

#[tokio::test]
async fn without_a_current_repository_a_shortcut_and_a_run_do_nothing_and_offline_says_why()
-> anyhow::Result<()> {
    let daemon = quick();
    let action = daemon.add_action(apex(), "Run tests", "true", Some("cmd+alt+t"))?;
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::RunActionShortcut {
        chord: "cmd+alt+t".to_owned(),
    });
    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    let view = frames
        .until("a frame", |v| v.tab == Tab::Plans && !v.terminal_panel.open)
        .await?;
    assert_eq!(daemon.action_runs(), 0);
    // With no current repository no chord is claimed.
    assert!(view.action_chords.is_empty());

    // On the repository's screen the action is known; offline the run is refused with a reason.
    open_apex(&controller);
    frames
        .until("the editor", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 1)
        })
        .await?;
    daemon.set_reachable(false);
    frames
        .until("offline", |v| editor(v).is_some_and(|e| e.stale))
        .await?;
    controller.intent(Intent::RunAction {
        action_id: action.id.to_string(),
    });
    let view = frames.until("the reason", |v| !v.toasts.is_empty()).await?;
    assert_eq!(view.terminal_panel.banner, None);
    assert_eq!(view.toasts[0].title, "Could not run the action");
    assert!(view.terminal_panel.open);
    assert_eq!(daemon.action_runs(), 0);
    let _: ProjectActionId = action.id;
    Ok(())
}

// ----- suggestions from package.json -----

fn script(name: &str) -> ActionSuggestion {
    ActionSuggestion {
        name: name.to_owned(),
        command: format!("pnpm run {name}"),
        source: ActionSuggestionSource::PackageJson,
    }
}

fn saved(n: u128, name: &str, command: &str) -> ProjectAction {
    ProjectAction {
        id: ProjectActionId::from(id(0x9_0000 + n)),
        repository_id: apex(),
        name: name.to_owned(),
        command: command.to_owned(),
        shortcut: None,
        sort_order: i64::try_from(n).unwrap_or_default(),
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
    }
}

fn suggestions_of(view: &AppView) -> Option<&ActionSuggestionsView> {
    editor(view).map(|e| &e.suggestions)
}

fn row_names(view: &ActionSuggestionsView) -> Vec<&str> {
    view.rows.iter().map(|r| r.name.as_str()).collect()
}

#[test]
fn suggest_asks_for_the_file_and_shows_loading_until_it_answers() {
    let mut settings = ActionsSettings::new(apex());
    let closed = settings.view(&[], None, true, true).suggestions;
    assert_eq!(closed.trigger_label, "Suggest from package.json");
    assert!(!closed.open && closed.can_suggest);

    let effects = settings.update(ActionsInput::Suggest, &[], None, true);
    assert_eq!(
        effects,
        vec![Effect::LoadActionSuggestions {
            repository_id: apex()
        }]
    );
    let shown = settings.view(&[], None, true, true).suggestions;
    assert!(shown.open && shown.loading);
    assert_eq!(shown.empty, None);

    assert!(settings.suggestions_answered(None).is_empty());
    let answered = [script("test")];
    let shown = settings.view(&[], Some(&answered), true, true).suggestions;
    assert!(!shown.loading);
    assert_eq!(row_names(&shown), ["test"]);
    assert_eq!(shown.rows[0].command, "pnpm run test");
    assert_eq!(shown.rows[0].source, "package.json");

    // Each open reads the file again.
    settings.update(ActionsInput::CloseSuggestions, &[], Some(&answered), true);
    assert!(
        !settings
            .view(&[], Some(&answered), true, true)
            .suggestions
            .open
    );
    assert_eq!(
        settings.update(ActionsInput::Suggest, &[], Some(&answered), true),
        vec![Effect::LoadActionSuggestions {
            repository_id: apex()
        }]
    );
}

#[test]
fn a_suggestion_already_saved_by_command_or_name_is_hidden() {
    let mut settings = ActionsSettings::new(apex());
    settings.update(ActionsInput::Suggest, &[], None, true);
    settings.suggestions_answered(None);
    let actions = [
        saved(1, "LINT", "cargo clippy"),
        saved(2, "Compile", "pnpm run build"),
    ];
    let answered = [script("lint"), script("build"), script("test")];
    let shown = settings
        .view(&actions, Some(&answered), true, true)
        .suggestions;
    assert_eq!(row_names(&shown), ["test"]);
    assert_eq!(shown.empty, None);

    let every = [saved(3, "test", "pnpm run test")];
    let shown = settings
        .view(&every, Some(&answered[2..]), true, true)
        .suggestions;
    assert!(shown.rows.is_empty());
    assert_eq!(
        shown.empty.as_deref(),
        Some("Every script is already an action")
    );
    let shown = settings.view(&[], Some(&[]), true, true).suggestions;
    assert_eq!(
        shown.empty.as_deref(),
        Some("No scripts found in package.json")
    );
}

#[test]
fn adding_a_suggestion_is_a_create_with_no_shortcut_and_disabled_at_the_cap() {
    let mut settings = ActionsSettings::new(apex());
    settings.update(ActionsInput::Suggest, &[], None, true);
    settings.suggestions_answered(None);
    let answered = [script("test")];
    let effects = settings.update(
        ActionsInput::AddSuggestion {
            name: "test".into(),
        },
        &[],
        Some(&answered),
        true,
    );
    assert_eq!(
        effects,
        vec![Effect::WriteProjectAction {
            repository_id: apex(),
            write: ActionWrite::Create {
                name: "test".into(),
                command: "pnpm run test".into(),
                shortcut: None,
            },
        }]
    );

    let mut settings = ActionsSettings::new(apex());
    settings.update(ActionsInput::Suggest, &[], None, true);
    settings.suggestions_answered(None);
    let full: Vec<ProjectAction> = (0..50)
        .map(|n| saved(n, &format!("Action {n}"), "true"))
        .collect();
    let shown = settings
        .view(&full, Some(&answered), true, true)
        .suggestions;
    assert!(!shown.can_add);
    assert!(
        shown
            .add_disabled_reason
            .as_deref()
            .is_some_and(|r| r.contains("at most 50")),
        "{shown:?}"
    );
    let effects = settings.update(
        ActionsInput::AddSuggestion {
            name: "test".into(),
        },
        &full,
        Some(&answered),
        true,
    );
    assert!(effects.is_empty());
}

#[tokio::test]
async fn an_added_suggestion_leaves_the_open_panel_once_saved() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.add_action(apex(), "Lint", "cargo clippy", None)?;
    daemon.set_action_suggestions(apex(), vec![script("lint"), script("test"), script("dev")]);
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    frames
        .until("the editor", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 1)
        })
        .await?;
    input(&controller, ActionsInput::Suggest);
    let view = frames
        .until("the suggestions", |v| {
            suggestions_of(v).is_some_and(|s| s.open && !s.loading && !s.rows.is_empty())
        })
        .await?;
    let shown = suggestions_of(&view).ok_or_else(|| anyhow::anyhow!("suggestions"))?;
    assert_eq!(row_names(shown), ["test", "dev"], "lint is saved already");

    input(
        &controller,
        ActionsInput::AddSuggestion {
            name: "test".into(),
        },
    );
    let view = frames
        .until("the added action", |v| {
            editor(v).is_some_and(|e| e.rows.len() == 2 && e.suggestions.rows.len() == 1)
        })
        .await?;
    let shown = editor(&view).ok_or_else(|| anyhow::anyhow!("editor"))?;
    assert!(shown.suggestions.open, "the panel stays open");
    assert_eq!(row_names(&shown.suggestions), ["dev"]);
    assert_eq!(shown.rows[1].name, "test");
    assert_eq!(shown.rows[1].command, "pnpm run test");
    assert_eq!(shown.rows[1].shortcut, None);
    assert!(shown.form.is_none());
    Ok(())
}

#[tokio::test]
async fn a_failed_read_shows_the_empty_state_and_a_toast() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.set_action_suggestions(apex(), vec![script("test")]);
    daemon.refuse_action_suggestions(Some("permission denied"));
    let (controller, frames) = start(&daemon);
    open_apex(&controller);
    frames
        .until("the editor", |v| editor(v).is_some_and(|e| !e.loading))
        .await?;
    input(&controller, ActionsInput::Suggest);
    let view = frames
        .until("the failure", |v| {
            !v.toasts.is_empty() && suggestions_of(v).is_some_and(|s| s.empty.is_some())
        })
        .await?;
    assert_eq!(view.toasts[0].title, "Could not read package.json");
    let shown = suggestions_of(&view).ok_or_else(|| anyhow::anyhow!("suggestions"))?;
    assert!(shown.open && !shown.loading && shown.rows.is_empty());
    assert_eq!(
        shown.empty.as_deref(),
        Some("No scripts found in package.json")
    );
    Ok(())
}
