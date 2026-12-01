//! The chat composer: a growing textarea, model / effort / access selects, a targets popover,
//! the full-access warning, a Remember toggle and the Send / Queue button. Enter sends and
//! Shift+Enter adds a newline. What the controls offer, and whether they work, comes from
//! `ComposerView`.

use dioxus::prelude::*;
use ot_app_core::{ChoiceView, ComposerView, Intent};

use crate::common::{Icon, send};

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_QUEUE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 7v5l3 2";
const ICON_FOLDER: &str =
    "M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";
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
            if let Some(warning) = &composer.warning {
                div { class: "composer-warning",
                    Icon { d: ICON_WARN }
                    "{warning}"
                }
            }
        }
    }
}

/// A single-choice select over a list of options.
#[component]
fn Picker(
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

/// The targets button and its multi-select popover.
#[component]
fn Targets(composer: ComposerView, disabled: bool) -> Element {
    let mut open = use_signal(|| false);
    let mut selected: Vec<_> = composer.targets.iter().filter(|t| t.selected).collect();
    selected.sort_by_key(|t| t.position.unwrap_or(u32::MAX));
    let title = match selected.as_slice() {
        [] => "Choose target".to_owned(),
        [only] => only.label.clone(),
        [first, rest @ ..] => format!("{} +{}", first.label, rest.len()),
    };
    let missing = selected.is_empty() && composer.target_required;
    let several = selected.len() > 1;
    let class = if missing {
        "select targets-btn missing"
    } else {
        "select targets-btn"
    };
    rsx! {
        div { class: "targets",
            button {
                class: "{class}",
                disabled,
                title: "Where the agent works",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_FOLDER }
                span { class: "targets-title", "{title}" }
            }
            if open() && !disabled {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "popover", role: "dialog", aria_label: "Targets",
                    h3 { class: "h2", "Targets" }
                    div { class: "caption",
                        "Up to {composer.max_targets}. The first is where the agent starts."
                    }
                    for target in composer.targets.iter() {
                        {
                            let id = target.id.clone();
                            let make_primary = id.clone();
                            rsx! {
                                div { key: "{target.id}", class: "target-row",
                                    label { class: "target-label",
                                        input {
                                            r#type: "checkbox",
                                            checked: target.selected,
                                            disabled: !target.can_toggle,
                                            onchange: move |_| send(Intent::ToggleChatTarget { checkout_id: id.clone() }),
                                        }
                                        span { class: "target-text",
                                            span { class: "target-name",
                                                "{target.label}"
                                                if target.is_primary_checkout {
                                                    span { class: "tag", "Main checkout" }
                                                }
                                            }
                                            span { class: "caption", "{target.detail}" }
                                            if !target.can_toggle && let Some(reason) = &target.disabled_reason {
                                                span { class: "caption warn", "{reason}" }
                                            }
                                        }
                                    }
                                    if target.selected {
                                        match target.position {
                                            Some(1) if several => rsx! { span { class: "pill t-active", "Primary" } },
                                            Some(position) if position > 1 => rsx! {
                                                button {
                                                    class: "link",
                                                    onclick: move |_| send(Intent::SetChatPrimaryTarget { checkout_id: make_primary.clone() }),
                                                    "Make primary"
                                                }
                                            },
                                            _ => rsx! {},
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
