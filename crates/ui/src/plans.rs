//! The plans list.

use dioxus::prelude::*;
use ot_app_core::{Intent, PlansView};

use crate::common::{Dot, Empty, Progress, send};
use crate::shell::ScreenBanner;

#[component]
pub fn PlansScreen(view: PlansView) -> Element {
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "chips",
                for chip in view.filters.iter() {
                    {
                        let filter = chip.filter;
                        let class = if chip.selected { "chip selected" } else { "chip" };
                        rsx! {
                            button {
                                key: "{chip.label}",
                                class: "{class}",
                                onclick: move |_| send(Intent::SetPlanFilter { filter }),
                                "{chip.label}"
                                span { class: "chip-count", "{chip.count}" }
                            }
                        }
                    }
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else {
                ul { class: "card list",
                    for row in view.rows.iter() {
                        {
                            let id = row.id.clone();
                            rsx! {
                                li { key: "{row.id}",
                                    button { class: "row", onclick: move |_| send(Intent::OpenPlan { plan_id: id.clone() }),
                                        Dot { tone: row.tone, active: row.is_active }
                                        div { class: "row-main",
                                            div { class: "row-title", "{row.title}" }
                                            div { class: "row-sub", "{row.status_label} · {row.category}" }
                                            Progress { value: row.progress, tone: row.tone }
                                        }
                                        div { class: "row-trailing", "{row.progress_label}" }
                                    }
                                }
                            }
                        }
                    }
                }
                if view.loading_more {
                    div { class: "list-footer",
                        span { class: "spinner", "Loading more plans…" }
                    }
                } else if view.can_load_more {
                    div { class: "list-footer",
                        button { class: "btn", onclick: move |_| send(Intent::LoadMorePlans),
                            "Load more"
                        }
                    }
                }
            }
        }
    }
}
