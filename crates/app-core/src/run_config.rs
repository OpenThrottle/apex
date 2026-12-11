//! A plan's run configuration as the plan detail edits it: the driver, model, effort and review
//! gate in the `run` section of the plan's `run_config` JSON. Every other key of the JSON is left
//! as it is.
//!
//! ```json
//! { "run": { "driver": "codex", "model": "gpt-6-luna", "effort": "high", "remote": "origin" } }
//! ```
//!
//! An unset driver is the daemon's default (Claude); an unset model or effort is the driver's own
//! routing and default, which the pickers call "Automatic".

use ot_client::domain::DriverCapabilities;
use serde_json::{Map, Value, json};

use crate::composer::{ChoiceView, DEFAULT_DRIVER};

/// What the picker value for "no choice" is: an empty id.
pub const AUTOMATIC: &str = "";

/// The driver, model and effort of a plan's runs, `None` unset, and whether each task is reviewed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunSettings {
    pub driver: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Wait after each task until its work is approved (`reviewEachTask`).
    pub review_each_task: bool,
}

fn text(section: Option<&Value>, key: &str) -> Option<String> {
    section
        .and_then(|section| section.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// The checkout a plan's `run_config` names in `workspace.checkoutId`: the plan's own working
/// folder, which a new plan chat starts in. `None` when it names none or not a valid id.
#[must_use]
pub fn plan_checkout(config: Option<&Value>) -> Option<ot_client::domain::CheckoutId> {
    text(
        config.and_then(|config| config.get("workspace")),
        "checkoutId",
    )
    .and_then(|id| id.parse().ok())
}

impl RunSettings {
    /// Read the `run` section of a plan's `run_config`.
    #[must_use]
    pub fn from_config(config: Option<&Value>) -> Self {
        let run = config.and_then(|config| config.get("run"));
        Self {
            driver: text(run, "driver"),
            model: text(run, "model"),
            effort: text(run, "effort"),
            review_each_task: run
                .and_then(|run| run.get("reviewEachTask"))
                .and_then(Value::as_bool)
                .unwrap_or_default(),
        }
    }

    /// The driver runs use: the configured one, else the default.
    #[must_use]
    pub fn driver_id(&self) -> &str {
        self.driver.as_deref().unwrap_or(DEFAULT_DRIVER)
    }

    /// `config` with these settings in its `run` section; a `None` removes its key. Anything else
    /// in `config` (other keys, other `run` keys) stays.
    #[must_use]
    pub fn merged_into(&self, config: Option<&Value>) -> Value {
        let mut root = match config {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        let mut run = match root.remove("run") {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        for (key, value) in [
            ("driver", &self.driver),
            ("model", &self.model),
            ("effort", &self.effort),
        ] {
            match value {
                Some(value) => {
                    run.insert(key.to_owned(), json!(value));
                }
                None => {
                    run.remove(key);
                }
            }
        }
        if self.review_each_task {
            run.insert("reviewEachTask".to_owned(), json!(true));
        } else {
            run.remove("reviewEachTask");
        }
        root.insert("run".to_owned(), Value::Object(run));
        Value::Object(root)
    }

    /// Keep the model and effort only when `caps` offers them: they follow the driver.
    pub fn fit_to(&mut self, caps: Option<&DriverCapabilities>) {
        let Some(caps) = caps else {
            return;
        };
        if self
            .model
            .as_ref()
            .is_some_and(|m| !caps.models.iter().any(|o| &o.id == m))
        {
            self.model = None;
        }
        if self
            .effort
            .as_ref()
            .is_some_and(|e| !caps.efforts.contains(e))
        {
            self.effort = None;
        }
    }
}

/// The model and driver `run.start` is given for a plan with this configuration.
#[must_use]
pub fn start_options(config: Option<&Value>) -> (Option<String>, Option<String>) {
    let settings = RunSettings::from_config(config);
    (settings.model, settings.driver)
}

/// A picker's choices: "Automatic" first (selected while unset), then each option.
#[must_use]
pub fn choices(
    options: impl IntoIterator<Item = (String, String)>,
    selected: Option<&str>,
    automatic: &str,
) -> Vec<ChoiceView> {
    std::iter::once((AUTOMATIC.to_owned(), automatic.to_owned()))
        .chain(options)
        .map(|(id, label)| ChoiceView {
            selected: match selected {
                Some(selected) => selected == id,
                None => id == AUTOMATIC,
            },
            id,
            label,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_are_read_and_merged_without_touching_other_keys() {
        let config =
            json!({"version": 2, "run": {"remote": "origin", "model": "opus", "effort": " "}});
        let settings = RunSettings::from_config(Some(&config));
        assert_eq!(
            settings,
            RunSettings {
                driver: None,
                model: Some("opus".to_owned()),
                effort: None,
                review_each_task: false,
            }
        );
        assert_eq!(settings.driver_id(), "claude");
        let next = RunSettings {
            driver: Some("codex".to_owned()),
            model: None,
            effort: Some("high".to_owned()),
            review_each_task: false,
        };
        assert_eq!(
            next.merged_into(Some(&config)),
            json!({"version": 2, "run": {"remote": "origin", "driver": "codex", "effort": "high"}})
        );
        let reviewed = RunSettings {
            review_each_task: true,
            ..RunSettings::default()
        };
        let saved = reviewed.merged_into(None);
        assert_eq!(saved, json!({"run": {"reviewEachTask": true}}));
        assert_eq!(RunSettings::from_config(Some(&saved)), reviewed);
        assert_eq!(
            RunSettings::default().merged_into(Some(&saved)),
            json!({"run": {}}),
            "off leaves no key"
        );
        assert_eq!(RunSettings::default().merged_into(None), json!({"run": {}}));
        assert_eq!(
            start_options(Some(&json!({"run": {"driver": "codex", "model": "m"}}))),
            (Some("m".to_owned()), Some("codex".to_owned()))
        );
    }
}
