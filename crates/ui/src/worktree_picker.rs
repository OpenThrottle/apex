//! Which repositories a thread works in (OT plan a2a61f62): the new chat's worktree picker beside
//! the composer's targets, a running thread's repository chips with the add-repositories dialog,
//! and the prompt that offers a repository's unapproved worktree command. The models decide the
//! labels, the primary and what is allowed; these views draw them.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, ThreadRepositoriesInput, ThreadRepositoriesView, ThreadRepositoryChipView,
    ThreadRepositoryPickerView, WorktreePickerView, WorktreePromptView,
};

use crate::common::{Icon, Modal, send};

const ICON_BRANCH: &str = "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9";
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";

fn thread_repositories(input: ThreadRepositoriesInput) {
    send(Intent::ThreadRepositories { input });
}

/// The new chat's worktree button and its popover: tick the repositories, make one the primary.
#[component]
pub fn WorktreePicker(
    picker: WorktreePickerView,
    /// The button's text when the page says it; else the picker's `summary`.
    #[props(default)]
    summary: Option<String>,
) -> Element {
    let start = try_use_context::<crate::changes::ChangesOpen>().is_some_and(|open| open.0);
    let mut open = use_signal(|| start);
    if !picker.visible {
        return rsx! {};
    }
    let in_strip = summary.is_some();
    let shown = summary.unwrap_or_else(|| picker.summary.clone());
    let tip = if picker.can_edit {
        picker
            .note
            .clone()
            .unwrap_or_else(|| "Repositories the new worktree is made of".to_owned())
    } else {
        picker.disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "targets",
            button {
                class: "select targets-btn",
                aria_label: "Worktree: {shown}",
                disabled: !picker.can_edit,
                "data-tip": "{tip}",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_BRANCH }
                span { class: "targets-title", "{shown}" }
            }
            if let Some(label) = &picker.clear_label {
                button {
                    r#type: "button",
                    class: "link",
                    "data-row": "use-checkout",
                    onclick: move |_| send(Intent::UseCheckout),
                    "{label}"
                }
            }
            if open() && picker.can_edit {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover target-picker",
                    "data-place": "anchor",
                    "data-prefer": in_strip.then_some("bottom"),
                    onmounted: move |_| crate::popover_place::place_anchored(),
                    role: "dialog",
                    aria_label: "Worktree repositories",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            event.prevent_default();
                            open.set(false);
                        }
                    },
                    h3 { class: "h2", "Worktree" }
                    div { class: "caption", "The first repository is where the agent starts." }
                    if let Some(note) = &picker.note {
                        div { class: "caption", "{note}" }
                    }
                    div { class: "target-groups",
                        for option in picker.options.iter().cloned() {
                            {
                                let toggle_id = option.id.clone();
                                let primary_id = option.id.clone();
                                rsx! {
                                    div { key: "{option.id}", class: "target-row",
                                        label { class: "target-label",
                                            input {
                                                r#type: "checkbox",
                                                checked: option.selected,
                                                aria_label: "{option.name}",
                                                onchange: move |_| send(Intent::ToggleWorktreeRepository {
                                                    repository_id: toggle_id.clone(),
                                                }),
                                            }
                                            span { class: "target-text",
                                                span { class: "target-name",
                                                    span { class: "target-display", "{option.name}" }
                                                    if option.in_project {
                                                        span { class: "tag", "In project" }
                                                    }
                                                }
                                                if let Some(remote) = &option.remote_label {
                                                    span { class: "caption", "{remote}" }
                                                }
                                            }
                                        }
                                        if let Some(role) = &option.role_label {
                                            span { class: if option.is_primary { "pill t-active" } else { "tag" }, "{role}" }
                                        }
                                        if option.selected && !option.is_primary {
                                            button {
                                                class: "link",
                                                onclick: move |_| send(Intent::SetWorktreePrimary {
                                                    repository_id: primary_id.clone(),
                                                }),
                                                "Make primary"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if picker.options.is_empty() {
                            div { class: "caption", "No repositories to choose from." }
                        }
                    }
                }
            }
        }
    }
}

/// A running thread's repositories in the strip under the toolbar: a chip (repository and
/// branch) for each one in it, queued ones marked "applies next turn", and the add button that
/// opens the picker dialog.
#[component]
pub fn RepositoryChips(view: ThreadRepositoriesView) -> Element {
    if !view.visible {
        return rsx! {};
    }
    let add_tip = if view.can_add {
        String::new()
    } else {
        view.add_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "thread-repos", role: "group", aria_label: "Thread repositories",
            span { class: "strip-label", "Works in" }
            for chip in view.in_thread.iter().cloned() {
                RepositoryChip { key: "{chip.repository_id}", chip }
            }
            for chip in view.pending.iter().cloned() {
                RepositoryChip { key: "{chip.repository_id}", chip }
            }
            button {
                class: "btn",
                "data-slot": "button",
                disabled: !view.can_add,
                "data-tip": "{add_tip}",
                onclick: move |_| thread_repositories(ThreadRepositoriesInput::OpenPicker),
                "{view.add_label}"
            }
            if let Some(note) = &view.pending_note {
                span { class: "issue-chips-hint", "{note}" }
            }
        }
    }
}

/// The add-repositories dialog, whenever app-core has it open: the strip may be hidden (one
/// repository), and the more menu's Add a repository opens it all the same.
#[component]
pub fn RepositoryPickerDialog(view: ThreadRepositoriesView) -> Element {
    match view.picker {
        Some(picker) => rsx! { RepositoryPicker { picker } },
        None => rsx! {},
    }
}

/// A repository of the thread: muted while it is in the thread, accented while it is queued.
#[component]
fn RepositoryChip(chip: ThreadRepositoryChipView) -> Element {
    let id = chip.repository_id.clone();
    let tip = chip.remove_disabled_reason.clone().unwrap_or_default();
    let class = if chip.pending {
        "issue-chip"
    } else {
        "issue-chip sent"
    };
    rsx! {
        span { class: "{class}",
            span { class: "issue-chip-open",
                Icon { d: ICON_BRANCH }
                span { class: "issue-chip-title", "{chip.name}" }
                if let Some(branch) = &chip.branch {
                    span { class: "strip-branch mono", "{branch}" }
                }
                if let Some(status) = &chip.status_label {
                    span { class: "caption", "{status}" }
                }
            }
            if chip.pending {
                button {
                    r#type: "button",
                    class: "issue-chip-remove",
                    "data-tip": "{tip}",
                    aria_label: "Remove {chip.name} from the next turn",
                    disabled: !chip.can_remove || chip.removing,
                    onclick: move |_| thread_repositories(ThreadRepositoriesInput::RemovePending {
                        repository_id: id.clone(),
                    }),
                    Icon { d: ICON_REMOVE }
                }
            }
        }
    }
}

/// The add-repositories dialog: tick repositories, optionally name the base, confirm.
#[component]
fn RepositoryPicker(picker: ThreadRepositoryPickerView) -> Element {
    let confirm_tip = if picker.can_confirm {
        String::new()
    } else {
        picker.confirm_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        Modal {
            title: "Add repositories".to_owned(),
            onclose: move |()| thread_repositories(ThreadRepositoriesInput::ClosePicker),
            footer: rsx! {
                if picker.working {
                    span { class: "spinner", "Working…" }
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| thread_repositories(ThreadRepositoriesInput::ClosePicker),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !picker.can_confirm,
                    "data-tip": "{confirm_tip}",
                    onclick: move |_| thread_repositories(ThreadRepositoriesInput::Confirm),
                    "{picker.confirm_label}"
                }
            },
            div { class: "form",
                if let Some(message) = &picker.empty_message {
                    div { class: "caption", "{message}" }
                }
                div { class: "repo-options",
                    for option in picker.options.iter().cloned() {
                        {
                            let id = option.id.clone();
                            rsx! {
                                label { key: "{option.id}", class: "target-row",
                                    input {
                                        r#type: "checkbox",
                                        checked: option.selected,
                                        aria_label: "{option.name}",
                                        onchange: move |_| thread_repositories(ThreadRepositoriesInput::Toggle {
                                            repository_id: id.clone(),
                                        }),
                                    }
                                    span { class: "target-text",
                                        span { class: "target-name",
                                            span { class: "target-display", "{option.name}" }
                                            if option.in_project {
                                                span { class: "tag", "In project" }
                                            }
                                        }
                                        if let Some(remote) = &option.remote_label {
                                            span { class: "caption", "{remote}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "form-field",
                    label { class: "field-label", r#for: "thread-repo-base", "Base branch" }
                    input {
                        id: "thread-repo-base",
                        class: "field",
                        r#type: "text",
                        placeholder: "{picker.base_placeholder}",
                        spellcheck: "false",
                        autocomplete: "off",
                        value: "{picker.base}",
                        oninput: move |e| thread_repositories(ThreadRepositoriesInput::SetBase { base: e.value() }),
                    }
                }
            }
        }
    }
}

/// Worktree create commands and setup lists waiting for approval: what the daemon said, a button into Settings to
/// review the exact text, and Not now.
#[component]
pub fn WorktreePrompts(prompts: Vec<WorktreePromptView>) -> Element {
    rsx! {
        for prompt in prompts.iter().cloned() {
            {
                let open_id = prompt.repository_id.clone();
                let dismiss_id = prompt.repository_id.clone();
                rsx! {
                    div { key: "{prompt.repository_id}", class: "worktree-prompt", role: "alert",
                        div { class: "worktree-prompt-text",
                            div { class: "row-title", "{prompt.repository_name}" }
                            div { class: "caption", "{prompt.message}" }
                        }
                        button {
                            class: "btn primary",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::OpenWorktreeApproval { repository_id: open_id.clone() }),
                            "{prompt.action_label}"
                        }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::DismissWorktreePrompt { repository_id: dismiss_id.clone() }),
                            "{prompt.dismiss_label}"
                        }
                    }
                }
            }
        }
    }
}
