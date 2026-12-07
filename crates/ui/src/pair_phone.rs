//! Pairing this phone with a Mac's daemon (ADR-10): the first screen on iOS, before there is a
//! daemon to talk to. The user pastes the code `ot pair --payload-only` (or the Mac's Settings ›
//! Devices) shows, checks where it points, names the phone and pairs.
//!
//! The screen is app-core's [`PairScreen`]: this view keeps it in a signal, draws its `PairView`,
//! forwards edits as events and runs its one effect (the exchange, on the app runtime). It decides
//! nothing itself. The QR scanner comes later.

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::pairing::{self, Credentials, Effect, PairScreen};

use crate::common::{ActionButton, Banner};

/// The pairing screen. `device_name` is what the phone is called unless the user renames it;
/// `on_paired` gets the credentials once, when the daemon has issued them. Storing them (Keychain,
/// `source::save_credentials`) and connecting is the caller's job.
#[component]
pub fn PairingScreen(device_name: String, on_paired: EventHandler<Credentials>) -> Element {
    let mut screen = use_signal(|| PairScreen::new(device_name));
    let view = screen.read().view();

    // Feed an event to the model and run what it asks for.
    let mut dispatch = move |event: pairing::Event| {
        let effects = screen.with_mut(|screen| screen.update(event));
        for effect in effects {
            run(screen, effect, on_paired);
        }
    };

    rsx! {
        crate::Stylesheets {}
        document::Title { "Pair with your Mac" }
        div { class: "pair-screen",
            div { class: "pair-page",
                div { class: "pair-head",
                    h1 { class: "pair-title", "Pair with your Mac" }
                    p { class: "pair-sub",
                        "On your Mac, run "
                        code { "ot pair --payload-only" }
                        ", or open OpenThrottle's Settings › Devices and choose Pair a phone. Phone access must be on."
                    }
                }
                div { class: "card pair-card",
                    label { class: "pair-field",
                        div { class: "field-label", "Pairing code" }
                        textarea {
                            class: "field code pair-code",
                            rows: "4",
                            placeholder: "ot-pair://…",
                            autocomplete: "off",
                            autocapitalize: "off",
                            spellcheck: "false",
                            "autocorrect": "off",
                            disabled: view.busy,
                            value: "{view.payload_text}",
                            oninput: move |event| dispatch(pairing::Event::PayloadChanged(event.value())),
                        }
                        if let Some(problem) = &view.payload_error {
                            div { class: "caption danger", "{problem}" }
                        }
                        if let Some(summary) = &view.daemon_summary {
                            div { class: "caption pair-summary", "Connects to {summary}" }
                        }
                    }
                    label { class: "pair-field",
                        div { class: "field-label", "This phone's name" }
                        input {
                            class: "field",
                            autocomplete: "off",
                            disabled: view.busy,
                            value: "{view.device_name}",
                            oninput: move |event| dispatch(pairing::Event::NameChanged(event.value())),
                        }
                    }
                    div { class: "pair-submit",
                        ActionButton {
                            label: if view.busy { "Pairing…".to_owned() } else { "Pair".to_owned() },
                            enabled: view.can_submit,
                            reason: view.submit_disabled_reason.clone(),
                            primary: true,
                            onclick: move |()| dispatch(pairing::Event::Submit),
                        }
                    }
                }
                if let Some(error) = &view.error {
                    div { class: "pair-failure",
                        Banner { text: error.clone(), tone: Tone::Danger }
                        div { class: "actions",
                            button {
                                class: "btn",
                                r#type: "button",
                                onclick: move |_| dispatch(pairing::Event::StartOver),
                                "Try again"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Run the exchange on the app runtime (it needs tokio), feed its result back, and hand the
/// credentials over once the model says it has paired.
fn run(mut screen: Signal<PairScreen>, effect: Effect, on_paired: EventHandler<Credentials>) {
    spawn(async move {
        let event = match crate::runtime().spawn(pairing::complete(effect)).await {
            Ok(event) => event,
            // Only a panic in the exchange gets here; say so rather than spin forever.
            Err(err) => pairing::Event::Failed(format!("Pairing stopped unexpectedly ({err}).")),
        };
        screen.with_mut(|screen| screen.update(event));
        let credentials = screen.peek().credentials().cloned();
        if let Some(credentials) = credentials {
            on_paired.call(credentials);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_builds() {
        fn page() -> Element {
            rsx! { PairingScreen { device_name: "iPhone".to_owned(), on_paired: |_| {} } }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
