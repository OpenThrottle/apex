//! The models the user added to and renamed in each agent's list (plan 01a29437, Settings ›
//! Models), saved in the data folder (`agent-models.json`) and handed to the driver registry,
//! which merges them into every capability served.

use std::path::PathBuf;
use std::sync::Mutex;

use ot_api::ApiError;
use ot_api::domain::{
    AgentModels, MAX_MODEL_NAME, ModelOverride, ModelOverrides, RemovedModel, check_model_id,
};

use crate::Service;
use crate::settings_file::{load_json, save_json};

pub(crate) const FILE: &str = "agent-models.json";

/// The saved file, and the lock that keeps two changes from losing one another.
#[derive(Debug)]
pub(crate) struct AgentModelSettings {
    file: PathBuf,
    saving: Mutex<()>,
}

impl AgentModelSettings {
    pub(crate) fn new(file: PathBuf) -> Self {
        Self {
            file,
            saving: Mutex::new(()),
        }
    }

    pub(crate) fn load(&self) -> ModelOverrides {
        load_json(&self.file, "agent models file")
    }
}

impl Service {
    /// `agentModels.list`. A CLI that lists its own models is asked first, briefly.
    pub(crate) async fn agent_models_list(&self) -> Vec<AgentModels> {
        tokio::join!(
            self.refresh_local_models_briefly(),
            self.discover_models_briefly(ot_agents::pi::ID),
            self.discover_models_briefly(ot_agents::goose::ID)
        );
        self.drivers.agent_models()
    }

    /// `agentModels.save`: add `id` to the agent's list, or rename the listed model. With no name
    /// and no context window a built-in model is put back as the agent has it.
    pub(crate) fn agent_model_save(
        &self,
        driver: &str,
        id: &str,
        name: Option<String>,
        context_window: Option<u64>,
    ) -> Result<(), ApiError> {
        if self.drivers.get(driver).is_none() {
            return Err(ApiError::Invalid(format!("unknown driver {driver:?}")));
        }
        let built_in = self.drivers.lists_model(driver, id);
        if !built_in {
            check_model_id(id).map_err(ApiError::Invalid)?;
        }
        let name = name
            .map(|name| name.trim().to_owned())
            .filter(|n| !n.is_empty());
        if name.as_ref().is_some_and(|name| {
            name.chars().count() > MAX_MODEL_NAME || name.chars().any(char::is_control)
        }) {
            return Err(ApiError::Invalid(format!(
                "a model name is one line of at most {MAX_MODEL_NAME} characters"
            )));
        }
        let context_window = context_window.filter(|window| *window > 0);
        self.change_agent_models(|saved| {
            saved
                .removed
                .retain(|gone| gone.driver != driver || gone.id != id);
            let kept = !built_in || name.is_some() || context_window.is_some();
            let entry = ModelOverride {
                driver: driver.to_owned(),
                id: id.to_owned(),
                name,
                context_window,
            };
            let at = saved
                .models
                .iter()
                .position(|own| own.driver == driver && own.id == id);
            match at {
                Some(at) if kept => saved.models[at] = entry,
                Some(at) => {
                    saved.models.remove(at);
                }
                None if kept => saved.models.push(entry),
                None => {}
            }
        })
    }

    /// `agentModels.remove`: drop an added model, or a built-in one's rename. An added model stays
    /// known by its id, so what already names it keeps working.
    pub(crate) fn agent_model_remove(&self, driver: &str, id: &str) -> Result<(), ApiError> {
        let built_in = self.drivers.lists_model(driver, id);
        self.change_agent_models(|saved| {
            let before = saved.models.len();
            saved
                .models
                .retain(|own| own.driver != driver || own.id != id);
            if saved.models.len() < before && !built_in {
                saved.removed.push(RemovedModel {
                    driver: driver.to_owned(),
                    id: id.to_owned(),
                });
            }
        })
    }

    fn change_agent_models(
        &self,
        change: impl FnOnce(&mut ModelOverrides),
    ) -> Result<(), ApiError> {
        let _saving = self
            .agent_models
            .saving
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut saved = self.drivers.model_overrides();
        change(&mut saved);
        save_json(&self.agent_models.file, &saved)
            .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
        self.drivers.set_model_overrides(saved);
        Ok(())
    }
}
