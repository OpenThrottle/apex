//! Pairing this phone with a Mac's daemon (ADR-10): the first screen on iOS, before there is a
//! daemon to talk to. The user scans or pastes the code `ot pair` (or the Mac's Settings ›
//! Devices) shows, checks where it points, names the phone and pairs.
//!
//! The screen is app-core's [`PairScreen`]: this view keeps it in a signal, draws its `PairView`,
//! forwards edits as events and runs its one effect (the exchange, on the app runtime). It decides
//! nothing itself. On a phone with a camera the shell also hands it a [`QrScanner`], and the screen
//! offers to scan the QR code instead of pasting.

use std::sync::Arc;

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::pairing::{self, Credentials, Effect, PairScreen};

use crate::PanelFuture;
use crate::common::{ActionButton, Banner};

/// The platform's QR code scanner (the camera, on iOS): it resolves to the text of the first code
/// it reads, or `None` when the user cancels. Shaped like [`crate::FolderPanel`].
#[derive(Clone)]
pub struct QrScanner(pub Arc<dyn Fn() -> PanelFuture + Send + Sync>);

impl PartialEq for QrScanner {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for QrScanner {}

impl std::fmt::Debug for QrScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QrScanner")
    }
}

/// The pairing screen. `device_name` is what the phone is called unless the user renames it;
/// `on_paired` gets the credentials once, when the daemon has issued them. Storing them (Keychain,
/// `source::save_credentials`) and connecting is the caller's job. `scanner`, when the platform has
/// one, adds a Scan QR code button whose result fills in the pairing code.
#[component]
pub fn PairingScreen(
    device_name: String,
    on_paired: EventHandler<Credentials>,
    #[props(default)] scanner: Option<QrScanner>,
) -> Element {
    let mut screen = use_signal(|| PairScreen::new(device_name));
    let view = screen.read().view();

    // Feed an event to the model and run what it asks for.
    let mut dispatch = move |event: pairing::Event| {
        let effects = screen.with_mut(|screen| screen.update(event));
        for effect in effects {
            run(screen, effect, on_paired);
        }
    };

    // Open the scanner and put what it read into the code field, as if pasted.
    let scan = move |scanner: QrScanner| {
        spawn(async move {
            let Some(code) = (scanner.0)().await else {
                return;
            };
            let effects =
                screen.with_mut(|screen| screen.update(pairing::Event::PayloadChanged(code)));
            for effect in effects {
                run(screen, effect, on_paired);
            }
        });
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
                        code { "ot pair" }
                        ", or open OpenThrottle's Settings › Paired devices and choose Pair a phone. Phone access must be on."
                        if scanner.is_some() {
                            " Then scan the QR code it shows, or paste the code."
                        }
                    }
                }
                if let Some(waiting) = view.waiting.clone() {
                    div { class: "card pair-card", "data-testid": "pair-waiting",
                        div { class: "field-label", "Waiting for approval" }
                        div { class: "pair-wait-code", role: "status", "{waiting.code}" }
                        p { class: "pair-sub",
                            "On your Mac, or on a device that is already paired, open Settings › Paired devices and approve this code. "
                            "Its certificate starts {waiting.fingerprint}: the approval card shows the same."
                        }
                        div { class: "actions",
                            button {
                                class: "btn",
                                "data-slot": "button",
                                r#type: "button",
                                onclick: move |_| dispatch(pairing::Event::StartOver),
                                "Cancel"
                            }
                        }
                    }
                } else {
                div { class: "card pair-card",
                    div { class: "pair-modes", role: "tablist", aria_label: "How to pair",
                        button {
                            class: if view.request_mode { "btn" } else { "btn primary" },
                            "data-slot": "button",
                            r#type: "button",
                            role: "tab",
                            disabled: view.busy,
                            onclick: move |_| dispatch(pairing::Event::RequestModeChanged(false)),
                            "Pairing code"
                        }
                        button {
                            class: if view.request_mode { "btn primary" } else { "btn" },
                            "data-slot": "button",
                            r#type: "button",
                            role: "tab",
                            disabled: view.busy,
                            onclick: move |_| dispatch(pairing::Event::RequestModeChanged(true)),
                            "Request access"
                        }
                    }
                    if view.request_mode {
                        label { class: "pair-field",
                            div { class: "field-label", "Your Mac's address" }
                            input {
                                class: "field code",
                                placeholder: "192.168.1.5:7420",
                                autocomplete: "off",
                                autocapitalize: "off",
                                spellcheck: "false",
                                disabled: view.busy,
                                value: "{view.address_text}",
                                oninput: move |event| dispatch(pairing::Event::AddressChanged(event.value())),
                            }
                            div { class: "caption",
                                "Shows an 8-character code that you approve on the Mac or on a paired device. No QR code needed."
                            }
                        }
                    }
                    if let Some(scanner) = scanner.clone() {
                        if !view.request_mode {
                        div { class: "pair-scan",
                            button {
                                class: "btn",
                                "data-slot": "button",
                                r#type: "button",
                                disabled: view.busy,
                                onclick: move |_| scan(scanner.clone()),
                                "Scan QR code"
                            }
                        }
                        }
                    }
                    if !view.request_mode {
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
                            label: if view.busy {
                                "Pairing…".to_owned()
                            } else if view.request_mode {
                                "Request access".to_owned()
                            } else {
                                "Pair".to_owned()
                            },
                            enabled: view.can_submit,
                            reason: view.submit_disabled_reason.clone(),
                            primary: true,
                            onclick: move |()| dispatch(pairing::Event::Submit),
                        }
                    }
                }
                }
                if let Some(error) = &view.error {
                    div { class: "pair-failure",
                        Banner { text: error.clone(), tone: Tone::Danger }
                        div { class: "actions",
                            button {
                                class: "btn",
                                "data-slot": "button",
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

    #[test]
    fn the_screen_builds_with_a_scanner() {
        fn page() -> Element {
            let scanner = QrScanner(Arc::new(|| Box::pin(async { None })));
            rsx! {
                PairingScreen {
                    device_name: "iPhone".to_owned(),
                    on_paired: |_| {},
                    scanner: Some(scanner),
                }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
