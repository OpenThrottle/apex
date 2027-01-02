//! One pull request's page (plan 01a2a1b0), drawn from `PullRequestDetailView`: its header, five
//! tabs (Overview, Conversation, Checks, Commits and Files) and the tab on show. It decides
//! nothing: every label and every state comes from the view, and each control sends the
//! `PullRequestInput` or the intent the view gave it. The Files tab is the Changes view's own
//! diff panes (`changes::PullRequestReview`), not a second renderer.

use dioxus::prelude::*;
use ot_app_core::{
    ChangesInput, Intent, PullRequestCheckView, PullRequestChecksView, PullRequestCiView,
    PullRequestCommentView, PullRequestConversationView, PullRequestDetailView,
    PullRequestDiffMissingView, PullRequestFileNoteView, PullRequestFilesView,
    PullRequestGuideView, PullRequestInput, PullRequestMergeChoiceView, PullRequestMergeView,
    PullRequestMoreFilesView, PullRequestOverviewView, PullRequestPhase, PullRequestReviewBarView,
    PullRequestStackView, PullRequestTab, PullRequestThreadItemView, Tone,
};

use crate::changes::{DiffOptionsMenu, DraftActions, PullRequestReview, palette_name};
use crate::common::{Banner, ICON_REFRESH, Icon, send, tone};
use crate::markdown::Markdown;
use crate::popover_list::UnderlineTabs;

fn input(input: PullRequestInput) {
    send(Intent::PullRequest { input });
}

/// The pull request's page.
#[component]
pub fn PullRequestScreen(view: PullRequestDetailView) -> Element {
    let picks = view.tab_picks.clone();
    let forge = view.open_on_forge.clone();
    let work_on = view.work_on.clone();
    let tab = view.tab;
    let phase = view.phase;
    let status = match (view.loading, phase) {
        (true, PullRequestPhase::Loaded) => {
            format!("Refreshing pull request {}", view.number_label)
        }
        (true, _) => format!("Loading pull request {}", view.number_label),
        (false, _) => String::new(),
    };
    rsx! {
        div { class: "issues pr-page", "data-phase": phase_name(phase),
            // Always here, so a screen reader hears its text change.
            span { class: "visually-hidden", role: "status", "{status}" }
            div { class: "pr-head",
                div { class: "pr-title-row",
                    if !view.state_label.is_empty() {
                        span { class: "pr-state {tone(view.state_tone)}", "{view.state_label}" }
                    }
                    if view.draft {
                        span { class: "pr-draft", "Draft" }
                    }
                    if phase == PullRequestPhase::Loading {
                        span { class: "pr-state", Bar { width: 3 } }
                    }
                    h1 { class: "pr-title",
                        span { class: "pr-number", "{view.number_label}" }
                        if phase == PullRequestPhase::Loading {
                            " "
                            Bar { width: 20 }
                        } else {
                            " {view.title}"
                        }
                    }
                    div { class: "pr-title-actions",
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn icon",
                        "data-slot": "button",
                        aria_label: "Refresh pull request",
                        aria_busy: "{view.loading}",
                        "data-tip": "Refresh pull request",
                        onclick: |_| input(PullRequestInput::Refresh),
                        // In the icon's place, so no button moves when a refresh starts or ends.
                        if view.loading {
                            span { class: "conn-spinner", aria_hidden: "true" }
                        } else {
                            Icon { d: ICON_REFRESH }
                        }
                    }
                    {
                        let guide = view.files.guide.clone();
                        let (follow, generate) = (guide.can_follow, guide.can_generate);
                        rsx! {
                            button {
                                r#type: "button",
                                class: "btn toolbar-btn",
                                "data-slot": "button",
                                "data-action": "review-guide",
                                disabled: !follow && !generate,
                                "data-tip": guide
                                    .generate_disabled
                                    .clone()
                                    .unwrap_or_else(|| "An agent reads the diff and writes the order to read it in".to_owned()),
                                onclick: move |_| {
                                    input(
                                        if follow {
                                            PullRequestInput::FollowGuide
                                        } else {
                                            PullRequestInput::GenerateGuide
                                        },
                                    );
                                },
                                "{guide.header_label}"
                            }
                        }
                    }
                    if let Some(revert) = view.revert.clone() {
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            "data-action": "revert-pr",
                            disabled: !revert.enabled,
                            "data-tip": revert
                                .reason
                                .clone()
                                .unwrap_or_else(|| "Open a pull request that undoes this one".to_owned()),
                            onclick: |_| input(PullRequestInput::Revert),
                            if revert.busy {
                                "Reverting…"
                            } else {
                                "{revert.label}"
                            }
                        }
                    }
                    if let Some(work) = work_on {
                        button {
                            r#type: "button",
                            class: "btn primary toolbar-btn",
                            "data-slot": "button",
                            "data-tip": "Start a thread in a new worktree on this pull request's branch",
                            "data-action": "work-on-pr",
                            onclick: move |_| send(work.clone()),
                            "Work on PR"
                        }
                    }
                    if let Some(open) = forge {
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            "data-tip": "Open on the forge",
                            onclick: move |_| send(open.clone()),
                            "Open on the forge"
                        }
                    } else if phase == PullRequestPhase::Loading {
                        // Its address is not known yet: the button keeps its place.
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            disabled: true,
                            "data-tip": "The pull request has not loaded yet",
                            "Open on the forge"
                        }
                    }
                    }
                }
                div { class: "pr-meta caption",
                    if !view.repository.is_empty() {
                        span { "{view.repository}" }
                    }
                    if let Some(branches) = &view.branches {
                        span { class: "mono pr-branches", "{branches}" }
                    }
                    if let Some(byline) = &view.byline {
                        span { "{byline}" }
                    }
                    if phase == PullRequestPhase::Loading {
                        span { class: "mono pr-branches", Bar { width: 12 } }
                        Bar { width: 14 }
                    }
                    if let Some(fetched) = &view.fetched_label {
                        span { class: "pr-fetched", role: "status", "{fetched}" }
                    }
                }
                if let Some(via) = &view.via_label {
                    div { class: "pr-via caption", role: "status", "data-via": "true", "{via}" }
                }
                if let Some(hint) = &view.signed_out {
                    div { class: "pr-via caption",
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            disabled: true,
                            "data-tip": "{hint}",
                            title: "{hint}",
                            "Review (sign in first)"
                        }
                    }
                }
                if view.offline {
                    div { class: "pr-offline",
                        Banner {
                            text: "Offline: this is the copy on this device. A comment or review you write waits and is sent when the connection is back.".to_owned(),
                            tone: Tone::Warning,
                        }
                    }
                }
                for line in view.pending.iter() {
                    div { key: "{line}", class: "pr-pending caption", role: "status", "{line}" }
                }
            }
            div { class: "plans-tabs issues-tabs",
                UnderlineTabs {
                    label: "Pull request",
                    tabs: view.tabs.clone(),
                    onpick: move |index: usize| {
                        if let Some(tab) = picks.get(index) {
                            input(PullRequestInput::SelectTab { tab: *tab });
                        }
                    },
                }
            }
            if let (Some(error), true) = (&view.error, phase != PullRequestPhase::Failed) {
                div { class: "issues-notice", Banner { text: error.clone(), tone: Tone::Danger } }
            }
            match (phase, tab) {
                (PullRequestPhase::Failed, _) => rsx! {
                    Failed { error: view.error.clone().unwrap_or_default(), offline: view.offline }
                },
                (PullRequestPhase::Loading, PullRequestTab::Files) => rsx! {
                    div { class: "task-changes pr-files",
                        GuidePanel { guide: view.files.guide.clone() }
                        LoadingBody { tab }
                    }
                },
                (PullRequestPhase::Loading, _) => rsx! { LoadingBody { tab } },
                (_, PullRequestTab::Overview) => rsx! {
                    Overview { overview: view.overview.clone(), runs: view.automation_runs.clone() }
                },
                (_, PullRequestTab::Conversation) => rsx! { Conversation { conversation: view.conversation.clone() } },
                (_, PullRequestTab::Checks) => rsx! { Checks { checks: view.checks.clone() } },
                (_, PullRequestTab::Commits) => rsx! {
                    div { class: "pr-body",
                        if let Some(note) = &view.commits_note {
                            p { class: "caption", "{note}" }
                        } else if view.commits.is_empty() {
                            div { class: "empty", "This pull request has no commits." }
                        }
                        ul { class: "pr-list", aria_label: "Commits",
                            for commit in view.commits.iter() {
                                li { key: "{commit.sha}", class: "pr-item",
                                    span { class: "mono pr-sha", title: "{commit.sha}", "{commit.short_sha}" }
                                    span { class: "pr-item-main", "{commit.headline}" }
                                    if let Some(author) = &commit.author {
                                        span { class: "caption", "{author}" }
                                    }
                                }
                            }
                        }
                    }
                },
                (_, PullRequestTab::Files) => rsx! { Files { files: view.files.clone() } },
            }
        }
    }
}

const fn phase_name(phase: PullRequestPhase) -> &'static str {
    match phase {
        PullRequestPhase::Loading => "loading",
        PullRequestPhase::Loaded => "loaded",
        PullRequestPhase::Failed => "failed",
    }
}

/// A bar where a line of text will be, `width` em wide and as tall as the line.
#[component]
fn Bar(width: u32) -> Element {
    rsx! { span { class: "pr-bar", aria_hidden: "true", style: "width: {width}em", "\u{a0}" } }
}

/// The page when nothing is known and nothing is on its way. Offline, trying again is no use: the
/// page is read by itself once the daemon is back.
#[component]
fn Failed(error: String, offline: bool) -> Element {
    rsx! {
        div { class: "pr-body",
            div { class: "empty pr-failed", role: "alert",
                if !offline {
                    strong { "Could not load this pull request" }
                }
                span { class: "pr-failed-why", "{error}" }
                if !offline {
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        "data-action": "pr-try-again",
                        onclick: |_| input(PullRequestInput::Refresh),
                        "Try again"
                    }
                }
            }
        }
    }
}

/// What stands in for a tab until the pull request is known, laid out as the tab will be. A screen
/// reader gets the page's status line instead.
#[component]
fn LoadingBody(tab: PullRequestTab) -> Element {
    match tab {
        PullRequestTab::Overview => rsx! {
            div { class: "pr-body pr-overview", aria_hidden: "true",
                section { class: "pr-section",
                    h2 { class: "pr-heading", "Description" }
                    for (n, width) in [38, 44, 31, 41, 24].into_iter().enumerate() {
                        Bar { key: "{n}", width }
                    }
                }
                aside { class: "pr-side",
                    // Most pull requests opened here are open, and those have the merge control.
                    section { class: "pr-section",
                        h2 { class: "pr-heading", "Merge" }
                        Bar { width: 10 }
                        div { class: "pr-comment", Bar { width: 15 } }
                        div { class: "pr-comment",
                            for (n, width) in [17, 12, 19, 14].into_iter().enumerate() {
                                Bar { key: "{n}", width }
                            }
                        }
                        Bar { width: 9 }
                    }
                    section { class: "pr-section",
                        h2 { class: "pr-heading", "Status" }
                        for (n, (label, value)) in [(5, 14), (6, 5), (4, 11), (4, 5)].into_iter().enumerate() {
                            div { key: "{n}", class: "pr-fact",
                                Bar { width: label }
                                Bar { width: value }
                            }
                        }
                    }
                    section { class: "pr-section",
                        h2 { class: "pr-heading", "Reviewers" }
                        div { class: "pr-fact",
                            Bar { width: 6 }
                            Bar { width: 5 }
                        }
                    }
                    section { class: "pr-section",
                        h2 { class: "pr-heading", "Labels" }
                        div { class: "pr-labels",
                            Bar { width: 4 }
                            Bar { width: 6 }
                        }
                    }
                }
            }
        },
        PullRequestTab::Conversation => rsx! {
            div { class: "pr-body", aria_hidden: "true",
                for (heading, widths) in [("Comments", [32, 24]), ("Review threads", [28, 36])] {
                    section { key: "{heading}", class: "pr-section",
                        h2 { class: "pr-heading", "{heading}" }
                        for (n, width) in widths.into_iter().enumerate() {
                            div { key: "{n}", class: "pr-comment",
                                Bar { width: 8 }
                                Bar { width }
                            }
                        }
                    }
                }
            }
        },
        PullRequestTab::Checks | PullRequestTab::Commits => rsx! {
            div { class: "pr-body", aria_hidden: "true",
                ul { class: "pr-list",
                    for (n, width) in [22, 30, 18, 26, 20].into_iter().enumerate() {
                        li { key: "{n}", class: "pr-item",
                            Bar { width: 4 }
                            Bar { width }
                        }
                    }
                }
            }
        },
        PullRequestTab::Files => rsx! {
            div { class: "review-panes", aria_hidden: "true",
                div { class: "review-files",
                    div { class: "review-files-list",
                        for (n, width) in [9, 12, 10, 13, 8].into_iter().enumerate() {
                            Bar { key: "{n}", width }
                        }
                    }
                }
                div { class: "pr-body",
                    for (n, width) in [26, 34, 20, 38, 30, 24, 33].into_iter().enumerate() {
                        Bar { key: "{n}", width }
                    }
                }
            }
        },
    }
}

/// The merge methods, one chosen: a radio group, so Tab stops once and the arrow keys choose.
#[component]
fn MergeMethods(choices: Vec<PullRequestMergeChoiceView>) -> Element {
    let ids: Vec<String> = choices.iter().map(|c| c.id.clone()).collect();
    let current = choices.iter().position(|c| c.selected).unwrap_or(0);
    rsx! {
        div {
            class: "segmented pr-merge-methods",
            role: "radiogroup",
            aria_label: "Merge method",
            onkeydown: move |event| {
                let next = match event.key() {
                    Key::ArrowRight | Key::ArrowDown => current + 1,
                    Key::ArrowLeft | Key::ArrowUp => current + ids.len().saturating_sub(1),
                    _ => return,
                };
                event.prevent_default();
                let next = next % ids.len().max(1);
                if let Some(id) = ids.get(next) {
                    input(PullRequestInput::SetMergeMethod { id: id.clone() });
                    document::eval(
                        &format!(
                            "requestAnimationFrame(() => document.querySelectorAll('.pr-merge-methods > .seg')[{next}]?.focus());",
                        ),
                    );
                }
            },
            for (index , choice) in choices.iter().enumerate() {
                {
                    let id = choice.id.clone();
                    rsx! {
                        button {
                            key: "{choice.id}",
                            r#type: "button",
                            class: if choice.selected { "seg selected" } else { "seg" },
                            role: "radio",
                            aria_checked: "{choice.selected}",
                            tabindex: if index == current { "0" } else { "-1" },
                            onclick: move |_| input(PullRequestInput::SetMergeMethod { id: id.clone() }),
                            "{choice.label}"
                        }
                    }
                }
            }
        }
    }
}

/// The merge control: how to merge, the commit message, Merge, and Auto-merge.
#[component]
fn Merge(merge: PullRequestMergeView) -> Element {
    rsx! {
        section { class: "pr-section pr-merge", aria_label: "Merge",
            h2 { class: "pr-heading", "Merge" }
            if let Some(caution) = &merge.caution {
                p { class: "pr-merge-caution", role: "note", "{caution}" }
            }
            MergeMethods { choices: merge.choices.clone() }
            if let Some(note) = &merge.methods_note {
                p { class: "caption", "{note}" }
            }
            if merge.show_message {
                input {
                    class: "pr-textarea",
                    aria_label: "Commit title",
                    value: "{merge.title}",
                    oninput: |event| input(PullRequestInput::MergeTitleText { text: event.value() }),
                }
                textarea {
                    class: "pr-textarea",
                    aria_label: "Commit body",
                    rows: "6",
                    value: "{merge.body}",
                    oninput: |event| input(PullRequestInput::MergeBodyText { text: event.value() }),
                }
                if let Some(note) = &merge.credits_note {
                    p { class: "caption", "{note}" }
                }
            }
            div { class: "pr-review-row",
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn",
                    "data-slot": "button",
                    disabled: !merge.can_merge,
                    "data-tip": merge.merge_disabled.clone().unwrap_or_default(),
                    onclick: |_| input(PullRequestInput::SubmitMerge),
                    "{merge.merge_label}"
                }
            }
            if let Some(reason) = &merge.merge_disabled {
                p { class: "caption", "{reason}" }
            }
            label { class: "pr-auto-merge",
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: merge.auto_merge,
                    disabled: !merge.can_auto_merge,
                    "data-tip": merge.auto_merge_disabled.clone().unwrap_or_default(),
                    onchange: |event| input(PullRequestInput::SetAutoMerge { on: event.checked() }),
                }
                span { "{merge.auto_merge_label}" }
            }
            if let Some(reason) = &merge.auto_merge_disabled {
                p { class: "caption", "Auto-merge: {reason}" }
            }
        }
    }
}

/// The stack this pull request is in: its layers, bottom first, with Merge stack and Rebase stack.
#[component]
fn Stack(stack: PullRequestStackView) -> Element {
    rsx! {
        section { class: "pr-section pr-stack", aria_label: "Stack",
            h2 { class: "pr-heading", "Stack" }
            p { class: "caption", "{stack.base_label}" }
            ol { class: "pr-stack-layers",
                for layer in stack.layers.iter() {
                    {
                        let open = layer.open.clone();
                        rsx! {
                            li {
                                key: "{layer.number_label}",
                                class: if layer.current { "pr-stack-layer current" } else { "pr-stack-layer" },
                                aria_current: if layer.current { "page" } else { "false" },
                                div { class: "pr-stack-layer-head",
                                    if let Some(intent) = open {
                                        button {
                                            r#type: "button",
                                            class: "btn link mono",
                                            "data-slot": "button",
                                            onclick: move |_| send(intent.clone()),
                                            "{layer.number_label}"
                                        }
                                    } else {
                                        span { class: "mono", "{layer.number_label}" }
                                    }
                                    span { class: "pr-stack-layer-title", "{layer.title}" }
                                    if let Some(label) = &layer.status_label {
                                        span { class: "{tone(layer.status_tone)} pr-stack-status", "{label}" }
                                    }
                                }
                                span { class: "caption mono", "{layer.branches}" }
                                if let Some(detail) = &layer.detail {
                                    if layer.status_label.is_some() {
                                        span { class: "caption", "{detail}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "pr-review-row",
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn",
                    "data-slot": "button",
                    disabled: !stack.can_merge,
                    "data-tip": stack.merge_disabled.clone().unwrap_or_default(),
                    onclick: |_| input(PullRequestInput::MergeStack),
                    "{stack.merge_label}"
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    disabled: !stack.can_rebase,
                    "data-tip": stack.rebase_disabled.clone().unwrap_or_default(),
                    onclick: |_| input(PullRequestInput::RebaseStack),
                    "{stack.rebase_label}"
                }
            }
            if let Some(reason) = &stack.merge_disabled {
                if stack.running.is_none() {
                    p { class: "caption", "Merge stack: {reason}" }
                }
            }
            if let Some(running) = &stack.running {
                p { class: "caption", role: "status", "{running}" }
            }
            if let Some(summary) = &stack.summary {
                p { class: "{tone(stack.summary_tone)} pr-summary", role: "status", "{summary}" }
            }
        }
    }
}

#[component]
fn Overview(
    overview: PullRequestOverviewView,
    runs: Option<ot_app_core::AutomationRunsAboutView>,
) -> Element {
    rsx! {
        div { class: "pr-body pr-overview",
            section { class: "pr-section", aria_label: "Description",
                h2 { class: "pr-heading", "Description" }
                if let Some(doc) = overview.description.clone() {
                    Markdown { doc }
                } else {
                    p { class: "caption", "No description." }
                }
                if let Some(runs) = runs {
                    crate::automation_runs::RunsAbout { view: runs }
                }
            }
            aside { class: "pr-side",
                if let Some(stack) = overview.stack.clone() {
                    Stack { stack }
                }
                if let Some(merge) = overview.merge.clone() {
                    Merge { merge }
                }
                section { class: "pr-section", aria_label: "Status",
                    h2 { class: "pr-heading", "Status" }
                    for fact in overview.facts.iter() {
                        div { key: "{fact.label}", class: "pr-fact",
                            span { class: "caption", "{fact.label}" }
                            match fact.tone {
                                Some(t) => rsx! { span { class: "{tone(t)} pr-fact-value", "{fact.value}" } },
                                None => rsx! { span { class: "pr-fact-value", "{fact.value}" } },
                            }
                        }
                    }
                }
                section { class: "pr-section", aria_label: "Reviewers",
                    h2 { class: "pr-heading", "Reviewers" }
                    if let Some(note) = &overview.reviewers_note {
                        p { class: "caption", "{note}" }
                    } else if overview.reviewers.is_empty() {
                        p { class: "caption", "No reviewers yet." }
                    }
                    for reviewer in overview.reviewers.iter() {
                        div { key: "{reviewer.login}", class: "pr-fact",
                            span { "{reviewer.login}" }
                            span { class: "{tone(reviewer.tone)} pr-fact-value", "{reviewer.state_label}" }
                        }
                    }
                }
                section { class: "pr-section", aria_label: "Labels",
                    h2 { class: "pr-heading", "Labels" }
                    if overview.labels.is_empty() {
                        p { class: "caption", "No labels." }
                    }
                    div { class: "pr-labels",
                        for label in overview.labels.iter() {
                            span { key: "{label}", class: "tag", "{label}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Comment(comment: PullRequestCommentView) -> Element {
    rsx! {
        article { class: "pr-comment",
            header { class: "pr-comment-head",
                span { class: "pr-comment-author", "{comment.author}" }
                if let Some(when) = &comment.when {
                    span { class: "caption", "{when}" }
                }
            }
            Markdown { doc: comment.body.clone() }
        }
    }
}

#[component]
fn Conversation(conversation: PullRequestConversationView) -> Element {
    let new = conversation.new_comment.clone();
    rsx! {
        div { class: "pr-body",
            section { class: "pr-section", aria_label: "Comments",
                h2 { class: "pr-heading", "Comments" }
                if let Some(note) = &conversation.comments_note {
                    p { class: "caption", "{note}" }
                } else if conversation.comments.is_empty() {
                    p { class: "caption", "No comments yet." }
                }
                for comment in conversation.comments.iter() {
                    Comment { key: "{comment.key}", comment: comment.clone() }
                }
            }
            section { class: "pr-section", aria_label: "Review threads",
                h2 { class: "pr-heading", "Review threads" }
                if let Some(note) = &conversation.threads_note {
                    p { class: "caption", "{note}" }
                } else if conversation.threads.is_empty() {
                    p { class: "caption", "No review threads." }
                }
                for thread in conversation.threads.iter() {
                    Thread { key: "{thread.id}{thread.location}", thread: thread.clone() }
                }
            }
            section { class: "pr-section pr-new", aria_label: "Add a comment",
                h2 { class: "pr-heading", "Add a comment" }
                textarea {
                    class: "pr-textarea",
                    aria_label: "Comment",
                    placeholder: "Leave a comment",
                    rows: "3",
                    value: "{new.text}",
                    oninput: |event| input(PullRequestInput::CommentText { text: event.value() }),
                }
                div { class: "pr-actions",
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        disabled: !new.can_send,
                        "data-tip": new.disabled_reason.clone().unwrap_or_default(),
                        onclick: |_| input(PullRequestInput::SubmitComment),
                        "Comment"
                    }
                    for choice in new.reviews.iter() {
                        {
                            let kind = choice.kind;
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    r#type: "button",
                                    class: "btn toolbar-btn",
                                    "data-slot": "button",
                                    disabled: choice.disabled_reason.is_some(),
                                    "data-tip": choice.disabled_reason.clone().unwrap_or_default(),
                                    "data-action": "send-review",
                                    onclick: move |_| input(PullRequestInput::SendReview { kind }),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                    if let Some(reason) = &new.disabled_reason {
                        span { class: "caption", "{reason}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Thread(thread: PullRequestThreadItemView) -> Element {
    let (reply_id, resolve_id) = (thread.id.clone(), thread.id.clone());
    let resolved = thread.resolved;
    rsx! {
        div { class: if thread.resolved { "pr-thread-card resolved" } else { "pr-thread-card" },
            div { class: "pr-thread-head",
                span { class: "mono pr-thread-location", "{thread.location}" }
                if thread.resolved {
                    span { class: "tag", "Resolved" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    disabled: thread.reply_disabled.is_some(),
                    "data-tip": thread.reply_disabled.clone().unwrap_or_default(),
                    onclick: move |_| input(PullRequestInput::StartReply { thread_id: reply_id.clone() }),
                    "Reply"
                }
                if let Some(label) = &thread.resolve_label {
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        disabled: thread.resolve_disabled.is_some(),
                        "data-tip": thread.resolve_disabled.clone().unwrap_or_default(),
                        onclick: move |_| input(PullRequestInput::SetResolved {
                            thread_id: resolve_id.clone(),
                            resolved: !resolved,
                        }),
                        "{label}"
                    }
                }
            }
            for comment in thread.comments.iter() {
                Comment { key: "{comment.key}", comment: comment.clone() }
            }
            if let Some(reply) = &thread.reply {
                div { class: "pr-reply",
                    textarea {
                        class: "pr-textarea",
                        aria_label: "Reply",
                        placeholder: "Reply to this thread",
                        rows: "2",
                        value: "{reply.text}",
                        oninput: |event| input(PullRequestInput::ReplyText { text: event.value() }),
                    }
                    div { class: "pr-actions",
                        button {
                            r#type: "button",
                            class: "btn primary toolbar-btn",
                            "data-slot": "button",
                            disabled: !reply.can_send,
                            onclick: |_| input(PullRequestInput::SubmitReply),
                            "Reply"
                        }
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            onclick: |_| input(PullRequestInput::CancelReply),
                            "Cancel"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Checks(checks: PullRequestChecksView) -> Element {
    rsx! {
        div { class: "pr-body",
            if let Some(approve) = checks.approve_runs.clone() {
                div { class: "pr-actions",
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        "data-action": "approve-runs",
                        disabled: !approve.enabled,
                        onclick: |_| input(PullRequestInput::ApproveRuns),
                        if approve.busy {
                            "Approving…"
                        } else {
                            "{approve.label}"
                        }
                    }
                    if let Some(reason) = &approve.reason {
                        span { class: "caption", "{reason}" }
                    }
                }
            }
            if let Some(ci) = checks.ci.clone() {
                CiJobs { ci }
            }
            if !checks.summary.is_empty() {
                p { class: "pr-summary", role: "status", "{checks.summary}" }
            }
            if let Some(note) = &checks.note {
                p { class: "caption", "{note}" }
            }
            ul { class: "pr-list", aria_label: "Checks",
                for (n, check) in checks.checks.iter().enumerate() {
                    li { key: "{n}-{check.name}", class: "pr-item", Check { check: check.clone() } }
                }
            }
        }
    }
}

/// A pipeline's jobs by stage, with the open job's log below them.
#[component]
fn CiJobs(ci: PullRequestCiView) -> Element {
    rsx! {
        section { class: "pr-ci", aria_label: "Pipeline jobs",
            div { class: "pr-actions",
                p { class: "pr-summary", role: "status", "Pipeline: {ci.summary}" }
                if let Some(open) = ci.open.clone() {
                    button {
                        r#type: "button",
                        class: "link",
                        "data-tip": "Open the pipeline on the forge",
                        onclick: move |_| send(open.clone()),
                        "Open pipeline"
                    }
                }
            }
            if let Some(error) = &ci.error {
                p { class: "caption", role: "alert", "{error}" }
            }
            for stage in ci.stages.iter() {
                h4 { key: "{stage.name}", class: "pr-ci-stage", "{stage.name}" }
                ul { class: "pr-list", aria_label: "{stage.name} jobs",
                    for job in stage.jobs.iter() {
                        li { key: "{job.id}", class: "pr-item", "data-job": "{job.id}",
                            span { class: "pr-check-state {tone(job.tone)}", "{job.status_label}" }
                            span { class: "pr-item-main", "{job.name}" }
                            if let Some(duration) = &job.duration {
                                span { class: "caption", "{duration}" }
                            }
                            {
                                let id = job.id.clone();
                                let label = if job.open { "Hide log" } else { "Log" };
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "link",
                                        "data-action": "ci-log",
                                        onclick: move |_| input(PullRequestInput::OpenCiLog { job_id: id.clone() }),
                                        "{label}"
                                    }
                                }
                            }
                            if job.can_retry {
                                {
                                    let id = job.id.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "btn toolbar-btn",
                                            "data-slot": "button",
                                            "data-action": "ci-retry",
                                            disabled: job.retrying,
                                            onclick: move |_| input(PullRequestInput::RetryCiJob { job_id: id.clone() }),
                                            if job.retrying {
                                                "Retrying…"
                                            } else {
                                                "Retry"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    if let (true, Some(log)) = (job.open, ci.log.clone()) {
                        div { class: "pr-ci-log", aria_label: "Log of {log.job_name}",
                            div { class: "pr-actions",
                                strong { "{log.job_name}" }
                                if log.live {
                                    span { class: "caption", "Live: read again every few seconds" }
                                }
                                if log.loading {
                                    span { class: "caption", "Loading…" }
                                }
                                button {
                                    r#type: "button",
                                    class: "link",
                                    onclick: |_| input(PullRequestInput::CloseCiLog),
                                    "Close"
                                }
                            }
                            if let Some(note) = &log.note {
                                p { class: "caption", "{note}" }
                            }
                            if let Some(error) = &log.error {
                                p { class: "caption", role: "alert", "{error}" }
                            }
                            pre { class: "code pr-ci-log-text", tabindex: "0", "{log.text}" }
                        }
                    }
                    }
                }
            }
        }
    }
}

#[component]
fn Check(check: PullRequestCheckView) -> Element {
    rsx! {
        span { class: "pr-check-state {tone(check.tone)}", "{check.state_label}" }
        span { class: "pr-item-main", "{check.name}" }
        if let Some(open) = check.open.clone() {
            button {
                r#type: "button",
                class: "link",
                "data-tip": "Open this check on the forge",
                onclick: move |_| send(open.clone()),
                "Details"
            }
        }
    }
}

/// Why there is no diff, with Try again. The button keeps its place while it asks.
#[component]
fn DiffMissing(missing: PullRequestDiffMissingView) -> Element {
    rsx! {
        div { class: "empty pr-failed pr-diff-missing", role: "status",
            strong { "The diff could not be loaded" }
            span { class: "pr-failed-why", "{missing.reason}." }
            button {
                r#type: "button",
                class: "btn primary toolbar-btn",
                "data-slot": "button",
                "data-action": "pr-try-again",
                disabled: !missing.can_retry,
                onclick: |_| input(PullRequestInput::Refresh),
                if missing.retrying {
                    "Trying again…"
                } else {
                    "Try again"
                }
            }
        }
    }
}

/// The row under the last file: how many are loaded of how many, and the button for the next page.
/// It stays pressable to the keyboard while it loads, so the focus is not lost on it.
#[component]
fn MoreFiles(more: PullRequestMoreFilesView) -> Element {
    rsx! {
        div { class: "review-more",
            span { class: "caption", role: "status", "{more.count_label}" }
            if let Some(error) = &more.error {
                span { class: "review-more-error", role: "alert", "{error}." }
            }
            if let Some(note) = &more.note {
                span { class: "caption", "{note}" }
            }
            if let Some(label) = &more.button_label {
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    "data-action": "pr-load-more",
                    aria_busy: "{more.loading}",
                    aria_disabled: "{!more.can_load}",
                    onclick: |_| input(PullRequestInput::LoadMoreFiles),
                    "{label}"
                }
            }
            if let Some(open) = more.open.clone() {
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    onclick: move |_| send(open.clone()),
                    "See all files on the forge"
                }
            }
        }
    }
}

/// Why the forge gave no diff of a file, with the way to it there.
#[component]
fn FileNote(note: PullRequestFileNoteView) -> Element {
    rsx! {
        div { class: "review-diff-note review-file-note",
            span { "{note.text}" }
            if let Some(open) = note.open.clone() {
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    "data-action": "pr-file-on-forge",
                    onclick: move |_| send(open.clone()),
                    "Open on the forge"
                }
            }
        }
    }
}

/// The Files tab: the Changes view's own diff panes and options menu.
#[component]
fn Files(files: PullRequestFilesView) -> Element {
    let on = use_callback(|review: ChangesInput| input(PullRequestInput::Review { input: review }));
    let drafts = DraftActions {
        edit: use_callback(|id| input(PullRequestInput::EditDraft { id })),
        delete: use_callback(|id| input(PullRequestInput::DeleteDraft { id })),
        cancel: use_callback(|()| input(PullRequestInput::CancelDraftEdit)),
    };
    // Each stop of the guide brings its hunk into view.
    let scroll_to = files
        .guide
        .following
        .then(|| files.guide.step_label.clone());
    use_effect(use_reactive!(|scroll_to| {
        if scroll_to.is_some() {
            document::eval(
                "requestAnimationFrame(() => { const h = document.getElementById('guide-current'); \
                 if (h) h.scrollIntoView({ block: 'center', inline: 'nearest' }); });",
            );
        }
    }));
    if files.loading {
        return rsx! {
            div { class: "task-changes pr-files",
                span { class: "visually-hidden", role: "status", "Loading the files" }
                GuidePanel { guide: files.guide.clone() }
                if let Some(bar) = files.bar.clone() {
                    ReviewBar { bar }
                }
                LoadingBody { tab: PullRequestTab::Files }
            }
        };
    }
    let Some(review) = files.review.clone() else {
        return rsx! {
            div { class: "pr-body",
                GuidePanel { guide: files.guide.clone() }
                if let Some(bar) = files.bar.clone() {
                    ReviewBar { bar }
                }
                if let Some(missing) = files.diff_missing.clone() {
                    DiffMissing { missing }
                }
                if let Some(message) = &files.message {
                    div { class: "empty", "{message}" }
                }
            }
        };
    };
    let options = review.options;
    let instead = match (files.diff_missing.clone(), files.waiting.clone()) {
        (Some(missing), _) => Some(rsx! { DiffMissing { missing } }),
        (None, Some(waiting)) => Some(rsx! {
            div { class: "empty pr-diff-missing", role: "status", "{waiting}" }
        }),
        (None, None) => None,
    };
    rsx! {
        div {
            class: "task-changes pr-files",
            "data-diff-palette": palette_name(options.palette),
            if files.diff_missing.is_none() {
                div { class: "task-changes-bar",
                    span { class: "spacer" }
                    DiffOptionsMenu { options }
                }
            }
            GuidePanel { guide: files.guide.clone() }
            if let Some(bar) = files.bar.clone() {
                ReviewBar { bar }
            }
            PullRequestReview {
                review,
                on,
                drafts,
                instead,
                notice: files.notice.clone(),
                more: files.more.clone().map(|more| rsx! { MoreFiles { more } }),
                note: files.file_note.clone().map(|note| rsx! { FileNote { note } }),
            }
        }
    }
}

/// The review guide: Generate, or its summary and stops, with Previous and Next while it is followed.
/// A guide written for an older head commit says so, with Regenerate.
#[component]
fn GuidePanel(guide: PullRequestGuideView) -> Element {
    let started = !guide.status.is_empty();
    rsx! {
        section {
            class: if guide.stale { "pr-guide stale" } else { "pr-guide" },
            aria_label: "Review guide",
            "data-guide-state": if guide.writing { "writing" } else if guide.stale { "stale" } else if guide.following { "following" } else if started { "ready" } else { "none" },
            div { class: "pr-guide-row",
                span { class: "pr-guide-title", "Review guide" }
                if guide.writing {
                    span { class: "conn-spinner", role: "status", aria_label: "Writing the guide" }
                }
                if started {
                    span { class: "caption", "{guide.status}" }
                }
                span { class: "spacer" }
                if guide.can_follow {
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        "data-action": "guide-follow",
                        onclick: |_| input(PullRequestInput::FollowGuide),
                        "Follow guide"
                    }
                }
                if guide.following {
                    span { class: "pr-guide-step", role: "status", "{guide.step_label}" }
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        "data-action": "guide-previous",
                        disabled: !guide.can_previous,
                        onclick: |_| input(PullRequestInput::GuideStep { next: false }),
                        "Previous"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        "data-action": "guide-next",
                        disabled: !guide.can_next,
                        onclick: |_| input(PullRequestInput::GuideStep { next: true }),
                        "Next"
                    }
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        "data-action": "guide-stop",
                        onclick: |_| input(PullRequestInput::StopGuide),
                        "Stop"
                    }
                }
                button {
                    r#type: "button",
                    class: if started { "btn toolbar-btn" } else { "btn primary toolbar-btn" },
                    "data-slot": "button",
                    "data-action": "guide-generate",
                    disabled: !guide.can_generate,
                    "data-tip": guide.generate_disabled.clone().unwrap_or_default(),
                    onclick: |_| input(PullRequestInput::GenerateGuide),
                    "{guide.generate_label}"
                }
            }
            if guide.stale {
                div { class: "pr-guide-note", role: "status",
                    "New commits were pushed after this guide was written, so its hunks may no longer match. Regenerate it to follow the current diff."
                }
            }
            if let Some(error) = &guide.error {
                div { class: "pr-guide-note error", role: "alert", "{error}" }
            }
            if !started && !guide.writing && guide.error.is_none() {
                div { class: "caption",
                    "An agent reads the pull request and writes the order to read it in, with a reason for each hunk and flags on the risky ones."
                }
            }
            if let Some(summary) = &guide.summary {
                p { class: "pr-guide-summary", "{summary}" }
            }
            if !guide.steps.is_empty() && !guide.stale {
                ol { class: "pr-guide-steps", aria_label: "Guide steps",
                    for (n , step) in guide.steps.iter().enumerate() {
                        li {
                            key: "{n}",
                            class: if step.current { "pr-guide-stop current" } else { "pr-guide-stop" },
                            button {
                                r#type: "button",
                                class: "pr-guide-stop-btn",
                                "data-action": "guide-goto",
                                onclick: move |_| input(PullRequestInput::GuideGoto { index: u32::try_from(n).unwrap_or(u32::MAX) }),
                                span { class: "mono pr-guide-where", "{step.label}" }
                                span { class: "pr-guide-why", "{step.why}" }
                                if step.look_closely.is_some() {
                                    span { class: "pr-guide-flag", "Look closely" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The pending review: the drafts waiting, the verdict, an optional summary and Submit review.
/// Drafts the pull request has moved past are listed here, unsent, with Delete.
#[component]
fn ReviewBar(bar: PullRequestReviewBarView) -> Element {
    rsx! {
        section { class: "pr-review-bar", aria_label: "Pending review",
            div { class: "pr-review-row",
                span { class: "pr-review-count", role: "status", "{bar.count_label}" }
                div { class: "pr-review-kinds", role: "radiogroup", aria_label: "Review verdict",
                    for choice in bar.choices.iter() {
                        {
                            let kind = choice.kind;
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    r#type: "button",
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    class: if choice.selected { "btn toolbar-btn selected" } else { "btn toolbar-btn" },
                                    "data-slot": "button",
                                    disabled: choice.disabled_reason.is_some(),
                                    "data-tip": choice.disabled_reason.clone().unwrap_or_default(),
                                    onclick: move |_| input(PullRequestInput::SetReviewKind { kind }),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn",
                    "data-slot": "button",
                    disabled: !bar.can_submit,
                    "data-tip": bar.disabled_reason.clone().unwrap_or_default(),
                    onclick: |_| input(PullRequestInput::SubmitReview),
                    "Submit review"
                }
            }
            textarea {
                class: "pr-textarea",
                aria_label: "Review summary",
                placeholder: "Summary (optional)",
                rows: "1",
                value: "{bar.summary}",
                oninput: |event| input(PullRequestInput::SummaryText { text: event.value() }),
            }
            if let Some(note) = &bar.outdated_note {
                p { class: "caption pr-outdated-note", "{note}" }
                for draft in bar.outdated.iter() {
                    {
                        let id = draft.id.clone();
                        rsx! {
                            div { key: "{draft.id}", class: "diff-comment outdated",
                                span { class: "mono caption", "{draft.location}" }
                                p { class: "diff-comment-body", "{draft.body}" }
                                div { class: "diff-comment-actions",
                                    span { class: "tag", "Outdated" }
                                    button {
                                        class: "link",
                                        onclick: move |_| input(PullRequestInput::DeleteDraft { id: id.clone() }),
                                        "Delete"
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

#[cfg(test)]
mod tests {
    use ot_app_core::{DiffOptions, PullRequestPage};

    use super::*;

    fn render(view: PullRequestDetailView) {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: PullRequestDetailView,
        }
        fn root(props: Root) -> Element {
            rsx! { PullRequestScreen { view: props.view.clone() } }
        }
        let mut dom = VirtualDom::new_with_props(root, Root { view });
        dom.rebuild_in_place();
    }

    #[test]
    fn every_tab_of_an_empty_page_builds() {
        for tab in PullRequestTab::ALL {
            let mut view = PullRequestPage::new().view("apex", 0, DiffOptions::default());
            view.tab = tab;
            render(view);
        }
    }
}
