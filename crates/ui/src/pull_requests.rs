//! The Pull requests page (plan 01a2a1b0), drawn from `PullRequestsView`: a filter box, the saved
//! views as tabs, the filter and sort menus, and one list of pull requests from every repository.
//! It decides nothing: each label and each menu entry comes from the view, and each control sends
//! the `PullRequestsInput` the view gave it.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, PullRequestBadgeView, PullRequestMenuView, PullRequestNameFormView, PullRequestRowView,
    PullRequestsInput, PullRequestsView, Tone,
};

use crate::chat_list::ChoiceButton;
use crate::common::{Banner, ICON_REFRESH, Icon, send, tone};
use crate::issues::FilterBox;
use crate::open_in_tab::{ContextMenu, tab_attr};
use crate::popover_list::UnderlineTabs;

fn input(input: PullRequestsInput) {
    send(Intent::PullRequests { input });
}

const FILTER_ID: &str = "pull-requests-filter";
const NAME_ID: &str = "pull-request-view-name";

/// The Pull requests tab.
#[component]
pub fn PullRequestsScreen(view: PullRequestsView) -> Element {
    let picks = view.tab_picks.clone();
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
                span { class: "issues-synced", role: "status", "{view.count_label}" }
                if let Some(fetched) = &view.fetched_label {
                    span { class: "issues-synced pr-fetched", role: "status", "{fetched}" }
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn icon",
                    aria_label: "Refresh pull requests",
                    "data-tip": "Refresh pull requests",
                    onclick: |_| input(PullRequestsInput::Refresh),
                    Icon { d: ICON_REFRESH }
                }
            }
            if view.offline {
                div { class: "issues-notice",
                    Banner {
                        text: "Offline: this is the copy on this device. Pull requests you opened stay readable.".to_owned(),
                        tone: Tone::Warning,
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "issues-notice", Banner { text: error.clone(), tone: Tone::Danger } }
            }
            for failure in view.failures.iter() {
                div { key: "{failure}", class: "issues-notice",
                    Banner { text: failure.clone(), tone: Tone::Warning }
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
                            onclick: move |_| input(save.input.clone()),
                            "{save.label}"
                        }
                    }
                }
            }
            if let Some(form) = view.name_form.clone() {
                NameForm { form }
            }
            div { class: "prs-filters",
                for menu in view.menus.iter() {
                    FilterMenu { key: "{menu.id}", menu: menu.clone() }
                }
                if view.can_clear {
                    button {
                        r#type: "button",
                        class: "issues-filter-btn clear",
                        onclick: |_| input(PullRequestsInput::ClearFilters),
                        "Clear filters"
                    }
                }
            }
            div { class: "issues-list",
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                } else if view.rows.is_empty() && view.loading {
                    div { class: "empty", span { class: "spinner", "Loading…" } }
                } else {
                    if view.loading {
                        div { class: "updating", role: "status", span { class: "spinner", "Updating…" } }
                    }
                    ul { class: "plans-rows", aria_label: "Pull requests",
                        for row in view.rows.iter() {
                            li { key: "{row.key}", class: "pr-li",
                                PullRequestRow { row: row.clone() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A filter or sort menu: its name, the chosen entry, and the choices.
#[component]
fn FilterMenu(menu: PullRequestMenuView) -> Element {
    let options = menu.options.clone();
    rsx! {
        div { class: if menu.active { "prs-menu active" } else { "prs-menu" }, "data-menu": "{menu.id}",
            ChoiceButton {
                label: menu.label.clone(),
                options: menu.options.iter().map(|o| (o.label.clone(), o.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(option) = options.get(index) {
                        input(option.input.clone());
                    }
                },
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
            button { r#type: "submit", class: "btn primary toolbar-btn", "{form.confirm_label}" }
            button {
                r#type: "button",
                class: "btn toolbar-btn",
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
    use ot_app_core::{PullRequestThreadView, PullRequestsPage, RepositoryName};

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
        render(view);
    }
}
