//! The Issues browser (OT plan 01a2344c), drawn from `IssuesView`: a top bar of filters, the list of
//! issues and, beside it (wide) or instead of it (narrow), the open issue with its body, comments,
//! transitions and a comment composer, plus the "New issue" sheet. It decides nothing: every label,
//! enabled state and message comes from the view, and each control sends an `IssuesInput`. The
//! "…" menus, the in-place editor, the delete confirmation and the pickers are drawn here; the
//! picker's popover and rows are the shared ones in `picker.rs`.

use dioxus::prelude::*;
use ot_app_core::IssueAction;
use ot_app_core::{
    AssignYourselfView, DuplicatePromptView, Intent, IssueActionView, IssueChoicePickerView,
    IssueCommentView, IssueControlView, IssueDeleteView, IssueDetailView, IssueEditView,
    IssueLabelView, IssueMenuView, IssueRowView, IssueUserView, IssuesInput, IssuesView,
    NewIssueSheetView, Tone,
};

use crate::chat_list::ICON_MORE;
use crate::common::{Banner, Disclosure, Icon, Modal, Pill, Segmented, Wide, copy, open_url, send};
use crate::markdown::Markdown;
use crate::picker::{PickerShell, ViewRow};
use crate::settings_rows::ScopeBar;

/// The comment box's id, so Quote reply can focus it.
const COMMENT_BOX_ID: &str = "issue-comment-box";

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
                        DetailPane { detail: detail.clone(), picker: view.picker.clone() }
                    }
                }
            }
            if let Some(sheet) = &view.new_issue {
                NewIssueSheet { sheet: sheet.clone(), picker: view.picker.clone() }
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
                if let Some(control) = view.assignee_control.clone() {
                    PickerButton { control, picker: view.picker.clone(), inline: false,
                        if let Some(user) = &view.assignee_filter {
                            Avatar { user: user.clone() }
                            span { "{user.login}" }
                        }
                    }
                }
                if let Some(control) = view.label_control.clone() {
                    PickerButton { control, picker: view.picker.clone(), inline: false,
                        for label in view.label_filter.iter() {
                            LabelChip { key: "{label.name}", label: label.clone() }
                        }
                    }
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
                    LabelChip { key: "{label.name}", label: label.clone() }
                }
                if let Some(assignees) = &row.assignees_label {
                    for user in row.assignees.iter() {
                        Avatar { key: "{user.id}", user: user.clone() }
                    }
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
fn DetailPane(detail: IssueDetailView, picker: Option<IssueChoicePickerView>) -> Element {
    let mut menu_open = use_signal(|| false);
    let mut link_open = use_signal(|| false);
    let mut body_menu = use_signal(|| false);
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
                div { class: "issue-row-sub issue-meta",
                    if let Some(control) = detail.assignee_control.clone() {
                        PickerButton { control, picker: picker.clone(), inline: false,
                            for user in detail.assignees.iter() {
                                Avatar { key: "{user.id}", user: user.clone() }
                            }
                            span { "{detail.assignees_label}" }
                        }
                    } else {
                        for user in detail.assignees.iter() {
                            Avatar { key: "{user.id}", user: user.clone() }
                        }
                        span { "{detail.assignees_label}" }
                    }
                    if let Some(yourself) = detail.assign_yourself.clone() {
                        AssignYourself { yourself }
                    }
                    if let Some(control) = detail.label_control.clone() {
                        PickerButton {
                            text: if detail.labels.is_empty() { Some(control.label.clone()) } else { None },
                            control,
                            picker: picker.clone(),
                            inline: false,
                            for label in detail.labels.iter() {
                                LabelChip { key: "{label.name}", label: label.clone() }
                            }
                        }
                    } else {
                        for label in detail.labels.iter() {
                            LabelChip { key: "{label.name}", label: label.clone() }
                        }
                    }
                    if let Some(control) = detail.type_control.clone() {
                        PickerButton {
                            text: Some(detail.issue_type.as_ref().map_or_else(|| control.label.clone(), |t| t.name.clone())),
                            control,
                            picker: picker.clone(),
                            inline: false,
                        }
                    } else if let Some(kind) = &detail.issue_type {
                        span { "{kind.name}" }
                    }
                    if let Some(control) = detail.milestone_control.clone() {
                        PickerButton {
                            text: Some(detail.milestone.as_ref().map_or_else(|| control.label.clone(), |m| m.title.clone())),
                            control,
                            picker: picker.clone(),
                            inline: false,
                        }
                    } else if let Some(milestone) = &detail.milestone {
                        span { "{milestone.title}" }
                    }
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
                if let Some(status) = &detail.link_chat_status {
                    div { class: "ws-status", role: "status", "{status}" }
                }
            }
            if let Some(error) = &detail.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(edit) = &detail.editing {
                Editor { edit: edit.clone() }
            } else if detail.body.is_some() || detail.body_empty_message.is_some() {
                section { class: "card pad issue-comment", "data-quote-scope": "issue",
                    oncontextmenu: {
                        let has_menu = has_menu(&detail.menu);
                        move |event: Event<MouseData>| {
                            if has_menu {
                                event.prevent_default();
                                body_menu.set(true);
                            }
                        }
                    },
                    if has_menu(&detail.menu) {
                        div { class: "issue-comment-head",
                            span { class: "spacer" }
                            ItemMenu { menu: detail.menu.clone(), comment_id: None, scope: "issue", open: body_menu }
                        }
                    }
                    if let Some(body) = &detail.body {
                        Markdown { doc: body.clone() }
                    } else if let Some(message) = &detail.body_empty_message {
                        div { class: "subtitle", "{message}" }
                    }
                }
            }
            if let Some(delete) = &detail.pending_delete {
                DeleteDialog { delete: delete.clone() }
            }
            if let Some(prompt) = &detail.duplicate_prompt {
                DuplicateDialog { prompt: prompt.clone() }
            }
            h3 { class: "section", "{detail.comments_heading}" }
            if detail.comments.is_empty() {
                if let Some(message) = &detail.comments_empty_message {
                    div { class: "subtitle", "{message}" }
                }
            }
            for comment in detail.comments.iter() {
                Comment { key: "{comment.id}", comment: comment.clone() }
            }
            Composer { detail: detail.clone() }
        }
    }
}

#[component]
fn Comment(comment: IssueCommentView) -> Element {
    let menu_open = use_signal(|| false);
    if let Some(edit) = &comment.editing {
        return rsx! { Editor { edit: edit.clone() } };
    }
    let collapsed = comment.hidden_reason.is_some() && !comment.expanded;
    let id = comment.id.clone();
    let toggle_id = comment.id.clone();
    let with_menu = has_menu(&comment.menu);
    rsx! {
        section {
            class: if collapsed { "card pad issue-comment hidden" } else { "card pad issue-comment" },
            "data-quote-scope": "{comment.id}",
            oncontextmenu: move |event: Event<MouseData>| {
                if with_menu {
                    event.prevent_default();
                    let mut open = menu_open;
                    open.set(true);
                }
            },
            div { class: "issue-comment-head",
                span { class: "issue-comment-author", "{comment.author}" }
                if let Some(created) = &comment.created_label {
                    span { class: "muted", "{created}" }
                }
                span { class: "spacer" }
                if with_menu {
                    ItemMenu { menu: comment.menu.clone(), comment_id: Some(id), scope: comment.id.clone(), open: menu_open }
                }
            }
            if let Some(reason) = &comment.hidden_reason {
                div { class: "issue-hidden",
                    span { class: "muted", "{reason}" }
                    if let Some(label) = &comment.expand_label {
                        button {
                            r#type: "button",
                            class: "link",
                            aria_expanded: "{comment.expanded}",
                            onclick: move |_| input(IssuesInput::ToggleHiddenComment { comment_id: toggle_id.clone() }),
                            "{label}"
                        }
                    }
                }
            }
            if !collapsed {
                Markdown { doc: comment.body.clone() }
            }
            if let Some(delete) = &comment.pending_delete {
                DeleteDialog { delete: delete.clone() }
            }
        }
    }
}

fn has_menu(menu: &IssueMenuView) -> bool {
    !menu.copy_actions.is_empty() || !menu.actions.is_empty()
}

/// The text selected inside the element tagged `data-quote-scope=<scope>`, if any.
async fn selected_text(scope: &str) -> Option<String> {
    let json = serde_json::to_string(scope).ok()?;
    let mut eval = document::eval(&format!(
        r"const scope = {json};
        const selection = window.getSelection();
        let out = '';
        if (selection && !selection.isCollapsed && selection.anchorNode) {{
            const node = selection.anchorNode.nodeType === 1 ? selection.anchorNode : selection.anchorNode.parentElement;
            const host = node && node.closest('[data-quote-scope]');
            if (host && host.dataset.quoteScope === scope) out = selection.toString();
        }}
        dioxus.send(out);"
    ));
    let text = eval.recv::<String>().await.ok()?;
    (!text.trim().is_empty()).then_some(text)
}

/// The "…" button and its menu: the copy entries, then what can be done to the issue or comment.
/// `open` is shared with the card, whose context menu opens it too.
#[component]
fn ItemMenu(
    menu: IssueMenuView,
    comment_id: Option<String>,
    scope: String,
    open: Signal<bool>,
) -> Element {
    let mut open = open;
    rsx! {
        div { class: "issue-menu end",
            button {
                r#type: "button",
                class: "icon-btn",
                aria_label: "More actions",
                title: "More actions",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_MORE }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu", role: "menu",
                    for item in menu.copy_actions.iter().cloned() {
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
                    if !menu.copy_actions.is_empty() && !menu.actions.is_empty() {
                        hr {}
                    }
                    for action in menu.actions.iter().cloned() {
                        ActionItem {
                            key: "{action.label}",
                            action,
                            comment_id: comment_id.clone(),
                            scope: scope.clone(),
                            open,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ActionItem(
    action: IssueActionView,
    comment_id: Option<String>,
    scope: String,
    open: Signal<bool>,
) -> Element {
    let mut open = open;
    let mut expanded = use_signal(|| false);
    let tip = if action.enabled {
        String::new()
    } else {
        action.disabled_reason.clone().unwrap_or_default()
    };
    if action.id == IssueAction::Hide {
        let target = comment_id.clone().unwrap_or_default();
        return rsx! {
            button {
                r#type: "button",
                role: "menuitem",
                aria_haspopup: "menu",
                aria_expanded: "{expanded}",
                disabled: !action.enabled,
                title: "{tip}",
                onclick: move |_| expanded.toggle(),
                span { class: "menu-label", "{action.label}" }
                span { class: "menu-shortcut chevron", aria_hidden: "true", Disclosure { open: expanded() } }
            }
            if expanded() {
                div { class: "submenu", role: "menu",
                    for choice in action.hide_reasons.iter().cloned() {
                        button {
                            key: "{choice.label}",
                            r#type: "button",
                            role: "menuitem",
                            onclick: {
                                let target = target.clone();
                                move |_| {
                                    open.set(false);
                                    input(IssuesInput::HideComment {
                                        comment_id: target.clone(),
                                        reason: choice.reason,
                                    });
                                }
                            },
                            span { class: "menu-label", "{choice.label}" }
                        }
                    }
                }
            }
        };
    }
    let id = action.id;
    rsx! {
        button {
            r#type: "button",
            class: if action.destructive { "danger" } else { "" },
            role: "menuitem",
            disabled: !action.enabled,
            title: "{tip}",
            onclick: move |_| {
                open.set(false);
                let comment_id = comment_id.clone();
                match id {
                    IssueAction::QuoteReply => {
                        let scope = scope.clone();
                        spawn(async move {
                            let selection = selected_text(&scope).await;
                            input(IssuesInput::QuoteReply { comment_id, selection });
                        });
                    }
                    IssueAction::ReferenceInNewIssue => {
                        input(IssuesInput::ReferenceInNewIssue { comment_id });
                    }
                    IssueAction::Edit => input(IssuesInput::StartEdit { comment_id }),
                    IssueAction::Pin => input(IssuesInput::PinIssue),
                    IssueAction::Unpin => input(IssuesInput::UnpinIssue),
                    IssueAction::Unhide => {
                        if let Some(comment_id) = comment_id {
                            input(IssuesInput::UnhideComment { comment_id });
                        }
                    }
                    IssueAction::Delete => input(IssuesInput::RequestDelete { comment_id }),
                    // The submenu is drawn above.
                    IssueAction::Hide => {}
                }
            },
            span { class: "menu-label", "{action.label}" }
        }
    }
}

/// The editor that replaces the Markdown card: the title (for the issue) and a text area, with
/// Save and Cancel. Escape cancels; a failed save leaves it open with its text.
#[component]
fn Editor(edit: IssueEditView) -> Element {
    let tip = if edit.can_save {
        String::new()
    } else {
        edit.save_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        section {
            class: "card pad issue-editor",
            aria_label: "{edit.heading}",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    input(IssuesInput::CancelEdit);
                }
            },
            if let Some(title) = &edit.title {
                input {
                    r#type: "text",
                    class: "field",
                    aria_label: "Title",
                    initial_value: "{title}",
                    disabled: edit.saving,
                    spellcheck: false,
                    oninput: move |event| input(IssuesInput::SetEditDraft {
                        title: Some(event.value()),
                        body: None,
                    }),
                }
            }
            textarea {
                class: "field area",
                rows: "8",
                aria_label: "{edit.heading}",
                initial_value: "{edit.body}",
                disabled: edit.saving,
                onmounted: move |event| async move {
                    let _ = event.set_focus(true).await;
                },
                oninput: move |event| input(IssuesInput::SetEditDraft {
                    title: None,
                    body: Some(event.value()),
                }),
            }
            div { class: "actions",
                if edit.saving {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    disabled: edit.saving,
                    onclick: |_| input(IssuesInput::CancelEdit),
                    "{edit.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    disabled: !edit.can_save,
                    title: "{tip}",
                    onclick: |_| input(IssuesInput::SaveEdit),
                    "{edit.save_label}"
                }
            }
        }
    }
}

/// "Delete this issue?": names what goes and that it cannot be undone.
#[component]
fn DeleteDialog(delete: IssueDeleteView) -> Element {
    let tip = if delete.can_confirm {
        String::new()
    } else {
        delete.confirm_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        Modal {
            title: delete.heading.clone(),
            small: true,
            onclose: move |()| input(IssuesInput::CancelDelete),
            footer: rsx! {
                if delete.deleting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: |_| input(IssuesInput::CancelDelete),
                    "{delete.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn danger",
                    disabled: !delete.can_confirm,
                    title: "{tip}",
                    onclick: |_| input(IssuesInput::ConfirmDelete),
                    "{delete.confirm_label}"
                }
            },
            p { "{delete.message}" }
        }
    }
}

/// "Close as duplicate": asks for the original, then closes.
#[component]
fn DuplicateDialog(prompt: DuplicatePromptView) -> Element {
    let tip = if prompt.can_submit {
        String::new()
    } else {
        prompt.submit_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        Modal {
            title: prompt.heading.clone(),
            small: true,
            onclose: move |()| input(IssuesInput::CancelDuplicate),
            footer: rsx! {
                if prompt.submitting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: |_| input(IssuesInput::CancelDuplicate),
                    "{prompt.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    disabled: !prompt.can_submit,
                    title: "{tip}",
                    onclick: |_| input(IssuesInput::SubmitDuplicate),
                    "{prompt.submit_label}"
                }
            },
            div { class: "form",
                if let Some(error) = &prompt.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "{prompt.label}" }
                    input {
                        r#type: "text",
                        class: "field",
                        placeholder: "{prompt.placeholder}",
                        initial_value: "{prompt.draft}",
                        disabled: prompt.submitting,
                        spellcheck: false,
                        onmounted: move |event| async move {
                            let _ = event.set_focus(true).await;
                        },
                        oninput: move |event| input(IssuesInput::SetDuplicateDraft { text: event.value() }),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                input(IssuesInput::SubmitDuplicate);
                            }
                        },
                    }
                }
                if let Some(original) = &prompt.original {
                    div { class: "caption", "{original}" }
                }
            }
        }
    }
}

/// A person's picture, or their initial where the tracker has none.
#[component]
fn Avatar(user: IssueUserView) -> Element {
    rsx! {
        if let Some(url) = &user.avatar_url {
            img { class: "picker-avatar", src: "{url}", alt: "", title: "{user.login}" }
        } else {
            span { class: "picker-avatar initial", title: "{user.login}",
                "{user.login.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()}"
            }
        }
    }
}

/// A label in the tracker's colour (text colour from the view), or plain where it has none.
#[component]
fn LabelChip(label: IssueLabelView) -> Element {
    let style = label
        .color
        .as_ref()
        .map(|c| {
            format!(
                "background: {}; color: {}; border-color: {};",
                c.background, c.foreground, c.background
            )
        })
        .unwrap_or_default();
    rsx! {
        span { class: "issue-label", style: "{style}", title: label.description.clone().unwrap_or_default(), "{label.name}" }
    }
}

#[component]
fn AssignYourself(yourself: AssignYourselfView) -> Element {
    let tip = if yourself.enabled {
        String::new()
    } else {
        yourself.disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        button {
            r#type: "button",
            class: "link",
            disabled: !yourself.enabled,
            title: "{tip}",
            onclick: |_| input(IssuesInput::AssignYourself),
            "{yourself.label}"
        }
    }
}

/// A button that opens one of the screen's pickers and, while it is the open one, draws it below.
/// `text` and the children are what the button shows; `inline` puts the popover in the flow (in a
/// dialog, where an absolute one would be clipped).
#[component]
fn PickerButton(
    control: IssueControlView,
    picker: Option<IssueChoicePickerView>,
    inline: bool,
    text: Option<String>,
    children: Element,
) -> Element {
    let kind = control.kind;
    let tip = if control.enabled {
        String::new()
    } else {
        control.disabled_reason.clone().unwrap_or_default()
    };
    let open = picker.as_ref().filter(|p| p.kind == kind);
    rsx! {
        div { class: "issue-menu",
            button {
                r#type: "button",
                class: "issue-control",
                disabled: !control.enabled,
                title: "{tip}",
                aria_haspopup: "dialog",
                aria_expanded: "{open.is_some()}",
                aria_label: "{control.label}",
                onclick: move |_| input(IssuesInput::OpenPicker { kind }),
                if let Some(text) = &text {
                    span { "{text}" }
                }
                {children}
            }
            if let Some(picker) = open {
                IssuePicker { picker: picker.clone(), inline }
            }
        }
    }
}

/// An open assignee, label, type or milestone picker: the shared popover over the view's rows.
/// Closing it (Escape, a click outside, Done) applies what changed.
#[component]
fn IssuePicker(picker: IssueChoicePickerView, inline: bool) -> Element {
    let view = &picker.picker;
    rsx! {
        PickerShell {
            label: picker.title.clone(),
            class: if inline { "issue-picker inline" } else { "issue-picker down" },
            heading: picker.title.clone(),
            query: view.query.clone(),
            placeholder: picker.search_placeholder.clone(),
            enter_toggles: true,
            on_close: |()| input(IssuesInput::ClosePicker),
            on_query: |text: String| input(IssuesInput::SetPickerQuery { text }),
            on_type: |()| {},
            on_toggle: |()| input(IssuesInput::TogglePickerHighlighted),
            on_move: |step: isize| input(IssuesInput::MovePickerHighlight {
                delta: i32::try_from(step).unwrap_or(0),
            }),
            if picker.loading {
                span { class: "spinner", "Loading…" }
            }
            if let Some(yourself) = picker.assign_yourself.clone() {
                AssignYourself { yourself }
            }
            div { class: "target-groups",
                for row in view.rows.iter().cloned() {
                    ViewRow {
                        key: "{row.id}",
                        row,
                        single: view.single,
                        ontoggle: |id: String| input(IssuesInput::TogglePickerRow { id }),
                    }
                }
                if let Some(message) = &view.empty_message {
                    div { class: "caption", "{message}" }
                }
            }
            if let Some(reason) = &picker.apply_disabled_reason {
                div { class: "caption warn", "{reason}" }
            }
            div { class: "actions",
                if picker.can_clear && view.checked_count > 0 {
                    button {
                        r#type: "button",
                        class: "link",
                        onclick: |_| input(IssuesInput::ClearPicker),
                        "{picker.clear_label}"
                    }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    onclick: |_| input(IssuesInput::ClosePicker),
                    "Done"
                }
            }
        }
    }
}

#[component]
fn Composer(detail: IssueDetailView) -> Element {
    // Quote reply bumps the counter: focus the box so the quote can be answered at once.
    use_effect(use_reactive!(|detail| {
        if detail.comment_focus != 0 {
            document::eval(&format!(
                "document.getElementById('{COMMENT_BOX_ID}')?.focus();"
            ));
        }
    }));
    let tip = if detail.can_comment {
        String::new()
    } else {
        detail.comment_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "issue-composer",
            textarea {
                id: COMMENT_BOX_ID,
                class: "field area",
                rows: "4",
                aria_label: "{detail.comment_label}",
                placeholder: "{detail.comment_placeholder}",
                value: "{detail.comment_draft}",
                oninput: move |event| input(IssuesInput::SetCommentDraft { text: event.value() }),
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
fn NewIssueSheet(sheet: NewIssueSheetView, picker: Option<IssueChoicePickerView>) -> Element {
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
                if let Some(control) = sheet.label_control.clone() {
                    div { class: "form-field",
                        span { class: "field-label", "{sheet.labels_label}" }
                        PickerButton { control, picker: picker.clone(), inline: true,
                            if sheet.labels.is_empty() {
                                span { class: "muted", "None" }
                            }
                            for label in sheet.labels.iter() {
                                LabelChip { key: "{label.name}", label: label.clone() }
                            }
                        }
                    }
                }
                if let Some(control) = sheet.assignee_control.clone() {
                    div { class: "form-field",
                        span { class: "field-label", "{sheet.assignees_label}" }
                        PickerButton { control, picker: picker.clone(), inline: true,
                            if sheet.assignees.is_empty() {
                                span { class: "muted", "Nobody" }
                            }
                            for user in sheet.assignees.iter() {
                                span { key: "{user.id}", class: "issue-assignee",
                                    Avatar { user: user.clone() }
                                    "{user.login}"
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
    use super::*;
    use ot_app_core::issues::IssuesScreen;
    use ot_app_core::markdown::parse;
    use ot_app_core::{IssueRowView, IssueTransitionView};

    fn user(login: &str) -> ot_app_core::IssueUserView {
        ot_app_core::IssueUserView {
            id: login.to_owned(),
            login: login.to_owned(),
            name: None,
            avatar_url: None,
        }
    }

    fn label(name: &str) -> ot_app_core::IssueLabelView {
        ot_app_core::IssueLabelView {
            name: name.to_owned(),
            description: None,
            color: None,
        }
    }

    fn detail() -> IssueDetailView {
        IssueDetailView {
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            assignees: vec![user("octo")],
            assignees_label: "Assigned to octo".to_owned(),
            labels: vec![label("bug")],
            assignee_control: None,
            assign_yourself: None,
            label_control: None,
            issue_type: None,
            type_control: None,
            milestone: None,
            milestone_control: None,
            duplicate_prompt: None,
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
                id: "c1".to_owned(),
                url: None,
                menu: ot_app_core::IssueMenuView::default(),
                hidden_reason: None,
                expanded: true,
                expand_label: None,
                editing: None,
                pending_delete: None,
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
                asks_for_original: false,
            }],
            transitions_loading: false,
            can_transition: true,
            transition_disabled_reason: None,
            transitioning: None,
            comment_draft: "draft".to_owned(),
            comment_placeholder: "Leave a comment".to_owned(),
            comment_label: "Comment".to_owned(),
            can_comment: true,
            comment_disabled_reason: None,
            comment_sending: false,
            comment_focus: 0,
            menu: ot_app_core::IssueMenuView::default(),
            pinned: false,
            editing: None,
            pending_delete: None,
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
            labels: Vec::new(),
            label_control: None,
            assignees_label: "Assignees".to_owned(),
            assignees: Vec::new(),
            assignee_control: None,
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
            assignees: vec![user("octo")],
            assignees_label: Some("octo".to_owned()),
            labels: vec![label("bug")],
            updated_label: Some("Updated 2 h ago".to_owned()),
            url: "https://example.com/42".to_owned(),
            selected: true,
        }];
        view.detail = Some(detail());
        view.new_issue = Some(sheet());
        render(view.clone(), true);
        render(view, false);
    }

    #[test]
    fn menus_editor_delete_and_hidden_comments_build() {
        let mut detail = detail();
        let menu = ot_app_core::IssueMenuView {
            copy_actions: Vec::new(),
            actions: vec![ot_app_core::IssueActionView {
                id: IssueAction::Delete,
                label: "Delete".to_owned(),
                destructive: true,
                enabled: true,
                disabled_reason: None,
                hide_reasons: Vec::new(),
            }],
        };
        detail.menu = menu.clone();
        detail.comments[0].menu = menu;
        detail.comments[0].hidden_reason = Some("Hidden as spam".to_owned());
        detail.comments[0].expanded = false;
        detail.comments[0].expand_label = Some("Show hidden comment".to_owned());
        detail.pending_delete = Some(IssueDeleteView {
            heading: "Delete this issue?".to_owned(),
            message: "This cannot be undone.".to_owned(),
            confirm_label: "Delete issue".to_owned(),
            cancel_label: "Cancel".to_owned(),
            deleting: false,
            can_confirm: true,
            confirm_disabled_reason: None,
        });
        let mut view = IssuesScreen::default().view();
        view.detail = Some(detail.clone());
        render(view.clone(), true);
        detail.pending_delete = None;
        detail.editing = Some(IssueEditView {
            heading: "Edit issue".to_owned(),
            title: Some("Crash".to_owned()),
            body: "Hello".to_owned(),
            save_label: "Save".to_owned(),
            cancel_label: "Cancel".to_owned(),
            saving: false,
            can_save: false,
            save_disabled_reason: Some("Nothing changed".to_owned()),
        });
        view.detail = Some(detail);
        render(view, false);
    }
}
