//! A conversation's changes, one group per repository (OT plan a2a61f62): files and their hunks,
//! a commit message and Commit, Push and Open pull request for each repository, and Ship all with
//! the draft switch on top. Which button works, why one does not, and every label come from the
//! `ChangesView`; the only local state is whether the panel is open.

use dioxus::prelude::*;
use ot_app_core::{
    ChangeGroupView, ChangedFileView, ChangesBaseChoice, ChangesInput, ChangesReviewView,
    ChangesView, DiffHunkView, DiffLineKindView, Intent, LineCommentView, ReviewCommentView,
    ReviewFileView, ReviewRepositoryView, StepDirection, Tone, UnderlineTabView,
};

use crate::common::{Banner, Disclosure, Icon, Segmented, Switch, open_url, send};
use crate::popover_list::UnderlineTabs;

const ICON_TICK: &str = "M5 12l5 5 9-10";
const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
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
    // The panel's open state is app-core's (the toolbar's Changes and a changed file open it too).
    // Screenshots and demos that ask for it open it once, as they did before.
    let start = try_use_context::<ChangesOpen>().is_some_and(|open| open.0);
    let visible = view.visible;
    use_hook(|| {
        if start && visible {
            changes(ChangesInput::SetOpen { open: true });
        }
    });
    let open = view.open;
    if !view.visible {
        return rsx! {};
    }
    rsx! {
        section { class: "changes", aria_label: "Changes",
            button {
                class: "changes-bar",
                aria_expanded: "{open}",
                onclick: move |_| changes(ChangesInput::SetOpen { open: !open }),
                span { class: "target-chevron", Disclosure { open } }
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
            if open {
                div { class: "changes-body",
                    Controls { controls: controls(&view, true) }
                    Notices { error: view.error.clone(), message: view.empty_message.clone() }
                    for group in view.groups.iter().cloned() {
                        Group { key: "{group.key}", group }
                    }
                }
            }
        }
    }
}

/// What [`Controls`] draws: the compare-against choice (the panel only; the review has tabs),
/// the draft switch and Ship all.
#[derive(Clone, PartialEq)]
struct ControlsView {
    items: Vec<(String, bool)>,
    bases: Vec<ChangesBaseChoice>,
    draft: bool,
    can_ship_all: bool,
    ship_tip: String,
    ship_label: String,
}

fn controls(view: &ChangesView, base_picker: bool) -> ControlsView {
    let options = if base_picker {
        &view.base_options[..]
    } else {
        &[]
    };
    ControlsView {
        items: options
            .iter()
            .map(|option| (option.label.clone(), option.selected))
            .collect(),
        bases: options.iter().map(|o| o.base).collect(),
        draft: view.draft,
        can_ship_all: view.can_ship_all,
        ship_tip: if view.can_ship_all {
            String::new()
        } else {
            view.ship_all_disabled_reason.clone().unwrap_or_default()
        },
        ship_label: view.ship_all_label.clone(),
    }
}

/// Refresh, the draft switch and Ship all, and the compare-against choice when given.
#[component]
fn Controls(controls: ControlsView) -> Element {
    let ControlsView {
        items,
        bases,
        draft,
        can_ship_all,
        ship_tip,
        ship_label,
    } = controls;
    rsx! {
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
                    on: draft,
                    enabled: true,
                    reason: None,
                    onchange: move |draft| changes(ChangesInput::SetDraft { draft }),
                }
            }
            button {
                class: "btn primary",
                disabled: !can_ship_all,
                title: "{ship_tip}",
                onclick: move |_| changes(ChangesInput::ShipAll),
                "{ship_label}"
            }
        }
    }
}

/// The load error and the empty message, above the groups.
#[component]
fn Notices(error: Option<String>, message: Option<String>) -> Element {
    rsx! {
        if let Some(error) = &error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        if let Some(message) = &message {
            div { class: "caption", "{message}" }
        }
    }
}

#[component]
fn Group(group: ChangeGroupView) -> Element {
    let key = group.key.clone();
    let head_key = group.key.clone();
    rsx! {
        div { class: "change-group",
            button {
                class: "change-group-head",
                aria_expanded: "{group.expanded}",
                onclick: move |_| changes(ChangesInput::ToggleGroup { key: head_key.clone() }),
                span { class: "target-chevron", Disclosure { open: group.expanded } }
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
                    GroupNotes { note: group.note.clone(), error: group.error.clone() }
                    for file in group.files.iter().cloned() {
                        File { key: "{file.path}", group_key: key.clone(), file }
                    }
                    GroupTail { group: group.clone() }
                }
            }
        }
    }
}

/// A repository's note and the error git raised reading it.
#[component]
fn GroupNotes(note: Option<String>, error: Option<String>) -> Element {
    rsx! {
        if let Some(note) = &note {
            div { class: "caption warn", "{note}" }
        }
        if let Some(error) = &error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
    }
}

/// What follows a repository's files: the size note, Commit, Push and Open pull request, the pull
/// request link and the last result.
#[component]
fn GroupTail(group: ChangeGroupView) -> Element {
    let key = group.key.clone();
    let busy = group.busy.is_some();
    let commit_tip = tip(group.can_commit, &group.commit_disabled_reason);
    let push_tip = tip(group.can_push, &group.push_disabled_reason);
    let pr_tip = tip(
        group.can_open_pull_request,
        &group.pull_request_disabled_reason,
    );
    let has_actions = group.checkout_id.is_some();
    rsx! {
                    if let Some(label) = &group.truncated_label {
                        div { class: "caption warn", "{label}" }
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
                                onkeydown: {
                                    let can_commit = group.can_commit && !busy;
                                    let enter_key = key.clone();
                                    move |event| {
                                        if event.key() == Key::Enter && can_commit {
                                            changes(ChangesInput::Commit { key: enter_key.clone() });
                                        }
                                    }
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
                        Disclosure { open: file.expanded }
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
                        Hunk { key: "{n}", hunk: hunk.clone(), index: n }
                    }
                }
            }
        }
    }
}

/// One `@@` block. `on` takes the review's inputs (the chat's or a task's) and is absent where
/// lines cannot be picked.
#[component]
pub(crate) fn Hunk(
    hunk: DiffHunkView,
    index: usize,
    on: Option<Callback<ChangesInput>>,
    drafts: Option<DraftActions>,
) -> Element {
    rsx! {
        div { class: "diff-hunk", "{hunk.header}" }
        for (n, line) in hunk.lines.iter().enumerate() {
            {
                let (class, marker) = match line.kind {
                    DiffLineKindView::Added => ("diff-line added", "+"),
                    DiffLineKindView::Removed => ("diff-line removed", "−"),
                    DiffLineKindView::Context => ("diff-line", " "),
                };
                let class = if line.picked { format!("{class} picked") } else { class.to_owned() };
                let number = line.new_line.or(line.old_line).map(|n| n.to_string()).unwrap_or_default();
                let (hunk_at, line_at) = (u32::try_from(index).unwrap_or(0), u32::try_from(n).unwrap_or(0));
                rsx! {
                    div { key: "{n}", class: "{class}",
                        if let Some(on) = on {
                            button {
                                class: "diff-number",
                                title: "Comment on this line",
                                aria_label: "Comment on line {number}",
                                onclick: move |_| on.call(ChangesInput::PickCommentLine { hunk: hunk_at, line: line_at }),
                                "{number}"
                            }
                        }
                        span { class: "diff-marker", "{marker}" }
                        span { class: "diff-text", "{line.text}" }
                    }
                    for comment in line.comments.iter().cloned() {
                        LineComment { key: "{comment.id}", comment, drafts }
                    }
                }
            }
        }
    }
}

/// What the buttons of a draft comment do, given its id.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DraftActions {
    pub edit: Callback<String>,
    pub delete: Callback<String>,
    /// Leave the draft in the comment box as it was.
    pub cancel: Callback<()>,
}

/// A comment under the line it is about, with Edit and Delete while it is a draft.
#[component]
fn LineComment(comment: LineCommentView, drafts: Option<DraftActions>) -> Element {
    let (edit_id, delete_id) = (comment.id.clone(), comment.id.clone());
    rsx! {
        div { class: if comment.editing { "diff-comment editing" } else { "diff-comment" },
            p { class: "diff-comment-body", "{comment.body}" }
            if let Some(drafts) = drafts.filter(|_| comment.can_edit) {
                div { class: "diff-comment-actions",
                    span { class: "tag", "Draft" }
                    button {
                        class: "link",
                        onclick: move |_| drafts.edit.call(edit_id.clone()),
                        "Edit"
                    }
                    button {
                        class: "link",
                        onclick: move |_| drafts.delete.call(delete_id.clone()),
                        "Delete"
                    }
                }
            }
        }
    }
}

/// The comment box under the diff: the picked line's `file:line`, a field and Add to message.
#[component]
fn Comment(
    comment: ReviewCommentView,
    on: Callback<ChangesInput>,
    drafts: Option<DraftActions>,
) -> Element {
    rsx! {
        div { class: "review-comment",
            if let Some(target) = &comment.target {
                span { class: "mono review-comment-target", title: "{target}", "{target}" }
            }
            input {
                class: "review-comment-input",
                aria_label: "Comment on this line",
                placeholder: "{comment.placeholder}",
                value: "{comment.text}",
                oninput: move |event| on.call(ChangesInput::SetCommentText { text: event.value() }),
                onkeydown: move |event| {
                    if event.key() == Key::Enter {
                        on.call(ChangesInput::SubmitComment);
                    }
                },
            }
            button {
                class: "btn toolbar-btn",
                disabled: !comment.can_submit,
                title: comment.submit_disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| on.call(ChangesInput::SubmitComment),
                "{comment.submit_label}"
            }
            if let Some(drafts) = drafts.filter(|_| comment.editing) {
                button {
                    class: "btn toolbar-btn",
                    onclick: move |_| drafts.cancel.call(()),
                    "Cancel"
                }
            }
        }
    }
}

/// The wide window's review: the file list (tabs, files by repository and directory, each
/// repository's actions, Ship all) and the selected file's diff. The conversation column beside
/// it is `chat.rs`'s. Only the selected file's hunks are in the view, so selecting a file draws
/// one diff, never every file's. `data-review-keys` and the `data-step-*` flags are for the
/// window's J and K keys (`shell.rs`).
#[component]
pub fn Review(view: ChangesView) -> Element {
    let Some(review) = view.review.clone() else {
        return rsx! {};
    };
    let (can_previous, can_next) = review
        .selected
        .as_ref()
        .map_or((false, false), |s| (s.can_previous, s.can_next));
    let can_mark = review.selected.as_ref().is_some_and(|s| s.can_mark);
    rsx! {
        div {
            class: "review-panes",
            "data-review-keys": "",
            "data-step-previous": "{can_previous}",
            "data-step-next": "{can_next}",
            "data-can-mark": "{can_mark}",
            FileList { view: view.clone(), review: review.clone() }
            Diff {
                review,
                groups: view.groups.len(),
                on: Callback::new(changes),
            }
        }
    }
}

/// A task's review: its files and the selected one's diff, with the drafts under their lines. The
/// chat review's own panes, without the marks, the tabs and the keys (K and J step tasks there).
#[component]
pub(crate) fn TaskReview(
    review: ChangesReviewView,
    on: Callback<ChangesInput>,
    drafts: DraftActions,
) -> Element {
    rsx! {
        div { class: "review-panes",
            nav { class: "review-files", aria_label: "Changed files",
                div { class: "review-files-list",
                    for repository in review.repositories.iter().cloned() {
                        Repository { key: "{repository.key}", group: None, repository, on }
                    }
                }
            }
            Diff { review: review.clone(), groups: 1, on, drafts }
        }
    }
}

#[component]
fn FileList(view: ChangesView, review: ChangesReviewView) -> Element {
    let tabs: Vec<UnderlineTabView> = review
        .tabs
        .iter()
        .map(|tab| UnderlineTabView::new(tab.label.clone(), tab.count, tab.selected))
        .collect();
    let bases: Vec<ChangesBaseChoice> = review.tabs.iter().map(|tab| tab.base).collect();
    rsx! {
        nav { class: "review-files", aria_label: "Changed files",
            div { class: "review-tabs",
                UnderlineTabs {
                    label: "Files to review",
                    tabs,
                    onpick: move |index: usize| {
                        if let Some(base) = bases.get(index) {
                            changes(ChangesInput::SetBase { base: *base });
                        }
                    },
                }
                if view.loading {
                    span { class: "spinner", aria_label: "Loading changes" }
                }
            }
            div { class: "review-files-list",
                Notices { error: view.error.clone(), message: view.empty_message.clone() }
                for repository in review.repositories.iter().cloned() {
                    Repository {
                        key: "{repository.key}",
                        group: view.groups.iter().find(|g| g.key == repository.key).cloned(),
                        repository,
                        on: Callback::new(changes),
                        marks: true,
                    }
                }
            }
            div { class: "review-files-foot",
                div { class: "review-progress", aria_label: "Looked at {review.progress.count_label}",
                    div { class: "review-progress-row",
                        span { class: "caption", "{review.progress.label}" }
                        span { class: "caption", "{review.progress.count_label}" }
                    }
                    div { class: "review-progress-bar",
                        div {
                            class: "review-progress-fill",
                            style: "width: {review.progress.percent}%",
                        }
                    }
                }
                span { class: "caption", "{view.summary}" }
                Controls { controls: controls(&view, false) }
            }
        }
    }
}

#[component]
fn Repository(
    repository: ReviewRepositoryView,
    group: Option<ChangeGroupView>,
    on: Callback<ChangesInput>,
    #[props(default)] marks: bool,
) -> Element {
    rsx! {
        section { class: "review-repo", aria_label: "{repository.name}",
            if repository.show_heading {
                div { class: "review-repo-head",
                    span { class: "target-group-name", "{repository.name}" }
                    span { class: "tag", "{repository.branch_label}" }
                    span { class: "spacer" }
                    span { class: "diff-add", "+{repository.additions}" }
                    span { class: "diff-del", "−{repository.deletions}" }
                }
            }
            if let Some(group) = &group {
                GroupNotes { note: group.note.clone(), error: group.error.clone() }
            }
            for dir in repository.dirs.iter() {
                div { key: "{dir.label}", class: "review-dir",
                    div { class: "review-dir-label mono", title: "{dir.label}", "{dir.label}" }
                    for file in dir.files.iter().cloned() {
                        FileRow { key: "{file.path}", file, on, marks }
                    }
                }
            }
            if let Some(group) = group {
                div { class: "review-repo-tail", GroupTail { group } }
            }
        }
    }
}

#[component]
fn FileRow(file: ReviewFileView, on: Callback<ChangesInput>, marks: bool) -> Element {
    let (key, path) = (file.key.clone(), file.path.clone());
    let (check_key, check_path) = (file.key.clone(), file.path.clone());
    rsx! {
        div { class: "review-file-row",
            if marks {
                button {
                    class: if file.looked_at { "review-check looked" } else { "review-check" },
                    role: "checkbox",
                    aria_checked: "{file.looked_at}",
                    aria_label: "{file.check_label}: {file.path}",
                    title: "{file.check_label}",
                    disabled: !file.can_mark,
                    onclick: move |_| on.call(ChangesInput::ToggleLookedAt { key: check_key.clone(), path: check_path.clone() }),
                    if file.looked_at {
                        Icon { d: ICON_TICK }
                    }
                }
            }
            button {
                class: if file.selected { "review-file selected" } else { "review-file" },
                aria_current: if file.selected { "true" } else { "false" },
                title: "{file.path} · {file.kind_label}",
                onclick: move |_| on.call(ChangesInput::SelectFile { key: key.clone(), path: path.clone() }),
                span { class: "mono review-file-name", "{file.name}" }
                if !file.binary {
                    span { class: "diff-add", "+{file.additions}" }
                    span { class: "diff-del", "−{file.deletions}" }
                }
            }
        }
    }
}

#[component]
fn Diff(
    review: ChangesReviewView,
    groups: usize,
    on: Callback<ChangesInput>,
    drafts: Option<DraftActions>,
) -> Element {
    // The chat's review has the marks and the window's keys; a task's has the drafts.
    let chat = drafts.is_none();
    rsx! {
        main { class: "review-diff", aria_label: "Diff",
            if let Some(file) = &review.selected {
                div { class: "review-diff-head",
                    span { class: "mono review-diff-path", title: "{file.path}", "{file.path}" }
                    if let Some(original) = &file.original_path {
                        span { class: "caption", "from {original}" }
                    }
                    span { class: "caption",
                        "{file.kind_label} · {file.position_label}"
                        if groups > 1 {
                            " · {file.repository_name}"
                        }
                    }
                    if !file.binary {
                        span { class: "diff-add", "+{file.additions}" }
                        span { class: "diff-del", "−{file.deletions}" }
                    }
                    span { class: "spacer" }
                    if chat {
                        button {
                            class: if file.looked_at { "btn toolbar-btn review-mark looked" } else { "btn toolbar-btn review-mark" },
                            title: "{file.mark_label} ({file.mark_shortcut})",
                            disabled: !file.can_mark,
                            onclick: move |_| on.call(ChangesInput::ToggleSelectedLookedAt),
                            if file.looked_at {
                                Icon { d: ICON_TICK }
                            }
                            "{file.mark_label}"
                        }
                    }
                    button {
                        class: "icon-btn",
                        title: if chat { "Previous file (K)" } else { "Previous file" },
                        aria_label: "Previous file",
                        disabled: !file.can_previous,
                        onclick: move |_| on.call(ChangesInput::StepFile { direction: StepDirection::Previous }),
                        Icon { d: ICON_UP }
                    }
                    button {
                        class: "icon-btn",
                        title: if chat { "Next file (J)" } else { "Next file" },
                        aria_label: "Next file",
                        disabled: !file.can_next,
                        onclick: move |_| on.call(ChangesInput::StepFile { direction: StepDirection::Next }),
                        Icon { d: ICON_DOWN }
                    }
                }
                // Keyed by file, so the next file's diff starts at its top.
                for id in [format!("{}/{}", file.key, file.path)] {
                    div {
                        key: "{id}",
                        class: "diff review-diff-body",
                        tabindex: "0",
                        aria_label: "Diff of {file.path}",
                        if file.hunks.is_empty() {
                            div { class: "caption review-diff-note",
                                if file.binary {
                                    "Binary file: no text diff."
                                } else {
                                    "No text changes to show."
                                }
                            }
                        }
                        for (n, hunk) in file.hunks.iter().enumerate() {
                            Hunk { key: "{n}", hunk: hunk.clone(), index: n, on, drafts }
                        }
                    }
                }
                Comment { comment: file.comment.clone(), on, drafts }
            } else {
                div { class: "caption review-diff-note", "No files to review." }
            }
            if chat {
                div { class: "review-keys caption",
                    span { "Previous / next file " span { class: "keycap", "K" } " " span { class: "keycap", "J" } }
                    span { "Mark looked at " span { class: "keycap", "V" } }
                    span { "Back to the conversation " span { class: "keycap", "Esc" } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::{
        ChangesReviewView, ReviewCommentView, ReviewDirView, ReviewProgressView,
        ReviewSelectedView, ReviewTabView,
    };

    use super::*;

    fn view() -> ChangesView {
        let file = ReviewFileView {
            key: "g".to_owned(),
            path: "src/a.rs".to_owned(),
            name: "a.rs".to_owned(),
            kind_label: "Modified".to_owned(),
            additions: 2,
            deletions: 1,
            binary: false,
            selected: true,
            looked_at: false,
            check_label: "Not looked at".to_owned(),
            can_mark: true,
        };
        ChangesView {
            visible: true,
            open: true,
            groups: vec![ChangeGroupView {
                key: "g".to_owned(),
                name: "apex".to_owned(),
                ..ChangeGroupView::default()
            }],
            review: Some(ChangesReviewView {
                tabs: vec![ReviewTabView {
                    label: "All".to_owned(),
                    base: ChangesBaseChoice::MergeBase,
                    count: Some(1),
                    selected: true,
                }],
                repositories: vec![ReviewRepositoryView {
                    key: "g".to_owned(),
                    name: "apex".to_owned(),
                    branch_label: "main".to_owned(),
                    files_label: "1 file changed".to_owned(),
                    additions: 2,
                    deletions: 1,
                    show_heading: true,
                    dirs: vec![ReviewDirView {
                        label: "src".to_owned(),
                        files: vec![file],
                    }],
                }],
                selected: Some(ReviewSelectedView {
                    key: "g".to_owned(),
                    path: "src/a.rs".to_owned(),
                    original_path: None,
                    repository_name: "apex".to_owned(),
                    kind_label: "Modified".to_owned(),
                    additions: 2,
                    deletions: 1,
                    binary: false,
                    submodule: false,
                    hunks: Vec::new(),
                    position_label: "1 of 1".to_owned(),
                    can_previous: false,
                    can_next: false,
                    looked_at: false,
                    mark_label: "Mark looked at".to_owned(),
                    mark_shortcut: "V".to_owned(),
                    can_mark: true,
                    comment: ReviewCommentView::default(),
                }),
                progress: ReviewProgressView::default(),
            }),
            ..ChangesView::default()
        }
    }

    #[test]
    fn the_review_and_the_panel_build() {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: ChangesView,
        }
        fn root(props: Root) -> Element {
            rsx! {
                Review { view: props.view.clone() }
                ChangesPanel { view: props.view.clone() }
            }
        }
        VirtualDom::new_with_props(root, Root { view: view() }).rebuild_in_place();
        let mut empty = view();
        if let Some(review) = empty.review.as_mut() {
            review.selected = None;
        }
        VirtualDom::new_with_props(root, Root { view: empty }).rebuild_in_place();
    }
}
