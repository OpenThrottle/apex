//! A plan run's status button in the title bar and the details behind it: a popover under the
//! button, or a bottom sheet on a phone. app-core decides the words, the tone, the facts and how a
//! branch is cut; this only draws them and keeps what is open.
//!
//! The header holds the state ([`RunDetails`]) because the sheet is drawn after the header and not in
//! it: a container such as the header can hold a fixed child to its own box.

use std::rc::Rc;
use std::time::Duration;

use dioxus::prelude::*;
use ot_app_core::{CopyFactView, FactView, Intent, ToolbarStatusDetailsView, ToolbarStatusView};

use crate::common::{Dot, ICON_CHEVRON_DOWN, Icon, send, tone};

const ICON_COPY: &str = "M9 9h11v11H9zM5 15H4V4h11v1";
const ICON_COPIED: &str = "M5 13l4 4L19 7";
const ICON_OUT: &str = "M7 17L17 7M8 7h9v9";

/// How long a copied branch shows its check.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Tells Rust whether this is a phone: a window as narrow as the header's own phone layout, or a
/// phone on its side (`app.css`'s query for one).
const PHONE_LISTENER: &str = r"
const query = window.matchMedia('(max-width: 560px), (max-height: 500px) and (max-width: 1023px) and (pointer: coarse)');
dioxus.send(query.matches);
query.addEventListener('change', (event) => dioxus.send(event.matches));
await new Promise(() => {});
";

/// What the header keeps of the status details between its button and the sheet.
#[derive(Clone, Copy)]
pub(crate) struct RunDetails {
    open: Signal<bool>,
    phone: Signal<bool>,
    button: Signal<Option<Rc<MountedData>>>,
}

impl RunDetails {
    /// Close, with the focus back on the button.
    fn close(mut self) {
        self.open.set(false);
        if let Some(button) = self.button.peek().clone() {
            spawn(async move {
                let _ = button.set_focus(true).await;
            });
        }
    }
}

/// The header's state for the details; call it once in the header.
pub(crate) fn use_run_details() -> RunDetails {
    let open = use_signal(|| false);
    let phone = use_signal(|| false);
    let button = use_signal(|| None);
    use_context_provider(|| RunDetails {
        open,
        phone,
        button,
    })
}

/// The button after the breadcrumb, its popover, and the open pull request's link beside it.
#[component]
pub(crate) fn StatusButton(
    status: ToolbarStatusView,
    details: ToolbarStatusDetailsView,
) -> Element {
    let state: RunDetails = use_context();
    let RunDetails {
        mut open,
        mut phone,
        mut button,
    } = state;
    use_future(move || async move {
        let mut listener = document::eval(PHONE_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            phone.set(now);
        }
    });
    // Another screen's header is the same component: nothing stays open behind it.
    use_drop(move || {
        if let Ok(mut open) = open.try_write() {
            *open = false;
        }
    });
    rsx! {
        div { class: "status-group",
            div {
                class: "status-anchor",
                onkeydown: move |event| {
                    if *open.peek() && event.key() == Key::Escape {
                        event.prevent_default();
                        event.stop_propagation();
                        state.close();
                    }
                },
                button {
                    r#type: "button",
                    class: "status-btn {tone(status.tone)}",
                    "data-slot": "button",
                    aria_haspopup: "dialog",
                    aria_expanded: "{open()}",
                    "data-tip": "{details.title}",
                    onmounted: move |event| button.set(Some(event.data())),
                    onclick: move |_| {
                        if open() {
                            state.close();
                        } else {
                            open.set(true);
                        }
                    },
                    Dot { tone: status.tone, active: false }
                    span { class: "status-btn-label", "{status.label}" }
                    Icon { d: ICON_CHEVRON_DOWN, class: "status-btn-chevron" }
                }
                if open() && !phone() {
                    div { class: "menu-backdrop", onclick: move |_| state.close() }
                    div {
                        class: "popover run-details",
                        "data-place": "anchor",
                        "data-prefer": "bottom",
                        role: "dialog",
                        aria_modal: "true",
                        aria_label: "{details.title}",
                        tabindex: "-1",
                        onmounted: move |event| async move {
                            crate::popover_place::place_anchored();
                            let _ = event.set_focus(true).await;
                            document::eval(&crate::list_toolbar::sheet_keys(".popover.run-details", None));
                        },
                        Facts { facts: details.facts.clone() }
                    }
                }
            }
            if let Some(link) = details.link.clone() {
                button {
                    r#type: "button",
                    class: "link out-link status-link",
                    aria_label: "{link.name}",
                    "data-tip": "{link.name}",
                    onclick: move |_| send(Intent::OpenUrl { url: link.url.clone() }),
                    "{link.label}"
                    Icon { d: ICON_OUT }
                }
            }
        }
    }
}

/// The same details as a bottom sheet, on a phone; the header draws it after itself. It closes on a
/// tap outside, Escape and a swipe down.
#[component]
pub(crate) fn StatusSheet(details: ToolbarStatusDetailsView) -> Element {
    let state: RunDetails = use_context();
    if !(state.open)() || !(state.phone)() {
        return rsx! {};
    }
    rsx! {
        div { class: "view-backdrop", onclick: move |_| state.close() }
        div {
            class: "view-sheet run-details",
            role: "dialog",
            aria_modal: "true",
            aria_label: "{details.title}",
            tabindex: "-1",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    state.close();
                }
            },
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
                document::eval(&crate::list_toolbar::sheet_keys(".view-sheet", Some(".view-backdrop")));
            },
            div { class: "more-grip", aria_hidden: "true" }
            Facts { facts: details.facts.clone() }
        }
    }
}

#[component]
fn Facts(facts: Vec<FactView>) -> Element {
    rsx! {
        dl { class: "run-facts",
            for fact in facts.iter() {
                div {
                    key: "{fact.label}",
                    class: if fact.copy.is_some() { "run-fact acts copies" } else if fact.url.is_some() { "run-fact acts" } else { "run-fact" },
                    dt { class: "run-fact-label", "{fact.label}" }
                    dd {
                        class: if fact.tone != ot_app_core::Tone::Neutral { "run-fact-value toned {tone(fact.tone)}" } else if fact.muted { "run-fact-value muted" } else { "run-fact-value" },
                        "data-tip": fact.detail.clone().unwrap_or_default(),
                        if let Some(copy) = fact.copy.clone() {
                            CopyChip { copy, name: fact.value.clone() }
                        } else if let Some(url) = fact.url.clone() {
                            button {
                                r#type: "button",
                                class: "link out-link",
                                onclick: move |_| send(Intent::OpenUrl { url: url.clone() }),
                                "{fact.value}"
                                Icon { d: ICON_OUT }
                            }
                        } else {
                            "{fact.value}"
                        }
                    }
                }
            }
        }
    }
}

/// A value that is copied by a press. A name too long for its place is cut before its tail, and the
/// check takes the copy icon's place, so nothing moves.
#[component]
fn CopyChip(copy: CopyFactView, name: String) -> Element {
    // Counts the presses, so an earlier one's timer does not end a later one's check.
    let mut press = use_signal(|| 0_u32);
    let mut copied = use_signal(|| false);
    rsx! {
        button {
            r#type: "button",
            class: if copied() { "copy-chip copied" } else { "copy-chip" },
            aria_label: "Copy branch name {name}",
            "data-tip": "{name}",
            onclick: move |_| {
                send(copy.intent.clone());
                let mine = *press.peek() + 1;
                press.set(mine);
                copied.set(true);
                spawn(async move {
                    tokio::time::sleep(COPIED_FOR).await;
                    if *press.peek() == mine {
                        copied.set(false);
                    }
                });
            },
            span { class: "copy-chip-head", "{copy.head}" }
            span { class: "copy-chip-tail", "{copy.tail}" }
            Icon { d: if copied() { ICON_COPIED } else { ICON_COPY } }
        }
    }
}
