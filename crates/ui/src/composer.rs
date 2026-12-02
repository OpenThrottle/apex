//! The chat composer: a growing textarea, model / effort / access selects, a targets popover,
//! the full-access warning, a Remember toggle, the dictation mic and the Send / Queue button. Enter
//! sends and Shift+Enter adds a newline; Cmd/Ctrl+Shift+M dictates (the shell's hotkeys). What the
//! controls offer, and whether they work, comes from `ComposerView`.

use dioxus::prelude::*;
use ot_app_core::{
    ChoiceView, ComposerView, DictationModelStatus, DictationPhase, DictationView,
    DriverChoiceView, Intent,
};

use crate::common::{Icon, send};
use crate::target_picker::Targets;

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_QUEUE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";
const ICON_MIC: &str =
    "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3";
/// The mic with a plus: dictation needs its speech model first.
const ICON_MIC_SETUP: &str = "M10 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM17 10v2a7 7 0 0 1-14 0v-2M10 19v3M20 2v6M17 5h6";
const ICON_WAVE: &str = "M3 12h1M7 8v8M11 5v14M15 8v8M19 10v4";
const ICON_DISCARD: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM15 9l-6 6M9 9l6 6";

/// `focus` is the view's `focus_composer`: the text field takes focus whenever it appears or
/// changes while not 0 (a new thread was asked for).
#[component]
pub fn Composer(composer: ComposerView, online: bool, focus: u64) -> Element {
    // What is typed. The model's draft only feeds it when it is cleared (after a send) or restored
    // into an empty field, so a late echo of the draft never overwrites fresh typing.
    let mut text = use_signal(|| composer.draft.clone());
    let draft = composer.draft.clone();
    use_effect(use_reactive!(|draft| {
        if draft.is_empty() || text.peek().is_empty() {
            text.set(draft);
        }
    }));
    // A finished dictation appends to the model's draft: take it, even over typed text (the draft
    // already holds that typing).
    let phase = composer.dictation.phase;
    let mut last_phase = use_signal(|| phase);
    let dictated = composer.draft.clone();
    use_effect(use_reactive!(|phase, dictated| {
        let before = *last_phase.peek();
        if before != DictationPhase::Idle && phase == DictationPhase::Idle {
            text.set(dictated);
        }
        if before != phase {
            last_phase.set(phase);
        }
    }));
    let mut field = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_effect(use_reactive!(|focus| {
        if focus != 0
            && let Some(field) = field()
        {
            spawn(async move {
                let _ = field.set_focus(true).await;
            });
        }
    }));
    let editable = composer.can_edit && online;
    let can_send = composer.can_send && online;
    let rows = text.read().lines().count().clamp(1, 8);
    let mut submit = move || {
        if can_send {
            send(Intent::SendChat);
            text.set(String::new());
        }
    };
    let send_title = if online {
        composer
            .send_disabled_reason
            .clone()
            .unwrap_or_else(|| composer.send_label.clone())
    } else {
        "You are offline".to_owned()
    };
    let access_modes = composer.access_modes.clone();
    let current_access = access_modes.iter().find(|mode| mode.selected).cloned();
    let access_class = if current_access.as_ref().is_some_and(|mode| mode.elevated) {
        "select elevated"
    } else {
        "select"
    };
    rsx! {
        div { class: "composer",
            if let Some(error) = composer.setup_error.as_ref().or(composer.error.as_ref()) {
                div { class: "composer-error", "{error}" }
            }
            DictationStrip { dictation: composer.dictation.clone() }
            if online && !composer.slash_commands.is_empty() {
                div { class: "slash-menu", role: "listbox", aria_label: "Commands",
                    for command in composer.slash_commands.iter().cloned() {
                        button {
                            key: "{command.name}",
                            role: "option",
                            onclick: move |_| {
                                send(Intent::RunSessionCommand { command: command.command });
                                text.set(String::new());
                            },
                            span { class: "slash-name", "{command.name}" }
                            span { class: "slash-description", "{command.description}" }
                        }
                    }
                }
            }
            textarea {
                class: "composer-input",
                rows: "{rows}",
                onmounted: move |event| field.set(Some(event.data())),
                placeholder: "Message {composer.driver_name}",
                value: "{text}",
                disabled: !editable,
                oninput: move |event| {
                    let value = event.value();
                    text.set(value.clone());
                    send(Intent::SetChatDraft { text: value });
                },
                onkeydown: move |event| {
                    let plain = !event.modifiers().shift() && !event.is_composing();
                    if event.key() == Key::Enter && plain {
                        event.prevent_default();
                        submit();
                    }
                },
            }
            div { class: "composer-bar",
                DriverPicker {
                    name: composer.driver_name.clone(),
                    drivers: composer.drivers.clone(),
                    can_pick: composer.can_pick_driver,
                    reason: composer.driver_disabled_reason.clone(),
                    warned: composer.driver_warning.is_some(),
                    onselect: move |driver| send(Intent::SetChatDriver { driver }),
                }
                Picker {
                    title: "Model",
                    choices: composer.models.clone(),
                    disabled: !editable,
                    onselect: move |model| send(Intent::SetChatModel { model }),
                }
                Picker {
                    title: "Effort",
                    choices: composer.efforts.clone(),
                    disabled: !editable,
                    onselect: move |effort| send(Intent::SetChatEffort { effort }),
                }
                select {
                    class: "{access_class}",
                    aria_label: "Access",
                    title: current_access.as_ref().map(|mode| mode.description.clone()).unwrap_or_default(),
                    disabled: !editable,
                    onchange: {
                        let modes = access_modes.clone();
                        move |event| {
                            if let Some(mode) = event.value().parse::<usize>().ok().and_then(|n| modes.get(n)) {
                                send(Intent::SetChatAccess { access: mode.access });
                            }
                        }
                    },
                    for (n, mode) in access_modes.iter().enumerate() {
                        option {
                            key: "{n}",
                            value: "{n}",
                            selected: mode.selected,
                            title: "{mode.description}",
                            "{mode.label}"
                        }
                    }
                }
                Targets { composer: composer.clone(), disabled: !editable }
                div { class: "composer-actions",
                if composer.can_remember_access {
                    label { class: "remember", title: "Keep this access level for new threads",
                        input {
                            r#type: "checkbox",
                            checked: composer.remember_access,
                            disabled: !editable,
                            onchange: move |event| send(Intent::SetChatRemember { remember: event.checked() }),
                        }
                        "Remember"
                    }
                }
                DictationButton { dictation: composer.dictation.clone() }
                button {
                    class: "btn primary send",
                    disabled: !can_send,
                    title: "{send_title}",
                    onclick: move |_| submit(),
                    Icon { d: if composer.will_queue { ICON_QUEUE } else { ICON_SEND } }
                    "{composer.send_label}"
                }
                }
            }
            if let Some(warning) = &composer.driver_warning {
                div { class: "composer-error", "{warning}" }
            }
            if let Some(warning) = &composer.warning {
                div { class: "composer-warning",
                    Icon { d: ICON_WARN }
                    "{warning}"
                }
            }
        }
    }
}

/// The agent driver: a select on a new chat, a fixed label once the chat has started. A driver
/// that cannot run is disabled and its option says why, with the fix.
#[component]
fn DriverPicker(
    name: String,
    drivers: Vec<DriverChoiceView>,
    can_pick: bool,
    reason: Option<String>,
    warned: bool,
    onselect: EventHandler<String>,
) -> Element {
    if !can_pick {
        return rsx! {
            span {
                class: "select fixed muted",
                title: reason.unwrap_or_default(),
                "{name}"
            }
        };
    }
    rsx! {
        select {
            class: if warned { "select elevated" } else { "select" },
            aria_label: "Agent",
            title: "Agent",
            onchange: move |event| onselect.call(event.value()),
            for driver in drivers.iter() {
                option {
                    key: "{driver.id}",
                    value: "{driver.id}",
                    selected: driver.selected,
                    disabled: !driver.can_select,
                    title: driver.disabled_reason.clone().unwrap_or_default(),
                    // A native select cannot show a second line: the fix is the option's text.
                    if let Some(reason) = &driver.disabled_reason {
                        "{reason}"
                    } else {
                        "{driver.name}"
                    }
                }
            }
        }
    }
}

/// A single-choice select over a list of options.
#[component]
pub(crate) fn Picker(
    title: &'static str,
    choices: Vec<ChoiceView>,
    disabled: bool,
    onselect: EventHandler<String>,
) -> Element {
    rsx! {
        select {
            class: "select",
            aria_label: "{title}",
            title: "{title}",
            disabled,
            onchange: move |event| onselect.call(event.value()),
            for choice in choices.iter() {
                option { key: "{choice.id}", value: "{choice.id}", selected: choice.selected, "{choice.label}" }
            }
        }
    }
}

/// The mic: starts a dictation, or finishes the one running. While the speech model is missing it
/// carries a plus and opens Settings › Dictation (app-core routes the intent there); while the
/// model downloads it is disabled and says how far along it is. Hidden with no engine.
#[component]
fn DictationButton(dictation: DictationView) -> Element {
    if !dictation.available {
        return rsx! {};
    }
    let listening = dictation.phase != DictationPhase::Idle;
    let (label, title) = match (dictation.phase, dictation.model_hint.clone()) {
        (DictationPhase::Idle, Some(hint)) => (hint.clone(), hint),
        (DictationPhase::Idle, None) => (
            "Dictate".to_owned(),
            dictation
                .start_disabled_reason
                .clone()
                .unwrap_or_else(|| "Dictate (Cmd+Shift+M)".to_owned()),
        ),
        (DictationPhase::Listening, _) => (
            "Finish dictation".to_owned(),
            "Finish dictation (Cmd+Shift+M)".to_owned(),
        ),
        (DictationPhase::Stopping, _) => ("Finish dictation".to_owned(), "Finishing…".to_owned()),
    };
    let disabled = if listening {
        !dictation.can_stop
    } else {
        !dictation.can_start && !dictation.needs_model
    };
    let class = if dictation.phase == DictationPhase::Listening {
        "dictate listening"
    } else if dictation.model.status == DictationModelStatus::Downloading {
        "dictate downloading"
    } else {
        "dictate"
    };
    let icon = if dictation.needs_model {
        ICON_MIC_SETUP
    } else {
        ICON_MIC
    };
    rsx! {
        button {
            class: "{class}",
            aria_label: "{label}",
            aria_pressed: listening,
            title: "{title}",
            disabled,
            onclick: move |_| send(Intent::ToggleDictation),
            Icon { d: icon }
        }
    }
}

/// While a dictation runs: what has been heard so far and a discard button. After a failure: why.
#[component]
fn DictationStrip(dictation: DictationView) -> Element {
    if dictation.phase == DictationPhase::Idle {
        return match &dictation.error {
            Some(error) => rsx! { div { class: "composer-error", "{error}" } },
            None => rsx! {},
        };
    }
    let (text, class) = if !dictation.partial.is_empty() {
        (dictation.partial.clone(), "dictation-text")
    } else if dictation.phase == DictationPhase::Stopping {
        ("Finishing…".to_owned(), "dictation-text muted")
    } else {
        ("Listening…".to_owned(), "dictation-text muted")
    };
    rsx! {
        div { class: "dictation-strip", role: "status", aria_live: "polite", aria_label: "Dictating",
            span { class: "dictation-wave", Icon { d: ICON_WAVE } }
            span { class: "{class}", "{text}" }
            button {
                class: "dictation-discard",
                aria_label: "Discard dictation",
                title: "Discard what was dictated",
                disabled: !dictation.can_cancel,
                onclick: move |_| send(Intent::CancelDictation),
                Icon { d: ICON_DISCARD }
            }
        }
    }
}
