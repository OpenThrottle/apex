//! The Issues browser (OT plan 01a2344c), drawn from `IssuesView`: a top bar of filters, the list of
//! issues and, beside it (wide) or instead of it (narrow), the open issue with its body, comments,
//! transitions and a comment composer, plus the "New issue" sheet. It decides nothing: every label,
//! enabled state and message comes from the view, and each control sends an `IssuesInput`.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, IssueCommentView, IssueDetailView, IssueRowView, IssuesInput, IssuesView,
    NewIssueSheetView, Tone,
};

use crate::common::{Banner, Modal, Pill, Segmented, Wide, open_url, send};
use crate::markdown::Markdown;
use crate::settings_rows::ScopeBar;

fn input(input: IssuesInput) {
    send(Intent::Issues { input });
}

/// The Issues tab.
#[component]
pub fn IssuesScreen(view: IssuesView) -> Element {
    let wide: Wide = use_context();
    let detail_only = !wide.0() && view.detail.is_some();
    rsx! {
        div { class: "issues",
            if !detail_only {
                TopBar { view: view.clone() }
                Notices { view: view.clone() }
            }
            div { class: if wide.0() { "issues-body wide" } else { "issues-body" },
                if !detail_only {
                    ListPane { view: view.clone() }
                }
                if let Some(detail) = &view.detail {
                    div { class: "issues-detail",
                        DetailPane { detail: detail.clone() }
                    }
                }
            }
            if let Some(sheet) = &view.new_issue {
                NewIssueSheet { sheet: sheet.clone() }
            }
        }
    }
}

/// A text box that edits a local draft and commits on Enter or blur.
#[component]
fn CommitBox(
    label: String,
    value: String,
    placeholder: String,
    oncommit: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(|| value.clone());
    let mut base = use_signal(|| value.clone());
    use_effect(use_reactive!(|value| {
        draft.set(value.clone());
        base.set(value);
    }));
    let mut commit = move || {
        let text = draft.peek().clone();
        if text != *base.peek() {
            base.set(text.clone());
            oncommit.call(text);
        }
    };
    rsx! {
        input {
            r#type: "text",
            class: "field issues-filter",
            value: "{draft}",
            placeholder: "{placeholder}",
            aria_label: "{label}",
            spellcheck: false,
            autocomplete: "off",
            oninput: move |event| draft.set(event.value()),
            onblur: move |_| commit(),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    commit();
                }
            },
        }
    }
}

#[component]
fn TopBar(view: IssuesView) -> Element {
    let assignee_items: Vec<(String, bool)> = view
        .assignee_choices
        .iter()
        .map(|choice| (choice.label.clone(), choice.selected))
        .collect();
    let modes: Vec<_> = view
        .assignee_choices
        .iter()
        .map(|choice| choice.mode)
        .collect();
    rsx! {
        div { class: "issues-bar",
            div { class: "issues-bar-row",
                if view.can_pick_repository {
                    ScopeBar {
                        label: view.repository_label.clone(),
                        groups: view.repository_groups.clone(),
                        selected_label: view.repository_name.clone(),
                        enabled: view.can_pick_repository,
                        onchange: |repository_id: Option<String>| {
                            if let Some(repository_id) = repository_id {
                                input(IssuesInput::SelectRepository { repository_id });
                            }
                        },
                    }
                } else {
                    span { class: "h2", "{view.repository_name}" }
                }
                if let Some(tracker) = &view.tracker_label {
                    span { class: "muted", "{tracker}" }
                }
                span { class: "spacer" }
                if view.can_clear_filters {
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: |_| input(IssuesInput::ClearFilters),
                        "{view.clear_filters_label}"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn",
                    disabled: !view.can_refresh,
                    onclick: |_| input(IssuesInput::Refresh),
                    "{view.refresh_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    disabled: !view.can_create,
                    title: if view.can_create { String::new() } else { view.create_disabled_reason.clone().unwrap_or_default() },
                    onclick: |_| input(IssuesInput::StartNewIssue),
                    "{view.new_issue_label}"
                }
            }
            div { class: "issues-bar-row",
                div { class: "chips", role: "radiogroup",
                    for choice in view.state_choices.iter() {
                        {
                            let state = choice.state;
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    r#type: "button",
                                    class: if choice.selected { "chip selected" } else { "chip" },
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    onclick: move |_| input(IssuesInput::SetState { state }),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                }
                Segmented {
                    label: "Assignee",
                    items: assignee_items,
                    onpick: move |index: usize| {
                        if let Some(mode) = modes.get(index) {
                            input(IssuesInput::SetAssigneeMode { mode: *mode });
                        }
                    },
                }
                if view.show_assignee_text {
                    CommitBox {
                        label: "Assignee",
                        value: view.assignee_text.clone(),
                        placeholder: view.assignee_placeholder.clone(),
                        oncommit: |text| input(IssuesInput::AssigneeCommitted { text }),
                    }
                }
                CommitBox {
                    label: "Label",
                    value: view.label_text.clone(),
                    placeholder: view.label_placeholder.clone(),
                    oncommit: |text| input(IssuesInput::LabelCommitted { text }),
                }
                CommitBox {
                    label: "Search",
                    value: view.query.clone(),
                    placeholder: view.query_placeholder.clone(),
                    oncommit: |text| input(IssuesInput::QueryCommitted { text }),
                }
            }
        }
    }
}

/// The unavailable banner and the error.
#[component]
fn Notices(view: IssuesView) -> Element {
    rsx! {
        if let Some(unavailable) = view.unavailable.clone() {
            div { class: "issues-notice",
                Banner { text: unavailable.message.clone(), tone: Tone::Warning }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: move |_| input(unavailable.action.clone()),
                    "{unavailable.action_label}"
                }
            }
        }
        if let Some(error) = &view.error {
            div { class: "issues-notice", Banner { text: error.clone(), tone: Tone::Danger } }
        }
    }
}

#[component]
fn ListPane(view: IssuesView) -> Element {
    let class = if view.detail.is_some() {
        "issues-list with-detail"
    } else {
        "issues-list"
    };
    rsx! {
        div { class: "{class}",
            if view.rows.is_empty() {
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                } else if view.loading {
                    div { class: "empty", span { class: "spinner", "Loading…" } }
                }
            } else {
                ul { class: "issue-rows",
                    for row in view.rows.iter() {
                        li { key: "{row.key}", IssueRow { row: row.clone() } }
                    }
                }
                if view.loading {
                    div { class: "list-footer", span { class: "spinner", "Loading…" } }
                }
            }
        }
    }
}

#[component]
fn IssueRow(row: IssueRowView) -> Element {
    let key = row.key.clone();
    rsx! {
        button {
            r#type: "button",
            class: if row.selected { "issue-row selected" } else { "issue-row" },
            aria_current: if row.selected { "true" } else { "false" },
            onclick: move |_| input(IssuesInput::OpenIssue { key: key.clone() }),
            div { class: "issue-row-head",
                span { class: "mono muted", "{row.display_key}" }
                span { class: "issue-row-title", "{row.title}" }
                Pill { label: row.state_label.clone(), tone: row.state_tone }
            }
            div { class: "issue-row-sub",
                for label in row.labels.iter() {
                    span { key: "{label}", class: "issue-label", "{label}" }
                }
                if let Some(assignees) = &row.assignees_label {
                    span { "{assignees}" }
                }
                if let Some(updated) = &row.updated_label {
                    span { "{updated}" }
                }
            }
        }
    }
}

#[component]
fn DetailPane(detail: IssueDetailView) -> Element {
    let mut menu_open = use_signal(|| false);
    let mut link_open = use_signal(|| false);
    let url = detail.url.clone();
    let link_enabled = detail.can_link_chat;
    let link_tip = if detail.can_link_chat {
        String::new()
    } else {
        detail.link_chat_disabled_reason.clone().unwrap_or_default()
    };
    let new_chat_tip = detail
        .link_new_chat_disabled_reason
        .clone()
        .unwrap_or_default();
    let menu_enabled = detail.can_transition && !detail.transitions.is_empty();
    let menu_tip = if detail.can_transition {
        String::new()
    } else {
        detail
            .transition_disabled_reason
            .clone()
            .unwrap_or_default()
    };
    rsx! {
        div { class: "issue-detail",
            header { class: "issue-head",
                div { class: "title-row",
                    span { class: "mono muted", "{detail.display_key}" }
                    Pill { label: detail.state_label.clone(), tone: detail.state_tone }
                    if detail.loading {
                        span { class: "spinner", "…" }
                    }
                }
                h2 { class: "h2 issue-title", "{detail.title}" }
                div { class: "issue-row-sub",
                    for label in detail.labels.iter() {
                        span { key: "{label}", class: "issue-label", "{label}" }
                    }
                    span { "{detail.assignees_label}" }
                    if let Some(byline) = &detail.byline {
                        span { "{byline}" }
                    }
                }
                div { class: "actions",
                    button {
                        r#type: "button",
                        class: "btn",
                        onclick: move |_| open_url(&url),
                        "{detail.open_label}"
                    }
                    div { class: "issue-menu",
                        button {
                            r#type: "button",
                            class: "btn",
                            disabled: !menu_enabled,
                            title: "{menu_tip}",
                            aria_haspopup: "menu",
                            aria_expanded: menu_open(),
                            onclick: move |_| menu_open.set(!menu_open()),
                            "{detail.transitions_label}"
                            if detail.transitions_loading || detail.transitioning.is_some() {
                                span { class: "spinner", "…" }
                            }
                        }
                        if menu_open() && menu_enabled {
                            div { class: "menu-backdrop", onclick: move |_| menu_open.set(false) }
                            div { class: "menu", role: "menu",
                                for transition in detail.transitions.iter() {
                                    {
                                        let id = transition.id.clone();
                                        rsx! {
                                            button {
                                                key: "{transition.id}",
                                                r#type: "button",
                                                role: "menuitem",
                                                onclick: move |_| {
                                                    menu_open.set(false);
                                                    input(IssuesInput::Transition { transition_id: id.clone() });
                                                },
                                                span { class: "menu-label", "{transition.label}" }
                                                Pill { label: transition.to_label.clone(), tone: transition.to_tone }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "issue-menu",
                        button {
                            r#type: "button",
                            class: "btn",
                            disabled: !link_enabled,
                            title: "{link_tip}",
                            aria_haspopup: "menu",
                            aria_expanded: link_open(),
                            onclick: move |_| link_open.set(!link_open()),
                            "{detail.link_chat_label}"
                            if detail.linking_chat {
                                span { class: "spinner", "…" }
                            }
                        }
                        if link_open() && link_enabled {
                            div { class: "menu-backdrop", onclick: move |_| link_open.set(false) }
                            div { class: "menu", role: "menu",
                                for choice in detail.link_chat_choices.iter() {
                                    {
                                        let chat_id = choice.chat_id.clone();
                                        rsx! {
                                            button {
                                                key: "{choice.chat_id}",
                                                r#type: "button",
                                                role: "menuitem",
                                                onclick: move |_| {
                                                    link_open.set(false);
                                                    input(IssuesInput::LinkToChat { chat_id: chat_id.clone() });
                                                },
                                                span { class: "menu-label", "{choice.title}" }
                                            }
                                        }
                                    }
                                }
                                if !detail.link_chat_choices.is_empty() {
                                    div { class: "menu-sep", role: "separator" }
                                }
                                button {
                                    r#type: "button",
                                    role: "menuitem",
                                    disabled: !detail.can_link_new_chat,
                                    title: "{new_chat_tip}",
                                    onclick: move |_| {
                                        link_open.set(false);
                                        input(IssuesInput::LinkToNewChat);
                                    },
                                    span { class: "menu-label", "{detail.link_new_chat_label}" }
                                }
                            }
                        }
                    }
                }
                if let Some(error) = &detail.transition_error {
                    div { class: "ws-error", role: "alert", "{error}" }
                }
                if let Some(status) = &detail.link_chat_status {
                    div { class: "ws-status", role: "status", "{status}" }
                }
                if let Some(error) = &detail.link_chat_error {
                    div { class: "ws-error", role: "alert", "{error}" }
                }
            }
            if let Some(error) = &detail.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(body) = &detail.body {
                section { class: "card pad", Markdown { doc: body.clone() } }
            } else if let Some(message) = &detail.body_empty_message {
                div { class: "subtitle", "{message}" }
            }
            h3 { class: "section", "{detail.comments_heading}" }
            if detail.comments.is_empty() {
                if let Some(message) = &detail.comments_empty_message {
                    div { class: "subtitle", "{message}" }
                }
            }
            for (index, comment) in detail.comments.iter().enumerate() {
                Comment { key: "{index}", comment: comment.clone() }
            }
            Composer { detail: detail.clone() }
        }
    }
}

#[component]
fn Comment(comment: IssueCommentView) -> Element {
    rsx! {
        section { class: "card pad issue-comment",
            div { class: "issue-comment-head",
                span { class: "issue-comment-author", "{comment.author}" }
                if let Some(created) = &comment.created_label {
                    span { class: "muted", "{created}" }
                }
            }
            Markdown { doc: comment.body.clone() }
        }
    }
}

#[component]
fn Composer(detail: IssueDetailView) -> Element {
    let tip = if detail.can_comment {
        String::new()
    } else {
        detail.comment_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "issue-composer",
            textarea {
                class: "field area",
                rows: "4",
                aria_label: "{detail.comment_label}",
                placeholder: "{detail.comment_placeholder}",
                value: "{detail.comment_draft}",
                oninput: move |event| input(IssuesInput::SetCommentDraft { text: event.value() }),
            }
            if let Some(error) = &detail.comment_error {
                div { class: "ws-error", role: "alert", "{error}" }
            }
            div { class: "actions",
                button {
                    r#type: "button",
                    class: "btn primary",
                    disabled: !detail.can_comment,
                    title: "{tip}",
                    onclick: |_| input(IssuesInput::SubmitComment),
                    "{detail.comment_label}"
                    if detail.comment_sending {
                        span { class: "spinner", "…" }
                    }
                }
            }
        }
    }
}

#[component]
fn NewIssueSheet(sheet: NewIssueSheetView) -> Element {
    rsx! {
        Modal {
            title: sheet.heading.clone(),
            onclose: move |()| input(IssuesInput::CancelNewIssue),
            footer: rsx! {
                if sheet.submitting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: |_| input(IssuesInput::CancelNewIssue),
                    "{sheet.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    disabled: !sheet.can_submit,
                    onclick: |_| input(IssuesInput::SubmitNewIssue),
                    "{sheet.submit_label}"
                }
            },
            div { class: "form",
                if let Some(error) = &sheet.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "{sheet.title_label}" }
                    input {
                        class: "field",
                        value: "{sheet.title}",
                        placeholder: "{sheet.title_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(IssuesInput::SetNewIssueTitle { text: event.value() }),
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "{sheet.body_label}" }
                    textarea {
                        class: "field area",
                        rows: "8",
                        value: "{sheet.body}",
                        placeholder: "{sheet.body_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(IssuesInput::SetNewIssueBody { text: event.value() }),
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "{sheet.labels_label}" }
                    input {
                        class: "field",
                        value: "{sheet.labels}",
                        placeholder: "{sheet.labels_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(IssuesInput::SetNewIssueLabels { text: event.value() }),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_app_core::issues::IssuesScreen;
    use ot_app_core::markdown::parse;
    use ot_app_core::{IssueRowView, IssueTransitionView};

    fn detail() -> IssueDetailView {
        IssueDetailView {
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            assignees: vec!["octo".to_owned()],
            assignees_label: "Assigned to octo".to_owned(),
            labels: vec!["bug".to_owned()],
            url: "https://example.com/42".to_owned(),
            open_label: "Open in GitHub".to_owned(),
            byline: Some("Opened by mona".to_owned()),
            body: Some(parse("Hello **world**")),
            body_text: "Hello **world**".to_owned(),
            body_empty_message: None,
            loading: false,
            error: None,
            comments_heading: "Comments".to_owned(),
            comments: vec![IssueCommentView {
                author: "mona".to_owned(),
                body: parse("A comment"),
                body_text: "A comment".to_owned(),
                created_label: Some("2 h ago".to_owned()),
            }],
            comments_empty_message: None,
            transitions_label: "Close or reopen".to_owned(),
            transitions: vec![IssueTransitionView {
                id: "close".to_owned(),
                label: "Close".to_owned(),
                to_label: "Closed".to_owned(),
                to_tone: Tone::Neutral,
            }],
            transitions_loading: false,
            can_transition: true,
            transition_disabled_reason: None,
            transitioning: None,
            transition_error: Some("Refused".to_owned()),
            comment_draft: "draft".to_owned(),
            comment_placeholder: "Leave a comment".to_owned(),
            comment_label: "Comment".to_owned(),
            can_comment: true,
            comment_disabled_reason: None,
            comment_sending: false,
            comment_error: Some("Failed".to_owned()),
            link_chat_label: "Link to chat".to_owned(),
            link_chat_choices: vec![ot_app_core::LinkChatChoiceView {
                chat_id: "c1".to_owned(),
                title: "Fix the flaky test".to_owned(),
            }],
            link_new_chat_label: "New chat".to_owned(),
            can_link_chat: true,
            link_chat_disabled_reason: None,
            can_link_new_chat: true,
            link_new_chat_disabled_reason: None,
            linking_chat: false,
            link_chat_status: Some("Linked to Fix the flaky test".to_owned()),
            link_chat_error: Some("Could not link".to_owned()),
        }
    }

    fn sheet() -> NewIssueSheetView {
        NewIssueSheetView {
            heading: "New issue in apex".to_owned(),
            title_label: "Title".to_owned(),
            title: String::new(),
            title_placeholder: "Title".to_owned(),
            body_label: "Description".to_owned(),
            body: String::new(),
            body_placeholder: "Describe".to_owned(),
            labels_label: "Labels".to_owned(),
            labels: String::new(),
            labels_placeholder: "bug, ui".to_owned(),
            submit_label: "Create issue".to_owned(),
            cancel_label: "Cancel".to_owned(),
            can_submit: false,
            submitting: false,
            error: Some("Refused".to_owned()),
        }
    }

    fn render(view: IssuesView, wide: bool) {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: IssuesView,
            wide: bool,
        }
        fn root(props: Root) -> Element {
            let wide = props.wide;
            let signal = use_signal(|| wide);
            use_context_provider(|| crate::common::Wide(signal));
            rsx! { IssuesScreen { view: props.view.clone() } }
        }
        let mut dom = VirtualDom::new_with_props(root, Root { view, wide });
        dom.rebuild_in_place();
    }

    #[test]
    fn the_empty_browser_builds() {
        render(IssuesScreen::default().view(), true);
    }

    #[test]
    fn rows_detail_and_sheet_build_wide_and_narrow() {
        let mut view = IssuesScreen::default().view();
        view.rows = vec![IssueRowView {
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            assignees: vec!["octo".to_owned()],
            assignees_label: Some("octo".to_owned()),
            labels: vec!["bug".to_owned()],
            updated_label: Some("Updated 2 h ago".to_owned()),
            url: "https://example.com/42".to_owned(),
            selected: true,
        }];
        view.detail = Some(detail());
        view.new_issue = Some(sheet());
        view.show_assignee_text = true;
        render(view.clone(), true);
        render(view, false);
    }
}
