//! A skill's screen (boards 4c and 4d): the repository's skills in a rail, the open file in the
//! main column (`SKILL.md` as a frontmatter card and rendered Markdown, or any file as numbered
//! source) and the skill's properties beside it. Everything shown comes from app-core's
//! `RepositorySkillDetailView`; the title bar (breadcrumb, stepper, Copy path, Reveal in Finder,
//! Open in editor) is the shell's, from the view's `toolbar`.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, RepositorySkillDetailView, RepositorySkillsInput, SkillContentKind, SkillContentView,
    SkillFieldView, SkillGroupView, SkillRowView, StepDirection, choice_intent,
};

use crate::common::{Banner, KeyHints, Pill, Wide, send, tone};
use crate::inspector::DetailLayout;
use crate::markdown::Markdown;
use crate::properties::Properties;
use crate::skills_tab::{ChoiceControl, SkillKey, SkillKeys};

/// The file a skill is read from: what "Back to SKILL.md" selects.
const SKILL_FILE: &str = "SKILL.md";

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

fn skills_input(input: RepositorySkillsInput) {
    send(Intent::RepositorySkills { input });
}

/// The skill's screen.
#[component]
pub fn SkillDetailScreen(view: RepositorySkillDetailView) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    // The rail is a column only with room left for the file beside it and the properties.
    // The hook runs on every render: behind `wide &&` it would be skipped once the window is narrow.
    let roomy_context = try_use_context::<crate::common::Roomy>();
    let roomy = wide && roomy_context.is_none_or(|roomy| roomy.0());
    let mut rail_open = use_signal(|| false);
    // Another skill (stepped to, or picked in the rail) closes the sheet.
    use_effect(use_reactive!(|view| {
        let _ = view.path;
        rail_open.set(false);
    }));
    let (name, repository_id) = (view.name.clone(), view.repository_id.clone());
    let (loaded, can_change) = (view.loaded, view.choice.can_change);
    let properties = rsx! {
        Inspector { view: view.clone() }
    };
    rsx! {
        div { class: "skill-screen", "data-skill-keys": "detail",
            SkillKeys {
                onkey: move |key: SkillKey| match key {
                    SkillKey::Next => skills_input(RepositorySkillsInput::Step {
                        direction: StepDirection::Next,
                    }),
                    SkillKey::Previous => skills_input(RepositorySkillsInput::Step {
                        direction: StepDirection::Previous,
                    }),
                    SkillKey::Toggle(_) => {
                        if can_change {
                            send(choice_intent(&name, &repository_id, Some(loaded)));
                        }
                    }
                    SkillKey::OpenInEditor => skills_input(RepositorySkillsInput::OpenInEditor),
                    SkillKey::Back => skills_input(RepositorySkillsInput::BackToList),
                    SkillKey::Inherit(_) => {}
                },
            }
            DetailLayout {
                open: wide,
                dock: rsx! {},
                inspector: properties.clone(),
                rail: rsx! {
                    Rail {
                        view: view.clone(),
                        inline: roomy,
                        open: rail_open(),
                        onclose: move |()| rail_open.set(false),
                    }
                },
                div { class: "skill-main",
                    if !roomy {
                        div { class: "issue-sheets",
                            button {
                                r#type: "button",
                                class: "btn",
                                "data-slot": "button",
                                onclick: move |_| rail_open.set(true),
                                "{view.rail_heading}"
                            }
                        }
                    }
                    Header { view: view.clone() }
                    if let Some(error) = &view.error {
                        Banner { text: error.clone(), tone: ot_app_core::Tone::Danger }
                    }
                    SkillFile {
                        name: view.name.clone(),
                        frontmatter: view.frontmatter.clone(),
                        content: view.content.clone(),
                        onaction: |action: SkillFileAction| skills_input(match action {
                            SkillFileAction::SetRendered(rendered) => {
                                RepositorySkillsInput::SetRendered { rendered }
                            }
                            SkillFileAction::BackToSkill => RepositorySkillsInput::SelectFile {
                                path: SKILL_FILE.to_owned(),
                            },
                            SkillFileAction::OpenInEditor => RepositorySkillsInput::OpenInEditor,
                        }),
                    }
                    if !wide {
                        {properties}
                    }
                }
            }
            KeyHints {
                hints: view.key_hints.iter().map(|h| (h.key.clone().unwrap_or_default(), h.label.clone())).collect::<Vec<_>>(),
                end: None,
            }
        }
    }
}

/// The skills of the repository by source, the open one highlighted: a column beside the file
/// when there is room, a sheet from the left (`open`) when not.
#[component]
fn Rail(
    view: RepositorySkillDetailView,
    inline: bool,
    open: bool,
    onclose: EventHandler<()>,
) -> Element {
    use_effect(use_reactive!(|view| {
        let _ = view.path;
        document::eval(
            "requestAnimationFrame(() => { const row = document.querySelector('.skill-rail-row.current'); if (row) row.scrollIntoView({ block: 'nearest' }); });",
        );
    }));
    let body = rsx! {
        nav { class: "rail", aria_label: "{view.rail_heading}",
            for group in view.rail.iter() {
                RailGroup { key: "{group.label}", group: group.clone() }
            }
        }
    };
    if inline {
        return rsx! {
            aside { class: "drawer rail-pane", aria_label: "{view.rail_heading}",
                div { class: "drawer-body rail-body", {body} }
            }
        };
    }
    if !open {
        return rsx! {};
    }
    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| onclose.call(()) }
        aside {
            class: "drawer sheet rail-sheet",
            role: "dialog",
            aria_label: "{view.rail_heading}",
            div { class: "drawer-body rail-body",
                div { class: "drawer-head",
                    h2 { class: "h2", "{view.rail_heading}" }
                    button {
                        class: "icon-btn",
                        aria_label: "{view.rail_heading}",
                        "data-tip": "{view.rail_heading}",
                        onclick: move |_| onclose.call(()),
                        crate::common::Icon { d: ICON_CLOSE }
                    }
                }
                {body}
            }
        }
    }
}

#[component]
fn RailGroup(group: SkillGroupView) -> Element {
    rsx! {
        div { class: "rail-head",
            span { "{group.label}" }
            span { "{group.count}" }
        }
        for row in group.rows.iter() {
            RailRow { key: "{row.key}", row: row.clone() }
        }
    }
}

#[component]
fn RailRow(row: SkillRowView) -> Element {
    let key = row.key.clone();
    let dot = if row.loaded {
        "skill-dot on"
    } else {
        "skill-dot off"
    };
    rsx! {
        button {
            r#type: "button",
            class: if row.current { "rail-row skill-rail-row current selected" } else { "rail-row skill-rail-row" },
            aria_current: if row.current { "true" },
            disabled: !row.found,
            onclick: move |_| {
                if !row.current {
                    skills_input(RepositorySkillsInput::Open { path: key.clone() });
                }
            },
            span { class: "{dot}", aria_hidden: "true" }
            span { class: "rail-title mono", "{row.name}" }
            if let Some(note) = &row.note {
                span { class: "rail-status {tone(row.note_tone)}", "{note}" }
            }
        }
    }
}

/// The skill's name, whether a run here loads it, and where it comes from.
#[component]
fn Header(view: RepositorySkillDetailView) -> Element {
    rsx! {
        header { class: "skill-head",
            div { class: "skill-title-row",
                h2 { class: "h2 skill-title", "{view.name}" }
                Pill { label: view.state_label.clone(), tone: view.state_tone }
                if view.loading {
                    span { class: "spinner", "\u{2026}" }
                }
            }
            div { class: "pg-meta",
                span { "{view.source_label}" }
                span { class: "mono", "{view.folder_label}" }
                span { "{view.slash_label}" }
                if !view.files_label.is_empty() {
                    span { "{view.files_label}" }
                }
            }
        }
    }
}

/// What the open file's controls ask for; the screen that draws the file sends it to its model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillFileAction {
    /// Draw the Markdown rendered, or as source.
    SetRendered(bool),
    /// From another file back to `SKILL.md`.
    BackToSkill,
    OpenInEditor,
}

/// The open file: the header line, then what the file is. Shared with the Skills screen's page.
#[component]
pub(crate) fn SkillFile(
    name: String,
    frontmatter: Vec<SkillFieldView>,
    content: SkillContentView,
    onaction: EventHandler<SkillFileAction>,
) -> Element {
    let show_frontmatter = !content.is_other_file
        && content.kind == SkillContentKind::Markdown
        && content.rendered
        && !frontmatter.is_empty();
    rsx! {
        section { class: "skill-file", aria_label: "{content.path}", "data-text-menu": "true",
            div { class: "skill-file-head",
                if !content.modes.is_empty() {
                    div { class: "seg-group", role: "group", aria_label: "{content.path}",
                        for mode in content.modes.iter() {
                            {
                                let rendered = mode.rendered;
                                rsx! {
                                    button {
                                        key: "{mode.label}",
                                        r#type: "button",
                                        aria_pressed: "{mode.selected}",
                                        onclick: move |_| onaction.call(SkillFileAction::SetRendered(rendered)),
                                        "{mode.label}"
                                    }
                                }
                            }
                        }
                    }
                }
                span { class: "pg-muted skill-file-header", "{content.header}" }
                if let Some(back) = &content.back_label {
                    button {
                        r#type: "button",
                        class: "link skill-file-back",
                        onclick: move |_| onaction.call(SkillFileAction::BackToSkill),
                        "{back}"
                    }
                }
            }
            if show_frontmatter {
                section { class: "skill-front", aria_label: "{name}",
                    for field in frontmatter.iter() {
                        div { key: "{field.key}", class: "skill-front-row",
                            span { class: "skill-front-key mono", "{field.key}" }
                            span { class: "skill-front-value", "{field.value}" }
                        }
                    }
                }
            }
            Body { content: content.clone(), onaction }
        }
    }
}

#[component]
fn Body(content: SkillContentView, onaction: EventHandler<SkillFileAction>) -> Element {
    match content.kind {
        SkillContentKind::Loading => rsx! {
            span { class: "spinner", "\u{2026}" }
        },
        SkillContentKind::Failed
        | SkillContentKind::TooLarge
        | SkillContentKind::NotPreviewable => {
            rsx! {
                div { class: "skill-notice",
                    if let Some(notice) = &content.notice {
                        span { class: "pg-card-text", "{notice}" }
                    }
                    if let Some(label) = &content.notice_action_label {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| onaction.call(SkillFileAction::OpenInEditor),
                            "{label}"
                        }
                    }
                }
            }
        }
        SkillContentKind::Markdown if content.rendered => rsx! {
            if let Some(document) = &content.markdown {
                div { class: "skill-md",
                    Markdown { doc: document.clone() }
                }
            }
        },
        SkillContentKind::Markdown | SkillContentKind::Source => rsx! {
            Source { content }
        },
    }
}

/// The file's lines, each under its number.
#[component]
fn Source(content: SkillContentView) -> Element {
    rsx! {
        div { class: "skill-source", role: "group", aria_label: "{content.path}",
            for line in content.source_lines.iter() {
                div { key: "{line.number}", class: "skill-line",
                    span { class: "skill-line-no", aria_hidden: "true", "{line.number}" }
                    span { class: "skill-line-text", "{line.text}" }
                }
            }
        }
    }
}

/// The properties column: the Inherit / Shown / Hidden choice with its explanation, the
/// properties and the files.
#[component]
fn Inspector(view: RepositorySkillDetailView) -> Element {
    let choice = view.choice.clone();
    rsx! {
        div { class: "skill-inspector",
            section { class: "props", aria_label: "{choice.heading}",
                h2 { class: "props-title", "{choice.heading}" }
                ChoiceControl {
                    name: choice.name.clone(),
                    repository_id: choice.repository_id.clone(),
                    options: choice.options.clone(),
                    enabled: choice.can_change,
                    label: "{choice.name}",
                }
                span { class: "pg-muted", "{choice.explanation}" }
                if !choice.can_change && let Some(reason) = &choice.disabled_reason {
                    span { class: "pg-muted t-warning", "{reason}" }
                }
            }
            Properties { title: view.properties_heading.clone(), rows: view.properties.clone() }
            if !view.files.is_empty() {
                section { class: "props", aria_label: "{view.files_heading}",
                    h2 { class: "props-title", "{view.files_heading}" }
                    for file in view.files.iter() {
                        {
                            let path = file.path.clone();
                            rsx! {
                                button {
                                    key: "{file.path}",
                                    r#type: "button",
                                    class: if file.selected { "skill-file-row selected" } else { "skill-file-row" },
                                    aria_current: if file.selected { "true" },
                                    onclick: move |_| skills_input(RepositorySkillsInput::SelectFile {
                                        path: path.clone(),
                                    }),
                                    span { class: "mono skill-file-path", "{file.path}" }
                                    span { class: "pg-muted", "{file.detail}" }
                                }
                            }
                        }
                    }
                    if let Some(note) = &view.files_note {
                        span { class: "pg-muted", "{note}" }
                    }
                }
            }
        }
    }
}
