//! Settings › Threads: the agent new threads start on (`chat.defaultAgent`, OT plan 01a2bf4f),
//! whether a thread stopped by a usage limit resumes by itself (`chat.autoResume`, plan 01a29ab9)
//! and whether one a restart cut off carries on (`chat.continueAfterRestart`), each for all
//! repositories, a project or a repository; a default agent never for all of them. otd applies the
//! last two and the composer the first; this only shows and writes them, and like the other scoped
//! pages it is read-only on a phone. The rows kept on this device show at All repositories only.

use ot_client::domain::{
    AgentStatus, DefaultAgent, DriverCapabilities, SettingKey, SettingSource, SettingsScope,
};
use ot_client::{SettingEntry, SettingsOverrides};
use serde_json::Value;

use crate::agents;
use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::model_picker::effort_label;
use crate::session_commands::driver_label;
use crate::settings_scope::{
    Overriding, RESET_TO_DEFAULTS, SCOPE_LABEL, ScopeBar, ScopedPage, inherited_label, is_gone,
    is_known, own_label, reset_label,
};
use crate::source_control::{SourceControlRowInfo, SourceControlSourceKind};
use crate::worktree_settings::WorktreeScopeGroupView;

const AGENT: SettingKey = SettingKey::ChatDefaultAgent;
const RESUME: SettingKey = SettingKey::ChatAutoResume;
const CONTINUE: SettingKey = SettingKey::ChatContinueAfterRestart;
/// The settings the page shows and writes.
pub(crate) const KEYS: [SettingKey; 3] = [AGENT, RESUME, CONTINUE];
/// The option that stores nothing: inherit, or the agent's own default for a model or an effort.
const UNSET: &str = "";
/// The option of a stored `null`: this repository leaves the agent to each device, whatever its
/// project says.
const DEVICE: &str = "none";
pub(crate) const DEVICE_CHOICE: &str = "Each device's own choice";
const READ_ONLY_REASON: &str = "Thread settings can only be changed from the Mac app";

/// What the user can do on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadSettingsInput {
    /// The page was shown: read the shown scope.
    Open,
    /// "Reset to defaults" in the scope bar: the shown project or repository inherits again.
    ResetScope,
    /// A row's "Inherit" or "Reset to default", by its setting's name.
    Reset { key: String },
    /// The agent picker: a [`ThreadOptionView::id`].
    DefaultAgentChosen { id: String },
    /// The default agent's model.
    DefaultModelChosen { id: String },
    /// The default agent's effort.
    DefaultEffortChosen { id: String },
    /// The automatic resume switch.
    AutoResumeChanged { on: bool },
    /// The "Continue threads after a restart" switch.
    ContinueAfterRestartChanged { on: bool },
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(ThreadSettingsInput),
    /// The shown scope was read: for each setting its own entry and the one it inherits (its
    /// project's when that is set, else the global one), and what the agents offer.
    Loaded {
        scope: SettingsScope,
        rows: Vec<(SettingEntry, SettingEntry)>,
        capabilities: Vec<DriverCapabilities>,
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

/// One choice of the agent, model or effort picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadOptionView {
    pub id: String,
    pub label: String,
    /// An agent that cannot run here cannot be picked.
    pub can_select: bool,
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSettingsView {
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
    /// "New threads".
    pub agent_heading: String,
    pub default_agent: SourceControlRowInfo,
    /// Empty at All repositories, which has no default agent: draw `agent_value` instead.
    pub agent_options: Vec<ThreadOptionView>,
    /// The selected option's id.
    pub agent_selected: String,
    pub agent_value: String,
    /// The model picker's label, and its options: empty unless the shown scope names an agent
    /// that lists models.
    pub model_label: String,
    pub model_options: Vec<ThreadOptionView>,
    pub model_selected: String,
    /// The same for the effort; empty too for an agent that takes none.
    pub effort_label: String,
    pub effort_options: Vec<ThreadOptionView>,
    pub effort_selected: String,
    /// "Usage limits".
    pub heading: String,
    /// "Resume threads automatically when a usage limit resets".
    pub auto_resume_info: SourceControlRowInfo,
    pub auto_resume: bool,
    /// "Continue threads after a restart".
    pub continue_info: SourceControlRowInfo,
    pub continue_after_restart: bool,
    /// The rows below are drawn: at All repositories only, since they are this device's.
    pub show_device_rows: bool,
    /// "This device".
    pub device_heading: String,
    /// "Open changes when a turn edits files": a per-device choice (`ChatPrefs`), off by default,
    /// changed with `Intent::SetAutoOpenChanges`; the app fills it in.
    pub auto_open_changes_label: String,
    pub auto_open_changes_description: String,
    pub auto_open_changes: bool,
    /// "Leave agent credits out of merge messages": a per-device choice (`ChatPrefs`), on by
    /// default, changed with `Intent::SetStripAgentCredits`; the app fills it in.
    pub strip_agent_credits_label: String,
    pub strip_agent_credits_description: String,
    pub strip_agent_credits: bool,
    /// The settings can be changed: online, read, not a phone and no write in flight.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The page's model.
#[derive(Debug)]
pub struct ThreadSettings {
    scope: SettingsScope,
    online: bool,
    read_only: bool,
    catalog: Catalog,
    overriding: Option<Overriding>,
    /// The shown scope's rows, once read.
    rows: Option<Vec<(SettingEntry, SettingEntry)>>,
    capabilities: Vec<DriverCapabilities>,
    agents: Vec<AgentStatus>,
    /// The write in flight, shown at once: a setting and its new value (`None` clears it).
    pending: Option<(SettingKey, Option<Value>)>,
    /// A write or a reset is in flight.
    writing: bool,
    error: Option<String>,
}

/// "Codex · GPT-6 · High", as far as it is set.
pub(crate) fn agent_text(capabilities: &[DriverCapabilities], agent: &DefaultAgent) -> String {
    let caps = capabilities.iter().find(|c| c.id == agent.driver);
    let name = caps.map_or_else(|| driver_label(&agent.driver), |c| c.name.as_str());
    let model = agent.model.as_ref().map(|id| {
        caps.and_then(|c| c.models.iter().find(|m| m.id == *id))
            .map_or_else(|| id.clone(), |m| m.name.clone())
    });
    let effort = agent.effort.as_deref().map(effort_label);
    [Some(name.to_owned()), model, effort]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Default for ThreadSettings {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadSettings {
    #[must_use]
    pub fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            read_only: false,
            catalog: Catalog::default(),
            overriding: None,
            rows: None,
            capabilities: Vec::new(),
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

    pub(crate) fn set_agents(&mut self, agents: &[AgentStatus]) {
        self.agents = agents.to_vec();
    }

    pub(crate) fn capabilities(&self) -> &[DriverCapabilities] {
        &self.capabilities
    }

    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::Threads.overriding(overrides));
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
            self.rows = None;
            self.pending = None;
            self.writing = false;
            self.error = None;
        }
    }

    fn load(&self) -> Vec<Effect> {
        if self.online {
            vec![Effect::LoadThreadSettings { scope: self.scope }]
        } else {
            Vec::new()
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded {
                scope,
                rows,
                capabilities,
            } => {
                // A read that started before a write does not undo what is shown of it.
                if scope == self.scope && !self.writing {
                    self.rows = Some(rows);
                    self.capabilities = capabilities;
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
                // A reset may have cleared some of them.
                self.load()
            }
        }
    }

    fn input(&mut self, input: ThreadSettingsInput) -> Vec<Effect> {
        match input {
            ThreadSettingsInput::Open => self.load(),
            _ if !self.can_edit() => Vec::new(),
            ThreadSettingsInput::ResetScope => {
                if self.scope == SettingsScope::Global || !self.has_own() {
                    return Vec::new();
                }
                self.writing = true;
                self.error = None;
                vec![Effect::ResetThreadSettings { scope: self.scope }]
            }
            ThreadSettingsInput::Reset { key } => match SettingKey::parse(&key) {
                Ok(key) if KEYS.contains(&key) => self.write(key, None),
                _ => Vec::new(),
            },
            ThreadSettingsInput::AutoResumeChanged { on } => self.switch(RESUME, on),
            ThreadSettingsInput::ContinueAfterRestartChanged { on } => self.switch(CONTINUE, on),
            ThreadSettingsInput::DefaultAgentChosen { id } => {
                if self.scope == SettingsScope::Global || id == self.agent_selected() {
                    Vec::new()
                } else if id == UNSET {
                    self.write(AGENT, None)
                } else if id == DEVICE {
                    self.write(AGENT, Some(Value::Null))
                } else {
                    // Another agent has other models and efforts.
                    self.write_agent(DefaultAgent {
                        driver: id,
                        model: None,
                        effort: None,
                    })
                }
            }
            ThreadSettingsInput::DefaultModelChosen { id } => match self.own_agent() {
                Some(agent) => self.write_agent(DefaultAgent {
                    model: (id != UNSET).then_some(id),
                    ..agent
                }),
                None => Vec::new(),
            },
            ThreadSettingsInput::DefaultEffortChosen { id } => match self.own_agent() {
                Some(agent) => self.write_agent(DefaultAgent {
                    effort: (id != UNSET).then_some(id),
                    ..agent
                }),
                None => Vec::new(),
            },
        }
    }

    fn switch(&mut self, key: SettingKey, on: bool) -> Vec<Effect> {
        if self.value(key) == Value::Bool(on) {
            return Vec::new();
        }
        self.write(key, Some(Value::Bool(on)))
    }

    fn write_agent(&mut self, agent: DefaultAgent) -> Vec<Effect> {
        match serde_json::to_value(agent) {
            Ok(value) => self.write(AGENT, Some(value)),
            Err(_) => Vec::new(),
        }
    }

    /// Store `value` in the shown scope, or clear what it stores; nothing when that is so already.
    fn write(&mut self, key: SettingKey, value: Option<Value>) -> Vec<Effect> {
        if self.own(key) == value.as_ref() {
            return Vec::new();
        }
        self.writing = true;
        self.error = None;
        self.pending = Some((key, value.clone()));
        vec![Effect::WriteThreadSetting {
            scope: self.scope,
            key,
            value,
        }]
    }

    fn row(&self, key: SettingKey) -> Option<&(SettingEntry, SettingEntry)> {
        self.rows.as_ref()?.iter().find(|(own, _)| own.key == key)
    }

    /// What the shown scope stores for `key`, a write on its way included.
    fn own(&self, key: SettingKey) -> Option<&Value> {
        match &self.pending {
            Some((pending, value)) if *pending == key => value.as_ref(),
            _ => self
                .row(key)
                .map(|(own, _)| own)
                .filter(|own| own.is_set)
                .map(|own| &own.value),
        }
    }

    /// The entry a scope that stores nothing takes its value from, when one is set.
    fn inherited(&self, key: SettingKey) -> Option<&SettingEntry> {
        self.row(key)
            .map(|(_, inherited)| inherited)
            .filter(|entry| entry.is_set && entry.scope != self.scope)
    }

    /// The value in force at the shown scope.
    fn value(&self, key: SettingKey) -> Value {
        self.own(key)
            .or_else(|| self.inherited(key).map(|entry| &entry.value))
            .cloned()
            .unwrap_or_else(|| key.default_value())
    }

    fn has_own(&self) -> bool {
        KEYS.into_iter().any(|key| self.own(key).is_some())
    }

    fn can_edit(&self) -> bool {
        self.online && !self.read_only && self.rows.is_some() && !self.writing
    }

    /// The agent the shown scope names itself.
    fn own_agent(&self) -> Option<DefaultAgent> {
        self.own(AGENT).and_then(DefaultAgent::from_value)
    }

    fn agent_selected(&self) -> String {
        match self.own(AGENT) {
            None => UNSET.to_owned(),
            Some(value) => DefaultAgent::from_value(value)
                .map_or_else(|| DEVICE.to_owned(), |agent| agent.driver),
        }
    }

    fn layer(&self, key: SettingKey) -> SettingSource {
        match self.inherited(key).map(|entry| entry.scope) {
            Some(SettingsScope::Project(_)) => SettingSource::Project,
            Some(_) => SettingSource::Global,
            None => SettingSource::Default,
        }
    }

    fn info(&self, key: SettingKey, label: &str, description: &str) -> SourceControlRowInfo {
        let own = self.own(key).is_some();
        let enabled = self.can_edit();
        SourceControlRowInfo {
            key: key.as_str().to_owned(),
            label: label.to_owned(),
            description: description.to_owned(),
            source: if own {
                SourceControlSourceKind::Own
            } else if self.inherited(key).is_some() {
                SourceControlSourceKind::Inherited
            } else {
                SourceControlSourceKind::Default
            },
            source_label: if own {
                own_label(self.scope).to_owned()
            } else {
                inherited_label(&self.catalog, self.scope, self.layer(key))
            },
            can_reset: own && enabled,
            reset_label: reset_label(self.scope).to_owned(),
            enabled,
            error: None,
        }
    }

    fn agent_options(&self) -> Vec<ThreadOptionView> {
        if self.scope == SettingsScope::Global {
            return Vec::new();
        }
        let option = |id: &str, label: String| ThreadOptionView {
            id: id.to_owned(),
            label,
            can_select: true,
        };
        let selected = self.agent_selected();
        let inherited = self
            .inherited(AGENT)
            .and_then(|entry| DefaultAgent::from_value(&entry.value));
        let mut options = vec![match &inherited {
            // The line under the row says from where.
            Some(agent) => option(
                UNSET,
                format!("Inherit ({})", agent_text(&self.capabilities, agent)),
            ),
            None => option(UNSET, DEVICE_CHOICE.to_owned()),
        }];
        // Only worth storing over a project's agent.
        if inherited.is_some() || selected == DEVICE {
            options.push(option(DEVICE, DEVICE_CHOICE.to_owned()));
        }
        options.extend(self.capabilities.iter().map(|caps| {
            let unusable = agents::unusable_label(&self.agents, &caps.id);
            ThreadOptionView {
                id: caps.id.clone(),
                can_select: unusable.is_none() || caps.id == selected,
                label: unusable.unwrap_or_else(|| caps.name.clone()),
            }
        }));
        // One this computer does not have stays readable.
        if !options.iter().any(|o| o.id == selected) {
            let label = format!("{} not available", driver_label(&selected));
            options.push(option(&selected, label));
        }
        options
    }

    /// The model and effort pickers of the agent the shown scope names, each with its choice.
    fn agent_details(&self) -> [(Vec<ThreadOptionView>, String); 2] {
        let Some(agent) = self.own_agent() else {
            return Default::default();
        };
        let caps = self.capabilities.iter().find(|c| c.id == agent.driver);
        let pick = |offered: Vec<(String, String)>, chosen: Option<String>| {
            let mut options = vec![(UNSET.to_owned(), "The agent's default".to_owned())];
            options.extend(offered);
            if let Some(id) = &chosen
                && !options.iter().any(|(offered, _)| offered == id)
            {
                options.push((id.clone(), format!("{id} (no longer listed)")));
            }
            let options = options
                .into_iter()
                .map(|(id, label)| ThreadOptionView {
                    id,
                    label,
                    can_select: true,
                })
                .collect();
            (options, chosen.unwrap_or_default())
        };
        let models = caps.map_or_else(Vec::new, |c| {
            let listed = c.models.iter().filter(|m| !m.removed);
            listed.map(|m| (m.id.clone(), m.name.clone())).collect()
        });
        let efforts = caps.map_or_else(Vec::new, |c| {
            let offered = c.efforts.iter();
            offered.map(|e| (e.clone(), effort_label(e))).collect()
        });
        let effort = if efforts.is_empty() && agent.effort.is_none() {
            Default::default()
        } else {
            pick(efforts, agent.effort)
        };
        let model = if models.is_empty() && agent.model.is_none() {
            Default::default()
        } else {
            pick(models, agent.model)
        };
        [model, effort]
    }

    #[must_use]
    pub fn view(&self) -> ThreadSettingsView {
        let scoped = self.scope != SettingsScope::Global;
        let bar = ScopeBar::new(
            &self.catalog,
            self.scope,
            self.has_own(),
            self.overriding.as_ref(),
        );
        let [
            (model_options, model_selected),
            (effort_options, effort_selected),
        ] = self.agent_details();
        let on = |key| self.value(key).as_bool().unwrap_or_default();
        ThreadSettingsView {
            scope_label: SCOPE_LABEL.to_owned(),
            scope_groups: bar.groups,
            scope_selected_label: bar.selected_label,
            scope_project_id: bar.project_id,
            scope_repository_id: bar.repository_id,
            scope_status: bar.status,
            scope_reset_label: RESET_TO_DEFAULTS.to_owned(),
            scope_can_reset: scoped && self.has_own() && self.can_edit(),
            scope_reset_note: bar.reset_note,
            scope_enabled: self.online,
            agent_heading: "New threads".to_owned(),
            default_agent: self.info(
                AGENT,
                "Default agent",
                if scoped {
                    "The agent a new thread here starts on. Picking another in the composer wins, \
                     and an agent that cannot run gives way to the device's own choice. Existing \
                     threads keep theirs."
                } else {
                    "Choose a project or a repository above to give its new threads an agent of \
                     their own. Any other new thread starts on the agent last used on the device, \
                     or the one set there with \"Use this for new threads\"."
                },
            ),
            agent_options: self.agent_options(),
            agent_selected: self.agent_selected(),
            agent_value: DEVICE_CHOICE.to_owned(),
            model_label: "Model".to_owned(),
            model_options,
            model_selected,
            effort_label: "Effort".to_owned(),
            effort_options,
            effort_selected,
            heading: "Usage limits".to_owned(),
            auto_resume_info: self.info(
                RESUME,
                "Resume threads automatically when a usage limit resets",
                "A thread stopped by a usage limit carries on a minute after the limit resets, as \
                 if you had picked Resume at the reset. Sending a message first, or Cancel on the \
                 thread, stops it. Weekly limits are left to you.",
            ),
            auto_resume: on(RESUME),
            continue_info: self.info(
                CONTINUE,
                "Continue threads after a restart",
                "A turn that was running when otd stopped, crashed or updated carries on in the \
                 same agent session once otd starts, with a short note saying it restarted. A \
                 turn you stopped, or one cut off over a day ago, is left as it is.",
            ),
            continue_after_restart: on(CONTINUE),
            show_device_rows: !scoped,
            device_heading: "This device".to_owned(),
            auto_open_changes_label: "Open changes when a turn edits files".to_owned(),
            auto_open_changes_description: "When a turn that changed files finishes in the thread \
                you are looking at, show its Changes beside the chat, on what that turn changed. \
                It never takes the keyboard from the composer. This device only."
                .to_owned(),
            auto_open_changes: false,
            strip_agent_credits_label: "Leave agent credits out of merge messages".to_owned(),
            strip_agent_credits_description: "The commit message proposed when you merge a pull \
                request drops Co-authored-by lines that name an agent and Generated with lines. \
                Human co-authors and Plan-Id and Task-Id footers stay. Only the message changes, \
                never the branch. This device only."
                .to_owned(),
            strip_agent_credits: true,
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
    use ot_client::domain::{LoginStatus, ProjectId, RepositoryId};
    use serde_json::json;

    use super::*;

    const GLOBAL: SettingsScope = SettingsScope::Global;

    fn claude() -> DriverCapabilities {
        serde_json::from_value(json!({
            "id": "claude",
            "name": "Claude Code",
            "models": [{ "id": "opus", "name": "Opus", "isDefault": true }],
            "efforts": ["low", "high"],
            "defaultEffort": "high",
            "accessModes": [],
            "maxTargets": 1,
            "targetRequired": false,
        }))
        .unwrap()
    }

    fn entry(scope: SettingsScope, key: SettingKey, value: Option<Value>) -> SettingEntry {
        SettingEntry {
            scope,
            key,
            is_set: value.is_some(),
            value: value.unwrap_or_else(|| key.default_value()),
        }
    }

    fn page(scope: SettingsScope) -> ThreadSettings {
        let mut page = ThreadSettings::new();
        page.set_online(true);
        page.show_scope(scope);
        page
    }

    /// The scope's own values, over those of `from`.
    fn load(
        page: &mut ThreadSettings,
        own: &[(SettingKey, Value)],
        from: SettingsScope,
        inherited: &[(SettingKey, Value)],
    ) {
        let of = |list: &[(SettingKey, Value)], key| {
            let found = list.iter().find(|(k, _)| *k == key);
            found.map(|(_, value)| value.clone())
        };
        let scope = page.scope();
        page.update(Event::Loaded {
            scope,
            rows: KEYS
                .into_iter()
                .map(|key| {
                    (
                        entry(scope, key, of(own, key)),
                        entry(from, key, of(inherited, key)),
                    )
                })
                .collect(),
            capabilities: vec![claude()],
        });
    }

    fn input(page: &mut ThreadSettings, input: ThreadSettingsInput) -> Vec<Effect> {
        page.update(Event::Input(input))
    }

    #[test]
    fn it_reads_then_writes_a_switch_for_all_repositories() {
        let mut page = page(GLOBAL);
        assert_eq!(
            input(&mut page, ThreadSettingsInput::Open),
            [Effect::LoadThreadSettings { scope: GLOBAL }]
        );
        let on = ThreadSettingsInput::AutoResumeChanged { on: true };
        assert!(input(&mut page, on.clone()).is_empty(), "not read yet");
        load(&mut page, &[], GLOBAL, &[]);
        let view = page.view();
        assert!(view.enabled && !view.auto_resume && view.continue_after_restart);
        assert!(view.show_device_rows && view.agent_options.is_empty());

        assert_eq!(
            input(&mut page, on.clone()),
            [Effect::WriteThreadSetting {
                scope: GLOBAL,
                key: RESUME,
                value: Some(json!(true)),
            }]
        );
        assert!(page.view().auto_resume && !page.view().enabled);
        assert_eq!(
            page.update(Event::Written { scope: GLOBAL }),
            [Effect::LoadThreadSettings { scope: GLOBAL }]
        );
        load(&mut page, &[(RESUME, json!(true))], GLOBAL, &[]);
        assert!(page.view().enabled);
        assert!(input(&mut page, on).is_empty(), "already on");
    }

    #[test]
    fn a_refused_write_puts_it_back_and_a_phone_cannot_write() {
        let mut page = page(GLOBAL);
        load(&mut page, &[], GLOBAL, &[]);
        let on = ThreadSettingsInput::AutoResumeChanged { on: true };
        input(&mut page, on.clone());
        page.update(Event::WriteFailed {
            scope: GLOBAL,
            failure: ClientFailure::new(FailureKind::Invalid, "no"),
        });
        assert!(!page.view().auto_resume);
        assert!(page.view().error.is_some());

        page.set_read_only(true);
        assert!(!page.view().enabled);
        assert!(input(&mut page, on).is_empty());
    }

    #[test]
    fn a_project_overrides_a_switch_and_resets_all_three() {
        let scope = SettingsScope::Project(ProjectId::new_v7());
        let mut page = page(scope);
        load(&mut page, &[], GLOBAL, &[(RESUME, json!(true))]);
        let view = page.view();
        assert!(view.auto_resume && !view.show_device_rows && !view.scope_can_reset);
        assert_eq!(view.auto_resume_info.source_label, "From All repositories");
        assert_eq!(
            input(
                &mut page,
                ThreadSettingsInput::AutoResumeChanged { on: false }
            ),
            [Effect::WriteThreadSetting {
                scope,
                key: RESUME,
                value: Some(json!(false)),
            }]
        );
        page.update(Event::Written { scope });
        load(
            &mut page,
            &[(RESUME, json!(false))],
            GLOBAL,
            &[(RESUME, json!(true))],
        );
        let view = page.view();
        assert!(!view.auto_resume && view.auto_resume_info.can_reset && view.scope_can_reset);
        assert_eq!(
            input(&mut page, ThreadSettingsInput::ResetScope),
            [Effect::ResetThreadSettings { scope }]
        );
    }

    #[test]
    fn a_default_agent_is_picked_with_its_model_and_effort() {
        let scope = SettingsScope::Project(ProjectId::new_v7());
        let mut page = page(scope);
        load(&mut page, &[], GLOBAL, &[]);
        let view = page.view();
        assert_eq!(view.agent_options[0].label, DEVICE_CHOICE);
        assert!(view.model_options.is_empty() && view.effort_options.is_empty());

        let write = |value| {
            [Effect::WriteThreadSetting {
                scope,
                key: AGENT,
                value,
            }]
        };
        let claude = json!({ "driver": "claude" });
        assert_eq!(
            input(
                &mut page,
                ThreadSettingsInput::DefaultAgentChosen {
                    id: "claude".to_owned()
                }
            ),
            write(Some(claude.clone()))
        );
        page.update(Event::Written { scope });
        load(&mut page, &[(AGENT, claude)], GLOBAL, &[]);
        let view = page.view();
        assert_eq!(view.agent_selected, "claude");
        assert!(view.model_options.len() > 1 && view.effort_options.len() > 1);
        let effort = view.effort_options[1].id.clone();
        assert_eq!(
            input(
                &mut page,
                ThreadSettingsInput::DefaultEffortChosen { id: effort.clone() }
            ),
            write(Some(json!({ "driver": "claude", "effort": effort })))
        );
    }

    #[test]
    fn a_repository_can_leave_its_projects_agent_to_the_device() {
        let scope = SettingsScope::Repository(RepositoryId::new_v7());
        let mut page = page(scope);
        let project = SettingsScope::Project(ProjectId::new_v7());
        load(
            &mut page,
            &[],
            project,
            &[(AGENT, json!({ "driver": "claude" }))],
        );
        let view = page.view();
        assert_eq!(view.agent_options[0].label, "Inherit (Claude Code)");
        assert_eq!(view.default_agent.source_label, "From its project");
        assert_eq!(
            input(
                &mut page,
                ThreadSettingsInput::DefaultAgentChosen {
                    id: DEVICE.to_owned()
                }
            ),
            [Effect::WriteThreadSetting {
                scope,
                key: AGENT,
                value: Some(Value::Null),
            }]
        );
        assert_eq!(page.view().agent_selected, DEVICE);
    }

    #[test]
    fn an_agent_that_cannot_run_is_listed_but_not_offered() {
        let scope = SettingsScope::Project(ProjectId::new_v7());
        let mut page = page(scope);
        page.set_agents(&[crate::agents::tests::status(
            "claude",
            false,
            LoginStatus::Unknown,
        )]);
        load(&mut page, &[], GLOBAL, &[]);
        let view = page.view();
        let claude = view.agent_options.iter().find(|o| o.id == "claude");
        assert!(claude.is_some_and(|o| !o.can_select && o.label.ends_with("not installed")));
        // A stored one stays selected.
        load(
            &mut page,
            &[(AGENT, json!({ "driver": "gone" }))],
            GLOBAL,
            &[],
        );
        let view = page.view();
        assert!(
            view.agent_options
                .iter()
                .any(|o| o.id == view.agent_selected)
        );
    }
}
