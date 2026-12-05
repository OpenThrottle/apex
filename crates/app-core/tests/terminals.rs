//! Project action terminals headless (plan 69db36ec): the driver over the in-memory daemon,
//! through the bottom panel (tabs, focus, show and hide), one terminal's output buffer (snapshot,
//! data, lag, the cap), input, resize, stop, restart, dismiss and the exit status. Shell terminals
//! (plan 74423800): New terminal, where it opens, tab stepping, closing the focused tab, and a
//! clean exit closing its tab.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Frames;
use ot_app_core::domain::{CheckoutId, RepositoryId};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::terminal::{BUFFER_CAP, TerminalView};
use ot_app_core::{AppConfig, AppView, Intent, StepDirection, Tab};
use ot_client::{TerminalExit, TerminalId};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

fn apex() -> RepositoryId {
    RepositoryId::from(id(5_001))
}

fn apex_main() -> CheckoutId {
    CheckoutId::from(id(0x1_0000 + 101))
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

fn terminal(view: &AppView) -> Option<&TerminalView> {
    view.terminal_panel.terminal.as_ref()
}

/// Everything the UI would have drawn so far: what the view says is there, read from the buffer.
fn drawn(controller: &Controller, view: &TerminalView) -> Option<(bool, Vec<u8>)> {
    let read = controller.terminal_bytes(&view.terminal_id, 0, 0)?;
    Some((read.reset, read.bytes))
}

/// Run `name` through its intent and wait for its terminal to be focused and followed.
async fn run(
    daemon: &MemoryDaemon,
    controller: &Controller,
    frames: &Frames,
    name: &str,
    command: &str,
) -> anyhow::Result<AppView> {
    let action = daemon.add_action(apex(), name, command, None)?;
    // The action must be known to the app: the editor loads the repository's list.
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: apex().to_string(),
    });
    frames
        .until("the actions", |v| {
            common::repository(v).is_some_and(|r| r.actions.rows.iter().any(|a| a.name == name))
        })
        .await?;
    controller.intent(Intent::RunAction {
        action_id: action.id.to_string(),
    });
    frames
        .until("the terminal followed", |v| {
            v.terminal_panel.open
                && terminal(v).is_some_and(|t| t.title == name && !t.loading && t.end_offset > 0)
        })
        .await
}

#[tokio::test]
async fn running_an_action_shows_the_panel_with_its_tab_and_the_snapshot() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let before = frames
        .until("a first frame", |v| v.tab == Tab::Plans)
        .await?;
    assert!(!before.terminal_panel.open && before.terminal_panel.tabs.is_empty());

    let view = run(&daemon, &controller, &frames, "Tests", "cargo nextest run").await?;
    let panel = &view.terminal_panel;
    assert_eq!(panel.tabs.len(), 1);
    assert_eq!(panel.running_count, 1);
    assert_eq!(
        panel.focused.as_deref(),
        panel.tabs.first().map(|t| t.terminal_id.as_str())
    );
    let tab = &panel.tabs[0];
    assert_eq!(
        (tab.title.as_str(), tab.status_label.as_str()),
        ("Tests", "Running")
    );
    assert!(tab.running && tab.focused);
    // The checkout the run went to names the tab.
    assert_eq!(tab.subtitle.as_deref(), Some("apex"));
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_eq!(shown.command, "cargo nextest run");
    assert!(shown.running && shown.can_input && shown.can_stop && shown.can_restart);
    let (_, bytes) = drawn(&controller, shown).ok_or_else(|| anyhow::anyhow!("bytes"))?;
    assert_eq!(bytes, b"$ cargo nextest run\r\n");
    assert_eq!(daemon.terminals_now()[0].checkout_id, Some(apex_main()));
    Ok(())
}

#[tokio::test]
async fn data_appends_and_a_fresh_snapshot_replaces_the_buffer() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Tests", "run").await?;
    let shown = terminal(&view)
        .ok_or_else(|| anyhow::anyhow!("terminal"))?
        .clone();
    let first_end = shown.end_offset;
    let terminal_id = daemon.terminals_now()[0].id.clone();

    daemon.terminal_print(&terminal_id, b"line one\r\n");
    daemon.terminal_print(&terminal_id, b"line two\r\n");
    let view = frames
        .until("the data", |v| {
            terminal(v).is_some_and(|t| t.end_offset == first_end + 20)
        })
        .await?;
    let now = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    // The same epoch: a UI that drew up to `first_end` asks for the rest only.
    assert_eq!(now.epoch, shown.epoch);
    let read = controller
        .terminal_bytes(&now.terminal_id, shown.epoch, first_end)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!read.reset);
    assert_eq!(read.bytes, b"line one\r\nline two\r\n");
    assert_eq!(read.end, now.end_offset);

    // The client fell behind: the daemon sends the scrollback again, which replaces the buffer.
    daemon.terminal_resnapshot(&terminal_id);
    let view = frames
        .until("the new epoch", |v| {
            terminal(v).is_some_and(|t| t.epoch == shown.epoch + 1)
        })
        .await?;
    let now = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let read = controller
        .terminal_bytes(&now.terminal_id, shown.epoch, first_end + 20)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset, "a reader of the old epoch starts over");
    assert_eq!(read.bytes, b"$ run\r\nline one\r\nline two\r\n");
    assert_eq!(now.end_offset, 27);
    Ok(())
}

#[tokio::test]
async fn the_client_buffer_is_capped_and_trims_the_front() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Noisy", "yes").await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let base = shown.end_offset;
    let terminal_id = daemon.terminals_now()[0].id.clone();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..9 {
        daemon.terminal_print(&terminal_id, &chunk);
    }
    let total = base + 9 * 1024 * 1024;
    let view = frames
        .until("all of it", |v| {
            terminal(v).is_some_and(|t| t.end_offset == total)
        })
        .await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_eq!(shown.end_offset - shown.start_offset, BUFFER_CAP as u64);
    assert_eq!(shown.start_offset, total - BUFFER_CAP as u64);
    // A reader that is behind the trimmed part is told to start over from what is left.
    let read = controller
        .terminal_bytes(&shown.terminal_id, shown.epoch, 0)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset);
    assert_eq!(
        (read.from, read.bytes.len()),
        (shown.start_offset, BUFFER_CAP)
    );
    Ok(())
}

#[tokio::test]
async fn an_exit_records_its_status_and_ends_input() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Tests", "run").await?;
    let terminal_id = TerminalId(
        terminal(&view)
            .map(|t| t.terminal_id.clone())
            .ok_or_else(|| anyhow::anyhow!("terminal"))?,
    );
    daemon.terminal_exit(&terminal_id, TerminalExit::Code(3));
    let view = frames
        .until("the exit", |v| terminal(v).is_some_and(|t| !t.running))
        .await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_eq!(shown.status_label, "Failed (3)");
    assert_eq!(shown.exit_label.as_deref(), Some("Exited with code 3"));
    assert_eq!(shown.exit_code, Some(3));
    assert!(!shown.can_input && !shown.can_stop && shown.can_restart);
    assert_eq!(view.terminal_panel.running_count, 0);
    assert!(!view.terminal_panel.tabs[0].running);
    // Typing into an ended terminal reaches nobody.
    controller.intent(Intent::TerminalInput {
        terminal_id: terminal_id.to_string(),
        data: b"ls\n".to_vec(),
    });
    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    frames.until("settled", |v| v.tab == Tab::Plans).await?;
    assert!(daemon.terminal_inputs().is_empty());
    Ok(())
}

#[tokio::test]
async fn input_resize_stop_and_restart_reach_the_daemon() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Server", "serve").await?;
    let first = TerminalId(
        terminal(&view)
            .map(|t| t.terminal_id.clone())
            .ok_or_else(|| anyhow::anyhow!("terminal"))?,
    );
    controller.intent(Intent::TerminalInput {
        terminal_id: first.to_string(),
        data: b"q\r".to_vec(),
    });
    for (rows, cols) in [(24, 80), (24, 80), (40, 120), (0, 120)] {
        controller.intent(Intent::ResizeTerminal {
            terminal_id: first.to_string(),
            rows,
            cols,
        });
    }
    // A same size is not sent again, and a size of zero is never sent.
    frames
        .until("input and sizes", |_| {
            daemon.terminal_inputs().len() == 1 && daemon.terminal_resizes().len() == 2
        })
        .await?;
    assert_eq!(daemon.terminal_inputs()[0].1, b"q\r");
    assert_eq!(
        daemon
            .terminal_resizes()
            .iter()
            .map(|r| (r.1, r.2))
            .collect::<Vec<_>>(),
        [(24, 80), (40, 120)]
    );

    controller.intent(Intent::StopTerminal {
        terminal_id: first.to_string(),
    });
    let view = frames
        .until("stopped", |v| {
            terminal(v).is_some_and(|t| !t.running && t.status_label == "Stopped")
        })
        .await?;
    assert_eq!(
        terminal(&view).and_then(|t| t.exit_label.as_deref()),
        Some("Ended by signal Terminated")
    );

    // Restart replaces the finished terminal with a new one in focus, in the same checkout.
    controller.intent(Intent::RestartTerminal {
        terminal_id: first.to_string(),
    });
    let view = frames
        .until("the new terminal", |v| {
            v.terminal_panel.tabs.len() == 1
                && terminal(v)
                    .is_some_and(|t| t.running && t.terminal_id != first.to_string() && !t.loading)
        })
        .await?;
    assert_eq!(view.terminal_panel.running_count, 1);
    assert_eq!(daemon.terminals_now()[0].checkout_id, Some(apex_main()));
    Ok(())
}

#[tokio::test]
async fn tabs_focus_dismiss_and_the_panel_toggle() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    run(&daemon, &controller, &frames, "First", "one").await?;
    let view = run(&daemon, &controller, &frames, "Second", "two").await?;
    assert_eq!(view.terminal_panel.tabs.len(), 2);
    let tabs: Vec<String> = view
        .terminal_panel
        .tabs
        .iter()
        .map(|t| t.title.clone())
        .collect();
    assert_eq!(tabs, ["First", "Second"]);
    assert_eq!(terminal(&view).map(|t| t.title.as_str()), Some("Second"));
    let first = view.terminal_panel.tabs[0].terminal_id.clone();
    let second = view.terminal_panel.tabs[1].terminal_id.clone();

    // Focusing a tab follows its output (the daemon is asked again for it).
    let follows = daemon.terminal_output_subscriptions();
    controller.intent(Intent::FocusTerminal {
        terminal_id: first.clone(),
    });
    let view = frames
        .until("the first tab", |v| {
            terminal(v).is_some_and(|t| t.title == "First" && !t.loading && t.end_offset > 0)
        })
        .await?;
    assert!(view.terminal_panel.tabs[0].focused && !view.terminal_panel.tabs[1].focused);
    assert_eq!(daemon.terminal_output_subscriptions(), follows + 1);

    // Hiding the panel stops following; showing it follows again.
    controller.intent(Intent::ToggleTerminalPanel);
    let view = frames.until("hidden", |v| !v.terminal_panel.open).await?;
    assert_eq!(view.terminal_panel.tabs.len(), 2, "the terminals live on");
    controller.intent(Intent::ToggleTerminalPanel);
    frames
        .until("shown again", |v| {
            v.terminal_panel.open && terminal(v).is_some_and(|t| !t.loading && t.end_offset > 0)
        })
        .await?;
    assert_eq!(daemon.terminal_output_subscriptions(), follows + 2);

    // Dismissing the focused tab moves the focus to its neighbour and stops the process.
    controller.intent(Intent::DismissTerminal {
        terminal_id: first.clone(),
    });
    let view = frames
        .until("one tab", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    assert_eq!(
        view.terminal_panel.focused.as_deref(),
        Some(second.as_str())
    );
    assert_eq!(daemon.terminals_now().len(), 1);
    controller.intent(Intent::DismissTerminal {
        terminal_id: second.clone(),
    });
    let view = frames
        .until("no tabs", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(view.terminal_panel.focused.is_none() && view.terminal_panel.terminal.is_none());
    assert!(
        controller.terminal_bytes(&second, 0, 0).is_none(),
        "its bytes are dropped"
    );
    Ok(())
}

#[tokio::test]
async fn terminals_started_elsewhere_and_after_a_reconnect_stay_in_the_list() -> anyhow::Result<()>
{
    let daemon = quick();
    let action = daemon.add_action(apex(), "Watch", "watch", None)?;
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::ToggleTerminalPanel);
    frames
        .until("connected", |v| {
            v.terminal_panel.open && !v.terminal_panel.stale
        })
        .await?;
    // Another client runs the action: the tab appears, and the focus does not move by itself.
    daemon.run_action_elsewhere(action.id, apex_main())?;
    let view = frames
        .until("the tab", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    assert_eq!(view.terminal_panel.tabs[0].status_label, "Running");
    let terminal_id = daemon.terminals_now()[0].id.clone();
    controller.intent(Intent::FocusTerminal {
        terminal_id: terminal_id.to_string(),
    });
    frames
        .until("following", |v| {
            terminal(v).is_some_and(|t| !t.loading && t.end_offset > 0)
        })
        .await?;

    // The connection drops and comes back: the list and the output are followed afresh.
    daemon.set_reachable(false);
    frames.until("offline", |v| v.terminal_panel.stale).await?;
    daemon.terminal_print(&terminal_id, b"while away\r\n");
    daemon.set_reachable(true);
    frames.until("back", |v| !v.terminal_panel.stale).await?;
    // Its end happened while away, or after: either way the list says it ended.
    daemon.terminal_exit(&terminal_id, TerminalExit::Code(0));
    let view = frames
        .until("exited", |v| {
            terminal(v).is_some_and(|t| !t.running && t.status_label == "Done")
        })
        .await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let (_, bytes) = drawn(&controller, shown).ok_or_else(|| anyhow::anyhow!("bytes"))?;
    assert!(
        String::from_utf8_lossy(&bytes).contains("while away"),
        "the snapshot after the reconnect holds what was missed"
    );
    Ok(())
}

/// Send New terminal and wait for a shell tab more than `before` to be focused and followed.
async fn new_terminal(
    controller: &Controller,
    frames: &Frames,
    before: usize,
) -> anyhow::Result<AppView> {
    frames
        .until("connected", |v| v.terminal_panel.can_new_terminal)
        .await?;
    controller.intent(Intent::NewTerminal);
    frames
        .until("a new shell focused", |v| {
            v.terminal_panel.open
                && v.terminal_panel.tabs.len() == before + 1
                && terminal(v).is_some_and(|t| {
                    t.title.starts_with("zsh · ")
                        && v.terminal_panel.tabs.last().map(|tab| &tab.terminal_id)
                            == Some(&t.terminal_id)
                        && !t.loading
                        && t.end_offset > 0
                })
        })
        .await
}

#[tokio::test]
async fn new_terminal_opens_a_shell_in_the_home_folder_and_always_a_new_one() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let empty = frames
        .until("a first frame", |v| v.tab == Tab::Plans)
        .await?;
    let panel = &empty.terminal_panel;
    assert_eq!(panel.new_terminal_label, "New terminal");
    assert_eq!(panel.new_terminal_shortcut, "⌃⇧`");
    assert!(panel.empty_text.starts_with("No terminals."));
    assert!(!panel.can_close_focused && !panel.can_step);

    // Nothing on screen names a repository: the home folder.
    let view = new_terminal(&controller, &frames, 0).await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_eq!(shown.title, "zsh · ~");
    assert!(shown.running && shown.can_input && shown.can_restart);
    assert!(view.terminal_panel.can_close_focused);
    assert_eq!(daemon.terminals_now()[0].checkout_id, None);

    // Typing reaches the shell.
    controller.intent(Intent::TerminalInput {
        terminal_id: shown.terminal_id.clone(),
        data: b"ls\r".to_vec(),
    });
    frames
        .until("the input", |_| {
            daemon
                .terminal_inputs()
                .iter()
                .any(|(_, data)| data == b"ls\r")
        })
        .await?;

    // Always a new shell, never the one already open.
    let view = new_terminal(&controller, &frames, 1).await?;
    assert_eq!(view.terminal_panel.tabs.len(), 2);
    assert!(view.terminal_panel.can_step);
    Ok(())
}

#[tokio::test]
async fn new_terminal_opens_in_the_main_checkout_of_the_repository_on_screen() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: apex().to_string(),
    });
    frames
        .until("the repository", |v| common::repository(v).is_some())
        .await?;
    // The checkouts load with the screen; wait until a run would find one.
    let mut view = None;
    for _ in 0..10 {
        let opened = new_terminal(&controller, &frames, daemon.terminals_now().len()).await?;
        if daemon
            .terminals_now()
            .last()
            .and_then(|t| t.checkout_id)
            .is_some()
        {
            view = Some(opened);
            break;
        }
    }
    let view = view.ok_or_else(|| anyhow::anyhow!("never opened in a checkout"))?;
    assert_eq!(
        daemon.terminals_now().last().and_then(|t| t.checkout_id),
        Some(apex_main())
    );
    assert_eq!(
        terminal(&view).map(|t| t.title.as_str()),
        Some("zsh · apex")
    );
    Ok(())
}

#[tokio::test]
async fn tab_stepping_wraps_and_close_focused_closes_the_focused_tab() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    new_terminal(&controller, &frames, 0).await?;
    new_terminal(&controller, &frames, 1).await?;
    let view = new_terminal(&controller, &frames, 2).await?;
    let ids: Vec<String> = view
        .terminal_panel
        .tabs
        .iter()
        .map(|t| t.terminal_id.clone())
        .collect();
    let focused = |want: &str| {
        let want = want.to_owned();
        move |v: &AppView| v.terminal_panel.focused.as_deref() == Some(want.as_str())
    };

    controller.intent(Intent::StepTerminal {
        direction: StepDirection::Next,
    });
    frames
        .until("wrapped to the first", focused(&ids[0]))
        .await?;
    controller.intent(Intent::StepTerminal {
        direction: StepDirection::Previous,
    });
    frames
        .until("wrapped to the last", focused(&ids[2]))
        .await?;
    controller.intent(Intent::StepTerminal {
        direction: StepDirection::Previous,
    });
    frames.until("the middle", focused(&ids[1])).await?;

    controller.intent(Intent::CloseFocusedTerminal);
    let view = frames
        .until("two tabs", |v| v.terminal_panel.tabs.len() == 2)
        .await?;
    assert_eq!(
        view.terminal_panel.focused.as_deref(),
        Some(ids[2].as_str()),
        "the neighbour after it takes the focus"
    );
    assert!(daemon.terminals_now().iter().all(|t| t.id.0 != ids[1]));
    Ok(())
}

#[tokio::test]
async fn a_clean_exit_closes_the_tab_and_a_failed_one_stays() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    new_terminal(&controller, &frames, 0).await?;
    let view = new_terminal(&controller, &frames, 1).await?;
    let first = TerminalId(view.terminal_panel.tabs[0].terminal_id.clone());
    let second = TerminalId(view.terminal_panel.tabs[1].terminal_id.clone());

    daemon.shell_exit(&second, TerminalExit::Code(0));
    let view = frames
        .until("one tab", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    assert_eq!(
        view.terminal_panel.focused.as_deref(),
        Some(first.0.as_str())
    );

    daemon.shell_exit(&first, TerminalExit::Code(1));
    let view = frames
        .until("failed", |v| {
            terminal(v).is_some_and(|t| !t.running && t.exit_code == Some(1))
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    assert_eq!(view.terminal_panel.tabs[0].status_label, "Failed (1)");

    // Restart opens a fresh shell in the same folder.
    controller.intent(Intent::RestartTerminal {
        terminal_id: first.0.clone(),
    });
    let view = frames
        .until("restarted", |v| {
            terminal(v).is_some_and(|t| t.running && t.terminal_id != first.0)
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    assert_eq!(terminal(&view).map(|t| t.title.as_str()), Some("zsh · ~"));
    Ok(())
}
