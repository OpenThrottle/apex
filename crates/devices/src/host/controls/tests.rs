use std::sync::PoisonError;

use super::*;
use crate::controls::{Access, Control, Setting, Value};
use crate::host::tests::{
    AVD, FakeRunner, IPHONE_17, all_tools, avd, emulator_connects, host, machine, simulator,
};
use crate::wire;

const APP: &str = "com.example.app";
const PROCESSES: &str = "PID\tStatus\tLabel\n-\t0\tcom.apple.VoiceOverTouch\n\
    41\t0\tUIKitApplication:com.example.app[6ab0][rb-legacy]\n";
const TREE: &str = r#"{"pid":41,"width":402,"height":874,"elements":[
    {"depth":0,"role":"AXButton","label":"Buy","frame":[10,20,30,40]}]}"#;

fn helper_answers(runner: &FakeRunner) {
    let ready = wire::message(wire::READY, &[wire::VERSION.as_bytes()]);
    *runner
        .helper_says
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = ready;
    let knows = vec![("app", "41"), ("tree", TREE)];
    *runner
        .helper_knows
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = knows;
}

fn value(controls: &[Control], setting: Setting) -> &Result<Value, String> {
    let control = controls.iter().find(|control| control.setting == setting);
    &control.expect("offered").value
}

fn every_change(on: bool, settings: &[Setting]) -> Vec<Change> {
    let switch = |&setting| Change::Switch { setting, on };
    settings.iter().map(switch).collect()
}

fn permission(access: Access, permission: &str) -> Change {
    Change::Permission {
        app: APP.to_owned(),
        permission: permission.to_owned(),
        access,
    }
}

fn choose(setting: Setting, choice: &str) -> Change {
    Change::Choose {
        setting,
        choice: choice.to_owned(),
    }
}

const PLACE: Change = Change::Location {
    latitude: 37.3318,
    longitude: -122.0312,
};

#[tokio::test]
async fn each_change_to_a_simulator_is_a_simctl_command() {
    let (runner, host) = machine();
    runner.answer("xcrun simctl", true, "");
    runner.answer(
        "xcrun simctl list -j devices",
        true,
        crate::host::tests::SIMULATORS,
    );
    let id = simulator(IPHONE_17);
    let switches = [
        Setting::DarkMode,
        Setting::IncreaseContrast,
        Setting::VoiceOver,
    ];
    let mut changes = every_change(true, &switches);
    changes.extend(every_change(false, &switches));
    changes.extend([
        choose(Setting::TextSize, "accessibility-large"),
        PLACE,
        Change::ClearLocation,
        permission(Access::Grant, "photos"),
        permission(Access::Revoke, "photos"),
        permission(Access::Reset, "photos"),
    ]);
    for change in &changes {
        host.change(&id, change).await.expect("changes");
    }
    let key = "com.apple.Accessibility VoiceOverTouchEnabled -bool";
    let expected = [
        "ui U appearance dark",
        "ui U increase_contrast enabled",
        &format!("spawn U defaults write {key} true"),
        "spawn U launchctl start com.apple.VoiceOverTouch",
        "ui U appearance light",
        "ui U increase_contrast disabled",
        &format!("spawn U defaults write {key} false"),
        "spawn U launchctl stop com.apple.VoiceOverTouch",
        "ui U content_size accessibility-large",
        "location U set 37.3318,-122.0312",
        "location U clear",
        "privacy U grant photos com.example.app",
        "privacy U revoke photos com.example.app",
        "privacy U reset photos com.example.app",
    ];
    let expected = expected.map(|line| format!("xcrun simctl {line}"));
    let changes = runner.changes().into_iter();
    let ran: Vec<_> = changes.map(|line| line.replace(IPHONE_17, "U")).collect();
    assert_eq!(ran, expected);
}

#[tokio::test]
async fn a_push_reaches_simctl_in_a_file() {
    let (runner, host) = machine();
    let id = simulator(IPHONE_17);
    let push = |payload: &str| Change::Push {
        app: APP.to_owned(),
        payload: payload.to_owned(),
    };
    let payload = r#"{"aps":{"alert":"Hi"}}"#;
    let line = format!("xcrun simctl push {IPHONE_17} {APP} ");
    runner.answer(&line, true, "Notification sent");
    host.change(&id, &push(payload)).await.expect("is sent");
    let pushed = runner
        .pushed
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(pushed, [payload]);
    assert!(runner.changes()[0].starts_with(&line));

    runner.answer(&line, false, "Source is not authorized.");
    let err = host.change(&id, &push(payload)).await.expect_err("may not");
    assert!(err.to_string().contains("allow them first"), "{err}");

    let ran = runner.changes().len();
    let err = host.change(&id, &push("{}")).await;
    assert!(matches!(err, Err(Error::Refused(_))), "{err:?}");
    assert_eq!(runner.changes().len(), ran, "nothing was run");
}

#[tokio::test]
async fn each_change_to_an_emulator_is_an_adb_command() {
    let (runner, host) = machine();
    emulator_connects(&runner, true);
    runner.answer("adb -s emulator-5554 emu geo", true, "OK\r\n");
    let switches = [
        Setting::DarkMode,
        Setting::LayoutBounds,
        Setting::ShowTouches,
        Setting::Wifi,
        Setting::MobileData,
        Setting::AirplaneMode,
    ];
    let camera = "android.permission.CAMERA";
    let mut changes = every_change(true, &switches);
    changes.extend(every_change(false, &switches));
    changes.extend([
        choose(Setting::TextSize, "1.3"),
        choose(Setting::Orientation, "1"),
        choose(Setting::Orientation, "auto"),
        permission(Access::Grant, camera),
        permission(Access::Revoke, camera),
        permission(Access::Reset, camera),
        PLACE,
    ]);
    for change in &changes {
        host.change(&avd(), change).await.expect("changes");
    }
    let redraw = "service call activity 1599295570 >/dev/null";
    let expected = [
        "shell cmd uimode night yes",
        &format!("shell setprop debug.layout true && {redraw}"),
        "shell settings put system show_touches 1",
        "shell svc wifi enable",
        "shell svc data enable",
        "shell cmd connectivity airplane-mode enable",
        "shell cmd uimode night no",
        &format!("shell setprop debug.layout false && {redraw}"),
        "shell settings put system show_touches 0",
        "shell svc wifi disable",
        "shell svc data disable",
        "shell cmd connectivity airplane-mode disable",
        "shell settings put system font_scale 1.3",
        "shell settings put system accelerometer_rotation 0 && settings put system user_rotation 1",
        "shell settings put system accelerometer_rotation 1",
        "shell pm grant com.example.app android.permission.CAMERA",
        "shell pm revoke com.example.app android.permission.CAMERA",
        "shell pm revoke com.example.app android.permission.CAMERA && \
         pm clear-permission-flags com.example.app android.permission.CAMERA user-set user-fixed",
        // The longitude comes first.
        "emu geo fix -122.0312 37.3318",
    ];
    assert_eq!(
        runner.changes(),
        expected.map(|line| format!("adb -s emulator-5554 {line}"))
    );
}

#[tokio::test]
async fn a_change_that_fails_says_what_the_device_said() {
    let (runner, host) = machine();
    emulator_connects(&runner, true);
    runner.answer(
        "adb -s emulator-5554 shell pm",
        false,
        "\nException occurred while executing 'grant':\n\
         java.lang.SecurityException: Permission is managed by role\n\tat android.os",
    );
    runner.answer("adb -s emulator-5554 emu geo", true, "KO: no GPS\r\n");
    let grant = permission(Access::Grant, "android.permission.CAMERA");
    let err = host.change(&avd(), &grant).await.expect_err("fails");
    assert!(
        err.to_string().ends_with("Permission is managed by role"),
        "{err}"
    );
    let err = host.change(&avd(), &PLACE).await.expect_err("fails");
    assert!(err.to_string().contains("no GPS"), "{err}");
}

#[tokio::test]
async fn what_a_device_does_not_have_is_refused_before_anything_runs() {
    let (runner, host) = machine();
    emulator_connects(&runner, true);
    let iphone = simulator(IPHONE_17);
    let wifi = Change::Switch {
        setting: Setting::Wifi,
        on: false,
    };
    let voice_over = Change::Switch {
        setting: Setting::VoiceOver,
        on: true,
    };
    let outside = Change::Location {
        latitude: 91.0,
        longitude: 0.0,
    };
    for (id, change) in [
        (&iphone, &wifi),
        (&iphone, &outside),
        (&iphone, &choose(Setting::TextSize, "1.3")),
        (&iphone, &permission(Access::Grant, "photos; reboot")),
        (&avd(), &voice_over),
        (&avd(), &Change::ClearLocation),
        (&avd(), &choose(Setting::Orientation, "4")),
        (&avd(), &permission(Access::Grant, "$(reboot)")),
    ] {
        let refused = host.change(id, change).await;
        assert!(
            matches!(refused, Err(Error::Refused(_))),
            "{change:?}: {refused:?}"
        );
    }
    assert_eq!(runner.changes(), Vec::<String>::new());
}

#[tokio::test]
async fn a_simulators_controls_and_tree_name_its_app() {
    let (runner, mut host) = machine();
    host.helper = Some(PathBuf::from("/bin/otd"));
    let id = simulator(IPHONE_17);
    helper_answers(&runner);
    runner.answer("xcrun simctl bootstatus", true, "Finished");
    for (option, said) in [
        ("appearance", "dark"),
        ("content_size", "large"),
        ("increase_contrast", "disabled"),
    ] {
        runner.answer(&format!("xcrun simctl ui {IPHONE_17} {option}"), true, said);
    }
    let list = format!("xcrun simctl spawn {IPHONE_17} launchctl list");
    runner.answer(&list, true, PROCESSES);
    // One connection for both, as when the pane shows the screen.
    let _shown = host.open(&id).await.expect("opens");
    let read = host.controls(&id).await.expect("reads");
    assert_eq!(read.app.as_deref(), Some(APP));
    assert_eq!(
        value(&read.controls, Setting::DarkMode),
        &Ok(Value::On(true))
    );
    assert_eq!(
        value(&read.controls, Setting::VoiceOver),
        &Ok(Value::On(false))
    );
    assert!(
        read.permissions
            .iter()
            .any(|permission| permission.id == "photos")
    );

    let seen = host.inspect(&id).await.expect("inspects");
    assert_eq!(seen.app.as_deref(), Some(APP));
    assert_eq!((seen.width, seen.height), (402.0, 874.0));
    assert_eq!(
        (seen.elements[0].role.as_str(), seen.elements[0].x),
        ("Button", 10.0)
    );
}

#[tokio::test]
async fn an_emulators_controls_and_tree_name_its_app() {
    let (runner, host) = machine();
    emulator_connects(&runner, true);
    runner.answer(
        "adb -s emulator-5554 shell cmd uimode night 2>",
        true,
        "Night mode: yes\n@\n1.3\n@\n\n@\nnull\n@\n1\n@\n0\n@\n1\n@\n1\n@\ntrue\n@\ndisabled\n@\n\
         topResumedActivity=ActivityRecord{310 u0 com.example.app/.Main t13}\n@\n",
    );
    runner.answer(
        "adb -s emulator-5554 shell dumpsys package com.example.app",
        true,
        "  runtime permissions:\n    android.permission.CAMERA: granted=true, flags=[ ]\n",
    );
    runner.answer(
        "adb -s emulator-5554 shell wm size",
        true,
        "Physical size: 1080x2400\n<?xml ?><hierarchy rotation=\"0\"><node text=\"Buy\" \
         class=\"android.widget.Button\" package=\"com.example.app\" bounds=\"[0,10][20,40]\" />\
         </hierarchy>",
    );
    let read = host.controls(&avd()).await.expect("reads");
    assert_eq!(read.app.as_deref(), Some(APP));
    assert_eq!(
        value(&read.controls, Setting::DarkMode),
        &Ok(Value::On(true))
    );
    assert_eq!(read.permissions.len(), 1);
    let seen = host.inspect(&avd()).await.expect("inspects");
    assert_eq!((seen.app.as_deref(), seen.width), (Some(APP), 1080.0));
    assert_eq!(seen.elements[0].label, "Buy");
}

#[tokio::test]
async fn only_a_device_that_runs_has_controls() {
    let (_, shut_down) = machine();
    let not_running = |name: &str| Err(Error::NotRunning(name.to_owned()));
    let off = simulator(crate::host::tests::IPHONE_18);
    assert_eq!(shut_down.controls(&off).await, not_running("iPhone 18 Pro"));

    let runner = std::sync::Arc::new(FakeRunner::default());
    runner.answer("emulator -list-avds", true, AVD);
    runner.answer("xcrun simctl list", true, "{\"devices\":{}}");
    emulator_connects(&runner, false);
    let starting = host(&runner, all_tools()).inspect(&avd()).await;
    assert!(matches!(starting, Err(Error::Starting(_))), "{starting:?}");
}
