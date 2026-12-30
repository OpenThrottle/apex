//! Project action terminals headless (plan 69db36ec): the driver over the in-memory daemon,
//! through the bottom panel (tabs, focus, show and hide), one terminal's output buffer (snapshot,
//! data, lag, the cap), input, resize, stop, restart, dismiss and the exit status. Shell terminals
//! (plan 74423800): New terminal, where it opens, tab stepping, closing the focused tab, and an
//! ended shell closing its tab. Stop reads "Stopping…" until the exit arrives (plan a80e5bd0).
//! Closing a busy shell asks first (plan 01a2445b).

use crate::common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::common::Frames;
use ot_app_core::domain::{CheckoutId, RepositoryId};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::terminal::{BUFFER_CAP, NO_ACCESS_REASON, RESUBSCRIBE_DELAY, TerminalView};
use ot_app_core::{AppConfig, AppView, Intent, StepDirection, Tab, Tone};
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

/// Wait until the buffer of `terminal_id` reaches offset `end` in `epoch`, polling the way a widget
/// pulls (terminal output alone renders no view, so there is no frame to wait on).
async fn buffer_reaches(
    controller: &Controller,
    terminal_id: &str,
    epoch: u64,
    end: u64,
) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    loop {
        let read = controller.terminal_bytes(terminal_id, epoch, u64::MAX);
        if read.is_some_and(|r| r.epoch == epoch && r.end == end) {
            return Ok(());
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(5),
            "timed out waiting for offset {end}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Run `name` through its intent and wait for its terminal to be focused and followed.
async fn run(
    daemon: &MemoryDaemon,
    controller: &Controller,
    frames: &Frames,
    name: &str,
    command: &str,
) -> anyhow::Result<Box<AppView>> {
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
    buffer_reaches(&controller, &shown.terminal_id, shown.epoch, first_end + 20).await?;
    // The same epoch: a UI that drew up to `first_end` asks for the rest only.
    let read = controller
        .terminal_bytes(&shown.terminal_id, shown.epoch, first_end)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!read.reset);
    assert_eq!(read.bytes, b"line one\r\nline two\r\n");
    assert_eq!(read.end, first_end + 20);

    // The daemon sends the scrollback again (the tab attached again, or the client fell behind):
    // it is the bytes held, so nothing is added and a widget has nothing to start over for.
    daemon.terminal_resnapshot(&terminal_id);
    daemon.terminal_print(&terminal_id, b"line three\r\n");
    buffer_reaches(&controller, &shown.terminal_id, shown.epoch, first_end + 32).await?;
    let read = controller
        .terminal_bytes(&shown.terminal_id, shown.epoch, first_end + 20)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!read.reset, "the same epoch");
    assert_eq!(read.bytes, b"line three\r\n", "only the new bytes, once");

    // A snapshot that does not line up (the client missed a stretch) replaces the buffer.
    daemon.terminal_snapshot_at(&terminal_id, 1000, b"fresh\r\n");
    let view = frames
        .until("the new epoch", |v| {
            terminal(v).is_some_and(|t| t.epoch == shown.epoch + 1)
        })
        .await?;
    let now = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let read = controller
        .terminal_bytes(&now.terminal_id, shown.epoch, first_end + 32)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset, "a reader of the old epoch starts over");
    assert_eq!(read.bytes, b"fresh\r\n");
    assert_eq!((now.start_offset, now.end_offset), (1000, 1007));

    // A rendered snapshot (plan 01a2445b) taken after output the client never saw replaces it too:
    // the widget redraws from the screen, not from everything printed.
    daemon.terminal_rendered_snapshot(&terminal_id, 50_000, b"\x1b[1mscreen\x1b[0m\r\n$ ");
    let view = frames
        .until("the rendered epoch", |v| {
            terminal(v).is_some_and(|t| t.epoch == shown.epoch + 2)
        })
        .await?;
    let now = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let read = controller
        .terminal_bytes(&now.terminal_id, shown.epoch + 1, 1007)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset);
    assert_eq!(read.bytes, b"\x1b[1mscreen\x1b[0m\r\n$ ");
    // Output after it is added to it, and the same snapshot sent again changes nothing.
    daemon.terminal_print(&terminal_id, b"ls");
    daemon.terminal_rendered_snapshot(&terminal_id, 50_002, b"rendered again");
    daemon.terminal_print(&terminal_id, b"\r\n");
    buffer_reaches(&controller, &now.terminal_id, now.epoch, now.end_offset + 4).await?;
    let read = controller
        .terminal_bytes(&now.terminal_id, now.epoch, now.end_offset)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert_eq!((read.reset, read.bytes.as_slice()), (false, &b"ls\r\n"[..]));
    Ok(())
}

#[tokio::test]
async fn clearing_a_terminal_redraws_every_widget_from_the_cleared_screen() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Tests", "run").await?;
    let shown = terminal(&view)
        .ok_or_else(|| anyhow::anyhow!("terminal"))?
        .clone();
    let terminal_id = daemon.terminals_now()[0].id.clone();
    daemon.terminal_print(&terminal_id, b"old line\r\n");
    let end = shown.end_offset + 10;
    buffer_reaches(&controller, &shown.terminal_id, shown.epoch, end).await?;

    // ⌘K: the daemon clears, and its replacing snapshot (at the same `end`) is a new epoch.
    controller.intent(Intent::ClearTerminal {
        terminal_id: terminal_id.to_string(),
    });
    let view = frames
        .until("the cleared epoch", |v| {
            terminal(v).is_some_and(|t| t.epoch == shown.epoch + 1)
        })
        .await?;
    assert_eq!(daemon.terminal_clears(), std::slice::from_ref(&terminal_id));
    let now = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    // A widget that drew the old lines (another tab, another window) starts over from nothing.
    let read = controller
        .terminal_bytes(&now.terminal_id, shown.epoch, end)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset);
    assert!(read.bytes.is_empty(), "{:?}", read.bytes);
    // Output after the clear follows on the same epoch.
    daemon.terminal_print(&terminal_id, b"$ ");
    buffer_reaches(&controller, &now.terminal_id, now.epoch, now.end_offset + 2).await?;
    let read = controller
        .terminal_bytes(&now.terminal_id, now.epoch, now.end_offset)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert_eq!((read.reset, read.bytes.as_slice()), (false, &b"$ "[..]));

    // An exited terminal is not cleared.
    daemon.terminal_exit(&terminal_id, TerminalExit::Code(0));
    frames
        .until("the exit", |v| terminal(v).is_some_and(|t| !t.running))
        .await?;
    controller.intent(Intent::ClearTerminal {
        terminal_id: terminal_id.to_string(),
    });
    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    frames.until("settled", |v| v.tab == Tab::Plans).await?;
    assert_eq!(daemon.terminal_clears().len(), 1);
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
    buffer_reaches(&controller, &shown.terminal_id, shown.epoch, total).await?;
    // A reader that is behind the trimmed part is told to start over from what is left.
    let read = controller
        .terminal_bytes(&shown.terminal_id, shown.epoch, 0)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(read.reset);
    assert_eq!(
        (read.from, read.end, read.bytes.len()),
        (total - BUFFER_CAP as u64, total, BUFFER_CAP)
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

    // Another client may have resized it since: using it here sends the same size again.
    controller.intent(Intent::ClaimTerminalSize {
        terminal_id: first.to_string(),
        rows: 40,
        cols: 120,
    });
    frames
        .until("the size claimed", |_| daemon.terminal_resizes().len() == 3)
        .await?;
    assert_eq!(
        daemon.terminal_resizes().last().map(|r| (r.1, r.2)),
        Some((40, 120))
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
) -> anyhow::Result<Box<AppView>> {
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
async fn an_idle_shell_is_open_and_only_a_busy_terminal_pulses_and_counts() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let shell = TerminalId(view.terminal_panel.tabs[0].terminal_id.clone());

    // An idle shell: steady dot, "Open", and not in the toolbar count.
    let panel = &view.terminal_panel;
    let tab = &panel.tabs[0];
    assert!(tab.running && !tab.busy);
    assert_eq!(
        (tab.status_label.as_str(), tab.tone),
        ("Open", Tone::Neutral)
    );
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert!(shown.running && !shown.busy && shown.can_input && shown.can_stop);
    assert_eq!(
        (shown.status_label.as_str(), shown.tone),
        ("Open", Tone::Neutral)
    );
    assert_eq!(panel.running_count, 0);

    // A foreground job: it pulses, reads "Running" and counts.
    daemon.terminal_busy(&shell, true);
    let view = frames
        .until("busy", |v| v.terminal_panel.running_count == 1)
        .await?;
    let tab = &view.terminal_panel.tabs[0];
    assert!(tab.busy);
    assert_eq!(
        (tab.status_label.as_str(), tab.tone),
        ("Running", Tone::Active)
    );
    assert!(terminal(&view).is_some_and(|t| t.busy));

    // A project action is busy from the start, beside the idle shell.
    daemon.terminal_busy(&shell, false);
    let view = run(&daemon, &controller, &frames, "Tests", "cargo nextest run").await?;
    assert_eq!(view.terminal_panel.tabs.len(), 2);
    assert_eq!(view.terminal_panel.running_count, 1);
    let tab = &view.terminal_panel.tabs[1];
    assert!(tab.busy && tab.status_label == "Running");

    // Back to idle, then an exit: neither counts.
    daemon.terminal_exit(&TerminalId(tab.terminal_id.clone()), TerminalExit::Code(0));
    frames
        .until("none busy", |v| v.terminal_panel.running_count == 0)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_retitle_reaches_the_tab_and_the_title_returns_when_the_program_clears_it()
-> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let tab = &view.terminal_panel.tabs[0];
    let shell = TerminalId(tab.terminal_id.clone());
    let opened = tab.title.clone();
    assert_eq!(tab.program, None);

    daemon.terminal_retitled(&shell, "vim notes.md", Some("vim"));
    let view = frames
        .until("retitled", |v| {
            v.terminal_panel.tabs[0].program.as_deref() == Some("vim")
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs[0].title, "vim notes.md");
    assert!(terminal(&view).is_some_and(|t| t.title == "vim notes.md"));

    // The program ends: the daemon sends the title the shell started with.
    daemon.terminal_retitled(&shell, &opened, None);
    let view = frames
        .until("title restored", |v| {
            v.terminal_panel.tabs[0].program.is_none()
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs[0].title, opened);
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
async fn an_ended_shell_closes_its_tab_whether_it_exited_cleanly_or_failed() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    new_terminal(&controller, &frames, 0).await?;
    new_terminal(&controller, &frames, 1).await?;
    let view = new_terminal(&controller, &frames, 2).await?;
    let ids: Vec<TerminalId> = view
        .terminal_panel
        .tabs
        .iter()
        .map(|t| TerminalId(t.terminal_id.clone()))
        .collect();
    assert_eq!(terminal(&view).map(|t| t.is_shell), Some(true));

    // ⌃D or `exit`: the focused last tab closes and the one before it takes the focus.
    daemon.shell_exit(&ids[2], TerminalExit::Code(0));
    let view = frames
        .until("two tabs", |v| v.terminal_panel.tabs.len() == 2)
        .await?;
    assert_eq!(
        view.terminal_panel.focused.as_deref(),
        Some(ids[1].0.as_str())
    );

    // A failed shell closes too, and the daemon is told to forget it.
    daemon.shell_exit(&ids[1], TerminalExit::Code(1));
    let view = frames
        .until("one tab", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    assert_eq!(
        view.terminal_panel.focused.as_deref(),
        Some(ids[0].0.as_str())
    );
    frames
        .until("forgotten", |_| daemon.terminals_now().len() == 1)
        .await?;

    // The last one leaves the empty state.
    daemon.shell_exit(&ids[0], TerminalExit::Signal("Hangup".to_owned()));
    let view = frames
        .until("none", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert_eq!(view.terminal_panel.focused, None);
    assert!(terminal(&view).is_none());
    assert!(daemon.terminals_now().is_empty());
    Ok(())
}

#[tokio::test]
async fn stopping_reads_stopping_with_input_off_until_the_exit_arrives() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.set_stop_delay(Duration::from_millis(400));
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Server", "serve").await?;
    let id = terminal(&view)
        .map(|t| t.terminal_id.clone())
        .ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert!(terminal(&view).is_some_and(|t| t.can_stop && !t.stopping && !t.is_shell));

    controller.intent(Intent::StopTerminal {
        terminal_id: id.clone(),
    });
    let view = frames
        .until("stopping", |v| terminal(v).is_some_and(|t| t.stopping))
        .await?;
    let stopping = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert!(stopping.running, "the process has not ended");
    assert_eq!(stopping.status_label, "Stopping…");
    assert_eq!(view.terminal_panel.tabs[0].status_label, "Stopping…");
    assert!(!stopping.can_stop && !stopping.can_input);
    assert_eq!(stopping.stop_disabled_reason.as_deref(), Some("Stopping…"));
    assert_eq!(stopping.input_disabled_reason.as_deref(), Some("Stopping…"));

    // Input and a second stop are dropped while it is stopping.
    controller.intent(Intent::TerminalInput {
        terminal_id: id.clone(),
        data: b"q\r".to_vec(),
    });
    controller.intent(Intent::StopTerminal { terminal_id: id });
    let view = frames
        .until("ended", |v| terminal(v).is_some_and(|t| !t.running))
        .await?;
    assert!(daemon.terminal_inputs().is_empty());
    let ended = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert!(!ended.stopping);
    assert_eq!(ended.status_label, "Stopped");
    assert_eq!(
        ended.exit_label.as_deref(),
        Some("Ended by signal Terminated")
    );
    assert!(ended.can_restart);
    // A project action keeps its tab.
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    Ok(())
}

#[tokio::test]
async fn stopping_a_shell_closes_its_tab_once_it_ends() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.set_stop_delay(Duration::from_millis(300));
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let id = view.terminal_panel.tabs[0].terminal_id.clone();

    controller.intent(Intent::StopTerminal { terminal_id: id });
    frames
        .until("stopping", |v| terminal(v).is_some_and(|t| t.stopping))
        .await?;
    let view = frames
        .until("closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(terminal(&view).is_none());
    assert!(daemon.terminals_now().is_empty());
    Ok(())
}

// ----- confirm before closing a busy shell (plan 01a2445b) -----

/// The open shell `view` shows, as a terminal id.
fn shell_id(view: &AppView) -> TerminalId {
    TerminalId(view.terminal_panel.tabs[0].terminal_id.clone())
}

#[tokio::test]
async fn an_idle_shell_asks_the_daemon_and_closes_without_a_prompt() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let shell = shell_id(&view);

    controller.intent(Intent::CloseFocusedTerminal);
    let view = frames
        .until("closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(view.terminal_panel.close_confirm.is_none());
    assert_eq!(daemon.foreground_checks(), [shell]);
    assert!(daemon.terminals_now().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_busy_shell_asks_first_and_cancel_keeps_it_running() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let shell = shell_id(&view);
    daemon.terminal_retitled(&shell, "vim notes.md", Some("vim"));
    daemon.terminal_busy(&shell, true);
    frames
        .until("busy", |v| v.terminal_panel.running_count == 1)
        .await?;

    controller.intent(Intent::DismissTerminal {
        terminal_id: shell.0.clone(),
    });
    let view = frames
        .until("the confirm", |v| v.terminal_panel.close_confirm.is_some())
        .await?;
    let confirm = view
        .terminal_panel
        .close_confirm
        .clone()
        .ok_or_else(|| anyhow::anyhow!("confirm"))?;
    assert_eq!(confirm.terminal_id, shell.0);
    assert_eq!(confirm.title, "Terminate the running process in this tab?");
    assert_eq!(confirm.message, "Closing it will end vim.");
    assert_eq!(confirm.detail, "vim notes.md");
    assert_eq!(confirm.process.as_deref(), Some("vim"));
    assert_eq!(
        (
            confirm.confirm_label.as_str(),
            confirm.cancel_label.as_str()
        ),
        ("Terminate", "Cancel")
    );
    assert_eq!(view.terminal_panel.tabs.len(), 1, "nothing closed yet");

    // Cancel (Esc): the shell runs on.
    controller.intent(Intent::CancelCloseTerminal {
        terminal_id: shell.0.clone(),
    });
    let view = frames
        .until("no confirm", |v| v.terminal_panel.close_confirm.is_none())
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    assert_eq!(daemon.terminals_now().len(), 1);

    // ⌘W again, then Terminate: it closes.
    controller.intent(Intent::CloseFocusedTerminal);
    frames
        .until("the confirm again", |v| {
            v.terminal_panel.close_confirm.is_some()
        })
        .await?;
    controller.intent(Intent::ConfirmCloseTerminal {
        terminal_id: shell.0.clone(),
    });
    let view = frames
        .until("closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(view.terminal_panel.close_confirm.is_none());
    assert!(daemon.terminals_now().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_failed_check_still_asks_with_a_generic_message() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let shell = shell_id(&view);
    daemon.set_foreground_fails(true);

    controller.intent(Intent::CloseFocusedTerminal);
    let view = frames
        .until("the confirm", |v| v.terminal_panel.close_confirm.is_some())
        .await?;
    let confirm = view
        .terminal_panel
        .close_confirm
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("confirm"))?;
    assert_eq!(
        confirm.message,
        "Closing it will end the process running in it."
    );
    assert_eq!(confirm.process, None);

    // A confirm for another terminal does nothing.
    controller.intent(Intent::ConfirmCloseTerminal {
        terminal_id: Uuid::nil().to_string(),
    });
    controller.intent(Intent::ConfirmCloseTerminal {
        terminal_id: shell.0.clone(),
    });
    frames
        .until("closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    Ok(())
}

#[tokio::test]
async fn tmux_and_actions_close_without_asking() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = new_terminal(&controller, &frames, 0).await?;
    let shell = shell_id(&view);
    daemon.terminal_retitled(&shell, "tmux", Some("tmux"));
    daemon.terminal_busy(&shell, true);
    frames
        .until("busy", |v| v.terminal_panel.running_count == 1)
        .await?;

    // tmux outlives the tab: no prompt, as in Terminal.app.
    controller.intent(Intent::CloseFocusedTerminal);
    let view = frames
        .until("closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(view.terminal_panel.close_confirm.is_none());
    assert_eq!(daemon.foreground_checks(), [shell]);

    // A running action has its own Stop button: it closes at once, with no check.
    let view = run(&daemon, &controller, &frames, "Server", "serve").await?;
    let action = view.terminal_panel.tabs[0].terminal_id.clone();
    controller.intent(Intent::DismissTerminal {
        terminal_id: action,
    });
    frames
        .until("action closed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert_eq!(daemon.foreground_checks().len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_confirm_goes_when_its_shell_ends_or_is_closed_elsewhere() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    new_terminal(&controller, &frames, 0).await?;
    let view = new_terminal(&controller, &frames, 1).await?;
    let first = shell_id(&view);
    let second = TerminalId(view.terminal_panel.tabs[1].terminal_id.clone());
    daemon.set_foreground_fails(true);

    // The shell ends while the confirm is up: the confirm and the tab go.
    controller.intent(Intent::DismissTerminal {
        terminal_id: first.0.clone(),
    });
    frames
        .until("the confirm", |v| v.terminal_panel.close_confirm.is_some())
        .await?;
    daemon.shell_exit(&first, TerminalExit::Code(0));
    let view = frames
        .until("ended", |v| v.terminal_panel.tabs.len() == 1)
        .await?;
    assert!(view.terminal_panel.close_confirm.is_none());

    // Closed elsewhere (`ot`, another window) while the confirm is up: it goes too.
    controller.intent(Intent::DismissTerminal {
        terminal_id: second.0.clone(),
    });
    frames
        .until("the confirm", |v| v.terminal_panel.close_confirm.is_some())
        .await?;
    daemon.set_foreground_fails(false);
    daemon.dismiss_terminal_elsewhere(&second)?;
    let view = frames
        .until("dismissed", |v| v.terminal_panel.tabs.is_empty())
        .await?;
    assert!(view.terminal_panel.close_confirm.is_none());
    Ok(())
}

/// A sink that draws like a terminal widget (plan a80e5bd0): it pulls the focused terminal's new
/// bytes when told they are ready, and on a render when `on_render` says so, both through the one
/// `(epoch, end)` cursor.
struct Widget {
    frames: Arc<Frames>,
    controller: OnceLock<Controller>,
    on_render: bool,
    drawn: Mutex<Drawn>,
    renders: AtomicUsize,
    ready: Mutex<Vec<Instant>>,
}

#[derive(Default)]
struct Drawn {
    epoch: u64,
    end: u64,
    /// What the widget shows now: cleared on a reset, appended to otherwise.
    shown: Vec<u8>,
    resets: usize,
}

impl Widget {
    fn new(on_render: bool) -> Arc<Self> {
        Arc::new(Self {
            frames: Frames::new(),
            controller: OnceLock::new(),
            on_render,
            drawn: Mutex::new(Drawn::default()),
            renders: AtomicUsize::new(0),
            ready: Mutex::new(Vec::new()),
        })
    }

    fn pull(&self, terminal_id: &str) {
        let Some(controller) = self.controller.get() else {
            return;
        };
        let Ok(mut drawn) = self.drawn.lock() else {
            return;
        };
        let Some(read) = controller.terminal_bytes(terminal_id, drawn.epoch, drawn.end) else {
            return;
        };
        if read.reset {
            drawn.shown.clear();
            drawn.resets += 1;
        }
        drawn.shown.extend_from_slice(&read.bytes);
        (drawn.epoch, drawn.end) = (read.epoch, read.end);
    }

    fn shown(&self) -> Vec<u8> {
        self.drawn
            .lock()
            .map(|d| d.shown.clone())
            .unwrap_or_default()
    }

    fn resets(&self) -> usize {
        self.drawn.lock().map(|d| d.resets).unwrap_or_default()
    }

    fn renders(&self) -> usize {
        self.renders.load(Ordering::SeqCst)
    }

    fn ready(&self) -> Vec<Instant> {
        self.ready.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// Wait until the widget shows exactly `want`.
    async fn shows(&self, want: &[u8]) -> anyhow::Result<()> {
        let started = Instant::now();
        while self.shown() != want {
            anyhow::ensure!(
                started.elapsed() < Duration::from_secs(5),
                "the widget shows {} bytes, not the {} expected",
                self.shown().len(),
                want.len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }
}

impl ViewSink for Widget {
    fn render(&self, view: AppView) {
        self.renders.fetch_add(1, Ordering::SeqCst);
        let id = terminal(&view).map(|t| t.terminal_id.clone());
        self.frames.render(view);
        if let (true, Some(id)) = (self.on_render, id) {
            self.pull(&id);
        }
    }

    fn terminal_bytes_ready(&self, terminal_id: &str) {
        if let Ok(mut ready) = self.ready.lock() {
            ready.push(Instant::now());
        }
        self.pull(terminal_id);
    }
}

fn start_widget(daemon: &MemoryDaemon, widget: &Arc<Widget>) -> Controller {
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
    let sink: Arc<dyn ViewSink> = widget.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    let _ = widget.controller.set(controller.clone());
    controller
}

#[tokio::test]
async fn output_alone_tells_the_widget_and_renders_no_view() -> anyhow::Result<()> {
    let daemon = quick();
    let widget = Widget::new(false);
    let controller = start_widget(&daemon, &widget);
    let view = run(&daemon, &controller, &widget.frames, "Tests", "run").await?;
    let id = daemon.terminals_now()[0].id.clone();
    // The snapshot is a change the view shows; wait for it, and for the app to go quiet.
    widget.shows(b"$ run\r\n").await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (renders, ready) = (widget.renders(), widget.ready().len());

    daemon.terminal_print(&id, b"hello\r\n");
    widget.shows(b"$ run\r\nhello\r\n").await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(widget.ready().len(), ready + 1, "one notification");
    assert_eq!(widget.renders(), renders, "and no render");
    // The last view still says where the buffer stood at the snapshot, which is no matter: the
    // widget pulls from its own cursor.
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    assert_eq!(shown.end_offset, 7);

    // What the view does show still renders: busy, an exit.
    daemon.terminal_busy(&id, true);
    frames_until_busy(&widget, true).await?;
    daemon.terminal_exit(&id, TerminalExit::Code(0));
    widget
        .frames
        .until("the exit", |v| terminal(v).is_some_and(|t| !t.running))
        .await?;
    assert!(widget.renders() > renders);
    Ok(())
}

#[tokio::test]
async fn typing_and_resizing_render_no_view_and_keystrokes_arrive_in_order() -> anyhow::Result<()> {
    let daemon = quick();
    let widget = Widget::new(false);
    let controller = start_widget(&daemon, &widget);
    run(&daemon, &controller, &widget.frames, "Tests", "run").await?;
    let id = daemon.terminals_now()[0].id.clone();
    widget.shows(b"$ run\r\n").await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let renders = widget.renders();

    let typed: Vec<u8> = (0..200_u8).map(|n| b'a' + n % 26).collect();
    for byte in &typed {
        controller.intent(Intent::TerminalInput {
            terminal_id: id.to_string(),
            data: vec![*byte],
        });
    }
    controller.intent(Intent::ResizeTerminal {
        terminal_id: id.to_string(),
        rows: 40,
        cols: 120,
    });
    let started = Instant::now();
    let arrived = loop {
        let arrived: Vec<u8> = daemon
            .terminal_inputs()
            .into_iter()
            .flat_map(|(_, data)| data)
            .collect();
        if arrived.len() >= typed.len() {
            break arrived;
        }
        anyhow::ensure!(started.elapsed() < Duration::from_secs(5), "the keystrokes");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(arrived, typed, "every keystroke, in the order typed");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(widget.renders(), renders, "and no render");
    Ok(())
}

async fn frames_until_busy(widget: &Widget, busy: bool) -> anyhow::Result<()> {
    widget
        .frames
        .until("busy", |v| terminal(v).is_some_and(|t| t.busy == busy))
        .await
        .map(|_| ())
}

#[tokio::test]
async fn a_burst_is_one_notification_a_frame_and_its_tail_is_never_dropped() -> anyhow::Result<()> {
    let daemon = quick();
    let widget = Widget::new(false);
    let controller = start_widget(&daemon, &widget);
    run(&daemon, &controller, &widget.frames, "Noisy", "cat").await?;
    let id = daemon.terminals_now()[0].id.clone();
    widget.shows(b"$ cat\r\n").await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let before = widget.ready().len();

    // A `cat` of a big file: many chunks inside a few frames, then silence.
    let mut want = b"$ cat\r\n".to_vec();
    for n in 0..300_u32 {
        let chunk = format!("line {n:04}\r\n").repeat(40).into_bytes();
        daemon.terminal_print(&id, &chunk);
        want.extend_from_slice(&chunk);
        if n % 50 == 49 {
            // Keep the burst going for a few frames.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    widget.shows(&want).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let burst: Vec<Instant> = widget.ready().split_off(before);
    assert!(
        burst.len() < 30,
        "{} notifications for 300 chunks",
        burst.len()
    );
    // Never two inside one frame (a little slack for the clock the sink reads).
    for pair in burst.windows(2) {
        assert!(
            pair[1] - pair[0] >= Duration::from_millis(12),
            "two notifications {:?} apart",
            pair[1] - pair[0]
        );
    }
    // Nothing lost, nothing twice: the widget shows exactly the bytes, pulled only on ready.
    assert_eq!(widget.shown(), want);
    Ok(())
}

#[tokio::test]
async fn pulls_after_notifications_and_renders_return_every_byte_once_across_a_reset()
-> anyhow::Result<()> {
    let daemon = quick();
    // Pulls on a render as well, as a real widget does, through the same cursor.
    let widget = Widget::new(true);
    let controller = start_widget(&daemon, &widget);
    let view = run(&daemon, &controller, &widget.frames, "Tests", "run").await?;
    let id = daemon.terminals_now()[0].id.clone();
    let terminal_id = view
        .terminal_panel
        .focused
        .clone()
        .ok_or_else(|| anyhow::anyhow!("focused"))?;
    let mut want = b"$ run\r\n".to_vec();
    for n in 0..20 {
        let chunk = format!("out {n}\r\n").into_bytes();
        daemon.terminal_print(&id, &chunk);
        want.extend_from_slice(&chunk);
        tokio::time::sleep(Duration::from_millis(7)).await;
    }
    widget.shows(&want).await?;
    assert_eq!(widget.resets(), 1, "the first draw starts from nothing");

    // The snapshot comes again: it is what the widget has, so nothing is drawn twice.
    daemon.terminal_resnapshot(&id);
    for n in 0..20 {
        let chunk = format!("after {n}\r\n").into_bytes();
        daemon.terminal_print(&id, &chunk);
        want.extend_from_slice(&chunk);
        tokio::time::sleep(Duration::from_millis(7)).await;
    }
    widget.shows(&want).await?;
    assert_eq!(widget.resets(), 1, "kept bytes are not fed again");

    // One that does not line up replaces the buffer: a new epoch, drawn from the start.
    let end = u64::try_from(want.len())?;
    daemon.terminal_snapshot_at(&id, end + 50, b"elsewhere\r\n");
    want = b"elsewhere\r\n".to_vec();
    widget.shows(&want).await?;
    assert_eq!(widget.resets(), 2, "one reset for the new epoch");

    // A widget mounted now (a tab switch, the panel reopened) gets everything from the start.
    let late = controller
        .terminal_bytes(&terminal_id, 0, 0)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(late.reset);
    assert_eq!(late.bytes, want);
    // And one that is current is given nothing again.
    let current = controller
        .terminal_bytes(&terminal_id, late.epoch, late.end)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!current.reset && current.bytes.is_empty());
    Ok(())
}

#[tokio::test]
async fn switching_back_to_a_tab_keeps_what_its_widget_drew() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "First", "one").await?;
    let first = terminal(&view)
        .ok_or_else(|| anyhow::anyhow!("terminal"))?
        .clone();
    let id = daemon.terminals_now()[0].id.clone();
    daemon.terminal_print(&id, b"kept\r\n");
    buffer_reaches(
        &controller,
        &first.terminal_id,
        first.epoch,
        first.end_offset + 6,
    )
    .await?;
    run(&daemon, &controller, &frames, "Second", "two").await?;
    // Output the first tab missed while nobody followed it.
    daemon.terminal_print(&id, b"missed\r\n");

    controller.intent(Intent::FocusTerminal {
        terminal_id: first.terminal_id.clone(),
    });
    let view = frames
        .until("the first tab again", |v| {
            terminal(v).is_some_and(|t| t.title == "First" && !t.loading)
        })
        .await?;
    let again = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    // The client said how much it held (plan 01a2445b), so the daemon sent only what followed.
    assert_eq!(
        daemon.terminal_output_from().last().copied().flatten(),
        Some(first.end_offset + 6)
    );
    assert_eq!(
        again.epoch, first.epoch,
        "the snapshot lined up: no new epoch"
    );
    assert_eq!(again.end_offset, first.end_offset + 6 + 8);
    // A widget that drew the first tab's bytes before the switch is given only the missed ones.
    let read = controller
        .terminal_bytes(&first.terminal_id, first.epoch, first.end_offset + 6)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!read.reset);
    assert_eq!(read.bytes, b"missed\r\n");
    Ok(())
}

#[tokio::test]
async fn a_widget_mounted_late_is_given_the_newest_lines_from_a_line_start() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Noisy", "yes").await?;
    let shown = terminal(&view).ok_or_else(|| anyhow::anyhow!("terminal"))?;
    let id = daemon.terminals_now()[0].id.clone();
    let output: Vec<u8> = (0..6_000)
        .flat_map(|n| format!("line {n}\r\n").into_bytes())
        .collect();
    daemon.terminal_print(&id, &output);
    let total = shown.end_offset + output.len() as u64;
    buffer_reaches(&controller, &shown.terminal_id, shown.epoch, total).await?;
    let late = controller
        .terminal_bytes(&shown.terminal_id, 0, 0)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(late.reset);
    assert_eq!(late.end, total);
    assert_eq!(late.from, total - late.bytes.len() as u64);
    let text = String::from_utf8(late.bytes)?;
    assert!(text.starts_with("line 1000\r\n"), "{:?}", &text[..16]);
    assert_eq!(text.matches('\n').count(), 5_000);
    // The one that is current is given nothing again, and one that fell off the front starts over.
    let current = controller
        .terminal_bytes(&shown.terminal_id, late.epoch, late.end)
        .ok_or_else(|| anyhow::anyhow!("read"))?;
    assert!(!current.reset && current.bytes.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_demo_daemon_searches_a_terminals_printed_lines() -> anyhow::Result<()> {
    use ot_app_core::client::AppClient as _;

    let daemon = quick();
    let (controller, frames) = start(&daemon);
    run(&daemon, &controller, &frames, "Tests", "run").await?;
    let terminal_id = daemon.terminals_now()[0].id.clone();
    daemon.terminal_print(&terminal_id, b"Error one\r\nok\r\nerror two\r\n");

    let any_case = daemon
        .terminals_search(terminal_id.clone(), "ERROR".to_owned(), false, None)
        .await?;
    let lines: Vec<(u32, u16)> = any_case
        .matches
        .iter()
        .map(|m| (m.start_line, m.start_col))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(any_case.matches[1].line_text, "error two");
    assert!(!any_case.truncated);

    let exact = daemon
        .terminals_search(terminal_id.clone(), "error".to_owned(), true, None)
        .await?;
    assert_eq!(exact.matches.len(), 1);

    let capped = daemon
        .terminals_search(terminal_id, "error".to_owned(), false, Some(1))
        .await?;
    assert!(capped.truncated && capped.matches.len() == 1);
    Ok(())
}

fn find_count(view: &AppView) -> Option<&str> {
    view.terminal_panel
        .search
        .as_ref()
        .map(|s| s.count_label.as_str())
}

#[tokio::test]
async fn the_find_bar_searches_the_focused_terminal_and_steps_through_its_matches()
-> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    let view = run(&daemon, &controller, &frames, "Tests", "run").await?;
    assert!(view.terminal_panel.can_find && view.terminal_panel.search.is_none());
    assert_eq!(view.terminal_panel.find_shortcut, "⌘F");
    let terminal_id = daemon.terminals_now()[0].id.clone();
    // Lines 0 to 4: the command, three lines, and the empty row the cursor sits on.
    daemon.terminal_print(&terminal_id, b"Error: one (x)\r\nok\r\nerror: two (x)\r\n");

    controller.intent(Intent::OpenTerminalSearch);
    let view = frames
        .until("the find bar", |v| v.terminal_panel.search.is_some())
        .await?;
    let search = view.terminal_panel.search.as_ref().expect("search");
    assert_eq!(
        (search.query.as_str(), search.count_label.as_str()),
        ("", "")
    );
    assert_eq!(search.focus_request, 1);

    // Searched literally: the parentheses are text, not a group.
    controller.intent(Intent::SetTerminalSearchQuery {
        query: "(x)".to_owned(),
    });
    let view = frames
        .until("two matches", |v| find_count(v) == Some("1 of 2"))
        .await?;
    let current = view
        .terminal_panel
        .search
        .as_ref()
        .and_then(|s| s.current.clone())
        .expect("current");
    // The newest match, on line 3 of 5: one row above the last.
    assert_eq!((current.rows_from_bottom, current.start_col), (1, 11));

    controller.intent(Intent::StepTerminalSearch {
        direction: StepDirection::Next,
    });
    let view = frames
        .until("the older match", |v| find_count(v) == Some("2 of 2"))
        .await?;
    let current = view
        .terminal_panel
        .search
        .as_ref()
        .and_then(|s| s.current.clone())
        .expect("current");
    assert_eq!(current.rows_from_bottom, 3);

    controller.intent(Intent::SetTerminalSearchCaseSensitive {
        case_sensitive: true,
    });
    controller.intent(Intent::SetTerminalSearchQuery {
        query: "error".to_owned(),
    });
    frames
        .until("one exact match", |v| find_count(v) == Some("1 of 1"))
        .await?;
    controller.intent(Intent::SetTerminalSearchQuery {
        query: "nothing here".to_owned(),
    });
    frames
        .until("no matches", |v| find_count(v) == Some("No matches"))
        .await?;

    controller.intent(Intent::CloseTerminalSearch);
    frames
        .until("the bar closed", |v| v.terminal_panel.search.is_none())
        .await?;
    // ⌘F again searches the kept query afresh.
    daemon.terminal_print(&terminal_id, b"nothing here\r\n");
    controller.intent(Intent::OpenTerminalSearch);
    let view = frames
        .until("the reopened bar's answer", |v| {
            find_count(v) == Some("1 of 1")
        })
        .await?;
    let search = view.terminal_panel.search.as_ref().expect("search");
    assert_eq!(search.query, "nothing here");
    assert_eq!(search.focus_request, 2);
    Ok(())
}

#[tokio::test]
async fn find_opens_a_hidden_panel_and_hiding_the_panel_closes_the_bar() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    run(&daemon, &controller, &frames, "Tests", "run").await?;
    controller.intent(Intent::ToggleTerminalPanel);
    frames
        .until("the panel hidden", |v| !v.terminal_panel.open)
        .await?;
    controller.intent(Intent::OpenTerminalSearch);
    frames
        .until("the panel and the bar", |v| {
            v.terminal_panel.open && v.terminal_panel.search.is_some()
        })
        .await?;
    controller.intent(Intent::ToggleTerminalPanel);
    frames
        .until("both hidden", |v| {
            !v.terminal_panel.open && v.terminal_panel.search.is_none()
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn showing_an_empty_panel_starts_one_shell() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    frames
        .until("connected", |v| v.terminal_panel.can_new_terminal)
        .await?;
    // No terminal anywhere: the toggle shows the panel and starts a shell, as + would.
    controller.intent(Intent::ToggleTerminalPanel);
    let view = frames
        .until("the first shell", |v| {
            v.terminal_panel.open
                && v.terminal_panel.tabs.len() == 1
                && terminal(v).is_some_and(|t| t.title.starts_with("zsh · ") && !t.loading)
        })
        .await?;
    assert!(view.terminal_panel.tabs[0].focused);
    assert_eq!(daemon.terminals_now().len(), 1);

    // Hiding and showing a panel that has a tab starts nothing more.
    controller.intent(Intent::ToggleTerminalPanel);
    frames.until("hidden", |v| !v.terminal_panel.open).await?;
    controller.intent(Intent::ToggleTerminalPanel);
    let view = frames
        .until("shown again", |v| {
            v.terminal_panel.open && terminal(v).is_some_and(|t| !t.loading)
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    assert_eq!(daemon.terminals_now().len(), 1);
    Ok(())
}

#[tokio::test]
async fn showing_a_panel_that_has_a_terminal_starts_no_shell() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon);
    run(&daemon, &controller, &frames, "Tests", "cargo nextest run").await?;
    controller.intent(Intent::ToggleTerminalPanel);
    frames.until("hidden", |v| !v.terminal_panel.open).await?;
    controller.intent(Intent::ToggleTerminalPanel);
    let view = frames
        .until("shown again", |v| {
            v.terminal_panel.open && terminal(v).is_some_and(|t| !t.loading && t.end_offset > 0)
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    assert_eq!(view.terminal_panel.tabs[0].title, "Tests");
    assert_eq!(daemon.terminals_now().len(), 1);
    Ok(())
}

/// The app as a paired client of `daemon`.
fn start_paired(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "studio:7420".to_owned(),
        pairing_unavailable: Some("Pair on the computer itself".to_owned()),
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

fn refused(view: &AppView) -> bool {
    view.terminal_panel.new_terminal_disabled_reason.as_deref() == Some(NO_ACCESS_REASON)
}

#[tokio::test]
async fn a_paired_device_without_the_scope_is_told_so_and_asks_once() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.set_terminal_scope(false);
    let action = daemon.add_action(apex(), "Tests", "cargo nextest run", None)?;
    let (controller, frames) = start_paired(&daemon);
    let view = frames.until("terminals refused", refused).await?;
    assert!(!view.terminal_panel.can_new_terminal);
    assert_eq!(view.terminal_panel.empty_text, NO_ACCESS_REASON);
    assert!(view.toasts.is_empty(), "nothing was asked for yet");

    // The repository's actions can be read, not changed.
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: apex().to_string(),
    });
    let view = frames
        .until("the actions", |v| {
            common::repository(v).is_some_and(|r| !r.actions.rows.is_empty())
        })
        .await?;
    let editor = &common::repository(&view)
        .ok_or_else(|| anyhow::anyhow!("repository"))?
        .actions;
    assert_eq!(
        (editor.can_add, editor.add_disabled_reason.as_deref()),
        (false, Some(NO_ACCESS_REASON))
    );
    assert!(!editor.rows[0].can_edit && !editor.rows[0].can_delete);

    // A shortcut or the slash menu can still ask: the reason is said, and the daemon is not asked.
    for intent in [
        Intent::NewTerminal,
        Intent::RunAction {
            action_id: action.id.to_string(),
        },
    ] {
        controller.intent(intent);
    }
    let view = frames.until("both toasts", |v| v.toasts.len() == 2).await?;
    assert!(
        view.toasts
            .iter()
            .all(|t| t.body.as_deref() == Some(NO_ACCESS_REASON)),
        "{:?}",
        view.toasts
    );
    assert!(daemon.terminals_now().is_empty());

    // Longer than the wait before a stream is asked for again.
    tokio::time::sleep(RESUBSCRIBE_DELAY + Duration::from_millis(300)).await;
    assert_eq!(daemon.terminal_list_subscriptions(), 1);
    Ok(())
}

#[tokio::test]
async fn a_paired_device_follows_its_access_across_connections() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start_paired(&daemon);
    new_terminal(&controller, &frames, 0).await?;

    // Lowered: the daemon closes the connection, and the next one has no terminals.
    daemon.set_terminal_scope(false);
    daemon.set_reachable(false);
    frames.until("offline", |v| v.terminal_panel.stale).await?;
    daemon.set_reachable(true);
    let view = frames.until("refused", refused).await?;
    assert!(view.terminal_panel.tabs.is_empty());

    // Raised again: the shell is still there.
    daemon.set_terminal_scope(true);
    daemon.set_reachable(false);
    frames
        .until("offline again", |v| v.terminal_panel.stale)
        .await?;
    daemon.set_reachable(true);
    let view = frames
        .until("allowed", |v| {
            v.terminal_panel.can_new_terminal && !v.terminal_panel.tabs.is_empty()
        })
        .await?;
    assert_eq!(view.terminal_panel.tabs.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_local_client_keeps_asking_a_daemon_without_the_method() -> anyhow::Result<()> {
    let daemon = quick();
    daemon.set_terminal_scope(false);
    let (_controller, frames) = start(&daemon);
    frames
        .until("connected", |v| v.terminal_panel.can_new_terminal)
        .await?;
    tokio::time::sleep(RESUBSCRIBE_DELAY + Duration::from_millis(500)).await;
    assert!(daemon.terminal_list_subscriptions() > 1);
    Ok(())
}
