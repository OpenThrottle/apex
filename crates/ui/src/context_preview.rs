//! What a context item shows under its title (plan 01a27cfe): a kept visual in the same sandboxed
//! frame and design tokens a `show_visual` has in the chat, or a design's image. app-core decides
//! what there is ([`ContextPreviewView`]); this draws it.

use dioxus::prelude::*;
use ot_app_core::context_media::ContextPreviewView;

use crate::attachment::image_url;
use crate::sandbox::SandboxFrame;

/// A visual in its frame, titled with the frame's label and sized to its content; an image as
/// the image; a note while either loads or when it could not.
#[component]
pub(crate) fn ContextPreview(preview: ContextPreviewView) -> Element {
    match preview {
        ContextPreviewView::Loading => rsx! {
            div { class: "ctx-preview row-sub", role: "status", "Loading…" }
        },
        ContextPreviewView::Failed { message } => rsx! {
            div { class: "ctx-preview row-sub error", role: "note", "{message}" }
        },
        ContextPreviewView::Visual { label, html } => rsx! {
            div { class: "ctx-preview app-surface app-bordered", role: "group", aria_label: "{label}",
                div { class: "surface-bar",
                    span { class: "surface-title", "{label}" }
                }
                SandboxFrame { content: html, label: label.clone() }
            }
        },
        ContextPreviewView::Image { label, image_key } => match image_url(&image_key) {
            Some(src) => rsx! {
                div { class: "ctx-preview ctx-preview-image",
                    img { class: "ctx-preview-img", src: "{src}", alt: "{label}" }
                }
            },
            None => rsx! {
                div { class: "ctx-preview row-sub", role: "status", "Loading…" }
            },
        },
    }
}
