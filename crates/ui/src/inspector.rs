//! The inspector: the plan or task's fields in a column beside it, kept out of the way of the
//! description. It is the chat drawer's family (`drawer.rs`): a right column on a wide window, a
//! sheet with a title and a close button on a narrow one. `Intent::ToggleInspector` shows and hides
//! it; the toolbar button is in the shell's header.

use dioxus::prelude::*;
use ot_app_core::Intent;

use crate::common::{Icon, Wide, send};

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

/// A detail screen with its inspector: `children` scroll in the main column, `inspector` is the
/// column (wide) or sheet (narrow) while `open`. The `dock` (the plan chat, an issue's message
/// box) sits under the main column, beside the inspector. `onclose` hides the narrow sheet; with
/// none it sends `SetInspectorOpen`, the plan and task screens' own state.
#[component]
pub fn DetailLayout(
    open: bool,
    dock: Element,
    inspector: Element,
    onclose: Option<EventHandler<()>>,
    /// A column before the main one (the task rail); the layout only places it.
    rail: Option<Element>,
    children: Element,
) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    let close = move |()| match onclose {
        Some(handler) => handler.call(()),
        None => send(Intent::SetInspectorOpen { open: false }),
    };
    rsx! {
        div { class: if wide { "detail-layout wide" } else { "detail-layout" },
            if let Some(rail) = rail {
                {rail}
            }
            div { class: "detail-column",
                div { class: "detail-main", "data-pan": "", {children} }
                {dock}
            }
            if open {
                if wide {
                    aside { class: "drawer inspector", aria_label: "Details",
                        div { class: "drawer-body inspector-body", {inspector} }
                    }
                } else {
                    div {
                        class: "drawer-backdrop",
                        onclick: move |_| close(()),
                    }
                    aside { class: "drawer inspector sheet", role: "dialog", aria_label: "Details",
                        div { class: "drawer-body inspector-body",
                            div { class: "drawer-head",
                                h2 { class: "h2", "Details" }
                                button {
                                    class: "icon-btn",
                                    aria_label: "Hide details",
                                    title: "Hide details",
                                    onclick: move |_| close(()),
                                    Icon { d: ICON_CLOSE }
                                }
                            }
                            {inspector}
                        }
                    }
                }
            }
        }
    }
}
