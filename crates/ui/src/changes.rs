//! A conversation's changes, one group per repository (OT plan a2a61f62): files and their hunks,
//! a commit message and Commit, Push and Open pull request for each repository, and Ship all with
//! the draft switch on top. Which button works, why one does not, and every label come from the
//! `ChangesView`; the only local state is whether the panel is open.

use dioxus::prelude::*;
use ot_app_core::{
    ChangeGroupView, ChangedFileView, ChangesBaseChoice, ChangesInput, ChangesView, DiffHunkView,
    DiffLineKindView, Intent, Tone,
};

use crate::common::{Banner, Icon, Segmented, Switch, open_url, send};

const ICON_REFRESH: &str =
    "M3 12a9 9 0 0 1 15.5-6.2L21 8M21 3v5h-5M21 12a9 9 0 0 1-15.5 6.2L3 16M3 21v-5h5";

/// Whether the changes panel and the new chat's worktree popover start open (screenshots and
/// demos set it; otherwise they start folded).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChangesOpen(pub bool);

fn changes(input: ChangesInput) {
    send(Intent::Changes { input });
}

/// The panel between the thread and the composer: a summary bar that folds it, then the groups.
#[component]
pub fn ChangesPanel(view: ChangesView) -> Element {
    let start = try_use_context::<ChangesOpen>().is_some_and(|open| open.0);
    let mut open = use_signal(|| start);
    if !view.visible {
        return rsx! {};
    }
    let ship_tip = if view.can_ship_all {
        String::new()
    } else {
        view.ship_all_disabled_reason.clone().unwrap_or_default()
    };
    let items: Vec<(String, bool)> = view
        .base_options
        .iter()
        .map(|option| (option.label.clone(), option.selected))
        .collect();
    let bases: Vec<ChangesBaseChoice> = view.base_options.iter().map(|o| o.base).collect();
    rsx! {
        section { class: "changes", aria_label: "Changes",
            button {
                class: "changes-bar",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                span { class: "target-chevron", if open() { "▾" } else { "▸" } }
                span { class: "row-title", "Changes" }
                span { class: "caption", "{view.summary}" }
                if view.additions > 0 || view.deletions > 0 {
                    span { class: "diff-add", "+{view.additions}" }
                    span { class: "diff-del", "−{view.deletions}" }
                }
                if view.loading {
                    span { class: "spinner", "Loading…" }
                }
            }
            if open() {
                div { class: "changes-body",
                    div { class: "changes-controls",
                        if !items.is_empty() {
                            Segmented {
                                label: "Compare against",
                                items,
                                onpick: move |index: usize| {
                                    if let Some(base) = bases.get(index) {
                                        changes(ChangesInput::SetBase { base: *base });
                                    }
                                },
                            }
                        }
                        button {
                            class: "icon-btn",
                            title: "Refresh changes",
                            aria_label: "Refresh changes",
                            onclick: move |_| changes(ChangesInput::Refresh),
                            Icon { d: ICON_REFRESH }
                        }
                        span { class: "spacer" }
                        span { class: "remember",
                            "Open as draft"
                            Switch {
                                label: "Open pull requests as drafts",
                                on: view.draft,
                                enabled: true,
                                reason: None,
                                onchange: move |draft| changes(ChangesInput::SetDraft { draft }),
                            }
                        }
                        button {
                            class: "btn primary",
                            disabled: !view.can_ship_all,
                            title: "{ship_tip}",
                            onclick: move |_| changes(ChangesInput::ShipAll),
                            if view.shipping { "Shipping…" } else { "Ship all" }
                        }
                    }
                    if let Some(error) = &view.error {
                        Banner { text: error.clone(), tone: Tone::Danger }
                    }
                    if let Some(message) = &view.empty_message {
                        div { class: "caption", "{message}" }
                    }
                    for group in view.groups.iter().cloned() {
                        Group { key: "{group.key}", group }
                    }
                }
            }
        }
    }
}

#[component]
fn Group(group: ChangeGroupView) -> Element {
    let key = group.key.clone();
    let head_key = group.key.clone();
    let busy = group.busy.is_some();
    let commit_tip = tip(group.can_commit, &group.commit_disabled_reason);
    let push_tip = tip(group.can_push, &group.push_disabled_reason);
    let pr_tip = tip(
        group.can_open_pull_request,
        &group.pull_request_disabled_reason,
    );
    let has_actions = group.checkout_id.is_some();
    rsx! {
        div { class: "change-group",
            button {
                class: "change-group-head",
                aria_expanded: "{group.expanded}",
                onclick: move |_| changes(ChangesInput::ToggleGroup { key: head_key.clone() }),
                span { class: "target-chevron", if group.expanded { "▾" } else { "▸" } }
                span { class: "target-group-name", "{group.name}" }
                span { class: "tag", "{group.branch_label}" }
                if let Some(sync) = &group.sync_label {
                    span { class: "caption", "{sync}" }
                }
                span { class: "caption target-count", "{group.files_label}" }
                span { class: "diff-add", "+{group.additions}" }
                span { class: "diff-del", "−{group.deletions}" }
            }
            if group.expanded {
                div { class: "change-group-body",
                    if let Some(note) = &group.note {
                        div { class: "caption warn", "{note}" }
                    }
                    if let Some(error) = &group.error {
                        Banner { text: error.clone(), tone: Tone::Danger }
                    }
                    for file in group.files.iter().cloned() {
                        File { key: "{file.path}", group_key: key.clone(), file }
                    }
                    if group.truncated {
                        div { class: "caption warn", "Some of the diff is left out for size." }
                    }
                    if has_actions {
                        div { class: "change-actions",
                            input {
                                class: "field",
                                r#type: "text",
                                aria_label: "Commit message for {group.name}",
                                placeholder: "{group.commit_placeholder}",
                                spellcheck: "false",
                                value: "{group.commit_message}",
                                disabled: busy,
                                oninput: {
                                    let key = key.clone();
                                    move |e| changes(ChangesInput::SetCommitMessage { key: key.clone(), text: e.value() })
                                },
                            }
                            div { class: "actions",
                                button {
                                    class: "btn",
                                    disabled: !group.can_commit,
                                    title: "{commit_tip}",
                                    onclick: {
                                        let key = key.clone();
                                        move |_| changes(ChangesInput::Commit { key: key.clone() })
                                    },
                                    "Commit"
                                }
                                button {
                                    class: "btn",
                                    disabled: !group.can_push,
                                    title: "{push_tip}",
                                    onclick: {
                                        let key = key.clone();
                                        move |_| changes(ChangesInput::Push { key: key.clone() })
                                    },
                                    "Push"
                                }
                                button {
                                    class: "btn",
                                    disabled: !group.can_open_pull_request,
                                    title: "{pr_tip}",
                                    onclick: {
                                        let key = key.clone();
                                        move |_| changes(ChangesInput::OpenPullRequest { key: key.clone() })
                                    },
                                    "Open pull request"
                                }
                                if let Some(busy) = &group.busy {
                                    span { class: "spinner", "{busy}" }
                                }
                            }
                        }
                    }
                    if let Some(pr) = &group.pull_request {
                        {
                            let url = pr.url.clone();
                            rsx! {
                                button {
                                    class: "link",
                                    title: "{pr.url}",
                                    onclick: move |_| open_url(&url),
                                    "{pr.label}"
                                }
                            }
                        }
                    }
                    if let Some(result) = &group.result {
                        div { class: "change-result", role: "status",
                            for line in result.lines.iter() {
                                div { class: "caption", "{line}" }
                            }
                            if let Some(error) = &result.error {
                                Banner { text: error.clone(), tone: Tone::Danger }
                            }
                            for warning in result.warnings.iter() {
                                div { class: "caption warn", "{warning}" }
                            }
                            button {
                                class: "link",
                                onclick: {
                                    let key = key.clone();
                                    move |_| changes(ChangesInput::DismissResult { key: key.clone() })
                                },
                                "Dismiss"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn tip(enabled: bool, reason: &Option<String>) -> String {
    if enabled {
        String::new()
    } else {
        reason.clone().unwrap_or_default()
    }
}

#[component]
fn File(group_key: String, file: ChangedFileView) -> Element {
    let (key, path) = (group_key, file.path.clone());
    let can_open = file.has_hunks;
    rsx! {
        div { class: "change-file",
            button {
                class: "change-file-head",
                aria_expanded: "{file.expanded}",
                disabled: !can_open,
                onclick: move |_| changes(ChangesInput::ToggleFile { key: key.clone(), path: path.clone() }),
                span { class: "target-chevron",
                    if can_open {
                        if file.expanded { "▾" } else { "▸" }
                    }
                }
                span { class: "tag", "{file.kind_label}" }
                span { class: "mono change-path", title: "{file.path}", "{file.path}" }
                if let Some(original) = &file.original_path {
                    span { class: "caption", "from {original}" }
                }
                if !file.binary {
                    span { class: "diff-add", "+{file.additions}" }
                    span { class: "diff-del", "−{file.deletions}" }
                }
            }
            if file.expanded {
                div { class: "diff", tabindex: "0", aria_label: "Diff of {file.path}",
                    for (n, hunk) in file.hunks.iter().enumerate() {
                        Hunk { key: "{n}", hunk: hunk.clone() }
                    }
                }
            }
        }
    }
}

#[component]
fn Hunk(hunk: DiffHunkView) -> Element {
    rsx! {
        div { class: "diff-hunk", "{hunk.header}" }
        for (n, line) in hunk.lines.iter().enumerate() {
            {
                let (class, marker) = match line.kind {
                    DiffLineKindView::Added => ("diff-line added", "+"),
                    DiffLineKindView::Removed => ("diff-line removed", "−"),
                    DiffLineKindView::Context => ("diff-line", " "),
                };
                rsx! {
                    div { key: "{n}", class: "{class}",
                        span { class: "diff-marker", "{marker}" }
                        span { class: "diff-text", "{line.text}" }
                    }
                }
            }
        }
    }
}
