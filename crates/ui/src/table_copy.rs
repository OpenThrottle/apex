//! A reply table's copy actions: as aligned text (`ot_app_core::markdown::to_aligned_text`), and
//! as a PNG.
//!
//! The PNG is drawn in the page, onto a canvas, from the table's own layout
//! (`assets/table_image.js`), and written to the clipboard by the launcher's native
//! [`ImageClipboard`]. Nothing is fetched or sent.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use ot_app_core::Intent;

use crate::common::copy;
use crate::driver::Controller;

/// The platform's image clipboard: puts a PNG on it, or says why it could not. A table has "Copy
/// as image" only where the launcher gives one.
#[derive(Clone)]
pub struct ImageClipboard(pub Arc<CopyPng>);

/// Writes a PNG to the clipboard, or says why it could not.
pub type CopyPng = dyn Fn(&[u8]) -> Result<(), String> + Send + Sync;

impl PartialEq for ImageClipboard {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ImageClipboard {}

impl std::fmt::Debug for ImageClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ImageClipboard")
    }
}

/// Draws the table whose frame it is told and answers `{ png }` (a data URL) or `{ error }`.
const DRAW: &str = include_str!("../assets/table_image.js");

/// Tells one table's frame from another's on the page.
static NEXT_FRAME: AtomicU64 = AtomicU64::new(0);

/// A table in its horizontal scroller, with the actions that copy it. `text` is the table as
/// aligned text; `children` is the `<table>`.
#[component]
pub(crate) fn TableFrame(text: String, children: Element) -> Element {
    let id = use_hook(|| NEXT_FRAME.fetch_add(1, Ordering::Relaxed));
    let images = try_use_context::<ImageClipboard>().is_some();
    rsx! {
        div { class: "md-table-frame", "data-md-table": "{id}",
            div { class: "md-table-actions", role: "group", aria_label: "Copy table",
                button {
                    class: "md-copy-text",
                    r#type: "button",
                    onclick: move |_| copy(&text, "table as text"),
                    "Copy as text"
                }
                if images {
                    button {
                        class: "md-copy-image",
                        r#type: "button",
                        onclick: move |_| copy_image(id),
                        "Copy as image"
                    }
                }
            }
            div { class: "md-table", {children} }
        }
    }
}

fn copy_image(id: u64) {
    let controller: Controller = consume_context();
    // Spawned on the root: the message may re-render, or go, while the page draws.
    spawn_forever(async move {
        let mut page = document::eval(DRAW);
        let drawn = match page.send(id) {
            Ok(()) => page.recv::<serde_json::Value>().await.ok(),
            Err(_) => None,
        };
        match png(drawn.as_ref()) {
            Ok(png) => controller.intent(Intent::CopyImage { png }),
            Err(reason) => controller.intent(Intent::ImageCopied {
                error: Some(reason),
            }),
        }
    });
}

/// The bytes of the page's answer, or why there are none.
fn png(answer: Option<&serde_json::Value>) -> Result<Vec<u8>, String> {
    let field = |name: &str| answer.and_then(|a| a.get(name)).and_then(|v| v.as_str());
    if let Some(error) = field("error") {
        return Err(error.to_owned());
    }
    field("png")
        .and_then(|url| url.strip_prefix("data:image/png;base64,"))
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .ok_or_else(|| "The table could not be drawn".to_owned())
}

#[cfg(test)]
mod tests {
    use super::png;

    #[test]
    fn a_page_answer_is_a_png_or_a_reason() {
        let answer = serde_json::json!({ "png": "data:image/png;base64,iVBORw==" });
        assert_eq!(png(Some(&answer)), Ok(vec![0x89, b'P', b'N', b'G']));
        let answer = serde_json::json!({ "error": "too large" });
        assert_eq!(png(Some(&answer)), Err("too large".to_owned()));
        assert!(png(Some(&serde_json::json!({ "png": "data:," }))).is_err());
        assert!(png(None).is_err());
    }
}
