//! One automation's detail (artboard 2): the breadcrumb header rides in the shell's route toolbar;
//! here are the title block, the Runs / Prompt / Worktrees / Saved state tabs, and the inspector with the
//! Enabled switch and the Next runs, Where it runs, Agent and Options sections. Every label, flag
//! and reason comes from the model; nothing here decides anything.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationDetailInput, AutomationDetailTab, AutomationDetailView,
    AutomationDetailWorktreeRowView, AutomationPromptView, AutomationRunsWarningView,
    AutomationSavedKeyView, AutomationSavedStateView, AutomationWorktreesTabView, Intent,
    SavedStateInput, Tone, ToolbarActionView,
};

use crate::automation_runs::RunsTable;
use crate::automations::{EmptyState, ICON_CLOCK, RowMenu};
use crate::chat::PromptText;
use crate::chat_list::open_chat;
use crate::command_run::CommandRunScreen;
use crate::common::{Dot, Empty, Modal, Pill, Switch, send, tone};
use crate::file_icon::FileIcon;
use crate::inspector::DetailLayout;
use crate::popover_list::UnderlineTabs;
use crate::properties::{Properties, PropertyRows};
use crate::shell::ScreenBanner;

#[component]
pub fn AutomationDetailScreen(view: AutomationDetailView) -> Element {
    if let Some(run) = view.run.clone() {
        return rsx! { CommandRunScreen { key: "{run.run_id}", view: run } };
    }
    if view.not_found {
        return rsx! { Empty { text: "This automation no longer exists." } };
    }
    let tab_labels: Vec<String> = view.tabs.iter().map(|t| t.label.clone()).collect();
    rsx! {
        DetailLayout {
            open: view.inspector_open,
            dock: rsx! {},
            inspector: rsx! {
                Inspector { view: view.clone() }
            },
            div { class: "screen sched-detail",
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                Header { view: view.clone() }
                UnderlineTabs {
                    label: "Automation sections",
                    tabs: view.tabs.clone(),
                    onpick: move |index: usize| {
                        // The tabs shown are a subset of ALL: Deliveries is a webhook's only, and
                        // Saved state is there while there is some.
                        if let Some(tab) = tab_labels
                            .get(index)
                            .and_then(|label| AutomationDetailTab::of_label(label))
                        {
                            send(Intent::AutomationDetail {
                                input: AutomationDetailInput::SetTab { tab },
                            });
                        }
                    },
                }
                match view.tab {
                    AutomationDetailTab::Runs => rsx! {
                        RunsTab { view: view.clone() }
                    },
                    AutomationDetailTab::Prompt => rsx! {
                        PromptTab { tab: view.prompt_tab.clone() }
                    },
                    AutomationDetailTab::Worktrees => rsx! {
                        WorktreesTab { tab: view.worktrees_tab.clone() }
                    },
                    AutomationDetailTab::Deliveries => rsx! {
                        if let Some(tab) = view.deliveries_tab.clone() {
                            crate::automation_webhook::DeliveriesTab { tab }
                        }
                    },
                    AutomationDetailTab::SavedState => rsx! {
                        if let Some(tab) = view.saved_state_tab.clone() {
                            SavedStateTab { tab }
                        }
                    },
                }
            }
        }
        if view.confirming_delete {
            Modal {
                title: "Delete automation",
                small: true,
                onclose: move |()| send(Intent::CancelDeleteAutomation),
                footer: rsx! {
                    button { class: "btn", "data-slot": "button", onclick: move |_| send(Intent::CancelDeleteAutomation), "Cancel" }
                    button { class: "btn danger", "data-slot": "button", onclick: move |_| send(Intent::ConfirmDeleteAutomation), "Delete" }
                },
                p { class: "para", "{view.delete_confirm_message}" }
            }
        }
    }
}

/// The title with its next-run pill, the meta line, the approval banner (Read the prompt, Approve,
/// Delete) while an agent-made automation waits, and the notes a v1 import leaves.
#[component]
fn Header(view: AutomationDetailView) -> Element {
    let pill = view.next_run_pill.clone();
    rsx! {
        section { class: "plan-head sched-detail-head",
            div { class: "title-row",
                h2 { class: "h2 plan-title", title: "{view.name}", "{view.name}" }
                if !pill.text.is_empty() {
                    Pill { label: pill.text.clone(), tone: pill.tone }
                }
                if view.working || view.loading {
                    span { class: "spinner", "Working…" }
                }
            }
            if !view.meta.is_empty() {
                div { class: "plan-meta", "{view.meta.join(\" · \")}" }
            }
            if let Some(banner) = view.approval_banner.clone() {
                RunsWarning { warning: banner }
            }
            if let Some(warning) = view.watch_warning.clone() {
                RunsWarning { warning }
            }
            if let Some(note) = &view.waiting_note {
                div { class: "caption sched-waiting", role: "status", "{note}" }
            }
            if let Some(note) = &view.read_only_note {
                ScreenBanner { banner: Some(note.clone()), tone: Tone::Neutral }
            }
            if let Some(note) = &view.imported_note {
                ScreenBanner { banner: Some(note.clone()), tone: ot_app_core::Tone::Warning }
            }
            if let Some(cron) = &view.imported_cron {
                div { class: "muted mono", "Original cron: {cron}" }
            }
        }
    }
}

/// The Runs tab: the blocked-tool-calls warning with the refused commands, then the runs as a table. A row with a thread
/// opens it.
#[component]
fn RunsTab(view: AutomationDetailView) -> Element {
    rsx! {
        if let Some(warning) = view.runs_warning.clone() {
            RunsWarning { warning }
        }
        if view.runs.is_empty() {
            if let Some(empty) = view.runs_empty.clone() {
                EmptyState {
                    icon: Some(ICON_CLOCK),
                    title: empty.title.clone(),
                    message: empty.message.clone(),
                    actions: empty.action.into_iter().collect::<Vec<_>>(),
                    heading_level: 3_u8,
                }
            } else if let Some(message) = &view.runs_empty_message {
                Empty { text: message.clone() }
            }
        } else {
            RunsTable { runs: view.runs.clone() }
        }
        if view.runs_loading {
            div { class: "spinner", "Loading runs…" }
        }
        if view.has_more_runs {
            div { class: "list-footer",
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !view.can_load_more_runs,
                    onclick: move |_| send(Intent::LoadMoreAutomationRuns),
                    "Load more"
                }
            }
        }
    }
}

#[component]
fn RunsWarning(warning: AutomationRunsWarningView) -> Element {
    rsx! {
        div {
            class: if warning.command.is_some() { "sched-warning full {tone(warning.tone)}" } else { "sched-warning {tone(warning.tone)}" },
            role: "status",
            div { class: "sched-warning-text",
                div { class: "sched-warning-title", "{warning.title}" }
                div { class: "caption", "{warning.message}" }
                if let Some(command) = &warning.command {
                    pre { class: "sched-command selectable", "{command}" }
                }
                if !warning.rows.is_empty() {
                    PropertyRows { label: "What it runs", rows: warning.rows.clone() }
                }
                if let Some(note) = &warning.note {
                    div { class: "caption", "{note}" }
                }
            }
            div { class: "sched-warning-actions",
                for (at , action) in warning.actions.iter().enumerate() {
                    button {
                        key: "{at}",
                        // Approve is the way forward on the approval banner.
                        class: if action.intent == Intent::ApproveAutomation { "btn primary" } else { "btn" },
                        "data-slot": "button",
                        disabled: !action.enabled(),
                        "data-tip": action.disabled_reason.clone().unwrap_or_default(),
                        onclick: {
                            let intent = action.intent.clone();
                            move |_| send(intent.clone())
                        },
                        "{action.label}"
                    }
                }
            }
        }
    }
}

/// The Prompt tab: the prompt as a run sends it, read-only, with Copy and Edit prompt over it, then
/// the files it mentions (none: no section).
#[component]
fn PromptTab(tab: AutomationPromptView) -> Element {
    rsx! {
        section { class: "sched-prompt", aria_label: "{tab.title}",
            div { class: "sched-prompt-head",
                span { class: "sched-prompt-title", "{tab.title}" }
                div { class: "sched-prompt-actions",
                    TabAction { action: tab.copy.clone() }
                    TabAction { action: tab.edit.clone() }
                }
            }
            if let Some(message) = &tab.empty_message {
                div { class: "sched-prompt-body muted", "{message}" }
            } else if let Some(command) = &tab.command {
                div { class: "sched-prompt-body mono selectable", "{command}" }
            } else {
                div { class: "sched-prompt-body selectable",
                    PromptText { segments: tab.segments.clone() }
                }
            }
        }
        if !tab.files.is_empty() {
            section { class: "sched-prompt-files", aria_label: "Files it mentions",
                div { class: "sched-prompt-files-title", "{tab.files_title}" }
                ul { class: "sched-prompt-file-list",
                    for file in tab.files.iter() {
                        li { key: "{file.path}", class: "sched-prompt-file", title: "{file.path}",
                            FileIcon { kind: file.icon }
                            span { class: "sched-prompt-file-path mono", "{file.path}" }
                        }
                    }
                }
            }
        }
    }
}

/// The Worktrees tab: the keep rule, count, size and Remove all over a table of the worktrees
/// this automation's runs left. Removing one with work in it asks first, in a dialog.
#[component]
fn WorktreesTab(tab: AutomationWorktreesTabView) -> Element {
    rsx! {
        section { class: "sched-wt-head", aria_label: "Worktrees",
            div { class: "sched-wt-head-text",
                if let Some(summary) = &tab.summary {
                    div { class: "sched-wt-summary", "{summary}" }
                }
                if !tab.keep_rule.is_empty() {
                    div { class: "caption muted", "{tab.keep_rule}" }
                }
            }
            if !tab.rows.is_empty() {
                TabAction { action: tab.remove_all.clone() }
            }
        }
        if let Some(error) = &tab.error {
            ScreenBanner { banner: Some(error.clone()), tone: Tone::Danger }
        }
        if let Some(notice) = &tab.notice {
            ScreenBanner { banner: Some(notice.clone()), tone: Tone::Success }
        }
        if tab.rows.is_empty() {
            if let Some(message) = &tab.empty_message {
                Empty { text: message.clone() }
            }
        } else {
            div { class: "sched-runs sched-wts", role: "table", aria_label: "Worktrees",
                div { class: "sched-wt sched-run-head", role: "row",
                    span { role: "columnheader", "Branch" }
                    span { role: "columnheader", "Run" }
                    span { role: "columnheader", "Changes" }
                    span { class: "num", role: "columnheader", "Size" }
                    span { role: "columnheader", "Removed" }
                    span { role: "columnheader" }
                }
                for row in tab.rows.iter() {
                    WorktreeRow { key: "{row.worktree.checkout_id}", row: row.clone() }
                }
            }
        }
        if tab.loading {
            div { class: "spinner", "Reading the worktrees…" }
        }
        if let Some(confirm) = tab.confirm.clone() {
            Modal {
                title: confirm.title.clone(),
                small: true,
                onclose: {
                    let cancel = confirm.cancel.intent.clone();
                    move |()| send(cancel.clone())
                },
                footer: rsx! {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: {
                            let cancel = confirm.cancel.intent.clone();
                            move |_| send(cancel.clone())
                        },
                        "{confirm.cancel.label}"
                    }
                    button {
                        class: "btn danger",
                        "data-slot": "button",
                        disabled: !confirm.confirm.enabled(),
                        onclick: {
                            let remove = confirm.confirm.intent.clone();
                            move |_| send(remove.clone())
                        },
                        "{confirm.confirm.label}"
                    }
                },
                p { class: "para", "{confirm.message}" }
            }
        }
    }
}

/// One worktree: its branch and folder, the run it came from (opens the thread), its changes,
/// size, when it goes, and the ⋯ menu.
#[component]
fn WorktreeRow(row: AutomationDetailWorktreeRowView) -> Element {
    let wt = row.worktree.clone();
    rsx! {
        div { class: "sched-wt", role: "row",
            span { class: "sched-wt-branch", role: "cell", title: "{wt.path}",
                span { class: "sched-wt-title mono", "{wt.title}" }
                span { class: "sched-wt-path caption muted", "{wt.repository}" }
            }
            span { class: "sched-wt-run", role: "cell",
                match wt.chat_id.clone() {
                    Some(chat_id) => rsx! {
                        button {
                            r#type: "button",
                            class: "link-btn",
                            "data-tip": "Open the run's thread",
                            onclick: move |_| open_chat(Some(chat_id.clone())),
                            span { class: "row-status {tone(wt.run_tone)}", "{wt.run_status_label}" }
                            " · {row.run_when_label}"
                        }
                    },
                    None => rsx! {
                        span { class: "row-status {tone(wt.run_tone)}", "{wt.run_status_label}" }
                        " · {row.run_when_label}"
                    },
                }
            }
            span { class: "sched-wt-changes {tone(wt.state_tone)}", role: "cell",
                if row.flagged {
                    Dot { tone: wt.state_tone, active: false }
                }
                "{wt.state_label}"
            }
            span { class: "num", role: "cell", "{wt.size_label}" }
            span { class: "sched-wt-removal {tone(row.removal_tone)}", role: "cell", title: "{row.removal_label}",
                "{row.removal_label}"
            }
            span { role: "cell",
                RowMenu { name: wt.title.clone(), entries: row.menu.clone() }
            }
        }
    }
}

/// The Saved state tab: what the scripts keep between runs, each key opening to its value.
#[component]
fn SavedStateTab(tab: AutomationSavedStateView) -> Element {
    rsx! {
        section { class: "sched-wt-head", aria_label: "Saved state",
            div { class: "sched-wt-head-text",
                div { class: "sched-wt-summary", "{tab.summary}" }
                div { class: "caption muted", "{tab.note}" }
            }
            if let Some(clear) = tab.clear.clone() {
                TabAction { class: "sched-state-clear", action: clear }
            }
        }
        ul { class: "sched-runs sched-state",
            for row in tab.rows.iter() {
                SavedKeyRow { key: "{row.key}", row: row.clone() }
            }
        }
        if let Some(confirm) = tab.confirm.clone() {
            Modal {
                title: confirm.title.clone(),
                small: true,
                onclose: {
                    let cancel = confirm.cancel.intent.clone();
                    move |()| send(cancel.clone())
                },
                footer: rsx! {
                    button {
                        class: "btn sched-state-cancel",
                        "data-slot": "button",
                        onclick: {
                            let cancel = confirm.cancel.intent.clone();
                            move |_| send(cancel.clone())
                        },
                        "{confirm.cancel.label}"
                    }
                    button {
                        class: "btn danger sched-state-confirm",
                        "data-slot": "button",
                        onclick: {
                            let clear = confirm.confirm.intent.clone();
                            move |_| send(clear.clone())
                        },
                        "{confirm.confirm.label}"
                    }
                },
                p { class: "para", "{confirm.message}" }
            }
        }
    }
}

/// One key. Its value is a text node, so what a script saved is never read as markup.
#[component]
fn SavedKeyRow(row: AutomationSavedKeyView) -> Element {
    let key = row.key.clone();
    rsx! {
        li { class: "crun-item",
            div { class: "sched-state-row",
                button {
                    r#type: "button",
                    class: "crun-row sched-state-open",
                    aria_expanded: "{row.open}",
                    "data-tip": if row.open { "Hide its value" } else { "Show its value" },
                    onclick: move |_| send(Intent::AutomationDetail {
                        input: AutomationDetailInput::SavedState {
                            input: SavedStateInput::Toggle { key: key.clone() },
                        },
                    }),
                    span { class: "sched-state-key mono", title: "{row.key}", "{row.key}" }
                    span { class: "caption muted num", "{row.size_label}" }
                    span { class: "caption muted sched-state-when", "{row.changed_label}" }
                }
                if let Some(delete) = row.delete.clone() {
                    TabAction {
                        class: "sched-state-delete",
                        label: "Delete {row.key}",
                        action: delete,
                    }
                }
            }
            if row.open {
                div { class: "crun-output",
                    if let Some(note) = &row.value_note {
                        div { class: "caption muted", "{note}" }
                    }
                    if let Some(value) = &row.value {
                        pre { class: "wh-prompt selectable", "{value}" }
                    }
                }
            }
        }
    }
}

/// A plain button for a model action, disabled with its reason as the tooltip.
#[component]
fn TabAction(
    action: ToolbarActionView,
    #[props(default)] class: &'static str,
    /// Its accessible name, when the words on it do not say enough.
    label: Option<String>,
) -> Element {
    let intent = action.intent.clone();
    rsx! {
        button {
            class: "btn toolbar-btn {class}",
            "data-slot": "button",
            aria_label: label,
            disabled: !action.enabled(),
            "data-tip": action.disabled_reason.clone().unwrap_or_default(),
            onclick: move |_| send(intent.clone()),
            "{action.label}"
        }
    }
}

/// The right-hand column: the Enabled switch, then the model's sections.
#[component]
fn Inspector(view: AutomationDetailView) -> Element {
    let automation_id = view.automation_id.clone();
    rsx! {
        div { class: "sched-inspector",
            section { class: "props", aria_label: "Enabled",
                div { class: "props-row",
                    span { class: "props-label", "Enabled" }
                    Switch {
                        label: "Enabled",
                        on: view.enabled,
                        enabled: view.can_toggle,
                        reason: view.toggle_disabled_reason.clone(),
                        onchange: move |enabled| send(Intent::SetAutomationEnabled {
                            automation_id: automation_id.clone(),
                            enabled,
                        }),
                    }
                }
                if !view.can_toggle && let Some(reason) = &view.toggle_disabled_reason {
                    div { class: "caption muted", "{reason}" }
                }
            }
            for section in view.inspector.iter() {
                Properties { key: "{section.title}", title: section.title.clone(), rows: section.rows.clone() }
            }
        }
    }
}
