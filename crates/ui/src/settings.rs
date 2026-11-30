//! Settings: connection, search, cache and paired devices.

use dioxus::prelude::*;
use ot_app_core::SettingsView;

use crate::common::{Empty, Field, Pill, date_time};

#[component]
pub fn SettingsScreen(view: SettingsView) -> Element {
    rsx! {
        div { class: "screen",
            h3 { class: "section", "Connection" }
            section { class: "card pad",
                div { class: "title-row",
                    Pill { label: view.connection_label.clone(), tone: view.connection_tone }
                    if let Some(ms) = view.latency_ms {
                        span { class: "muted", "{ms} ms" }
                    }
                }
                if let Some(detail) = &view.connection_detail {
                    div { class: "subtitle", "{detail}" }
                }
                div { class: "fields",
                    Field { label: "Daemon", value: view.socket_path.clone() }
                }
            }
            h3 { class: "section", "Search" }
            section { class: "card pad",
                div { class: "fields",
                    Field { label: "Mode", value: view.search_mode.clone().unwrap_or_else(|| "Unknown".to_owned()) }
                }
                if let Some(note) = &view.search_note {
                    div { class: "subtitle", "{note}" }
                }
            }
            h3 { class: "section", "Offline cache" }
            section { class: "card pad",
                div { class: "fields",
                    Field { label: "Location", value: view.cache_path.clone().unwrap_or_else(|| "Not cached".to_owned()) }
                    if let Some(ms) = view.cache_saved_at_ms {
                        Field { label: "Saved", value: date_time(ms) }
                    }
                }
            }
            h3 { class: "section", "Paired devices" }
            if view.devices.is_empty() {
                Empty { text: view.devices_empty_message.clone() }
            } else {
                ul { class: "card list",
                    for device in view.devices.iter() {
                        li { key: "{device.id}", class: "row static",
                            div { class: "row-main",
                                div { class: "row-title", "{device.name}" }
                                if let Some(ms) = device.last_seen_ms {
                                    div { class: "row-sub", "Last seen {date_time(ms)}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
