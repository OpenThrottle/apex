use super::DevicesPaneCommand as Command;
use super::DevicesPaneEvent as Event;
use super::DevicesPaneInput as Input;
use super::*;

const PHONE: &str = "ios:A";
const PRO: &str = "ios:B";
const PIXEL: &str = "avd:Pixel_9";

const AREA: DevicesArea = DevicesArea {
    width: 448.0,
    height: 1048.0,
    scale: 2.0,
};

fn device(id: &str, state: HostDeviceState) -> HostDevice {
    HostDevice {
        id: id.to_owned(),
        name: format!("Device {id}"),
        kind: if id == PIXEL {
            HostDeviceKind::AndroidEmulator
        } else {
            HostDeviceKind::IosSimulator
        },
        os_version: Some("27.3".to_owned()),
        state,
        foldable: None,
        problem: None,
        host: None,
        offline: false,
    }
}

fn listed() -> Event {
    Event::Listed(vec![
        device(PHONE, HostDeviceState::Booted),
        device(PRO, HostDeviceState::Shutdown),
        device(PIXEL, HostDeviceState::Booted),
    ])
}

/// The tabs of these devices, the first one selected.
fn tabs(chat_id: ChatId, ids: &[&str]) -> HostDeviceTabs {
    let tabs = ids.iter().enumerate().map(|(index, id)| HostDeviceTab {
        device_id: (*id).to_owned(),
        name: format!("Device {id}"),
        kind: HostDeviceKind::IosSimulator,
        selected: index == 0,
        agent: None,
    });
    HostDeviceTabs {
        chat_id,
        tabs: tabs.collect(),
    }
}

/// A pane on screen whose thread has these tabs.
fn shown(ids: &[&str]) -> (DevicesPaneModel, ChatId, Vec<Command>) {
    let chat = ChatId::new_v7();
    let mut pane = DevicesPaneModel::new(Some(chat));
    pane.set_online(true);
    pane.update(Event::Input(Input::Show { area: AREA }));
    pane.update(listed());
    let commands = pane.update(Event::Tabs(tabs(chat, ids)));
    (pane, chat, commands)
}

fn input(pane: &mut DevicesPaneModel, input: Input) -> Vec<Command> {
    pane.update(Event::Input(input))
}

fn item(pane: &mut DevicesPaneModel, item: HostDeviceStream) -> Vec<Command> {
    let generation = pane.generation;
    pane.update(Event::Stream { generation, item })
}

fn frame(pane: &mut DevicesPaneModel, width: u32, height: u32) {
    let frame = HostDeviceStream::Frame {
        data: "jpeg".to_owned(),
        width,
        height,
        timestamp: 0.0,
    };
    assert!(item(pane, frame).is_empty());
}

/// The device streamed by these commands.
fn streamed(commands: &[Command]) -> Option<&str> {
    commands.iter().find_map(|command| match command {
        Command::Stream { device_id, .. } => Some(device_id.as_str()),
        _ => None,
    })
}

fn touch(phase: HostDeviceTouch, x: f64, y: f64) -> Command {
    Command::Input {
        device_id: PHONE.to_owned(),
        input: HostDeviceInput::Touch { phase, x, y },
    }
}

#[test]
fn a_frame_fits_the_area_and_keeps_its_shape() {
    // 48 points of bezel and margin leave 400 × 1000.
    assert_eq!(
        AREA.frame_size(),
        HostDeviceSize {
            width: 800,
            height: 2000
        }
    );
    // Held by the width, whatever the frame's own size.
    for (width, height) in [(200, 400), (800, 1600)] {
        let place = AREA.place(width, height);
        assert_eq!((place.width, place.height), (400.0, 800.0));
        assert_eq!((place.x, place.y), (24.0, 124.0));
    }
    // Held by the height.
    let place = AREA.place(100, 1000);
    assert_eq!((place.x, place.width), (174.0, 100.0));
    // An area with no room at all still has a size to ask for.
    let none = DevicesArea {
        width: 0.0,
        height: 0.0,
        scale: 1.0,
    };
    assert_eq!(none.frame_size().width, 1);
}

#[test]
fn points_of_the_area_become_fractions_of_the_screen() {
    let (mut pane, _, _) = shown(&[PHONE]);
    let press =
        |pane: &mut DevicesPaneModel, phase, x, y| input(pane, Input::Pointer { phase, x, y });
    let (down, moved, up) = (
        HostDeviceTouch::Down,
        HostDeviceTouch::Move,
        HostDeviceTouch::Up,
    );
    assert!(
        press(&mut pane, down, 224.0, 524.0).is_empty(),
        "no screen yet"
    );
    // At 24, 124 and 400 × 800.
    frame(&mut pane, 200, 400);
    assert_eq!(
        press(&mut pane, down, 224.0, 324.0),
        [touch(down, 0.5, 0.25)]
    );
    assert_eq!(
        press(&mut pane, moved, 124.0, 724.0),
        [touch(moved, 0.25, 0.75)]
    );
    assert!(press(&mut pane, moved, 124.0, 724.0).is_empty());
    // A drag that leaves the screen is held at its edge.
    assert_eq!(
        press(&mut pane, moved, 0.0, 2000.0),
        [touch(moved, 0.0, 1.0)]
    );
    assert_eq!(press(&mut pane, up, 900.0, 524.0), [touch(up, 1.0, 0.5)]);

    // Only a press on the screen counts, and nothing without a press.
    assert!(press(&mut pane, down, 10.0, 524.0).is_empty());
    assert!(press(&mut pane, moved, 224.0, 524.0).is_empty());
    assert!(press(&mut pane, up, 224.0, 524.0).is_empty());

    // Turned: 400 × 200 at 24, 424.
    frame(&mut pane, 400, 200);
    assert_eq!(
        press(&mut pane, down, 124.0, 574.0),
        [touch(down, 0.25, 0.75)]
    );
}

#[test]
fn the_wheel_and_the_keyboard_reach_the_device() {
    let (mut pane, _, _) = shown(&[PHONE]);
    let text = || Input::Text {
        text: "hi".to_owned(),
    };
    assert!(input(&mut pane, text()).is_empty(), "no screen yet");
    frame(&mut pane, 200, 400);
    let sent = |commands: Vec<Command>| match commands.as_slice() {
        [Command::Input { device_id, input }] if device_id == PHONE => Some(input.clone()),
        _ => None,
    };
    let wheel = |x| Input::Wheel {
        x,
        y: 524.0,
        delta_x: 0.0,
        delta_y: 80.0,
    };
    // Down the page: the content goes up.
    assert_eq!(
        sent(input(&mut pane, wheel(224.0))),
        Some(HostDeviceInput::Scroll {
            x: 0.5,
            y: 0.5,
            dx: -0.0,
            dy: -0.1
        })
    );
    assert!(input(&mut pane, wheel(2.0)).is_empty());
    assert_eq!(
        sent(input(&mut pane, text())),
        Some(HostDeviceInput::Text {
            text: "hi".to_owned()
        })
    );
    let modifiers = HostDeviceModifiers {
        meta: true,
        ..HostDeviceModifiers::default()
    };
    let key = "a".to_owned();
    assert_eq!(
        sent(input(
            &mut pane,
            Input::Key {
                key: key.clone(),
                modifiers
            }
        )),
        Some(HostDeviceInput::Key { key, modifiers })
    );
}

#[test]
fn picking_attaches_to_a_running_device_and_starts_a_stopped_one() {
    let (mut pane, chat, _) = shown(&[]);
    let picker = pane.view().picker;
    let rows: Vec<_> = picker
        .iter()
        .flat_map(|picker| &picker.groups)
        .flat_map(|group| &group.devices)
        .map(|row| (row.state_label.as_str(), row.action_label.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("Running", "Attach"),
            ("Off", "Start"),
            ("Running", "Attach")
        ]
    );

    let pick = |id: &str| Input::Pick {
        device_id: id.to_owned(),
    };
    let commands = input(&mut pane, pick(PHONE));
    assert!(matches!(&commands[0], Command::OpenTab { device_id, .. } if device_id == PHONE));
    assert_eq!(streamed(&commands), Some(PHONE));
    assert!(!commands.iter().any(|c| matches!(c, Command::Start { .. })));
    // The list from before the pick does not close the tab again.
    assert!(
        pane.update(Event::Tabs(tabs(chat, &[])))
            .into_iter()
            .next()
            .is_none()
    );
    assert_eq!(pane.view().tabs.len(), 1);
    pane.update(Event::TabsChanged(tabs(chat, &[PHONE])));

    // Under the list nothing streams.
    assert!(input(&mut pane, Input::OpenPicker).contains(&Command::Unstream));
    assert!(pane.view().picker.is_some_and(|picker| picker.can_close));
    let commands = input(&mut pane, pick(PRO));
    let start = Command::Start {
        device_id: PRO.to_owned(),
    };
    assert!(commands.contains(&start));
    assert_eq!(streamed(&commands), None, "not before it is starting");
    assert_eq!(pane.view().tabs.len(), 2);
    let starting = Some("Starting Device ios:B…".to_owned());
    assert_eq!(pane.view().stage.map(|stage| stage.message), starting);
    // Once: Try again or another pick does not start it twice.
    assert!(!input(&mut pane, pick(PRO)).contains(&start));

    let commands = pane.update(Event::Started(device(PRO, HostDeviceState::Booting)));
    assert_eq!(streamed(&commands), Some(PRO));
    assert_eq!(pane.view().stage.map(|stage| stage.message), starting);
    frame(&mut pane, 200, 400);
    assert!(pane.view().screen.is_some() && pane.view().stage.is_none());
}

#[test]
fn a_client_that_may_not_start_devices_can_still_attach() {
    let (mut pane, _, _) = shown(&[PRO]);
    pane.set_read_only(true);
    let pick = Input::Pick {
        device_id: PRO.to_owned(),
    };
    assert!(input(&mut pane, pick).is_empty());
    assert!(input(&mut pane, Input::Connect).is_empty());
    assert_eq!(pane.view().stage.and_then(|stage| stage.action_label), None);
    let pick = Input::Pick {
        device_id: PHONE.to_owned(),
    };
    assert_eq!(streamed(&input(&mut pane, pick)), Some(PHONE));
}

#[test]
fn a_client_that_may_not_start_devices_sees_the_running_ones_first() {
    let (mut pane, _, _) = shown(&[]);
    let order = |pane: &DevicesPaneModel| -> Vec<Vec<bool>> {
        let groups = pane.view().picker.expect("the list").groups;
        let rows = groups.iter().map(|group| group.devices.iter());
        rows.map(|rows| rows.map(|row| row.enabled).collect())
            .collect()
    };
    let before = order(&pane);
    assert!(before.iter().flatten().all(|enabled| *enabled));
    pane.set_read_only(true);
    let after = order(&pane);
    assert_eq!(after.len(), before.len());
    assert!(after.iter().flatten().any(|enabled| !enabled));
    for rows in &after {
        assert!(rows.is_sorted_by_key(|enabled| !enabled), "{after:?}");
    }
    assert!(after.is_sorted_by_key(|rows| !rows[0]), "{after:?}");
}

#[test]
fn closing_a_tab_ends_its_stream_and_leaves_the_device_running() {
    let (mut pane, chat, commands) = shown(&[PHONE, PIXEL]);
    assert_eq!(streamed(&commands), Some(PHONE));
    frame(&mut pane, 200, 400);
    let first = pane.generation;
    let close = |id: &str| Input::CloseTab {
        device_id: id.to_owned(),
    };
    let closed = |id: &str| Command::CloseTab {
        chat_id: chat,
        device_id: id.to_owned(),
    };
    // The next tab's stream replaces it.
    let commands = input(&mut pane, close(PHONE));
    assert_eq!(streamed(&commands), Some(PIXEL));
    assert!(commands.contains(&closed(PHONE)));
    assert!(pane.view().screen.is_none(), "not the closed device's");
    let late = HostDeviceStream::Closed {
        reason: "gone".to_owned(),
    };
    pane.update(Event::Stream {
        generation: first,
        item: late,
    });
    assert!(pane.stream.is_some(), "a late item of the old stream");

    // The last one leaves the list. Nothing shuts the device down.
    let commands = input(&mut pane, close(PIXEL));
    assert_eq!(commands, [Command::Unstream, closed(PIXEL), Command::List]);
    assert!(pane.view().picker.is_some_and(|picker| !picker.can_close));
}

#[test]
fn a_helper_that_is_installed_first_is_said_until_the_screen_shows() {
    let (mut pane, _, _) = shown(&[PHONE]);
    let generation = pane.generation;
    let message = "Updating the simulator helper on studio…".to_owned();
    pane.update(Event::Stream {
        generation,
        item: HostDeviceStream::Preparing {
            message: message.clone(),
        },
    });
    let said = |pane: &DevicesPaneModel| pane.view().stage.map(|stage| stage.message);
    assert_eq!(said(&pane), Some(message));
    frame(&mut pane, 200, 400);
    assert_eq!(said(&pane), None);
}

#[test]
fn a_device_streams_only_while_its_tab_shows() {
    let (mut pane, chat, _) = shown(&[PHONE, PIXEL]);
    frame(&mut pane, 200, 400);
    input(
        &mut pane,
        Input::Pointer {
            phase: HostDeviceTouch::Down,
            x: 224.0,
            y: 524.0,
        },
    );
    // Hidden in the middle of a press: the finger is lifted first.
    assert_eq!(
        input(&mut pane, Input::Hide),
        [
            touch(HostDeviceTouch::Up, 0.5, 0.5),
            Command::Unstream,
            Command::UnsubscribeTabs
        ]
    );
    let commands = input(&mut pane, Input::Show { area: AREA });
    assert!(commands.contains(&Command::SubscribeTabs { chat_id: chat }));
    assert_eq!(streamed(&commands), Some(PHONE));

    let select = Input::SelectTab {
        device_id: PIXEL.to_owned(),
    };
    assert_eq!(streamed(&input(&mut pane, select)), Some(PIXEL));

    // Another thread's pane takes over, and the connection comes back.
    let other = ChatId::new_v7();
    assert!(pane.retarget(Some(other)).contains(&Command::Unstream));
    input(&mut pane, Input::Show { area: AREA });
    assert_eq!(
        streamed(&pane.update(Event::Tabs(tabs(other, &[PHONE])))),
        Some(PHONE)
    );
    assert!(pane.set_online(false).is_empty());
    assert!(pane.view().screen.is_none());
    assert_eq!(streamed(&pane.set_online(true)), Some(PHONE));
}

#[test]
fn a_device_of_another_machine_names_it_and_waits_for_it() {
    const REMOTE: &str = "ssh://me@studio:2222/ios:A";
    let remote = |offline: bool| HostDevice {
        host: Some("me@studio:2222".to_owned()),
        offline,
        problem: offline.then(|| "timed out".to_owned()),
        ..device(
            REMOTE,
            if offline {
                HostDeviceState::Shutdown
            } else {
                HostDeviceState::Booted
            },
        )
    };
    let (mut pane, _, _) = shown(&[REMOTE]);
    // Its machine went away under the stream.
    let gone = HostDeviceStream::Closed {
        reason: "the connection was lost".to_owned(),
    };
    assert_eq!(item(&mut pane, gone), [Command::List]);
    pane.update(Event::Listed(vec![remote(true)]));
    let view = pane.view();
    assert_eq!(
        view.tabs[0].title,
        format!("Device {REMOTE} · me@studio:2222")
    );
    let stage = view.stage.expect("no screen");
    assert_eq!(
        stage.message,
        format!("Device {REMOTE} is offline: timed out")
    );
    assert_eq!(stage.action_label.as_deref(), Some("Try again"));
    // Trying again asks for the devices, and starts nothing.
    assert_eq!(input(&mut pane, Input::Connect), [Command::List]);
    let commands = pane.update(Event::Listed(vec![remote(false)]));
    assert_eq!(streamed(&commands), Some(REMOTE));

    let notice = pane.view().notice.expect("says where localhost is");
    assert!(notice.message.contains("localhost is me@studio:2222"));
    assert_eq!(
        notice.command,
        "ssh -R 3000:localhost:3000 -p 2222 me@studio"
    );
    input(&mut pane, Input::DismissNotice);
    assert_eq!(pane.view().notice, None);

    input(&mut pane, Input::OpenPicker);
    pane.update(Event::Listed(vec![remote(true)]));
    let row =
        |pane: &DevicesPaneModel| pane.view().picker.expect("list").groups[0].devices[0].clone();
    let away = row(&pane);
    assert_eq!(away.detail, "iOS 27.3 · me@studio:2222");
    assert_eq!(
        (away.state_label.as_str(), away.enabled),
        ("Offline", false)
    );
    assert_eq!(away.note.as_deref(), Some("timed out"));
    let device_id = REMOTE.to_owned();
    assert!(input(&mut pane, Input::Pick { device_id }).is_empty());
}

#[test]
fn a_kept_tab_of_a_device_that_is_off_offers_start() {
    // As after a restart: the tab is there, and nothing starts by itself.
    let (mut pane, _, commands) = shown(&[PRO]);
    assert!(commands.is_empty(), "{commands:?}");
    let stage = |pane: &DevicesPaneModel| {
        let stage = pane.view().stage;
        stage.map(|stage| (stage.message, stage.action_label.unwrap_or_default()))
    };
    let off = Some(("Device ios:B is off".to_owned(), "Start".to_owned()));
    assert_eq!(stage(&pane), off);
    assert_eq!(
        input(&mut pane, Input::Connect),
        [Command::Start {
            device_id: PRO.to_owned()
        }]
    );
    pane.update(Event::Started(device(PRO, HostDeviceState::Booting)));
    frame(&mut pane, 200, 400);

    // Shut down elsewhere: said, and not started or tried again until asked.
    let gone = HostDeviceStream::Closed {
        reason: "it was shut down".to_owned(),
    };
    assert_eq!(item(&mut pane, gone), [Command::List]);
    assert_eq!(
        stage(&pane),
        Some((
            "Device ios:B: it was shut down".to_owned(),
            "Try again".to_owned()
        ))
    );
    assert!(pane.update(listed()).is_empty());
    assert_eq!(stage(&pane), off);

    // A start that fails says why.
    input(&mut pane, Input::Connect);
    pane.update(Event::StartFailed {
        device_id: PRO.to_owned(),
        message: "no space".to_owned(),
    });
    assert_eq!(pane.view().error.as_deref(), Some("no space"));
    let mut failed = device(PRO, HostDeviceState::Shutdown);
    failed.problem = Some("no space".to_owned());
    pane.update(Event::Listed(vec![failed]));
    assert_eq!(
        stage(&pane).map(|(message, _)| message),
        Some("Device ios:B did not start: no space".to_owned())
    );
}

#[test]
fn a_resize_waits_for_the_stream_to_have_a_name() {
    let (mut pane, _, _) = shown(&[PHONE]);
    let area = |height| Input::Resize {
        area: DevicesArea { height, ..AREA },
    };
    assert!(input(&mut pane, area(548.0)).is_empty());
    let size = |height| HostDeviceSize { width: 800, height };
    assert_eq!(
        item(&mut pane, HostDeviceStream::Attached { viewer: 7 }),
        [Command::Resize {
            viewer: 7,
            size: size(1000)
        }]
    );
    assert!(input(&mut pane, area(548.0)).is_empty(), "the same size");
    assert_eq!(
        input(&mut pane, area(1048.0)),
        [Command::Resize {
            viewer: 7,
            size: size(2000)
        }]
    );
}

#[test]
fn a_change_that_fails_reads_the_tabs_again() {
    let (mut pane, chat, _) = shown(&[PHONE]);
    input(
        &mut pane,
        Input::CloseTab {
            device_id: PHONE.to_owned(),
        },
    );
    let failed = Event::TabsFailed {
        message: "no".to_owned(),
    };
    assert_eq!(
        pane.update(failed),
        [Command::SubscribeTabs { chat_id: chat }]
    );
    assert_eq!(pane.view().error.as_deref(), Some("no"));
    pane.update(Event::Tabs(tabs(chat, &[PHONE])));
    assert_eq!(pane.view().tabs.len(), 1);
    input(&mut pane, Input::DismissError);
    assert_eq!(pane.view().error, None);
}

fn tool(pane: &DevicesPaneModel, tool: DeviceTool) -> DeviceToolView {
    let tools = pane.view().toolbar;
    let found = tools.into_iter().find(|view| view.tool == tool);
    found.unwrap_or_else(|| panic!("{tool:?} is not in the toolbar"))
}

fn press(pane: &mut DevicesPaneModel, tool: DeviceTool) -> Vec<Command> {
    input(pane, Input::Tool { tool })
}

/// A pane that shows the running foldable emulator, and whatever is said of its tab's kind.
fn emulator(kind: HostDeviceKind, foldable: Option<bool>) -> DevicesPaneModel {
    let (mut pane, chat, _) = shown(&[]);
    let mut list = tabs(chat, &[PIXEL]);
    list.tabs[0].kind = kind;
    pane.update(Event::Tabs(list));
    pane.update(Event::Listed(vec![HostDevice {
        kind,
        foldable,
        ..device(PIXEL, HostDeviceState::Booted)
    }]));
    frame(&mut pane, 200, 400);
    pane
}

#[test]
fn a_turned_device_is_pointed_at_where_it_shows() {
    let (mut pane, _, _) = shown(&[PHONE]);
    frame(&mut pane, 200, 400);
    let rotate = |rotation| Command::Rotate {
        device_id: PHONE.to_owned(),
        rotation,
    };
    assert_eq!(
        press(&mut pane, DeviceTool::RotateLeft),
        [rotate(HostDeviceRotation::Left)]
    );
    assert_eq!(
        press(&mut pane, DeviceTool::RotateRight),
        [rotate(HostDeviceRotation::Right)]
    );
    let shape = |pane: &DevicesPaneModel| {
        let screen = pane.view().screen;
        screen.map(|at| (at.x, at.y, at.width, at.height))
    };
    assert_eq!(shape(&pane), Some((24.0, 124.0, 400.0, 800.0)));
    // The stream follows: the same point of the area is now another one of the screen.
    frame(&mut pane, 400, 200);
    assert_eq!(shape(&pane), Some((24.0, 424.0, 400.0, 200.0)));
    let down = |x, y| Input::Pointer {
        phase: HostDeviceTouch::Down,
        x,
        y,
    };
    assert!(input(&mut pane, down(224.0, 324.0)).is_empty(), "above it");
    assert_eq!(
        input(&mut pane, down(324.0, 474.0)),
        [touch(HostDeviceTouch::Down, 0.75, 0.25)]
    );
}

#[test]
fn a_button_the_device_does_not_have_says_why() {
    let off = |pane: &DevicesPaneModel, which| {
        let view = tool(pane, which);
        (!view.enabled).then_some(view.tip)
    };
    let says = |text: &str| Some(text.to_owned());
    let (mut pane, _, _) = shown(&[PHONE]);
    assert_eq!(
        off(&pane, DeviceTool::Home),
        says("The screen of Device ios:A is not on show")
    );
    frame(&mut pane, 200, 400);
    assert_eq!(off(&pane, DeviceTool::Home), None);
    assert_eq!(off(&pane, DeviceTool::Recents), None);
    assert_eq!(
        off(&pane, DeviceTool::Back),
        says("An iOS Simulator has no Back button")
    );
    for which in [DeviceTool::Fold, DeviceTool::Unfold] {
        assert_eq!(off(&pane, which), says("Device ios:A does not fold"));
    }
    for which in [DeviceTool::Back, DeviceTool::Fold] {
        assert!(press(&mut pane, which).is_empty());
    }
    pane.set_read_only(true);
    assert_eq!(
        off(&pane, DeviceTool::PowerOff),
        says("Only the computer it is on can shut it down")
    );

    let mut pane = emulator(HostDeviceKind::AndroidEmulator, Some(true));
    assert!(pane.view().toolbar.iter().all(|view| view.enabled));
    for (which, folded) in [(DeviceTool::Fold, true), (DeviceTool::Unfold, false)] {
        let device_id = PIXEL.to_owned();
        assert_eq!(
            press(&mut pane, which),
            [Command::Fold { device_id, folded }]
        );
    }
    let device_id = PIXEL.to_owned();
    let button = HostDeviceButton::Back;
    assert_eq!(
        press(&mut pane, DeviceTool::Back),
        [Command::Button { device_id, button }]
    );

    let pane = emulator(HostDeviceKind::AndroidPhysical, Some(true));
    assert_eq!(
        off(&pane, DeviceTool::Fold),
        says("A phone is folded by hand")
    );
    assert_eq!(
        off(&pane, DeviceTool::PowerOff),
        says("A phone is turned off by hand")
    );
}

#[test]
fn power_off_asks_first_and_shuts_the_device_down() {
    let (mut pane, _, _) = shown(&[PHONE]);
    frame(&mut pane, 200, 400);
    assert!(press(&mut pane, DeviceTool::PowerOff).is_empty());
    let asked = pane.view().confirm.map(|confirm| confirm.message);
    assert_eq!(
        asked.as_deref(),
        Some("Shut down Device ios:A? Its open apps are closed.")
    );
    assert!(input(&mut pane, Input::CancelPowerOff).is_empty());
    assert_eq!(pane.view().confirm, None);
    assert!(
        input(&mut pane, Input::ConfirmPowerOff).is_empty(),
        "nothing was asked"
    );

    press(&mut pane, DeviceTool::PowerOff);
    let device_id = || PHONE.to_owned();
    assert_eq!(
        input(&mut pane, Input::ConfirmPowerOff),
        [Command::Stop {
            device_id: device_id()
        }]
    );
    assert!(!tool(&pane, DeviceTool::PowerOff).enabled);
    let gone = HostDeviceStream::Closed {
        reason: "it was shut down".to_owned(),
    };
    assert_eq!(item(&mut pane, gone), [Command::List]);
    let stage = |pane: &DevicesPaneModel| pane.view().stage.map(|stage| stage.message);
    assert_eq!(stage(&pane).as_deref(), Some("Shutting down Device ios:A…"));
    // The list that was asked for before it had stopped still says it runs: it is read again.
    assert!(
        pane.update(Event::Stopped {
            device_id: device_id()
        })
        .is_empty()
    );
    assert_eq!(pane.update(listed()), [Command::List]);
    pane.update(Event::Listed(vec![device(
        PHONE,
        HostDeviceState::Shutdown,
    )]));
    assert_eq!(stage(&pane).as_deref(), Some("Device ios:A is off"));
    assert_eq!(tool(&pane, DeviceTool::PowerOff).tip, "It is off");
}

#[test]
fn the_3d_view_turns_with_a_drag_and_touches_nothing() {
    let (mut pane, _, _) = shown(&[PHONE]);
    frame(&mut pane, 200, 400);
    let at = |phase, x, y| Input::Pointer { phase, x, y };
    // A finger that is down is lifted.
    input(&mut pane, at(HostDeviceTouch::Down, 224.0, 524.0));
    assert_eq!(
        press(&mut pane, DeviceTool::ThreeD),
        [touch(HostDeviceTouch::Up, 0.5, 0.5)]
    );
    let tilt = |pane: &DevicesPaneModel| pane.view().screen.and_then(|screen| screen.tilt);
    assert_eq!(tilt(&pane), Some(TILT));
    assert!(tool(&pane, DeviceTool::ThreeD).on);
    for (phase, x, y) in [
        (HostDeviceTouch::Down, 100.0, 100.0),
        (HostDeviceTouch::Move, 150.0, 75.0),
        (HostDeviceTouch::Up, 150.0, 75.0),
        // Not held any more.
        (HostDeviceTouch::Move, 400.0, 400.0),
    ] {
        assert!(input(&mut pane, at(phase, x, y)).is_empty());
    }
    let turned = DeviceTiltView {
        yaw: TILT.yaw + 20.0,
        pitch: TILT.pitch + 10.0,
    };
    assert_eq!(tilt(&pane), Some(turned));
    input(&mut pane, at(HostDeviceTouch::Down, 0.0, 0.0));
    input(&mut pane, at(HostDeviceTouch::Move, 9000.0, 0.0));
    assert_eq!(tilt(&pane).map(|tilt| tilt.yaw), Some(MOST_TILT));
    input(&mut pane, Input::ResetTilt);
    assert_eq!(tilt(&pane), Some(TILT));
    press(&mut pane, DeviceTool::ThreeD);
    assert_eq!(tilt(&pane), None);
    assert_eq!(
        input(&mut pane, at(HostDeviceTouch::Down, 224.0, 524.0)),
        [touch(HostDeviceTouch::Down, 0.5, 0.5)]
    );
}

#[test]
fn the_tools_drawer_opens_beside_the_screen_and_asks_the_device() {
    let (mut pane, _, _) = shown(&[PHONE]);
    assert!(press(&mut pane, DeviceTool::Tools).is_empty(), "no screen");
    let waiting = pane.view().drawer.and_then(|drawer| drawer.message);
    assert_eq!(
        waiting.as_deref(),
        Some("The screen of Device ios:A is not on show")
    );
    press(&mut pane, DeviceTool::Tools);
    assert_eq!(pane.view().drawer, None);
    frame(&mut pane, 200, 400);
    let device_id = || PHONE.to_owned();
    assert_eq!(
        press(&mut pane, DeviceTool::Tools),
        [Command::Controls {
            device_id: device_id()
        }]
    );
    assert!(tool(&pane, DeviceTool::Tools).on);

    // The element picked is outlined on the screen, until the device is touched.
    pane.update(Event::Inspected {
        device_id: device_id(),
        inspection: Ok(HostDeviceInspection {
            app: None,
            width: 100.0,
            height: 200.0,
            elements: vec![ot_client::HostDeviceElement {
                depth: 0,
                role: "Button".to_owned(),
                label: String::new(),
                x: 25.0,
                y: 50.0,
                width: 50.0,
                height: 10.0,
            }],
        }),
    });
    let select = DeviceDrawerInput::Select { index: 0 };
    input(&mut pane, Input::Drawer { input: select });
    let outline = |pane: &DevicesPaneModel| pane.view().screen.and_then(|s| s.outline);
    let expected = DeviceOutlineView {
        x: 100.0,
        y: 200.0,
        width: 200.0,
        height: 40.0,
    };
    assert_eq!(outline(&pane), Some(expected));
    input(
        &mut pane,
        Input::Pointer {
            phase: HostDeviceTouch::Down,
            x: 224.0,
            y: 524.0,
        },
    );
    assert_eq!(outline(&pane), None);

    // It stays open for the next tab, and is not drawn under the list.
    input(&mut pane, Input::OpenPicker);
    assert_eq!(pane.view().drawer, None);
    input(&mut pane, Input::ClosePicker);
    assert!(pane.view().drawer.is_some());
}

#[test]
fn an_agents_device_can_be_taken_and_handed_back() {
    let (mut pane, chat_id, _) = shown(&[PHONE, PRO]);
    assert_eq!(pane.view().agent, None);
    assert!(input(&mut pane, Input::TakeControl).is_empty(), "no agent");

    let with = |held| {
        let mut list = tabs(chat_id, &[PHONE, PRO]);
        list.tabs[0].agent = Some(ot_client::HostDeviceAgentUse { held });
        list
    };
    pane.update(Event::Tabs(with(false)));
    let strip = pane.view().agent.expect("a strip");
    assert_eq!(
        (strip.held, strip.action_label.as_str()),
        (false, "Take control")
    );

    let device_id = PHONE.to_owned();
    let taken = input(&mut pane, Input::TakeControl);
    assert_eq!(taken, [Command::TakeControl { chat_id, device_id }]);
    let strip = pane.view().agent.expect("a strip");
    assert!(strip.held, "at once");
    assert_eq!(strip.action_label, "Hand back");
    // A list from before it does not undo it.
    pane.update(Event::Tabs(with(false)));
    assert!(pane.view().agent.is_some_and(|strip| strip.held));
    pane.update(Event::TabsChanged(with(true)));

    let device_id = PHONE.to_owned();
    let back = input(&mut pane, Input::HandBack);
    assert_eq!(back, [Command::HandBack { chat_id, device_id }]);
    pane.update(Event::TabsChanged(with(false)));
    assert!(pane.view().agent.is_some_and(|strip| !strip.held));
}

#[test]
fn a_device_an_agent_started_is_listed_again() {
    let (mut pane, chat_id, _) = shown(&[PHONE]);
    let mut list = tabs(chat_id, &[PRO]);
    list.tabs[0].agent = Some(ot_client::HostDeviceAgentUse { held: false });
    // The list says it is off, which it is not any more.
    assert_eq!(
        pane.update(Event::Tabs(list)),
        [Command::Unstream, Command::List]
    );
    let started = pane.update(Event::Listed(vec![device(PRO, HostDeviceState::Booting)]));
    assert_eq!(streamed(&started), Some(PRO));
}

/// The small area over the chat.
const SMALL_AREA: DevicesArea = DevicesArea {
    width: 218.0,
    height: 420.0,
    scale: 2.0,
};

fn float(pane: &mut DevicesPaneModel, over: DeviceFloatInput) -> Vec<Command> {
    input(pane, Input::Float { input: over })
}

/// A thread on screen without its pane.
fn watched() -> (DevicesPaneModel, ChatId) {
    let chat = ChatId::new_v7();
    let mut pane = DevicesPaneModel::new(Some(chat));
    pane.set_online(true);
    let watch = float(&mut pane, DeviceFloatInput::Watch);
    assert_eq!(watch, [Command::SubscribeTabs { chat_id: chat }]);
    (pane, chat)
}

/// The tabs, with the agent using these.
fn used(chat_id: ChatId, ids: &[&str], agents: &[&str], held: bool) -> Event {
    let mut list = tabs(chat_id, ids);
    for tab in &mut list.tabs {
        if agents.contains(&tab.device_id.as_str()) {
            tab.agent = Some(ot_client::HostDeviceAgentUse { held });
        }
    }
    Event::Tabs(list)
}

fn floats(pane: &DevicesPaneModel) -> Option<String> {
    pane.view().floating.map(|device| device.title)
}

#[test]
fn a_device_an_agent_opens_floats_and_takes_touches() {
    let (mut pane, chat) = watched();
    pane.update(used(chat, &[PHONE], &[], false));
    assert_eq!(floats(&pane), None, "the user's own stays in its tab");
    // Beside the user's tab, which stays the selected one.
    pane.update(used(chat, &[PRO, PHONE], &[PHONE], false));
    assert_eq!(floats(&pane).as_deref(), Some("Device ios:A"));
    assert_eq!(pane.take_pane_request(), None);

    let shown = float(&mut pane, DeviceFloatInput::Show { area: SMALL_AREA });
    assert_eq!(streamed(&shown), Some(PHONE));
    frame(&mut pane, 100, 200);
    let view = pane.view();
    let screen = view.screen.expect("its screen");
    assert_eq!((screen.bezel, screen.width), (SMALL_BEZEL, 198.0));
    let floating = view.floating.expect("a floating device");
    let tools: Vec<_> = floating.tools.iter().map(|tool| tool.tool).collect();
    assert_eq!(
        tools,
        [DeviceTool::Home, DeviceTool::Recents],
        "no Back on iOS"
    );
    assert_eq!(floating.devices.len(), 2);
    let down = Input::Pointer {
        phase: HostDeviceTouch::Down,
        x: 109.0,
        y: 210.0,
    };
    assert_eq!(
        input(&mut pane, down),
        [touch(HostDeviceTouch::Down, 0.5, 0.5)]
    );

    // Collapsed, its area leaves the screen and so does the stream.
    float(&mut pane, DeviceFloatInput::ToggleCollapsed);
    let gone = float(&mut pane, DeviceFloatInput::Hide);
    assert!(gone.contains(&Command::Unstream));
    assert!(floats(&pane).is_some());
    // Closed, until the agent opens a device again.
    float(&mut pane, DeviceFloatInput::Close);
    pane.update(used(chat, &[PRO, PHONE], &[PHONE], false));
    assert_eq!(floats(&pane), None);
    pane.update(used(chat, &[PRO, PHONE], &[], false));
    pane.update(used(chat, &[PRO, PHONE], &[PHONE], false));
    assert!(floats(&pane).is_some());
}

#[test]
fn with_the_setting_off_an_agents_device_opens_the_pane() {
    let (mut pane, chat) = watched();
    assert!(pane.set_float(false).is_empty());
    let commands = pane.update(used(chat, &[PRO, PHONE], &[PHONE], false));
    let device_id = PHONE.to_owned();
    let select = Command::SelectTab {
        chat_id: chat,
        device_id,
    };
    assert_eq!(commands, [select]);
    assert_eq!(pane.take_pane_request(), Some(DevicesPaneRequest::Open));
    assert_eq!(floats(&pane), None);

    // Read only after the device had floated: it moves to the pane.
    let (mut pane, chat) = watched();
    pane.update(used(chat, &[PHONE], &[PHONE], false));
    pane.set_float(false);
    assert_eq!(pane.take_pane_request(), Some(DevicesPaneRequest::Open));
    assert_eq!(floats(&pane), None);
}

#[test]
fn float_over_chat_and_dock_move_the_users_device() {
    let (mut pane, chat, _) = shown(&[PHONE, PIXEL]);
    assert!(press(&mut pane, DeviceTool::Float).is_empty());
    assert_eq!(pane.take_pane_request(), Some(DevicesPaneRequest::Chat));
    assert_eq!(floats(&pane), None, "not while the pane shows");
    float(&mut pane, DeviceFloatInput::Watch);
    let hidden = input(&mut pane, Input::Hide);
    assert_eq!(hidden, [Command::Unstream], "the thread is still followed");
    assert!(floats(&pane).is_some());
    // Turning the setting off is about the agent's devices.
    pane.set_float(false);
    assert!(floats(&pane).is_some());

    let device_id = PIXEL.to_owned();
    float(&mut pane, DeviceFloatInput::Select { device_id });
    let shown = float(&mut pane, DeviceFloatInput::Show { area: SMALL_AREA });
    assert_eq!(streamed(&shown), Some(PIXEL));
    let docked = float(&mut pane, DeviceFloatInput::Dock);
    let device_id = PIXEL.to_owned();
    let select = Command::SelectTab {
        chat_id: chat,
        device_id,
    };
    assert!(docked.contains(&select) && docked.contains(&Command::Unstream));
    assert_eq!(pane.take_pane_request(), Some(DevicesPaneRequest::Open));
    assert_eq!(floats(&pane), None);
}

#[test]
fn a_device_the_user_holds_is_not_replaced() {
    let (mut pane, chat) = watched();
    pane.update(used(chat, &[PHONE], &[PHONE], false));
    pane.update(used(chat, &[PHONE], &[PHONE], true));
    pane.update(used(chat, &[PHONE, PRO], &[PHONE, PRO], true));
    assert_eq!(floats(&pane).as_deref(), Some("Device ios:A"));
    // Its tab closed elsewhere: nothing is left to float.
    pane.update(used(chat, &[PRO], &[PRO], true));
    assert_eq!(floats(&pane), None);
}

#[test]
fn a_narrow_window_has_a_button_in_place_of_a_floating_device() {
    let (mut pane, chat) = watched();
    pane.set_wide(false);
    pane.update(Event::Tabs(tabs(chat, &[])));
    assert_eq!(pane.view().button, None, "no device is open");
    pane.update(used(chat, &[PHONE, PRO], &[PRO], false));
    let view = pane.view();
    assert_eq!(view.floating, None);
    let button = view.button.expect("a button");
    assert_eq!(button.label, "Device ios:B");
    assert!(button.live);
    let commands = float(&mut pane, DeviceFloatInput::OpenPane);
    assert!(matches!(&commands[..], [Command::SelectTab { device_id, .. }] if device_id == PRO));
    assert_eq!(pane.take_pane_request(), Some(DevicesPaneRequest::Open));

    let tool = tool(&pane, DeviceTool::Float);
    assert!(!tool.enabled);
    pane.set_wide(true);
    assert_eq!(pane.view().button, None);
}

#[test]
fn leaving_the_thread_ends_what_it_followed() {
    let (mut pane, chat) = watched();
    pane.update(used(chat, &[PHONE], &[PHONE], false));
    float(&mut pane, DeviceFloatInput::Show { area: SMALL_AREA });
    let next = pane.retarget(Some(ChatId::new_v7()));
    assert_eq!(next, [Command::Unstream, Command::UnsubscribeTabs]);
    assert_eq!(floats(&pane), None);
}

const POOLED: &str = "pool:pool.example.com/ios/26.4/iPhone+17+Pro";

fn pooled(state: HostDeviceState) -> HostDevice {
    HostDevice {
        name: "iPhone 17 Pro".to_owned(),
        ..device(POOLED, state)
    }
}

/// A pane that shows the screen of a leased device.
fn leased() -> (DevicesPaneModel, ChatId) {
    let (mut pane, chat, _) = shown(&[]);
    pane.update(Event::Listed(vec![pooled(HostDeviceState::Booted)]));
    let device_id = POOLED.to_owned();
    let commands = input(&mut pane, Input::Pick { device_id });
    assert_eq!(streamed(&commands), Some(POOLED));
    frame(&mut pane, 200, 400);
    (pane, chat)
}

fn stops(commands: &[Command]) -> bool {
    let stop = Command::Stop {
        device_id: POOLED.to_owned(),
    };
    commands.contains(&stop)
}

#[test]
fn opening_a_pool_device_leases_it_and_names_the_pool() {
    let (mut pane, _, _) = shown(&[]);
    pane.update(Event::Listed(vec![
        pooled(HostDeviceState::Shutdown),
        device(PRO, HostDeviceState::Shutdown),
    ]));
    let picker = pane.view().picker.expect("the list");
    let [row, local] = picker.groups[0].devices.as_slice() else {
        panic!("{picker:?}");
    };
    assert_eq!(row.detail, "iOS 27.3 · pool.example.com");
    assert_eq!(row.state_label, "Available");
    assert_eq!(row.action_label, "Lease");
    assert_eq!(local.action_label, "Start");

    let device_id = POOLED.to_owned();
    let commands = input(&mut pane, Input::Pick { device_id });
    let start = Command::Start {
        device_id: POOLED.to_owned(),
    };
    assert!(commands.contains(&start), "{commands:?}");
    let view = pane.view();
    assert_eq!(view.tabs[0].title, "iPhone 17 Pro · pool.example.com");
    let stage = view.stage.expect("no screen yet").message;
    assert!(stage.starts_with("Leasing iPhone 17 Pro from pool.example.com"));

    let commands = pane.update(Event::Started(pooled(HostDeviceState::Booting)));
    assert_eq!(streamed(&commands), Some(POOLED));
}

#[test]
fn a_pool_device_takes_touches_and_has_its_whole_toolbar_disabled() {
    let (mut pane, _) = leased();
    let view = pane.view();
    assert_eq!(view.toolbar.len(), DeviceTool::ALL.len());
    for tool in &view.toolbar {
        assert!(!tool.enabled && tool.tip.contains("pool"), "{tool:?}");
    }
    for tool in DeviceTool::ALL {
        assert!(press(&mut pane, tool).is_empty(), "{tool:?}");
    }
    assert_eq!(pane.view().drawer, None);
    assert_eq!(pane.view().notice, None, "it is no machine over SSH");
    let down = Input::Pointer {
        phase: HostDeviceTouch::Down,
        x: 224.0,
        y: 324.0,
    };
    assert!(matches!(
        input(&mut pane, down).as_slice(),
        [Command::Input { device_id, .. }] if device_id == POOLED
    ));

    // The Tools drawer of another device does not follow to it, and asks it nothing.
    let (mut pane, chat, _) = shown(&[PHONE, POOLED]);
    frame(&mut pane, 200, 400);
    press(&mut pane, DeviceTool::Tools);
    assert!(pane.view().drawer.is_some());
    let device_id = POOLED.to_owned();
    input(&mut pane, Input::SelectTab { device_id });
    let mut selected = tabs(chat, &[PHONE, POOLED]);
    selected.tabs[0].selected = false;
    selected.tabs[1].selected = true;
    pane.update(Event::TabsChanged(selected));
    let frame = HostDeviceStream::Frame {
        data: "jpeg".to_owned(),
        width: 200,
        height: 400,
        timestamp: 0.0,
    };
    assert!(item(&mut pane, frame).is_empty());
    assert_eq!(pane.view().drawer, None);
}

#[test]
fn returning_a_device_asks_first_and_closes_its_tab_once_it_is_back() {
    let (mut pane, chat) = leased();
    let label = pane.view().tabs[0].return_label.clone();
    assert_eq!(label.as_deref(), Some("Return device to the pool"));
    let give_back = || Input::ReturnDevice {
        device_id: POOLED.to_owned(),
    };
    assert!(input(&mut pane, give_back()).is_empty());
    let asked = pane.view().confirm.expect("asks");
    assert!(asked.message.contains("wipes"), "{asked:?}");
    input(&mut pane, Input::CancelPowerOff);
    assert_eq!(pane.view().confirm, None);

    input(&mut pane, give_back());
    assert!(stops(&input(&mut pane, Input::ConfirmPowerOff)));
    assert_eq!(pane.view().tabs[0].return_label, None, "under way");
    let commands = pane.update(Event::Stopped {
        device_id: POOLED.to_owned(),
    });
    let close = Command::CloseTab {
        chat_id: chat,
        device_id: POOLED.to_owned(),
    };
    assert!(commands.contains(&close), "{commands:?}");
    let view = pane.view();
    assert!(view.tabs.is_empty());
    assert_eq!(view.kept, None);

    // A return that fails leaves the tab.
    let (mut pane, _) = leased();
    input(&mut pane, give_back());
    input(&mut pane, Input::ConfirmPowerOff);
    pane.update(Event::StopFailed {
        device_id: POOLED.to_owned(),
        message: "the gateway does not answer".to_owned(),
    });
    assert_eq!(pane.view().tabs.len(), 1);
    assert!(pane.view().tabs[0].return_label.is_some());

    // A paired phone neither leases nor returns.
    pane.set_read_only(true);
    assert_eq!(pane.view().tabs[0].return_label, None);
    assert!(input(&mut pane, give_back()).is_empty());
    assert_eq!(pane.view().confirm, None);
}

#[test]
fn closing_the_tab_of_a_leased_device_says_that_it_stays_leased() {
    let close = |id: &str| Input::CloseTab {
        device_id: id.to_owned(),
    };
    let (mut pane, _) = leased();
    let commands = input(&mut pane, close(POOLED));
    assert!(!stops(&commands), "{commands:?}");
    let kept = pane.view().kept.expect("says so");
    assert!(kept.message.contains("stays leased from pool.example.com"));
    input(&mut pane, Input::DismissKept);
    assert_eq!(pane.view().kept, None);

    let (mut pane, _) = leased();
    input(&mut pane, close(POOLED));
    let device_id = pane.view().kept.expect("says so").device_id;
    assert!(stops(&input(&mut pane, Input::ReturnDevice { device_id })));
    assert_eq!(pane.view().kept, None);

    // One of this machine goes on as before.
    let (mut pane, _, _) = shown(&[PHONE]);
    input(&mut pane, close(PHONE));
    assert_eq!(pane.view().kept, None);
}
