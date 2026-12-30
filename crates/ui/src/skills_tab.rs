//! A repository's skills (boards 4 and 4b): the summary card on Agent setup that leads to them, the
//! Skills tab (filter, grouped rows with Inherit / Shown / Hidden each) and the tab's right rail.
//! Every word, count, tone and disabled reason comes from app-core's `RepositorySkillsView` and
//! `SkillsCardView`; nothing here decides anything.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, RepositoryDetailInput, RepositorySkillsInput, RepositorySkillsView, RepositoryTab,
    SkillChoiceView, SkillGroupView, SkillRowView, SkillsCardView, choice_intent,
};

use crate::common::{KeyHints, send, tone};
use crate::issues::FilterBox;

fn skills_input(input: RepositorySkillsInput) {
    send(Intent::RepositorySkills { input });
}

/// The keys of the Skills tab and of a skill's screen. `data-skill-keys` on the screen's root says
/// which one is on (`list` or `detail`): J and K move along the rows (list) or step to the previous
/// and next skill (detail), H hides or shows the focused (or open) skill here, I goes back to
/// inherit (list), O opens the open skill in the editor and Esc goes back (detail). Never while a
/// field, a menu or a dialog has the keyboard. The model's `key_hints` name them.
const SKILL_KEYS: &str = r"
if (window.otSkillKeys) document.removeEventListener('keydown', window.otSkillKeys, true);
const handler = (event) => {
  const root = document.querySelector('[data-skill-keys]');
  if (!root) return;
  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || event.isComposing) return;
  const target = event.target;
  if (target && target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])')) return;
  if (document.querySelector('.modal-overlay, .cmd-panel, .menu, .drawer.sheet')) return;
  const mode = root.dataset.skillKeys;
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (mode === 'detail') {
    const message = { j: 'next', k: 'previous', h: 'toggle', o: 'editor', Escape: 'back' }[key];
    if (!message || (event.repeat && message !== 'next' && message !== 'previous')) return;
    event.preventDefault();
    dioxus.send(message);
    return;
  }
  const rows = Array.from(document.querySelectorAll('.skill-row'));
  const at = rows.indexOf(document.activeElement);
  if (key === 'j' || key === 'k') {
    if (!rows.length) return;
    event.preventDefault();
    const next = key === 'j' ? Math.min(rows.length - 1, at + 1) : Math.max(0, at < 0 ? 0 : at - 1);
    rows[next].focus();
    rows[next].scrollIntoView({ block: 'nearest' });
  } else if ((key === 'h' || key === 'i') && at >= 0 && !event.repeat) {
    event.preventDefault();
    dioxus.send((key === 'h' ? 'toggle:' : 'inherit:') + rows[at].dataset.key);
  }
};
document.addEventListener('keydown', handler, true);
window.otSkillKeys = handler;
await new Promise(() => {});
";

/// What a skill key asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SkillKey {
    Next,
    Previous,
    /// H: hide a loaded skill here, show one that is not loaded. On the list, the focused row's key.
    Toggle(Option<String>),
    /// I: back to inherit, for the focused row's key.
    Inherit(String),
    OpenInEditor,
    Back,
}

/// Listens for the skill keys. The screen's root carries `data-skill-keys="list|detail"`.
#[component]
pub(crate) fn SkillKeys(onkey: EventHandler<SkillKey>) -> Element {
    use_future(move || async move {
        let mut listener = document::eval(SKILL_KEYS);
        while let Ok(message) = listener.recv::<String>().await {
            let key = match message.as_str() {
                "next" => SkillKey::Next,
                "previous" => SkillKey::Previous,
                "toggle" => SkillKey::Toggle(None),
                "editor" => SkillKey::OpenInEditor,
                "back" => SkillKey::Back,
                other => match other.split_once(':') {
                    Some(("toggle", key)) => SkillKey::Toggle(Some(key.to_owned())),
                    Some(("inherit", key)) => SkillKey::Inherit(key.to_owned()),
                    _ => continue,
                },
            };
            onkey.call(key);
        }
    });
    rsx! {}
}

/// The segmented Inherit / Shown / Hidden control of a skill; the options carry what to send.
#[component]
pub(crate) fn ChoiceControl(
    name: String,
    repository_id: String,
    options: Vec<SkillChoiceView>,
    enabled: bool,
    label: String,
) -> Element {
    rsx! {
        div {
            class: "seg-group",
            role: "group",
            aria_label: "{label}",
            onclick: |event| event.stop_propagation(),
            for option in options.iter().cloned() {
                {
                    let (name, repository_id) = (name.clone(), repository_id.clone());
                    rsx! {
                        button {
                            key: "{option.label}",
                            r#type: "button",
                            aria_pressed: "{option.selected}",
                            disabled: !enabled,
                            onclick: move |_| send(choice_intent(&name, &repository_id, option.hidden)),
                            "{option.label}"
                        }
                    }
                }
            }
        }
    }
}

/// The card on Agent setup: how many skills load here, where they come from and what is hidden,
/// with the button to the Skills tab.
#[component]
pub(crate) fn SkillsCard(view: SkillsCardView) -> Element {
    rsx! {
        section { class: "pg-card", aria_label: "{view.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.title}" }
                if let Some(headline) = &view.headline {
                    span { class: "pg-card-count", "{headline}" }
                }
            }
            if view.detail.is_some() || view.hidden_detail.is_some() || view.message.is_some() {
                div { class: "pg-card-body",
                    if let Some(detail) = &view.detail {
                        span { class: "pg-card-text", "{detail}" }
                    }
                    if let Some(hidden) = &view.hidden_detail {
                        span { class: "pg-card-text t-warning", "{hidden}" }
                    }
                    if let Some(message) = &view.message {
                        span { class: "pg-card-text", "{message}" }
                    }
                }
            }
            button {
                r#type: "button",
                class: "pg-card-foot",
                onclick: |_| {
                    send(Intent::RepositoryDetail {
                        input: RepositoryDetailInput::SetTab {
                            tab: RepositoryTab::Skills,
                        },
                    });
                },
                "{view.action_label}"
            }
        }
    }
}

/// The Skills tab: the filter bar and the groups of rows.
#[component]
pub(crate) fn SkillsTab(view: RepositorySkillsView) -> Element {
    rsx! {
        div { class: "skills",
            div { class: "skills-bar",
                FilterBox {
                    id: "skills-filter",
                    label: "{view.filter_placeholder}",
                    value: view.filter.clone(),
                    placeholder: view.filter_placeholder.clone(),
                    focus: 0_u64,
                    oncommit: |text: String| skills_input(RepositorySkillsInput::SetFilter { text }),
                }
                button {
                    r#type: "button",
                    class: if view.hidden_only { "issues-filter-btn active" } else { "issues-filter-btn" },
                    aria_pressed: "{view.hidden_only}",
                    onclick: {
                        let hidden_only = !view.hidden_only;
                        move |_| skills_input(RepositorySkillsInput::SetHiddenOnly { hidden_only })
                    },
                    "{view.hidden_only_label}"
                }
                button {
                    r#type: "button",
                    class: "issues-filter-btn",
                    disabled: !view.can_rescan,
                    onclick: |_| skills_input(RepositorySkillsInput::Rescan),
                    "{view.rescan_label}"
                }
                span { class: "skills-headline", "{view.summary.headline}" }
            }
            if let Some(error) = &view.error {
                div { class: "pg-card-text t-danger", role: "alert", "{error}" }
            }
            if let Some(message) = &view.empty_message {
                div { class: "pg-card-text", "{message}" }
            }
            for group in view.groups.iter() {
                SkillGroup { key: "{group.label}", group: group.clone() }
            }
        }
    }
}

#[component]
fn SkillGroup(group: SkillGroupView) -> Element {
    rsx! {
        section { class: "skills-group", aria_label: "{group.label}",
            div { class: "skills-group-head",
                span { class: "skills-group-label", "{group.label}" }
                span { "{group.count}" }
                if !group.path_hint.is_empty() {
                    span { class: "mono", "{group.path_hint}" }
                }
            }
            for row in group.rows.iter() {
                SkillRow { key: "{row.key}", row: row.clone() }
            }
        }
    }
}

#[component]
fn SkillRow(row: SkillRowView) -> Element {
    let key = row.key.clone();
    let open_key = row.key.clone();
    let found = row.found;
    let dot = match (row.found, row.loaded) {
        (true, true) => "skill-dot on",
        (true, false) => "skill-dot off",
        (false, _) => "skill-dot missing",
    };
    rsx! {
        div {
            class: if found { "skill-row" } else { "skill-row static" },
            tabindex: "0",
            role: if found { "link" },
            "data-key": "{key}",
            "data-tip": "{row.state_label}",
            onclick: {
                let key = open_key.clone();
                move |_| {
                    if found {
                        skills_input(RepositorySkillsInput::Open { path: key.clone() });
                    }
                }
            },
            onkeydown: move |event| {
                if found && event.key() == Key::Enter {
                    event.prevent_default();
                    skills_input(RepositorySkillsInput::Open { path: open_key.clone() });
                }
            },
            span { class: "{dot}", aria_hidden: "true" }
            span { class: "skill-name", "{row.name}" }
            span { class: "skill-text",
                if let Some(description) = &row.description {
                    span { class: "skill-desc", "{description}" }
                }
                if let Some(note) = &row.note {
                    span { class: "skill-note {tone(row.note_tone)}", "{note}" }
                }
                if !row.can_change && let Some(reason) = &row.disabled_reason {
                    span { class: "skill-note pg-muted", "{reason}" }
                }
            }
            ChoiceControl {
                name: row.name.clone(),
                repository_id: row.repository_id.clone(),
                options: row.options.clone(),
                enabled: row.can_change,
                label: "{row.name}",
            }
        }
    }
}

/// The Skills tab's right rail: what loads here, where skills come from, when they were read, and
/// the way to the settings.
#[component]
pub(crate) fn SkillsRail(view: RepositorySkillsView) -> Element {
    rsx! {
        aside { class: "pg-rail", aria_label: "{view.summary.headline}",
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head", h2 { "{view.summary.headline}" } }
                for row in view.summary.rows.iter() {
                    div { key: "{row.label}", class: "pg-rail-row",
                        span { class: "pg-muted", "{row.label}" }
                        span { class: "props-value {tone(row.tone)}", "{row.value}" }
                    }
                }
            }
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head", h2 { "{view.sources_heading}" } }
                for source in view.sources.iter() {
                    div { key: "{source.path}", class: "pg-rail-card",
                        span { class: "mono pg-rail-path", "{source.path}" }
                        span { class: "pg-muted", "{source.detail}" }
                    }
                }
                if let Some(note) = &view.scanned_note {
                    span { class: "pg-muted", "{note}" }
                }
            }
            section { class: "pg-rail-actions",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !view.settings_action.enabled(),
                    "data-tip": view.settings_action.disabled_reason.clone().unwrap_or_default(),
                    onclick: {
                        let intent = view.settings_action.intent.clone();
                        move |_| send(intent.clone())
                    },
                    "{view.settings_action.label}"
                }
            }
        }
    }
}

/// The key strip under the Skills tab.
#[component]
pub(crate) fn SkillsKeyStrip(view: RepositorySkillsView) -> Element {
    rsx! {
        KeyHints {
            hints: view.key_hints.iter().map(|h| (h.key.clone().unwrap_or_default(), h.label.clone())).collect::<Vec<_>>(),
            end: None,
        }
    }
}

/// What H does on the list for the row with `key`: show a skill that does not load, hide one that
/// does, or back to inherit (`None`) for I.
pub(crate) fn key_choice(view: &RepositorySkillsView, key: &str, inherit: bool) -> Option<Intent> {
    let row = view
        .groups
        .iter()
        .flat_map(|g| g.rows.iter())
        .find(|r| r.key == key)?;
    row.can_change.then(|| {
        choice_intent(
            &row.name,
            &row.repository_id,
            if inherit { None } else { Some(row.loaded) },
        )
    })
}
