//! The embedding model's download, drawn from a [`ModelDownloadView`]: a Settings row, and the
//! compact form under the keyword-only notices of the ⌘K palette and the Search screen. Every
//! label, flag and number comes from `ot_app_core::model_fetch`.

use dioxus::prelude::*;
use ot_app_core::{Intent, ModelDownloadState, ModelDownloadView};

use crate::common::{ActionButton, Pill, Progress, send};

/// The Download, Cancel or Retry button the view allows, if any.
#[component]
fn ModelButtons(view: ModelDownloadView, primary: bool) -> Element {
    rsx! {
        if view.can_cancel {
            ActionButton {
                label: "Cancel".to_owned(),
                enabled: true,
                reason: None,
                onclick: move |()| send(Intent::CancelModelDownload),
            }
        }
        if matches!(view.state, ModelDownloadState::Missing | ModelDownloadState::Failed) {
            ActionButton {
                label: view.download_label.clone(),
                enabled: view.can_download,
                reason: view.download_disabled_reason.clone(),
                primary,
                onclick: move |()| send(Intent::DownloadModel),
            }
        }
    }
}

/// Settings › General › Search: the model's status, its detail or error, progress, and buttons.
#[component]
pub fn ModelDownloadRow(view: ModelDownloadView) -> Element {
    let failed = view.state == ModelDownloadState::Failed;
    rsx! {
        div { class: "ws-row",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{view.title}" }
                if let Some(detail) = &view.detail {
                    if failed {
                        div { class: "ws-error", role: "alert", "{detail}" }
                    } else {
                        div { class: "ws-row-desc", "{detail}" }
                    }
                }
                if view.state == ModelDownloadState::Downloading && let Some(percent) = view.percent {
                    Progress { value: f32::from(percent) / 100.0, tone: None }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                Pill { label: view.status_label.clone(), tone: view.status_tone }
                ModelButtons { view: view.clone(), primary: true }
            }
        }
    }
}

/// Under a keyword-only notice: the download button, or its progress, or why it failed.
#[component]
pub fn ModelDownloadNotice(view: ModelDownloadView) -> Element {
    let failed = view.state == ModelDownloadState::Failed;
    let busy = view.state == ModelDownloadState::Downloading;
    rsx! {
        div { class: "model-notice",
            if busy || failed {
                div { class: if failed { "model-notice-line ws-error" } else { "model-notice-line" },
                    span { "{view.status_label}" }
                    if let Some(detail) = &view.detail {
                        span { class: "muted", "{detail}" }
                    }
                }
            }
            if busy && let Some(percent) = view.percent {
                Progress { value: f32::from(percent) / 100.0, tone: None }
            }
            div { class: "model-notice-line",
                ModelButtons { view: view.clone(), primary: false }
            }
        }
    }
}
