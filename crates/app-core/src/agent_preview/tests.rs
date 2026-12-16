use ot_client::domain::{ChatId, RunId};
use ot_client::{BrowserAgentOwner, BrowserAgentTab, BrowserAgentTabs, BrowserTabStream};

use super::*;

fn chat() -> BrowserAgentOwner {
    BrowserAgentOwner::Chat(ChatId::new_v7())
}

fn tab(id: &str, url: &str, title: &str) -> BrowserAgentTab {
    BrowserAgentTab {
        target_id: id.to_owned(),
        url: url.to_owned(),
        title: title.to_owned(),
        held: false,
    }
}

fn list(owner: BrowserAgentOwner, tabs: Vec<BrowserAgentTab>) -> AgentTabsEvent {
    AgentTabsEvent::Tabs(BrowserAgentTabs { owner, tabs })
}

fn input(input: AgentTabsInput) -> AgentTabsEvent {
    AgentTabsEvent::Input(input)
}

fn streamed(commands: &[AgentTabsCommand]) -> Option<(String, u64, BrowserViewport)> {
    commands.iter().find_map(|command| match command {
        AgentTabsCommand::Stream {
            target_id,
            generation,
            viewport,
            ..
        } => Some((target_id.clone(), *generation, *viewport)),
        _ => None,
    })
}

#[test]
fn a_shown_thread_follows_its_agent_tabs_and_streams_the_newest_floating() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    assert_eq!(
        model.show(owner, 2.0),
        [AgentTabsCommand::Subscribe { owner }]
    );
    // No tab yet: nothing floats.
    assert_eq!(model.update(list(owner, Vec::new())), []);
    assert_eq!(model.view(Some(owner)), AgentTabsView::default());

    let commands = model.update(list(
        owner,
        vec![tab(
            "T1",
            "https://github.com/acme/app/pulls",
            "Pull requests",
        )],
    ));
    let (target, generation, viewport) = streamed(&commands).unwrap_or_else(|| panic!("no stream"));
    assert_eq!(target, "T1");
    assert_eq!(
        (viewport.width, viewport.height, viewport.scale),
        (FLOATING_WIDTH, FLOATING_HEIGHT, 2.0)
    );

    let view = model.view(Some(owner));
    let floating = view.floating.unwrap_or_else(|| panic!("not floating"));
    assert!(view.docked.is_none());
    assert_eq!(floating.title, "Pull requests");
    assert_eq!(floating.host, "github.com");
    assert_eq!(floating.count_label, "Agent tab");
    assert!(floating.frame.is_none());
    assert!(floating.placeholder.is_some());

    model.update(AgentTabsEvent::Stream {
        generation,
        item: BrowserTabStream::Frame {
            data: "jpeg".to_owned(),
            page_width: 1280.0,
            page_height: 800.0,
            timestamp: None,
        },
    });
    let floating = model
        .view(Some(owner))
        .floating
        .unwrap_or_else(|| panic!("gone"));
    assert_eq!(floating.frame.map(|f| f.data), Some("jpeg".to_owned()));
    assert!(floating.placeholder.is_none());
    // Another thread's screen draws nothing of it.
    assert_eq!(model.view(Some(chat())), AgentTabsView::default());
}

#[test]
fn a_new_tab_is_watched_and_several_show_a_picker() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.show(owner, 1.0);
    model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    let commands = model.update(list(
        owner,
        vec![
            tab("T1", "https://a.test/", "A"),
            tab("T2", "https://b.test/x", ""),
        ],
    ));
    assert_eq!(streamed(&commands).map(|s| s.0), Some("T2".to_owned()));
    let floating = model
        .view(Some(owner))
        .floating
        .unwrap_or_else(|| panic!("gone"));
    assert_eq!(floating.count_label, "2 agent tabs");
    assert_eq!(floating.title, "b.test");
    assert_eq!(
        floating
            .tabs
            .iter()
            .map(|t| (t.label.as_str(), t.selected))
            .collect::<Vec<_>>(),
        [("A", false), ("b.test", true)]
    );
    // The picker watches the other; an unknown id is ignored.
    let commands = model.update(input(AgentTabsInput::SelectTab {
        target_id: "T1".to_owned(),
    }));
    assert_eq!(
        commands.first(),
        Some(&AgentTabsCommand::Stream {
            owner,
            target_id: "T1".to_owned(),
            generation: 3,
            viewport: model.viewport(),
        })
    );
    assert_eq!(
        model.update(input(AgentTabsInput::SelectTab {
            target_id: "nope".to_owned()
        })),
        []
    );
    // The watched tab closing moves to the one left.
    let commands = model.update(list(owner, vec![tab("T2", "https://b.test/x", "")]));
    assert_eq!(streamed(&commands).map(|s| s.0), Some("T2".to_owned()));
    // The last closing stops the stream and the preview.
    assert_eq!(
        model.update(list(owner, Vec::new())),
        [AgentTabsCommand::Unstream]
    );
    assert_eq!(model.view(Some(owner)), AgentTabsView::default());
}

#[test]
fn collapse_and_close_stop_the_stream_and_a_new_tab_brings_it_back() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.show(owner, 1.0);
    model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));

    assert_eq!(
        model.update(input(AgentTabsInput::ToggleCollapsed)),
        [AgentTabsCommand::Unstream]
    );
    let floating = model
        .view(Some(owner))
        .floating
        .unwrap_or_else(|| panic!("gone"));
    assert!(floating.collapsed);
    assert_eq!(
        streamed(&model.update(input(AgentTabsInput::ToggleCollapsed))).map(|s| s.0),
        Some("T1".to_owned())
    );

    assert_eq!(
        model.update(input(AgentTabsInput::Close)),
        [AgentTabsCommand::Unstream]
    );
    assert_eq!(model.view(Some(owner)), AgentTabsView::default());
    // A change to the same tab keeps it closed.
    assert_eq!(
        model.update(list(owner, vec![tab("T1", "https://a.test/2", "A2")])),
        []
    );
    assert_eq!(model.view(Some(owner)), AgentTabsView::default());
    // A tab it had not before opens it again, on that tab.
    let commands = model.update(list(
        owner,
        vec![
            tab("T1", "https://a.test/2", "A2"),
            tab("T3", "https://c.test/", "C"),
        ],
    ));
    assert_eq!(streamed(&commands).map(|s| s.0), Some("T3".to_owned()));
    assert!(model.view(Some(owner)).floating.is_some());
}

#[test]
fn the_preview_moves_to_the_corner_a_drag_lets_it_go_nearest() {
    assert_eq!(
        PreviewCorner::nearest(10.0, 10.0, 800.0, 600.0),
        PreviewCorner::TopLeft
    );
    assert_eq!(
        PreviewCorner::nearest(700.0, 10.0, 800.0, 600.0),
        PreviewCorner::TopRight
    );
    assert_eq!(
        PreviewCorner::nearest(10.0, 500.0, 800.0, 600.0),
        PreviewCorner::BottomLeft
    );
    assert_eq!(
        PreviewCorner::nearest(700.0, 500.0, 800.0, 600.0),
        PreviewCorner::BottomRight
    );

    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.show(owner, 1.0);
    model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    assert_eq!(
        model.view(Some(owner)).floating.map(|f| f.corner),
        Some(PreviewCorner::BottomRight)
    );
    assert_eq!(
        model.update(input(AgentTabsInput::MoveTo {
            corner: PreviewCorner::TopLeft
        })),
        []
    );
    assert_eq!(
        model.view(Some(owner)).floating.map(|f| f.corner),
        Some(PreviewCorner::TopLeft)
    );
}

#[test]
fn with_the_setting_on_pane_a_new_tab_docks_and_asks_for_the_pane() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.set_float(false);
    model.show(owner, 1.0);
    // Docked while the pane is not on screen: listed, not streamed.
    assert_eq!(
        model.update(list(owner, vec![tab("T1", "https://a.test/", "A")])),
        []
    );
    assert!(model.take_pane_request());
    assert!(!model.take_pane_request());
    let view = model.view(Some(owner));
    assert!(view.floating.is_none());
    assert!(view.docked.is_some());
    // The pane shows: streamed at the docked size.
    let commands = model.update(input(AgentTabsInput::PaneShown { shown: true }));
    let (_, _, viewport) = streamed(&commands).unwrap_or_else(|| panic!("no stream"));
    assert_eq!(
        (viewport.width, viewport.height),
        (DOCKED_WIDTH, DOCKED_HEIGHT)
    );
    // Float: over the chat at the floating size, with no pane request for the next tab.
    model.update(input(AgentTabsInput::Float));
    assert!(model.view(Some(owner)).floating.is_some());
    model.update(list(
        owner,
        vec![
            tab("T1", "https://a.test/", "A"),
            tab("T2", "https://b.test/", "B"),
        ],
    ));
    assert!(!model.take_pane_request());
}

#[test]
fn open_in_pane_docks_a_floating_preview_until_the_thread_changes() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.show(owner, 1.0);
    model.update(input(AgentTabsInput::PaneShown { shown: true }));
    model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    let commands = model.update(input(AgentTabsInput::OpenInPane));
    // The same tab, laid out to the docked size.
    assert!(matches!(
        commands.as_slice(),
        [] | [AgentTabsCommand::Resize { .. }]
    ));
    assert!(model.view(Some(owner)).docked.is_some());
    // Another thread starts floating again, and the first one's follow and stream stop.
    let other = chat();
    let commands = model.show(other, 1.0);
    assert_eq!(
        commands,
        [
            AgentTabsCommand::Unsubscribe,
            AgentTabsCommand::Unstream,
            AgentTabsCommand::Subscribe { owner: other },
        ]
    );
    model.update(list(other, vec![tab("T9", "https://z.test/", "Z")]));
    assert!(model.view(Some(other)).floating.is_some());
    // A list for the thread left behind is ignored.
    assert_eq!(
        model.update(list(owner, vec![tab("T1", "https://a.test/", "A")])),
        []
    );
}

#[test]
fn a_run_page_always_docks_and_streams_while_shown() {
    let owner = BrowserAgentOwner::Run(RunId::new_v7());
    let mut model = AgentTabsModel::new(AgentTabsSlot::Run);
    model.set_float(true);
    model.show(owner, 1.0);
    let commands = model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    assert!(streamed(&commands).is_some());
    assert!(!model.take_pane_request());
    let view = model.view(Some(owner));
    assert!(view.floating.is_none());
    assert!(view.docked.is_some());
    assert_eq!(
        model.update(input(AgentTabsInput::Hide)),
        [AgentTabsCommand::Unsubscribe, AgentTabsCommand::Unstream]
    );
    assert_eq!(model.view(Some(owner)), AgentTabsView::default());
}

#[test]
fn a_stream_that_fails_says_why_and_a_stale_one_is_ignored() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    model.show(owner, 1.0);
    let commands = model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    let (_, generation, _) = streamed(&commands).unwrap_or_else(|| panic!("no stream"));
    // An older stream's frame is dropped.
    model.update(AgentTabsEvent::Stream {
        generation: generation - 1,
        item: BrowserTabStream::Frame {
            data: "old".to_owned(),
            page_width: 1.0,
            page_height: 1.0,
            timestamp: None,
        },
    });
    assert!(
        model
            .view(Some(owner))
            .floating
            .and_then(|f| f.frame)
            .is_none()
    );
    model.update(AgentTabsEvent::StreamFailed {
        generation,
        message: "agent browser tab not found".to_owned(),
    });
    let placeholder = model
        .view(Some(owner))
        .floating
        .and_then(|f| f.placeholder)
        .unwrap_or_default();
    assert!(
        placeholder.contains("agent browser tab not found"),
        "{placeholder}"
    );
}

/// `owner`'s one agent tab `T1`, streamed with a 1280 × 800 frame; the stream's generation.
fn watching(model: &mut AgentTabsModel, owner: BrowserAgentOwner, held: bool) -> u64 {
    model.show(owner, 2.0);
    let mut one = tab("T1", "https://a.test/", "A");
    one.held = held;
    let commands = model.update(list(owner, vec![one]));
    let generation = streamed(&commands).map_or(1, |s| s.1);
    model.update(AgentTabsEvent::Stream {
        generation,
        item: BrowserTabStream::Frame {
            data: "jpeg".to_owned(),
            page_width: 1280.0,
            page_height: 800.0,
            timestamp: None,
        },
    });
    generation
}

fn click_at(x: f64, y: f64) -> BrowserInput {
    BrowserInput::Mouse {
        event: ot_client::BrowserMouseKind::Press,
        x,
        y,
        button: ot_client::BrowserMouseButton::Left,
        click_count: 1,
        modifiers: 0,
    }
}

#[test]
fn take_control_and_hand_back_ask_otd_for_the_selected_tab() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    watching(&mut model, owner, false);
    model.update(input(AgentTabsInput::ToggleCollapsed));

    let commands = model.update(input(AgentTabsInput::TakeControl));
    assert_eq!(
        commands.first(),
        Some(&AgentTabsCommand::Call(AgentTabCall::TakeControl {
            owner,
            target_id: "T1".to_owned(),
        }))
    );
    // Taking control opens a collapsed preview again: the page has to show to be worked in.
    let floating = model.view(Some(owner)).floating.expect("floating");
    assert!(!floating.collapsed);
    // Held is otd's to say.
    assert!(!floating.held);

    let mut held = tab("T1", "https://a.test/", "A");
    held.held = true;
    model.update(list(owner, vec![held]));
    let floating = model.view(Some(owner)).floating.expect("floating");
    assert!(floating.held);
    assert_eq!(
        floating.notice.as_deref(),
        Some("You have control. The agent waits until you hand the tab back.")
    );

    assert_eq!(
        model.update(input(AgentTabsInput::HandBack)),
        [AgentTabsCommand::Call(AgentTabCall::HandBack {
            owner,
            target_id: "T1".to_owned(),
        })]
    );
    model.update(list(owner, vec![tab("T1", "https://a.test/", "A")]));
    let floating = model.view(Some(owner)).floating.expect("floating");
    assert!(!floating.held);
    assert!(floating.notice.is_none());
}

#[test]
fn input_reaches_only_a_held_tab_in_the_pages_own_pixels() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    watching(&mut model, owner, false);
    let page = |input| AgentTabsInput::Page {
        input,
        width: 320.0,
        height: 250.0,
    };
    // Not held: the page area is only watched.
    assert_eq!(model.update(input(page(click_at(10.0, 10.0)))), []);

    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    watching(&mut model, owner, true);
    // A 1280 × 800 page in a 320 × 250 area is drawn a quarter size, 200 high, at the top.
    let commands = model.update(input(page(click_at(160.0, 100.0))));
    let [
        AgentTabsCommand::Call(AgentTabCall::Input {
            target_id,
            viewport,
            input: sent,
            ..
        }),
    ] = commands.as_slice()
    else {
        panic!("one input: {commands:?}")
    };
    assert_eq!(target_id, "T1");
    assert_eq!((viewport.width, viewport.height), (1280.0, 800.0));
    assert_eq!(sent, &click_at(640.0, 400.0));

    // A wide area centres the page across: its left edge is the page's.
    let commands = model.update(input(AgentTabsInput::Page {
        input: BrowserInput::Wheel {
            x: 60.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 10.0,
            modifiers: 0,
        },
        width: 440.0,
        height: 200.0,
    }));
    let [AgentTabsCommand::Call(AgentTabCall::Input { input: sent, .. })] = commands.as_slice()
    else {
        panic!("one input: {commands:?}")
    };
    assert_eq!(
        sent,
        &BrowserInput::Wheel {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 40.0,
            modifiers: 0,
        }
    );
    // Text goes as it is.
    let text = BrowserInput::Text {
        text: "hi".to_owned(),
    };
    assert!(matches!(
        model.update(input(page(text.clone()))).as_slice(),
        [AgentTabsCommand::Call(AgentTabCall::Input { input, .. })] if *input == text
    ));
}

#[test]
fn a_failed_take_is_said_until_the_tabs_change() {
    let owner = chat();
    let mut model = AgentTabsModel::new(AgentTabsSlot::Thread);
    watching(&mut model, owner, false);
    model.update(AgentTabsEvent::CallFailed {
        message: "agent browser tab not found".to_owned(),
    });
    let floating = model.view(Some(owner)).floating.expect("floating");
    assert_eq!(
        floating.notice.as_deref(),
        Some("agent browser tab not found")
    );
    model.update(list(owner, vec![tab("T1", "https://a.test/next", "A")]));
    let floating = model.view(Some(owner)).floating.expect("floating");
    assert!(floating.notice.is_none());
}
