//! The plan detail: fields, ordered tasks, its loop and every attempt, start and cancel.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, LoopsInput, LoopsView, PlanContextRowView, PlanContextView, PlanDetailView,
    PlanProjectEditView, PlanTab, RunConfigView, StartProblemView, Tone,
};

use crate::badge::{Badge, BadgeSize};
use crate::common::{ActionButton, Dot, Empty, Field, Pill, Progress, date_time, send};
use crate::composer::Picker;
use crate::context_preview::ContextPreview;
use crate::dock::Dock;
use crate::inspector::DetailLayout;
use crate::loops::LoopRow;
use crate::markdown::Markdown;
use crate::open_in_tab::tab_attr;
use crate::popover_list::UnderlineTabs;
use crate::shell::ScreenBanner;

/// The plan tabs' icons, in `PlanTab::ALL` order: Brief, Tasks, Loop, Output, Chat.
const TAB_ICONS: [&str; 5] = [
    "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5M9 13h6M9 17h6",
    "M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01",
    "M17 2l4 4-4 4M3 11v-1a4 4 0 0 1 4-4h14M7 22l-4-4 4-4M21 13v1a4 4 0 0 1-4 4H3",
    "M4 17l6-6-6-6M12 19h8",
    "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z",
];

#[component]
pub fn DetailScreen(view: PlanDetailView, online: bool, loops: LoopsView) -> Element {
    let on_chat = view.tab == PlanTab::Chat;
    rsx! {
        DetailLayout {
            open: view.inspector_open,
            dock: rsx! {
                if !view.dock.on_chat_tab {
                    Dock { dock: view.dock.clone(), online }
                }
            },
            inspector: rsx! {
                Inspector { view: view.clone() }
            },
            div { class: if on_chat { "screen plan-detail chat-tab" } else { "screen plan-detail" },
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                PlanHeader { view: view.clone() }
                if let Some(problem) = &view.start_problem {
                    StartProblem { problem: problem.clone() }
                }
                UnderlineTabs {
                    label: "Plan sections",
                    tabs: view.tabs.clone(),
                    icons: TAB_ICONS.to_vec(),
                    onpick: move |index: usize| {
                        if let Some(tab) = PlanTab::at(index) {
                            send(Intent::SetPlanTab { tab });
                        }
                    },
                }
                match view.tab {
                    PlanTab::Tasks => rsx! {
                        TasksTab { view: view.clone() }
                    },
                    PlanTab::Brief => rsx! {
                        BriefTab { view: view.clone() }
                    },
                    PlanTab::Runs => rsx! {
                        RunsTab { view: view.clone(), loops: loops.clone() }
                    },
                    PlanTab::Output => rsx! {
                        OutputTab { view: view.clone() }
                    },
                    PlanTab::Chat => rsx! {
                        ChatTab { dock: view.dock.clone(), online }
                    },
                }
            }
        }
    }
}

/// The plan's chat at the page's full height: the thread, its status strip and the full composer.
/// The dock is not drawn meanwhile.
#[component]
fn ChatTab(dock: ot_app_core::DockView, online: bool) -> Element {
    rsx! {
        section { class: "plan-chat", aria_label: "Plan chat",
            match &dock.thread {
                Some(thread) => rsx! {
                    crate::chat::Thread { view: thread.clone() }
                    div { class: if dock.finding { "plan-chat-foot busy" } else { "plan-chat-foot" },
                        crate::chat::ThreadFoot {
                            view: thread.clone(),
                            online: online && !dock.finding,
                            key_: dock.chat_id.clone().unwrap_or_default(),
                            style: ot_app_core::ComposerStyle::Dock,
                        }
                    }
                },
                None => rsx! {
                    if dock.finding {
                        Empty { text: "Finding the plan's chat…" }
                    }
                },
            }
            if let Some(error) = &dock.error {
                div { class: "dock-note muted", "{error}" }
            }
        }
    }
}

/// Why the last start was refused (the plan has no repository to run in, or several), under the
/// header where start was pressed, with the button that opens the repository picker.
#[component]
fn StartProblem(problem: StartProblemView) -> Element {
    rsx! {
        div { class: "run-banner {crate::common::tone(problem.tone)}", role: "alert",
            Dot { tone: problem.tone, active: false }
            div { class: "run-banner-text",
                div { class: "run-banner-title", "{problem.title}" }
                div { class: "row-sub", "{problem.message}" }
            }
            button {
                class: "btn toolbar-btn",
                "data-slot": "button",
                onclick: move |_| send(Intent::ChangePlanProject),
                "{problem.action_label}"
            }
        }
    }
}

/// The title and status, the meta line and one progress segment per task.
#[component]
fn PlanHeader(view: PlanDetailView) -> Element {
    rsx! {
        section { class: "plan-head",
            div { class: "title-row",
                h2 { class: "h2 plan-title", title: "{view.title}", "{view.title}" }
            }
            div { class: "plan-meta",
                if !view.pill_label.is_empty() {
                    Pill { label: view.pill_label.clone(), tone: view.pill_tone }
                }
                if let Some(chip) = &view.queue_chip {
                    button {
                        class: "pill t-active queue-chip",
                        disabled: chip.stack_id.is_none(),
                        "data-tip": "Open the loop",
                        onclick: {
                            let stack = chip.stack_id.clone();
                            move |_| {
                                if let Some(stack_id) = stack.clone() {
                                    send(Intent::Loops { input: LoopsInput::SelectStack { stack_id } });
                                }
                            }
                        },
                        Dot { tone: Tone::Active, active: false, queued: true }
                        "{chip.label}"
                    }
                }
                for (at , item) in view.meta.iter().enumerate() {
                    span { key: "{at}", "{item}" }
                }
                if view.updated_at_ms > 0 {
                    span { "Updated {date_time(view.updated_at_ms)}" }
                }
            }
            if !view.segments.is_empty() {
                div { class: "plan-progress",
                    div { class: "segments", role: "img", aria_label: "{view.progress_label}",
                        for (at , segment) in view.segments.iter().enumerate() {
                            span {
                                key: "{at}",
                                class: if segment.filled { "segment filled {crate::common::tone(segment.tone)}" } else { "segment" },
                                "data-tip": "{segment.label}",
                            }
                        }
                    }
                    span { class: "plan-progress-label", "{view.progress_label}" }
                }
            }
        }
    }
}

/// The tasks under their waves; a banner over them while a run is live or lost contact.
#[component]
fn TasksTab(view: PlanDetailView) -> Element {
    let plan_id = view.plan_id.clone();
    rsx! {
        if let Some(banner) = &view.run_banner {
            {
                let (plan_id, run_id) = (plan_id.clone(), banner.run_id.clone());
                rsx! {
                    div { class: "run-banner {crate::common::tone(banner.tone)}", role: "status",
                        Dot { tone: banner.tone, active: false }
                        div { class: "run-banner-text",
                            div { class: "run-banner-title", "{banner.title}" }
                            div { class: "row-sub", "{banner.message}" }
                        }
                        button {
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: run_id.clone() }),
                            onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: run_id.clone() }),
                            "{banner.action_label}"
                        }
                    }
                }
            }
        }
        if view.task_groups.iter().all(|g| g.rows.is_empty()) {
            Empty { text: "This plan has no tasks yet" }
        } else {
            div { class: "task-groups",
                for (at , group) in view.task_groups.iter().enumerate() {
                    section { key: "{at}", class: "task-group",
                        if group.header.is_some() || group.note.is_some() {
                            div { class: "wave-head",
                                span { class: "wave-title", "{group.header.clone().unwrap_or_default()}" }
                                span { "{group.note.clone().unwrap_or_default()}" }
                            }
                        }
                        for task in group.rows.iter() {
                            {
                                let (plan_id, task_id) = (plan_id.clone(), task.id.clone());
                                rsx! {
                                    button {
                                        key: "{task.id}",
                                        class: if task.stalled { "task-row stalled" } else { "task-row" },
                                        "data-tab": tab_attr(&Intent::OpenTask { plan_id: plan_id.clone(), task_id: task_id.clone() }),
                                        onclick: move |_| send(Intent::OpenTask { plan_id: plan_id.clone(), task_id: task_id.clone() }),
                                        Dot { tone: task.tone, active: task.is_active }
                                        span { class: "task-num", "{task.number}" }
                                        span { class: "task-text",
                                            span { class: "task-title", "{task.title}" }
                                            if let Some(excerpt) = &task.excerpt {
                                                span { class: "task-desc", "{excerpt}" }
                                            }
                                        }
                                        span { class: "task-category", "{task.category.clone().unwrap_or_default()}" }
                                        span { class: "row-status {crate::common::tone(task.tone)}", "{task.status_label}" }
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

/// The plan's description, in Markdown.
#[component]
fn BriefTab(view: PlanDetailView) -> Element {
    rsx! {
        if view.summary.is_none() && view.description_doc.is_none() {
            Empty { text: "This plan has no description" }
        } else {
            // In the page's body, not a card: the brief is the page's text.
            section { class: "plan-brief",
                if let Some(summary) = &view.summary {
                    p { class: "para", "{summary}" }
                }
                if let Some(doc) = &view.description_doc {
                    Markdown { doc: doc.clone(), references: view.references.clone() }
                }
            }
        }
    }
}

/// The plan's loop (its state, settings and controls) over every attempt, newest first.
#[component]
fn RunsTab(view: PlanDetailView, loops: LoopsView) -> Element {
    let plan_id = view.plan_id.clone();
    let looped = loops.loop_of(&plan_id).cloned();
    let attempts = view.runs.len();
    rsx! {
        div { class: "plan-loop",
            if let Some(row) = looped {
                div { class: "loops-tree", role: "list", aria_label: "Loop",
                    LoopRow { row, depth: 0, tree: false, on_plan: true }
                }
            }
            if view.runs.is_empty() {
                Empty { text: "No attempts yet. Start a loop to make the first." }
            } else {
                h3 { class: "loops-heading", "Attempts" }
            }
        }
        if !view.runs.is_empty() {
            ul { class: "card list", aria_label: "Attempts",
                for (index, run) in view.runs.iter().enumerate() {
                    {
                        let (plan_id, run_id) = (plan_id.clone(), run.id.clone());
                        let number = attempts - index;
                        rsx! {
                            li { key: "{run.id}",
                                button {
                                    class: "row",
                                    "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                                    onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                                    Dot { tone: run.tone, active: run.is_active }
                                    div { class: "row-main",
                                        div { class: "row-title", "Attempt {number} · {run.status_label} · {run.driver}" }
                                        div { class: "row-sub",
                                            "{date_time(run.created_at_ms)}"
                                            if let Some(branch) = &run.branch {
                                                " · {branch}"
                                            }
                                            if let Some(pr) = run.pr_number {
                                                " · PR #{pr}"
                                            }
                                        }
                                        if let Some(reason) = &run.settled_reason {
                                            div { class: "row-sub clamp", "{reason}" }
                                        }
                                    }
                                    div { class: "row-trailing", "›" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A plan's output is each run's: this points at the newest run, where it streams.
#[component]
fn OutputTab(view: PlanDetailView) -> Element {
    let plan_id = view.plan_id.clone();
    rsx! {
        if let Some(run) = &view.latest_run {
            {
                let (plan_id, run_id) = (plan_id.clone(), run.id.clone());
                rsx! {
                    section { class: "card pad",
                        p { class: "para", "The agent's output is recorded per run. The newest one is {run.status_label}." }
                        div { class: "actions",
                            button {
                                class: "btn",
                                "data-slot": "button",
                                "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                                onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                                "Open output"
                            }
                        }
                    }
                }
            }
        } else {
            Empty { text: "No output yet: run the plan to see it here" }
        }
    }
}

/// The details of the plan, beside the tasks: what the next run uses, the latest run, then the
/// properties. A column on a wide window, a sheet on a narrow one.
#[component]
fn Inspector(view: PlanDetailView) -> Element {
    let plan_id = view.plan_id.clone();
    rsx! {
        RunConfig { config: view.run_config.clone() }
        if let Some(context) = &view.context {
            PlanContext { key: "{view.plan_id}", context: context.clone() }
        }
        if let Some(run) = &view.latest_run {
            {
                let (plan_id, run_id) = (plan_id.clone(), run.id.clone());
                rsx! {
                    h3 { class: "section", "Latest run" }
                    button {
                        class: "card pad run-card",
                        "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                        onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                        span { class: "run-card-head",
                            Dot { tone: run.tone, active: run.is_active }
                            span { class: "run-card-status {crate::common::tone(run.tone)}", "{run.status_label}" }
                            span { class: "row-sub", "{date_time(run.created_at_ms)}" }
                        }
                        span { class: "row-sub",
                            "{run.driver}"
                            if let Some(model) = &run.model {
                                " · {model}"
                            }
                        }
                        if let Some(branch) = &run.branch {
                            span { class: "row-sub mono", "{branch}" }
                        }
                    }
                }
            }
        }
        h3 { class: "section", "Properties" }
        div { class: "fields",
            Field { label: "Author", value: view.author.clone() }
            Field { label: "Category", value: view.category.clone() }
            if let Some(assignee) = &view.assignee {
                Field { label: "Assignee", value: assignee.clone() }
            }
            div { class: "field",
                div { class: "field-label", "Project" }
                div { class: "field-value project-value",
                    if let Some(project) = &view.project {
                        Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                        "{project.name}"
                    } else {
                        ActionButton {
                            label: "Add to a project",
                            enabled: view.can_change_project && view.project_edit.is_none(),
                            reason: view.change_project_disabled_reason.clone(),
                            onclick: move |()| send(Intent::ChangePlanProject),
                        }
                    }
                }
            }
            if let Some(repo) = &view.repository {
                Field { label: "Repository", value: repo.clone() }
            }
            if !view.issues.is_empty() {
                div { class: "field",
                    div { class: "field-label",
                        if view.issues.len() == 1 { "Issue" } else { "Issues" }
                    }
                    div { class: "field-value field-links",
                        for issue in view.issues.iter() {
                            {
                                let intent = issue.intent.clone();
                                rsx! {
                                    button {
                                        key: "{issue.url}",
                                        r#type: "button",
                                        class: "field-link",
                                        "data-tip": "{issue.url}",
                                        onclick: move |_| send(intent.clone()),
                                        "{issue.label}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Field { label: "Created", value: date_time(view.created_at_ms) }
            Field { label: "Updated", value: date_time(view.updated_at_ms) }
        }
        if let Some(edit) = &view.project_edit {
            ProjectPicker { edit: edit.clone() }
        }
    }
}

/// The project and repository pickers, open on the plan detail: choices as rows with a check on
/// the selected one, then save and cancel.
#[component]
fn ProjectPicker(edit: PlanProjectEditView) -> Element {
    rsx! {
        h3 { class: "section", "Project" }
        section { class: "card pad",
            ul { class: "card list choices", role: "radiogroup", aria_label: "Project",
                li {
                    button {
                        class: "row compact",
                        role: "radio",
                        aria_checked: "{edit.no_project_selected}",
                        disabled: edit.saving,
                        onclick: move |_| send(Intent::PickPlanProject { project_id: None }),
                        div { class: "row-main", div { class: "row-title", "No project" } }
                        Check { shown: edit.no_project_selected }
                    }
                }
                for choice in edit.projects.iter() {
                    {
                        let id = choice.project.id.clone();
                        rsx! {
                            li { key: "{choice.project.id}",
                                button {
                                    class: "row compact",
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    disabled: edit.saving,
                                    onclick: move |_| send(Intent::PickPlanProject { project_id: Some(id.clone()) }),
                                    Badge { badge: choice.project.badge.clone(), size: BadgeSize::Small }
                                    div { class: "row-main", div { class: "row-title", "{choice.project.name}" } }
                                    Check { shown: choice.selected }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "field-label", "Repository" }
            ul { class: "card list choices", role: "radiogroup", aria_label: "Repository",
                li {
                    button {
                        class: "row compact",
                        role: "radio",
                        aria_checked: "{edit.selected_repository_id.is_none()}",
                        disabled: edit.saving,
                        onclick: move |_| send(Intent::PickPlanRepository { repository_id: None }),
                        div { class: "row-main", div { class: "row-title", "No repository" } }
                        Check { shown: edit.selected_repository_id.is_none() }
                    }
                }
                for repo in edit.repositories.iter() {
                    {
                        let id = repo.id.clone();
                        let selected = edit.selected_repository_id.as_deref() == Some(repo.id.as_str());
                        rsx! {
                            li { key: "{repo.id}",
                                button {
                                    class: "row compact",
                                    role: "radio",
                                    aria_checked: "{selected}",
                                    disabled: edit.saving,
                                    onclick: move |_| send(Intent::PickPlanRepository { repository_id: Some(id.clone()) }),
                                    div { class: "row-main",
                                        div { class: "row-title", "{repo.name}" }
                                        if let Some(url) = &repo.remote_url {
                                            div { class: "row-sub", "{url}" }
                                        }
                                    }
                                    Check { shown: selected }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(hint) = &edit.repository_hint {
                div { class: "caption", "{hint}" }
            }
            div { class: "actions",
                ActionButton {
                    label: if edit.saving { "Saving…" } else { "Save" },
                    primary: true,
                    enabled: edit.can_save,
                    reason: edit.save_disabled_reason.clone(),
                    onclick: move |()| send(Intent::SavePlanProject),
                }
                button { class: "btn", "data-slot": "button", disabled: edit.saving, onclick: move |_| send(Intent::CancelPlanProject), "Cancel" }
            }
        }
    }
}

/// The mark on the selected choice; blank space keeps the rows aligned.
#[component]
fn Check(shown: bool) -> Element {
    rsx! {
        span { class: "check", aria_hidden: "true",
            if shown {
                "✓"
            }
        }
    }
}

/// The project context the plan's prompts get: the items with the space they take, those this plan
/// leaves out, and the picker of the project's other items.
#[component]
fn PlanContext(context: PlanContextView) -> Element {
    let mut picking = use_signal(|| false);
    let open = picking() && !context.pinnable.is_empty();
    let changing = context.can_change;
    let reason = context.disabled_reason.clone();
    rsx! {
        h3 { class: "section", "Context" }
        section { class: "card pad plan-ctx", aria_label: "Context",
            if let Some(error) = &context.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            if context.loading {
                span { class: "spinner", "Loading context…" }
            }
            if let Some(empty) = &context.empty_label {
                div { class: "row-sub", "{empty}" }
            }
            if !context.items.is_empty() {
                ul { class: "plan-ctx-rows", aria_label: "Items this plan gets",
                    for row in context.items.iter() {
                        ContextRow { key: "{row.id}", row: row.clone(), enabled: changing, reason: reason.clone() }
                    }
                }
            }
            if let Some(label) = &context.budget_label {
                div { class: "plan-ctx-budget",
                    Progress {
                        value: context.budget_used,
                        tone: if context.over_budget { Some(Tone::Warning) } else { None },
                    }
                    div { class: "row-sub", "{label}" }
                    for note in context.budget_notes.iter() {
                        div { key: "{note}", class: "row-sub", "{note}" }
                    }
                }
            }
            if !context.excluded.is_empty() {
                div { class: "field-label", "Left out of this plan" }
                ul { class: "plan-ctx-rows off", aria_label: "Items left out of this plan",
                    for row in context.excluded.iter() {
                        ContextRow { key: "{row.id}", row: row.clone(), enabled: changing, reason: reason.clone() }
                    }
                }
            }
            if !context.pinnable.is_empty() {
                button {
                    r#type: "button",
                    class: "link plan-ctx-more",
                    aria_expanded: "{open}",
                    onclick: move |_| picking.toggle(),
                    if open { "Done pinning" } else { "Pin more…" }
                }
            }
            if open {
                ul { class: "plan-ctx-rows", aria_label: "Items to pin",
                    for row in context.pinnable.iter() {
                        ContextRow { key: "{row.id}", row: row.clone(), enabled: changing, reason: reason.clone() }
                    }
                }
            }
        }
    }
}

/// One item of the plan's context, with its buttons and, for a visual or an image design, what it
/// shows under its title.
#[component]
fn ContextRow(row: PlanContextRowView, enabled: bool, reason: Option<String>) -> Element {
    rsx! {
        li { class: "plan-ctx-row",
            div { class: "row-main",
                div { class: "plan-ctx-title", title: "{row.title}", "{row.title}" }
                div { class: "row-sub", "{row.detail}" }
                if !row.badges.is_empty() {
                    div { class: "plan-ctx-badges",
                        for badge in row.badges.iter() {
                            Pill { key: "{badge.label}", label: badge.label.clone(), tone: badge.tone }
                        }
                    }
                }
            }
            for action in row.actions.iter() {
                button {
                    key: "{action.label}",
                    r#type: "button",
                    class: "link",
                    aria_label: "{action.label} {row.title}",
                    disabled: !enabled,
                    "data-tip": reason.clone().unwrap_or_default(),
                    onclick: {
                        let intent = action.intent.clone();
                        move |_| send(intent.clone())
                    },
                    "{action.label}"
                }
            }
            if let Some(preview) = row.preview.clone() {
                ContextPreview { preview }
            }
        }
    }
}

/// Which agent runs the plan, on which model and effort. The models and efforts are the chosen
/// driver's; a driver that cannot run is disabled and its option says why, with the fix.
#[component]
fn RunConfig(config: RunConfigView) -> Element {
    let disabled = !config.can_edit;
    rsx! {
        h3 { class: "section", "Next run" }
        section { class: "card pad",
            div { class: "run-config",
                label { class: "lq-setting",
                    span { class: "field-label", "Agent" }
                    select {
                        class: "select",
                        aria_label: "Agent",
                        disabled,
                        onchange: move |event| send(Intent::SetPlanRunDriver { driver: event.value() }),
                        for driver in config.drivers.iter() {
                            option {
                                key: "{driver.id}",
                                value: "{driver.id}",
                                selected: driver.selected,
                                disabled: !driver.can_select,
                                "data-tip": driver.disabled_reason.clone().unwrap_or_default(),
                                "{driver.label}"
                            }
                        }
                    }
                }
                label { class: "lq-setting",
                    span { class: "field-label", "Model" }
                    Picker {
                        title: "Model",
                        choices: config.models.clone(),
                        disabled,
                        onselect: move |model: String| {
                            send(Intent::SetPlanRunModel { model: (!model.is_empty()).then_some(model) });
                        },
                    }
                }
                label { class: "lq-setting",
                    span { class: "field-label", "Effort" }
                    Picker {
                        title: "Effort",
                        choices: config.efforts.clone(),
                        disabled,
                        onselect: move |effort: String| {
                            send(Intent::SetPlanRunEffort { effort: (!effort.is_empty()).then_some(effort) });
                        },
                    }
                }
            }
            label { class: "run-config-review",
                input {
                    r#type: "checkbox",
                    checked: config.review_each_task,
                    disabled,
                    onchange: move |event| send(Intent::SetPlanReviewEachTask { on: event.checked() }),
                }
                span { "Review each task" }
                span { class: "caption", "The run waits after each task until you approve it." }
            }
            if let Some(warning) = &config.driver_warning {
                div { class: "composer-error", "{warning}" }
            } else if disabled && let Some(reason) = &config.disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
