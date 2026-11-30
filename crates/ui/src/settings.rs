//! Settings: connection, search, cache, phone access and paired devices.

use dioxus::prelude::*;
use ot_app_core::SettingsView;

use crate::common::{Field, Pill, date_time};
use crate::pairing::DevicesSection;
use crate::phone::PhoneAccessSection;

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
            if let Some(phone) = view.phone_access.clone() {
                PhoneAccessSection { view: phone }
            }
            DevicesSection { view: view.clone() }
        }
    }
}
