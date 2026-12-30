//! A repository page's Browser sites block (plan 01a2631d): the sites its
//! `.openthrottle/browser.json` names, and Approve / Revoke. Every string and `can_*` flag arrives
//! in the [`RepositoryBrowserView`]; this file only draws and sends [`Intent::RepositoryBrowser`].

use dioxus::prelude::*;
use ot_app_core::{
    Intent, RepositoryBrowserInput, RepositoryBrowserListView, RepositoryBrowserView, Tone,
};

use crate::common::{Banner, Pill, send};

fn browser_input(repository_id: &str, input: RepositoryBrowserInput) {
    send(Intent::RepositoryBrowser {
        repository_id: repository_id.to_owned(),
        input,
    });
}

/// The Browser sites card.
#[component]
pub fn BrowserSitesBlock(view: RepositoryBrowserView) -> Element {
    // Sent here (a refused loop start): bring the card into view, again once it has its content,
    // since the cards above it fill in as they load.
    let (reveal, loaded, anchor) = (view.reveal, view.loading.is_none(), view.anchor.clone());
    use_effect(use_reactive!(|(reveal, loaded, anchor)| {
        if reveal > 0 && loaded {
            let anchor = serde_json::to_string(&anchor).unwrap_or_default();
            document::eval(&format!(
                r"setTimeout(() => document.getElementById({anchor})?.scrollIntoView({{block: 'center'}}), 150);"
            ));
        }
    }));
    rsx! {
        section { id: "{view.anchor}", class: "pg-card", aria_label: "{view.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.title}" }
                if let Some(list) = &view.list {
                    Pill { label: list.status_label.clone(), tone: list.tone }
                }
                span { class: "pg-card-sub", "{view.note}" }
            }
            if let Some(error) = &view.error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            if let Some(loading) = &view.loading {
                div { class: "pg-card-body pg-card-text", "{loading}" }
            }
            if let Some(error) = &view.file_error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            if let Some(empty) = &view.empty {
                div { class: "pg-card-body pg-card-text", "{empty}" }
            }
            if let Some(list) = &view.list {
                SiteList { repository_id: view.repository_id.clone(), list: list.clone() }
            }
        }
    }
}

#[component]
fn SiteList(repository_id: String, list: RepositoryBrowserListView) -> Element {
    let (approve_repo, revoke_repo) = (repository_id.clone(), repository_id);
    let hash = list.hash.clone();
    rsx! {
        div { class: "pg-card-body loop-list",
            for site in list.sites.iter() {
                div { key: "{site.host}",
                    pre { class: "code", "{site.host}" }
                    if let Some(note) = &site.note {
                        div { class: "caption", "{note}" }
                    }
                }
            }
            if let Some(missing) = &list.not_installed {
                Banner { text: missing.clone(), tone: Tone::Warning }
            }
            if let Some(notice) = &list.notice {
                Banner { text: notice.clone(), tone: Tone::Warning }
            }
            div { class: "pg-card-row",
                if list.approved {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: !list.can_revoke,
                        aria_label: "Revoke approval of the browser sites",
                        onclick: move |_| browser_input(&revoke_repo, RepositoryBrowserInput::Revoke),
                        "{list.revoke_label}"
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !list.can_approve,
                        aria_label: "Approve the browser sites",
                        onclick: move |_| browser_input(&approve_repo, RepositoryBrowserInput::Approve { hash: hash.clone() }),
                        "{list.approve_label}"
                    }
                }
            }
            if let Some(reason) = &list.disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
