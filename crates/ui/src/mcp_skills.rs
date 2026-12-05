//! Hidden skills (OT plan 01a23a7f), drawn beside the MCP servers: the Settings block that hides a
//! skill from every run, and the block on a repository's screen that hides or shows one there. Every
//! word and flag comes from app-core's `SkillsView` and `SkillsRepositoryView`; the only state kept
//! here is the add box's unsent text, which empties the moment it is sent.

use dioxus::prelude::*;
use ot_app_core::{
    HiddenSkillRowView, Intent, McpInput, SkillOverrideRowView, SkillsInput, SkillsRepositoryView,
    SkillsView, Tone, skill_name_problem,
};

use crate::common::Banner;
use crate::settings_rows::{Chevron, SettingsSection};

fn skills(input: SkillsInput) {
    crate::common::send(Intent::Mcp {
        input: McpInput::Skills(input),
    });
}

/// The `<option>` values of the tri-state select.
fn choice_value(hidden: Option<bool>) -> &'static str {
    match hidden {
        None => "inherit",
        Some(true) => "hidden",
        Some(false) => "shown",
    }
}

/// The add box and its button; `onadd` gets the trimmed name once it passes the name check.
#[component]
fn AddBox(
    placeholder: String,
    label: String,
    enabled: bool,
    onadd: EventHandler<String>,
) -> Element {
    let mut name = use_signal(String::new);
    let typed = name();
    let problem = if typed.trim().is_empty() {
        None
    } else {
        skill_name_problem(&typed)
    };
    let ready = enabled && !typed.trim().is_empty() && problem.is_none();
    let mut add = move || {
        let value = name().trim().to_owned();
        if !value.is_empty() && skill_name_problem(&value).is_none() {
            onadd.call(value);
            name.set(String::new());
        }
    };
    rsx! {
        div { class: "ws-row",
            div { class: "ws-row-text",
                if let Some(problem) = &problem {
                    div { class: "ws-error", role: "alert", "{problem}" }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_label: "{placeholder}",
                    placeholder: "{placeholder}",
                    value: "{name}",
                    disabled: !enabled,
                    spellcheck: false,
                    autocomplete: "off",
                    aria_invalid: problem.is_some(),
                    oninput: move |event| name.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && ready {
                            add();
                        }
                    },
                }
                button {
                    r#type: "button",
                    class: "btn",
                    disabled: !ready,
                    onclick: move |_| add(),
                    "{label}"
                }
            }
        }
    }
}

/// The hidden skills section on the "MCP & Skills" page.
#[component]
pub fn SkillsSection(view: SkillsView) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(),
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-desc", "{view.intro}" }
                    if let Some(reason) = &view.disabled_reason {
                        div { class: "ws-row-desc", "{reason}" }
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "ws-row",
                    div { class: "ws-error", role: "alert", "{error}" }
                }
            }
            for row in view.rows.iter() {
                HiddenRow { key: "{row.name}", row: row.clone() }
            }
            if let Some(message) = &view.empty_message {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-desc", "{message}" }
                    }
                }
            }
            AddBox {
                placeholder: view.add_placeholder.clone(),
                label: view.add_label.clone(),
                enabled: view.can_change,
                onadd: move |name| skills(SkillsInput::Hide { name }),
            }
        }
    }
}

/// One skill hidden in Settings, with its Show button.
#[component]
fn HiddenRow(row: HiddenSkillRowView) -> Element {
    let name = row.name.clone();
    rsx! {
        div { class: "ws-row", "data-skill": "{row.name}",
            div { class: "ws-row-text",
                span { class: "ws-row-title mcp-transport", "{row.name}" }
                if let Some(detail) = &row.detail {
                    div { class: "ws-row-desc", "{detail}" }
                }
            }
            div { class: "ws-row-control",
                button {
                    r#type: "button",
                    class: "btn",
                    disabled: !row.can_show,
                    onclick: move |_| skills(SkillsInput::Show { name: name.clone() }),
                    "{row.show_label}"
                }
            }
        }
    }
}

/// The skills block of a repository's screen. Draws nothing until the skills have arrived.
#[component]
pub fn SkillsRepositoryBlock(view: SkillsRepositoryView, repository_id: String) -> Element {
    if !view.loaded && view.error.is_none() {
        return rsx! {};
    }
    let known = !repository_id.is_empty();
    rsx! {
        h3 { class: "section", "{view.heading}" }
        div { class: "ws-page",
            div { class: "subtitle", "{view.note}" }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if let Some(message) = &view.empty_message {
                div { class: "subtitle", "{message}" }
            }
            if !view.rows.is_empty() {
                div { class: "ws-card",
                    for row in view.rows.iter() {
                        SkillOverrideRow { key: "{row.name}", row: row.clone() }
                    }
                }
            }
            div { class: "ws-card",
                AddBox {
                    placeholder: view.add_placeholder.clone(),
                    label: view.add_label.clone(),
                    enabled: view.can_change && known,
                    onadd: move |name| skills(SkillsInput::SetRepository {
                        name,
                        repository_id: repository_id.clone(),
                        hidden: Some(true),
                    }),
                }
            }
        }
    }
}

/// One tri-state row: the skill, whether it is hidden here and why, and the select.
#[component]
fn SkillOverrideRow(row: SkillOverrideRowView) -> Element {
    let options = row.options.clone();
    let name = row.name.clone();
    let repository_id = row.repository_id.clone();
    rsx! {
        div { class: "ws-row mcp-override", "data-skill": "{row.name}",
            div { class: "ws-row-text",
                span { class: "ws-row-title mcp-transport", "{row.name}" }
                div { class: "ws-row-desc",
                    span { class: if row.hidden { "mcp-off" } else { "mcp-on" }, "{row.status_label}" }
                    " · {row.source_label}"
                }
            }
            div { class: "ws-row-control",
                span { class: "ws-select compact",
                    select {
                        aria_label: "{row.name}: follow Settings, hidden or shown",
                        disabled: !row.can_change,
                        onchange: move |event| {
                            let value = event.value();
                            if let Some(option) = options.iter().find(|o| choice_value(o.hidden) == value) {
                                skills(SkillsInput::SetRepository {
                                    name: name.clone(),
                                    repository_id: repository_id.clone(),
                                    hidden: option.hidden,
                                });
                            }
                        },
                        for option in row.options.iter() {
                            option {
                                key: "{choice_value(option.hidden)}",
                                value: "{choice_value(option.hidden)}",
                                selected: option.selected,
                                "{option.label}"
                            }
                        }
                    }
                    Chevron { down: true }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::SkillChoiceView;

    use super::*;

    #[test]
    fn the_tri_state_values_are_distinct() {
        assert_ne!(choice_value(None), choice_value(Some(true)));
        assert_ne!(choice_value(Some(true)), choice_value(Some(false)));
    }

    #[test]
    fn both_skill_blocks_build_without_panicking() {
        fn page() -> Element {
            let settings = SkillsView {
                heading: "Hidden skills".to_owned(),
                intro: "intro".to_owned(),
                rows: vec![HiddenSkillRowView {
                    name: "grilling".to_owned(),
                    detail: Some("Shown in api".to_owned()),
                    show_label: "Show".to_owned(),
                    can_show: true,
                }],
                empty_message: None,
                add_placeholder: "Skill name".to_owned(),
                add_label: "Hide".to_owned(),
                can_change: true,
                disabled_reason: None,
                error: Some("nope".to_owned()),
            };
            let repository = SkillsRepositoryView {
                heading: "Skills".to_owned(),
                note: "note".to_owned(),
                rows: vec![SkillOverrideRowView {
                    name: "grilling".to_owned(),
                    repository_id: "r".to_owned(),
                    hidden: true,
                    status_label: "Hidden".to_owned(),
                    source_label: "Follows Settings".to_owned(),
                    options: vec![SkillChoiceView {
                        hidden: None,
                        label: "Follow Settings (hidden)".to_owned(),
                        selected: true,
                    }],
                    can_change: true,
                }],
                loaded: true,
                add_placeholder: "Skill name".to_owned(),
                add_label: "Hide here".to_owned(),
                can_change: true,
                ..SkillsRepositoryView::default()
            };
            rsx! {
                SkillsSection { view: settings }
                SkillsRepositoryBlock { view: repository, repository_id: "r".to_owned() }
                SkillsRepositoryBlock {
                    view: SkillsRepositoryView::default(),
                    repository_id: String::new(),
                }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
