//! The Loops screens (OT plans 01a25266 and 01a25910). The list is laid out as the other list
//! routes are: one row per stack grouped by what the user must do (Needs you, Running, Not started,
//! and Recent folded), beside a sidebar with New stack, the stats and the filters, and the key
//! strip. A row
//! opens its stack's detail route: the tree in the main column, and the stack's actions and
//! settings in the sidebar. Everything they show and decide comes from `LoopsView`; the only state
//! kept here is transient: what is being dragged and the open plan picker.
//!
//! The detail draws the stack's tree hanging off `main` (plan 01a25910): one card per plan,
//! delegated plans dashed beneath their delegator, the add slot "+" opens in place, and the slot
//! off `main` always at the bottom.
//!
//! Every drag has a pointer-free path. J and K move along the rows and Enter opens one; on the
//! detail J and K show the next and previous stack and Esc goes back. A focused queued card stacks
//! on the plan above with Alt+Right, moves up a level with Alt+Left and goes with Delete (and the
//! remove button); "+" (the key or the button) and the slot off `main` pick plans without a drag;
//! Start, Pause and Stop are buttons. A drop sends the same `Intent::Loops` the keys do.

use dioxus::prelude::*;
use ot_app_core::{
    ChainInput, ChainSettingsView, ChoiceView, CopyActionView, Intent, LoopActionView,
    LoopPlanChoiceView, LoopRowView, LoopStateView, LoopsInput, LoopsView, ProjectKeyHintView,
    SettingsPage, StackAction, StackActionView, StackAddSlotView, StackGroup, StackGroupView,
    StackNodeKind, StackNodeState, StackNodeView, StackPanelView, StackRowView, StackTreeItemView,
    StackTreeRowView, Tab, Tone,
};

use crate::common::{
    Checkbox, Disclosure, Dot, Icon, KeyHints, Modal, Pill, Progress, copy, open_url, send, tone,
};
use crate::composer::Picker;
use crate::issues::FilterBox;
use crate::open_in_tab::tab_attr;
use crate::page::{ICON_CHEVRON, ListKeys, PageKey, PageKeys};
use crate::settings_rows::Chevron;

const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";
const ICON_LOOPS: &str =
    "M20 12a8 8 0 0 1-13.7 5.7M4 12a8 8 0 0 1 13.7-5.7M18 2.5v4h-4M6 21.5v-4h4";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_PLUS: &str = "M12 5v14M5 12h14";

/// What is being dragged, while a drag is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Drag {
    /// A queued card.
    Card(String),
}

/// The drag in progress, shared by a chain's cards.
#[derive(Clone, Copy)]
pub(crate) struct DragState(pub Signal<Option<Drag>>);

fn loops(input: LoopsInput) {
    send(Intent::Loops { input });
}

/// Send `input` to the chain `chain` names.
fn lq(chain: Memo<String>, input: ChainInput) {
    loops(LoopsInput::Chain {
        chain_id: chain(),
        input,
    });
}

/// What the plan picker is for, while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PickPlans {
    /// One plan, a child of this loop.
    DelegatePlan { parent: String, title: String },
    /// A chain of plans, a child of this loop.
    DelegateChain { parent: String, title: String },
    /// A chain of plans, on its own.
    NewChain,
}

impl PickPlans {
    const fn many(&self) -> bool {
        !matches!(self, Self::DelegatePlan { .. })
    }

    const fn named(&self) -> bool {
        matches!(self, Self::DelegateChain { .. } | Self::NewChain)
    }

    fn heading(&self) -> String {
        match self {
            Self::DelegatePlan { .. } => "Delegate a plan".to_owned(),
            Self::DelegateChain { .. } => "Delegate a chain".to_owned(),
            Self::NewChain => "New stack".to_owned(),
        }
    }

    fn lead(&self) -> Option<String> {
        match self {
            Self::DelegatePlan { title, .. } => Some(format!(
                "Start a loop as a child of {title}. It takes that loop's agent, model and effort."
            )),
            Self::DelegateChain { title, .. } => Some(format!(
                "Run these plans one after another as a child of {title}. The chain counts as one child."
            )),
            Self::NewChain => Some(
                "Pick plans for the stack, in the order they run. Add more beneath any plan once it is made."
                    .to_owned(),
            ),
        }
    }

    const fn confirm(&self) -> &'static str {
        match self {
            Self::DelegatePlan { .. } => "Delegate loop",
            Self::DelegateChain { .. } => "Delegate chain",
            Self::NewChain => "Create stack",
        }
    }

    /// The write the picked plans make.
    fn input(&self, name: &str, plan_ids: Vec<String>) -> Option<LoopsInput> {
        let first = plan_ids.first().cloned()?;
        Some(match self {
            Self::DelegatePlan { parent, .. } => LoopsInput::DelegatePlan {
                parent_loop_id: parent.clone(),
                plan_id: first,
            },
            Self::DelegateChain { parent, .. } => LoopsInput::DelegateChain {
                parent_loop_id: parent.clone(),
                name: name.trim().to_owned(),
                plan_ids,
            },
            Self::NewChain => LoopsInput::CreateChain {
                name: name.trim().to_owned(),
                plan_ids,
            },
        })
    }
}

/// The open plan picker, shared by the rows and chains that open it.
#[derive(Clone, Copy)]
pub(crate) struct PickState(pub Signal<Option<PickPlans>>);

/// The Loops screen (plan 01a25910): one row per stack grouped by what the user must do (Recent
/// folded), the sidebar with the stats, New stack and the filters, and the key strip with the
/// keep-awake note. J and K move along the rows, Enter opens one, N starts a new stack, / filters.
#[component]
pub(crate) fn LoopsScreen(view: LoopsView) -> Element {
    let mut pick = use_signal(|| None::<PickPlans>);
    use_context_provider(|| PickState(pick));
    let can_create = view.can_create;
    let filtering = view.filters.active;
    let hints = hint_pairs(&view.key_hints);
    rsx! {
        div {
            class: "pg-page loops-list",
            "data-text-menu": "true",
            aria_label: "Loops",
            "data-list-keys": "",
            ListKeys {
                onnew: move |()| {
                    if can_create {
                        pick.set(Some(PickPlans::NewChain));
                    }
                },
            }
            div { class: "pg-body",
                div { class: "loops-main",
                    if !view.loaded {
                        div { class: "empty", span { class: "spinner", "Loading loops…" } }
                    } else if let Some(no_match) = &view.filters.no_match {
                        div { class: "empty", "{no_match}" }
                    } else if view.groups.is_empty() {
                        LoopsEmpty {
                            hint: view.stacks_empty_hint.clone().unwrap_or_default(),
                            can_create,
                            onnew: move |()| pick.set(Some(PickPlans::NewChain)),
                        }
                    } else {
                        for group in view.groups.iter() {
                            StackGroupSection { key: "{group.label}", group: group.clone(), filtering }
                        }
                    }
                }
                LoopsSidebar {
                    view: view.clone(),
                    onnew: move |()| pick.set(Some(PickPlans::NewChain)),
                }
            }
            KeyHints { hints, end: view.keep_awake.clone() }
            StopConfirm { view: view.clone() }
            if let Some(what) = pick() {
                PlanPicker {
                    what,
                    choices: view.plan_choices.clone(),
                    onclose: move |()| pick.set(None),
                }
            }
        }
    }
}

/// The list's sidebar: New stack, the slots in use, how many stacks are in each state (pressing
/// one shows only those), and the project and text filters.
#[component]
fn LoopsSidebar(view: LoopsView, onnew: EventHandler<()>) -> Element {
    let filters = view.filters.clone();
    rsx! {
        aside { class: "pg-rail loops-rail", aria_label: "Stats and filters",
            section { class: "pg-rail-sec", aria_label: "Actions",
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn loops-new",
                    "data-slot": "button",
                    aria_keyshortcuts: "N",
                    disabled: !view.can_create,
                    onclick: move |_| onnew.call(()),
                    "New stack"
                    kbd { class: "issues-kbd", aria_hidden: "true", "N" }
                }
            }
            if view.loaded {
                section { class: "pg-rail-sec", aria_label: "Slots",
                    div { class: "pg-rail-head", h2 { "Slots" } }
                    SlotsMeter { view: view.clone() }
                }
                section { class: "pg-rail-sec", aria_label: "Stacks by state",
                    div { class: "pg-rail-head", h2 { "Stacks" } }
                    div { class: "loops-stats",
                        for stat in filters.stats.iter() {
                            button {
                                key: "{stat.label}",
                                r#type: "button",
                                class: if stat.selected { "loops-stat selected" } else { "loops-stat" },
                                aria_pressed: "{stat.selected}",
                                "data-tip": if stat.selected { "Show every stack" } else { "Show only these" },
                                onclick: {
                                    let state = (!stat.selected).then_some(stat.state);
                                    move |_| loops(LoopsInput::SetFilterState { state })
                                },
                                Dot { tone: stat.tone, active: false }
                                span { class: "loops-stat-label", "{stat.label}" }
                                span { class: "loops-stat-count", "{stat.count}" }
                            }
                        }
                    }
                }
                section { class: "pg-rail-sec", aria_label: "Filters",
                    div { class: "pg-rail-head",
                        h2 { "Filters" }
                        if filters.active {
                            button {
                                r#type: "button",
                                class: "link loops-clear",
                                onclick: |_| loops(LoopsInput::ClearFilters),
                                "Clear"
                            }
                        }
                    }
                    FilterBox {
                        id: "loops-filter",
                        label: "Filter stacks",
                        value: filters.text.clone(),
                        placeholder: "Filter by stack or plan",
                        focus: 0_u64,
                        oncommit: |text: String| loops(LoopsInput::SetFilterText { text }),
                    }
                    span { class: "ws-select compact",
                        select {
                            aria_label: "Project or repository",
                            onchange: |event| loops(LoopsInput::SetFilterScope { id: event.value() }),
                            for (at , group) in filters.scopes.iter().enumerate() {
                                if let Some(heading) = &group.heading {
                                    optgroup { key: "{at}", label: "{heading}", ScopeOptions { choices: group.choices.clone() } }
                                } else {
                                    ScopeOptions { key: "{at}", choices: group.choices.clone() }
                                }
                            }
                        }
                        Chevron { down: true }
                    }
                }
            }
        }
    }
}

#[component]
fn ScopeOptions(choices: Vec<ChoiceView>) -> Element {
    rsx! {
        for choice in choices.iter() {
            option { key: "{choice.id}", value: "{choice.id}", selected: choice.selected, "{choice.label}" }
        }
    }
}

fn hint_pairs(hints: &[ProjectKeyHintView]) -> Vec<(String, String)> {
    hints
        .iter()
        .map(|h| (h.keys.clone(), h.label.clone()))
        .collect()
}

/// One pip per slot, "2 of 3 slots", how many wait, and the way to the slot cap. A slot holds one
/// running plan, delegated ones included.
#[component]
fn SlotsMeter(view: LoopsView) -> Element {
    let used = view.slots_used.min(view.slots_total);
    rsx! {
        div { class: "loops-meter",
            span { class: "loops-pips", role: "img", aria_label: "{view.slots_label} in use",
                for i in 0..view.slots_total {
                    span { key: "{i}", class: if i < used { "loops-pip on" } else { "loops-pip" } }
                }
            }
            span { class: "loops-meter-label", "{view.slots_label}" }
            if let Some(waiting) = &view.waiting_label {
                span { class: "loops-meter-waiting", "· {waiting}" }
            }
            button {
                r#type: "button",
                class: "link loops-meter-change",
                "data-tip": "How many plans may run at once",
                onclick: move |_| send(Intent::OpenSettingsPage { page: SettingsPage::General }),
                "Change"
            }
        }
    }
}

/// No stacks yet: what a stack is, and the two ways to make one.
#[component]
fn LoopsEmpty(hint: String, can_create: bool, onnew: EventHandler<()>) -> Element {
    rsx! {
        section { class: "sched-empty", aria_label: "No stacks yet",
            h2 { class: "sched-empty-title",
                Icon { d: ICON_LOOPS, class: "sched-empty-icon" }
                span { "No stacks yet" }
            }
            p { class: "sched-empty-text", "{hint}" }
            div { class: "sched-empty-actions",
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !can_create,
                    onclick: move |_| onnew.call(()),
                    "New stack"
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| send(Intent::OpenTab { tab: Tab::Plans }),
                    "Open plans"
                }
            }
        }
    }
}

const fn group_tone(group: StackGroup) -> Tone {
    match group {
        StackGroup::NeedsYou => Tone::Warning,
        StackGroup::Running => Tone::Active,
        StackGroup::NotStarted | StackGroup::Recent => Tone::Neutral,
    }
}

/// A group's header over its rows. Recent's header folds it, unless a filter holds it open.
#[component]
fn StackGroupSection(group: StackGroupView, filtering: bool) -> Element {
    let foldable = group.group == StackGroup::Recent && !filtering;
    let open = !group.folded;
    let head_class = format!(
        "plans-group-head issues-group-head {}",
        tone(group_tone(group.group))
    );
    rsx! {
        section { class: "plans-group", aria_label: "{group.label}",
            if foldable {
                button {
                    r#type: "button",
                    class: "{head_class} loops-group-toggle",
                    aria_expanded: "{open}",
                    onclick: move |_| loops(LoopsInput::ToggleRecent),
                    Disclosure { open }
                    span { class: "plans-group-label", "{group.label}" }
                    span { "{group.count}" }
                }
            } else {
                div { class: "{head_class}",
                    span { class: "plans-group-label", "{group.label}" }
                    span { "{group.count}" }
                }
            }
            if open {
                ul { class: "plans-rows", aria_label: "{group.label}",
                    for row in group.rows.iter() {
                        StackRow { key: "{row.stack_id}", row: row.clone() }
                    }
                }
            }
        }
    }
}

/// One stack: status dot, name over its shape, the status note, one cell per plan, and a chevron.
/// The row opens the stack's detail.
#[component]
fn StackRow(row: StackRowView) -> Element {
    let open = {
        let id = row.stack_id.clone();
        move || {
            loops(LoopsInput::SelectStack {
                stack_id: id.clone(),
            });
        }
    };
    let running = row.group == StackGroup::Running;
    let class = if row.selected {
        "pg-row loops-row selected"
    } else {
        "pg-row loops-row"
    };
    let strip_label = format!("{} in the stack", plural_plans(row.strip.len()));
    let (shown, hidden) = strip_cells(row.strip.len());
    rsx! {
        li {
            class,
            tabindex: "0",
            "data-id": "{row.stack_id}",
            "data-tab": tab_attr(&Intent::Loops { input: LoopsInput::SelectStack { stack_id: row.stack_id.clone() } }),
            aria_current: if row.selected { "true" } else { "false" },
            aria_keyshortcuts: "Enter",
            aria_label: "{row.name}, {row.status}",
            onclick: {
                let open = open.clone();
                move |_| open()
            },
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Enter {
                    event.prevent_default();
                    open();
                }
            },
            Dot { tone: row.tone, active: running }
            span { class: "loops-row-main",
                span { class: "loops-row-title",
                    span { class: "pg-row-name", "{row.name}" }
                    if let Some(origin) = &row.origin_label {
                        span { class: "loops-row-tag", "{origin}" }
                    }
                }
                span { class: "loops-row-shape", "{row.shape}" }
            }
            span { class: "loops-row-note {tone(row.tone)}", "{row.status}" }
            span { class: "loops-strip", role: "img", aria_label: "{strip_label}",
                for (at , state) in row.strip.iter().take(shown).enumerate() {
                    span { key: "{at}", class: "loops-cell {cell_class(*state)}" }
                }
                if hidden > 0 {
                    span { class: "loops-strip-more", "+{hidden}" }
                }
            }
            Icon { d: ICON_CHEVRON, class: "loops-row-chevron" }
        }
    }
}

/// The most cells a row's strip draws: 9 fit its column (8px cells, 2px gaps, in 96px).
const STRIP_FIT: usize = 9;
/// Cells drawn when the stack has more than fit, leaving room for the `+N` count.
const STRIP_CAPPED: usize = 7;

/// How many of `len` plans the strip draws as cells, and how many it counts as `+N` instead.
const fn strip_cells(len: usize) -> (usize, usize) {
    if len <= STRIP_FIT {
        (len, 0)
    } else {
        (STRIP_CAPPED, len - STRIP_CAPPED)
    }
}

fn plural_plans(n: usize) -> String {
    if n == 1 {
        "1 plan".to_owned()
    } else {
        format!("{n} plans")
    }
}

const fn cell_class(state: StackNodeState) -> &'static str {
    match state {
        StackNodeState::Queued => "queued",
        StackNodeState::Held => "held",
        StackNodeState::Waiting => "waiting",
        StackNodeState::Running => "running",
        StackNodeState::Paused => "paused",
        StackNodeState::Done => "done",
        StackNodeState::Failed => "failed",
        StackNodeState::Skipped => "skipped",
        StackNodeState::Stopped => "stopped",
    }
}

const fn state_label(state: StackNodeState, kind: StackNodeKind) -> &'static str {
    match state {
        StackNodeState::Queued => "Queued",
        StackNodeState::Held => "Held",
        StackNodeState::Waiting => "Waiting",
        StackNodeState::Running => "Running",
        StackNodeState::Paused if matches!(kind, StackNodeKind::Delegated) => "Proposed",
        StackNodeState::Paused => "Paused",
        StackNodeState::Done => "Done",
        StackNodeState::Failed => "Failed",
        StackNodeState::Skipped => "Skipped",
        StackNodeState::Stopped => "Stopped",
    }
}

/// Send `input` to the open stack's chain.
fn to_chain(chain_id: &str, input: ChainInput) {
    loops(LoopsInput::Chain {
        chain_id: chain_id.to_owned(),
        input,
    });
}

/// One stack's detail route: its tree in the main column, its actions and settings in the
/// sidebar. J and K show the next and previous stack, Esc goes back.
#[component]
pub(crate) fn LoopDetailScreen(view: LoopsView) -> Element {
    let drag = use_signal(|| None::<Drag>);
    use_context_provider(|| DragState(drag));
    let hints = view
        .panel
        .as_ref()
        .map(|p| hint_pairs(&p.key_hints))
        .unwrap_or_default();
    let loaded = view.loaded;
    let choices = view.plan_choices.clone();
    rsx! {
        div { class: "pg-page loop-detail", "data-page-keys": "leave", "data-text-menu": "true",
            PageKeys {
                onkey: move |key: PageKey| match key {
                    PageKey::Next => loops(LoopsInput::StepStack { delta: 1 }),
                    PageKey::Previous => loops(LoopsInput::StepStack { delta: -1 }),
                    PageKey::Leave => loops(LoopsInput::CloseStack),
                    PageKey::New => {}
                },
            }
            // Keyed by the stack, so a step to another keeps nothing of this one's (plans picked
            // in its slot, an open menu).
            for panel in view.panel.clone() {
                StackDetail { key: "{panel.stack_id}", panel, choices: choices.clone() }
            }
            if view.panel.is_none() {
                div { class: "pg-body",
                    div { class: "pg-main",
                        div { class: "empty",
                            if loaded {
                                "This stack is no longer here."
                            } else {
                                span { class: "spinner", "Loading loops…" }
                            }
                        }
                    }
                }
            }
            KeyHints { hints, end: view.keep_awake.clone() }
            StopConfirm { view: view.clone() }
        }
    }
}

/// The open stack: its head (name and state chips), the progress summary and strip, and the tree
/// hanging off `main`, beside its sidebar.
#[component]
fn StackDetail(panel: StackPanelView, choices: Vec<LoopPlanChoiceView>) -> Element {
    let counts = &panel.counts;
    let strip: Vec<StackNodeState> = panel
        .rows
        .iter()
        .filter_map(|row| match &row.item {
            StackTreeItemView::Node(node) => Some(node.state),
            StackTreeItemView::AddSlot(_) => None,
        })
        .collect();
    let chips: Vec<(String, Tone)> = [
        (counts.running, "running", Tone::Active),
        (counts.waiting, "waiting", Tone::Neutral),
        (counts.held, "held", Tone::Warning),
        (counts.failed, "failed", Tone::Danger),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, what, tone)| (format!("{n} {what}"), tone))
    .collect();
    rsx! {
        div { class: "pg-body",
            main { class: "pg-main", aria_label: "{panel.name}",
                header { class: "stack-head",
                    h2 { class: "h2 stack-name", "{panel.name}" }
                    div { class: "stack-chips",
                        Pill { label: panel.status_label.clone(), tone: panel.tone }
                        for (label , chip_tone) in chips {
                            span { key: "{label}", class: "stack-chip {tone(chip_tone)}", "{label}" }
                        }
                        if let Some(origin) = &panel.origin_label {
                            span { class: "loops-row-tag", "{origin}" }
                        }
                    }
                }
                div { class: "stack-progress",
                    div { class: "stack-progress-text",
                        span { class: "stack-progress-note {tone(panel.tone)}", "{panel.status}" }
                        span { class: "stack-progress-counts", "{counts.label}" }
                    }
                    div {
                        class: "stack-strip",
                        role: "img",
                        aria_label: "{counts.label}",
                        for (at , state) in strip.iter().enumerate() {
                            span { key: "{at}", class: "stack-strip-cell {cell_class(*state)}" }
                        }
                    }
                }
                StackTree { panel: panel.clone(), choices }
            }
            StackSidebar { panel: panel.clone() }
        }
    }
}

/// The detail's sidebar: the stack's actions (Restart and Start when they can, Pause, Stop, Copy
/// id, and the tidy-up ones when they apply), its settings, and how its tree runs.
#[component]
fn StackSidebar(panel: StackPanelView) -> Element {
    let stack_id = panel.stack_id.clone();
    let working = panel.group == StackGroup::Running;
    let main: Vec<StackActionView> = panel
        .actions
        .iter()
        .filter(|a| match a.action {
            StackAction::Start => a.enabled,
            StackAction::Restart | StackAction::Pause | StackAction::Stop => true,
            StackAction::ClearFinished | StackAction::Delete => false,
        })
        .cloned()
        .collect();
    let tidy: Vec<StackActionView> = panel
        .actions
        .iter()
        .filter(|a| {
            matches!(a.action, StackAction::ClearFinished | StackAction::Delete) && a.enabled
        })
        .cloned()
        .collect();
    rsx! {
        aside { class: "pg-rail", aria_label: "Settings and actions",
            section { class: "pg-rail-sec", aria_label: "Actions",
                div { class: "pg-rail-head", h2 { "Actions" } }
                div { class: "stack-actions",
                    for (at , action) in main.into_iter().enumerate() {
                        StackButton {
                            key: "{action.label}",
                            action,
                            stack_id: stack_id.clone(),
                            primary: at == 0,
                        }
                    }
                    for item in panel.copy_actions() {
                        button {
                            key: "{item.label}",
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            onclick: move |_| copy(&item.text, &item.toast_label),
                            "{item.label}"
                        }
                    }
                    for action in tidy {
                        StackButton { key: "{action.label}", action, stack_id: stack_id.clone() }
                    }
                }
            }
            if let (Some(settings), Some(chain_id)) = (panel.settings.clone(), panel.chain_id.clone()) {
                section { class: "pg-rail-sec stack-settings", aria_label: "Settings",
                    div { class: "pg-rail-head", h2 { "Settings" } }
                    Settings { settings, chain_id, working }
                }
            }
            if !panel.rules.is_empty() {
                section { class: "pg-rail-sec", aria_label: "How this stack runs",
                    div { class: "pg-rail-head", h2 { "How it runs" } }
                    ul { class: "stack-rules",
                        for rule in panel.rules.iter() {
                            li { key: "{rule}", "{rule}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn StackButton(
    action: StackActionView,
    stack_id: String,
    #[props(default)] primary: bool,
) -> Element {
    let class = match action.action {
        StackAction::Start | StackAction::Restart if primary => "btn primary toolbar-btn",
        StackAction::Start | StackAction::Restart => "btn toolbar-btn",
        StackAction::Stop => "btn danger toolbar-btn",
        StackAction::Pause => "btn toolbar-btn",
        StackAction::ClearFinished => "btn toolbar-btn",
        StackAction::Delete => "btn danger toolbar-btn",
    };
    let kind = action.action;
    rsx! {
        button {
            r#type: "button",
            class,
            "data-slot": "button",
            disabled: !action.enabled,
            "data-tip": action.reason.clone().unwrap_or_default(),
            onclick: move |_| {
                loops(LoopsInput::StackAction {
                    stack_id: stack_id.clone(),
                    action: kind,
                });
            },
            "{action.label}"
        }
    }
}

/// The tree hanging off `main`: one row per plan or add slot, each with its connector columns.
#[component]
fn StackTree(panel: StackPanelView, choices: Vec<LoopPlanChoiceView>) -> Element {
    let chain_id = panel.chain_id.clone();
    rsx! {
        div { class: "stack-tree", role: "list", aria_label: "Plans in {panel.name}",
            div { class: "stack-base", aria_hidden: "true",
                span { class: "stack-col stack-root", span { class: "stack-root-dot" } }
                span { class: "stack-base-label", "{panel.base_label}" }
            }
            for row in panel.rows.iter() {
                StackTreeRow {
                    key: "{row_key(row)}",
                    row: row.clone(),
                    stack_id: panel.stack_id.clone(),
                    chain_id: chain_id.clone(),
                    choices: choices.clone(),
                }
            }
        }
    }
}

fn row_key(row: &StackTreeRowView) -> String {
    match &row.item {
        StackTreeItemView::Node(node) => node.key.clone(),
        StackTreeItemView::AddSlot(slot) => {
            format!("slot:{}", slot.parent_plan_id.as_deref().unwrap_or("main"))
        }
    }
}

/// One row: a column per ancestor (a rail where that ancestor has siblings still to come), the
/// elbow joining it to its parent, then its card or slot.
#[component]
fn StackTreeRow(
    row: StackTreeRowView,
    stack_id: String,
    chain_id: Option<String>,
    choices: Vec<LoopPlanChoiceView>,
) -> Element {
    let (dashed, slot) = match &row.item {
        StackTreeItemView::Node(node) => (node.kind == StackNodeKind::Delegated, false),
        StackTreeItemView::AddSlot(_) => (false, true),
    };
    let mut elbow = String::from("stack-col stack-elbow");
    if row.last {
        elbow.push_str(" last");
    }
    if dashed || slot {
        elbow.push_str(" dashed");
    }
    let cell = if row.has_children {
        "stack-cell has-children"
    } else {
        "stack-cell"
    };
    rsx! {
        div { class: if slot { "stack-row slot" } else { "stack-row" }, role: "listitem", aria_level: "{row.depth + 1}",
            for (at , on) in row.rails.iter().enumerate() {
                span {
                    key: "{at}",
                    class: if *on { "stack-col stack-rail on" } else { "stack-col stack-rail" },
                    aria_hidden: "true",
                }
            }
            span { class: "{elbow}", aria_hidden: "true" }
            div { class: cell,
                match row.item.clone() {
                    StackTreeItemView::Node(node) => rsx! {
                        StackCard { node, stack_id: stack_id.clone(), chain_id: chain_id.clone() }
                    },
                    StackTreeItemView::AddSlot(slot) => match chain_id.clone() {
                        Some(chain_id) => rsx! {
                            AddSlot { slot, stack_id: stack_id.clone(), chain_id, choices: choices.clone() }
                        },
                        None => rsx! {},
                    },
                }
            }
        }
    }
}

/// One plan of the tree: its state badge, title, status line, one action, and "+" to stack a
/// plan on it. A queued card drags onto another card to re-parent (decision 8); from the
/// keyboard, Alt+Right stacks it on the plan above and Alt+Left moves it up a level.
#[component]
fn StackCard(node: StackNodeView, stack_id: String, chain_id: Option<String>) -> Element {
    let mut drag = use_context::<DragState>().0;
    let delegated = node.kind == StackNodeKind::Delegated;
    let state = cell_class(node.state);
    let mut class = format!("stack-card {state}");
    if delegated {
        class.push_str(" delegated");
    }
    let target = (!delegated).then(|| node.plan_id.clone()).flatten();
    let is_target = |dragged: &str| target.as_deref().is_some_and(|t| t != dragged);
    if drag().is_some_and(|Drag::Card(d)| is_target(&d)) {
        class.push_str(" droppable");
    }
    let badge = state_label(node.state, node.kind);
    let label = format!(
        "{}, {badge}, {}, {}",
        node.title, node.status, node.relation
    );
    let mut keys = Vec::new();
    if node.indent_parent.is_some() {
        keys.push("Alt+ArrowRight");
    }
    if node.can_outdent {
        keys.push("Alt+ArrowLeft");
    }
    if node.can_remove {
        keys.push("Delete");
    }
    if node.can_stack_on {
        keys.push("+");
    }
    let keys = keys.join(" ");
    let title = node.title.clone();
    let plan_id = node.plan_id.clone().unwrap_or_default();
    let action = card_action(&node, &stack_id, chain_id.as_deref());
    rsx! {
        div {
            class,
            tabindex: if node.can_move || node.can_stack_on { "0" } else { "-1" },
            draggable: node.can_move,
            aria_label: "{label}",
            aria_keyshortcuts: "{keys}",
            "data-key": "{node.key}",
            ondragstart: {
                let plan_id = plan_id.clone();
                move |event: DragEvent| {
                    let _ = event.data_transfer().set_data("text/plain", &plan_id);
                    event.data_transfer().set_effect_allowed("move");
                    drag.set(Some(Drag::Card(plan_id.clone())));
                }
            },
            ondragend: move |_| drag.set(None),
            ondragover: {
                let target = target.clone();
                move |event: DragEvent| {
                    if let (Some(Drag::Card(d)), Some(t)) = (drag(), target.as_deref())
                        && d != t
                    {
                        event.prevent_default();
                    }
                }
            },
            ondrop: {
                let (target, chain_id) = (target.clone(), chain_id.clone());
                move |event: DragEvent| {
                    event.prevent_default();
                    event.stop_propagation();
                    if let (Some(Drag::Card(d)), Some(t), Some(chain)) =
                        (drag(), target.clone(), chain_id.as_deref())
                        && d != t
                    {
                        to_chain(chain, ChainInput::SetParent { plan_id: d, parent_plan_id: Some(t) });
                    }
                    drag.set(None);
                }
            },
            onkeydown: {
                let (plan_id, chain_id) = (plan_id.clone(), chain_id.clone());
                let (indent, outdent, can_outdent, remove, stack_on) = (
                    node.indent_parent.clone(),
                    node.outdent_parent.clone(),
                    node.can_outdent,
                    node.can_remove,
                    node.can_stack_on,
                );
                let stack_id = stack_id.clone();
                move |event: KeyboardEvent| {
                    let Some(chain) = chain_id.as_deref() else {
                        return;
                    };
                    if stack_on && event.key() == Key::Character("+".to_owned()) {
                        event.prevent_default();
                        loops(LoopsInput::OpenAddSlot {
                            stack_id: stack_id.clone(),
                            parent_plan_id: Some(plan_id.clone()),
                        });
                        return;
                    }
                    let alt = event.modifiers().alt();
                    let input = match event.key() {
                        Key::ArrowRight if alt => indent.clone().map(|parent| ChainInput::SetParent {
                            plan_id: plan_id.clone(),
                            parent_plan_id: Some(parent),
                        }),
                        Key::ArrowLeft if alt && can_outdent => Some(ChainInput::SetParent {
                            plan_id: plan_id.clone(),
                            parent_plan_id: outdent.clone(),
                        }),
                        Key::Delete | Key::Backspace if remove => Some(ChainInput::Remove {
                            plan_id: plan_id.clone(),
                        }),
                        _ => None,
                    };
                    if let Some(input) = input {
                        event.prevent_default();
                        to_chain(chain, input);
                    }
                }
            },
            div { class: "stack-card-top",
                span { class: "stack-badge {state}", "{badge}" }
                if node.plan_id.is_some() {
                    button {
                        r#type: "button",
                        class: "stack-card-title",
                        "data-tip": "Open {title}",
                        "data-tab": tab_attr(&Intent::OpenPlan { plan_id: plan_id.clone() }),
                        onclick: {
                            let plan_id = plan_id.clone();
                            move |_| send(Intent::OpenPlan { plan_id: plan_id.clone() })
                        },
                        "{title}"
                    }
                } else {
                    span { class: "stack-card-title", title: "{title}", "{title}" }
                }
                div { class: "stack-card-tools",
                    {action}
                    CopyMenu { actions: node.copy_actions(), label: "More for the loop of {title}" }
                    if node.can_remove {
                        if let Some(chain) = chain_id.clone() {
                            button {
                                r#type: "button",
                                class: "icon-btn",
                                aria_label: "Remove {title} from the stack",
                                "data-tip": "Remove (Delete)",
                                onclick: {
                                    let plan_id = plan_id.clone();
                                    move |_| to_chain(&chain, ChainInput::Remove { plan_id: plan_id.clone() })
                                },
                                Icon { d: ICON_CLOSE }
                            }
                        }
                    }
                    if node.can_stack_on {
                        button {
                            r#type: "button",
                            class: "icon-btn stack-add",
                            aria_label: "Stack a plan on {title}",
                            "data-tip": "Stack a plan on this one (+)",
                            onclick: {
                                let (stack_id, plan_id) = (stack_id.clone(), plan_id.clone());
                                move |_| loops(LoopsInput::OpenAddSlot {
                                    stack_id: stack_id.clone(),
                                    parent_plan_id: Some(plan_id.clone()),
                                })
                            },
                            Icon { d: ICON_PLUS }
                        }
                    }
                }
            }
            div { class: "stack-card-status",
                span { class: "stack-card-state {tone(node.tone)}", "{node.status}" }
                span { class: "stack-card-relation", "{node.relation}" }
                if let Some(label) = node.pr_label.clone() {
                    if let Some(url) = node.pr_url.clone() {
                        button { r#type: "button", class: "link", onclick: move |_| open_url(&url), "{label}" }
                    } else {
                        span { class: "stack-card-relation", "{label}" }
                    }
                }
            }
            if let Some(progress) = node.progress {
                Progress { value: progress, tone: None }
            }
            if let Some(reason) = &node.failure {
                span { class: "stack-card-note {tone(node.tone)}", "{reason}" }
            }
        }
    }
}

/// A card's More menu: its copy entries. Draws nothing when there are none.
#[component]
fn CopyMenu(actions: Vec<CopyActionView>, label: String) -> Element {
    let mut open = use_signal(|| false);
    if actions.is_empty() {
        return rsx! {};
    }
    rsx! {
        div {
            class: "plan-row-menu",
            // While it is open its keys are its own: Esc closes it and not the stack, and Delete
            // does not remove the card.
            onkeydown: move |event: KeyboardEvent| {
                if !open() {
                    return;
                }
                event.stop_propagation();
                if event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                r#type: "button",
                class: "icon-btn",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_label: "{label}",
                "data-tip": "More",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_MORE }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu plan-row-menu-list", role: "menu",
                    CopyItems { actions, open }
                }
            }
        }
    }
}

/// The copy entries of a menu: each copies its text, confirms with a toast and closes the menu.
#[component]
fn CopyItems(actions: Vec<CopyActionView>, open: Signal<bool>) -> Element {
    rsx! {
        for item in actions {
            button {
                key: "{item.label}",
                r#type: "button",
                role: "menuitem",
                onclick: move |_| {
                    open.set(false);
                    copy(&item.text, &item.toast_label);
                },
                span { class: "menu-label", "{item.label}" }
            }
        }
    }
}

/// A card's one action, the most useful for its state: Retry, Start (a proposal or a failed
/// delegated loop), Open (a delegated stack), or View run.
fn card_action(node: &StackNodeView, stack_id: &str, chain_id: Option<&str>) -> Element {
    let title = node.title.clone();
    if node.can_retry
        && let (Some(chain), Some(plan_id)) = (chain_id.map(str::to_owned), node.plan_id.clone())
    {
        return rsx! {
            button {
                r#type: "button",
                class: "btn toolbar-btn",
                "data-slot": "button",
                aria_label: "Retry {title}",
                onclick: move |_| to_chain(&chain, ChainInput::Retry { plan_id: plan_id.clone() }),
                "Retry"
            }
        };
    }
    // A lone loop's own Start lives in the sidebar; a delegated one's is on its card.
    let root = node.kind == StackNodeKind::Plan && stack_id.starts_with("loop:");
    if let (Some(resume), Some(loop_id), false) = (node.resume.clone(), node.loop_id.clone(), root)
    {
        return rsx! {
            button {
                r#type: "button",
                class: "btn toolbar-btn",
                "data-slot": "button",
                aria_label: "{resume.label} {title}",
                disabled: !resume.enabled,
                "data-tip": resume.reason.clone().unwrap_or_default(),
                onclick: move |_| loops(LoopsInput::ResumeLoop { loop_id: loop_id.clone() }),
                "{resume.label}"
            }
        };
    }
    if let Some(open) = node.open_stack.clone() {
        return rsx! {
            button {
                r#type: "button",
                class: "btn toolbar-btn",
                "data-slot": "button",
                aria_label: "Open {title}",
                "data-tab": tab_attr(&Intent::Loops { input: LoopsInput::SelectStack { stack_id: open.clone() } }),
                onclick: move |_| loops(LoopsInput::SelectStack { stack_id: open.clone() }),
                "Open"
            }
        };
    }
    if matches!(node.state, StackNodeState::Running | StackNodeState::Failed)
        && let (Some(plan_id), Some(run_id)) = (node.plan_id.clone(), node.run_id.clone())
    {
        return rsx! {
            button {
                r#type: "button",
                class: "link",
                aria_label: "View the run of {title}",
                "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                "View run"
            }
        };
    }
    rsx! {}
}

/// A dashed slot that adds plans: closed, a button ("Add a plan off main", always at the
/// bottom); open, the plan picker in place. The slot off `main` also takes a dragged card.
#[component]
fn AddSlot(
    slot: StackAddSlotView,
    stack_id: String,
    chain_id: String,
    choices: Vec<LoopPlanChoiceView>,
) -> Element {
    let mut drag = use_context::<DragState>().0;
    let mut picked = use_signal(Vec::<String>::new);
    let mut filter = use_signal(String::new);
    let parent = slot.parent_plan_id.clone();
    if !slot.open {
        let off_main = parent.is_none();
        let dragging = off_main && drag().is_some();
        let class = if dragging {
            "stack-slot droppable"
        } else {
            "stack-slot"
        };
        return rsx! {
            button {
                r#type: "button",
                class,
                "data-slot": "button",
                disabled: !slot.enabled,
                onclick: {
                    let (stack_id, parent) = (stack_id.clone(), parent.clone());
                    move |_| loops(LoopsInput::OpenAddSlot {
                        stack_id: stack_id.clone(),
                        parent_plan_id: parent.clone(),
                    })
                },
                ondragover: move |event: DragEvent| {
                    if off_main && drag().is_some() {
                        event.prevent_default();
                    }
                },
                ondrop: {
                    let chain_id = chain_id.clone();
                    move |event: DragEvent| {
                        event.prevent_default();
                        if let Some(Drag::Card(plan_id)) = drag()
                            && off_main
                        {
                            to_chain(&chain_id, ChainInput::SetParent { plan_id, parent_plan_id: None });
                        }
                        drag.set(None);
                    }
                },
                Icon { d: ICON_PLUS, class: "stack-slot-icon" }
                span { if dragging { "Drop to start it from main" } else { "{slot.label}" } }
            }
        };
    }
    let needle = filter().trim().to_lowercase();
    let shown: Vec<LoopPlanChoiceView> = choices
        .iter()
        .filter(|c| needle.is_empty() || c.title.to_lowercase().contains(&needle))
        .cloned()
        .collect();
    let count = picked().len();
    let confirm = if count > 1 {
        format!("Add {count} plans")
    } else {
        "Add plan".to_owned()
    };
    rsx! {
        section {
            class: "stack-slot open",
            aria_label: "{slot.label}",
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    loops(LoopsInput::CloseAddSlot);
                }
            },
            span { class: "stack-slot-label", "{slot.label}" }
            input {
                class: "field",
                r#type: "search",
                aria_label: "Filter plans",
                placeholder: "Filter plans by title",
                autofocus: true,
                value: "{filter}",
                oninput: move |e| filter.set(e.value()),
            }
            PlanChoiceList { shown, any: !choices.is_empty(), many: true, picked }
            div { class: "stack-slot-actions",
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    onclick: |_| loops(LoopsInput::CloseAddSlot),
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn",
                    "data-slot": "button",
                    disabled: count == 0 || !slot.enabled,
                    onclick: move |_| {
                        to_chain(&chain_id, ChainInput::AddUnder {
                            plan_ids: picked(),
                            parent_plan_id: parent.clone(),
                        });
                        picked.set(Vec::new());
                    },
                    "{confirm}"
                }
            }
        }
    }
}

/// The stop confirmation, for a loop (offering to stop its children too) or a chain.
#[component]
fn StopConfirm(view: LoopsView) -> Element {
    let Some(confirm) = view.confirm_stop.clone() else {
        return rsx! {};
    };
    rsx! {
        Modal {
            title: confirm.heading.clone(),
            small: true,
            onclose: move |()| loops(LoopsInput::CancelStop),
            footer: rsx! {
                button { class: "btn", "data-slot": "button", onclick: move |_| loops(LoopsInput::CancelStop), "{confirm.cancel_label}" }
                if let Some(label) = &confirm.also_stop_children_label {
                    button {
                        class: "btn danger",
                        "data-slot": "button",
                        onclick: move |_| loops(LoopsInput::ConfirmStop { stop_children: true }),
                        "{label}"
                    }
                }
                button {
                    class: "btn danger",
                    "data-slot": "button",
                    onclick: move |_| loops(LoopsInput::ConfirmStop { stop_children: false }),
                    "{confirm.confirm_label}"
                }
            },
            p { class: "para", "{confirm.message}" }
        }
    }
}

/// One loop: in the tree (indented by its depth), in Recent, or on its plan's page.
#[component]
pub(crate) fn LoopRow(
    row: LoopRowView,
    depth: u32,
    /// A node of the lineage tree (`treeitem`), rather than an item of a list.
    tree: bool,
    /// On its plan's page: the title does not link back to the plan.
    #[props(default)]
    on_plan: bool,
) -> Element {
    let mut menu_open = use_signal(|| false);
    let pick = try_use_context::<PickState>().map(|p| p.0);
    let state_class = loop_class(row.state);
    let tone_class = tone(row.tone);
    let active = row.state == LoopStateView::Running;
    let stoppable = matches!(
        row.state,
        LoopStateView::Running | LoopStateView::Waiting | LoopStateView::Paused
    );
    let level = depth + 1;
    let loop_id = row.loop_id.clone();
    rsx! {
        div {
            class: "loop-row {state_class}",
            style: "--depth: {depth};",
            role: if tree { "treeitem" } else { "listitem" },
            aria_level: if tree { "{level}" } else { "" },
            aria_label: "{row.title}, {row.status}",
            if depth > 0 {
                span { class: "loop-branch", aria_hidden: "true" }
            }
            Dot { tone: row.tone, active }
            div { class: "loop-row-main",
                div { class: "loop-row-title-line",
                    if on_plan {
                        span { class: "loop-row-title", "Loop" }
                    } else {
                        button {
                            class: "loop-row-title",
                            "data-tab": tab_attr(&Intent::OpenPlan { plan_id: row.plan_id.clone() }),
                            onclick: {
                                let plan_id = row.plan_id.clone();
                                move |_| send(Intent::OpenPlan { plan_id: plan_id.clone() })
                            },
                            "{row.title}"
                        }
                    }
                    if let Some(origin) = &row.origin_label {
                        span { class: "loop-row-tag", "{origin}" }
                    }
                }
                div { class: "loop-row-status",
                    span { class: "loop-row-state {tone_class}", "{row.status}" }
                    if let Some(label) = &row.attempts_label {
                        span { "· {label}" }
                    }
                    if let Some(chain) = &row.chain_name {
                        span { "· in {chain}" }
                    }
                    if row.children > 0 {
                        span { "· {children_label(row.children)}" }
                    }
                }
                if let Some(progress) = row.progress {
                    Progress { value: progress, tone: Some(row.tone) }
                }
                if let Some(reason) = &row.failure {
                    span { class: "loop-row-note {tone(row.tone)}", "{reason}" }
                }
                span { class: "loop-row-settings", "{row.settings_label}" }
            }
            div { class: "loop-row-actions",
                if let Some(run_id) = row.run_id.clone() {
                    button {
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        "data-tab": tab_attr(&Intent::OpenRun { plan_id: row.plan_id.clone(), run_id: Some(run_id.clone()) }),
                        onclick: {
                            let plan_id = row.plan_id.clone();
                            move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) })
                        },
                        if active { "View run" } else { "Last attempt" }
                    }
                }
                if let Some(resume) = row.resume.clone() {
                    Action {
                        action: resume,
                        primary: true,
                        danger: false,
                        onpress: {
                            let loop_id = loop_id.clone();
                            move |()| loops(LoopsInput::ResumeLoop { loop_id: loop_id.clone() })
                        },
                    }
                }
                if stoppable {
                    Action {
                        action: row.stop.clone(),
                        primary: false,
                        danger: true,
                        onpress: {
                            let loop_id = loop_id.clone();
                            move |()| loops(LoopsInput::RequestStopLoop { loop_id: loop_id.clone() })
                        },
                    }
                }
                div { class: "plan-row-menu",
                    button {
                        class: "icon-btn",
                        aria_haspopup: "menu",
                        aria_expanded: "{menu_open()}",
                        aria_label: "More for the loop of {row.title}",
                        "data-tip": "More",
                        onclick: move |_| menu_open.toggle(),
                        Icon { d: ICON_MORE }
                    }
                    if menu_open() {
                        div { class: "menu-backdrop", onclick: move |_| menu_open.set(false) }
                        div {
                            class: "menu plan-row-menu-list",
                            role: "menu",
                            onkeydown: move |event| {
                                if event.key() == Key::Escape {
                                    menu_open.set(false);
                                }
                            },
                            if let Some(mut pick) = pick {
                                button {
                                    role: "menuitem",
                                    disabled: !row.delegate.enabled,
                                    "data-tip": row.delegate.reason.clone().unwrap_or_default(),
                                    onclick: {
                                        let (parent, title) = (loop_id.clone(), row.title.clone());
                                        move |_| {
                                            menu_open.set(false);
                                            pick.set(Some(PickPlans::DelegatePlan { parent: parent.clone(), title: title.clone() }));
                                        }
                                    },
                                    span { class: "menu-label", "Delegate a plan…" }
                                }
                                button {
                                    role: "menuitem",
                                    disabled: !row.delegate.enabled,
                                    "data-tip": row.delegate.reason.clone().unwrap_or_default(),
                                    onclick: {
                                        let (parent, title) = (loop_id.clone(), row.title.clone());
                                        move |_| {
                                            menu_open.set(false);
                                            pick.set(Some(PickPlans::DelegateChain { parent: parent.clone(), title: title.clone() }));
                                        }
                                    },
                                    span { class: "menu-label", "Delegate a chain…" }
                                }
                            }
                            if !matches!(row.state, LoopStateView::Done) {
                                button {
                                    role: "menuitemcheckbox",
                                    aria_checked: "{row.auto_start_children}",
                                    "data-tip": "Off: the loops and chains it delegates wait, paused, for you to start them",
                                    onclick: {
                                        let (loop_id, on) = (loop_id.clone(), !row.auto_start_children);
                                        move |_| {
                                            menu_open.set(false);
                                            loops(LoopsInput::SetAutoStartChildren { loop_id: loop_id.clone(), on });
                                        }
                                    },
                                    span { class: "menu-label", "Auto-start children" }
                                    if row.auto_start_children {
                                        span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                                    }
                                }
                            }
                            CopyItems { actions: row.copy_actions(), open: menu_open }
                            if row.can_delete {
                                button {
                                    role: "menuitem",
                                    class: "danger",
                                    "data-tip": "Its attempts stay; its children are unlinked",
                                    onclick: {
                                        let loop_id = loop_id.clone();
                                        move |_| {
                                            menu_open.set(false);
                                            loops(LoopsInput::DeleteLoop { loop_id: loop_id.clone() });
                                        }
                                    },
                                    span { class: "menu-label", "Delete loop" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn children_label(n: u32) -> String {
    if n == 1 {
        "1 child".to_owned()
    } else {
        format!("{n} children")
    }
}

const fn loop_class(state: LoopStateView) -> &'static str {
    match state {
        LoopStateView::Paused => "paused",
        LoopStateView::Waiting => "waiting",
        LoopStateView::Running => "running",
        LoopStateView::Done => "done",
        LoopStateView::Failed => "failed",
        LoopStateView::Stopped => "stopped",
    }
}

/// Pick plans: one (a delegated loop) or several in order (a chain, or plans added to one).
#[component]
fn PlanPicker(
    what: PickPlans,
    choices: Vec<LoopPlanChoiceView>,
    onclose: EventHandler<()>,
) -> Element {
    let picked = use_signal(Vec::<String>::new);
    let mut name = use_signal(String::new);
    let mut filter = use_signal(String::new);
    let many = what.many();
    let named = what.named();
    let needle = filter().trim().to_lowercase();
    let shown: Vec<LoopPlanChoiceView> = choices
        .iter()
        .filter(|c| needle.is_empty() || c.title.to_lowercase().contains(&needle))
        .cloned()
        .collect();
    let ready = !picked().is_empty() && (!named || !name().trim().is_empty());
    let confirm = {
        let what = what.clone();
        move || {
            if let Some(input) = what.input(&name(), picked()) {
                loops(input);
            }
            onclose.call(());
        }
    };
    rsx! {
        Modal {
            title: what.heading(),
            focus: if named { "#loops-pick-name".to_owned() } else { "#loops-pick-filter".to_owned() },
            onclose: move |()| onclose.call(()),
            footer: rsx! {
                button { class: "btn", "data-slot": "button", onclick: move |_| onclose.call(()), "Cancel" }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !ready,
                    onclick: {
                        let confirm = confirm.clone();
                        move |_| confirm()
                    },
                    "{what.confirm()}"
                }
            },
            div { class: "loops-pick",
                if let Some(lead) = what.lead() {
                    p { class: "para", "{lead}" }
                }
                if named {
                    label { class: "loops-pick-field",
                        span { class: "field-label", "Name" }
                        input {
                            id: "loops-pick-name",
                            class: "field",
                            r#type: "text",
                            placeholder: "Nightly",
                            value: "{name}",
                            oninput: move |e| name.set(e.value()),
                        }
                    }
                }
                input {
                    id: "loops-pick-filter",
                    class: "field",
                    r#type: "search",
                    aria_label: "Filter plans",
                    placeholder: "Filter plans by title",
                    value: "{filter}",
                    oninput: move |e| filter.set(e.value()),
                }
                PlanChoiceList { shown, any: !choices.is_empty(), many, picked }
                if many && !picked().is_empty() {
                    div { class: "caption", "They run in the order picked; the numbers show it." }
                }
            }
        }
    }
}

/// A loop row's button.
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
            "data-slot": "button",
            disabled: !action.enabled,
            "data-tip": action.reason.clone().unwrap_or_default(),
            onclick: move |_| onpress.call(()),
            "{action.label}"
        }
    }
}

/// The free plans to pick from, filtered: several in the order picked (numbered), or one.
#[component]
fn PlanChoiceList(
    shown: Vec<LoopPlanChoiceView>,
    /// Some plan is free, filter aside.
    any: bool,
    many: bool,
    picked: Signal<Vec<String>>,
) -> Element {
    if !any {
        return rsx! {
            div { class: "loops-empty",
                "No plan is free. A plan with an active loop, or one held in a chain, cannot start another."
            }
        };
    }
    if shown.is_empty() {
        return rsx! {
            div { class: "loops-empty", "No free plan matches." }
        };
    }
    rsx! {
        div {
            class: "loops-pick-list",
            role: if many { "group" } else { "radiogroup" },
            aria_label: "Plans",
            for choice in shown {
                {
                    let position = picked().iter().position(|id| *id == choice.plan_id);
                    let checked = position.is_some();
                    let id = choice.plan_id.clone();
                    rsx! {
                        button {
                            key: "{choice.plan_id}",
                            r#type: "button",
                            class: if checked { "loops-pick-row selected" } else { "loops-pick-row" },
                            role: if many { "checkbox" } else { "radio" },
                            aria_checked: "{checked}",
                            onclick: move |_| {
                                let mut list = picked();
                                if let Some(at) = list.iter().position(|p| *p == id) {
                                    list.remove(at);
                                } else if many {
                                    list.push(id.clone());
                                } else {
                                    list = vec![id.clone()];
                                }
                                picked.set(list);
                            },
                            span { class: "loops-pick-mark", aria_hidden: "true",
                                if let Some(at) = position {
                                    if many { "{at + 1}" } else { "\u{2713}" }
                                }
                            }
                            span { class: "loops-pick-text",
                                span { class: "loops-pick-title", "{choice.title}" }
                                span { class: "loops-pick-meta", "{choice.meta}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The settings: switches and pickers before the chain runs, a read-only summary while it does.
#[component]
fn Settings(settings: ChainSettingsView, chain_id: String, working: bool) -> Element {
    let chain = use_memo(use_reactive!(|chain_id| chain_id));
    let read_only = working;
    rsx! {
        div { class: "lq-settings",
            if read_only {
                div { class: "lq-summary-lines",
                    for line in settings.summary.iter() {
                        span { key: "{line}", "{line}" }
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
                            lq(chain, ChainInput::SetSkipOnFailure { skip: event.value() == "skip" });
                        },
                        option { value: "stop", selected: !settings.skip_on_failure, "Stop the whole stack" }
                        option { value: "skip", selected: settings.skip_on_failure, "Hold only the plans beneath it" }
                    }
                }
                label { class: "lq-setting",
                    span { class: "field-label", "Run with" }
                    select {
                        class: "select",
                        aria_label: "Agent",
                        disabled: !settings.editable,
                        onchange: move |event| lq(chain, ChainInput::SetDriver { driver: event.value() }),
                        for driver in settings.drivers.iter() {
                            option {
                                key: "{driver.id}",
                                value: "{driver.id}",
                                selected: driver.selected,
                                disabled: !driver.can_select,
                                "data-tip": driver.disabled_reason.clone().unwrap_or_default(),
                                "{driver.label}"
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
                            lq(chain, ChainInput::SetModel { model: (!model.is_empty()).then_some(model) });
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
                            lq(chain, ChainInput::SetEffort { effort: (!effort.is_empty()).then_some(effort) });
                        },
                    }
                }
                Checkbox {
                    label: "Stack each plan on its parent's branch",
                    checked: settings.stack,
                    enabled: settings.editable,
                    reason: settings.disabled_reason.clone(),
                    onchange: move |stack| lq(chain, ChainInput::SetStack { stack }),
                }
                Checkbox {
                    label: "Keep my order",
                    checked: settings.keep_order,
                    enabled: settings.editable,
                    reason: settings.disabled_reason.clone(),
                    onchange: move |keep| lq(chain, ChainInput::SetKeepOrder { keep }),
                }
                div { class: "caption",
                    "Off: the longest plans start first so slots don't sit idle. On: plans start in the order shown."
                }
                if let Some(reason) = &settings.disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_draws_every_cell_that_fits_and_counts_the_rest() {
        assert_eq!(strip_cells(0), (0, 0));
        assert_eq!(strip_cells(4), (4, 0));
        assert_eq!(strip_cells(STRIP_FIT), (STRIP_FIT, 0));
        assert_eq!(
            strip_cells(STRIP_FIT + 1),
            (STRIP_CAPPED, STRIP_FIT + 1 - STRIP_CAPPED)
        );
        assert_eq!(strip_cells(20), (STRIP_CAPPED, 13));
    }

    fn plan(title: &str, state: StackNodeState, kind: StackNodeKind) -> StackNodeView {
        StackNodeView {
            key: title.to_owned(),
            kind,
            plan_id: Some(format!("plan-{title}")),
            loop_id: Some(format!("loop-{title}")),
            title: title.to_owned(),
            state,
            status: "Running · task 2 of 4".to_owned(),
            tone: Tone::Active,
            progress: (state == StackNodeState::Running).then_some(0.5),
            relation: "from main".to_owned(),
            failure: (state == StackNodeState::Failed).then(|| "Tests failed".to_owned()),
            pr_label: Some("Draft PR #41".to_owned()),
            pr_url: None,
            run_id: Some("run".to_owned()),
            open_stack: None,
            can_stack_on: kind == StackNodeKind::Plan,
            can_move: state == StackNodeState::Queued,
            indent_parent: None,
            can_outdent: false,
            outdent_parent: None,
            can_remove: state == StackNodeState::Queued,
            can_retry: state == StackNodeState::Failed && kind == StackNodeKind::Plan,
            resume: None,
        }
    }

    fn row(
        depth: u32,
        last: bool,
        has_children: bool,
        item: StackTreeItemView,
    ) -> StackTreeRowView {
        StackTreeRowView {
            depth,
            last,
            rails: vec![true; depth as usize],
            has_children,
            item,
        }
    }

    fn panel() -> StackPanelView {
        use StackNodeKind::{Delegated, Plan};
        use StackNodeState::{Done, Failed, Held, Queued, Running};
        let slot = |parent: Option<&str>, open| {
            StackTreeItemView::AddSlot(StackAddSlotView {
                parent_plan_id: parent.map(str::to_owned),
                label: "Add a plan off main".to_owned(),
                open,
                enabled: true,
            })
        };
        let node = |title, state, kind| StackTreeItemView::Node(plan(title, state, kind));
        StackPanelView {
            stack_id: "chain:c".to_owned(),
            chain_id: Some("c".to_owned()),
            name: "Billing rework".to_owned(),
            group: StackGroup::NeedsYou,
            status_label: "Needs you".to_owned(),
            tone: Tone::Danger,
            status: "“Invoices” failed · 1 plan held".to_owned(),
            origin_label: None,
            counts: ot_app_core::StackCountsView {
                plans: 5,
                delegated: 1,
                running: 1,
                waiting: 0,
                queued: 2,
                held: 1,
                done: 1,
                failed: 2,
                label: "5 plans · 1 delegated · 1 running".to_owned(),
            },
            base_label: "main".to_owned(),
            rows: vec![
                row(0, false, true, node("Invoices", Failed, Plan)),
                row(1, true, false, node("Receipts", Held, Plan)),
                row(0, false, true, node("Ledger", Running, Plan)),
                row(1, false, false, node("Fixtures", Failed, Delegated)),
                row(1, false, false, node("Export", Queued, Plan)),
                row(1, true, false, slot(Some("plan-Ledger"), true)),
                row(0, false, false, node("Docs", Done, Plan)),
                row(0, true, false, slot(None, false)),
            ],
            rules: vec!["A failed plan holds only the plans beneath it.".to_owned()],
            settings: None,
            actions: vec![StackActionView {
                action: StackAction::Stop,
                label: "Stop stack".to_owned(),
                enabled: true,
                reason: None,
            }],
            key_hints: Vec::new(),
        }
    }

    fn render(view: LoopsView) {
        fn root(view: LoopsView) -> Element {
            rsx! {
                LoopDetailScreen { view }
            }
        }
        VirtualDom::new_with_props(
            |props: LoopDetailScreenProps| root(props.view),
            LoopDetailScreenProps { view },
        )
        .rebuild_in_place();
    }

    #[test]
    fn the_detail_builds_loading_gone_and_with_its_stack() {
        let view = LoopsView::default();
        assert!(!view.loaded);
        render(view.clone());
        let view = LoopsView {
            loaded: true,
            ..view
        };
        render(view.clone());
        render(LoopsView {
            panel: Some(panel()),
            ..view
        });
    }
}
