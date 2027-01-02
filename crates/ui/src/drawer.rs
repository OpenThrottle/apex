//! The session drawer (OT plan 180bae08): the chat's environment, session, context, cost and
//! activity as quiet labelled rows. Every string arrives formatted in the `DrawerView`; this file
//! only draws.

use dioxus::prelude::*;
use ot_app_core::conversation::WakeOnPrView;
use ot_app_core::dev_servers::DEV_SERVERS_TITLE;
use ot_app_core::drawer::{
    ActivityView, ChildAgentRowView, ContextView, CostView, DrawerView, EnvironmentRow, SessionView,
};
use ot_app_core::host_stats::MachineStatsView;
use ot_app_core::{
    ActionRunRowView, ActionRunState, CopyActionView, Intent, ThreadDetailsMenuView,
    ThreadPropertiesView, Tone,
};

use crate::common::{Banner, Dot, Icon, send};
use crate::open_in_tab::tab_attr;
use crate::properties::{Properties, PropertyRows};
use crate::settings_rows::PlainRow;

const ICON_BRANCH: &str = "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_SHOW_IN_DETAILS: &str = "M4 6h16M4 12h10M4 18h13";

/// The drawer's sections, in a column. `sheet` adds a title bar with a close button; `copy` are the
/// chat's "Copy …" actions, drawn as a first section when there are any.
#[component]
pub fn Drawer(view: DrawerView, sheet: bool, copy: Vec<CopyActionView>) -> Element {
    rsx! {
        div { class: "drawer-body",
            if sheet {
                div { class: "drawer-head",
                    h2 { class: "h2", "Session details" }
                    button {
                        class: "icon-btn",
                        aria_label: "Hide session details",
                        "data-tip": "Hide session details",
                        onclick: move |_| send(Intent::ToggleChatDrawer),
                        Icon { d: ICON_CLOSE }
                    }
                }
            }
            if !copy.is_empty() {
                Section { title: "Share",
                    div { class: "drawer-copy",
                        for action in copy.iter().cloned() {
                            button {
                                key: "{action.label}",
                                class: "btn",
                                "data-slot": "button",
                                "data-tip": "{action.text}",
                                onclick: move |_| crate::common::copy(&action.text, &action.toast_label),
                                "{action.label}"
                            }
                        }
                    }
                }
            }
            if let Some(properties) = &view.properties {
                ThreadProperties { properties: properties.clone() }
            }
            if let Some(agents) = &view.agents {
                Agents { rows: agents.clone() }
            }
            if let Some(machine) = &view.machine {
                Machine { machine: machine.clone() }
            }
            if let Some(properties) = &view.properties {
                if !properties.keys.is_empty() {
                    Properties { title: "Keys", rows: properties.keys.clone() }
                }
            }
            if let Some(rows) = &view.environment {
                Environment { rows: rows.clone() }
            }
            // The properties' Agent and Access rows say what the session section does.
            if view.properties.is_none() && let Some(session) = &view.session {
                Session { session: session.clone() }
            }
            if let Some(context) = &view.context {
                Context { context: context.clone() }
            }
            if let Some(cost) = &view.cost {
                Cost { cost: cost.clone() }
            }
            if let Some(activity) = &view.activity {
                Activity { activity: activity.clone() }
            }
            if let Some(rows) = &view.actions {
                Actions { rows: rows.clone() }
            }
        }
    }
}

/// The properties column's top: the thread's properties, its branch, the work in OpenThrottle and
/// the changed files, each file opening the changes at it. Every string is app-core's.
#[component]
fn ThreadProperties(properties: ThreadPropertiesView) -> Element {
    rsx! {
        div { class: "drawer-section thread-props",
            div { class: "props-head",
                h2 { class: "props-title", "Properties" }
                ShowInDetails { menu: properties.menu.clone() }
            }
            PropertyRows { label: "Properties", rows: properties.rows.clone() }
            if let Some(warning) = &properties.warning {
                Banner { text: warning.clone(), tone: Tone::Warning }
            }
            if let Some(branch) = &properties.branch {
                {
                    let copy = branch.copy.clone();
                    rsx! {
                        div { class: "props-branch",
                            span { class: "drawer-branch", title: "{branch.branch}",
                                Icon { d: ICON_BRANCH }
                                span { class: "props-branch-name", "{branch.branch}" }
                            }
                            button {
                                class: "link",
                                onclick: {
                                    let intent = copy.intent.clone();
                                    move |_| send(intent.clone())
                                },
                                "{copy.label}"
                            }
                        }
                    }
                }
            }
        }
        if !properties.dev_servers.is_empty() {
            Section { title: DEV_SERVERS_TITLE,
                for server in properties.dev_servers.iter().cloned() {
                    {
                        let intent = server.open.intent.clone();
                        let stop = server.stop.clone();
                        let stop_tip = stop
                            .disabled_reason
                            .clone()
                            .or_else(|| stop.tooltip.clone())
                            .unwrap_or_default();
                        rsx! {
                            div { key: "{server.url}", class: "dev-server",
                                div { class: "dev-server-text",
                                    span { class: "dev-server-url mono", title: "{server.url}", "{server.url}" }
                                    span { class: "dev-server-source caption", title: "{server.source}", "{server.source}" }
                                }
                                button {
                                    class: "link dev-server-open",
                                    aria_label: "Open {server.url} in the browser pane",
                                    onclick: move |_| send(intent.clone()),
                                    "{server.open.label}"
                                }
                                if let Some(forward) = server.forward.clone() {
                                    button {
                                        class: "link dev-server-forward",
                                        "data-tip": "{forward.tooltip.clone().unwrap_or_default()}",
                                        aria_label: "{forward.label} {server.url}",
                                        onclick: {
                                            let intent = forward.intent.clone();
                                            move |_| send(intent.clone())
                                        },
                                        "{forward.label}"
                                    }
                                }
                                button {
                                    class: "link dev-server-stop",
                                    disabled: !stop.enabled(),
                                    "data-tip": "{stop_tip}",
                                    aria_label: "{stop_tip}",
                                    onclick: {
                                        let intent = stop.intent.clone();
                                        move |_| send(intent.clone())
                                    },
                                    "{stop.label}"
                                }
                            }
                        }
                    }
                }
            }
        }
        if !properties.work.is_empty() {
            div { class: "drawer-section thread-props",
                Properties { title: "Work in OpenThrottle", rows: properties.work.clone() }
                if let Some(wake) = &properties.wake_on_pr {
                    WakeOnPr { wake: wake.clone() }
                }
            }
        }
        if !properties.files.is_empty() {
            Section { title: "Changed files",
                for file in properties.files.iter().cloned() {
                    {
                        let intent = file.intent.clone();
                        rsx! {
                            button {
                                key: "{file.path}",
                                class: "changed-file",
                                "data-tip": "Review {file.path}",
                                onclick: move |_| send(intent.clone()),
                                span { class: "changed-file-path mono", "{file.path}" }
                                span { class: "diff-add", "+{file.additions}" }
                                span { class: "diff-del", "\u{2212}{file.deletions}" }
                            }
                        }
                    }
                }
                if let Some(review) = &properties.review {
                    {
                        let intent = review.intent.clone();
                        rsx! {
                            button {
                                class: "link changed-file-review",
                                onclick: move |_| send(intent.clone()),
                                "{review.label}"
                            }
                        }
                    }
                }
            }
        }
        if !properties.allowed.is_empty() {
            Section { title: "Allowed in this thread",
                for rule in properties.allowed.iter().cloned() {
                    {
                        let intent = rule.revoke.intent.clone();
                        rsx! {
                            div { key: "{rule.rule_id}", class: "allowed-rule",
                                span { class: "allowed-rule-label mono", title: "{rule.label}", "{rule.label}" }
                                button {
                                    class: "link",
                                    aria_label: "Revoke {rule.label}",
                                    onclick: move |_| send(intent.clone()),
                                    "{rule.revoke.label}"
                                }
                            }
                        }
                    }
                }
            }
        }
        if !properties.secrets.is_empty() {
            Section { title: "Secrets in this thread",
                for file in properties.secrets.iter().cloned() {
                    {
                        let intent = file.remove.intent.clone();
                        rsx! {
                            div { key: "{file.secret_id}", class: "allowed-rule secret-file",
                                span { class: "allowed-rule-label mono", title: "{file.name}", "{file.name}" }
                                span { class: "caption secret-file-left", "{file.left}" }
                                button {
                                    class: "link",
                                    aria_label: "Remove {file.name}",
                                    "data-tip": "Delete its file now",
                                    onclick: move |_| send(intent.clone()),
                                    "{file.remove.label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The thread's "Wake on PR activity" switch, under its pull requests.
#[component]
fn WakeOnPr(wake: WakeOnPrView) -> Element {
    rsx! {
        div { class: "wake-on-pr",
            PlainRow {
                id: "wake-on-pr",
                label: wake.label.clone(),
                description: wake.description.clone(),
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    "data-action": "wake-on-pr",
                    checked: wake.on,
                    disabled: !wake.can_toggle,
                    "data-tip": wake.disabled_reason.clone(),
                    aria_checked: if wake.on { "true" } else { "false" },
                    aria_labelledby: "wake-on-pr-title",
                    aria_describedby: "wake-on-pr-desc",
                    onchange: move |event| send(Intent::SetWakeOnPr { on: event.checked() }),
                }
            }
        }
    }
}

/// The header's "Show in details" menu: a check per row and section of the column, then Reset to
/// default. A tick applies at once and keeps the menu open, as Row details does.
#[component]
fn ShowInDetails(menu: ThreadDetailsMenuView) -> Element {
    let mut open = use_signal(|| false);
    let class = if menu.can_reset {
        "icon-btn props-menu-btn active"
    } else {
        "icon-btn props-menu-btn"
    };
    rsx! {
        div { class: "plans-sort props-menu",
            button {
                class,
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_label: "Show in details",
                "data-tip": "Show in details",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_SHOW_IN_DETAILS }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu chat-tool-menu props-details-menu",
                    role: "menu",
                    aria_label: "Show in details",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            open.set(false);
                        }
                    },
                    div { class: "menu-heading", "Show in details" }
                    for option in menu.options.iter() {
                        button {
                            key: "{option.label}",
                            role: "menuitemcheckbox",
                            aria_checked: "{option.on}",
                            onclick: {
                                let (detail, on) = (option.detail, !option.on);
                                move |_| send(Intent::SetThreadDetail { detail, on })
                            },
                            span { class: "menu-label", "{option.label}" }
                            if option.on {
                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                            }
                        }
                    }
                    button {
                        class: "props-details-reset",
                        role: "menuitem",
                        disabled: !menu.can_reset,
                        onclick: move |_| send(Intent::ResetThreadDetails),
                        span { class: "menu-label", "Reset to default" }
                    }
                }
            }
        }
    }
}

/// The chats this chat's agent delegated (plan 01a2344c), each shown beside this thread.
#[component]
fn Agents(rows: Vec<ChildAgentRowView>) -> Element {
    rsx! {
        Section { title: "Sub-agents",
            for row in rows.iter().cloned() {
                button {
                    key: "{row.chat_id}",
                    class: "drawer-agent",
                    "data-tip": "Show {row.title} beside this thread",
                    "data-tab": tab_attr(&crate::chat::beside_intent(&row.chat_id)),
                    onclick: move |_| send(crate::chat::beside_intent(&row.chat_id)),
                    div { class: "drawer-row",
                        span { class: "drawer-label strong drawer-agent-title", "{row.title}" }
                        span { class: "drawer-value drawer-call",
                            Dot { tone: row.tone, active: row.state_label == "Running" }
                            "{row.state_label}"
                        }
                    }
                    div { class: "drawer-path", "{row.detail}" }
                    if let Some(outcome) = &row.outcome {
                        div { class: "caption", "{outcome}" }
                    }
                }
            }
        }
    }
}

/// The repository's project actions with where each stands in this thread's checkout (plan
/// 69db36ec). Run starts one in a terminal; on a running one it shows its terminal.
#[component]
fn Actions(rows: Vec<ActionRunRowView>) -> Element {
    rsx! {
        Section { title: "Actions",
            for row in rows.iter().cloned() {
                {
                    let id = row.action_id.clone();
                    let running = row.state == ActionRunState::Running;
                    rsx! {
                        div { key: "{row.action_id}", class: "drawer-action",
                            div { class: "drawer-action-main",
                                div { class: "drawer-row",
                                    span { class: "drawer-label strong drawer-agent-title", "{row.name}" }
                                    if let Some(shared) = &row.shared_label {
                                        span { class: "drawer-tag", "{shared}" }
                                    }
                                    if let Some(hint) = &row.shortcut_hint {
                                        kbd { class: "keys", "{hint}" }
                                    }
                                }
                                div { class: "drawer-path", title: "{row.command}", "{row.command}" }
                                if let Some(approval) = &row.approval_label {
                                    div { class: "caption", "{approval}" }
                                }
                                if let Some(label) = &row.state_label {
                                    div { class: "drawer-call",
                                        Dot { tone: row.tone, active: running }
                                        span { "{label}" }
                                    }
                                }
                                if !row.can_run && let Some(reason) = &row.run_disabled_reason {
                                    div { class: "caption", "{reason}" }
                                }
                            }
                            if let Some(open) = row.preview.clone() {
                                button {
                                    class: "link drawer-action-open",
                                    "data-tip": open.tooltip.clone().unwrap_or_default(),
                                    aria_label: open.tooltip.clone().unwrap_or_default(),
                                    onclick: move |_| send(open.intent.clone()),
                                    "{open.label}"
                                }
                            }
                            button {
                                class: "btn",
                                "data-slot": "button",
                                disabled: !row.can_run,
                                "data-tip": row.run_disabled_reason.clone().unwrap_or_default(),
                                onclick: move |_| send(Intent::RunAction { action_id: id.clone() }),
                                if running { "Show" } else { "Run" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The machine the thread runs on: CPU, memory, load and disks.
#[component]
fn Machine(machine: MachineStatsView) -> Element {
    rsx! {
        section { class: "drawer-section",
            h3 { class: "drawer-heading", "{machine.title}" }
            for row in machine.rows.iter() {
                div { key: "{row.label}", class: "drawer-row",
                    span { class: "drawer-label", "{row.label}" }
                    span { class: "drawer-value drawer-call",
                        if row.tone != Tone::Neutral {
                            Dot { tone: row.tone, active: false }
                        }
                        "{row.value}"
                    }
                }
            }
            for disk in machine.disks.iter() {
                div { key: "{disk.mount_point}", class: "drawer-target",
                    div { class: "drawer-path", title: "{disk.mount_point}", "{disk.mount_point}" }
                    div { "{disk.value}" }
                    if let Some(holds) = &disk.holds {
                        div { class: "caption", "{holds}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Section(title: &'static str, children: Element) -> Element {
    rsx! {
        section { class: "drawer-section",
            h3 { class: "drawer-heading", "{title}" }
            {children}
        }
    }
}

#[component]
fn Row(label: String, value: String) -> Element {
    rsx! {
        div { class: "drawer-row",
            span { class: "drawer-label", "{label}" }
            span { class: "drawer-value", "{value}" }
        }
    }
}

#[component]
fn Environment(rows: Vec<EnvironmentRow>) -> Element {
    rsx! {
        Section { title: "Environment",
            for (n, row) in rows.iter().enumerate() {
                div { key: "{n}", class: "drawer-target",
                    div { class: "drawer-target-head",
                        span { class: "drawer-target-name", "{row.name}" }
                        span { class: "drawer-tag", "{row.kind_label}" }
                        if row.is_working_directory {
                            span { class: "drawer-tag active", title: "Working directory", "cwd" }
                        }
                    }
                    div { class: "drawer-path", title: "{row.path}", "{row.path}" }
                    if let Some(branch) = &row.branch {
                        div { class: "drawer-branch",
                            Icon { d: ICON_BRANCH }
                            span { "{branch}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Session(session: SessionView) -> Element {
    rsx! {
        Section { title: "Session",
            Row { label: "Driver", value: session.driver.clone() }
            Row { label: "Model", value: session.model.clone() }
            if let Some(effort) = &session.effort {
                Row { label: "Effort", value: effort.clone() }
            }
            Row { label: "Access", value: session.access.clone() }
            if let Some(warning) = &session.warning {
                Banner { text: warning.clone(), tone: Tone::Warning }
            }
        }
    }
}

#[component]
fn Context(context: ContextView) -> Element {
    rsx! {
        Section { title: "Context",
            if context.percent_label.is_some() || context.amount_label.is_some() {
                div { class: "drawer-row",
                    span { class: "drawer-label strong",
                        "{context.percent_label.clone().unwrap_or_default()}"
                    }
                    span { class: "drawer-value",
                        "{context.amount_label.clone().unwrap_or_default()}"
                    }
                }
            }
            if let Some(fraction) = context.fraction {
                div {
                    class: "drawer-bar",
                    role: "progressbar",
                    aria_valuemin: "0",
                    aria_valuemax: "100",
                    aria_valuenow: "{fraction * 100.0}",
                    div { class: "drawer-bar-fill", width: "{fraction.clamp(0.0, 1.0) * 100.0}%" }
                }
            }
            for row in context.rows.iter() {
                Row { key: "{row.label}", label: row.label.clone(), value: row.value.clone() }
            }
        }
    }
}

#[component]
fn Cost(cost: CostView) -> Element {
    rsx! {
        Section { title: "Cost",
            if let Some(last) = &cost.last_turn {
                Row { label: "Last turn", value: last.clone() }
            }
            if let Some(total) = &cost.total {
                Row { label: "This thread", value: total.clone() }
            }
        }
    }
}

#[component]
fn Activity(activity: ActivityView) -> Element {
    rsx! {
        Section { title: "Activity",
            for (n, call) in activity.in_flight.iter().enumerate() {
                div { key: "{n}", class: "drawer-row",
                    span { class: "drawer-label drawer-call",
                        Dot { tone: Tone::Active, active: true }
                        span { class: "drawer-call-name", "{call.name}" }
                    }
                    span { class: "drawer-value", "{call.elapsed_label}" }
                }
            }
            if activity.running && activity.in_flight.is_empty() {
                div { class: "drawer-note",
                    Dot { tone: Tone::Active, active: true }
                    "Working"
                }
            }
            if let Some(label) = &activity.finished_label {
                div { class: "drawer-note", "{label}" }
            }
            if let Some(label) = &activity.queued_label {
                div { class: "drawer-note", "{label}" }
            }
        }
    }
}

/// The drawer as a sheet over a narrow window: a backdrop that closes it, then the panel.
#[component]
pub fn DrawerSheet(view: DrawerView, copy: Vec<CopyActionView>) -> Element {
    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| send(Intent::ToggleChatDrawer) }
        aside { class: "drawer sheet", "data-slot": "details", role: "dialog", aria_label: "Session details",
            Drawer { view, sheet: true, copy }
        }
    }
}
