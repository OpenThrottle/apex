//! Automation runs as rows: an automation's history, the Runs view across automations, and the
//! short list on an issue's and a pull request's page (plan a499dbeb). Also the dialog that asks
//! which issue or pull request Run now is for. Every label and intent comes from the model.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationItemInput, AutomationItemPickerView, AutomationRunLinkView, AutomationRunRowView,
    AutomationRunsAboutView, AutomationRunsInput, AutomationRunsTagView, AutomationRunsView,
    Intent, PopoverItem, PopoverList, Tone,
};

use crate::common::{Banner, Dot, Empty, Modal, send, tone};
use crate::issues::FilterBox;
use crate::open_in_tab::tab_attr;
use crate::popover_list::{PopoverRow, SCROLL_HIGHLIGHTED, SearchPopover};
use crate::shell::ScreenBanner;

fn input(input: AutomationRunsInput) {
    send(Intent::AutomationRuns { input });
}

fn pick(input: AutomationItemInput) {
    send(Intent::AutomationItem { input });
}

/// Runs as a table: when, the outcome, the trigger, how long and what it cost, and under them what
/// each is about.
#[component]
pub(crate) fn RunsTable(runs: Vec<AutomationRunRowView>) -> Element {
    rsx! {
        div { class: "sched-runs", role: "table", aria_label: "Runs",
            div { class: "sched-run sched-run-head", role: "row",
                span { role: "columnheader" }
                span { role: "columnheader", "When" }
                span { role: "columnheader", "Outcome" }
                span { role: "columnheader", "Trigger" }
                span { class: "num", role: "columnheader", "Duration" }
                span { class: "num", role: "columnheader", "Cost" }
            }
            for run in runs.iter() {
                RunRow { key: "{run.id}", run: run.clone() }
            }
        }
    }
}

/// One run. The row opens the run or its thread; its subject and tags are buttons of their own.
#[component]
fn RunRow(run: AutomationRunRowView) -> Element {
    let (open, tip) = if run.can_open_run {
        let intent = Intent::OpenAutomationRun {
            automation_id: run.automation_id.clone(),
            run_id: run.id.clone(),
        };
        (Some(intent), "Open the run")
    } else if run.can_open_chat {
        let chat_id = run.chat_id.clone();
        (Some(Intent::OpenChat { chat_id }), "Open the run's thread")
    } else {
        (None, "")
    };
    let click = open.clone();
    let press = open.clone();
    rsx! {
        div {
            class: if open.is_some() { "sched-run open" } else { "sched-run" },
            role: "row",
            tabindex: if open.is_some() { "0" } else { "-1" },
            "data-tip": "{tip}",
            "data-tab": open.as_ref().map(tab_attr).unwrap_or_default(),
            onclick: move |_| {
                if let Some(intent) = &click {
                    send(intent.clone());
                }
            },
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Enter && let Some(intent) = &press {
                    event.prevent_default();
                    send(intent.clone());
                }
            },
            span { role: "cell", Dot { tone: run.tone, active: run.open } }
            span { class: "sched-run-when", role: "cell", "{run.when_label}" }
            span { class: "sched-run-outcome", role: "cell",
                if let Some(name) = &run.automation_name {
                    span { class: "sched-run-name", title: "{name}", "{name}" }
                }
                span { class: "row-status {tone(run.tone)}", "{run.status_label}" }
                if let Some(reason) = &run.reason {
                    span { class: "sched-run-reason", title: "{reason}", "{reason}" }
                }
            }
            span { class: "sched-run-trigger {tone(run.trigger_tone)}", role: "cell", "{run.trigger_label}" }
            span { class: "num", role: "cell", {run.duration_label.clone().unwrap_or_else(|| "—".to_owned())} }
            span { class: "num", role: "cell", {run.cost_label.clone().unwrap_or_else(|| "—".to_owned())} }
            if run.subject.is_some() || !run.tags.is_empty() {
                span { class: "sched-run-about", role: "cell",
                    if let Some(subject) = run.subject.clone() {
                        RunLink { link: subject, class: "sched-run-subject", tip: "Show the runs about it" }
                    }
                    for tag in run.tags.iter() {
                        RunLink { key: "{tag.label}", link: tag.clone(), class: "sched-run-tag", tip: "Show the runs with this tag" }
                    }
                }
            }
        }
    }
}

/// A subject or a tag. None of its clicks or keys reach the row it is on.
#[component]
fn RunLink(link: AutomationRunLinkView, class: &'static str, tip: &'static str) -> Element {
    let intent = link.intent.clone();
    rsx! {
        button {
            r#type: "button",
            class: "{class}",
            title: "{link.label}",
            "data-tip": "{tip}",
            "data-tab": tab_attr(&link.intent),
            onkeydown: |event: KeyboardEvent| event.stop_propagation(),
            onclick: move |event: MouseEvent| {
                event.stop_propagation();
                send(intent.clone());
            },
            "{link.label}"
        }
    }
}

/// The runs of every automation, with the Subject and Tag filters over them.
#[component]
pub fn AutomationRunsScreen(view: AutomationRunsView) -> Element {
    rsx! {
        div { class: "screen sched-detail sched-all-runs",
            ScreenBanner { banner: view.banner.clone(), tone: Tone::Danger }
            div { class: "sched-runs-filters",
                if let Some(subject) = &view.subject_label {
                    button {
                        r#type: "button",
                        class: "issues-filter-btn active sched-runs-subject",
                        "data-tip": "Show every subject",
                        aria_label: "Subject {subject}. Remove this filter",
                        onclick: |_| input(AutomationRunsInput::SetSubject { text: String::new() }),
                        "Subject"
                        span { class: "issues-filter-value", "{subject}" }
                        span { aria_hidden: "true", "\u{d7}" }
                    }
                } else {
                    FilterBox {
                        id: "automation-runs-subject",
                        label: "Subject",
                        value: view.subject_text.clone(),
                        placeholder: view.subject_placeholder.clone(),
                        focus: 0_u64,
                        oncommit: |text: String| input(AutomationRunsInput::SetSubject { text }),
                    }
                }
                TagFilter { tag: view.tag.clone(), tags: view.tags.clone() }
                if view.can_clear_filters {
                    button {
                        r#type: "button",
                        class: "issues-filter-btn clear",
                        onclick: |_| input(AutomationRunsInput::ClearFilters),
                        "Clear filters"
                    }
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else {
                RunsTable { runs: view.runs.clone() }
            }
            if view.has_more {
                div { class: "list-footer",
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !view.can_load_more,
                        onclick: |_| input(AutomationRunsInput::LoadMore),
                        "Load more"
                    }
                }
            }
        }
    }
}

#[component]
fn TagFilter(tag: Option<String>, tags: Vec<AutomationRunsTagView>) -> Element {
    let mut open = use_signal(|| false);
    let items: Vec<PopoverItem> = tags
        .iter()
        .enumerate()
        .map(|(at, t)| PopoverItem::new(at.to_string(), t.label.clone()))
        .collect();
    let selected = tags
        .iter()
        .position(|t| t.selected)
        .map(|at| at.to_string());
    rsx! {
        div { class: "issue-menu",
            button {
                r#type: "button",
                class: if tag.is_some() { "issues-filter-btn active" } else { "issues-filter-btn" },
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                "Tag"
                if let Some(tag) = &tag {
                    span { class: "issues-filter-value", "{tag}" }
                }
            }
            if open() {
                SearchPopover {
                    label: "Filter by tag",
                    heading: "Tag",
                    placeholder: "Search",
                    items,
                    selected,
                    on_select: move |id: String| {
                        open.set(false);
                        if let Some(choice) = id.parse::<usize>().ok().and_then(|at| tags.get(at)) {
                            input(choice.input.clone());
                        }
                    },
                    on_close: move |()| open.set(false),
                    footer: None,
                }
            }
        }
    }
}

/// The automation runs about the issue or pull request on screen, newest first.
#[component]
pub(crate) fn RunsAbout(view: AutomationRunsAboutView) -> Element {
    rsx! {
        section { class: "sched-detail sched-about", aria_label: "{view.title}",
            div { class: "sched-about-head",
                h2 { class: "pr-heading", "{view.title}" }
                if let Some(all) = view.all.clone() {
                    button {
                        r#type: "button",
                        class: "link",
                        onclick: move |_| send(all.intent.clone()),
                        "{all.label}"
                    }
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if !view.runs.is_empty() {
                RunsTable { runs: view.runs.clone() }
            }
        }
    }
}

/// Which issue or pull request Run now is for: a search field over the repository's, as in the
/// other searchable lists. Up and Down move, Return picks.
#[component]
pub(crate) fn ItemPickerDialog(view: AutomationItemPickerView) -> Element {
    let mut list = use_signal(PopoverList::new);
    let items: Vec<PopoverItem> = view
        .rows
        .iter()
        .map(|row| PopoverItem::new(row.key.clone(), row.title.clone()).detail(row.detail.clone()))
        .collect();
    let drawn = list.read().view(&items, None);
    let blocked = view.disabled_reason.is_some();
    let searched = !drawn.query.trim().is_empty();
    let keys = items.clone();
    rsx! {
        Modal {
            title: view.title.clone(),
            focus: ".sched-item-search",
            onclose: |()| pick(AutomationItemInput::Cancel),
            footer: rsx! {
                if view.loading {
                    span { class: "spinner", "Loading…" }
                }
                if let Some(reason) = &view.disabled_reason {
                    p { class: "caption modal-reason", "{reason}" }
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| pick(AutomationItemInput::Cancel),
                    "Cancel"
                }
            },
            div { class: "form sched-item-body",
                p { class: "caption", "{view.intro}" }
                input {
                    class: "field sched-item-search",
                    r#type: "text",
                    placeholder: "{view.placeholder}",
                    aria_label: "{view.placeholder}",
                    spellcheck: false,
                    autocomplete: "off",
                    value: "{drawn.query}",
                    oninput: move |event| {
                        let text = event.value();
                        list.write().set_query(text.clone());
                        pick(AutomationItemInput::SetQuery { text });
                    },
                    onkeydown: move |event: KeyboardEvent| {
                        let delta = match event.key() {
                            Key::ArrowDown => 1,
                            Key::ArrowUp => -1,
                            Key::Enter => {
                                event.prevent_default();
                                let chosen = list.peek().choose(&keys);
                                if let Some(key) = chosen.filter(|_| !blocked) {
                                    pick(AutomationItemInput::Pick { key });
                                }
                                return;
                            }
                            _ => return,
                        };
                        event.prevent_default();
                        list.write().move_highlight(&keys, delta);
                        document::eval(SCROLL_HIGHLIGHTED);
                    },
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                div { class: "sched-item-rows", role: "listbox", aria_label: "{view.title}",
                    for row in drawn.groups.iter().flat_map(|group| group.rows.iter()) {
                        PopoverRow {
                            key: "{row.id}",
                            row: row.clone(),
                            on_select: move |key: String| {
                                if !blocked {
                                    pick(AutomationItemInput::Pick { key });
                                }
                            },
                            pin_prefix: None,
                        }
                    }
                }
                if let Some(empty) = view.empty_message.as_ref().filter(|_| !searched) {
                    p { class: "caption", "{empty}" }
                } else if searched && drawn.empty_message.is_some() && !view.loading {
                    p { class: "caption", "No matches" }
                }
            }
        }
    }
}
