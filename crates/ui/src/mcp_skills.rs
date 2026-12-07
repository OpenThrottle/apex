//! Hidden skills (OT plan 01a23a7f), drawn beside the MCP servers: the Settings block that hides a
//! skill from every run. (A repository's own choices are `skills_tab.rs`.) Every word and flag comes
//! from app-core's `SkillsView`; the only state kept
//! here is the add box's unsent text, which empties the moment it is sent.

use dioxus::prelude::*;
use ot_app_core::{
    HiddenSkillRowView, Intent, McpInput, SkillsInput, SkillsView, skill_name_problem,
};

use crate::settings_rows::SettingsSection;

fn skills(input: SkillsInput) {
    crate::common::send(Intent::Mcp {
        input: McpInput::Skills(input),
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_block_builds_without_panicking() {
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
            rsx! {
                SkillsSection { view: settings }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
