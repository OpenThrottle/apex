//! Search: a query box with its Include archived switch, grouped hits (an archived thread's
//! marked, with Unarchive beside it), the lexical notice.

use dioxus::prelude::*;
use ot_app_core::{Intent, SearchView, Tone};

use crate::common::{Banner, Empty, Switch, send};
use crate::model_download::ModelDownloadNotice;
use crate::open_in_tab::tab_attr;
use crate::shell::ScreenBanner;

#[component]
pub fn SearchScreen(view: SearchView) -> Element {
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "searchbox",
                input {
                    class: "field",
                    r#type: "search",
                    placeholder: "Search plans, tasks, notes, chats and project context",
                    // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                    initial_value: "{view.query}",
                    disabled: !view.can_search && view.offline_reason.is_some(),
                    "data-tip": view.offline_reason.clone().unwrap_or_default(),
                    autofocus: true,
                    oninput: move |e| send(Intent::SetQuery { query: e.value() }),
                    onkeydown: move |e| {
                        if e.key() == Key::Enter {
                            send(Intent::SubmitQuery);
                        }
                    },
                }
                if view.searching {
                    span { class: "spinner", "Searching…" }
                }
                div { class: "switch-row search-archived",
                    Switch {
                        label: "Include archived threads",
                        on: view.include_archived,
                        enabled: true,
                        reason: None,
                        onchange: move |include| send(Intent::SetSearchIncludeArchived { include }),
                    }
                    span { class: "caption", "Include archived" }
                }
            }
            if let Some(reason) = &view.offline_reason {
                div { class: "caption", "{reason}" }
            }
            if let Some(notice) = &view.lexical_notice {
                Banner { text: notice.clone(), tone: Tone::Warning }
            }
            if let Some(model) = &view.model_download {
                ModelDownloadNotice { view: model.clone() }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            }
            for group in view.groups.iter() {
                section { key: "{group.label}",
                    h3 { class: "section", "{group.label}" }
                    ul { class: "card list",
                        for hit in group.hits.iter() {
                            {
                                let plan_id = hit.plan_id.clone();
                                let chat_id = hit.chat_id.clone();
                                let project_id = hit.project_id.clone();
                                let open = hit.can_open;
                                let tab = if let Some(plan_id) = plan_id.clone() {
                                    tab_attr(&Intent::OpenPlan { plan_id })
                                } else if let Some(chat_id) = chat_id.clone() {
                                    tab_attr(&Intent::OpenChat { chat_id: Some(chat_id) })
                                } else if let Some(project_id) = project_id.clone() {
                                    tab_attr(&Intent::OpenProject { project_id })
                                } else {
                                    String::new()
                                };
                                let class = if open { "row" } else { "row static" };
                                let unarchive = hit.chat_id.clone().filter(|_| hit.archived);
                                rsx! {
                                    li { key: "{hit.id}", class: "search-hit",
                                        button {
                                            class: "{class}",
                                            disabled: !open,
                                            "data-tab": "{tab}",
                                            onclick: move |_| {
                                                if let Some(plan_id) = plan_id.clone() {
                                                    send(Intent::OpenPlan { plan_id });
                                                } else if let Some(chat_id) = chat_id.clone() {
                                                    send(Intent::OpenChat { chat_id: Some(chat_id) });
                                                } else if let Some(project_id) = project_id.clone() {
                                                    send(Intent::OpenProject { project_id });
                                                }
                                            },
                                            div { class: "row-main",
                                                div { class: "row-title",
                                                    "{hit.title}"
                                                    span { class: "tag", "{hit.source_label}" }
                                                    if hit.archived {
                                                        span { class: "tag", "Archived" }
                                                    }
                                                }
                                                div { class: "row-sub clamp", "{hit.snippet}" }
                                            }
                                            if open {
                                                div { class: "row-trailing", "›" }
                                            }
                                        }
                                        if let Some(chat_id) = unarchive {
                                            button {
                                                class: "btn search-unarchive",
                                                "data-slot": "button",
                                                onclick: move |_| send(Intent::UnarchiveChat { chat_id: chat_id.clone() }),
                                                "Unarchive"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
