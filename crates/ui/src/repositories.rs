//! Repositories: the list (board 3) and the page (board 4). The list is grouped rows with the
//! columns every row has on the right and the sparse open-work column beside the name; the page is
//! a title bar (the shell draws it from `RepositoryDetailView::toolbar`), a tab strip, the tab's
//! cards and a rail. They share `page.rs`, the `pg-*` styles and the Projects screens' pieces.
//! Everything shown comes from the model; nothing here decides anything.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, RepositoriesInput, RepositoriesTab, RepositoriesView, RepositoryDetailInput,
    RepositoryDetailView, RepositoryGroupView, RepositoryRowView, RepositoryTab, StepDirection,
    Tone, UnderlineTabView,
};

use crate::badge::{Badge, BadgeSize};
use crate::chat_list::ChoiceButton;
use crate::common::{ICON_CHEVRON_DOWN, Icon, KeyHints, Modal, Pill, send, tone};
use crate::issues::FilterBox;
use crate::open_in_tab::tab_attr;
use crate::page::{ICON_BUILDING, ICON_CHEVRON, ListGroup, ListKeys, PageKey, PageKeys};
use crate::popover_list::UnderlineTabs;
use crate::repository_sheets::{AddSheet, EmptyActions, PublishButton};
use crate::shell::ScreenBanner;
use crate::skills_tab::{
    SkillKey, SkillKeys, SkillsCard, SkillsKeyStrip, SkillsRail, SkillsTab, key_choice,
};

fn list_input(input: RepositoriesInput) {
    send(Intent::Repositories { input });
}

fn page_input(input: RepositoryDetailInput) {
    send(Intent::RepositoryDetail { input });
}

/// The Repositories list (board 3): filter, Group, Sort and the "Clone repository" split button
/// in the header, the four tabs, rows grouped by owner and the key strip.
#[component]
pub fn RepositoriesScreen(view: RepositoriesView) -> Element {
    let groups = view.group_choices.clone();
    let sorts = view.sort_choices.clone();
    let tabs: Vec<UnderlineTabView> = view
        .tabs
        .iter()
        .map(|t| UnderlineTabView::new(t.label.clone(), Some(t.count), t.selected).with_dot(t.tone))
        .collect();
    let tab_inputs: Vec<RepositoriesTab> = view.tabs.iter().map(|t| t.tab).collect();
    let add_primary = view.add_primary.clone();
    let (group_label, sort_label) = (view.group_label.clone(), view.sort_label.clone());
    rsx! {
        div { class: "issues repo-list", "data-list-keys": "",
            ListKeys {
                onnew: move |()| {
                    if add_primary.enabled {
                        send(Intent::AddRepository {
                            input: ot_app_core::AddRepositoryInput::Open {
                                action: add_primary.action,
                            },
                        });
                    }
                },
            }
            div { class: "issues-head",
                FilterBox {
                    id: "repositories-filter",
                    label: "{view.filter_label}",
                    value: view.filter.clone(),
                    placeholder: view.filter_placeholder.clone(),
                    focus: 0_u64,
                    oncommit: |text: String| list_input(RepositoriesInput::SetFilter { text }),
                }
                div { class: "plans-toolbar-actions",
                    ChoiceButton {
                        label: group_label.clone(),
                        options: groups.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = groups.get(index) {
                                list_input(RepositoriesInput::SetGroupBy {
                                    group_by: choice.group_by,
                                });
                            }
                        },
                    }
                    ChoiceButton {
                        label: sort_label.clone(),
                        options: sorts.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = sorts.get(index) {
                                list_input(RepositoriesInput::SetSort {
                                    sort: choice.sort,
                                });
                            }
                        },
                    }
                    SplitAdd {
                        primary: view.add_primary.clone(),
                        secondary: view.add_secondary.clone(),
                        more_label: view.more_add_label.clone(),
                    }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "plans-tabs issues-tabs",
                UnderlineTabs {
                    label: "{view.tabs_label}",
                    tabs,
                    onpick: move |index: usize| {
                        if let Some(tab) = tab_inputs.get(index) {
                            list_input(RepositoriesInput::SetTab { tab: *tab });
                        }
                    },
                }
            }
            div { class: "issues-list",
                if let Some(message) = &view.empty_message {
                    div { class: "empty", {crate::os_words::words(&message)} }
                    if !view.empty_actions.is_empty() {
                        EmptyActions { actions: view.empty_actions.clone() }
                    }
                } else {
                    for group in view.groups.iter() {
                        RepositoryGroup {
                            key: "{group.label}",
                            group: group.clone(),
                            view: view.clone(),
                        }
                    }
                }
            }
            KeyHints {
                hints: view.key_hints.iter().map(|h| (h.keys.clone(), h.label.clone())).collect::<Vec<_>>(),
                end: None,
            }
            if let Some(add) = &view.add {
                AddSheet { view: add.clone() }
            }
        }
    }
}

/// The add button: the first action (N), and a chevron menu of the others.
#[component]
fn SplitAdd(
    primary: ot_app_core::AddActionView,
    secondary: Vec<ot_app_core::AddActionView>,
    more_label: String,
) -> Element {
    let mut open = use_signal(|| false);
    let open_action = |action| {
        send(Intent::AddRepository {
            input: ot_app_core::AddRepositoryInput::Open { action },
        });
    };
    let split = !secondary.is_empty();
    rsx! {
        div {
            class: if split { "split-btn" } else { "split-btn single" },
            onkeydown: move |event| {
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                r#type: "button",
                class: "btn primary toolbar-btn",
                "data-slot": "button",
                aria_keyshortcuts: "N",
                disabled: !primary.enabled,
                "data-tip": primary.disabled_reason.clone().unwrap_or_default(),
                onclick: {
                    let action = primary.action;
                    move |_| open_action(action)
                },
                "{primary.label}"
                kbd { class: "issues-kbd", aria_hidden: "true", "N" }
            }
            if split {
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn split-more",
                    "data-slot": "button",
                    aria_label: "{more_label}",
                    aria_haspopup: "menu",
                    aria_expanded: "{open()}",
                    onclick: move |_| open.toggle(),
                    Icon { d: ICON_CHEVRON_DOWN, class: "split-more-icon" }
                }
            }
            if split && open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu split-menu", role: "menu",
                    for item in secondary.iter().cloned() {
                        button {
                            key: "{item.label}",
                            role: "menuitem",
                            disabled: !item.enabled,
                            "data-tip": item.disabled_reason.clone().unwrap_or_default(),
                            onclick: move |_| {
                                open.set(false);
                                open_action(item.action);
                            },
                            "{item.label}"
                        }
                    }
                }
            }
        }
    }
}

/// An owner's header over its rows.
#[component]
fn RepositoryGroup(group: RepositoryGroupView, view: RepositoriesView) -> Element {
    rsx! {
        ListGroup {
            label: group.label.clone(),
            count: group.count,
            note: None::<String>,
            group_tone: group.tone,
            show_header: group.show_header,
            for row in group.rows.iter() {
                li { key: "{row.id}",
                    RepositoryRow { row: row.clone(), view: view.clone() }
                }
            }
        }
    }
}

/// One repository on one 44px line: icon, owner and name, the sparse open-work column, then the
/// columns every row has (default branch, checkouts, project badges, updated).
#[component]
fn RepositoryRow(row: RepositoryRowView, view: RepositoriesView) -> Element {
    let columns = &view.columns;
    let class = format!(
        "pg-row repo-row{}{}{}{}{}",
        if columns.open_work { "" } else { " no-work" },
        if columns.default_branch {
            ""
        } else {
            " no-branch"
        },
        if columns.checkouts { "" } else { " no-co" },
        if columns.projects { "" } else { " no-proj" },
        if columns.updated { "" } else { " no-upd" },
    );
    let id = row.id.clone();
    let key_id = row.id.clone();
    let work_tone = row.open_work.as_ref().map_or("t-neutral", |w| tone(w.tone));
    let names = row.project_names.join("\n");
    let checkouts_class = if row.missing_checkout_count > 0 {
        "repo-row-co t-warning"
    } else if row.checkout_count == 0 {
        "repo-row-co muted"
    } else {
        "repo-row-co"
    };
    rsx! {
        div {
            class: "{class}",
            role: "link",
            tabindex: "0",
            "data-tab": tab_attr(&Intent::OpenRepository { repository_id: id.clone() }),
            onclick: move |_| send(Intent::OpenRepository { repository_id: id.clone() }),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    event.prevent_default();
                    send(Intent::OpenRepository { repository_id: key_id.clone() });
                }
            },
            Icon { d: ICON_BUILDING, class: "repo-row-icon" }
            span { class: "repo-row-name",
                if let Some(owner) = &row.owner {
                    span { class: "repo-row-owner", "{owner} /" }
                }
                span { class: "repo-row-repo", "{row.name}" }
                if row.archived {
                    span { class: "tag", "{view.archived_label}" }
                }
            }
            span { class: "pg-row-work {work_tone}",
                if let Some(work) = &row.open_work {
                    "{work.label}"
                }
            }
            span { class: "repo-row-mono", "{row.default_branch.clone().unwrap_or_default()}" }
            span { class: "{checkouts_class}", "{row.checkouts_label.clone().unwrap_or_default()}" }
            div { class: "repo-row-projects",
                if let Some(add) = &row.add_to_project {
                    AddToProject {
                        repository_id: row.id.clone(),
                        add: add.clone(),
                        choices: view.project_choices.clone(),
                    }
                } else if !row.visible_projects.is_empty() {
                    div { class: "badge-stack", title: "{names}",
                        for (n , badge) in row.visible_projects.iter().enumerate() {
                            span { key: "{n}", class: "badge-ring",
                                Badge { badge: badge.clone(), size: BadgeSize::Small }
                            }
                        }
                        if row.more_projects > 0 {
                            span { class: "badge-ring",
                                span { class: "badge-more", "+{row.more_projects}" }
                            }
                        }
                    }
                }
            }
            span { class: "pg-row-upd", "{row.updated_label.clone().unwrap_or_default()}" }
        }
    }
}

/// "Add to a project" on a repository that is in none: a menu of the projects.
#[component]
fn AddToProject(
    repository_id: String,
    add: ot_app_core::RepositoryAddToProjectView,
    choices: Vec<ot_app_core::RepositoryProjectChoiceView>,
) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        button {
            r#type: "button",
            class: "repo-row-add",
            aria_haspopup: "menu",
            aria_expanded: "{open()}",
            disabled: !add.enabled,
            "data-tip": add.disabled_reason.clone().unwrap_or_default(),
            onclick: move |event| {
                event.stop_propagation();
                open.toggle();
            },
            onkeydown: |event| event.stop_propagation(),
            "{add.label}"
        }
        if open() {
            div {
                class: "menu-backdrop",
                onclick: move |event| {
                    event.stop_propagation();
                    open.set(false);
                },
            }
            div {
                class: "menu",
                role: "menu",
                onclick: |event| event.stop_propagation(),
                onkeydown: move |event| {
                    event.stop_propagation();
                    if event.key() == Key::Escape {
                        open.set(false);
                    }
                },
                for choice in choices.iter().cloned() {
                    {
                        let repository_id = repository_id.clone();
                        rsx! {
                            button {
                                key: "{choice.project_id}",
                                role: "menuitem",
                                onclick: move |_| {
                                    open.set(false);
                                    list_input(RepositoriesInput::AddToProject {
                                        repository_id: repository_id.clone(),
                                        project_id: choice.project_id.clone(),
                                    });
                                },
                                Badge { badge: choice.badge.clone(), size: BadgeSize::Small }
                                span { class: "menu-label", "{choice.name}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The Repository page (board 4): hero, tab strip, the tab's cards and the rail. The title bar
/// (breadcrumb, previous and next, Issues, Open on GitHub, the overflow menu and Start a thread)
/// is the shell's, from the model's `toolbar`.
#[component]
pub fn RepositoryDetailScreen(view: RepositoryDetailView) -> Element {
    if let Some(skill) = &view.skill {
        return rsx! {
            crate::skill_detail::SkillDetailScreen { view: skill.clone() }
        };
    }
    let tabs: Vec<UnderlineTabView> = view
        .tabs
        .iter()
        .map(|t| UnderlineTabView::new(t.label.clone(), t.count, t.selected))
        .collect();
    let tab_inputs: Vec<RepositoryTab> = view.tabs.iter().map(|t| t.tab).collect();
    let selected = view
        .tabs
        .iter()
        .find(|t| t.selected)
        .map_or(RepositoryTab::AgentSetup, |t| t.tab);
    let on_skills = selected == RepositoryTab::Skills;
    rsx! {
        div {
            class: "pg-page",
            "data-page-keys": if on_skills { None } else { Some("") },
            "data-skill-keys": if on_skills { Some("list") } else { None },
            SkillKeys {
                onkey: {
                    let skills = view.skills.clone();
                    move |key: SkillKey| {
                        let intent = match key {
                            SkillKey::Toggle(Some(row)) => key_choice(&skills, &row, false),
                            SkillKey::Inherit(row) => key_choice(&skills, &row, true),
                            _ => None,
                        };
                        if let Some(intent) = intent {
                            send(intent);
                        }
                    }
                },
            }
            PageKeys {
                onkey: move |key: PageKey| match key {
                    PageKey::Next => page_input(RepositoryDetailInput::Step {
                        direction: StepDirection::Next,
                    }),
                    PageKey::Previous => page_input(RepositoryDetailInput::Step {
                        direction: StepDirection::Previous,
                    }),
                    PageKey::New | PageKey::Leave => {}
                },
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "pg-body",
                main { class: "pg-main",
                    div { class: "pg-hero",
                        div { class: "pg-hero-text",
                            div { class: "pg-title-row",
                                h2 { class: "h2 pg-title",
                                    if let Some(owner) = &view.owner {
                                        span { class: "pg-title-owner", "{owner} / " }
                                    }
                                    "{view.name}"
                                }
                                if view.archived {
                                    Pill { label: view.labels.archived.clone(), tone: Tone::Neutral }
                                }
                                if view.working || view.loading {
                                    span { class: "spinner", "{view.labels.working}" }
                                }
                            }
                            if let Some(label) = &view.busy_label {
                                p { class: "pg-desc", {crate::os_words::words(&label)} }
                            }
                            div { class: "pg-meta",
                                for (at , item) in view.meta.iter().enumerate() {
                                    span { key: "{at}", class: if item.mono { "mono" } else { "" }, "{item.text}" }
                                }
                            }
                        }
                    }
                    div { class: "pg-tabs",
                        UnderlineTabs {
                            label: "{view.labels.tabs}",
                            tabs,
                            onpick: move |index: usize| {
                                if let Some(tab) = tab_inputs.get(index) {
                                    page_input(RepositoryDetailInput::SetTab { tab: *tab });
                                }
                            },
                        }
                    }
                    match selected {
                        RepositoryTab::AgentSetup => rsx! {
                            crate::mcp::McpRepositoryBlock { view: view.mcp.clone() }
                            crate::actions_editor::ActionsBlock { view: view.actions.clone() }
                            crate::shared_actions::SharedActionsBlock { view: view.project_config.clone() }
                            crate::loop_validation::LoopValidationBlock { view: view.loop_validation.clone() }
                            crate::repository_browser::BrowserSitesBlock { view: view.browser_sites.clone() }
                            if let Some(hosts) = &view.hosts {
                                crate::new_thread::HostsBlock { view: hosts.clone() }
                            }
                            SkillsCard { view: view.skills_card.clone() }
                        },
                        RepositoryTab::Skills => rsx! {
                            SkillsTab { view: view.skills.clone() }
                        },
                        RepositoryTab::Plans => rsx! {
                            PlansCard { view: view.clone() }
                        },
                        RepositoryTab::Threads => rsx! {
                            ThreadsCard { view: view.clone() }
                        },
                        RepositoryTab::Checkouts => rsx! {
                            CheckoutsCard { view: view.clone() }
                        },
                    }
                }
                if on_skills {
                    SkillsRail { view: view.skills.clone() }
                } else {
                    RepositoryRail { view: view.clone() }
                }
            }
            if on_skills {
                SkillsKeyStrip { view: view.skills.clone() }
            } else {
                KeyHints {
                    hints: view.key_hints.iter().map(|h| (h.keys.clone(), h.label.clone())).collect::<Vec<_>>(),
                    end: None,
                }
            }
            if let Some(confirm) = &view.delete_confirm {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    onclose: move |()| page_input(RepositoryDetailInput::CancelDelete),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| page_input(RepositoryDetailInput::CancelDelete),
                            "{confirm.cancel_label}"
                        }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::DeleteRepository),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", {crate::os_words::words(&confirm.message)} }
                }
            }
        }
    }
}

/// A tab's own label and count, for its card's head: the card is titled as its tab is.
fn tab_head(view: &RepositoryDetailView, tab: RepositoryTab) -> (String, Option<u32>) {
    view.tabs
        .iter()
        .find(|t| t.tab == tab)
        .map_or_else(|| (String::new(), None), |t| (t.label.clone(), t.count))
}

/// The Plans tab: the repository's plans, newest first, as the Plans list draws them. A row
/// opens its plan.
#[component]
fn PlansCard(view: RepositoryDetailView) -> Element {
    let (title, count) = tab_head(&view, RepositoryTab::Plans);
    rsx! {
        section { class: "pg-card", aria_label: "{title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{title}" }
                if let Some(count) = count {
                    span { class: "pg-card-count", "{count}" }
                }
            }
            if let Some(label) = &view.labels.plans_empty {
                div { class: "pg-card-body pg-card-text", "{label}" }
            } else {
                div { class: "list",
                    for row in view.plans.iter() {
                        crate::plans::PlanRow { key: "{row.id}", row: row.clone() }
                    }
                }
            }
        }
    }
}

/// The Threads tab: the threads working in one of its checkouts, the Threads list's rows,
/// read-only, paged with "Show more". A row opens its thread.
#[component]
fn ThreadsCard(view: RepositoryDetailView) -> Element {
    let (title, count) = tab_head(&view, RepositoryTab::Threads);
    rsx! {
        section { class: "pg-card", aria_label: "{title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{title}" }
                if let Some(count) = count {
                    span { class: "pg-card-count", "{count}" }
                }
            }
            crate::chat_list::ScopedChatList {
                view: view.threads.clone(),
                show_more: Intent::RepositoryDetail {
                    input: RepositoryDetailInput::ShowMoreThreads,
                },
            }
        }
    }
}

/// The Checkouts tab: one row per checkout, with its kind, its path and its branch.
#[component]
fn CheckoutsCard(view: RepositoryDetailView) -> Element {
    rsx! {
        section { class: "pg-card", aria_label: "{view.labels.checkouts_title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.labels.checkouts_title}" }
                if let Some(label) = &view.busy_label {
                    span { class: "pg-card-sub", {crate::os_words::words(&label)} }
                }
            }
            if view.checkouts.is_empty() {
                div { class: "pg-card-body pg-card-text",
                    "{view.labels.checkouts_empty}"
                }
            }
            for checkout in view.checkouts.iter() {
                div { key: "{checkout.id}", class: "pg-co",
                    div { class: "pg-co-title",
                        "{checkout.name}"
                        span { class: "tag", "{checkout.kind_label}" }
                        if checkout.busy {
                            span { class: "tag", "{view.labels.in_use}" }
                        }
                        if checkout.make_primary_shown {
                            {
                                let checkout_id = checkout.id.clone();
                                rsx! {
                                    button {
                                        r#type: "button",
                                        class: "btn toolbar-btn pg-co-action",
                                        "data-slot": "button",
                                        disabled: !checkout.can_make_primary,
                                        "data-tip": checkout.make_primary_disabled_reason.clone().unwrap_or_default(),
                                        onclick: move |_| send(Intent::MakeCheckoutPrimary { checkout_id: checkout_id.clone() }),
                                        "{checkout.make_primary_label}"
                                    }
                                }
                            }
                        }
                    }
                    span { class: "pg-co-path", "{checkout.path}" }
                    if let Some(label) = &checkout.branch_label {
                        span { class: "pg-card-text", "{label}" }
                    }
                    if let Some(reason) = &checkout.make_primary_disabled_reason {
                        span { class: "caption", {crate::os_words::words(&reason)} }
                    }
                }
            }
        }
    }
}

/// The right rail: properties (with an inline rename), projects, checkouts, and the Archive and
/// Delete actions, each disabled one saying why in text.
#[component]
fn RepositoryRail(view: RepositoryDetailView) -> Element {
    let mut renaming = use_signal(|| false);
    let mut draft = use_signal(|| view.properties.name.clone());
    let new_name = draft().trim().to_owned();
    let unchanged = new_name == view.properties.name || new_name.is_empty();
    let properties = &view.properties;
    rsx! {
        aside { class: "pg-rail", aria_label: "{view.labels.rail}",
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head", h2 { "{view.labels.properties_title}" } }
                div { class: "pg-rail-row",
                    span { class: "pg-muted", "{view.labels.name}" }
                    if renaming() {
                        div { class: "pg-rename",
                            input {
                                class: "field",
                                aria_label: "{view.labels.rename_field}",
                                value: "{draft}",
                                autofocus: true,
                                oninput: move |e| draft.set(e.value()),
                                onkeydown: {
                                    let name = new_name.clone();
                                    move |event| {
                                        if event.key() == Key::Enter && !unchanged {
                                            send(Intent::RenameRepository { name: name.clone() });
                                            renaming.set(false);
                                        } else if event.key() == Key::Escape {
                                            renaming.set(false);
                                        }
                                    }
                                },
                            }
                            button {
                                r#type: "button",
                                class: "btn",
                                "data-slot": "button",
                                disabled: !properties.can_rename || unchanged,
                                onclick: {
                                    let name = new_name.clone();
                                    move |_| {
                                        send(Intent::RenameRepository { name: name.clone() });
                                        renaming.set(false);
                                    }
                                },
                                "{view.labels.save}"
                            }
                        }
                    } else {
                        span { class: "props-value", "{properties.name}" }
                        button {
                            r#type: "button",
                            class: "link",
                            disabled: !properties.can_rename,
                            onclick: move |_| renaming.set(true),
                            "{view.labels.rename}"
                        }
                    }
                }
                if !properties.can_rename && let Some(reason) = &properties.rename_disabled_reason {
                    span { class: "pg-muted", "{reason}" }
                }
                div { class: "pg-rail-row",
                    span { class: "pg-muted", "{view.labels.host}" }
                    span { class: "props-value", "{properties.host}" }
                }
                if let Some(branch) = &properties.default_branch {
                    div { class: "pg-rail-row",
                        span { class: "pg-muted", "{view.labels.default_branch}" }
                        span { class: "props-value mono", "{branch}" }
                    }
                }
                if let Some(tracker) = &properties.issue_tracker {
                    div { class: "pg-rail-row",
                        span { class: "pg-muted", "{view.labels.issue_tracker}" }
                        span { class: "props-value", "{tracker}" }
                    }
                }
                if let Some(url) = &properties.remote_url {
                    button {
                        r#type: "button",
                        class: "pg-rail-remote",
                        disabled: !properties.can_copy_remote,
                        onclick: {
                            let text = url.clone();
                            let name = properties.copy_remote_name.clone();
                            move |_| send(Intent::CopyText { text: text.clone(), label: name.clone() })
                        },
                        span { "{url}" }
                        span { class: "pg-muted", "{properties.copy_remote_label}" }
                    }
                }
            }
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head",
                    h2 { "{view.labels.projects_title}" }
                    span { "{view.projects.len()}" }
                }
                if view.projects.is_empty() {
                    span { class: "pg-muted", "{view.labels.projects_empty}" }
                }
                for project in view.projects.iter() {
                    {
                        let id = project.id.clone();
                        rsx! {
                            button {
                                key: "{project.id}",
                                r#type: "button",
                                class: "pg-rail-ref",
                                "data-tab": tab_attr(&Intent::OpenProject { project_id: id.clone() }),
                                onclick: move |_| send(Intent::OpenProject { project_id: id.clone() }),
                                Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                                span { class: "pg-rail-name", "{project.name}" }
                                Icon { d: ICON_CHEVRON }
                            }
                        }
                    }
                }
            }
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head",
                    h2 { "{view.labels.checkouts_title}" }
                    span { "{view.checkouts.len()}" }
                }
                if view.checkouts.is_empty() {
                    span { class: "pg-muted", "{view.labels.rail_checkouts_empty}" }
                }
                for checkout in view.checkouts.iter() {
                    div { key: "{checkout.id}", class: "pg-rail-card",
                        span { class: "mono pg-rail-path", "{checkout.path}" }
                        span { class: "pg-muted", "{checkout.rail_detail}" }
                    }
                }
            }
            if let Some(pull) = &view.pull {
                section { class: "pg-rail-sec", "data-section": "default-branch",
                    div { class: "pg-rail-head",
                        h2 { "{pull.title}" }
                    }
                    // Changes by itself when a pull ends.
                    div {
                        class: if pull.tone == Tone::Warning { "pg-rail-card warn" } else { "pg-rail-card" },
                        role: "status",
                        span { "{pull.result}" }
                        if let Some(note) = &pull.note {
                            span { class: "pg-muted", "{note}" }
                        }
                    }
                    span { class: "pg-muted", "{pull.automatic_label}" }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        "data-action": "pull-now",
                        disabled: !pull.can_pull,
                        title: pull.disabled_reason.clone(),
                        onclick: |_| page_input(RepositoryDetailInput::PullNow),
                        "{pull.pull_label}"
                    }
                }
            }
            section { class: "pg-rail-actions",
                if let Some(publish) = &view.publish {
                    PublishButton { view: publish.clone() }
                }
                div { class: "pg-rail-grid",
                    if view.archived {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: !view.can_unarchive,
                            onclick: |_| send(Intent::UnarchiveRepository),
                            "{view.labels.unarchive}"
                        }
                    } else {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: !view.can_archive,
                            onclick: |_| send(Intent::ArchiveRepository),
                            "{view.labels.archive}"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: !view.can_delete,
                        onclick: |_| page_input(RepositoryDetailInput::AskDelete),
                        "{view.labels.delete}"
                    }
                }
                for (at , note) in view.labels.action_notes.iter().enumerate() {
                    span { key: "{at}", class: "pg-muted", "{note}" }
                }
            }
        }
    }
}
