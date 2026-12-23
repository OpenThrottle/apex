//! Property rows: a titled list of label / value pairs for an inspector, drawn from app-core's
//! generic [`PropertyRowView`]s. A value can be toned, muted, a time, a link, or just a key cap
//! (a shortcut hint). The task screen uses it; so can any other detail screen.

use dioxus::prelude::*;
use ot_app_core::{Intent, PropertyRowView};

use crate::common::{date_time, send, tone};

/// `rows` under a small `title`.
#[component]
pub fn Properties(title: String, rows: Vec<PropertyRowView>) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "props", aria_label: "{title}",
            h2 { class: "props-title", "{title}" }
            for (at , row) in rows.iter().enumerate() {
                PropertyRow { key: "{at}", row: row.clone() }
            }
        }
    }
}

/// `rows` with no title, for a section that draws its own header.
#[component]
pub fn PropertyRows(label: String, rows: Vec<PropertyRowView>) -> Element {
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "props", role: "group", aria_label: "{label}",
            for (at , row) in rows.iter().enumerate() {
                PropertyRow { key: "{at}", row: row.clone() }
            }
        }
    }
}

#[component]
fn PropertyRow(row: PropertyRowView) -> Element {
    let value = match row.at_ms {
        Some(ms) => date_time(ms),
        None => row.value.clone(),
    };
    let class = if row.muted {
        "props-value muted".to_owned()
    } else if row.tone == ot_app_core::Tone::Neutral {
        "props-value".to_owned()
    } else {
        format!("props-value toned {}", tone(row.tone))
    };
    // A row that opens a picker is one button: the label, the value and the key cap.
    if let Some(picker) = row.picker.clone() {
        let intent = picker.intent.clone();
        return rsx! {
            button {
                class: "props-row props-pick",
                r#type: "button",
                aria_haspopup: "dialog",
                disabled: !picker.can_open,
                "data-tip": picker.disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| send(intent.clone()),
                span { class: "props-label", "{row.label}" }
                span { class: "{class}", "{value}" }
                if let Some(key) = &row.key {
                    kbd { class: "keycap", "{key}" }
                }
            }
        };
    }
    rsx! {
        div { class: "props-row",
            span { class: "props-label", "{row.label}" }
            if let Some(intent) = row.link.clone() {
                button {
                    class: "link props-link",
                    onclick: move |_| send(Intent::clone(&intent)),
                    "{value}"
                }
            } else if !value.is_empty() {
                span { class: "{class}", "{value}" }
            }
            if let Some(unlink) = row.unlink.clone() {
                button {
                    class: "link props-link",
                    r#type: "button",
                    "data-tip": "Unlink this pull request from the thread",
                    onclick: move |_| send(Intent::clone(&unlink)),
                    "Unlink"
                }
            }
            if let Some(key) = &row.key {
                kbd { class: "keycap", "{key}" }
            }
        }
    }
}
