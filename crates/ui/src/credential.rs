//! The one field for a credential `otd` stores (plan 01a2c5bb): a masked box for a value, which
//! becomes a plain one with a Check button as soon as a 1Password reference is in it. What it says
//! and whether it can be saved is app-core's (`ot_app_core::secrets_settings`).

use dioxus::prelude::*;
use ot_app_core::secrets_settings::{
    CredentialCheckView, CredentialFieldView, SecretsInput, credential_field,
};
use ot_app_core::{Intent, Tone};

use crate::broadcast_mode::use_hiding;
use crate::common::{send, tone};

/// How the references typed so far were checked, for the fields under the page.
#[derive(Clone, Copy)]
struct Checks(Signal<Vec<CredentialCheckView>>);

/// Share the checks with the credential fields under this one.
pub(crate) fn use_credential_checks(checks: Vec<CredentialCheckView>) {
    let shared = use_context_provider(|| Checks(Signal::new(Vec::new())));
    let mut signal = shared.0;
    use_effect(use_reactive!(|checks| signal.set(checks)));
}

/// How a credential field looks with `text` in it, for the button that saves it.
pub(crate) fn field_state(text: &str) -> CredentialFieldView {
    match try_consume_context::<Checks>() {
        Some(shared) => credential_field(text, &shared.0.read()),
        None => credential_field(text, &[]),
    }
}

/// Empty `draft` once the reference in it is what is saved (`hint`). A value is emptied when it is
/// sent; a reference stays until then, as it may have to be mended or saved unchecked.
pub(crate) fn use_cleared_when_saved(mut draft: Signal<String>, hint: Option<String>) {
    use_effect(use_reactive!(|hint| {
        let saved = hint.is_some_and(|hint| hint == draft.peek().trim());
        if saved {
            draft.set(String::new());
        }
    }));
}

/// Tells when the page is hidden, while `__ID__` is in it: the screen was locked, the app went to the
/// background or its window was covered.
const TELL_HIDDEN: &str = "const told = () => {
       if (!document.getElementById('__ID__')) document.removeEventListener('visibilitychange', told);
       else if (document.hidden) dioxus.send(true);
     };
     document.addEventListener('visibilitychange', told);
     await new Promise(() => {});";

/// What a form says once [`clear_when_hidden`] emptied its field.
pub(crate) const CLEARED_NOTE: &str = "What you typed was cleared while this window was hidden.";

/// Empty `draft`, and say so in `cleared`, when the page is hidden while the element `id` is in it.
/// A reference stays: it is no secret, and is often typed with 1Password in front.
pub(crate) fn clear_when_hidden(id: &str, mut draft: Signal<String>, mut cleared: Signal<bool>) {
    let mut hidden = document::eval(&TELL_HIDDEN.replace("__ID__", id));
    spawn(async move {
        while hidden.recv::<bool>().await.is_ok() {
            let typed = draft.peek().clone();
            if !typed.is_empty() && !field_state(&typed).reference {
                draft.set(String::new());
                cleared.set(true);
            }
        }
    });
}

/// The message under a field or a saved reference.
#[component]
fn CheckMessage(field: CredentialFieldView) -> Element {
    let Some(message) = &field.message else {
        return rsx! {};
    };
    let alert = field.tone == Tone::Danger;
    rsx! {
        div {
            class: "credential-message {tone(field.tone)}",
            role: if alert { "alert" } else { "status" },
            "{message}"
        }
    }
}

/// The Check button of a reference.
#[component]
fn CheckButton(reference: String, field: CredentialFieldView, disabled: bool) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "btn credential-check",
            "data-slot": "button",
            disabled: disabled || !field.can_check,
            onclick: move |_| send(Intent::Secrets {
                input: SecretsInput::Check { reference: reference.clone() },
            }),
            "{field.check_label}"
        }
    }
}

/// A saved reference with its Check button and how that went.
#[component]
pub(crate) fn SavedReference(
    reference: String,
    field: CredentialFieldView,
    disabled: bool,
) -> Element {
    rsx! {
        div { class: "credential", "data-reference": "{reference}",
            div { class: "credential-line",
                span { class: "mono credential-saved", "{reference}" }
                CheckButton { reference: reference.clone(), field: field.clone(), disabled }
            }
            CheckMessage { field: field.clone() }
        }
    }
}

/// A box for a value or a reference. `id` names it in the page. With `revealable` a button beside it
/// shows what is typed, except in broadcast mode; without `checkable` a reference gets no Check button.
#[component]
pub(crate) fn CredentialField(
    id: String,
    value: String,
    label: String,
    placeholder: String,
    #[props(default)] disabled: bool,
    #[props(default)] revealable: bool,
    #[props(default = true)] checkable: bool,
    oninput: EventHandler<String>,
    /// Return was pressed in it while it can be saved.
    #[props(default)]
    onsubmit: Option<EventHandler<()>>,
) -> Element {
    let field = field_state(&value);
    let reference = field.reference;
    let blocked = field.blocks_save;
    let hiding = use_hiding();
    let mut revealed = use_signal(|| false);
    let shown = reference || (revealable && revealed() && !hiding());
    rsx! {
        div { class: if reference { "credential reference" } else { "credential" }, "data-credential": "{id}",
            div { class: "credential-line",
                input {
                    r#type: if shown { "text" } else { "password" },
                    class: "field ws-input",
                    id: "{id}",
                    value: "{value}",
                    title: if reference { value.clone() } else { String::new() },
                    placeholder: "{placeholder} or op://…",
                    aria_label: "{label}",
                    aria_invalid: field.tone == Tone::Danger,
                    spellcheck: false,
                    autocomplete: "off",
                    autocapitalize: "off",
                    disabled: disabled || field.checking,
                    oninput: move |event| oninput.call(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && !blocked && let Some(submit) = onsubmit {
                            submit.call(());
                        }
                    },
                }
                if revealable && !reference {
                    button {
                        r#type: "button",
                        class: "btn credential-reveal",
                        "data-slot": "button",
                        disabled: disabled || hiding(),
                        aria_pressed: "{shown}",
                        aria_label: "Show {label}",
                        "data-tip": if hiding() { "Hidden while broadcast mode is on" } else { "" },
                        onclick: move |_| revealed.toggle(),
                        if shown { "Hide" } else { "Show" }
                    }
                }
                if reference && checkable {
                    CheckButton { reference: value.clone(), field: field.clone(), disabled }
                }
            }
            CheckMessage { field: field.clone() }
        }
    }
}
