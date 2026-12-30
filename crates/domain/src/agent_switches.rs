//! Which agents may run where (`agents.enabled`, OT plan 01a2bf4f, decisions 2 and 9): each scope
//! switches single agents on or off, and an agent follows the narrowest scope that says something
//! about it: repository, project, global, and on when none does. `otd` starts no new turn of an
//! agent that is off; one already running finishes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{RepositoryId, SettingSource};

/// An `agents.enabled` value: driver id to whether it is on. A driver it does not list follows the
/// wider scope.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentSwitches(pub BTreeMap<String, bool>);

impl AgentSwitches {
    /// Read a stored value; anything malformed switches nothing.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        Self::deserialize(value).unwrap_or_default()
    }

    /// The value with its driver ids trimmed, or why it is refused.
    pub(crate) fn normalized(value: &Value) -> Result<Self, &'static str> {
        let Self(given) = Self::deserialize(value)
            .map_err(|_| "must be an object of agent id to true or false")?;
        let mut switches = BTreeMap::new();
        for (driver, on) in given {
            let driver = driver.trim();
            if driver.is_empty() {
                return Err("must not name an empty agent");
            }
            switches.insert(driver.to_owned(), on);
        }
        Ok(Self(switches))
    }

    /// The value with `driver` switched, or following the wider scope again (`None`).
    #[must_use]
    pub fn with(mut self, driver: &str, on: Option<bool>) -> Self {
        match on {
            Some(on) => self.0.insert(driver.to_owned(), on),
            None => self.0.remove(driver),
        };
        self
    }

    /// What a scope stores for this value: nothing when it switches no agent.
    #[must_use]
    pub fn stored(&self) -> Option<Value> {
        if self.0.is_empty() {
            return None;
        }
        serde_json::to_value(self).ok()
    }

    /// What this scope itself says about `driver`.
    #[must_use]
    pub fn get(&self, driver: &str) -> Option<bool> {
        self.0.get(driver).copied()
    }
}

/// An agent that is switched off, and the scope that did it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOff {
    /// The driver's id, such as `codex`.
    pub driver: String,
    /// The layer that switches it off; never the default.
    pub source: SettingSource,
    /// The project's or the repository's name; `None` for the global value.
    #[serde(default)]
    pub scope_name: Option<String>,
}

impl AgentOff {
    /// Why the agent cannot run, for people; `agent` is its name.
    #[must_use]
    pub fn reason(&self, agent: &str) -> String {
        let name = self.scope_name.as_deref().unwrap_or_default();
        match self.source {
            SettingSource::Repository => {
                format!("{agent} is turned off for the repository {name}")
            }
            SettingSource::Project => format!("{agent} is turned off for the project {name}"),
            // The project file says nothing of agents.
            SettingSource::Global | SettingSource::ProjectFile | SettingSource::Default => {
                format!("{agent} is turned off for all repositories")
            }
        }
    }

    /// [`Self::reason`] with what to do about it: what a refused turn or run says.
    #[must_use]
    pub fn refusal(&self, agent: &str) -> String {
        format!(
            "{}. Turn it on in Settings › Agent CLIs, or pick another agent.",
            self.reason(agent)
        )
    }
}

/// The agents that are off (`chat.agentsOff`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsOff {
    /// Off for all repositories, and for work in none.
    pub global: Vec<AgentOff>,
    /// The repositories with switches of their own or their project's, each with everything that
    /// is off there. Any other repository is as `global`.
    pub repositories: Vec<RepositoryAgentsOff>,
}

/// What is off in one repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryAgentsOff {
    pub repository_id: RepositoryId,
    pub off: Vec<AgentOff>,
}

impl AgentsOff {
    /// Why `driver` may not run in `repositories` (none: work outside any repository). Work that
    /// spans several repositories needs the agent on in each of them.
    #[must_use]
    pub fn of(&self, repositories: &[RepositoryId], driver: &str) -> Option<&AgentOff> {
        let find = |off: &'_ [AgentOff]| off.iter().position(|agent| agent.driver == driver);
        if repositories.is_empty() {
            return find(&self.global).map(|at| &self.global[at]);
        }
        repositories.iter().find_map(|id| {
            let own = self.repositories.iter().find(|r| r.repository_id == *id);
            let off = own.map_or(&self.global, |r| &r.off);
            find(off).map(|at| &off[at])
        })
    }
}

/// Every agent that is off through `layers`, the narrowest scope first, each with the name its
/// reason gives.
#[must_use]
pub fn agents_off_in(layers: &[(SettingSource, Option<&str>, &AgentSwitches)]) -> Vec<AgentOff> {
    let mut decided: BTreeMap<&str, Option<AgentOff>> = BTreeMap::new();
    for (source, name, switches) in layers {
        for (driver, on) in &switches.0 {
            decided.entry(driver).or_insert_with(|| {
                (!on).then(|| AgentOff {
                    driver: driver.clone(),
                    source: *source,
                    scope_name: name.map(str::to_owned),
                })
            });
        }
    }
    decided.into_values().flatten().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn switches(value: Value) -> AgentSwitches {
        AgentSwitches::from_value(&value)
    }

    #[test]
    fn each_agent_follows_the_narrowest_scope_that_names_it() {
        let repository = switches(json!({"grok": false}));
        let project = switches(json!({"codex": true, "claude": false}));
        let global = switches(json!({"codex": false, "grok": true, "cursor": false}));
        let off = agents_off_in(&[
            (SettingSource::Repository, Some("api"), &repository),
            (SettingSource::Project, Some("Apex"), &project),
            (SettingSource::Global, None, &global),
        ]);
        let reasons: Vec<_> = off.iter().map(|o| o.reason(&o.driver)).collect();
        assert_eq!(
            reasons,
            [
                "claude is turned off for the project Apex",
                "cursor is turned off for all repositories",
                "grok is turned off for the repository api",
            ]
        );
    }

    #[test]
    fn work_in_several_repositories_needs_the_agent_on_in_each() {
        let (own, plain) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        let off = |driver: &str, source| AgentOff {
            driver: driver.to_owned(),
            source,
            scope_name: None,
        };
        let state = AgentsOff {
            global: vec![off("codex", SettingSource::Global)],
            repositories: vec![RepositoryAgentsOff {
                repository_id: own,
                off: vec![off("claude", SettingSource::Project)],
            }],
        };
        assert!(
            state.of(&[own], "codex").is_none(),
            "its project turns it on"
        );
        assert!(state.of(&[own], "claude").is_some());
        assert!(state.of(&[plain], "claude").is_none());
        assert!(state.of(&[plain], "codex").is_some());
        assert!(state.of(&[], "codex").is_some());
        assert!(state.of(&[plain, own], "claude").is_some());
        assert!(state.of(&[plain, own], "codex").is_some());
    }
}
