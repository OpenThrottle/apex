//! The API keys pasted into the composer (plan 01a2c5bb): a chip each, the details of the one that is
//! picked, and the button that secures them; and the sheet that adds a secret by hand. What they say and do is app-core's
//! (`ot_app_core::PastedKeysView`).

use dioxus::prelude::*;
use ot_app_core::secrets_settings::save_label;
use ot_app_core::{
    Intent, PastedKey, PastedKeyView, PastedKeysInput, PastedKeysView, SecretSheetView, SecretText,
    secret_sheet_fields,
};

use crate::broadcast_mode::use_hiding;
use crate::common::{Icon, Modal, send};
use crate::credential::{
    CLEARED_NOTE, CredentialField, clear_when_hidden, field_state, use_credential_checks,
};

pub(crate) const ICON_KEY: &str =
    "M14 10a4 4 0 1 0-4 4l1-1h2v-2h2zM8.5 8.5h.01M13 11l7 7v3h-3l-5-5";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";

/// A secret card on screen, for a key pasted into the composer: `fill` puts the key in its field and
/// says whether it did, which is only while the field is empty.
#[derive(Clone)]
pub(crate) struct OpenSecretCard {
    pub id: String,
    pub fill: Callback<String, bool>,
}

/// The secret cards on screen, the first one first. They hold no value.
pub(crate) static OPEN_SECRET_CARDS: GlobalSignal<Vec<OpenSecretCard>> = Signal::global(Vec::new);

/// Keys were pasted: a lone one goes in the field of an open secret card when that is empty, and
/// anything else becomes chips.
pub(crate) fn keys_pasted(mut keys: Vec<PastedKey>, alone: bool) {
    if alone && keys.len() == 1 {
        let cards = OPEN_SECRET_CARDS.peek().clone();
        let value = keys[0].value.expose();
        if cards.iter().any(|card| card.fill.call(value.to_owned())) {
            keys.clear();
            return;
        }
    }
    input(PastedKeysInput::Pasted { keys });
}

fn input(input: PastedKeysInput) {
    send(Intent::ComposerKeys { input });
}

/// The chips, and under them why the message waits with the button that secures them.
#[component]
pub(crate) fn PastedKeys(view: PastedKeysView) -> Element {
    let mut picked = use_signal(|| None::<String>);
    if view.keys.is_empty() {
        return rsx! {};
    }
    // One that needs the user opens by itself.
    let open = view
        .keys
        .iter()
        .find(|key| picked().as_deref() == Some(key.id.as_str()))
        .or_else(|| view.keys.iter().find(|key| key.problem.is_some()))
        .cloned();
    let open_id = open.as_ref().map(|key| key.id.clone());
    rsx! {
        div { class: "pasted-keys", role: "group", aria_label: "Secrets for this message",
            div { class: "attachment-chips", role: "list",
                for key in view.keys.clone() {
                    KeyChip {
                        key: "{key.id}",
                        open: open_id.as_deref() == Some(key.id.as_str()),
                        chip: key.clone(),
                        onpick: move |id: String| {
                            let same = picked.peek().as_deref() == Some(id.as_str());
                            picked.set((!same).then_some(id));
                        },
                    }
                }
            }
            if let Some(key) = open {
                KeyDetails { key: "{key.id}", chip: key.clone() }
            }
            div { class: "pasted-keys-foot",
                span { class: "caption", role: "status", "{view.note}" }
                if let Some(label) = &view.secure_label {
                    button {
                        r#type: "button",
                        class: "btn primary pasted-keys-secure",
                        "data-slot": "button",
                        disabled: !view.can_secure,
                        onclick: move |_| input(PastedKeysInput::SecureAll),
                        "{label}"
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
        }
    }
}

#[component]
fn KeyChip(chip: PastedKeyView, open: bool, onpick: EventHandler<String>) -> Element {
    let class = if chip.problem.is_some() {
        "attachment-chip key-chip failed"
    } else {
        "attachment-chip key-chip"
    };
    let (pick, remove) = (chip.id.clone(), chip.id.clone());
    rsx! {
        div { class: "{class}", role: "listitem", "data-secured": "{chip.secured}",
            button {
                r#type: "button",
                class: "attachment-open",
                aria_expanded: "{open}",
                aria_label: "{chip.name}, {chip.label}, {chip.status}",
                "data-tip": "{chip.label}",
                onclick: move |_| onpick.call(pick.clone()),
                span { class: "attachment-thumb page-chip-icon", aria_hidden: "true", Icon { d: ICON_KEY } }
                div { class: "attachment-text",
                    span { class: "attachment-name", "{chip.name}" }
                    span { class: "attachment-status", "{chip.hint} \u{b7} {chip.status}" }
                }
            }
            button {
                r#type: "button",
                class: "attachment-remove",
                aria_label: "Remove {chip.name}",
                "data-tip": "Remove",
                disabled: !chip.can_change,
                onclick: move |_| input(PastedKeysInput::Remove { key_id: remove.clone() }),
                Icon { d: ICON_REMOVE }
            }
        }
    }
}

/// The picked key: its name to change, its value to show, and what else can be done with it.
#[component]
fn KeyDetails(chip: PastedKeyView) -> Element {
    // The field keeps its own text: the view's lags the typing by a round trip.
    let mut name = use_signal(|| chip.name.clone());
    let mut asking = use_signal(|| false);
    let hiding = use_hiding();
    let id = chip.id.clone();
    let shown = chip.shown.clone().filter(|_| !hiding());
    let is_shown = shown.is_some();
    let act = move |make: fn(String) -> PastedKeysInput| {
        let id = id.clone();
        move |_: Event<MouseData>| input(make(id.clone()))
    };
    let (rename_id, reveal_id, paste_id) = (chip.id.clone(), chip.id.clone(), chip.id.clone());
    rsx! {
        div { class: "key-details",
            div { class: "key-line",
                input {
                    r#type: "text",
                    class: "field key-name",
                    aria_label: "Name of the {chip.label}",
                    aria_invalid: chip.problem.is_some(),
                    spellcheck: false,
                    autocomplete: "off",
                    autocapitalize: "off",
                    value: "{name}",
                    disabled: !chip.can_change,
                    oninput: move |event| {
                        name.set(event.value());
                        input(PastedKeysInput::Rename {
                            key_id: rename_id.clone(),
                            name: event.value(),
                        });
                    },
                }
                if !chip.reference {
                    button {
                        r#type: "button",
                        class: "btn key-reveal",
                        "data-slot": "button",
                        disabled: hiding(),
                        aria_pressed: "{is_shown}",
                        "data-tip": if hiding() { "Hidden while broadcast mode is on" } else { "" },
                        onclick: move |_| input(PastedKeysInput::Reveal {
                            key_id: reveal_id.clone(),
                            shown: !is_shown,
                        }),
                        if is_shown { "Hide" } else { "Show" }
                    }
                }
            }
            code { class: "key-value",
                if let Some(value) = &shown { "{value.expose()}" } else { "{chip.hint}" }
            }
            if let Some(problem) = &chip.problem {
                div { class: "composer-error", role: "alert", "{problem}" }
            }
            div { class: "key-line",
                if chip.can_replace {
                    button {
                        r#type: "button",
                        class: "btn key-replace",
                        "data-slot": "button",
                        disabled: !chip.can_change,
                        onclick: act.clone()(|key_id| PastedKeysInput::Replace { key_id }),
                        "Replace existing"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn key-secure",
                    "data-slot": "button",
                    disabled: !chip.can_secure,
                    onclick: act.clone()(|key_id| PastedKeysInput::Secure { key_id }),
                    "Secure key"
                }
                if chip.pasted {
                    button {
                        r#type: "button",
                        class: "btn key-as-is",
                        "data-slot": "button",
                        disabled: !chip.can_change,
                        onclick: move |_| asking.set(true),
                        "Paste as is\u{2026}"
                    }
                }
            }
        }
        if asking() {
            // Escape closes the question and nothing around the composer.
            div { onkeydown: move |event| event.stop_propagation(),
                Modal {
                    title: "Paste {chip.name} as text?",
                    small: true,
                    focus: ".key-keep",
                    onclose: move |()| asking.set(false),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            r#type: "button",
                            class: "btn key-keep",
                            "data-slot": "button",
                            onclick: move |_| asking.set(false),
                            "Keep it out"
                        }
                        button {
                            r#type: "button",
                            class: "btn danger key-as-is-confirm",
                            "data-slot": "button",
                            onclick: move |_| {
                                asking.set(false);
                                input(PastedKeysInput::PasteAsIs { key_id: paste_id.clone() });
                            },
                            "Paste as text"
                        }
                    },
                    p {
                        "The key goes in your message. OpenThrottle saves it with the draft and the chat, and it is sent to the agent's model provider."
                    }
                }
            }
        }
    }
}

/// Puts the keyboard in the sheet's value field.
const FOCUS_VALUE: &str = "document.getElementById('secret-sheet-value')?.focus();";

/// A name and a value for a secret the agent gets as a file. Both stay in this component until Add:
/// the value goes out in one intent, and is gone with the sheet.
#[component]
pub(crate) fn SecretSheet(sheet: SecretSheetView) -> Element {
    use_credential_checks(sheet.checks.clone());
    let mut name = use_signal(|| sheet.name.clone());
    let mut value = use_signal(String::new);
    let mut cleared = use_signal(|| false);
    let fields = secret_sheet_fields(&name.read(), &value.read());
    let field = field_state(&value.read());
    let ready = fields.ready && !field.blocks_save && sheet.problem.is_none();
    let label = if sheet.can_check {
        save_label("Add secret", std::slice::from_ref(&field))
    } else {
        "Add secret".to_owned()
    };
    let close = move || input(PastedKeysInput::CloseSheet);
    let add = move |()| {
        if ready {
            input(PastedKeysInput::Add {
                name: name.peek().clone(),
                value: SecretText::new(value.peek().clone()),
            });
        }
    };
    let focus = if sheet.name.is_empty() {
        "#secret-sheet-name"
    } else {
        "#secret-sheet-value"
    };
    rsx! {
        // Its keys are its own: nothing around the composer hears them.
        div { onkeydown: move |event| event.stop_propagation(),
            Modal {
                title: "Add a secret",
                small: true,
                focus,
                onclose: move |()| close(),
                footer: rsx! {
                    span { class: "spacer" }
                    button {
                        r#type: "button",
                        class: "btn secret-sheet-cancel",
                        "data-slot": "button",
                        onclick: move |_| close(),
                        "Cancel"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary secret-sheet-add",
                        "data-slot": "button",
                        disabled: !ready,
                        onclick: move |_| add(()),
                        "{label}"
                    }
                },
                div {
                    class: "secret-form secret-sheet",
                    id: "secret-sheet",
                    onmounted: move |_| clear_when_hidden("secret-sheet", value, cleared),
                    if let Some(notice) = &sheet.notice {
                        div { class: "composer-warning secret-sheet-notice", role: "status", "{notice}" }
                    }
                    label { class: "caption", r#for: "secret-sheet-name", "Name" }
                    input {
                        r#type: "text",
                        class: "field ws-input key-name",
                        id: "secret-sheet-name",
                        placeholder: "STRIPE_SECRET_KEY",
                        spellcheck: false,
                        autocomplete: "off",
                        autocapitalize: "off",
                        value: "{name}",
                        oninput: move |event| name.set(event.value()),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                event.prevent_default();
                                document::eval(FOCUS_VALUE);
                            }
                        },
                    }
                    if let Some(note) = &fields.name_note {
                        div { class: "caption secret-limit", role: "status", "{note}" }
                    }
                    label { class: "caption", r#for: "secret-sheet-value", "Value or 1Password reference" }
                    CredentialField {
                        id: "secret-sheet-value",
                        value: "{value}",
                        label: "Value or 1Password reference",
                        placeholder: "Value",
                        revealable: true,
                        checkable: sheet.can_check,
                        oninput: move |text| {
                            value.set(text);
                            cleared.set(false);
                        },
                        onsubmit: add,
                    }
                    if let Some(note) = &fields.value_note {
                        div { class: "caption secret-limit", role: "status", "{note}" }
                    }
                    if cleared() {
                        div { class: "caption secret-limit", role: "status", "{CLEARED_NOTE}" }
                    }
                    if let Some(problem) = &sheet.problem {
                        div { class: "composer-error secret-problem", role: "alert", "{problem}" }
                    }
                    div { class: "caption secret-limit", "{sheet.limit}" }
                }
            }
        }
    }
}
