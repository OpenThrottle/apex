use ot_client::{HostDeviceChoice, HostDeviceElement, HostDevicePermission};

use super::*;
use DevicesPaneCommand as Command;
use HostDeviceSetting as Setting;

const PHONE: &str = "ios:A";
const APP: &str = "com.example.app";

fn control(setting: Setting) -> HostDeviceControl {
    HostDeviceControl {
        setting,
        on: None,
        choice: None,
        choices: Vec::new(),
        unavailable: None,
    }
}

fn controls() -> HostDeviceControls {
    let choice = |id: &str| HostDeviceChoice {
        id: id.to_owned(),
        label: id.to_uppercase(),
    };
    HostDeviceControls {
        app: Some(APP.to_owned()),
        controls: vec![
            HostDeviceControl {
                on: Some(false),
                ..control(Setting::DarkMode)
            },
            HostDeviceControl {
                choice: Some("large".to_owned()),
                choices: vec![choice("small"), choice("large")],
                ..control(Setting::TextSize)
            },
            HostDeviceControl {
                unavailable: Some("A simulator cannot show touches".to_owned()),
                ..control(Setting::ShowTouches)
            },
            control(Setting::Location),
            control(Setting::Permissions),
            control(Setting::Push),
        ],
        permissions: vec![
            HostDevicePermission {
                id: "photos".to_owned(),
                label: "Photos".to_owned(),
                granted: Some(false),
                fixed: false,
            },
            HostDevicePermission {
                id: "camera".to_owned(),
                label: "Camera".to_owned(),
                granted: Some(true),
                fixed: true,
            },
        ],
    }
}

/// An open drawer that knows what the device has.
fn opened() -> Drawer {
    let mut drawer = Drawer {
        open: true,
        ..Drawer::default()
    };
    let device_id = PHONE.to_owned();
    assert_eq!(drawer.sync(Some(PHONE), None), [], "no screen yet");
    assert_eq!(
        drawer.sync(Some(PHONE), Some(1)),
        [Command::Controls { device_id }]
    );
    assert_eq!(drawer.sync(Some(PHONE), Some(1)), [], "asked once");
    assert_eq!(drawer.controls_read(PHONE, Ok(controls())), []);
    drawer
}

fn view(drawer: &Drawer) -> DeviceDrawerView {
    drawer.view(None).expect("is open")
}

fn dark(drawer: &Drawer) -> bool {
    view(drawer).groups[0].controls[0].on
}

fn press(drawer: &mut Drawer, input: DeviceDrawerInput) -> Vec<Command> {
    drawer.input(input, true)
}

fn change(change: HostDeviceChange) -> Command {
    Command::Change {
        device_id: PHONE.to_owned(),
        change,
    }
}

const fn switch(on: bool) -> DeviceDrawerInput {
    DeviceDrawerInput::Switch {
        setting: Setting::DarkMode,
        on,
    }
}

const fn switched(on: bool) -> HostDeviceChange {
    HostDeviceChange::Switch {
        setting: Setting::DarkMode,
        on,
    }
}

fn read_again() -> [Command; 1] {
    [Command::Controls {
        device_id: PHONE.to_owned(),
    }]
}

#[test]
fn what_a_device_does_not_have_is_disabled_and_says_why() {
    let mut drawer = opened();
    let shown = view(&drawer);
    assert_eq!(shown.app.as_deref(), Some(APP));
    let labels: Vec<_> = shown.groups.iter().map(|group| &group.label).collect();
    assert_eq!(labels, ["Appearance", "Accessibility"]);
    let touches = &shown.groups[1].controls[0];
    assert!(!touches.enabled);
    assert_eq!(
        touches.note.as_deref(),
        Some("A simulator cannot show touches")
    );
    let on = DeviceDrawerInput::Switch {
        setting: Setting::ShowTouches,
        on: true,
    };
    assert_eq!(press(&mut drawer, on), []);

    let permissions = shown.permissions.expect("offered");
    assert!(permissions.rows[0].enabled && !permissions.rows[1].enabled);
    let revoke = DeviceDrawerInput::Permission {
        id: "camera".to_owned(),
        access: HostDeviceAccess::Revoke,
    };
    assert_eq!(press(&mut drawer, revoke), []);
}

#[test]
fn changes_show_at_once_and_go_one_after_another() {
    let mut drawer = opened();
    assert_eq!(press(&mut drawer, switch(true)), [change(switched(true))]);
    assert!(dark(&drawer));
    assert_eq!(press(&mut drawer, switch(false)), [], "waits");
    assert!(!dark(&drawer));
    assert_eq!(drawer.changed(PHONE, Ok(())), [change(switched(false))]);
    assert_eq!(drawer.changed(PHONE, Ok(())), read_again());
    assert!(!dark(&drawer));

    // One that fails goes back and says why.
    press(&mut drawer, switch(true));
    drawer.changed(PHONE, Err("the simulator is busy".to_owned()));
    assert!(!dark(&drawer));
    assert_eq!(
        view(&drawer).error.as_deref(),
        Some("the simulator is busy")
    );
    press(&mut drawer, DeviceDrawerInput::DismissError);
    assert_eq!(view(&drawer).error, None);
}

#[test]
fn a_size_none_of_the_choices_has_is_shown_too() {
    let mut drawer = opened();
    let sizes = |drawer: &Drawer| {
        let options = view(drawer).groups[0].controls[1].options.clone();
        let named = options.into_iter().map(|size| (size.label, size.selected));
        named.collect::<Vec<_>>()
    };
    let named = |label: &str, selected| (label.to_owned(), selected);
    assert_eq!(
        sizes(&drawer),
        [named("SMALL", false), named("LARGE", true)]
    );
    let mut odd = controls();
    odd.controls[1].choice = Some("1.23".to_owned());
    drawer.controls_read(PHONE, Ok(odd));
    assert_eq!(sizes(&drawer)[0], named("1.23", true));
    let choose = DeviceDrawerInput::Choose {
        setting: Setting::TextSize,
        choice: "small".to_owned(),
    };
    let chosen = HostDeviceChange::Choose {
        setting: Setting::TextSize,
        choice: "small".to_owned(),
    };
    assert_eq!(press(&mut drawer, choose), [change(chosen)]);
    assert_eq!(sizes(&drawer)[0], named("SMALL", true));
}

#[test]
fn a_place_is_typed_pasted_or_picked() {
    let mut drawer = opened();
    let place = |drawer: &Drawer| view(drawer).location.expect("offered");
    assert!(!place(&drawer).can_set);
    assert_eq!(place(&drawer).note, None);
    let type_in = |drawer: &mut Drawer, text: &str| {
        let text = text.to_owned();
        press(drawer, DeviceDrawerInput::EditLatitude { text });
    };
    type_in(&mut drawer, "91, 10");
    assert!(!place(&drawer).can_set && place(&drawer).note.is_some());
    assert_eq!(press(&mut drawer, DeviceDrawerInput::SetLocation), []);
    type_in(&mut drawer, "52.52, 13.405");
    assert_eq!(place(&drawer).longitude, "13.405");
    let to = |latitude, longitude| {
        change(HostDeviceChange::Location {
            latitude,
            longitude,
        })
    };
    assert_eq!(
        press(&mut drawer, DeviceDrawerInput::SetLocation),
        [to(52.52, 13.405)]
    );
    drawer.changed(PHONE, Ok(()));
    let done = view(&drawer).done;
    assert_eq!(done.as_deref(), Some("Location set to 52.52, 13.405"));
    let index = 3;
    assert_eq!(place(&drawer).places[index as usize], "Tokyo");
    assert_eq!(
        press(&mut drawer, DeviceDrawerInput::PickPlace { index }),
        [to(35.6812, 139.7671)]
    );
    assert_eq!(place(&drawer).latitude, "35.6812");
}

#[test]
fn every_preset_is_a_place() {
    for (index, (name, ..)) in (0..).zip(PLACES) {
        let mut drawer = opened();
        let went = press(&mut drawer, DeviceDrawerInput::PickPlace { index });
        assert_eq!(went.len(), 1, "{name}");
    }
}

#[test]
fn pushes_and_permissions_go_to_the_app_that_is_named() {
    let mut drawer = opened();
    let app = || APP.to_owned();
    let sent = press(&mut drawer, DeviceDrawerInput::SendPush);
    let payload = PAYLOAD.to_owned();
    let push = HostDeviceChange::Push {
        app: app(),
        payload,
    };
    assert_eq!(sent, [change(push)]);
    drawer.changed(PHONE, Ok(()));
    let grant = DeviceDrawerInput::Permission {
        id: "photos".to_owned(),
        access: HostDeviceAccess::Grant,
    };
    let granted = HostDeviceChange::Permission {
        app: app(),
        permission: "photos".to_owned(),
        access: HostDeviceAccess::Grant,
    };
    assert_eq!(press(&mut drawer, grant), [change(granted)]);
    drawer.changed(PHONE, Ok(()));
    let rows = view(&drawer).permissions.expect("offered").rows;
    assert!(rows[0].allowed);
}

fn inspection(app: &str) -> HostDeviceInspection {
    let element = |x, y, width, height| HostDeviceElement {
        depth: 0,
        role: "Button".to_owned(),
        label: "Buy".to_owned(),
        x,
        y,
        width,
        height,
    };
    HostDeviceInspection {
        app: Some(app.to_owned()),
        width: 100.0,
        height: 200.0,
        elements: vec![
            element(10.0, 20.0, 30.0, 40.0),
            element(80.0, 180.0, 50.0, 50.0),
            element(0.0, 300.0, 50.0, 50.0),
        ],
    }
}

#[test]
fn the_element_pointed_at_or_picked_is_outlined() {
    let mut drawer = opened();
    let device_id = PHONE.to_owned();
    assert_eq!(
        press(&mut drawer, DeviceDrawerInput::Inspect),
        [Command::Inspect { device_id }]
    );
    assert_eq!(press(&mut drawer, DeviceDrawerInput::Inspect), [], "once");
    assert_eq!(drawer.inspected(PHONE, Ok(inspection(APP))), []);
    assert_eq!(view(&drawer).inspect.elements[0].frame, "30 × 40 at 10, 20");
    let outline = |drawer: &Drawer| {
        let outline = drawer.outline(200.0, 400.0)?;
        Some((outline.x, outline.y, outline.width, outline.height))
    };
    assert_eq!(outline(&drawer), None);
    press(&mut drawer, DeviceDrawerInput::Select { index: 0 });
    assert_eq!(outline(&drawer), Some((20.0, 40.0, 60.0, 80.0)));
    // The pointer wins while it is there. What hangs over the edge is cut off.
    press(&mut drawer, DeviceDrawerInput::Hover { index: Some(1) });
    assert_eq!(outline(&drawer), Some((160.0, 360.0, 40.0, 40.0)));
    press(&mut drawer, DeviceDrawerInput::Hover { index: Some(2) });
    assert_eq!(outline(&drawer), None, "below the screen");
    press(&mut drawer, DeviceDrawerInput::Hover { index: None });
    assert!(outline(&drawer).is_some());
    assert_eq!(drawer.outline(400.0, 200.0), None, "turned since");
    drawer.touched();
    assert_eq!(outline(&drawer), None);
}

#[test]
fn another_app_in_front_is_asked_about() {
    let mut drawer = opened();
    press(&mut drawer, DeviceDrawerInput::Inspect);
    let seen = drawer.inspected(PHONE, Ok(inspection("com.example.other")));
    assert_eq!(seen, read_again());
}

#[test]
fn another_device_starts_afresh() {
    let mut drawer = opened();
    press(&mut drawer, switch(true));
    press(&mut drawer, switch(false));
    // What waited for its turn is not lost.
    assert_eq!(drawer.sync(Some("avd:B"), None), [change(switched(false))]);
    assert_eq!(drawer.controls_read(PHONE, Ok(controls())), []);
    let shown = drawer.view(Some("The screen is not on show".to_owned()));
    let shown = shown.expect("stays open");
    assert_eq!(shown.app, None);
    assert!(shown.groups.is_empty() && !shown.can_reload);
    assert_eq!(shown.message.as_deref(), Some("The screen is not on show"));
    assert_eq!(drawer.input(DeviceDrawerInput::Inspect, false), []);
}
