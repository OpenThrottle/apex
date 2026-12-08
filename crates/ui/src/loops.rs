//! The Loops screen (OT plan 01a25266): the sidebar's Loops view. A slots header ("2 of 3
//! slots"), the loops and chains at work as a lineage tree (a child sits under the loop that
//! delegated it), the chains being built, and a Recent section that starts collapsed. Everything
//! it shows and decides comes from `LoopsView`; the only state kept here is transient: what is
//! being dragged, which chains are folded, and the open plan picker.
//!
//! Every drag has a pointer-free path. A focused card moves with Alt+Up and Alt+Down (and the
//! arrow buttons) and goes with Delete (and the remove button); "Add plan" picks plans without a
//! drag; Start, Pause after this plan and Stop chain are buttons. A drop sends the same
//! `Intent::Loops` the keys and buttons do.

use dioxus::prelude::*;
use ot_app_core::{
    ChainCardState, ChainCardView, ChainInput, ChainPanelView, ChainPhase, ChainRowView,
    ChainSegmentView, ChainSettingsView, Intent, LoopActionView, LoopNodeView, LoopPlanChoiceView,
    LoopRowView, LoopStateView, LoopsInput, LoopsView, SettingsPage,
};

use crate::common::{
    Checkbox, Disclosure, Dot, Empty, Icon, Modal, Pill, Progress, open_url, send, tone,
};
use crate::composer::Picker;

const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";
const ICON_CHAIN: &str = "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1";
const ICON_UP: &str = "M12 19V5M5 12l7-7 7 7";
const ICON_DOWN: &str = "M12 5v14M5 12l7 7 7-7";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_CHECK: &str = "M5 12l5 5 9-10";
const ICON_DROP: &str = "M12 5v14M5 12h14";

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
    /// Plans appended to this chain.
    AddToChain { chain_id: String, name: String },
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
            Self::NewChain => "New chain".to_owned(),
            Self::AddToChain { name, .. } => format!("Add plans to {name}"),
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
            Self::NewChain => {
                Some("Run these plans one after another, in the order you pick them.".to_owned())
            }
            Self::AddToChain { .. } => None,
        }
    }

    const fn confirm(&self) -> &'static str {
        match self {
            Self::DelegatePlan { .. } => "Delegate loop",
            Self::DelegateChain { .. } => "Delegate chain",
            Self::NewChain => "Create chain",
            Self::AddToChain { .. } => "Add to chain",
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
            // The picker sends one add per plan, in the order picked; this is the first.
            Self::AddToChain { chain_id, .. } => LoopsInput::Chain {
                chain_id: chain_id.clone(),
                input: ChainInput::Add { plan_id: first },
            },
        })
    }
}

/// The open plan picker, shared by the rows and chains that open it.
#[derive(Clone, Copy)]
pub(crate) struct PickState(pub Signal<Option<PickPlans>>);

/// The Loops screen.
#[component]
pub(crate) fn LoopsScreen(view: LoopsView) -> Element {
    let drag = use_signal(|| None::<Drag>);
    use_context_provider(|| DragState(drag));
    let mut pick = use_signal(|| None::<PickPlans>);
    use_context_provider(|| PickState(pick));
    // The chains in the tree draw there; the rest (being built, or done) draw under Chains.
    let in_tree: Vec<String> = view
        .tree
        .iter()
        .filter_map(|node| match node {
            LoopNodeView::Chain { chain, .. } => Some(chain.chain_id.clone()),
            LoopNodeView::Loop { .. } => None,
        })
        .collect();
    let others: Vec<ChainPanelView> = view
        .chains
        .iter()
        .filter(|c| !in_tree.contains(&c.chain_id))
        .cloned()
        .collect();
    let recent_open = view.recent_open;
    rsx! {
        div { class: "screen loops", aria_label: "Loops",
            if !view.loaded {
                Empty { text: "Loading loops…" }
            } else {
                SlotsHeader { view: view.clone() }
                section { class: "loops-section", aria_label: "Active",
                    h3 { class: "loops-heading", "Active" }
                    if let Some(hint) = &view.empty_hint {
                        div { class: "loops-empty", "{hint}" }
                    } else {
                        div { class: "loops-tree", role: "tree", aria_label: "Loops and chains at work",
                            for node in view.tree.iter() {
                                match node {
                                    LoopNodeView::Loop { depth, row } => rsx! {
                                        LoopRow { key: "loop-{row.loop_id}", row: row.clone(), depth: *depth, tree: true }
                                    },
                                    LoopNodeView::Chain { depth, chain } => rsx! {
                                        ChainNode {
                                            key: "chain-{chain.chain_id}",
                                            chain: chain.clone(),
                                            depth: *depth,
                                            panel: view.chains.iter().find(|p| p.chain_id == chain.chain_id).cloned(),
                                        }
                                    },
                                }
                            }
                        }
                    }
                }
                section { class: "loops-section", aria_label: "Chains",
                    div { class: "loops-heading-row",
                        h3 { class: "loops-heading", "Chains" }
                        button {
                            class: "btn toolbar-btn",
                            disabled: !view.can_create,
                            onclick: move |_| pick.set(Some(PickPlans::NewChain)),
                            "New chain"
                        }
                    }
                    if others.is_empty() {
                        div { class: "loops-empty", "Every chain is at work above. A new chain runs plans one after another." }
                    } else {
                        div { class: "loops-chains",
                            for panel in others {
                                div { key: "{panel.chain_id}", class: "card pad loops-chain-card",
                                    ChainPanel { panel: panel.clone() }
                                }
                            }
                        }
                    }
                }
                section { class: "loops-section", aria_label: "Recent",
                    button {
                        class: "loops-recent-toggle",
                        aria_expanded: "{recent_open}",
                        onclick: move |_| loops(LoopsInput::ToggleRecent),
                        Disclosure { open: recent_open }
                        span { class: "loops-heading", "{view.recent_label}" }
                    }
                    if recent_open {
                        if view.recent.is_empty() {
                            div { class: "loops-empty", "No loop has finished yet." }
                        } else {
                            div { class: "loops-recent", role: "list",
                                for row in view.recent.iter() {
                                    LoopRow { key: "recent-{row.loop_id}", row: row.clone(), depth: 0, tree: false }
                                }
                            }
                        }
                    }
                }
            }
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

/// "2 of 3 slots" over one pip per slot, how many wait, and the keep-awake line.
#[component]
fn SlotsHeader(view: LoopsView) -> Element {
    let used = view.slots_used.min(view.slots_total);
    rsx! {
        div { class: "loops-slots",
            div { class: "loops-slots-main",
                div { class: "loops-pips", role: "img", aria_label: "{view.slots_label} in use",
                    for i in 0..view.slots_total {
                        span { key: "{i}", class: if i < used { "loops-pip on" } else { "loops-pip" } }
                    }
                }
                span { class: "loops-slots-label", "{view.slots_label}" }
                if let Some(waiting) = &view.waiting_label {
                    span { class: "loops-slots-waiting", "· {waiting}" }
                }
                button {
                    class: "link loops-slots-settings",
                    title: "How many loops may run at once",
                    onclick: move |_| send(Intent::OpenSettingsPage { page: SettingsPage::General }),
                    "Change"
                }
            }
            if let Some(line) = &view.keep_awake {
                div { class: "caption", "{line}" }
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
                button { class: "btn", onclick: move |_| loops(LoopsInput::CancelStop), "{confirm.cancel_label}" }
                if let Some(label) = &confirm.also_stop_children_label {
                    button {
                        class: "btn danger",
                        onclick: move |_| loops(LoopsInput::ConfirmStop { stop_children: true }),
                        "{label}"
                    }
                }
                button {
                    class: "btn danger",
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
    let has_menu = pick.is_some() || row.can_delete || !matches!(row.state, LoopStateView::Done);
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
                    span { class: "loop-row-note t-danger", "{reason}" }
                }
                span { class: "loop-row-settings", "{row.settings_label}" }
            }
            div { class: "loop-row-actions",
                if let Some(run_id) = row.run_id.clone() {
                    button {
                        class: "btn toolbar-btn",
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
                if has_menu {
                    div { class: "plan-row-menu",
                        button {
                            class: "icon-btn",
                            aria_haspopup: "menu",
                            aria_expanded: "{menu_open()}",
                            aria_label: "More for the loop of {row.title}",
                            title: "More",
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
                                        title: row.delegate.reason.clone().unwrap_or_default(),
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
                                        title: row.delegate.reason.clone().unwrap_or_default(),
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
                                        title: "Off: the loops and chains it delegates wait, paused, for you to start them",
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
                                if row.can_delete {
                                    button {
                                        role: "menuitem",
                                        class: "danger",
                                        title: "Its attempts stay; its children are unlinked",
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

/// A chain in the tree: its line, and its editor folded out under it.
#[component]
fn ChainNode(chain: ChainRowView, depth: u32, panel: Option<ChainPanelView>) -> Element {
    let mut open = use_signal(|| depth == 0);
    let level = depth + 1;
    let has_panel = panel.is_some();
    let is_open = open() && has_panel;
    rsx! {
        div {
            class: "loop-row chain",
            style: "--depth: {depth};",
            role: "treeitem",
            aria_level: "{level}",
            aria_expanded: "{is_open}",
            aria_label: "Chain {chain.name}, {chain.summary}",
            if depth > 0 {
                span { class: "loop-branch", aria_hidden: "true" }
            }
            Icon { d: ICON_CHAIN, class: "loop-chain-icon" }
            div { class: "loop-row-main",
                div { class: "loop-row-title-line",
                    button {
                        class: "loop-row-title",
                        aria_expanded: "{is_open}",
                        disabled: !has_panel,
                        onclick: move |_| open.toggle(),
                        "{chain.name}"
                    }
                    if let Some(label) = chain.status_label.clone() {
                        Pill { label, tone: chain.tone }
                    }
                    if let Some(origin) = &chain.origin_label {
                        span { class: "loop-row-tag", "{origin}" }
                    }
                }
                div { class: "loop-row-status", span { "{chain.summary}" } }
            }
            div { class: "loop-row-actions",
                if panel.is_some() {
                    button {
                        class: "icon-btn",
                        aria_label: if is_open { "Hide the chain's plans" } else { "Show the chain's plans" },
                        title: if is_open { "Hide plans" } else { "Show plans" },
                        onclick: move |_| open.toggle(),
                        Disclosure { open: is_open }
                    }
                }
            }
        }
        if is_open {
            if let Some(panel) = panel.clone() {
                div { class: "loops-chain-fold", style: "--depth: {depth};",
                    ChainPanel { panel }
                }
            }
        }
    }
}

/// Pick plans: one (a delegated loop) or several in order (a chain, or plans added to one).
#[component]
fn PlanPicker(
    what: PickPlans,
    choices: Vec<LoopPlanChoiceView>,
    onclose: EventHandler<()>,
) -> Element {
    let mut picked = use_signal(Vec::<String>::new);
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
            let ids = picked();
            if let PickPlans::AddToChain { chain_id, .. } = &what {
                for plan_id in ids {
                    loops(LoopsInput::Chain {
                        chain_id: chain_id.clone(),
                        input: ChainInput::Add { plan_id },
                    });
                }
            } else if let Some(input) = what.input(&name(), ids) {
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
                button { class: "btn", onclick: move |_| onclose.call(()), "Cancel" }
                button {
                    class: "btn primary",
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
                if choices.is_empty() {
                    div { class: "loops-empty",
                        "No plan is free. A plan with an active loop, or one held in a chain, cannot start another."
                    }
                } else if shown.is_empty() {
                    div { class: "loops-empty", "No free plan matches." }
                } else {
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
                if many && !picked().is_empty() {
                    div { class: "caption", "They run in the order picked; the numbers show it." }
                }
            }
        }
    }
}

/// One chain's editor.
#[component]
fn ChainPanel(panel: ChainPanelView) -> Element {
    let mut drag = use_context::<DragState>().0;
    let chain_id = panel.chain_id.clone();
    let chain = use_memo(use_reactive!(|chain_id| chain_id));
    let status = panel.status_label.clone();
    let working = matches!(panel.phase, ChainPhase::Running | ChainPhase::Pausing);
    let can_add = panel.can_add;
    let pick = try_use_context::<PickState>().map(|p| p.0);
    let stop = move |()| {
        loops(LoopsInput::RequestStopChain { chain_id: chain() });
    };
    rsx! {
        section { class: "lq-chain", aria_label: "{panel.name}",
            div { class: "lq-chain-head",
                span { class: "lq-chain-name", "{panel.name}" }
                if let Some(label) = status {
                    Pill { label, tone: panel.tone }
                }
            }
            div { class: "lq-chain",
                if panel.plan_count > 0 {
                    div { class: "lq-summary",
                        span { class: "lq-summary-text", "{panel.summary}" }
                    }
                    Segments { segments: panel.segments.clone() }
                }
                div { class: "lq-stack", role: "list", aria_label: "Plans in {panel.name}",
                    div { class: "lq-base",
                        span { class: "lq-base-dot", aria_hidden: "true" }
                        span { "{panel.base_label}" }
                    }
                    for card in panel.cards.iter() {
                        Card { key: "{card.plan_id}", card: card.clone(), chain_id: panel.chain_id.clone() }
                    }
                    div { class: "lq-item",
                        div { class: "lq-rail-gap" }
                    button {
                        class: if drag().is_some() { "lq-drop active" } else { "lq-drop" },
                        disabled: !can_add || pick.is_none(),
                        onclick: {
                            let name = panel.name.clone();
                            move |_| {
                                if let Some(mut pick) = pick {
                                    pick.set(Some(PickPlans::AddToChain { chain_id: chain(), name: name.clone() }));
                                }
                            }
                        },
                        ondragover: move |event| {
                            if matches!(drag(), Some(Drag::Card(_))) {
                                event.prevent_default();
                            }
                        },
                        ondrop: move |event| {
                            event.prevent_default();
                            if let Some(Drag::Card(plan_id)) = drag() {
                                lq(chain, ChainInput::Move { plan_id, before: None });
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
                if panel.can_clear_finished || panel.can_delete {
                    div { class: "lq-tools",
                        if panel.can_clear_finished {
                            button {
                                class: "btn toolbar-btn",
                                onclick: move |_| lq(chain, ChainInput::ClearFinished),
                                "Clear finished"
                            }
                        }
                        if panel.can_delete {
                            button {
                                class: "btn toolbar-btn danger",
                                title: "Its loops and their attempts stay",
                                onclick: move |_| loops(LoopsInput::DeleteChain { chain_id: chain() }),
                                "Delete chain"
                            }
                        }
                    }
                }
                Settings { settings: panel.settings.clone(), chain_id: panel.chain_id.clone(), working }
                div { class: "lq-actions",
                    if working {
                        if panel.phase == ChainPhase::Pausing {
                            Action { action: panel.start.clone(), primary: false, danger: false, onpress: move |()| lq(chain, ChainInput::Start) }
                        } else {
                            Action { action: panel.pause.clone(), primary: false, danger: false, onpress: move |()| lq(chain, ChainInput::Pause) }
                        }
                        Action { action: panel.stop.clone(), primary: false, danger: true, onpress: stop }
                    } else if panel.phase == ChainPhase::Paused {
                        Action { action: panel.start.clone(), primary: true, danger: false, onpress: move |()| lq(chain, ChainInput::Start) }
                        Action { action: panel.stop.clone(), primary: false, danger: true, onpress: stop }
                    } else {
                        Action { action: panel.start.clone(), primary: true, danger: false, onpress: move |()| lq(chain, ChainInput::Start) }
                    }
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
fn Segments(segments: Vec<ChainSegmentView>) -> Element {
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

const fn segment_class(state: ChainCardState) -> &'static str {
    match state {
        ChainCardState::Done => "done",
        ChainCardState::Running => "running",
        ChainCardState::Failed => "failed",
        ChainCardState::Skipped => "skipped",
        ChainCardState::Queued => "queued",
    }
}

/// One plan in the stack: its number on the rail, then the card. A queued card drags, and moves
/// and goes from the keyboard.
#[component]
fn Card(card: ChainCardView, chain_id: String) -> Element {
    let mut drag = use_context::<DragState>().0;
    let chain = use_memo(use_reactive!(|chain_id| chain_id));
    let id = card.plan_id.clone();
    let class = format!("lq-card {}", segment_class(card.state));
    let tone_class = tone(card.tone);
    let node_class = format!("lq-node {}", segment_class(card.state));
    rsx! {
        div { class: "lq-item", role: "listitem",
            div { class: "lq-rail",
                span { class: "{node_class}",
                    if card.state == ChainCardState::Done {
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
                        if reorderable && let Some(Drag::Card(plan_id)) = drag() {
                            lq(chain, ChainInput::Move { plan_id, before: Some(id.clone()) });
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
                                lq(chain, ChainInput::MoveUp { plan_id: id.clone() });
                            }
                            Key::ArrowDown if alt && down => {
                                event.prevent_default();
                                lq(chain, ChainInput::MoveDown { plan_id: id.clone() });
                            }
                            Key::Delete | Key::Backspace if remove => {
                                event.prevent_default();
                                lq(chain, ChainInput::Remove { plan_id: id.clone() });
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
                        if card.state == ChainCardState::Running && card.run_id.is_some() {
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
                                move |_| lq(chain, ChainInput::MoveUp { plan_id: id.clone() })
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
                                move |_| lq(chain, ChainInput::MoveDown { plan_id: id.clone() })
                            },
                            Icon { d: ICON_DOWN }
                        }
                        button {
                            class: "icon-btn",
                            aria_label: "Remove {card.title} from the chain",
                            title: "Remove (Delete)",
                            onclick: {
                                let id = id.clone();
                                move |_| lq(chain, ChainInput::Remove { plan_id: id.clone() })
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
                                move |_| lq(chain, ChainInput::Retry { plan_id: id.clone() })
                            },
                            "Retry"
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
                        option { value: "stop", selected: !settings.skip_on_failure, "Stop the chain" }
                        option { value: "skip", selected: settings.skip_on_failure, "Skip the plan and go on" }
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
                                title: driver.disabled_reason.clone().unwrap_or_default(),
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
                    label: "Stack each plan on the one before",
                    checked: settings.stack,
                    enabled: settings.editable,
                    reason: settings.disabled_reason.clone(),
                    onchange: move |stack| lq(chain, ChainInput::SetStack { stack }),
                }
                if let Some(reason) = &settings.disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
        }
    }
}
