//! Settings › SnapShots (plan 01a2bf4e): the switch and whether it works, the permissions, the
//! shortcut with its recorder, the app text, the feedback and a test capture. What each says and
//! may do comes from app-core's `SnapShotsView`; the page is listed only with an engine.
//!
//! The recorder is one button. While it records, [`RECORDER`] takes every key press before the
//! rest of the page and the app's menu do, except Tab, which leaves the button and so cancels, as
//! anything else that takes the keyboard away does.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::snap_shot::{
    SnapShotPermission, SnapShotPermissionAction, SnapShotPermissionStatus, SnapShotTestView,
    recorded_shortcut,
};
use ot_app_core::{Intent, SnapShotInput, SnapShotsView, setting_key};
use serde::Deserialize;

use crate::common::{Pill, send};
use crate::panels::PanelMotion;
use crate::settings_rows::{PillRow, PlainRow, SegmentedRow, SettingsSection};

/// The rows' titles: Search settings finds each (`settings_search`), as a test checks.
const TURN_ON: &str = "Turn on SnapShots";
const STATUS: &str = "Status";
const SCREEN_RECORDING: &str = "Screen Recording";
const ACCESSIBILITY: &str = "Accessibility";
const SHORTCUT: &str = "Capture shortcut";
const PAIR: &str = "Key pair";
const CHORD: &str = "Key combination";
const INCLUDE_TEXT: &str = "Include app text";
const SOUND: &str = "Sound";
const FLASH: &str = "Flash";
const ANIMATION: &str = "Animation";
const TEST: &str = "Test capture";

/// The default shortcut, as `SnapShotInput::SetShortcut` takes it.
const BOTH_SHIFT: &str = "both-shift";

/// Sends each key pressed while the recorder is on. On the window and in the capture phase, so
/// neither the page's own shortcuts nor, as the event is then handled, the menu's act on it.
const RECORDER: &str = r#"
const recorder = () => document.querySelector('#snap-shot-recorder[data-recording="true"]');
const onKey = (event) => {
  if (!recorder()) return;
  if (event.key === 'Tab' && !event.metaKey && !event.ctrlKey && !event.altKey) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  if (event.repeat || event.isComposing) return;
  dioxus.send({ code: event.code, command: event.metaKey, control: event.ctrlKey,
    option: event.altKey, shift: event.shiftKey });
};
// Pressing Cancel must not take the keyboard from it first: that cancels, and the click records again.
const onPress = (event) => {
  if (recorder()?.contains(event.target)) event.preventDefault();
};
window.otSnapShotRecorder?.();
window.addEventListener('keydown', onKey, true);
window.addEventListener('mousedown', onPress, true);
window.otSnapShotRecorder = () => {
  window.removeEventListener('keydown', onKey, true);
  window.removeEventListener('mousedown', onPress, true);
};
await new Promise(() => {});
"#;

#[derive(Debug, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // One per modifier.
struct KeyPress {
    code: String,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
}

impl KeyPress {
    /// What to tell the model; nothing for a modifier on its own.
    fn input(&self) -> Option<SnapShotInput> {
        let held = self.command || self.control || self.option || self.shift;
        if self.code == "Escape" && !held {
            return Some(SnapShotInput::RecordShortcut { on: false });
        }
        recorded_shortcut(
            &self.code,
            self.command,
            self.control,
            self.option,
            self.shift,
        )
        .map(|shortcut| SnapShotInput::Recorded { shortcut })
    }
}

fn input(input: SnapShotInput) {
    send(Intent::SnapShots { input });
}

#[component]
pub(crate) fn SnapShotsPage(view: SnapShotsView) -> Element {
    let motion = use_hook(try_consume_context::<PanelMotion>);
    let reduced = motion.is_some_and(|motion| (motion.reduced)());
    let text_needed = view.enabled && view.include_text;
    let animation = if reduced {
        "Moves the picture from the window into OpenThrottle. It has no effect now: Reduce Motion is \
         on in System Settings › Accessibility."
    } else {
        "Moves the picture from the window into OpenThrottle."
    };
    let test_label = if view.testing {
        "Capturing…"
    } else {
        "Test capture"
    };
    rsx! {
        SettingsSection { title: "SnapShots".to_owned(),
            Toggle {
                name: "enabled",
                label: TURN_ON,
                description: "Press a shortcut in any app to put its front window in your draft, with the app's name and the window's title. Nothing is sent until you send it.",
                on: view.enabled,
                onchange: |on| input(SnapShotInput::SetEnabled { on }),
            }
            PillRow {
                id: "snap-shot-status",
                label: STATUS.to_owned(),
                description: view.status.detail.clone(),
                pill: view.status.label.clone(),
                tone: view.status.tone,
            }
        }
        SettingsSection {
            title: "Setup".to_owned(),
            description: "What macOS has to allow. Agents' screenshots use the same Screen Recording permission.",
            PermissionRow {
                permission: SnapShotPermission::ScreenRecording,
                needed: view.enabled,
                status: view.screen_recording,
                note: view.screen_recording_note.clone(),
                action: view.screen_recording_action,
            }
            if let Some(warning) = &view.reset_warning {
                div { class: "ws-row sub", "data-row": "snap-shot-reset",
                    div { class: "ws-row-text",
                        div { class: "ws-row-desc", "{warning}" }
                        if let Some(error) = &view.reset_error {
                            div { class: "ws-error", role: "alert", "{error}" }
                        }
                    }
                    div { class: "ws-row-control",
                        PageButton {
                            name: "reset-ask",
                            label: "Reset and ask",
                            onclick: |()| input(SnapShotInput::ResetScreenRecording),
                        }
                    }
                }
            }
            if view.support.app_text {
                PermissionRow {
                    permission: SnapShotPermission::Accessibility,
                    needed: text_needed,
                    status: view.accessibility,
                    note: view.accessibility_note.clone(),
                    action: view.accessibility_action,
                }
            }
        }
        ShortcutSection { view: view.clone() }
        if view.support.app_text {
            SettingsSection { title: "App text".to_owned(),
                Toggle {
                    name: "text",
                    label: INCLUDE_TEXT,
                    description: "Adds the window's text to its picture, and goes to the agent with your message. Password fields are skipped. You can read the text on the draft before you send.",
                    on: view.include_text,
                    onchange: |on| input(SnapShotInput::SetIncludeText { on }),
                }
            }
        }
        SettingsSection { title: "Capture feedback".to_owned(),
            Toggle {
                name: "sound",
                label: SOUND,
                description: "Plays a sound when a window is captured.",
                on: view.sound,
                onchange: |on| input(SnapShotInput::SetSound { on }),
            }
            Toggle {
                name: "flash",
                label: FLASH,
                description: "Flashes the captured window.",
                on: view.flash,
                onchange: |on| input(SnapShotInput::SetFlash { on }),
            }
            Toggle {
                name: "animation",
                label: ANIMATION,
                description: animation,
                on: view.animation,
                onchange: |on| input(SnapShotInput::SetAnimation { on }),
            }
        }
        SettingsSection { title: "Try it".to_owned(),
            PlainRow {
                id: "snap-shot-test",
                label: TEST.to_owned(),
                description: "Captures the window behind OpenThrottle and shows it here. It goes in no draft and is gone when you leave this page.",
                PageButton {
                    name: "test",
                    label: test_label,
                    reason: view.test_disabled_reason.clone(),
                    onclick: |()| input(SnapShotInput::TestCapture),
                }
            }
            if let Some(error) = &view.test_error {
                div { class: "ws-note ws-error", role: "alert", "{error}" }
            }
            if let Some(tested) = view.tested.clone() {
                Tested { key: "{tested.id}", view: tested }
            }
        }
    }
}

/// The shortcut in use, the pairs to choose from and the recorder.
#[component]
fn ShortcutSection(view: SnapShotsView) -> Element {
    let pairs = view.pairs();
    let choices: Vec<String> = pairs.iter().map(|(_, text)| text.clone()).collect();
    rsx! {
        SettingsSection { title: "Shortcut".to_owned(),
            PlainRow {
                id: "snap-shot-shortcut",
                label: SHORTCUT.to_owned(),
                description: "Works in every app while SnapShots are on. Which keys you type is never looked at.",
                reset_label: view.can_reset_shortcut.then(|| "Reset to both Shift keys".to_owned()),
                onreset: |()| input(SnapShotInput::SetShortcut { shortcut: BOTH_SHIFT.to_owned() }),
                kbd { class: "snap-shot-keys", "{view.shortcut_label}" }
            }
            if let Some(error) = &view.shortcut_error {
                div { class: "ws-note ws-error", role: "alert", "{error}" }
            }
            if let Some(warning) = &view.shortcut_warning {
                div { class: "ws-note warn", role: "status", "{warning}" }
            }
            if !pairs.is_empty() {
                SegmentedRow {
                    id: "snap-shot-pair",
                    label: PAIR.to_owned(),
                    description: "Press the left and the right key together.",
                    items: pairs
                        .iter()
                        .map(|(name, text)| ((*name).to_owned(), *text == view.shortcut))
                        .collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(shortcut) = choices.get(index).cloned() {
                            input(SnapShotInput::SetShortcut { shortcut });
                        }
                    },
                }
            }
            RecorderRow { recording: view.recording, note: view.recorder_note.clone() }
        }
    }
}

#[component]
fn RecorderRow(recording: bool, note: Option<String>) -> Element {
    use_future(|| async {
        let mut keys = document::eval(RECORDER);
        while let Ok(press) = keys.recv::<KeyPress>().await {
            if let Some(said) = press.input() {
                input(said);
            }
        }
    });
    use_effect(use_reactive!(|recording| {
        if recording {
            // A click gives a button no focus in WebKit, and losing it is what cancels.
            document::eval("document.getElementById('snap-shot-recorder')?.focus();");
        }
    }));
    let note =
        note.unwrap_or_else(|| "Or record a key held with ⌘, ⌃ or ⌥, such as ⌥⌘S.".to_owned());
    rsx! {
        div { class: "ws-row", "data-row": "snap-shot-chord", "data-setting": setting_key(CHORD),
            div { class: "ws-row-text",
                div { id: "snap-shot-chord-title", class: "ws-row-title", "{CHORD}" }
                // Always here, so that a screen reader says each change of it.
                div {
                    id: "snap-shot-chord-desc",
                    class: "ws-row-desc",
                    role: "status",
                    "{note}"
                }
            }
            div { class: "ws-row-control",
                button {
                    r#type: "button",
                    id: "snap-shot-recorder",
                    class: if recording { "btn primary" } else { "btn" },
                    "data-slot": "button",
                    "data-snap": "record",
                    "data-recording": "{recording}",
                    aria_describedby: "snap-shot-chord-title snap-shot-chord-desc",
                    onclick: move |_| input(SnapShotInput::RecordShortcut { on: !recording }),
                    onblur: move |_| {
                        if recording {
                            input(SnapShotInput::RecordShortcut { on: false });
                        }
                    },
                    if recording { "Cancel" } else { "Record shortcut" }
                }
            }
        }
    }
}

/// A permission: what it is for, where it stands and its one button.
#[component]
fn PermissionRow(
    permission: SnapShotPermission,
    needed: bool,
    status: SnapShotPermissionStatus,
    note: Option<String>,
    action: Option<SnapShotPermissionAction>,
) -> Element {
    let (id, label, purpose) = match permission {
        SnapShotPermission::ScreenRecording => (
            "snap-shot-screen-recording",
            SCREEN_RECORDING,
            "To take the window's picture.",
        ),
        SnapShotPermission::Accessibility => (
            "snap-shot-accessibility",
            ACCESSIBILITY,
            "To read the window's text, for Include app text.",
        ),
    };
    let description = match note.filter(|_| needed) {
        Some(note) => format!("{purpose} {note}"),
        None => purpose.to_owned(),
    };
    let (pill, tone) = if needed {
        (status.label(), status.tone())
    } else {
        ("Not needed now", ot_app_core::Tone::Neutral)
    };
    rsx! {
        PlainRow { id, label: label.to_owned(), description,
            div { class: "ws-inline",
                Pill { label: pill.to_owned(), tone }
                if let Some(action) = action {
                    PageButton {
                        name: "ask",
                        label: action.label(),
                        onclick: move |()| input(match action {
                            SnapShotPermissionAction::Ask => SnapShotInput::AskPermission { permission },
                            SnapShotPermissionAction::OpenSettings => {
                                SnapShotInput::OpenPermissionSettings { permission }
                            }
                        }),
                    }
                }
            }
        }
    }
}

/// What the test captured: the picture, whose window it is and the text.
#[component]
fn Tested(view: SnapShotTestView) -> Element {
    let id = view.id;
    // Encoded once: this component is another for each test.
    let picture = use_hook(|| {
        try_consume_context::<Controller>()
            .and_then(|controller| controller.snap_shot_test_picture(id))
            .filter(|png| !png.is_empty())
            .map(|png| format!("data:image/png;base64,{}", STANDARD.encode(&*png)))
    });
    let title = if view.window_title.is_empty() {
        "Window with no title"
    } else {
        &view.window_title
    };
    rsx! {
        div { class: "ws-row ws-row-stack", "data-row": "snap-shot-tested",
            div { class: "ws-row-text", role: "status",
                div { class: "ws-row-title", "{title}" }
                div { class: "ws-row-desc", "{view.app_name}" }
            }
            if let Some(picture) = picture {
                img { class: "snap-shot-picture", src: "{picture}", alt: "The captured window" }
            }
            if let Some(note) = &view.text_note {
                div { class: "ws-row-desc", "{note}" }
            }
            if let Some(text) = &view.text {
                pre { class: "code", tabindex: "0", aria_label: "App text", "{text}" }
            }
        }
    }
}

/// A switch of this page.
#[component]
fn Toggle(
    name: &'static str,
    label: &'static str,
    description: String,
    on: bool,
    onchange: EventHandler<bool>,
) -> Element {
    let id = format!("snap-shot-{name}");
    rsx! {
        PlainRow { id: id.clone(), label: label.to_owned(), description,
            input {
                r#type: "checkbox",
                role: "switch",
                class: "ws-switch",
                "data-snap": name,
                checked: on,
                aria_checked: if on { "true" } else { "false" },
                aria_labelledby: "{id}-title",
                aria_describedby: "{id}-desc",
                onchange: move |event| onchange.call(event.checked()),
            }
        }
    }
}

/// A button of this page. With a `reason` it is disabled, and says so as its tooltip.
#[component]
fn PageButton(
    name: &'static str,
    label: &'static str,
    #[props(default)] reason: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "btn",
            "data-slot": "button",
            "data-snap": name,
            disabled: reason.is_some(),
            "data-tip": reason.unwrap_or_default(),
            onclick: move |_| onclick.call(()),
            "{label}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_app_core::snap_shot::{SnapShotPrefs, SnapShotSupport, SnapShots};
    use ot_app_core::{SettingsPage, search_settings};

    #[test]
    fn search_settings_finds_every_row_by_its_title() {
        for title in [
            TURN_ON,
            STATUS,
            SCREEN_RECORDING,
            ACCESSIBILITY,
            SHORTCUT,
            PAIR,
            CHORD,
            INCLUDE_TEXT,
            SOUND,
            FLASH,
            ANIMATION,
            TEST,
        ] {
            let hits = search_settings(title);
            assert!(
                hits.iter().any(|hit| hit.page == SettingsPage::SnapShots
                    && hit.key.as_deref() == Some(setting_key(title).as_str())),
                "{title}"
            );
        }
    }

    #[test]
    fn a_key_press_records_escape_cancels_and_a_modifier_waits() {
        let press = |code: &str, command| KeyPress {
            code: code.to_owned(),
            command,
            control: false,
            option: command,
            shift: false,
        };
        assert_eq!(
            press("KeyS", true).input(),
            Some(SnapShotInput::Recorded {
                shortcut: "cmd+alt+s".to_owned()
            })
        );
        assert_eq!(
            press("Escape", false).input(),
            Some(SnapShotInput::RecordShortcut { on: false })
        );
        assert_eq!(press("MetaLeft", true).input(), None);
    }

    #[test]
    fn the_page_builds_off_and_on() {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: SnapShotsView,
        }
        fn root(props: Root) -> Element {
            rsx! { SnapShotsPage { view: props.view.clone() } }
        }
        let model = SnapShots::new(Some(SnapShotSupport {
            app_text: true,
            modifier_pairs: true,
        }));
        for enabled in [false, true] {
            let view = model.view(&SnapShotPrefs {
                enabled,
                ..SnapShotPrefs::default()
            });
            VirtualDom::new_with_props(root, Root { view }).rebuild_in_place();
        }
    }
}
