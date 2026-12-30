//! The Pull requests page (plan 01a2a1b0), drawn from `PullRequestsView`: a filter box, the saved
//! views as tabs, the filter and sort menus, and one list of pull requests from every repository.
//! It decides nothing: each label and each menu entry comes from the view, and each control sends
//! the `PullRequestsInput` the view gave it.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, PullRequestBadgeView, PullRequestFailuresView, PullRequestMenuView,
    PullRequestNameFormView, PullRequestRowView, PullRequestsInput, PullRequestsPhase,
    PullRequestsView, Tone,
};

use crate::chat::LiveStatus;
use crate::chat_list::ChoiceButton;
use crate::common::{Banner, ICON_REFRESH, Icon, send, tone};
use crate::issues::FilterBox;
use crate::open_in_tab::{ContextMenu, tab_attr};
use crate::popover_list::UnderlineTabs;
use crate::pull_request_filters::FilterRow;

fn input(input: PullRequestsInput) {
    send(Intent::PullRequests { input });
}

const FILTER_ID: &str = "pull-requests-filter";
const NAME_ID: &str = "pull-request-view-name";
const LIST_ID: &str = "pull-requests-list";
const DETAILS_ID: &str = "pull-request-failure-details";
const LOADING_MORE: &str = "Loading more pull requests…";
const ICON_WARNING: &str = "M12 4l9 16H3zM12 10v4M12 17v.01";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

/// The Pull requests tab.
#[component]
pub fn PullRequestsScreen(view: PullRequestsView) -> Element {
    let picks = view.tab_picks.clone();
    let loading = view.phase == PullRequestsPhase::Loading;
    rsx! {
        div { class: "issues prs",
            div { class: "issues-head",
                FilterBox {
                    id: FILTER_ID,
                    label: "Filter pull requests",
                    value: view.query.clone(),
                    placeholder: "Filter by title or number",
                    focus: 0u64,
                    oncommit: |text: String| input(PullRequestsInput::QueryCommitted { text }),
                }
                // Always drawn and as wide as the room left, so nothing beside it moves while a
                // refresh leaves it empty.
                div { class: "prs-status",
                    if !view.count_label.is_empty() {
                        span { class: "issues-synced", title: "{view.count_label}", "{view.count_label}" }
                    }
                    if let Some(fetched) = &view.fetched_label {
                        span { class: "issues-synced pr-fetched", "{fetched}" }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn icon prs-refresh",
                    "data-slot": "button",
                    aria_label: "Refresh pull requests",
                    aria_busy: "{loading}",
                    "data-tip": if loading { "Refreshing…" } else { "Refresh pull requests" },
                    disabled: loading,
                    onclick: |_| input(PullRequestsInput::Refresh),
                    Icon { d: ICON_REFRESH, class: loading.then_some("spinning") }
                }
            }
            LiveStatus { text: announcement(&view) }
            if view.offline {
                div { class: "issues-notice",
                    Banner {
                        // The header's own "Fetched" is hidden in a narrow window.
                        text: match &view.fetched_label {
                            Some(fetched) => format!("Offline: this is the copy on this device. {fetched}. Pull requests you opened stay readable."),
                            None => "Offline: pull requests you opened stay readable.".to_owned(),
                        },
                        tone: Tone::Warning,
                    }
                }
            }
            div { class: "plans-tabs issues-tabs",
                UnderlineTabs {
                    label: "Saved views",
                    tabs: view.tabs.clone(),
                    onpick: move |index: usize| {
                        if let Some(pick) = picks.get(index) {
                            input(pick.clone());
                        }
                    },
                }
                div { class: "issues-filters",
                    if let Some(menu) = view.view_menu.clone() {
                        ActionMenu { menu }
                    }
                    if let Some(save) = view.save.clone() {
                        button {
                            r#type: "button",
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            onclick: move |_| input(save.input.clone()),
                            "{save.label}"
                        }
                    }
                }
            }
            if let Some(form) = view.name_form.clone() {
                NameForm { form }
            }
            FilterRow { menus: view.menus.clone(), can_clear: view.can_clear }
            // Under the filters, so they stay where they are when one of these comes or goes.
            if let Some(error) = &view.error {
                div { class: "prs-notice t-danger",
                    div { class: "prs-notice-row",
                        Icon { d: ICON_WARNING }
                        span { class: "prs-notice-text", "{error}" }
                        if view.phase == PullRequestsPhase::Failed {
                            button {
                                r#type: "button",
                                class: "btn",
                                "data-slot": "button",
                                aria_label: "Retry loading pull requests",
                                onclick: |_| input(PullRequestsInput::Refresh),
                                "Retry"
                            }
                        }
                    }
                }
            }
            if let Some(failures) = view.failures.clone() {
                FailuresNotice { failures }
            }
            if let Some(stale) = &view.stale_label {
                div { class: "prs-stale", "{stale}" }
            }
            // Focusable from code only: where the focus goes when the notice is dismissed.
            div { id: LIST_ID, class: "issues-list", tabindex: "-1", aria_busy: "{loading}",
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                }
                if let Some(label) = &view.loading_label {
                    LoadingRows { label: label.clone() }
                }
                if !view.rows.is_empty() {
                    ul { class: "plans-rows", aria_label: "Pull requests",
                        for row in view.rows.iter() {
                            li { key: "{row.key}", class: "pr-li",
                                PullRequestRow { row: row.clone() }
                            }
                        }
                    }
                }
                if view.phase == PullRequestsPhase::LoadingMore {
                    div { class: "list-footer", span { class: "spinner", "{LOADING_MORE}" } }
                } else if view.can_load_more {
                    div { class: "list-footer prs-footer",
                        if let Some(error) = &view.more_error {
                            span { class: "prs-more-error", "Could not load more: {error}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            aria_label: if view.more_error.is_some() { "Try again to load more pull requests" } else { "Load more pull requests" },
                            onclick: |_| input(PullRequestsInput::LoadMore),
                            if view.more_error.is_some() { "Try again" } else { "Load more" }
                        }
                    }
                }
            }
        }
    }
}

/// What the page's one live region says: what it is doing, else what went wrong, else the count.
fn announcement(view: &PullRequestsView) -> String {
    if let Some(label) = &view.loading_label {
        return label.clone();
    }
    if view.phase == PullRequestsPhase::LoadingMore {
        return LOADING_MORE.to_owned();
    }
    let failures = view.failures.as_ref();
    let said: Vec<&str> = [
        view.error.as_deref(),
        failures.map(|f| f.summary.as_str()),
        failures.and_then(|f| f.error.as_deref()),
        view.more_error.as_deref(),
        view.stale_label.as_deref(),
        Some(view.count_label.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|text| !text.is_empty())
    .collect();
    said.join(". ")
}

/// What stands in for the rows while the list loads: a labelled line, then empty rows laid out as
/// the real ones, so the list keeps its shape.
#[component]
fn LoadingRows(label: String) -> Element {
    rsx! {
        div { class: "prs-loading",
            span { class: "conn-spinner", aria_hidden: "true" }
            "{label}"
        }
        ul { class: "plans-rows", aria_hidden: "true",
            for (n, width) in [62, 48, 74, 55, 40, 68, 52, 60].into_iter().enumerate() {
                li { key: "{n}", class: "pr-li",
                    div { class: "pr-row placeholder",
                        // A cell for each of a row's, in the same order.
                        for cell in 0..8 {
                            span {
                                key: "{cell}",
                                style: if cell == 2 { "width: {width}%" },
                                "\u{a0}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The one notice for every repository that could not be read: a summary, and each repository's
/// reason with the forge's own words under Details.
#[component]
fn FailuresNotice(failures: PullRequestFailuresView) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div { class: "prs-notice t-warning", role: "group", aria_label: "Repositories that could not be read",
            div { class: "prs-notice-row",
                Icon { d: ICON_WARNING }
                span { class: "prs-notice-text",
                    "{failures.summary}"
                    if let Some(error) = &failures.error {
                        span { class: "prs-notice-error", " Retry failed: {error}" }
                    }
                }
                div { class: "prs-notice-actions",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        "data-action": "pr-failure-details",
                        aria_expanded: "{open}",
                        aria_controls: DETAILS_ID,
                        onclick: move |_| open.toggle(),
                        if open() { "Hide details" } else { "Details" }
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: failures.retrying,
                        "data-tip": "Ask only these repositories again",
                        onclick: |_| input(PullRequestsInput::RetryFailed),
                        if failures.retrying { "Retrying…" } else { "Retry" }
                    }
                    button {
                        r#type: "button",
                        class: "btn icon",
                        "data-slot": "button",
                        aria_label: "Dismiss",
                        "data-tip": "Dismiss",
                        onclick: |_| {
                            // The button goes with the notice: the focus moves on to the list.
                            document::eval(&format!("document.getElementById('{LIST_ID}')?.focus();"));
                            input(PullRequestsInput::DismissFailures);
                        },
                        Icon { d: ICON_CLOSE }
                    }
                }
            }
            if open() {
                // It scrolls when it is long, so the keyboard has to reach it.
                div { id: DETAILS_ID, class: "prs-notice-details", role: "region", aria_label: "Why they could not be read", tabindex: "0",
                    for line in failures.lines.iter() {
                        div { key: "{line.repository}", class: "prs-notice-line",
                            div {
                                strong { "{line.repository}" }
                                " {line.reason}"
                            }
                            if let Some(detail) = &line.detail {
                                pre { "{detail}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The chosen saved view's actions: rename, move, delete.
#[component]
fn ActionMenu(menu: PullRequestMenuView) -> Element {
    let options = menu.options.clone();
    rsx! {
        div { class: "prs-menu", "data-menu": "view",
            ChoiceButton {
                label: menu.label.clone(),
                options: menu.options.iter().map(|o| (o.label.clone(), false)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(option) = options.get(index) {
                        input(option.input.clone());
                    }
                },
            }
        }
    }
}

/// The name a view is saved or renamed under.
#[component]
fn NameForm(form: PullRequestNameFormView) -> Element {
    let mut draft = use_signal(|| form.text.clone());
    use_effect(|| {
        document::eval(&format!(
            "const f = document.getElementById('{NAME_ID}'); if (f) {{ f.focus(); f.select(); }}"
        ));
    });
    let commit = move || {
        input(PullRequestsInput::NameChanged {
            text: draft.peek().clone(),
        });
        input(PullRequestsInput::CommitName);
    };
    rsx! {
        form {
            class: "prs-name",
            onsubmit: move |event| {
                event.prevent_default();
                commit();
            },
            label { class: "prs-name-label", r#for: NAME_ID, "{form.title}" }
            input {
                id: NAME_ID,
                class: "prs-name-input",
                r#type: "text",
                value: "{draft}",
                maxlength: "80",
                autocomplete: "off",
                spellcheck: false,
                placeholder: "Name",
                oninput: move |event| draft.set(event.value()),
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        input(PullRequestsInput::CancelName);
                    }
                },
            }
            button { r#type: "submit", class: "btn primary toolbar-btn", "data-slot": "button", "{form.confirm_label}" }
            button {
                r#type: "button",
                class: "btn toolbar-btn",
                "data-slot": "button",
                onclick: |_| input(PullRequestsInput::CancelName),
                "Cancel"
            }
            if let Some(error) = &form.error {
                span { class: "prs-name-error", role: "alert", "{error}" }
            }
        }
    }
}

/// One pull request, and under it the threads linked to it.
#[component]
fn PullRequestRow(row: PullRequestRowView) -> Element {
    let open = row.open.clone();
    let author = row.author.clone().unwrap_or_default();
    let mut menu_at = use_signal(|| None::<(f64, f64)>);
    let work = row.work.clone();
    let has_menu = work.is_some();
    rsx! {
        if let (Some((x, y)), Some(work)) = (menu_at(), work.clone()) {
            ContextMenu {
                x,
                y,
                on_close: move |()| menu_at.set(None),
                button {
                    r#type: "button",
                    role: "menuitem",
                    "data-action": "work-on-pr",
                    onclick: move |_| {
                        menu_at.set(None);
                        send(work.clone());
                    },
                    span { class: "menu-label", "Work on PR" }
                }
                button {
                    r#type: "button",
                    role: "menuitem",
                    onclick: {
                        let open = row.open.clone();
                        move |_| {
                            menu_at.set(None);
                            send(open.clone());
                        }
                    },
                    span { class: "menu-label", "Open pull request" }
                }
            }
        }
        button {
            oncontextmenu: move |event: MouseEvent| {
                if has_menu {
                    event.prevent_default();
                    let at = event.client_coordinates();
                    menu_at.set(Some((at.x, at.y)));
                }
            },
            r#type: "button",
            class: "pr-row",
            "data-tip": "Open this pull request",
            "data-tab": tab_attr(&row.open),
            onclick: move |_| send(open.clone()),
            span { class: "pr-state {tone(row.state_tone)}", role: "img", aria_label: "{row.state_label}",
                "{row.state_label}"
            }
            span { class: "issue-row-key", "{row.number_label}" }
            span { class: "issue-row-main",
                span { class: "issue-row-title", "{row.title}" }
                if row.draft {
                    span { class: "pr-draft", "Draft" }
                }
            }
            span { class: "pr-repo", title: "{row.repository}", "{row.repository}" }
            span { class: "pr-author", title: "{author}", "{author}" }
            Badge { badge: row.review.clone() }
            Badge { badge: row.checks.clone() }
            span { class: "issue-row-upd", "{row.updated_label.clone().unwrap_or_default()}" }
        }
        if !row.threads.is_empty() {
            div { class: "pr-threads",
                span { class: "pr-threads-label", "Threads" }
                for thread in row.threads.iter() {
                    {
                        let open = thread.open.clone();
                        rsx! {
                            button {
                                key: "{thread.title}",
                                r#type: "button",
                                class: "pr-thread",
                                onclick: move |_| send(open.clone()),
                                "{thread.title}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A review or checks state, or an empty cell when the forge's listing does not say.
#[component]
fn Badge(badge: Option<PullRequestBadgeView>) -> Element {
    match badge {
        Some(badge) => rsx! {
            span { class: "pr-badge {tone(badge.tone)}", "{badge.label}" }
        },
        None => rsx! {
            span { class: "pr-badge none", aria_hidden: "true" }
        },
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::{
        PullRequestFailureView, PullRequestThreadView, PullRequestsPage, RepositoryName,
    };

    use super::*;

    fn render(view: PullRequestsView) {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: PullRequestsView,
        }
        fn root(props: Root) -> Element {
            rsx! { PullRequestsScreen { view: props.view.clone() } }
        }
        let mut dom = VirtualDom::new_with_props(root, Root { view });
        dom.rebuild_in_place();
    }

    #[test]
    fn the_empty_page_and_a_page_of_rows_build() {
        let page = PullRequestsPage::new();
        let mut view = page.view(&[] as &[RepositoryName], &[], 0);
        render(view.clone());
        view.rows.push(PullRequestRowView {
            key: "r:3".to_owned(),
            number_label: "#3".to_owned(),
            title: "Speed up".to_owned(),
            repository: "apex".to_owned(),
            author: Some("alice".to_owned()),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            draft: true,
            review: Some(PullRequestBadgeView {
                label: "Approved".to_owned(),
                tone: Tone::Success,
            }),
            checks: None,
            updated_label: Some("2 h ago".to_owned()),
            threads: vec![PullRequestThreadView {
                title: "Speed it up".to_owned(),
                open: Intent::OpenChat { chat_id: None },
            }],
            open: Intent::OpenUrl {
                url: "https://example.test/pull/3".to_owned(),
            },
            work: None,
        });
        view.phase = PullRequestsPhase::Ready;
        view.loading_label = None;
        view.can_load_more = true;
        view.failures = Some(PullRequestFailuresView {
            summary: "apex could not be read".to_owned(),
            lines: vec![PullRequestFailureView {
                repository: "apex".to_owned(),
                reason: "GitHub did not answer (502)".to_owned(),
                detail: Some("HTTP 502".to_owned()),
            }],
            retrying: false,
            error: None,
        });
        render(view);
    }
}
