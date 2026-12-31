use ot_client::domain::RESERVED_SHORTCUTS;

use super::*;
use crate::chat_prefs::{self, ChatPrefs};

const SUPPORT: SnapShotSupport = SnapShotSupport {
    app_text: true,
    modifier_pairs: true,
};

fn shortcut(text: &str) -> SnapShotShortcut {
    text.parse().expect("a shortcut")
}

fn on() -> SnapShotPrefs {
    SnapShotPrefs {
        enabled: true,
        ..SnapShotPrefs::default()
    }
}

#[test]
fn a_shortcut_reads_as_its_keys_and_keeps_its_text_form() {
    for (text, label) in [
        ("both-shift", "Both Shift keys"),
        ("both-command", "Both Command keys"),
        ("both-control", "Both Control keys"),
        ("both-option", "Both Option keys"),
        ("cmd+alt+s", "⌥⌘S"),
        ("cmd+ctrl+alt+shift+f5", "⌃⌥⇧⌘F5"),
        ("ctrl+bracketleft", "⌃["),
    ] {
        let parsed = shortcut(text);
        assert_eq!(parsed.label(), label);
        assert_eq!(parsed.to_string(), text);
    }
    assert_eq!(
        shortcut("Shift+Option+Command+S"),
        shortcut("cmd+alt+shift+s")
    );
}

#[test]
fn a_text_that_is_no_shortcut_is_refused() {
    use SnapShotShortcutError as E;
    for (text, error) in [
        ("", E::KeyCount),
        ("s", E::NoModifier),
        ("cmd", E::KeyCount),
        ("cmd+a+b", E::KeyCount),
        ("cmd+cmd+a", E::ModifierTwice),
        ("cmd+hyper", E::UnknownKey("hyper".to_owned())),
    ] {
        assert_eq!(text.parse::<SnapShotShortcut>(), Err(error), "{text:?}");
    }
}

#[test]
fn clashing_chords_are_refused_or_warned_about() {
    for text in [
        "shift+s",
        "shift+f5",
        "cmd+c",
        "cmd+v",
        "cmd+q",
        "cmd+tab",
        "cmd+shift+4",
    ] {
        let check = shortcut(text).check();
        assert!(
            matches!(check, ShortcutCheck::Refused(_)),
            "{text} {check:?}"
        );
    }
    for text in [
        "cmd+k",
        "cmd+shift+m",
        "cmd+alt+a",
        "cmd+shift+p",
        "alt+s",
        "alt+shift+s",
    ] {
        let check = shortcut(text).check();
        assert!(
            matches!(check, ShortcutCheck::Warned(_)),
            "{text} {check:?}"
        );
    }
    for text in ["both-shift", "both-option", "cmd+alt+s", "ctrl+shift+s"] {
        assert_eq!(shortcut(text).check(), ShortcutCheck::Fine, "{text}");
    }
    assert_eq!(
        shortcut("cmd+c").check(),
        ShortcutCheck::Refused("⌘C is used for Copy.".to_owned())
    );
    for reserved in RESERVED_SHORTCUTS {
        assert_ne!(
            shortcut(reserved).check(),
            ShortcutCheck::Fine,
            "{reserved}"
        );
    }
}

#[test]
fn the_prefs_survive_a_restart_and_an_older_file_has_the_defaults() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut prefs = ChatPrefs::default();
    prefs.set_snap_shots(SnapShotPrefs {
        enabled: true,
        include_text: false,
        sound: false,
        flash: true,
        animation: false,
        shortcut: shortcut("cmd+alt+s"),
    });
    chat_prefs::save(dir.path(), &prefs)?;
    assert_eq!(chat_prefs::load(dir.path()), prefs);

    let load = |json: &str| -> anyhow::Result<ChatPrefs> {
        std::fs::write(dir.path().join(chat_prefs::FILE), json)?;
        Ok(chat_prefs::load(dir.path()))
    };
    let old = load(r#"{"version":1,"drivers":[],"plain_composer":true}"#)?;
    assert!(old.plain_composer);
    assert_eq!(
        old.snap_shots,
        SnapShotPrefs {
            enabled: false,
            include_text: true,
            sound: true,
            flash: true,
            animation: true,
            shortcut: SnapShotShortcut::Pair(SnapShotModifier::Shift),
        }
    );
    // A shortcut that cannot be read, or used, costs nothing else in the file.
    for stored in ["both-hyper", "cmd+c"] {
        let kept = load(&format!(
            r#"{{"version":1,"drivers":[],"plain_composer":true,"snap_shots":{{"enabled":true,"shortcut":"{stored}"}}}}"#
        ))?;
        assert!(kept.plain_composer);
        assert_eq!(kept.snap_shots, on());
    }
    Ok(())
}

#[test]
fn each_setting_is_merged_on_its_own_across_windows() {
    let base = ChatPrefs::default();
    let (mut mine, mut theirs) = (base.clone(), base.clone());
    mine.snap_shots.enabled = true;
    mine.snap_shots.shortcut = shortcut("cmd+alt+s");
    theirs.snap_shots.sound = false;
    assert_eq!(
        chat_prefs::merge(&base, &mine, &theirs).snap_shots,
        SnapShotPrefs {
            enabled: true,
            sound: false,
            shortcut: shortcut("cmd+alt+s"),
            ..SnapShotPrefs::default()
        }
    );
}

#[test]
fn while_off_nothing_watches_or_asks() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let off = SnapShotPrefs::default();
    assert_eq!(model.start(&off), []);
    for input in [
        SnapShotInput::SetShortcut {
            shortcut: "cmd+alt+s".to_owned(),
        },
        SnapShotInput::SetIncludeText { on: false },
        SnapShotInput::SetSound { on: false },
        SnapShotInput::CheckPermissions,
    ] {
        assert_eq!(model.input(&off, input).1, []);
    }
    assert_eq!(model.update(&off, Event::Pressed), []);
}

#[test]
fn turning_on_watches_and_asks_only_for_what_is_needed() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let ask = |permission| Effect::AskSnapShotPermission { permission };
    let watch = Effect::WatchSnapShots {
        shortcut: Some(SnapShotShortcut::default()),
    };
    let without_text = SnapShotPrefs {
        include_text: false,
        ..SnapShotPrefs::default()
    };
    let (prefs, effects) = model.input(&without_text, SnapShotInput::SetEnabled { on: true });
    assert_eq!(
        effects,
        [watch, ask(SnapShotPermission::ScreenRecording)],
        "no text, no Accessibility"
    );
    let (prefs, effects) = model.input(&prefs, SnapShotInput::SetIncludeText { on: true });
    assert_eq!(effects, [ask(SnapShotPermission::Accessibility)]);
    let (_, effects) = model.input(&prefs, SnapShotInput::SetEnabled { on: false });
    assert_eq!(effects, [Effect::WatchSnapShots { shortcut: None }]);

    // The text is on from the start: one prompt still, and Accessibility is only looked at.
    let (_, effects) = model.input(
        &SnapShotPrefs::default(),
        SnapShotInput::SetEnabled { on: true },
    );
    assert_eq!(
        effects[1..],
        [
            ask(SnapShotPermission::ScreenRecording),
            Effect::CheckSnapShotPermission {
                permission: SnapShotPermission::Accessibility
            }
        ]
    );
}

fn stands(permission: SnapShotPermission, status: SnapShotPermissionStatus) -> Event {
    Event::Permission { permission, status }
}

#[test]
fn a_reset_is_only_the_users_and_only_after_asking_plainly() {
    use SnapShotPermissionStatus::{Granted, NotGranted};
    let screen = SnapShotPermission::ScreenRecording;
    let reset = || SnapShotInput::ResetScreenRecording;
    let mut model = SnapShots::new(Some(SUPPORT));
    model.update(&on(), stands(screen, NotGranted));
    assert_eq!(model.view(&on()).reset_warning, None, "not asked yet");
    assert_eq!(model.input(&on(), reset()).1, []);

    let ask = SnapShotInput::AskPermission { permission: screen };
    let (_, effects) = model.input(&on(), ask);
    assert_eq!(
        effects,
        [Effect::AskSnapShotPermission { permission: screen }]
    );
    let warning = model.view(&on()).reset_warning.unwrap_or_default();
    assert!(warning.contains("your agents"), "{warning}");
    assert_eq!(
        model.input(&on(), reset()).1,
        [Effect::ResetSnapShotScreenRecording]
    );
    model.update(&on(), Event::ResetFailed("No.".to_owned()));
    model.update(&on(), stands(screen, NotGranted));
    assert_eq!(model.view(&on()).reset_error.as_deref(), Some("No."));

    // Granted meanwhile: a press on its way clears nothing.
    model.update(&on(), stands(screen, Granted));
    assert_eq!(model.view(&on()).reset_warning, None);
    assert_eq!(model.view(&on()).reset_error, None);
    assert_eq!(model.input(&on(), reset()).1, []);
}

#[test]
fn a_grant_and_a_removal_show_with_what_to_do() {
    use SnapShotPermissionStatus::{Granted, NeedsReopen, NotGranted};
    let mut model = SnapShots::new(Some(SUPPORT));
    for permission in [
        SnapShotPermission::ScreenRecording,
        SnapShotPermission::Accessibility,
    ] {
        for (status, says) in [
            (NotGranted, Some("System Settings")),
            (NeedsReopen, Some("open it again")),
            (Granted, None),
            (NotGranted, Some("System Settings")),
        ] {
            model.update(&on(), stands(permission, status));
            let view = model.view(&on());
            let (stands, note) = match permission {
                SnapShotPermission::ScreenRecording => {
                    (view.screen_recording, view.screen_recording_note)
                }
                SnapShotPermission::Accessibility => (view.accessibility, view.accessibility_note),
            };
            assert_eq!(stands, status);
            assert_eq!(note.is_some(), says.is_some());
            assert!(note.unwrap_or_default().contains(says.unwrap_or_default()));
        }
    }
    model.update(&on(), Event::Failed(CaptureFailure::NeedsReopen));
    assert_eq!(model.view(&on()).screen_recording, NeedsReopen);
}

#[test]
fn a_refused_shortcut_changes_nothing_and_says_why() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let input = SnapShotInput::SetShortcut {
        shortcut: "cmd+v".to_owned(),
    };
    let (prefs, effects) = model.input(&on(), input);
    assert_eq!(prefs, on());
    let [Effect::Toast(toast)] = effects.as_slice() else {
        panic!("one toast, not {effects:?}");
    };
    assert_eq!(toast.0.body.as_deref(), Some("⌘V is used for Paste."));
}

#[test]
fn a_press_captures_as_the_settings_say_and_the_capture_waits_for_a_draft() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let prefs = SnapShotPrefs {
        flash: false,
        ..on()
    };
    let request = CaptureRequest {
        include_text: true,
        sound: true,
        flash: false,
        animation: true,
        behind_app: false,
    };
    assert_eq!(
        model.update(&prefs, Event::Pressed),
        [Effect::CaptureSnapShot { request }]
    );
    let capture = Capture {
        png: vec![1, 2, 3],
        app_name: "Safari".to_owned(),
        window_title: "Bank".to_owned(),
        text: Some("secret".to_owned()),
        text_cut: false,
    };
    let debug = format!("{:?}", Event::Captured(capture.clone()));
    assert!(
        !debug.contains("secret") && !debug.contains("Bank"),
        "{debug}"
    );
    let behind = CaptureRequest {
        behind_app: true,
        ..request
    };
    assert_eq!(
        model.take(&prefs),
        [Effect::CaptureSnapShot { request: behind }]
    );
    assert_eq!(
        model.update(&prefs, Event::Captured(capture.clone())),
        [Effect::BringForward]
    );
    assert_eq!(model.take_capture(), Some(capture));
    assert_eq!(model.take_capture(), None);
}

#[test]
fn a_failure_is_said_and_a_failed_watch_shows_until_the_shortcut_changes() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let effects = model.update(&on(), Event::Failed(CaptureFailure::NotPermitted));
    let [Effect::BringForward, Effect::Toast(toast)] = effects.as_slice() else {
        panic!("forward with a toast, not {effects:?}");
    };
    let body = toast.0.body.as_deref().unwrap_or_default();
    assert!(body.contains("System Settings"), "what to do: {body}");
    assert_eq!(
        model.view(&on()).screen_recording,
        SnapShotPermissionStatus::NotGranted
    );
    let message = "Another app uses it.".to_owned();
    let refused = |text: &str, kept| Event::WatchFailed {
        shortcut: shortcut(text),
        kept,
        message: message.clone(),
    };
    model.update(&on(), refused("cmd+alt+k", None));
    assert_eq!(model.view(&on()).shortcut_error, None, "not the one in use");
    model.update(&on(), refused("both-shift", None));
    assert_eq!(model.view(&on()).shortcut_error, Some(message.clone()));
    let (prefs, _) = model.input(
        &on(),
        SnapShotInput::SetShortcut {
            shortcut: "cmd+alt+s".to_owned(),
        },
    );
    assert_eq!(model.view(&prefs).shortcut_error, None);

    // The one before goes on: the settings name it again, and say why.
    let event = refused("cmd+alt+s", Some(SnapShotShortcut::default()));
    assert_eq!(SnapShots::fallen_back(&prefs, &event), Some(on()));
    assert_eq!(SnapShots::fallen_back(&on(), &event), None);
    model.update(&prefs, event);
    assert_eq!(
        model.view(&on()).shortcut_error.as_deref(),
        Some("Another app uses it. The shortcut is still both Shift keys.")
    );
}

#[test]
fn take_snapshot_says_why_while_off_and_is_left_out_with_no_engine() {
    let off = SnapShotPrefs::default();
    let model = SnapShots::new(Some(SUPPORT));
    assert!(matches!(model.take(&off).as_slice(), [Effect::Toast(_)]));
    assert!(matches!(model.command(&off), Some(Err(_))));
    assert_eq!(model.command(&on()), Some(Ok(())));
    let none = SnapShots::new(None);
    assert_eq!(none.take(&on()), []);
    assert_eq!(none.command(&on()), None);
}

fn record(
    model: &mut SnapShots,
    prefs: &SnapShotPrefs,
    text: &str,
) -> (SnapShotPrefs, Vec<Effect>) {
    model.input(prefs, SnapShotInput::RecordShortcut { on: true });
    assert!(model.view(prefs).recording);
    let shortcut = text.to_owned();
    model.input(prefs, SnapShotInput::Recorded { shortcut })
}

#[test]
fn the_recorder_takes_a_chord_goes_on_after_a_refused_one_and_can_be_cancelled() {
    let mut model = SnapShots::new(Some(SUPPORT));
    let resume = Effect::PauseSnapShots {
        on: false,
        shortcut: Some(SnapShotShortcut::default()),
    };
    let (prefs, effects) = record(&mut model, &on(), "cmd+c");
    assert_eq!((&prefs, effects), (&on(), Vec::new()));
    let view = model.view(&prefs);
    assert!(view.recording, "still listening");
    assert_eq!(
        view.recorder_note.as_deref(),
        Some("⌘C is used for Copy. Press another, or Esc to cancel.")
    );

    let shortcut_input = |text: &str| SnapShotInput::Recorded {
        shortcut: text.to_owned(),
    };
    let (prefs, effects) = model.input(&on(), shortcut_input("cmd+alt+s"));
    assert_eq!(prefs.shortcut, shortcut("cmd+alt+s"));
    assert_eq!(
        effects,
        [Effect::WatchSnapShots {
            shortcut: Some(shortcut("cmd+alt+s"))
        }],
        "the new watch ends the pause"
    );
    let view = model.view(&prefs);
    assert!(!view.recording && view.can_reset_shortcut);
    assert_eq!(view.recorder_note.as_deref(), Some("Set to ⌥⌘S."));
    // Not recording: a late key press changes nothing.
    assert_eq!(
        model.input(&prefs, shortcut_input("cmd+alt+k")),
        (prefs, Vec::new())
    );

    // The same one again, and a cancelled recording: what was paused goes on.
    let (_, effects) = record(&mut model, &on(), "both-shift");
    assert_eq!(effects, std::slice::from_ref(&resume));
    model.input(&on(), SnapShotInput::RecordShortcut { on: true });
    let cancelled = model.input(&on(), SnapShotInput::RecordShortcut { on: false });
    assert_eq!(cancelled, (on(), vec![resume.clone()]));
    assert_eq!(
        model.view(&on()).recorder_note.as_deref(),
        Some("Not changed. It is still both Shift keys.")
    );
    model.input(&on(), SnapShotInput::RecordShortcut { on: true });
    assert_eq!(model.page_left(&on()), [resume]);
    assert_eq!(model.page_left(&on()), []);
    assert_eq!(model.view(&on()).recorder_note, None);
}

#[test]
fn a_key_press_is_recorded_by_its_place_on_the_keyboard() {
    for (code, text) in [
        ("KeyS", Some("cmd+alt+s")),
        ("Digit5", Some("cmd+alt+5")),
        ("F5", Some("cmd+alt+f5")),
        ("ArrowUp", Some("cmd+alt+up")),
        ("BracketLeft", Some("cmd+alt+bracketleft")),
        ("Escape", Some("cmd+alt+escape")),
        ("MetaLeft", None),
        ("ShiftRight", None),
        ("", None),
    ] {
        let recorded = recorded_shortcut(code, true, false, true, false);
        assert_eq!(recorded.as_deref(), text, "{code}");
        if let Some(recorded) = recorded {
            assert!(recorded.parse::<SnapShotShortcut>().is_ok(), "{recorded}");
        }
    }
    let plain = recorded_shortcut("KeyS", false, false, false, false);
    assert_eq!(plain.as_deref(), Some("s"));
}

#[test]
fn every_state_has_its_own_words() {
    use SnapShotPermissionStatus::{Granted, NeedsReopen, NotGranted};
    let screen = SnapShotPermission::ScreenRecording;
    let mut model = SnapShots::new(Some(SUPPORT));
    let mut seen = Vec::new();
    let mut look = |model: &SnapShots, prefs: &SnapShotPrefs| {
        let status = model.view(prefs).status;
        seen.push((status.label.clone(), status.detail.clone()));
        status
    };
    assert_eq!(look(&model, &SnapShotPrefs::default()).label, "Off");
    assert_eq!(look(&model, &on()).label, "Checking");
    model.update(&on(), stands(screen, NotGranted));
    assert_eq!(look(&model, &on()).label, "Permission missing");
    model.update(&on(), stands(screen, NeedsReopen));
    assert_eq!(look(&model, &on()).label, "Reopen needed");
    model.update(&on(), stands(screen, Granted));
    let ready = look(&model, &on());
    assert_eq!(ready.label, "Ready");
    assert!(ready.detail.contains("both Shift keys"), "{ready:?}");
    assert!(ready.detail.contains("Accessibility"), "{ready:?}");
    model.update(
        &on(),
        Event::WatchFailed {
            shortcut: SnapShotShortcut::default(),
            kept: None,
            message: "Another app uses it.".to_owned(),
        },
    );
    assert_eq!(look(&model, &on()).label, "Shortcut not working");
    let count = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), count, "{seen:?}");
}

#[test]
fn a_missing_permission_has_one_button_that_moves_on_once_asked() {
    use SnapShotPermissionAction::{Ask, OpenSettings};
    let mut model = SnapShots::new(Some(SUPPORT));
    for permission in [
        SnapShotPermission::ScreenRecording,
        SnapShotPermission::Accessibility,
    ] {
        let action = |model: &SnapShots, prefs: &SnapShotPrefs| {
            let view = model.view(prefs);
            match permission {
                SnapShotPermission::ScreenRecording => view.screen_recording_action,
                SnapShotPermission::Accessibility => view.accessibility_action,
            }
        };
        assert_eq!(action(&model, &on()), None, "not known yet");
        model.update(
            &on(),
            stands(permission, SnapShotPermissionStatus::NotGranted),
        );
        assert_eq!(action(&model, &on()), Some(Ask));
        assert_eq!(action(&model, &SnapShotPrefs::default()), None, "off");
        model.input(&on(), SnapShotInput::AskPermission { permission });
        assert_eq!(action(&model, &on()), Some(OpenSettings));
        assert_eq!(
            model
                .input(&on(), SnapShotInput::OpenPermissionSettings { permission })
                .1,
            [Effect::OpenSnapShotSettings { permission }]
        );
        model.update(&on(), stands(permission, SnapShotPermissionStatus::Granted));
        assert_eq!(action(&model, &on()), None);
    }
}

#[test]
fn a_test_capture_shows_on_the_page_and_never_waits_for_a_draft() {
    let picture = TestPicture::default();
    let mut model = SnapShots::with_picture(Some(SUPPORT), picture.clone());
    let off = SnapShotPrefs::default();
    assert_eq!(model.input(&off, SnapShotInput::TestCapture).1, []);
    assert!(model.view(&off).test_disabled_reason.is_some());

    let effects = model.input(&on(), SnapShotInput::TestCapture).1;
    assert!(
        matches!(effects.as_slice(), [Effect::TestSnapShot { request }]
            if request.behind_app && request.sound && request.flash && !request.animation),
        "{effects:?}"
    );
    assert!(model.view(&on()).testing);
    let capture = Capture {
        png: vec![1, 2, 3],
        app_name: "Safari".to_owned(),
        window_title: "Bank".to_owned(),
        text: Some("secret".to_owned()),
        text_cut: false,
    };
    assert_eq!(model.update(&on(), Event::Tested(Ok(capture.clone()))), []);
    assert!(!model.has_capture(), "in no draft");
    let tested = model.view(&on()).tested.expect("the test");
    assert_eq!(tested.text.as_deref(), Some("secret"));
    assert!(!format!("{tested:?}").contains("secret"));
    assert_eq!(picture.get(tested.id).as_deref(), Some(&vec![1, 2, 3]));

    model.page_left(&on());
    assert_eq!(model.view(&on()).tested, None);
    assert_eq!(picture.get(tested.id), None);
    model.update(&on(), Event::Tested(Ok(capture)));
    assert_eq!(model.view(&on()).tested, None, "one that came too late");

    model.input(&on(), SnapShotInput::TestCapture);
    let failed = Event::Tested(Err(CaptureFailure::NoWindow));
    assert_eq!(
        model.update(&on(), failed),
        [],
        "no toast: the page says it"
    );
    let view = model.view(&on());
    assert!(!view.testing && view.test_error.is_some());
}
