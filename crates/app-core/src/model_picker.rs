//! The composer's model picker (plan 01a26c40, board 4 A): one popover from the model chip with a
//! search across every agent's models, a rail of every agent (those not set up last), the browsed
//! agent's models with the recent ones first, an effort slider with a stop per effort the model
//! takes, and "Use this for new threads". The composer owns the choices; this builds the view.

use ot_client::domain::{AgentStatus, DriverCapabilities};

use crate::agents;
use crate::chat_prefs::{ModelChoice, RecentModel};
use crate::settings::SettingsPage;

/// What the picker remembers while it is open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelPickerState {
    pub open: bool,
    pub query: String,
    /// The agent the rail shows the models of; `None` is the composer's own.
    pub browsing: Option<String>,
}

/// One agent on the rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelPickerAgentView {
    pub id: String,
    pub name: String,
    /// The list shows its models.
    pub browsing: bool,
    /// The composer runs it.
    pub selected: bool,
    /// Its CLI is installed and not known to be logged out.
    pub set_up: bool,
    /// Why it cannot run, with the fix, for a tooltip.
    pub note: Option<String>,
}

/// One model in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRowView {
    /// The agent it belongs to.
    pub driver: String,
    pub id: String,
    pub label: String,
    /// "Default" for the agent's default model.
    pub detail: Option<String>,
    pub selected: bool,
    pub can_pick: bool,
    pub disabled_reason: Option<String>,
}

/// A run of the list under a small heading: "Recent", "All models", or an agent's name while
/// searching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelGroupView {
    pub label: String,
    pub models: Vec<ModelRowView>,
}

/// One stop of the effort slider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortStopView {
    /// What the CLI takes (`xhigh`).
    pub id: String,
    /// What the stop says (`Extra high`).
    pub label: String,
    pub selected: bool,
}

/// The effort slider: a stop per effort the model takes, lowest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortSliderView {
    pub stops: Vec<EffortStopView>,
    /// The chosen stop's place, from 0; none before one is chosen.
    pub selected: Option<u32>,
    /// The chosen stop's label, "Default" with none.
    pub label: String,
    pub can_change: bool,
}

/// The picker, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelPickerView {
    /// The popover is open.
    pub open: bool,
    pub query: String,
    /// Every agent: those set up first, in the daemon's order, then the others.
    pub agents: Vec<ModelPickerAgentView>,
    /// The heading over the agents not set up ("Not set up"); none when all are.
    pub not_set_up_label: Option<String>,
    pub groups: Vec<ModelGroupView>,
    /// Under the list: "9 models", "3 matches".
    pub count_label: String,
    /// What the empty list says: "No models match “gpx”".
    pub empty_label: Option<String>,
    /// `None` when the model takes no effort: it is fixed.
    pub effort: Option<EffortSliderView>,
    /// The choice on screen is what new threads start on.
    pub use_for_new_threads: bool,
    pub can_use_for_new_threads: bool,
}

impl ModelPickerAgentView {
    /// The page of Settings that sets it up: the local endpoint is with the models, a CLI with the
    /// agents.
    #[must_use]
    pub fn setup_page(&self) -> SettingsPage {
        if self.id == "local" {
            SettingsPage::Models
        } else {
            SettingsPage::AgentClis
        }
    }
}

impl ModelPickerView {
    /// The agent being looked at, when it is not set up: why not is shown in place of its models. Not
    /// while searching, whose matches are every agent's.
    #[must_use]
    pub fn needs_setup(&self) -> Option<&ModelPickerAgentView> {
        if !self.query.trim().is_empty() {
            return None;
        }
        self.agents.iter().find(|a| a.browsing && !a.set_up)
    }
}

/// What the picker is built from.
pub(crate) struct Inputs<'a> {
    pub state: &'a ModelPickerState,
    /// The agents that can be picked here: one that is switched off is left out.
    pub capabilities: &'a [&'a DriverCapabilities],
    pub agents: &'a [AgentStatus],
    /// The composer's agent, as registered; none before the setup loads.
    pub caps: Option<&'a DriverCapabilities>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub recent: &'a [RecentModel],
    pub new_thread_default: Option<&'a ModelChoice>,
    /// The composer's choices can change (online, the setup loaded, the chat not read-only).
    pub can_edit: bool,
    /// Why another agent's model cannot be picked: the thread has started, or offline.
    pub switch_reason: Option<String>,
}

/// What an effort is called: `xhigh` is "Extra high", the others capitalised.
#[must_use]
pub fn effort_label(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_owned(),
        other => agents::capitalized(other),
    }
}

/// The stop `by` steps from `from` (none: before the first), kept on the track.
#[must_use]
pub(crate) fn stepped(from: Option<usize>, by: i32, stops: usize) -> Option<usize> {
    let last = stops.checked_sub(1)?;
    let at = match from {
        Some(at) => i64::try_from(at).unwrap_or(i64::MAX) + i64::from(by),
        None if by < 0 => 0,
        None => i64::from(by) - 1,
    };
    Some(usize::try_from(at.max(0)).unwrap_or(0).min(last))
}

pub(crate) fn view(inputs: &Inputs<'_>) -> ModelPickerView {
    let current = inputs.caps.map(|c| c.id.as_str());
    let set_up = |id: &str| agents::unusable_reason(inputs.agents, id).is_none();
    let mut ordered: Vec<&DriverCapabilities> = inputs.capabilities.to_vec();
    ordered.sort_by_key(|c| !set_up(&c.id));
    let browsing = inputs
        .state
        .browsing
        .as_deref()
        .or(current)
        .filter(|id| inputs.capabilities.iter().any(|c| c.id == *id))
        // The thread's own agent may be switched off: start on one that can run.
        .or_else(|| ordered.first().map(|c| c.id.as_str()));
    let agents: Vec<ModelPickerAgentView> = ordered
        .iter()
        .map(|c| {
            let note = agents::unusable_reason(inputs.agents, &c.id);
            ModelPickerAgentView {
                id: c.id.clone(),
                name: c.name.clone(),
                browsing: browsing == Some(c.id.as_str()),
                selected: current == Some(c.id.as_str()),
                set_up: note.is_none(),
                note,
            }
        })
        .collect();
    let not_set_up = agents.iter().any(|a| !a.set_up);
    let row = |caps: &DriverCapabilities, model: &ot_client::domain::ModelOption| {
        let own = current == Some(caps.id.as_str());
        let disabled_reason = if own {
            (!inputs.can_edit).then(|| "The model cannot change now".to_owned())
        } else {
            inputs
                .switch_reason
                .clone()
                .or_else(|| agents::unusable_reason(inputs.agents, &caps.id))
        };
        ModelRowView {
            driver: caps.id.clone(),
            id: model.id.clone(),
            label: model.name.clone(),
            detail: model.is_default.then(|| "Default".to_owned()),
            selected: own && inputs.model == Some(model.id.as_str()),
            can_pick: disabled_reason.is_none(),
            disabled_reason,
        }
    };
    let query = inputs.state.query.trim().to_lowercase();
    let mut groups = Vec::new();
    if query.is_empty() {
        if let Some(caps) = browsing.and_then(|id| inputs.capabilities.iter().find(|c| c.id == id))
        {
            let recent: Vec<&str> = inputs
                .recent
                .iter()
                .filter(|r| r.driver == caps.id)
                .map(|r| r.model.as_str())
                .filter(|id| {
                    caps.models
                        .iter()
                        .any(|m| m.id == *id && m.offered(inputs.model))
                })
                .collect();
            let recent_rows: Vec<ModelRowView> = recent
                .iter()
                .filter_map(|id| caps.models.iter().find(|m| m.id == *id))
                .map(|m| row(caps, m))
                .collect();
            let rest: Vec<ModelRowView> = caps
                .models
                .iter()
                .filter(|m| !recent.contains(&m.id.as_str()) && m.offered(inputs.model))
                .map(|m| row(caps, m))
                .collect();
            if !recent_rows.is_empty() {
                groups.push(ModelGroupView {
                    label: "Recent".to_owned(),
                    models: recent_rows,
                });
            }
            if !rest.is_empty() {
                groups.push(ModelGroupView {
                    label: "All models".to_owned(),
                    models: rest,
                });
            }
        }
    } else {
        let words: Vec<&str> = query.split_whitespace().collect();
        for caps in &ordered {
            let models: Vec<ModelRowView> = caps
                .models
                .iter()
                .filter(|m| m.offered(inputs.model))
                .filter(|m| {
                    let haystack = format!("{} {} {}", caps.name, m.name, m.id).to_lowercase();
                    words.iter().all(|w| haystack.contains(w))
                })
                .map(|m| row(caps, m))
                .collect();
            if !models.is_empty() {
                groups.push(ModelGroupView {
                    label: caps.name.clone(),
                    models,
                });
            }
        }
    }
    let count: usize = groups.iter().map(|g| g.models.len()).sum();
    let count_label = match (query.is_empty(), count) {
        (true, 1) => "1 model".to_owned(),
        (true, n) => format!("{n} models"),
        (false, 1) => "1 match".to_owned(),
        (false, n) => format!("{n} matches"),
    };
    let empty_label = (count == 0).then(|| {
        if query.is_empty() {
            "This agent lists no models".to_owned()
        } else {
            format!("No models match “{}”", inputs.state.query.trim())
        }
    });
    let effort = inputs.caps.filter(|c| !c.efforts.is_empty()).map(|caps| {
        let selected = inputs
            .effort
            .and_then(|e| caps.efforts.iter().position(|o| o == e));
        EffortSliderView {
            stops: caps
                .efforts
                .iter()
                .enumerate()
                .map(|(at, e)| EffortStopView {
                    id: e.clone(),
                    label: effort_label(e),
                    selected: selected == Some(at),
                })
                .collect(),
            selected: selected.and_then(|at| u32::try_from(at).ok()),
            label: inputs
                .effort
                .filter(|_| selected.is_some())
                .map_or_else(|| "Default".to_owned(), effort_label),
            can_change: inputs.can_edit,
        }
    });
    let choice = inputs.caps.map(|c| ModelChoice {
        driver: c.id.clone(),
        model: inputs.model.map(str::to_owned),
        effort: inputs.effort.map(str::to_owned),
    });
    ModelPickerView {
        open: inputs.state.open,
        query: inputs.state.query.clone(),
        agents,
        not_set_up_label: not_set_up.then(|| "Not set up".to_owned()),
        groups,
        count_label,
        empty_label,
        effort,
        use_for_new_threads: choice.is_some() && choice.as_ref() == inputs.new_thread_default,
        can_use_for_new_threads: inputs.can_edit && choice.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_stays_on_the_track() {
        assert_eq!(stepped(Some(1), 1, 3), Some(2));
        assert_eq!(stepped(Some(2), 1, 3), Some(2));
        assert_eq!(stepped(Some(0), -1, 3), Some(0));
        assert_eq!(stepped(None, 1, 3), Some(0));
        assert_eq!(stepped(None, -1, 3), Some(0));
        assert_eq!(stepped(Some(0), 1, 0), None);
    }

    #[test]
    fn efforts_read_as_words() {
        assert_eq!(effort_label("xhigh"), "Extra high");
        assert_eq!(effort_label("medium"), "Medium");
    }
}
