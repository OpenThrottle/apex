//! Settings › Agents' switches: which agents may run, for all repositories, a project or a
//! repository (`agents.enabled`, OT plan 01a2bf4f, decisions 2 and 9). Each agent follows the
//! narrowest scope that switches it, apart from the others, and is on when none does. otd refuses
//! a turn or a run on an agent that is off where it would work; this only shows and writes the
//! switches, and like the other scoped pages it is read-only on a phone. Installing, signing in
//! and updating stay the machine's, whatever the scope.

use ot_client::SettingsOverrides;
use ot_client::domain::{
    AgentStatus, AgentSwitches, SettingInspection, SettingSource, SettingsScope,
};

use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::session_commands::driver_label;
use crate::setting_inspector::agent_setting_key;
use crate::settings_scope::{
    Overriding, RESET_TO_DEFAULTS, SCOPE_LABEL, ScopeBar, ScopedPage, inherited_label, is_gone,
    is_known, own_label, reset_label,
};
use crate::source_control::{SourceControlRowInfo, SourceControlSourceKind};
use crate::worktree_settings::WorktreeScopeGroupView;

const READ_ONLY_REASON: &str = "Agents can only be turned on or off from the Mac app";

/// What the user can do with the switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentSwitchInput {
    /// The page was shown: read the shown scope.
    Open,
    /// "Reset to defaults" in the scope bar: the shown project or repository inherits again.
    ResetScope,
    /// One agent's switch, by its driver id.
    Switched { driver: String, on: bool },
    /// A row's "Inherit" or "Reset to default".
    Reset { driver: String },
}

/// What can happen to the switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(AgentSwitchInput),
    /// The shown scope was read: every layer's switches, and the agents of that machine.
    Loaded {
        inspection: SettingInspection,
        agents: Vec<AgentStatus>,
    },
    LoadFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
    Written {
        scope: SettingsScope,
    },
    WriteFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
}

/// One agent's switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSwitchRowView {
    /// The driver id.
    pub driver: String,
    pub info: SourceControlRowInfo,
    pub on: bool,
}

/// The switches, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSwitchesView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    /// The project on show; at most one of the two ids is set.
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    /// "Turned on".
    pub heading: String,
    pub description: String,
    pub rows: Vec<AgentSwitchRowView>,
    /// In place of the rows: still reading, or no agent to switch.
    pub empty_label: Option<String>,
    /// The machine's own cards (installed CLIs, extra folders) are drawn: not while another
    /// machine, or all of them, is chosen.
    pub show_machine_cards: bool,
    /// The switches can be changed: online, read, not a phone and no write in flight.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The model.
#[derive(Debug)]
pub(crate) struct AgentSwitchSettings {
    scope: SettingsScope,
    online: bool,
    read_only: bool,
    catalog: Catalog,
    overriding: Option<Overriding>,
    /// The shown scope's layers, once read.
    inspection: Option<SettingInspection>,
    agents: Vec<AgentStatus>,
    /// The switch being written, shown at once; `None` inherits again.
    pending: Option<(String, Option<bool>)>,
    /// A write or a reset is in flight.
    writing: bool,
    error: Option<String>,
}

impl AgentSwitchSettings {
    pub(crate) fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            read_only: false,
            catalog: Catalog::default(),
            overriding: None,
            inspection: None,
            agents: Vec::new(),
            pending: None,
            writing: false,
            error: None,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// The agents were read again: one may be installed now.
    pub(crate) fn set_agents(&mut self, agents: &[AgentStatus]) {
        self.agents = agents.to_vec();
    }

    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::Agents.overriding(overrides));
    }

    /// A shown project or repository that no longer exists gives way to All repositories.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) -> Vec<Effect> {
        self.catalog = catalog.clone();
        if is_gone(catalog, self.scope) {
            self.show_scope(SettingsScope::Global);
            return self.load();
        }
        Vec::new()
    }

    /// The scope on show.
    pub(crate) const fn scope(&self) -> SettingsScope {
        self.scope
    }

    /// The scope picker's choice: a project or repository the catalog has, or all of them.
    pub(crate) fn choose_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        if !self.online || scope == self.scope || !is_known(&self.catalog, scope) {
            return Vec::new();
        }
        self.show_scope(scope);
        self.load()
    }

    /// Show the scope chosen on another page; the open that follows reads it.
    pub(crate) fn show_scope(&mut self, scope: SettingsScope) {
        if self.scope != scope {
            self.scope = scope;
            self.inspection = None;
            self.pending = None;
            self.writing = false;
            self.error = None;
        }
    }

    fn load(&self) -> Vec<Effect> {
        if self.online {
            vec![Effect::LoadAgentSwitches { scope: self.scope }]
        } else {
            Vec::new()
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded { inspection, agents } => {
                // A read that started before a write does not undo what is shown of it.
                if inspection.scope == self.scope && !self.writing {
                    self.inspection = Some(inspection);
                    self.agents = agents;
                    self.pending = None;
                }
                Vec::new()
            }
            Event::LoadFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                if failure.kind == FailureKind::NotFound && scope != SettingsScope::Global {
                    self.show_scope(SettingsScope::Global);
                    return self.load();
                }
                self.pending = None;
                self.error = failure.display();
                Vec::new()
            }
            Event::Written { scope } => {
                if scope != self.scope {
                    return Vec::new();
                }
                self.writing = false;
                self.load()
            }
            Event::WriteFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                self.writing = false;
                self.pending = None;
                self.error = failure.display();
                self.load()
            }
        }
    }

    fn input(&mut self, input: AgentSwitchInput) -> Vec<Effect> {
        match input {
            AgentSwitchInput::Open => self.load(),
            _ if !self.can_edit() => Vec::new(),
            AgentSwitchInput::ResetScope => {
                if self.scope == SettingsScope::Global || !self.has_own() {
                    return Vec::new();
                }
                self.writing = true;
                self.error = None;
                vec![Effect::ResetAgentSwitches { scope: self.scope }]
            }
            AgentSwitchInput::Switched { driver, on } => {
                if self.is_on(&driver) == on {
                    return Vec::new();
                }
                // On is the default, so All repositories has nothing to store for it.
                let stored = (self.scope != SettingsScope::Global || !on).then_some(on);
                self.write(driver, stored)
            }
            AgentSwitchInput::Reset { driver } => self.write(driver, None),
        }
    }

    fn write(&mut self, driver: String, on: Option<bool>) -> Vec<Effect> {
        if self.own(&driver) == on {
            return Vec::new();
        }
        self.writing = true;
        self.error = None;
        self.pending = Some((driver.clone(), on));
        vec![Effect::WriteAgentSwitch {
            scope: self.scope,
            driver,
            on,
        }]
    }

    /// Each layer that switches something, the shown scope's first when it does.
    fn layers(&self) -> impl Iterator<Item = (SettingSource, bool, AgentSwitches)> {
        self.inspection.iter().flat_map(|inspection| {
            inspection
                .layers
                .iter()
                .filter(|layer| layer.is_set && layer.source != SettingSource::Default)
                .map(|layer| {
                    let own = layer.scope == Some(self.scope);
                    (layer.source, own, AgentSwitches::from_value(&layer.value))
                })
        })
    }

    /// What the shown scope itself says of an agent, a write on its way included.
    fn own(&self, driver: &str) -> Option<bool> {
        match &self.pending {
            Some((pending, on)) if pending == driver => *on,
            _ => self
                .layers()
                .find(|(_, own, _)| *own)
                .and_then(|(.., switches)| switches.get(driver)),
        }
    }

    /// What a scope that does not switch the agent takes, and from which layer.
    fn inherited(&self, driver: &str) -> Option<(SettingSource, bool)> {
        self.layers()
            .filter(|(_, own, _)| !own)
            .find_map(|(source, _, switches)| Some((source, switches.get(driver)?)))
    }

    fn is_on(&self, driver: &str) -> bool {
        self.own(driver)
            .or_else(|| self.inherited(driver).map(|(_, on)| on))
            .unwrap_or(true)
    }

    fn has_own(&self) -> bool {
        self.layers()
            .any(|(_, own, switches)| own && !switches.0.is_empty())
            || matches!(self.pending, Some((_, Some(_))))
    }

    fn can_edit(&self) -> bool {
        self.online && !self.read_only && self.inspection.is_some() && !self.writing
    }

    /// The agents installed on the machine, then any other a layer switches.
    fn listed(&self) -> Vec<(String, String, bool)> {
        let mut switched: Vec<String> = self
            .layers()
            .flat_map(|(.., switches)| switches.0.into_keys())
            .collect();
        switched.sort();
        switched.dedup();
        let named = |id: &str| switched.iter().any(|driver| driver == id);
        let mut listed: Vec<_> = self
            .agents
            .iter()
            .filter(|agent| agent.installed || named(&agent.id))
            .map(|agent| (agent.id.clone(), agent.name.clone(), agent.installed))
            .collect();
        for driver in &switched {
            if !listed.iter().any(|(id, ..)| id == driver) {
                listed.push((driver.clone(), driver_label(driver).to_owned(), false));
            }
        }
        listed.sort_by_key(|(.., installed)| !installed);
        listed
    }

    fn row(&self, driver: String, name: String, installed: bool) -> AgentSwitchRowView {
        let own = self.own(&driver).is_some();
        let inherited = self.inherited(&driver).map(|(source, _)| source);
        let enabled = self.can_edit();
        AgentSwitchRowView {
            on: self.is_on(&driver),
            info: SourceControlRowInfo {
                key: agent_setting_key(&driver),
                label: name,
                description: if installed {
                    String::new()
                } else {
                    "Not installed on this computer".to_owned()
                },
                source: if own {
                    SourceControlSourceKind::Own
                } else if inherited.is_some() {
                    SourceControlSourceKind::Inherited
                } else {
                    SourceControlSourceKind::Default
                },
                source_label: if own {
                    own_label(self.scope).to_owned()
                } else {
                    inherited_label(
                        &self.catalog,
                        self.scope,
                        inherited.unwrap_or(SettingSource::Default),
                    )
                },
                can_reset: own && enabled,
                reset_label: reset_label(self.scope).to_owned(),
                enabled,
                error: None,
            },
            driver,
        }
    }

    pub(crate) fn view(&self) -> AgentSwitchesView {
        let has_own = self.has_own();
        let bar = ScopeBar::new(&self.catalog, self.scope, has_own, self.overriding.as_ref());
        let rows: Vec<_> = self
            .listed()
            .into_iter()
            .map(|(driver, name, installed)| self.row(driver, name, installed))
            .collect();
        AgentSwitchesView {
            scope_label: SCOPE_LABEL.to_owned(),
            scope_groups: bar.groups,
            scope_selected_label: bar.selected_label,
            scope_project_id: bar.project_id,
            scope_repository_id: bar.repository_id,
            scope_status: bar.status,
            scope_reset_label: RESET_TO_DEFAULTS.to_owned(),
            scope_can_reset: self.scope != SettingsScope::Global && has_own && self.can_edit(),
            scope_reset_note: bar.reset_note,
            scope_enabled: self.online,
            heading: "Turned on".to_owned(),
            description: "An agent that is off starts no new work here: no thread, plan run, \
                          automation run or delegated task. Work already running finishes. \
                          Background text has its own agent under Models."
                .to_owned(),
            empty_label: rows.is_empty().then(|| {
                if self.inspection.is_none() && self.error.is_none() {
                    "Checking the agent CLIs…"
                } else {
                    "No agent CLI is installed"
                }
                .to_owned()
            }),
            rows,
            show_machine_cards: true,
            enabled: self.can_edit(),
            disabled_reason: if self.read_only {
                Some(READ_ONLY_REASON.to_owned())
            } else if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else {
                None
            },
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{
        LoginStatus, ProjectId, RepositoryId, ScopedSetting, SettingKey, SettingLayer,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::agents::tests::status;

    fn inspection(scope: SettingsScope, layers: Vec<(SettingSource, Value)>) -> SettingInspection {
        let project = SettingsScope::Project(ProjectId::new_v7());
        SettingInspection {
            setting: ScopedSetting::Key(SettingKey::AgentsEnabled),
            scope,
            layers: layers
                .into_iter()
                .map(|(source, value)| SettingLayer {
                    source,
                    scope: match (source, scope) {
                        (SettingSource::Global, _) => Some(SettingsScope::Global),
                        (SettingSource::Project, SettingsScope::Repository(_)) => Some(project),
                        _ => Some(scope),
                    },
                    is_set: true,
                    value,
                    in_effect: false,
                })
                .collect(),
            projects: Vec::new(),
            overrides: Vec::new(),
        }
    }

    fn page(scope: SettingsScope, layers: Vec<(SettingSource, Value)>) -> AgentSwitchSettings {
        let mut page = AgentSwitchSettings::new();
        page.set_online(true);
        page.show_scope(scope);
        page.update(Event::Loaded {
            inspection: inspection(scope, layers),
            agents: vec![
                status("claude", true, LoginStatus::Authenticated),
                status("codex", true, LoginStatus::Authenticated),
                status("cursor", false, LoginStatus::Unknown),
            ],
        });
        page
    }

    fn switch(page: &mut AgentSwitchSettings, driver: &str, on: bool) -> Vec<Effect> {
        page.update(Event::Input(AgentSwitchInput::Switched {
            driver: driver.to_owned(),
            on,
        }))
    }

    #[test]
    fn a_project_turns_on_an_agent_that_is_off_globally_and_leaves_the_others() {
        let scope = SettingsScope::Project(ProjectId::new_v7());
        let mut page = page(
            scope,
            vec![(SettingSource::Global, json!({"codex": false}))],
        );
        let rows = page.view().rows;
        let drawn: Vec<_> = rows.iter().map(|r| (r.driver.as_str(), r.on)).collect();
        assert_eq!(drawn, [("claude", true), ("codex", false)]);
        assert_eq!(rows[1].info.source, SourceControlSourceKind::Inherited);
        assert_eq!(rows[1].info.source_label, "From All repositories");
        assert_eq!(rows[1].info.key, "agents.enabled.codex");

        assert_eq!(switch(&mut page, "codex", false), [], "it is off already");
        assert_eq!(
            switch(&mut page, "codex", true),
            [Effect::WriteAgentSwitch {
                scope,
                driver: "codex".to_owned(),
                on: Some(true),
            }]
        );
        let row = page.view().rows[1].clone();
        assert!(row.on, "shown at once");
        assert_eq!(row.info.source, SourceControlSourceKind::Own);
        assert_eq!(
            switch(&mut page, "claude", false),
            [],
            "one write at a time"
        );
        assert_eq!(
            page.update(Event::Written { scope }),
            [Effect::LoadAgentSwitches { scope }]
        );
    }

    #[test]
    fn a_repository_follows_its_project_before_all_repositories() {
        let scope = SettingsScope::Repository(RepositoryId::new_v7());
        let page = page(
            scope,
            vec![
                (SettingSource::Project, json!({"codex": true})),
                (
                    SettingSource::Global,
                    json!({"codex": false, "cursor": false}),
                ),
            ],
        );
        let rows = page.view().rows;
        let drawn: Vec<_> = rows.iter().map(|r| (r.driver.as_str(), r.on)).collect();
        // One that is not installed shows once something switches it.
        assert_eq!(
            drawn,
            [("claude", true), ("codex", true), ("cursor", false)]
        );
    }

    #[test]
    fn turning_an_agent_on_for_all_repositories_stores_nothing() {
        let scope = SettingsScope::Global;
        let mut page = page(
            scope,
            vec![(SettingSource::Global, json!({"codex": false}))],
        );
        assert_eq!(
            switch(&mut page, "codex", true),
            [Effect::WriteAgentSwitch {
                scope,
                driver: "codex".to_owned(),
                on: None,
            }]
        );
        assert!(page.view().rows[1].on);
    }

    #[test]
    fn a_phone_and_an_offline_app_only_look() {
        let mut page = page(SettingsScope::Global, Vec::new());
        page.set_read_only(true);
        assert_eq!(switch(&mut page, "codex", false), []);
        assert!(page.view().disabled_reason.is_some());
        page.set_read_only(false);
        page.set_online(false);
        assert_eq!(switch(&mut page, "codex", false), []);
    }
}
