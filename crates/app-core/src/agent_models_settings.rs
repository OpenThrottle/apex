//! Settings › Models › Agent models (plan 01a29437): per agent, add a model its list lacks (with
//! an optional name and context window), rename a listed one, and reset or remove either. A
//! sub-model of the settings screen, built like [`crate::local_models_settings`].

use ot_client::domain::{AgentModel, AgentModels, check_model_id};

use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// The section's id.
pub const ANCHOR: &str = "settings-agent-models";

const EXPLANATION: &str = "Add a model an agent's list lacks, or give a listed one your own name. The id goes to the agent's CLI exactly as you type it.";

/// What the user did in the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentModelsInput {
    /// Show this agent's models.
    PickAgent {
        driver: String,
    },
    /// The add form's fields.
    SetId {
        text: String,
    },
    SetName {
        text: String,
    },
    SetContextWindow {
        text: String,
    },
    Add,
    /// Open a model's name field.
    Rename {
        id: String,
    },
    SetRename {
        text: String,
    },
    SaveRename,
    CancelRename,
    /// Reset a renamed model, or remove an added one.
    Remove {
        id: String,
    },
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Opened,
    Input(AgentModelsInput),
    Loaded(Vec<AgentModels>),
    LoadFailed(ClientFailure),
    Saved(Vec<AgentModels>),
    SaveFailed(ClientFailure),
}

/// One agent in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModelsChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One model of the picked agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModelRowView {
    pub id: String,
    pub name: String,
    /// "Added · 200000 tokens", "Renamed from Opus"; empty for a model left as it is.
    pub detail: String,
    /// "Remove" or "Reset"; `None` for a model left as it is.
    pub remove_label: Option<String>,
    /// The name field's text while this model is being renamed.
    pub renaming: Option<String>,
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModelsSettingsView {
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub agents: Vec<AgentModelsChoiceView>,
    pub models: Vec<AgentModelRowView>,
    pub new_id: String,
    pub new_name: String,
    pub new_context_window: String,
    /// Why the add form cannot be saved; `None` with an untouched form.
    pub add_error: Option<String>,
    pub can_add: bool,
    /// Online and nothing in flight.
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct AgentModelsSettings {
    online: bool,
    agents: Option<Vec<AgentModels>>,
    driver: Option<String>,
    id: String,
    name: String,
    context_window: String,
    /// The model being renamed and its field's text.
    renaming: Option<(String, String)>,
    busy: bool,
    /// The add form is saving, so a success empties it.
    adding: bool,
    error: Option<String>,
}

/// The window the field names: `Ok(None)` when empty.
fn window(text: &str) -> Result<Option<u64>, String> {
    let digits: String = text
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '_'))
        .collect();
    if digits.is_empty() {
        return Ok(None);
    }
    digits
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .map(Some)
        .ok_or_else(|| "The context window is a number of tokens".to_owned())
}

fn detail(model: &AgentModel) -> String {
    let mut parts = Vec::new();
    if model.added {
        parts.push("Added".to_owned());
        if let Some(window) = model.context_window {
            parts.push(format!("{window} tokens"));
        }
    } else if let Some(name) = &model.built_in_name {
        parts.push(format!("Renamed from {name}"));
    }
    parts.join(" · ")
}

impl AgentModelsSettings {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.busy = false;
            self.adding = false;
        }
    }

    /// The picked agent, else the first.
    fn picked(&self) -> Option<&AgentModels> {
        let agents = self.agents.as_ref()?;
        agents
            .iter()
            .find(|a| Some(&a.driver) == self.driver.as_ref())
            .or_else(|| agents.first())
    }

    fn can_edit(&self) -> bool {
        self.online && self.agents.is_some() && !self.busy
    }

    /// Why the add form cannot be saved.
    fn add_error(&self) -> Option<String> {
        if let Err(why) = check_model_id(&self.id) {
            return Some(why);
        }
        if self
            .picked()
            .is_some_and(|a| a.models.iter().any(|m| m.id == self.id))
        {
            return Some("That model is already listed".to_owned());
        }
        window(&self.context_window).err()
    }

    fn save(&mut self, id: String, name: String, context_window: Option<u64>) -> Vec<Effect> {
        let Some(driver) = self.picked().map(|a| a.driver.clone()) else {
            return Vec::new();
        };
        self.busy = true;
        self.error = None;
        let name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        vec![Effect::SaveAgentModel {
            driver,
            id,
            name,
            context_window,
        }]
    }

    fn input(&mut self, input: AgentModelsInput) -> Vec<Effect> {
        match input {
            AgentModelsInput::PickAgent { driver } => {
                self.driver = Some(driver);
                self.renaming = None;
                self.error = None;
            }
            AgentModelsInput::SetId { text } => self.id = text,
            AgentModelsInput::SetName { text } => self.name = text,
            AgentModelsInput::SetContextWindow { text } => self.context_window = text,
            AgentModelsInput::Add => {
                if self.can_edit() && self.add_error().is_none() {
                    let window = window(&self.context_window).unwrap_or_default();
                    self.adding = true;
                    return self.save(self.id.clone(), self.name.clone(), window);
                }
            }
            AgentModelsInput::Rename { id } => {
                let name = self
                    .picked()
                    .and_then(|a| a.models.iter().find(|m| m.id == id))
                    .map(|m| m.name.clone());
                self.renaming = name.map(|name| (id, name));
            }
            AgentModelsInput::SetRename { text } => {
                if let Some((_, name)) = &mut self.renaming {
                    *name = text;
                }
            }
            AgentModelsInput::SaveRename => {
                if self.can_edit()
                    && let Some((id, name)) = self.renaming.clone()
                    && let Some(model) = self
                        .picked()
                        .and_then(|a| a.models.iter().find(|m| m.id == id))
                {
                    // The built-in name typed back is a reset, not an override.
                    let name = if model.built_in_name.as_deref() == Some(name.trim()) {
                        String::new()
                    } else {
                        name
                    };
                    let window = model.context_window.filter(|_| model.added);
                    return self.save(id, name, window);
                }
            }
            AgentModelsInput::CancelRename => self.renaming = None,
            AgentModelsInput::Remove { id } => {
                if self.can_edit()
                    && let Some(driver) = self.picked().map(|a| a.driver.clone())
                {
                    self.busy = true;
                    self.error = None;
                    return vec![Effect::RemoveAgentModel { driver, id }];
                }
            }
        }
        Vec::new()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => return vec![Effect::LoadAgentModels],
            Event::Input(input) => return self.input(input),
            Event::Loaded(agents) => self.agents = Some(agents),
            Event::LoadFailed(failure) => {
                if !failure.is_unreachable() {
                    self.error = Some(failure.message);
                }
            }
            Event::Saved(agents) => {
                self.agents = Some(agents);
                self.busy = false;
                self.renaming = None;
                if std::mem::take(&mut self.adding) {
                    self.id.clear();
                    self.name.clear();
                    self.context_window.clear();
                }
            }
            Event::SaveFailed(failure) => {
                self.busy = false;
                self.adding = false;
                self.error = Some(failure.message);
            }
        }
        Vec::new()
    }

    #[must_use]
    pub fn view(&self) -> AgentModelsSettingsView {
        let picked = self.picked();
        let add_error = (!self.id.is_empty()).then(|| self.add_error()).flatten();
        AgentModelsSettingsView {
            anchor: ANCHOR.to_owned(),
            title: "Agent models".to_owned(),
            explanation: EXPLANATION.to_owned(),
            loaded: self.agents.is_some(),
            agents: self
                .agents
                .iter()
                .flatten()
                .map(|a| AgentModelsChoiceView {
                    id: a.driver.clone(),
                    label: a.driver_name.clone(),
                    selected: picked.is_some_and(|p| p.driver == a.driver),
                })
                .collect(),
            models: picked
                .iter()
                .flat_map(|a| &a.models)
                .map(|m| AgentModelRowView {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    detail: detail(m),
                    remove_label: if m.added {
                        Some("Remove".to_owned())
                    } else {
                        m.built_in_name.as_ref().map(|_| "Reset".to_owned())
                    },
                    renaming: self
                        .renaming
                        .as_ref()
                        .filter(|(id, _)| *id == m.id)
                        .map(|(_, name)| name.clone()),
                })
                .collect(),
            new_id: self.id.clone(),
            new_name: self.name.clone(),
            new_context_window: self.context_window.clone(),
            can_add: self.can_edit() && !self.id.is_empty() && add_error.is_none(),
            add_error,
            can_edit: self.can_edit(),
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents() -> Vec<AgentModels> {
        vec![AgentModels {
            driver: "claude".to_owned(),
            driver_name: "Claude Code".to_owned(),
            models: vec![AgentModel {
                id: "opus".to_owned(),
                name: "Big".to_owned(),
                built_in_name: Some("Opus".to_owned()),
                added: false,
                context_window: Some(200_000),
            }],
        }]
    }

    fn screen() -> AgentModelsSettings {
        let mut screen = AgentModelsSettings::default();
        screen.set_online(true);
        screen.update(Event::Loaded(agents()));
        screen
    }

    fn input(screen: &mut AgentModelsSettings, input: AgentModelsInput) -> Vec<Effect> {
        screen.update(Event::Input(input))
    }

    #[test]
    fn a_bad_id_cannot_be_added() {
        let mut screen = screen();
        for bad in ["-x", "a b", "opus"] {
            input(&mut screen, AgentModelsInput::SetId { text: bad.into() });
            assert!(!screen.view().can_add, "{bad}");
            assert!(screen.view().add_error.is_some());
            assert!(input(&mut screen, AgentModelsInput::Add).is_empty());
        }
        input(&mut screen, AgentModelsInput::SetId { text: "new".into() });
        input(
            &mut screen,
            AgentModelsInput::SetContextWindow {
                text: "1,000,000".into(),
            },
        );
        assert_eq!(
            input(&mut screen, AgentModelsInput::Add),
            [Effect::SaveAgentModel {
                driver: "claude".into(),
                id: "new".into(),
                name: None,
                context_window: Some(1_000_000),
            }]
        );
        screen.update(Event::Saved(agents()));
        assert_eq!(screen.view().new_id, "");
    }

    #[test]
    fn typing_the_built_in_name_back_resets() {
        let mut screen = screen();
        assert_eq!(screen.view().models[0].detail, "Renamed from Opus");
        input(&mut screen, AgentModelsInput::Rename { id: "opus".into() });
        input(
            &mut screen,
            AgentModelsInput::SetRename {
                text: "Opus".into(),
            },
        );
        assert_eq!(
            input(&mut screen, AgentModelsInput::SaveRename),
            [Effect::SaveAgentModel {
                driver: "claude".into(),
                id: "opus".into(),
                name: None,
                context_window: None,
            }]
        );
    }
}
