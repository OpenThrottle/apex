//! The hidden skills block (OT plan 01a23a7f): skills agents never load, set in Settings and
//! overridden per repository.
//!
//! **Where it lives.** It is part of the MCP & Skills page: [`McpSettings`](crate::McpSettings)
//! owns a [`SkillsBlock`], reads `skills.list` whenever it reads `mcp.list`, and draws
//! [`SkillsView`] under the servers and [`SkillsRepositoryView`] on a repository's screen. Its
//! intents travel as `McpInput::Skills`.
//!
//! **Saving.** Nothing is applied optimistically: the list shows what the daemon last answered,
//! and `skills.setHidden` answers with the whole list, so each write replaces it.

use std::str::FromStr;

use ot_client::domain::{RepositoryId, SKILL_NAME_MAX, SkillName, SkillScope, SkillVisibility};

use crate::catalog::Catalog;
use crate::effect::Effect;

/// What the user can do with hidden skills.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillsInput {
    /// "Hide" in Settings: hide a skill from every run.
    Hide { name: String },
    /// "Show" on a hidden skill's row in Settings.
    Show { name: String },
    /// A repository's choice for a skill: `Some(true)` hides it there, `Some(false)` shows it
    /// though Settings hides it, `None` follows Settings again.
    SetRepository {
        name: String,
        repository_id: String,
        hidden: Option<bool>,
    },
}

/// One hidden skill in Settings, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenSkillRowView {
    pub name: String,
    /// "Shown in api", "Shown in 2 repositories": what repositories change. None without.
    pub detail: Option<String>,
    /// "Show".
    pub show_label: String,
    pub can_show: bool,
}

/// The hidden skills block of Settings, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsView {
    /// "Hidden skills".
    pub heading: String,
    pub intro: String,
    /// The skills hidden in Settings, by name.
    pub rows: Vec<HiddenSkillRowView>,
    /// "No skill is hidden." when there are none.
    pub empty_message: Option<String>,
    /// The add box: its placeholder and its button.
    pub add_placeholder: String,
    pub add_label: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// One choice of a repository's skill control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillChoiceView {
    /// What to send: `None` follows Settings, `Some(true)` hides, `Some(false)` shows.
    pub hidden: Option<bool>,
    /// "Follow Settings (hidden)", "Hidden", "Shown".
    pub label: String,
    pub selected: bool,
}

/// A repository's setting for a skill, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillOverrideRowView {
    pub name: String,
    pub repository_id: String,
    /// Whether runs in this repository hide it now.
    pub hidden: bool,
    /// "Hidden" or "Shown".
    pub status_label: String,
    /// "Follows Settings" or "Set for this repository".
    pub source_label: String,
    pub options: Vec<SkillChoiceView>,
    pub can_change: bool,
}

/// The skills block of a repository's screen, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillsRepositoryView {
    /// "Skills".
    pub heading: String,
    pub note: String,
    /// Every skill hidden in Settings or set for this repository.
    pub rows: Vec<SkillOverrideRowView>,
    pub loaded: bool,
    pub empty_message: Option<String>,
    /// The box to hide one more skill here: its placeholder and its button.
    pub add_placeholder: String,
    pub add_label: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// What is wrong with a skill name typed into an add box, for its inline error.
#[must_use]
pub fn skill_name_problem(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        Some("Type a skill's name.".to_owned())
    } else if SkillName::from_str(name).is_err() {
        Some(format!(
            "Use the skill's name: 1–{SKILL_NAME_MAX} lower-case letters, digits and single \
             hyphens (a plugin's skill may be plugin:skill)."
        ))
    } else {
        None
    }
}

fn repositories_label(count: usize) -> String {
    if count == 1 {
        "1 repository".to_owned()
    } else {
        format!("{count} repositories")
    }
}

/// What repositories change about a skill hidden in Settings: "Shown in api", "Shown in 2
/// repositories".
fn detail(skill: &SkillVisibility, repositories: &Catalog) -> Option<String> {
    let shown: Vec<String> = skill
        .repository_overrides
        .iter()
        .filter(|o| !o.hidden)
        .map(|o| {
            repositories
                .repository(o.repository_id)
                .map_or_else(|| "a repository".to_owned(), |r| r.name.clone())
        })
        .collect();
    match shown.as_slice() {
        [] => None,
        [one] => Some(format!("Shown in {one}")),
        many => Some(format!("Shown in {}", repositories_label(many.len()))),
    }
}

/// The hidden skills, as last read, and what went wrong with them.
#[derive(Debug, Default)]
pub(crate) struct SkillsBlock {
    skills: Option<Vec<SkillVisibility>>,
    error: Option<String>,
}

impl SkillsBlock {
    /// Every skill someone set the visibility of, once read.
    pub(crate) fn visibility(&self) -> Option<&[SkillVisibility]> {
        self.skills.as_deref()
    }

    pub(crate) fn loaded(&mut self, skills: Vec<SkillVisibility>) {
        self.skills = Some(skills);
        self.error = None;
    }

    pub(crate) fn load_failed(&mut self, message: Option<String>) {
        self.error = message;
    }

    pub(crate) fn write_failed(&mut self, message: Option<String>) {
        self.error = message;
    }

    /// The effect for `input`, or the reason it is refused (shown as the block's error).
    pub(crate) fn input(&mut self, input: SkillsInput) -> Vec<Effect> {
        self.error = None;
        let (name, scope, hidden) = match input {
            SkillsInput::Hide { name } => (name, Ok(SkillScope::Global), Some(true)),
            SkillsInput::Show { name } => (name, Ok(SkillScope::Global), None),
            SkillsInput::SetRepository {
                name,
                repository_id,
                hidden,
            } => (
                name,
                repository_id
                    .parse::<RepositoryId>()
                    .map(SkillScope::Repository)
                    .map_err(|_| "That repository is not known.".to_owned()),
                hidden,
            ),
        };
        if let Some(problem) = skill_name_problem(&name) {
            self.error = Some(problem);
            return Vec::new();
        }
        let scope = match scope {
            Ok(scope) => scope,
            Err(why) => {
                self.error = Some(why);
                return Vec::new();
            }
        };
        match SkillName::from_str(name.trim()) {
            Ok(name) => vec![Effect::SetSkillHidden {
                name,
                scope,
                hidden,
            }],
            Err(err) => {
                self.error = Some(err.to_string());
                Vec::new()
            }
        }
    }

    pub(crate) fn view(&self, repositories: &Catalog, block: Option<String>) -> SkillsView {
        let hidden: Vec<&SkillVisibility> = self
            .skills
            .iter()
            .flatten()
            .filter(|skill| skill.hidden_globally)
            .collect();
        SkillsView {
            heading: "Hidden skills".to_owned(),
            intro: "Agents never load a hidden skill, from a repository or from your own skills \
                    folder. Claude Code blocks it by name; an agent that cannot is warned in the \
                    run instead. A repository can show a skill hidden here, or hide one more."
                .to_owned(),
            rows: hidden
                .iter()
                .map(|skill| HiddenSkillRowView {
                    name: skill.name.to_string(),
                    detail: detail(skill, repositories),
                    show_label: "Show".to_owned(),
                    can_show: block.is_none(),
                })
                .collect(),
            empty_message: (self.skills.is_some() && hidden.is_empty())
                .then(|| "No skill is hidden.".to_owned()),
            add_placeholder: "skill-name".to_owned(),
            add_label: "Hide".to_owned(),
            can_change: block.is_none(),
            disabled_reason: block,
            error: self.error.clone(),
        }
    }

    pub(crate) fn repository_view(
        &self,
        repository: RepositoryId,
        block: Option<String>,
    ) -> SkillsRepositoryView {
        let rows = self
            .skills
            .iter()
            .flatten()
            .filter_map(|skill| {
                let current = skill
                    .repository_overrides
                    .iter()
                    .find(|o| o.repository_id == repository)
                    .map(|o| o.hidden);
                if current.is_none() && !skill.hidden_globally {
                    return None;
                }
                let hidden = current.unwrap_or(skill.hidden_globally);
                let follow = if skill.hidden_globally {
                    "Follow Settings (hidden)"
                } else {
                    "Follow Settings (shown)"
                };
                Some(SkillOverrideRowView {
                    name: skill.name.to_string(),
                    repository_id: repository.to_string(),
                    hidden,
                    status_label: if hidden { "Hidden" } else { "Shown" }.to_owned(),
                    source_label: if current.is_some() {
                        "Set for this repository".to_owned()
                    } else {
                        "Follows Settings".to_owned()
                    },
                    options: [
                        (None, follow),
                        (Some(true), "Hidden"),
                        (Some(false), "Shown"),
                    ]
                    .into_iter()
                    .map(|(value, label)| SkillChoiceView {
                        hidden: value,
                        label: label.to_owned(),
                        selected: value == current,
                    })
                    .collect(),
                    can_change: block.is_none(),
                })
            })
            .collect::<Vec<_>>();
        SkillsRepositoryView {
            heading: "Skills".to_owned(),
            note: "Skills hidden in Settings, and what this repository changes. A hidden skill is \
                   never loaded by a run in any checkout of this repository."
                .to_owned(),
            empty_message: (self.skills.is_some() && rows.is_empty())
                .then(|| "No skill is hidden here.".to_owned()),
            rows,
            loaded: self.skills.is_some(),
            add_placeholder: "skill-name".to_owned(),
            add_label: "Hide here".to_owned(),
            can_change: block.is_none(),
            disabled_reason: block,
            error: self.error.clone(),
        }
    }
}
