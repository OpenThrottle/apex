//! The plans list.

use dioxus::prelude::*;
use ot_app_core::{Intent, PlanRowView, PlansView};

use crate::badge::{Badge, BadgeSize};
use crate::common::{Dot, Empty, Progress, send};

#[component]
pub fn PlansScreen(view: PlansView) -> Element {
    let selected_project = view
        .project_filter
        .as_ref()
        .map(|project| project.id.clone())
        .unwrap_or_default();
    rsx! {
        div { class: "screen",
            if view.loading && !view.rows.is_empty() {
                // A refresh over rows already on screen: a quiet line, not a banner.
                div { class: "updating", role: "status", span { class: "spinner", "Updating…" } }
            }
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
            if !view.projects.is_empty() || view.project_filter.is_some() {
                div { class: "filter-row",
                    if let Some(project) = &view.project_filter {
                        Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                    }
                    select {
                        class: "field picker",
                        aria_label: "Filter by project",
                        value: "{selected_project}",
                        onchange: move |e| {
                            let value = e.value();
                            send(Intent::SetPlanProjectFilter {
                                project_id: if value.is_empty() { None } else { Some(value) },
                            });
                        },
                        option { value: "", selected: selected_project.is_empty(), "All projects" }
                        for project in view.projects.iter() {
                            option {
                                key: "{project.id}",
                                value: "{project.id}",
                                selected: project.id == selected_project,
                                "{project.name}"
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
                        li { key: "{row.id}", PlanRow { row: row.clone() } }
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

/// One plan's row, in the plans list and a project's detail.
#[component]
pub fn PlanRow(row: PlanRowView) -> Element {
    let id = row.id.clone();
    rsx! {
        button { class: "row", onclick: move |_| send(Intent::OpenPlan { plan_id: id.clone() }),
            Dot { tone: row.tone, active: row.is_active }
            div { class: "row-main",
                div { class: "row-title", "{row.title}" }
                div { class: "row-sub", "{row.status_label} · {row.category}" }
                Progress { value: row.progress, tone: row.tone }
            }
            if let Some(project) = &row.project {
                span { title: "{project.name}",
                    Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                }
            }
            div { class: "row-trailing", "{row.progress_label}" }
        }
    }
}
