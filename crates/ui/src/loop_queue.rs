//! The Loop queue panel beside the Plans list: the plans queued to run one after another, as a
//! stack of branches from the default branch. Everything it shows and decides comes from
//! `LoopQueuePanelView`; the only state kept here is transient: what is being dragged.
//!
//! Every drag has a pointer-free path. A plan row's menu has "Add to loop queue"; a focused card
//! moves with Alt+Up and Alt+Down (and the arrow buttons) and goes with Delete (and the remove
//! button); Start, Pause after this plan and Stop loop are buttons. A drop sends the same
//! `Intent::LoopQueue` the keys and buttons do.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, LoopActionView, LoopCardState, LoopCardView, LoopPhase, LoopQueueInput,
    LoopQueuePanelView, LoopSegmentView, LoopSettingsView,
};

use crate::common::{Checkbox, Icon, Modal, Pill, open_url, send, tone};
use crate::composer::Picker;

const ICON_CHEVRON: &str = "M9 5l7 7-7 7";
const ICON_UP: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_DOWN: &str = "M12 5v14M5 12l7 7 7-7";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_CHECK: &str = "M5 12l5 5 9-10";
const ICON_DROP: &str = "M12 5v14M5 12h14";

/// What is being dragged, while a drag is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Drag {
    /// A plan row from the list.
    Plan(String),
    /// A queued card.
    Card(String),
}

/// The drag in progress, shared by the plan rows and the panel.
#[derive(Clone, Copy)]
pub(crate) struct DragState(pub Signal<Option<Drag>>);

fn lq(input: LoopQueueInput) {
    send(Intent::LoopQueue { input });
}

/// The panel: a column on a wide window (collapsible from its header), the body of a sheet on a
/// narrow one.
#[component]
pub(crate) fn LoopQueuePanel(
    panel: LoopQueuePanelView,
    /// Narrow window: the panel is the body of a sheet and carries a close button.
    sheet: bool,
    onhide: EventHandler<()>,
) -> Element {
    let mut drag = use_context::<DragState>().0;
    let status = panel.status_label.clone();
    let working = matches!(panel.phase, LoopPhase::Running | LoopPhase::Pausing);
    let can_add = panel.can_add;
    rsx! {
        div { class: "lq", aria_label: "Loop queue",
            div { class: "lq-head",
                h2 { class: "h2", "Loop queue" }
                if let Some(label) = status {
                    Pill { label, tone: panel.tone }
                }
                button {
                    class: "icon-btn lq-hide",
                    aria_label: if sheet { "Close the loop queue" } else { "Hide the loop queue" },
                    title: if sheet { "Close" } else { "Hide the loop queue" },
                    onclick: move |_| onhide.call(()),
                    if sheet {
                        Icon { d: ICON_CLOSE }
                    } else {
                        Icon { d: ICON_CHEVRON }
                    }
                }
            }
            div { class: "lq-body",
                if panel.plan_count > 0 {
                    div { class: "lq-summary",
                        span { class: "lq-summary-text", "{panel.summary}" }
                    }
                    Segments { segments: panel.segments.clone() }
                }
                div { class: "lq-stack", role: "list", aria_label: "Plans in the loop queue",
                    div { class: "lq-base",
                        span { class: "lq-base-dot", aria_hidden: "true" }
                        span { "{panel.base_label}" }
                    }
                    for card in panel.cards.iter() {
                        Card { key: "{card.plan_id}", card: card.clone() }
                    }
                    div { class: "lq-item",
                        div { class: "lq-rail-gap" }
                    div {
                        class: if drag().is_some() { "lq-drop active" } else { "lq-drop" },
                        ondragover: move |event| {
                            if can_add || matches!(drag(), Some(Drag::Card(_))) {
                                event.prevent_default();
                            }
                        },
                        ondrop: move |event| {
                            event.prevent_default();
                            match drag() {
                                Some(Drag::Plan(plan_id)) if can_add => {
                                    lq(LoopQueueInput::Add { plan_id });
                                }
                                Some(Drag::Card(plan_id)) => {
                                    lq(LoopQueueInput::Move { plan_id, before: None });
                                }
                                _ => {}
                            }
                            drag.set(None);
                        },
                        Icon { d: ICON_DROP, class: "lq-drop-icon" }
                        span { class: "lq-drop-label", "{panel.drop_label}" }
                        if let Some(hint) = &panel.empty_hint {
                            span { class: "lq-drop-hint", "{hint}" }
                        }
                    }
                    }
                }
                if panel.can_clear_finished {
                    button {
                        class: "btn lq-clear",
                        onclick: move |_| lq(LoopQueueInput::ClearFinished),
                        "Clear finished"
                    }
                }
                Settings { settings: panel.settings.clone() }
                div { class: "lq-actions",
                    if working {
                        if panel.phase == LoopPhase::Pausing {
                            Action { action: panel.start.clone(), primary: false, danger: false, onpress: move |()| lq(LoopQueueInput::Start) }
                        } else {
                            Action { action: panel.pause.clone(), primary: false, danger: false, onpress: move |()| lq(LoopQueueInput::Pause) }
                        }
                        Action { action: panel.stop.clone(), primary: false, danger: true, onpress: move |()| lq(LoopQueueInput::RequestStop) }
                    } else if panel.phase == LoopPhase::Paused {
                        Action { action: panel.start.clone(), primary: true, danger: false, onpress: move |()| lq(LoopQueueInput::Start) }
                        Action { action: panel.stop.clone(), primary: false, danger: true, onpress: move |()| lq(LoopQueueInput::RequestStop) }
                    } else {
                        Action { action: panel.start.clone(), primary: true, danger: false, onpress: move |()| lq(LoopQueueInput::Start) }
                    }
                }
            }
            if let Some(confirm) = &panel.confirm_stop {
                Modal {
                    title: confirm.heading.clone(),
                    small: true,
                    onclose: move |()| lq(LoopQueueInput::CancelStop),
                    footer: rsx! {
                        button { class: "btn", onclick: move |_| lq(LoopQueueInput::CancelStop), "{confirm.cancel_label}" }
                        button {
                            class: "btn danger",
                            onclick: move |_| lq(LoopQueueInput::ConfirmStop),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

#[component]
fn Action(
    action: LoopActionView,
    primary: bool,
    danger: bool,
    onpress: EventHandler<()>,
) -> Element {
    let class = if primary {
        "btn primary"
    } else if danger {
        "btn danger"
    } else {
        "btn"
    };
    rsx! {
        button {
            class,
            disabled: !action.enabled,
            title: action.reason.clone().unwrap_or_default(),
            onclick: move |_| onpress.call(()),
            "{action.label}"
        }
    }
}

/// One segment per plan, as wide as its tasks.
#[component]
fn Segments(segments: Vec<LoopSegmentView>) -> Element {
    let label = segments
        .iter()
        .map(|s| s.label.clone())
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        div { class: "lq-segments", role: "img", aria_label: "{label}",
            for segment in segments.iter() {
                span {
                    key: "{segment.plan_id}",
                    class: "lq-segment {segment_class(segment.state)}",
                    style: "flex: {segment.weight} 1 0;",
                    span {
                        class: "lq-segment-fill",
                        style: "width: {segment.progress * 100.0}%;",
                    }
                }
            }
        }
    }
}

const fn segment_class(state: LoopCardState) -> &'static str {
    match state {
        LoopCardState::Done => "done",
        LoopCardState::Running => "running",
        LoopCardState::Failed => "failed",
        LoopCardState::Skipped => "skipped",
        LoopCardState::Queued => "queued",
    }
}

/// One plan in the stack: its number on the rail, then the card. A queued card drags, and moves
/// and goes from the keyboard.
#[component]
fn Card(card: LoopCardView) -> Element {
    let mut drag = use_context::<DragState>().0;
    let id = card.plan_id.clone();
    let class = format!("lq-card {}", segment_class(card.state));
    let tone_class = tone(card.tone);
    let node_class = format!("lq-node {}", segment_class(card.state));
    rsx! {
        div { class: "lq-item", role: "listitem",
            div { class: "lq-rail",
                span { class: "{node_class}",
                    if card.state == LoopCardState::Done {
                        Icon { d: ICON_CHECK }
                    } else {
                        "{card.number}"
                    }
                }
            }
            div {
                class,
                tabindex: if card.reorderable { "0" } else { "-1" },
                draggable: card.reorderable,
                aria_label: "{card.number}. {card.title}, {card.status}, {card.stack_note}",
                ondragstart: {
                    let id = id.clone();
                    move |event: DragEvent| {
                        let _ = event.data_transfer().set_data("text/plain", &id);
                        event.data_transfer().set_effect_allowed("move");
                        drag.set(Some(Drag::Card(id.clone())));
                    }
                },
                ondragend: move |_| drag.set(None),
                ondragover: {
                    let reorderable = card.reorderable;
                    move |event: DragEvent| {
                        // A card or a plan can land before a queued card.
                        if reorderable && drag().is_some() {
                            event.prevent_default();
                        }
                    }
                },
                ondrop: {
                    let id = id.clone();
                    let reorderable = card.reorderable;
                    move |event: DragEvent| {
                        event.prevent_default();
                        event.stop_propagation();
                        match (reorderable, drag()) {
                            (true, Some(Drag::Card(plan_id))) => {
                                lq(LoopQueueInput::Move { plan_id, before: Some(id.clone()) });
                            }
                            (true, Some(Drag::Plan(plan_id))) => {
                                lq(LoopQueueInput::AddBefore { plan_id, before: id.clone() });
                            }
                            _ => {}
                        }
                        drag.set(None);
                    }
                },
                onkeydown: {
                    let id = id.clone();
                    let (up, down, remove) = (card.can_move_up, card.can_move_down, card.can_remove);
                    move |event: KeyboardEvent| {
                        let alt = event.modifiers().alt();
                        match event.key() {
                            Key::ArrowUp if alt && up => {
                                event.prevent_default();
                                lq(LoopQueueInput::MoveUp { plan_id: id.clone() });
                            }
                            Key::ArrowDown if alt && down => {
                                event.prevent_default();
                                lq(LoopQueueInput::MoveDown { plan_id: id.clone() });
                            }
                            Key::Delete | Key::Backspace if remove => {
                                event.prevent_default();
                                lq(LoopQueueInput::Remove { plan_id: id.clone() });
                            }
                            _ => {}
                        }
                    }
                },
                div { class: "lq-card-main",
                    span { class: "lq-card-title", "{card.title}" }
                    span { class: "lq-card-status",
                        span { class: "lq-card-state {tone_class}", "{card.status}" }
                        if let Some(label) = card.pr_label.clone() {
                            if let Some(url) = card.pr_url.clone() {
                                button { class: "link", onclick: move |_| open_url(&url), "{label}" }
                            } else {
                                span { class: "lq-card-pr", "{label}" }
                            }
                        }
                        if card.state == LoopCardState::Running && card.run_id.is_some() {
                            button {
                                class: "link",
                                onclick: {
                                    let (plan_id, run_id) = (card.plan_id.clone(), card.run_id.clone());
                                    move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: run_id.clone() })
                                },
                                "View run"
                            }
                        }
                    }
                    if let Some(progress) = card.progress {
                        div { class: "progress",
                            div { class: "progress-fill t-active", width: "{progress * 100.0}%" }
                        }
                    }
                    if let Some(reason) = &card.failure {
                        span { class: "lq-card-note t-danger", "{reason}" }
                    }
                    span { class: "lq-card-stack", "{card.stack_note}" }
                }
                if card.reorderable {
                    div { class: "lq-card-actions",
                        button {
                            class: "icon-btn",
                            aria_label: "Move {card.title} up",
                            title: "Move up (Alt+Up)",
                            disabled: !card.can_move_up,
                            onclick: {
                                let id = id.clone();
                                move |_| lq(LoopQueueInput::MoveUp { plan_id: id.clone() })
                            },
                            Icon { d: ICON_UP }
                        }
                        button {
                            class: "icon-btn",
                            aria_label: "Move {card.title} down",
                            title: "Move down (Alt+Down)",
                            disabled: !card.can_move_down,
                            onclick: {
                                let id = id.clone();
                                move |_| lq(LoopQueueInput::MoveDown { plan_id: id.clone() })
                            },
                            Icon { d: ICON_DOWN }
                        }
                        button {
                            class: "icon-btn",
                            aria_label: "Remove {card.title} from the queue",
                            title: "Remove (Delete)",
                            onclick: {
                                let id = id.clone();
                                move |_| lq(LoopQueueInput::Remove { plan_id: id.clone() })
                            },
                            Icon { d: ICON_CLOSE }
                        }
                    }
                } else if card.can_retry {
                    div { class: "lq-card-actions",
                        button {
                            class: "btn toolbar-btn",
                            aria_label: "Queue {card.title} again",
                            onclick: {
                                let id = id.clone();
                                move |_| lq(LoopQueueInput::Retry { plan_id: id.clone() })
                            },
                            "Retry"
                        }
                    }
                }
            }
        }
    }
}

/// The settings: switches and pickers before the loop runs, a read-only summary while it does.
#[component]
fn Settings(settings: LoopSettingsView) -> Element {
    // While the loop works the settings are a read-only summary, with the keep-awake line.
    let read_only = settings.keep_awake.is_some();
    rsx! {
        div { class: "lq-settings",
            if read_only {
                div { class: "lq-summary-lines",
                    for line in settings.summary.iter() {
                        span { key: "{line}", "{line}" }
                    }
                    if let Some(line) = &settings.keep_awake {
                        span { "{line}" }
                    }
                }
            } else {
                label { class: "lq-setting",
                    span { class: "field-label", "On failure" }
                    select {
                        class: "select",
                        aria_label: "On failure",
                        disabled: !settings.editable,
                        onchange: move |event| {
                            lq(LoopQueueInput::SetSkipOnFailure { skip: event.value() == "skip" });
                        },
                        option { value: "stop", selected: !settings.skip_on_failure, "Stop the loop" }
                        option { value: "skip", selected: settings.skip_on_failure, "Skip the plan and go on" }
                    }
                }
                label { class: "lq-setting",
                    span { class: "field-label", "Run with" }
                    select {
                        class: "select",
                        aria_label: "Agent",
                        disabled: !settings.editable,
                        onchange: move |event| lq(LoopQueueInput::SetDriver { driver: event.value() }),
                        for driver in settings.drivers.iter() {
                            option {
                                key: "{driver.id}",
                                value: "{driver.id}",
                                selected: driver.selected,
                                disabled: !driver.can_select,
                                title: driver.disabled_reason.clone().unwrap_or_default(),
                                if let Some(reason) = &driver.disabled_reason {
                                    "{reason}"
                                } else {
                                    "{driver.name}"
                                }
                            }
                        }
                    }
                }
                div { class: "lq-setting",
                    span { class: "field-label", "Model" }
                    Picker {
                        title: "Model",
                        choices: settings.models.clone(),
                        disabled: !settings.editable,
                        onselect: move |model: String| {
                            lq(LoopQueueInput::SetModel { model: (!model.is_empty()).then_some(model) });
                        },
                    }
                }
                div { class: "lq-setting",
                    span { class: "field-label", "Effort" }
                    Picker {
                        title: "Effort",
                        choices: settings.efforts.clone(),
                        disabled: !settings.editable,
                        onselect: move |effort: String| {
                            lq(LoopQueueInput::SetEffort { effort: (!effort.is_empty()).then_some(effort) });
                        },
                    }
                }
                Checkbox {
                    label: "Stack each plan on the one before",
                    checked: settings.stack,
                    enabled: settings.editable,
                    reason: settings.disabled_reason.clone(),
                    onchange: move |stack| lq(LoopQueueInput::SetStack { stack }),
                }
                if let Some(reason) = &settings.disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
        }
    }
}
