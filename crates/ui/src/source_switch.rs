//! Settings › Paired devices › "Which computer": switch an installed desktop app to another computer's
//! otd and back, without a reinstall or an environment variable (plan 01a2a1cb, R15).
//!
//! The launcher registers a [`SourceHost`]; this view pairs with the other computer (the pairing
//! screen, in an overlay), asks whether to stop this Mac's own otd when the app leaves it, and
//! hands the result to the host, which writes the choice beside the credentials and restarts the
//! app. Without a host (a phone, a browser build) the section is not drawn.

use std::sync::OnceLock;

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::pairing::Credentials;

use crate::PairingScreen;
use crate::common::Banner;
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

/// What the launcher offers the section.
#[derive(Clone, Copy, Debug)]
pub struct SourceHost {
    /// The app shows another computer's data now.
    pub remote: bool,
    /// The binary has a daemon of its own to go back to (a remote-built one has not).
    pub can_use_this_mac: bool,
    /// `OT_SOURCE` is set in the environment, so it wins over any choice made here.
    pub pinned_by_environment: bool,
    /// What this device is called on the other computer.
    pub device_name: fn() -> String,
    /// Save `credentials` and choose the remote source, stopping this Mac's otd when asked, then
    /// restart the app. Returns only with the reason it could not.
    pub use_other: fn(&Credentials, bool) -> Result<(), String>,
    /// Choose this Mac's own otd again, then restart the app.
    pub use_this_mac: fn() -> Result<(), String>,
}

static HOST: OnceLock<SourceHost> = OnceLock::new();

/// Register the launcher's [`SourceHost`]; the first call wins.
pub fn set_source_host(host: SourceHost) {
    let _ = HOST.set(host);
}

fn finish_switch(
    host: SourceHost,
    credentials: &Credentials,
    stop_local: bool,
    mut busy: Signal<bool>,
    mut error: Signal<Option<String>>,
    mut pairing: Signal<Option<Option<Credentials>>>,
) {
    busy.set(true);
    let result = (host.use_other)(credentials, stop_local);
    busy.set(false);
    if let Err(message) = result {
        error.set(Some(message));
        pairing.set(None);
    }
}

/// The Devices page's "Which computer" section.
#[component]
pub fn SourceSwitchSection() -> Element {
    let Some(host) = HOST.get().copied() else {
        return rsx! {};
    };
    // `Some(None)`: pairing; `Some(Some(_))`: paired, asking about this Mac's otd.
    let mut pairing = use_signal(|| None::<Option<Credentials>>);
    let mut error = use_signal(|| None::<String>);
    let busy = use_signal(|| false);

    let finish = move |credentials: Credentials, stop_local: bool| {
        finish_switch(host, &credentials, stop_local, busy, error, pairing);
    };

    let description = if host.remote {
        "This app shows another computer's threads. Pair with a different one, or go back to this Mac."
    } else {
        "This app shows this Mac's threads. Pair with another computer to use its threads here instead; you can come back."
    };
    rsx! {
        SettingsSection { title: "Which computer".to_owned(),
            PlainRow {
                id: "devices-source",
                label: if host.remote { "Using another computer".to_owned() } else { "Using this Mac".to_owned() },
                description: description.to_owned(),
                RowButton {
                    label: "Use another computer".to_owned(),
                    kind: RowButtonKind::Primary,
                    enabled: !host.pinned_by_environment,
                    reason: Some("OT_SOURCE is set, so it decides.".to_owned()),
                    onclick: move |()| {
                        error.set(None);
                        pairing.set(Some(None));
                    },
                }
                if host.remote && host.can_use_this_mac {
                    RowButton {
                        label: "Use this Mac".to_owned(),
                        enabled: !host.pinned_by_environment && !busy(),
                        reason: Some("OT_SOURCE is set, so it decides.".to_owned()),
                        onclick: move |()| {
                            if let Err(message) = (host.use_this_mac)() {
                                error.set(Some(message));
                            }
                        },
                    }
                }
            }
            if let Some(message) = error() {
                Banner { text: message, tone: Tone::Danger }
            }
        }
        if let Some(stage) = pairing() {
            div { class: "source-overlay", "data-testid": "source-switch",
                match stage {
                    None => rsx! {
                        PairingScreen {
                            device_name: (host.device_name)(),
                            on_paired: move |credentials: Credentials| {
                                if host.remote || !host.can_use_this_mac {
                                    finish(credentials, false);
                                } else {
                                    pairing.set(Some(Some(credentials)));
                                }
                            },
                        }
                        div { class: "source-overlay-bar",
                            RowButton { label: "Cancel".to_owned(), onclick: move |()| pairing.set(None) }
                        }
                    },
                    Some(credentials) => rsx! {
                        div { class: "pair-screen",
                            div { class: "pair-page",
                                h1 { class: "pair-title", {crate::os_words::words("Stop this Mac's OpenThrottle?")} }
                                p { class: "pair-sub",
                                    {crate::os_words::words("The app will restart on the other computer. This Mac's own service keeps running in the background unless you stop it now.")}
                                }
                                div { class: "source-overlay-bar",
                                    RowButton {
                                        label: "Stop it".to_owned(),
                                        kind: RowButtonKind::Primary,
                                        enabled: !busy(),
                                        onclick: {
                                            let credentials = credentials.clone();
                                            move |()| finish(credentials.clone(), true)
                                        },
                                    }
                                    RowButton {
                                        label: "Leave it running".to_owned(),
                                        enabled: !busy(),
                                        onclick: {
                                            let credentials = credentials.clone();
                                            move |()| finish(credentials.clone(), false)
                                        },
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}
