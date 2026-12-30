//! What `otd` publishes, on the Appearance page: whose theme a card shows, and the CSS that waits for
//! the user ([`ot_app_core::published_themes`]). Allow always takes the text that was on screen, so
//! one that changed under the pointer is not allowed unseen.

use dioxus::prelude::*;
use ot_app_core::published_themes::MachineCardView;

use crate::common::Modal;

/// Under a published theme's previews: its machine, and its CSS while it waits.
#[component]
pub(crate) fn MachineLine(
    card: MachineCardView,
    onview: EventHandler<String>,
    onallow: EventHandler<String>,
) -> Element {
    let id = card.id.clone();
    rsx! {
        div { class: "theme-machine", "From {card.machine}" }
        if let Some(css) = card.held_css {
            div { class: "theme-held",
                span { "Has its own CSS. It is not applied until you allow it." }
                div { class: "theme-held-actions",
                    button {
                        r#type: "button",
                        class: "btn theme-held-view",
                        "data-slot": "button",
                        "data-theme-id": "{card.id}",
                        aria_label: "View CSS of {card.label}",
                        onclick: move |_| onview.call(id.clone()),
                        "View CSS"
                    }
                    button {
                        r#type: "button",
                        class: "btn theme-held-allow",
                        "data-slot": "button",
                        "data-theme-id": "{card.id}",
                        aria_label: "Allow CSS of {card.label}",
                        onclick: move |_| onallow.call(css.clone()),
                        "Allow"
                    }
                }
            }
        }
    }
}

/// A published theme's CSS, to read before it is allowed.
#[component]
pub(crate) fn HeldCss(
    card: MachineCardView,
    onallow: EventHandler<String>,
    onclose: EventHandler<()>,
) -> Element {
    let css = card.held_css.clone();
    rsx! {
        Modal {
            title: "CSS of {card.label}",
            focus: ".theme-css-close".to_owned(),
            onclose,
            footer: rsx! {
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn theme-css-close",
                    "data-slot": "button",
                    onclick: move |_| onclose.call(()),
                    "Close"
                }
                if let Some(css) = css {
                    button {
                        r#type: "button",
                        class: "btn primary theme-css-allow",
                        "data-slot": "button",
                        onclick: move |_| {
                            onallow.call(css.clone());
                            onclose.call(());
                        },
                        "Allow"
                    }
                }
            },
            div { class: "theme-import-step",
                if let Some(css) = &card.held_css {
                    p { "{card.machine} publishes this theme, and an agent may have written it. CSS can hide or change any part of the app, permission requests too. If it changes, you are asked again." }
                    pre { class: "theme-css-shown", tabindex: "0", aria_label: "CSS", "{css}" }
                } else {
                    p { "There is no CSS waiting." }
                }
            }
        }
    }
}
