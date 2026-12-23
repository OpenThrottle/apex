//! Load-balanced new threads (plan 01a2a1cb, R12): where a new thread of a repository runs when
//! the repository is on several environments.
//!
//! A repository on more than one environment (matched by remote URL, as `delegate_chat` does) gets
//! a host picker on the new thread page: each such environment, favorites first, and Auto. Auto
//! picks, among the environments that answer and have a weight above 0, the one with the highest
//! `weight x 1 / (1 + running turns)`; a tie goes to this app's own daemon. The weights (0 to 100,
//! 0 meaning never, 50 by default) are per repository per environment, kept in the primary daemon's
//! settings (`project.hostWeights`) and edited on the repository. The thread starts on the chosen
//! environment's primary checkout of the repository.

use std::collections::BTreeMap;

use ot_client::domain::{
    CheckoutId, DEFAULT_HOST_WEIGHT, HOST_WEIGHT_SELF, MAX_HOST_WEIGHT, RepositoryId,
};

use crate::effect::Effect;
use crate::environment_prefs::EnvironmentPrefs;

/// What the choice of an environment weighs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The environment's id (`AppConfig::daemon_key` for this app's own daemon).
    pub id: String,
    /// 0 to 100; 0 is never.
    pub weight: u8,
    pub online: bool,
    /// Turns running there now.
    pub running: u32,
    /// This app's own daemon: it wins a tie.
    pub primary: bool,
}

/// The index of the candidate Auto picks: among those that answer with a weight above 0, the
/// highest `weight x 1 / (1 + running)`, compared exactly (cross-multiplied, no rounding); a tie
/// goes to the primary, then to the earlier one. `None` when none qualifies.
#[must_use]
pub fn auto_pick(candidates: &[Candidate]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (at, candidate) in candidates.iter().enumerate() {
        if !candidate.online || candidate.weight == 0 {
            continue;
        }
        let Some(held) = best.map(|b| &candidates[b]) else {
            best = Some(at);
            continue;
        };
        // candidate.weight / (1 + candidate.running) against held.weight / (1 + held.running).
        let ours = u64::from(candidate.weight) * (1 + u64::from(held.running));
        let theirs = u64::from(held.weight) * (1 + u64::from(candidate.running));
        if ours > theirs || (ours == theirs && candidate.primary && !held.primary) {
            best = Some(at);
        }
    }
    best
}

/// An environment that holds the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOption {
    /// The environment's id.
    pub id: String,
    pub name: String,
    /// Its own id of the repository.
    pub repository_id: RepositoryId,
    /// Its primary checkout of it: where the thread works.
    pub checkout_id: CheckoutId,
}

/// The key of a linked environment in the weights: its certificate's fingerprint (its id is
/// `remote:<fingerprint>`).
#[must_use]
pub fn weight_key(environment_id: &str) -> String {
    environment_id
        .strip_prefix("remote:")
        .unwrap_or(environment_id)
        .to_owned()
}

/// The weight `weights` gives `key`.
#[must_use]
pub fn weight_of(weights: &BTreeMap<String, u8>, key: &str) -> u8 {
    weights
        .get(key)
        .copied()
        .map_or(DEFAULT_HOST_WEIGHT, |w| w.min(MAX_HOST_WEIGHT))
}

/// Read a `project.hostWeights` value; anything that is not a weight is dropped.
#[must_use]
pub fn parse_weights(value: &serde_json::Value) -> BTreeMap<String, u8> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(key, weight)| {
                    let weight = u8::try_from(weight.as_u64()?).ok()?;
                    (weight <= MAX_HOST_WEIGHT).then(|| (key.clone(), weight))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `project.hostWeights` value for `weights`.
#[must_use]
pub fn weights_value(weights: &BTreeMap<String, u8>) -> serde_json::Value {
    serde_json::Value::Object(
        weights
            .iter()
            .map(|(key, weight)| (key.clone(), serde_json::Value::from(*weight)))
            .collect(),
    )
}

/// What the picker is set to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    /// Let the weights and the running turns decide at send.
    #[default]
    Auto,
    /// This environment (its id; the app's own daemon's included).
    Environment(String),
}

/// Where a send goes, when not to the app's own daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub environment_id: String,
    pub repository_id: RepositoryId,
    pub checkout_id: CheckoutId,
}

/// What the new thread page knows of the hosts of the repository it starts in.
#[derive(Debug, Default)]
pub(crate) struct HostPicker {
    repository: Option<RepositoryId>,
    token: u64,
    options: Vec<HostOption>,
    weights: BTreeMap<String, u8>,
    choice: Choice,
}

/// One entry of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChoiceView {
    /// `None` is Auto.
    pub id: Option<String>,
    pub name: String,
    /// "Weight 50 · 2 running", or why it cannot be picked.
    pub detail: String,
    pub favorite: bool,
    pub selected: bool,
    /// It does not answer: picking it would fail.
    pub disabled: bool,
}

/// The host picker, ready to draw: absent when the repository is on one environment only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPickerView {
    pub label: String,
    /// The current choice, as a send will use it ("Auto · Studio").
    pub value: String,
    pub choices: Vec<HostChoiceView>,
}

/// One environment's row of a repository's Hosts card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostWeightRowView {
    /// What `Intent::SetHostWeight` names: `self`, or the linked machine's key.
    pub environment: String,
    pub name: String,
    /// "This computer", "Connected" or why it does not answer.
    pub status: String,
    /// 0 to 100.
    pub weight: u8,
    /// "Never" at 0, else "Weight 50".
    pub label: String,
}

/// A repository's Hosts card: how much of its new threads each environment gets under Auto. Drawn
/// only while this window holds more than one environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryHostsView {
    pub repository_id: String,
    pub title: String,
    pub note: String,
    pub max: u8,
    pub rows: Vec<HostWeightRowView>,
}

/// The card for `repository_id`.
pub(crate) fn hosts_card(
    repository_id: RepositoryId,
    weights: &BTreeMap<String, u8>,
    primary_name: &str,
    linked: &[(&str, &str, Option<String>)],
) -> RepositoryHostsView {
    let row = |environment: String, name: &str, status: String| {
        let weight = weight_of(weights, &environment);
        HostWeightRowView {
            environment,
            name: name.to_owned(),
            status,
            weight,
            label: if weight == 0 {
                "Never".to_owned()
            } else {
                format!("Weight {weight}")
            },
        }
    };
    let mut rows = vec![row(
        HOST_WEIGHT_SELF.to_owned(),
        primary_name,
        "This computer".to_owned(),
    )];
    for (id, name, offline) in linked {
        rows.push(row(
            weight_key(id),
            name,
            offline.clone().unwrap_or_else(|| "Connected".to_owned()),
        ));
    }
    RepositoryHostsView {
        repository_id: repository_id.to_string(),
        title: "Hosts".to_owned(),
        note: "How new threads are shared out when the host picker is on Auto: the highest weight \
               per running turn wins. 0 means never."
            .to_owned(),
        max: MAX_HOST_WEIGHT,
        rows,
    }
}

/// What the picker reads of the environments.
pub(crate) struct Environments<'a> {
    pub primary_id: &'a str,
    pub primary_name: &'a str,
    pub primary_running: u32,
    /// `(online, running)` of a linked environment, by id.
    pub linked: &'a dyn Fn(&str) -> (bool, u32),
    pub favorites: &'a EnvironmentPrefs,
}

impl HostPicker {
    /// A new thread was asked for: forget the last one's hosts and choice.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            token: self.token,
            ..Self::default()
        };
    }

    /// Read the hosts again the next time they are wanted (an environment came up).
    pub(crate) fn invalidate(&mut self) {
        self.repository = None;
    }

    /// The page starts a thread in `wanted`: read which environments hold it, when that changed.
    pub(crate) fn sync(&mut self, wanted: Option<RepositoryId>, linked: bool) -> Vec<Effect> {
        let wanted = wanted.filter(|_| linked);
        if wanted == self.repository {
            return Vec::new();
        }
        self.repository = wanted;
        self.options.clear();
        self.weights.clear();
        match wanted {
            Some(repository_id) => {
                self.token += 1;
                vec![Effect::LoadHostOptions {
                    token: self.token,
                    repository_id,
                }]
            }
            None => {
                self.choice = Choice::Auto;
                Vec::new()
            }
        }
    }

    pub(crate) fn loaded(
        &mut self,
        token: u64,
        repository_id: RepositoryId,
        options: Vec<HostOption>,
        weights: BTreeMap<String, u8>,
    ) {
        if token != self.token || self.repository != Some(repository_id) {
            return;
        }
        self.options = options;
        self.weights = weights;
    }

    /// `Intent::PickHost`.
    pub(crate) fn pick(&mut self, id: Option<String>) {
        self.choice = id.map_or(Choice::Auto, Choice::Environment);
    }

    fn candidates(&self, env: &Environments<'_>) -> Vec<Candidate> {
        let mut out = vec![Candidate {
            id: env.primary_id.to_owned(),
            weight: weight_of(&self.weights, HOST_WEIGHT_SELF),
            online: true,
            running: env.primary_running,
            primary: true,
        }];
        for option in &self.options {
            let (online, running) = (env.linked)(&option.id);
            out.push(Candidate {
                id: option.id.clone(),
                weight: weight_of(&self.weights, &weight_key(&option.id)),
                online,
                running,
                primary: false,
            });
        }
        out
    }

    /// Where a send goes now: `None` for the app's own daemon, which is also the answer when
    /// nothing qualifies.
    pub(crate) fn destination(&self, env: &Environments<'_>) -> Option<Destination> {
        if self.options.is_empty() {
            return None;
        }
        let id = match &self.choice {
            Choice::Environment(id) => id.clone(),
            Choice::Auto => {
                let candidates = self.candidates(env);
                candidates[auto_pick(&candidates)?].id.clone()
            }
        };
        let option = self.options.iter().find(|option| option.id == id)?;
        Some(Destination {
            environment_id: option.id.clone(),
            repository_id: option.repository_id,
            checkout_id: option.checkout_id,
        })
    }

    /// The picker; `None` when the repository is on this app's own daemon only.
    pub(crate) fn view(&self, env: &Environments<'_>) -> Option<HostPickerView> {
        if self.options.is_empty() {
            return None;
        }
        let candidates = self.candidates(env);
        let auto = auto_pick(&candidates).map(|at| &candidates[at]);
        let name_of = |id: &str| -> String {
            if id == env.primary_id {
                env.primary_name.to_owned()
            } else {
                self.options
                    .iter()
                    .find(|option| option.id == id)
                    .map_or_else(String::new, |option| option.name.clone())
            }
        };
        let mut choices = vec![HostChoiceView {
            id: None,
            name: "Auto".to_owned(),
            detail: auto.map_or_else(
                || "No environment is available".to_owned(),
                |picked| format!("Picks {} now", name_of(&picked.id)),
            ),
            favorite: false,
            selected: self.choice == Choice::Auto,
            disabled: auto.is_none(),
        }];
        let mut hosts: Vec<HostChoiceView> = candidates
            .iter()
            .map(|candidate| {
                let detail = if !candidate.online {
                    "Not answering".to_owned()
                } else if candidate.weight == 0 {
                    "Weight 0: Auto never picks it".to_owned()
                } else {
                    format!(
                        "Weight {} · {} running",
                        candidate.weight, candidate.running
                    )
                };
                HostChoiceView {
                    id: Some(candidate.id.clone()),
                    name: name_of(&candidate.id),
                    detail,
                    favorite: env.favorites.is_favorite(&candidate.id),
                    selected: self.choice == Choice::Environment(candidate.id.clone()),
                    disabled: !candidate.online,
                }
            })
            .collect();
        // A stable sort: favorites first, this computer ahead of the rest of its group.
        hosts.sort_by_key(|host| !host.favorite);
        choices.extend(hosts);
        let value = match &self.choice {
            Choice::Auto => auto.map_or_else(
                || "Auto".to_owned(),
                |picked| format!("Auto · {}", name_of(&picked.id)),
            ),
            Choice::Environment(id) => name_of(id),
        };
        Some(HostPickerView {
            label: "Runs on".to_owned(),
            value,
            choices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, weight: u8, running: u32) -> Candidate {
        Candidate {
            id: id.to_owned(),
            weight,
            online: true,
            running,
            primary: id == "me",
        }
    }

    fn picked(candidates: &[Candidate]) -> Option<&str> {
        auto_pick(candidates).map(|at| candidates[at].id.as_str())
    }

    #[test]
    fn auto_picks_the_highest_weight_over_one_plus_running() {
        // 50/1 = 50, 80/(1+2) = 26.7, 40/(1+0) = 40.
        let candidates = [
            candidate("me", 50, 0),
            candidate("a", 80, 2),
            candidate("b", 40, 0),
        ];
        assert_eq!(picked(&candidates), Some("me"));
        // Busy: 50/(1+3) = 12.5 against 80/(1+2) = 26.7 and 40.
        let candidates = [
            candidate("me", 50, 3),
            candidate("a", 80, 2),
            candidate("b", 40, 0),
        ];
        assert_eq!(picked(&candidates), Some("b"));
        let candidates = [candidate("me", 50, 3), candidate("a", 80, 0)];
        assert_eq!(picked(&candidates), Some("a"));
    }

    #[test]
    fn auto_never_picks_weight_zero_or_an_environment_that_is_offline() {
        let mut zero = candidate("a", 0, 0);
        let mut offline = candidate("b", 100, 0);
        offline.online = false;
        let busy = candidate("me", 1, 50);
        assert_eq!(
            picked(&[zero.clone(), offline.clone(), busy.clone()]),
            Some("me")
        );
        // Nothing left: no pick, however idle the others.
        let mut me = candidate("me", 50, 0);
        me.online = false;
        assert_eq!(picked(&[zero.clone(), offline.clone(), me.clone()]), None);
        zero.weight = 0;
        assert_eq!(picked(&[]), None);
        me.online = true;
        me.weight = 0;
        assert_eq!(picked(&[me, zero, offline]), None);
    }

    #[test]
    fn a_tie_goes_to_the_primary_and_then_to_the_earlier() {
        // 50/(1+1) = 100/(1+3) = 25: tied, whatever the order.
        let candidates = [candidate("a", 100, 3), candidate("me", 50, 1)];
        assert_eq!(picked(&candidates), Some("me"));
        let candidates = [candidate("me", 50, 1), candidate("a", 100, 3)];
        assert_eq!(picked(&candidates), Some("me"));
        let candidates = [candidate("a", 50, 0), candidate("b", 50, 0)];
        assert_eq!(picked(&candidates), Some("a"));
    }

    #[test]
    fn weights_round_trip_and_default_to_fifty() {
        let value = serde_json::json!({"self": 70, "abc": 0, "bad": 300, "worse": "x"});
        let weights = parse_weights(&value);
        assert_eq!(weight_of(&weights, "self"), 70);
        assert_eq!(weight_of(&weights, "abc"), 0);
        assert_eq!(weight_of(&weights, "bad"), DEFAULT_HOST_WEIGHT);
        assert_eq!(weight_of(&weights, "nobody"), DEFAULT_HOST_WEIGHT);
        assert_eq!(parse_weights(&weights_value(&weights)), weights);
        assert_eq!(weight_key("remote:ab12"), "ab12");
    }

    fn option(id: &str, name: &str) -> HostOption {
        HostOption {
            id: id.to_owned(),
            name: name.to_owned(),
            repository_id: RepositoryId::new_v7(),
            checkout_id: CheckoutId::new_v7(),
        }
    }

    fn picker(weights: &[(&str, u8)]) -> HostPicker {
        let repository = RepositoryId::new_v7();
        HostPicker {
            repository: Some(repository),
            token: 1,
            options: vec![option("remote:st", "Studio"), option("remote:at", "Attic")],
            weights: weights.iter().map(|(k, w)| ((*k).to_owned(), *w)).collect(),
            choice: Choice::Auto,
        }
    }

    #[test]
    fn the_picker_lists_favorites_first_and_sends_auto_to_the_best_environment() {
        let mut favorites = EnvironmentPrefs::default();
        favorites.toggle("remote:at");
        let lookup = |id: &str| match id {
            "remote:st" => (true, 0),
            _ => (false, 0),
        };
        let env = Environments {
            primary_id: "me",
            primary_name: "Mac",
            primary_running: 4,
            linked: &lookup,
            favorites: &favorites,
        };
        let mut picker = picker(&[("self", 50), ("st", 50), ("at", 90)]);
        // Mac 50/5 = 10, Studio 50/1 = 50, Attic is offline.
        let view = picker.view(&env).expect("a picker");
        let names: Vec<_> = view.choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Auto", "Attic", "Mac", "Studio"]);
        assert_eq!(view.value, "Auto · Studio");
        assert!(view.choices[1].disabled);
        let to = picker.destination(&env).expect("studio");
        assert_eq!(to.environment_id, "remote:st");
        // Picking this computer sends nowhere else.
        picker.pick(Some("me".to_owned()));
        assert_eq!(picker.destination(&env), None);
        picker.pick(Some("remote:st".to_owned()));
        assert_eq!(
            picker.destination(&env).map(|d| d.environment_id),
            Some("remote:st".to_owned())
        );
        // A repository on one environment only has no picker.
        picker.options.clear();
        assert_eq!(picker.view(&env), None);
        assert_eq!(picker.destination(&env), None);
    }
}
