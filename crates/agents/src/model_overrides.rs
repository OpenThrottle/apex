//! The user's added and renamed models, merged into what each driver declares. The registry
//! ([`crate::Drivers`]) applies them where capabilities are served, so every caller sees one list.

use ot_api::domain::{AgentModel, ModelOption, ModelOverride, ModelOverrides};

fn of<'a>(overrides: &'a ModelOverrides, driver: &str, id: &str) -> Option<&'a ModelOverride> {
    overrides
        .models
        .iter()
        .find(|model| model.driver == driver && model.id == id)
}

/// `built_in` renamed, then the added models, then the removed ones (marked, under their ids).
#[must_use]
pub(crate) fn merged(
    driver: &str,
    mut models: Vec<ModelOption>,
    overrides: &ModelOverrides,
) -> Vec<ModelOption> {
    for model in &mut models {
        if let Some(own) = of(overrides, driver, &model.id) {
            if let Some(name) = &own.name {
                model.name.clone_from(name);
            }
            model.context_window = own.context_window.or(model.context_window);
        }
    }
    let listed = |models: &[ModelOption], id: &str| models.iter().any(|model| model.id == id);
    for own in overrides.models.iter().filter(|own| own.driver == driver) {
        if !listed(&models, &own.id) {
            models.push(ModelOption {
                id: own.id.clone(),
                name: own.name.clone().unwrap_or_else(|| own.id.clone()),
                is_default: false,
                context_window: own.context_window,
                removed: false,
            });
        }
    }
    for gone in overrides
        .removed
        .iter()
        .filter(|gone| gone.driver == driver)
    {
        if !listed(&models, &gone.id) {
            models.push(ModelOption {
                id: gone.id.clone(),
                name: gone.id.clone(),
                is_default: false,
                context_window: None,
                removed: true,
            });
        }
    }
    models
}

/// The same list as Settings › Models shows it: without the removed ones, saying which the user
/// added and what a renamed one was called.
#[must_use]
pub(crate) fn listed(
    driver: &str,
    built_in: &[ModelOption],
    overrides: &ModelOverrides,
) -> Vec<AgentModel> {
    merged(driver, built_in.to_vec(), overrides)
        .into_iter()
        .filter(|model| !model.removed)
        .map(|model| {
            let own = built_in.iter().find(|own| own.id == model.id);
            AgentModel {
                built_in_name: own
                    .filter(|own| own.name != model.name)
                    .map(|own| own.name.clone()),
                added: own.is_none(),
                context_window: model.context_window,
                id: model.id,
                name: model.name,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ot_api::domain::RemovedModel;

    use super::*;

    fn model(id: &str, name: &str) -> ModelOption {
        ModelOption {
            id: id.to_owned(),
            name: name.to_owned(),
            is_default: false,
            context_window: None,
            removed: false,
        }
    }

    fn own(id: &str, name: Option<&str>) -> ModelOverride {
        ModelOverride {
            driver: "claude".to_owned(),
            id: id.to_owned(),
            name: name.map(str::to_owned),
            context_window: None,
        }
    }

    #[test]
    fn renames_keep_the_id_and_removed_models_stay_known() {
        let built = vec![model("opus", "Opus")];
        let overrides = ModelOverrides {
            models: vec![own("opus", Some("Big")), own("claude-x", None)],
            removed: vec![RemovedModel {
                driver: "claude".to_owned(),
                id: "old".to_owned(),
            }],
        };
        let all = merged("claude", built.clone(), &overrides);
        let got: Vec<_> = all
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str(), m.removed))
            .collect();
        assert_eq!(
            got,
            [
                ("opus", "Big", false),
                ("claude-x", "claude-x", false),
                ("old", "old", true)
            ]
        );
        assert_eq!(merged("codex", built.clone(), &overrides), built);
        let rows = listed("claude", &built, &overrides);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].built_in_name.as_deref(), Some("Opus"));
        assert!(rows[1].added);
    }
}
