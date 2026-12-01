//! The chat composer: a growing textarea, model / effort / access selects, a targets popover,
//! the full-access warning, a Remember toggle and the Send / Queue button. Enter sends and
//! Shift+Enter adds a newline. What the controls offer, and whether they work, comes from
//! `ComposerView`.

use dioxus::prelude::*;
use ot_app_core::{ChoiceView, ComposerView, DriverChoiceView, Intent};

use crate::common::{Icon, send};
use crate::target_picker::Targets;

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_QUEUE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_WARN: &str = "M12 3l10 18H2zM12 10v5M12 18h.01";

#[component]
pub fn Composer(composer: ComposerView, online: bool) -> Element {
    // What is typed. The model's draft only feeds it when it is cleared (after a send) or restored
    // into an empty field, so a late echo of the draft never overwrites fresh typing.
    let mut text = use_signal(|| composer.draft.clone());
    let draft = composer.draft.clone();
    use_effect(use_reactive!(|draft| {
        if draft.is_empty() || text.peek().is_empty() {
            text.set(draft);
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
            textarea {
                class: "composer-input",
                rows: "{rows}",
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
                    label { class: "remember", title: "Keep this access level for new chats",
                        input {
                            r#type: "checkbox",
                            checked: composer.remember_access,
                            disabled: !editable,
                            onchange: move |event| send(Intent::SetChatRemember { remember: event.checked() }),
                        }
                        "Remember"
                    }
                }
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
