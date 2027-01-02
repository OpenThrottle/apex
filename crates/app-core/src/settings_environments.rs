//! Which machine the scoped Settings pages edit (OT plan 01a2bf4f, decision 8): this one, one
//! linked machine, or all of them at once.
//!
//! Each linked machine has a [`SettingsScreen`] of its own here, fed by that machine's otd: its
//! effects travel as [`Effect::OnEnvironment`] and the answers come back as [`Event::Of`]. So a
//! machine's pages, scopes and refusals are the ones its own app shows. With All environments
//! chosen every screen is at All repositories and gets each change the user makes; the machines'
//! global values are read beside the pages ([`GlobalSetting`]) to say where they differ (Mixed) and
//! to copy one's value to the others (Apply to all). Logins, approvals and cleanup runs are never
//! sent to another machine from here.

use ot_client::domain::{
    AgentSwitches, ScopedSetting, SettingKey, SettingsScope, WorktreeSettingField,
};
use serde_json::Value;

use crate::agent_switch_settings::{self, AgentSwitchInput};
use crate::catalog::{self, Catalog};
use crate::client::{ClientFailure, FailureKind};
use crate::common::Clock;
use crate::effect::Effect;
use crate::environment_set::State;
use crate::issue_settings::{self, IssueSettingsInput};
use crate::permission_settings::{self, PermissionSettingsInput};
use crate::setting_inspector::{
    self, SettingInspectorInput, SettingInspectorView, SettingMachinesView, parse_setting,
    setting_key_of, value_text,
};
use crate::settings::{self, SettingsPage, SettingsScreen, SettingsView};
use crate::settings_scope::ScopedPage;
use crate::source_control::{self, SourceControlInput};
use crate::thread_settings::{self, ThreadSettingsInput};
use crate::worktree_settings::{self, WorktreeInput};

/// The key of this app's own daemon.
const THIS: &str = "this";
/// The key of every environment at once.
const ALL: &str = "all";
const NOT_READY: &str = "its settings were not ready; try again";
const NO_ANSWER: &str = "it did not answer";
const TOO_OLD: &str = "its OpenThrottle is too old to know this setting";
const NO_METHOD: &str =
    "its OpenThrottle is too old for this, or its link does not have full access";
const ALL_SCOPE_NOTE: &str =
    "Projects and repositories differ on each machine: pick one environment to choose one";
const ALL_STATUS: &str = "The defaults on every environment that answers";
const ALL_ACTION_NOTE: &str = "Pick one environment first";

/// What can happen to the environments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The environment picker's choice: a [`SettingsEnvironmentOptionView::key`].
    Chosen {
        key: String,
    },
    /// The linked machines this app's own daemon has, as `(id, name)`.
    Listed(Vec<(String, String)>),
    State {
        id: String,
        state: State,
    },
    /// A linked machine's projects, repositories or name.
    Catalog {
        id: String,
        event: Box<catalog::Event>,
    },
    /// What a linked machine's otd answered.
    Of {
        id: String,
        event: Box<settings::Event>,
    },
}

/// One setting's value for all repositories on one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalSetting {
    pub setting: ScopedSetting,
    /// What it stores (`None`: nothing) and its built-in default, or why it could not be read.
    pub value: Result<(Option<Value>, Value), ClientFailure>,
}

impl GlobalSetting {
    /// The stored value, unless it is the default anyway: two machines with the same one agree.
    fn own(self) -> Option<Option<Value>> {
        let (stored, default) = self.value.ok()?;
        Some(stored.filter(|value| *value != default))
    }
}

/// One choice of the environment picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsEnvironmentOptionView {
    /// What `Intent::ChooseSettingsEnvironment` takes.
    pub key: String,
    pub label: String,
    /// "This computer", or why it does not answer.
    pub detail: Option<String>,
    pub selected: bool,
}

/// The environment choice in front of the scope bar, and what All environments adds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsEnvironmentsView {
    pub label: String,
    pub options: Vec<SettingsEnvironmentOptionView>,
    pub selected_label: String,
    /// All environments is chosen.
    pub all: bool,
    /// With all chosen: why no project or repository can be picked.
    pub scope_note: Option<String>,
    /// With all chosen: why cleanup cannot be run.
    pub action_note: Option<String>,
    /// The machines that are skipped, and those that refused the last change, each with why.
    pub notices: Vec<String>,
    /// The settings whose machines disagree, by the key their layers button opens with.
    pub mixed: Vec<String>,
    /// What a control of one of them says.
    pub mixed_label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Choice {
    #[default]
    This,
    Linked(String),
    All,
}

#[derive(Debug)]
struct Machine {
    id: String,
    name: String,
    state: State,
    catalog: Catalog,
    screen: SettingsScreen,
    /// Why it kept its value at the last change.
    refused: Option<String>,
}

impl Machine {
    fn is_online(&self) -> bool {
        self.state == State::Online
    }
}

/// The setting whose machines are compared, open from its layers button.
#[derive(Debug)]
struct Compared {
    key: String,
    label: String,
    setting: ScopedSetting,
}

/// The environments of the settings screen.
#[derive(Debug, Default)]
pub(crate) struct SettingsEnvironments {
    machines: Vec<Machine>,
    choice: Choice,
    /// Why this app's own daemon kept its value at the last change.
    refused_here: Option<String>,
    compared: Option<Compared>,
    /// What each machine's screen is made with.
    read_only: Option<String>,
    clock: Option<Clock>,
    utc_offset: i32,
}

/// The scoped page `page` is, when it is one.
const fn scoped(page: SettingsPage) -> Option<ScopedPage> {
    match page {
        SettingsPage::Worktrees => Some(ScopedPage::Worktrees),
        SettingsPage::SourceControl => Some(ScopedPage::SourceControl),
        SettingsPage::Issues => Some(ScopedPage::Issues),
        SettingsPage::Permissions => Some(ScopedPage::Permissions),
        SettingsPage::Threads => Some(ScopedPage::Threads),
        SettingsPage::AgentClis => Some(ScopedPage::Agents),
        _ => None,
    }
}

/// The settings of a page that have a value for all repositories.
fn global_settings(page: ScopedPage) -> Vec<ScopedSetting> {
    if page == ScopedPage::Worktrees {
        return WorktreeSettingField::ALL
            .into_iter()
            .map(ScopedSetting::Worktree)
            .chain([
                ScopedSetting::Key(SettingKey::RepositoriesLocation),
                ScopedSetting::Key(SettingKey::ChatDefaultThreadMode),
            ])
            .collect();
    }
    SettingKey::ALL
        .into_iter()
        .filter(|key| page.has_key(*key) && !key.never_global() && !key.repository_only())
        .map(ScopedSetting::Key)
        .collect()
}

/// What the user did on a scoped page, as opposed to an answer.
const fn is_input(event: &settings::Event) -> bool {
    matches!(
        event,
        settings::Event::Worktrees(worktree_settings::Event::Input(_))
            | settings::Event::SourceControl(source_control::Event::Input(_))
            | settings::Event::Issues(issue_settings::Event::Input(_))
            | settings::Event::Permissions(permission_settings::Event::Input(_))
            | settings::Event::Threads(thread_settings::Event::Input(_))
            | settings::Event::AgentSwitches(agent_switch_settings::Event::Input(_))
            | settings::Event::Inspector(setting_inspector::Event::Input(_))
    )
}

/// What only a client on the machine itself may do: logins, approvals of commands, Reset all.
const fn is_local_only(event: &settings::Event) -> bool {
    matches!(
        event,
        settings::Event::Worktrees(worktree_settings::Event::Input(
            WorktreeInput::ApproveCommand { .. } | WorktreeInput::RevokeCommand { .. }
        )) | settings::Event::SourceControl(source_control::Event::Input(
            SourceControlInput::CredentialSubmitted { .. }
                | SourceControlInput::CredentialCleared { .. }
        )) | settings::Event::Issues(issue_settings::Event::Input(
            IssueSettingsInput::CredentialSubmitted { .. }
                | IssueSettingsInput::CredentialCleared { .. }
        )) | settings::Event::Inspector(setting_inspector::Event::Input(
            SettingInspectorInput::ResetAll
                | SettingInspectorInput::CancelReset
                | SettingInspectorInput::ConfirmReset
        ))
    )
}

/// What is done on one machine at a time: a cleanup, and a repository's rules.
const fn is_action(event: &settings::Event) -> bool {
    matches!(
        event,
        settings::Event::Worktrees(worktree_settings::Event::Input(
            WorktreeInput::PreviewCleanup
                | WorktreeInput::DismissPreview
                | WorktreeInput::CleanUpNow
                | WorktreeInput::LoadMoreCleanupLog
                | WorktreeInput::ScopeChanged { .. }
        )) | settings::Event::SourceControl(source_control::Event::Input(
            SourceControlInput::ScopeChanged { .. }
        )) | settings::Event::Issues(issue_settings::Event::Input(
            IssueSettingsInput::ScopeChanged { .. }
        )) | settings::Event::Permissions(permission_settings::Event::Input(
            PermissionSettingsInput::RevokeRule { .. }
                | PermissionSettingsInput::ScopeChanged { .. }
        ))
    )
}

/// An input that changes no setting: every machine may miss it without a word.
const fn changes_nothing(event: &settings::Event) -> bool {
    matches!(
        event,
        settings::Event::Worktrees(worktree_settings::Event::Input(
            WorktreeInput::ToggleAdvanced { .. }
        )) | settings::Event::SourceControl(source_control::Event::Input(
            SourceControlInput::Open | SourceControlInput::Refresh
        )) | settings::Event::Issues(issue_settings::Event::Input(
            IssueSettingsInput::Open | IssueSettingsInput::Refresh
        )) | settings::Event::Permissions(permission_settings::Event::Input(
            PermissionSettingsInput::Open
        )) | settings::Event::Threads(thread_settings::Event::Input(ThreadSettingsInput::Open))
            | settings::Event::AgentSwitches(agent_switch_settings::Event::Input(
                AgentSwitchInput::Open
            ))
    )
}

/// How a change went, when `event` answers one.
fn outcome(event: &settings::Event) -> Option<Result<(), String>> {
    use settings::Event as E;
    let failure = match event {
        E::Worktrees(worktree_settings::Event::Saved { .. })
        | E::SourceControl(source_control::Event::Written { .. })
        | E::Issues(issue_settings::Event::Written { .. })
        | E::Permissions(permission_settings::Event::Written { .. })
        | E::Threads(thread_settings::Event::Written { .. })
        | E::AgentSwitches(agent_switch_settings::Event::Written { .. })
        | E::GlobalSettingWritten { result: Ok(()), .. } => return Some(Ok(())),
        E::Worktrees(worktree_settings::Event::Failed { failure, .. })
        | E::SourceControl(source_control::Event::WriteFailed { failure, .. })
        | E::Issues(issue_settings::Event::WriteFailed { failure, .. })
        | E::Permissions(permission_settings::Event::WriteFailed { failure, .. })
        | E::Threads(thread_settings::Event::WriteFailed { failure, .. })
        | E::AgentSwitches(agent_switch_settings::Event::WriteFailed { failure, .. })
        | E::GlobalSettingWritten {
            result: Err(failure),
            ..
        } => failure,
        _ => return None,
    };
    Some(Err(why(failure)))
}

fn why(failure: &ClientFailure) -> String {
    if failure.kind == FailureKind::Unreachable {
        return NO_ANSWER.to_owned();
    }
    in_words(&failure.message)
}

/// An older otd's answer to a method or a setting it does not have.
fn in_words(message: &str) -> String {
    if message.contains("Method not found") {
        // A link without `admin` is not even offered the write.
        NO_METHOD.to_owned()
    } else if message.contains("unknown setting") || message.contains("unknown variant") {
        TOO_OLD.to_owned()
    } else {
        message.trim_end_matches('.').to_owned()
    }
}

/// `effects` of machine `id`'s screen, sent to its otd. What belongs to this app's composer or
/// cache is left out.
fn on(id: &str, effects: Vec<Effect>) -> Vec<Effect> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Toast(_) => Some(effect),
            Effect::LoadNewThreadDefaults | Effect::Persist => None,
            effect => Some(Effect::OnEnvironment {
                id: id.to_owned(),
                effect: Box::new(effect),
            }),
        })
        .collect()
}

fn load_globals(page: SettingsPage) -> Option<Effect> {
    scoped(page).map(|page| Effect::LoadGlobalSettings {
        settings: global_settings(page),
    })
}

impl SettingsScreen {
    /// The linked machines a paired app holds a token for; one on otd's own machine learns them
    /// from [`Event::Listed`].
    pub(crate) fn set_linked_environments(&mut self, linked: Vec<(String, String)>) {
        self.environments.read_only = self.read_only_reason();
        self.list(linked);
    }

    pub(crate) fn set_environments_clock(&mut self, clock: Clock) {
        self.environments.clock = Some(clock);
    }

    pub(crate) fn set_environments_utc_offset(&mut self, seconds: i32) {
        self.environments.utc_offset = seconds;
        for machine in &mut self.environments.machines {
            machine.screen.set_utc_offset(seconds);
        }
    }

    /// Anything that happens to the screen. A change on a scoped page goes to the chosen
    /// environment; everything else is this app's own daemon's.
    pub fn update(&mut self, event: settings::Event) -> Vec<Effect> {
        let page = self.page();
        match event {
            settings::Event::Environments(event) => self.environments_event(event),
            event if is_input(&event) && scoped(page).is_some() => {
                match self.environments.choice.clone() {
                    Choice::This => self.update_here(event),
                    Choice::Linked(id) => {
                        let Some(machine) = self.environments.machine(&id) else {
                            return Vec::new();
                        };
                        if is_local_only(&event) {
                            return Vec::new();
                        }
                        on(&id, machine.screen.update_here(event))
                    }
                    Choice::All => self.input_everywhere(event),
                }
            }
            event @ (settings::Event::Opened { .. }
            | settings::Event::Refresh
            | settings::Event::Left) => {
                self.environments.compared = None;
                self.environments.forget_refusals();
                let left = event == settings::Event::Left;
                let mut effects = self.update_here(event.clone());
                let page = self.page();
                if !left && scoped(page).is_none() {
                    return effects;
                }
                if !left && self.lists_machines() {
                    effects.push(Effect::ConnectSettingsEnvironments);
                }
                // A machine that was not chosen meanwhile learns the page too.
                let event = if left {
                    event
                } else {
                    settings::Event::Opened { page }
                };
                effects.extend(self.on_chosen(&event));
                effects
            }
            event => {
                let outcome = outcome(&event);
                let mut effects = self.update_here(event);
                if let Some(outcome) = outcome
                    && self.environments.choice == Choice::All
                {
                    if let Err(why) = outcome {
                        self.environments.refused_here = Some(why);
                    }
                    effects.extend(load_globals(page));
                }
                effects
            }
        }
    }

    /// Every linked machine as `(id, name, state)`.
    pub(crate) fn linked_machines(&self) -> Vec<(String, String, State)> {
        let machines = self.environments.machines.iter();
        machines
            .map(|machine| {
                (
                    machine.id.clone(),
                    machine.name.clone(),
                    machine.state.clone(),
                )
            })
            .collect()
    }

    /// Whether no agent's usage history may be read on the linked machine `id`, as far as it said.
    pub(crate) fn linked_history_off(&self, id: &str) -> bool {
        let machine = self.environments.machines.iter().find(|m| m.id == id);
        machine
            .and_then(|m| m.screen.usage_consent().history_switches().off(None))
            .is_some_and(|off| off.all)
    }

    /// Whether this app asks its own daemon which machines it is linked to.
    pub(crate) fn lists_machines(&self) -> bool {
        self.is_online() && !self.is_remote()
    }

    /// `event` (a page opening, or Settings going away) on each chosen linked machine that
    /// answers, and with all chosen the read of the values they are compared by.
    fn on_chosen(&mut self, event: &settings::Event) -> Vec<Effect> {
        let page = self.page();
        let opened = matches!(event, settings::Event::Opened { .. });
        let all = self.environments.choice == Choice::All;
        let mut effects = Vec::new();
        if all && opened && self.is_online() {
            effects.extend(load_globals(page));
        }
        let choice = self.environments.choice.clone();
        for machine in &mut self.environments.machines {
            let chosen = match &choice {
                Choice::This => false,
                Choice::Linked(id) => *id == machine.id,
                Choice::All => true,
            };
            if chosen {
                effects.extend(on(&machine.id, machine.screen.update_here(event.clone())));
                if all && opened && machine.is_online() {
                    effects.extend(on(&machine.id, load_globals(page).into_iter().collect()));
                }
            }
        }
        effects
    }

    /// A change with All environments chosen: each machine that answers makes it as if it were made
    /// there, and says so when it cannot.
    fn input_everywhere(&mut self, event: settings::Event) -> Vec<Effect> {
        if let settings::Event::Inspector(setting_inspector::Event::Input(input)) = event {
            return self.compare(input);
        }
        if is_local_only(&event) || is_action(&event) {
            return Vec::new();
        }
        // Each machine remembers its own last day count: send the one on screen.
        let days = self.worktree_days();
        let elsewhere = match &event {
            settings::Event::Worktrees(worktree_settings::Event::Input(
                WorktreeInput::InactiveToggled { on: true },
            )) => settings::Event::Worktrees(worktree_settings::Event::Input(
                WorktreeInput::InactiveDaysCommitted { days },
            )),
            _ => event.clone(),
        };
        let quiet = changes_nothing(&event);
        if !quiet {
            self.environments.forget_refusals();
        }
        let mut effects = Vec::new();
        if quiet || self.is_ready() {
            effects.extend(self.update_here(event));
        } else if self.is_online() {
            self.environments.refused_here = Some(self.not_ready());
        }
        for machine in &mut self.environments.machines {
            if !machine.is_online() {
                continue;
            }
            if quiet || machine.screen.is_ready() {
                let sent = machine.screen.update_here(elsewhere.clone());
                effects.extend(on(&machine.id, sent));
            } else {
                machine.refused = Some(machine.screen.not_ready());
            }
        }
        effects
    }

    /// Whether the page on show can be changed now.
    fn is_ready(&self) -> bool {
        match scoped(self.page()) {
            Some(ScopedPage::Worktrees) => self.worktrees_view().can_change,
            Some(ScopedPage::SourceControl) => self.source_control_view().can_change,
            Some(ScopedPage::Issues) => self.issues_view().can_change,
            Some(ScopedPage::Permissions) => self.permissions_page_view().default_access.enabled,
            Some(ScopedPage::Threads) => self.threads_view().enabled,
            Some(ScopedPage::Agents) => self.agent_switches_view().enabled,
            None => false,
        }
    }

    /// Why it cannot: the page could not be read, or is still being read or written.
    fn not_ready(&self) -> String {
        let error = match scoped(self.page()) {
            Some(ScopedPage::Worktrees) => self.worktrees_view().error,
            Some(ScopedPage::SourceControl) => self.source_control_view().error,
            Some(ScopedPage::Issues) => self.issues_view().error,
            Some(ScopedPage::Permissions) => self.permissions_page_view().error,
            Some(ScopedPage::Threads) => self.threads_view().error,
            Some(ScopedPage::Agents) => self.agent_switches_view().error,
            None => None,
        };
        error.map_or_else(|| NOT_READY.to_owned(), |message| in_words(&message))
    }

    /// The inspector with All environments chosen: who has which value.
    fn compare(&mut self, input: SettingInspectorInput) -> Vec<Effect> {
        match input {
            SettingInspectorInput::Open { key, label } => {
                let Some(setting) = parse_setting(&key) else {
                    return Vec::new();
                };
                // One agent's switch is read with all of them.
                let read = match &setting {
                    ScopedSetting::Agent(_) => ScopedSetting::Key(SettingKey::AgentsEnabled),
                    other => other.clone(),
                };
                self.environments.compared = Some(Compared {
                    key,
                    label,
                    setting,
                });
                let mut effects = Vec::new();
                let load = || Effect::LoadGlobalSettings {
                    settings: vec![read.clone()],
                };
                if self.is_online() {
                    effects.push(load());
                }
                for machine in &self.environments.machines {
                    if machine.is_online() {
                        effects.extend(on(&machine.id, vec![load()]));
                    }
                }
                effects
            }
            SettingInspectorInput::Close => {
                self.environments.compared = None;
                Vec::new()
            }
            SettingInspectorInput::ApplyToAll { environment } => self.apply_to_all(&environment),
            SettingInspectorInput::ResetAll
            | SettingInspectorInput::CancelReset
            | SettingInspectorInput::ConfirmReset => Vec::new(),
        }
    }

    /// Copy `environment`'s value of the compared setting to every other machine that answers.
    fn apply_to_all(&mut self, environment: &str) -> Vec<Effect> {
        let Some(setting) = self
            .environments
            .compared
            .as_ref()
            .map(|c| c.setting.clone())
        else {
            return Vec::new();
        };
        if self.is_remote() {
            return Vec::new();
        }
        let source = if environment == THIS {
            self.global(&setting)
        } else {
            let machine = self.environments.machine(environment);
            machine.and_then(|m| m.screen.global(&setting))
        };
        let Some(value) = source.and_then(GlobalSetting::own) else {
            return Vec::new();
        };
        let differs = |screen: &Self| {
            screen
                .global(&setting)
                .and_then(GlobalSetting::own)
                .as_ref()
                != Some(&value)
        };
        let write = || Effect::WriteGlobalSetting {
            setting: setting.clone(),
            value: value.clone(),
        };
        self.environments.forget_refusals();
        let mut effects = Vec::new();
        if environment != THIS && self.is_online() && differs(self) {
            effects.push(write());
        }
        for machine in &self.environments.machines {
            if machine.id != environment && machine.is_online() && differs(&machine.screen) {
                effects.extend(on(&machine.id, vec![write()]));
            }
        }
        effects
    }

    /// The scope bar's choice, on the chosen environment: none with all of them chosen.
    pub(crate) fn choose_scope(&mut self, key: &str) -> Vec<Effect> {
        match self.environments.choice.clone() {
            Choice::This => self.choose_scope_here(key),
            Choice::Linked(id) => {
                let Some(machine) = self.environments.machine(&id) else {
                    return Vec::new();
                };
                on(&id, machine.screen.choose_scope_here(key))
            }
            Choice::All => Vec::new(),
        }
    }

    /// The scoped pages will show `scope` of this app's own daemon when one next opens.
    pub(crate) fn show_scope(&mut self, scope: SettingsScope) {
        self.environments.choice = Choice::This;
        self.show_scope_here(scope);
    }

    fn list(&mut self, linked: Vec<(String, String)>) {
        let read_only = self.environments.read_only.clone();
        let env = &mut self.environments;
        let mut old = std::mem::take(&mut env.machines);
        for (id, name) in linked {
            let at = old.iter().position(|machine| machine.id == id);
            env.machines.push(match at {
                Some(at) => Machine {
                    name,
                    ..old.swap_remove(at)
                },
                None => {
                    let mut screen = Self::new(String::new(), None);
                    screen.set_pairing_unavailable(read_only.clone());
                    screen.set_utc_offset(env.utc_offset);
                    if let Some(clock) = &env.clock {
                        screen.set_worktrees_clock(clock.clone());
                    }
                    Machine {
                        id,
                        name,
                        state: State::Connecting,
                        catalog: Catalog::default(),
                        screen,
                        refused: None,
                    }
                }
            });
        }
        let gone = match &env.choice {
            Choice::This => false,
            Choice::Linked(id) => !env.machines.iter().any(|machine| machine.id == *id),
            Choice::All => env.machines.is_empty(),
        };
        if gone {
            env.choice = Choice::This;
            env.compared = None;
        }
    }

    fn environments_event(&mut self, event: Event) -> Vec<Effect> {
        let page = self.page();
        let showing = self.is_showing() && scoped(page).is_some();
        match event {
            Event::Chosen { key } => {
                let choice = match key.as_str() {
                    THIS => Choice::This,
                    ALL if !self.environments.machines.is_empty() => Choice::All,
                    id if self.environments.machine(id).is_some() => Choice::Linked(id.to_owned()),
                    _ => return Vec::new(),
                };
                if choice == self.environments.choice {
                    return Vec::new();
                }
                self.environments.choice = choice;
                self.environments.compared = None;
                self.environments.forget_refusals();
                if self.environments.choice == Choice::All {
                    self.show_scope_here(SettingsScope::Global);
                    for machine in &mut self.environments.machines {
                        machine.screen.show_scope_here(SettingsScope::Global);
                    }
                }
                if !showing {
                    return Vec::new();
                }
                let opened = settings::Event::Opened { page };
                let mut effects = if matches!(self.environments.choice, Choice::Linked(_)) {
                    Vec::new()
                } else {
                    self.update_here(opened.clone())
                };
                // One that did not answer is tried again.
                if self.lists_machines()
                    && self.environments.machines.iter().any(|m| !m.is_online())
                {
                    effects.push(Effect::ConnectSettingsEnvironments);
                }
                effects.extend(self.on_chosen(&opened));
                effects
            }
            Event::Listed(linked) => {
                let chosen = self.environments.choice.clone();
                self.list(linked);
                // The chosen machine was unlinked: this one's page comes back, read again.
                if showing && chosen != self.environments.choice {
                    self.update_here(settings::Event::Opened { page })
                } else {
                    Vec::new()
                }
            }
            Event::State { id, state } => {
                let choice = self.environments.choice.clone();
                let Some(machine) = self.environments.machine(&id) else {
                    return Vec::new();
                };
                if machine.state == state {
                    return Vec::new();
                }
                let online = state == State::Online;
                machine.state = state;
                machine.screen.set_online(online);
                if !online {
                    machine.catalog.mark_stale();
                    return Vec::new();
                }
                let mut effects = on(&id, vec![Effect::LoadCatalog]);
                let all = choice == Choice::All;
                if showing && (all || choice == Choice::Linked(id.clone())) {
                    let opened = settings::Event::Opened { page };
                    effects.extend(on(&id, machine.screen.update_here(opened)));
                    if all {
                        effects.extend(on(&id, load_globals(page).into_iter().collect()));
                    }
                }
                effects
            }
            Event::Catalog { id, event } => {
                let Some(machine) = self.environments.machine(&id) else {
                    return Vec::new();
                };
                machine.catalog.update(*event);
                on(&id, machine.screen.set_catalog(&machine.catalog))
            }
            Event::Of { id, event } => {
                let all = self.environments.choice == Choice::All;
                let Some(machine) = self.environments.machine(&id) else {
                    return Vec::new();
                };
                let outcome = outcome(&event);
                let mut effects = machine.screen.update_here(*event);
                if let Some(outcome) = outcome
                    && all
                {
                    if let Err(why) = outcome {
                        machine.refused = Some(why);
                    }
                    effects.extend(load_globals(page));
                }
                on(&id, effects)
            }
        }
    }

    /// Put the chosen environment's pages on `view`, and the environment choice.
    pub(crate) fn show_environments(&self, view: &mut SettingsView) {
        let env = &self.environments;
        if env.machines.is_empty() {
            return;
        }
        let mut notices = Vec::new();
        match &env.choice {
            Choice::This => {}
            Choice::Linked(id) => {
                let Some(machine) = env.machines.iter().find(|m| m.id == *id) else {
                    return;
                };
                let shown = machine
                    .screen
                    .view(("", crate::common::Tone::Neutral, None));
                view.worktrees = shown.worktrees;
                view.source_control = shown.source_control;
                view.issues = shown.issues;
                view.thread_permissions = shown.thread_permissions;
                view.threads = shown.threads;
                view.agent_switches = shown.agent_switches;
                view.inspector = shown.inspector;
                // Those rows are this device's, whatever machine the settings above are on.
                view.threads.show_device_rows = false;
                view.agent_switches.show_machine_cards = false;
                lock_local(
                    view,
                    &format!("Only OpenThrottle on {} can change this", machine.name),
                );
                if let Some(notice) = offline_notice(&machine.name, &machine.state, false) {
                    notices.push(notice);
                }
            }
            Choice::All => {
                view.threads.show_device_rows = false;
                view.agent_switches.show_machine_cards = false;
                view.inspector = self.compared_view();
                lock_local(view, ALL_ACTION_NOTE);
                for status in [
                    &mut view.worktrees.scope_status,
                    &mut view.source_control.scope_status,
                    &mut view.issues.scope_status,
                    &mut view.thread_permissions.scope_status,
                    &mut view.threads.scope_status,
                    &mut view.agent_switches.scope_status,
                ] {
                    ALL_STATUS.clone_into(status);
                }
                view.worktrees.preview.can_run = false;
                view.worktrees.clean_now.can_run = false;
                let log = &mut view.worktrees.cleanup_log;
                log.rows.clear();
                log.can_load_more = false;
                log.loading = false;
                log.error = None;
                "Pick one environment to see what its cleanup did."
                    .clone_into(&mut log.empty_label);
                let this = self.own_name();
                if !self.is_online() {
                    notices.push(format!(
                        "{this} is offline, so it is skipped and keeps its values."
                    ));
                }
                for machine in &env.machines {
                    notices.extend(offline_notice(&machine.name, &machine.state, true));
                }
                let refused = env.refused_here.iter().map(|why| (&this, why));
                let there = env
                    .machines
                    .iter()
                    .filter_map(|m| m.refused.as_ref().map(|why| (&m.name, why)));
                for (name, why) in refused.chain(there) {
                    notices.push(format!("{name} kept its value: {why}."));
                }
            }
        }
        view.environments = Some(self.environments_view(notices));
    }

    /// This app's own daemon, as every device shows it.
    fn own_name(&self) -> String {
        self.environment_name()
            .unwrap_or("This computer")
            .to_owned()
    }

    fn environments_view(&self, notices: Vec<String>) -> SettingsEnvironmentsView {
        let env = &self.environments;
        let all = env.choice == Choice::All;
        let mut options = vec![SettingsEnvironmentOptionView {
            key: THIS.to_owned(),
            label: self.own_name(),
            detail: self
                .environment_name()
                .is_some()
                .then(|| "This computer".to_owned()),
            selected: env.choice == Choice::This,
        }];
        options.extend(
            env.machines
                .iter()
                .map(|machine| SettingsEnvironmentOptionView {
                    key: machine.id.clone(),
                    label: machine.name.clone(),
                    detail: match &machine.state {
                        State::Online => None,
                        State::Connecting => Some("Connecting…".to_owned()),
                        State::Offline(_) => Some("Offline".to_owned()),
                    },
                    selected: env.choice == Choice::Linked(machine.id.clone()),
                }),
        );
        options.push(SettingsEnvironmentOptionView {
            key: ALL.to_owned(),
            label: "All environments".to_owned(),
            detail: None,
            selected: all,
        });
        let selected = options.iter().find(|option| option.selected);
        SettingsEnvironmentsView {
            label: "Environment".to_owned(),
            selected_label: selected.map(|o| o.label.clone()).unwrap_or_default(),
            options,
            all,
            scope_note: all.then(|| ALL_SCOPE_NOTE.to_owned()),
            action_note: all.then(|| ALL_ACTION_NOTE.to_owned()),
            notices,
            mixed: if all { self.mixed() } else { Vec::new() },
            mixed_label: "Mixed".to_owned(),
        }
    }

    /// Every machine that answers, this one first: its id, name and screen.
    fn answering(&self) -> impl Iterator<Item = (&str, String, &Self)> {
        let this = self.is_online().then(|| (THIS, self.own_name(), self));
        let linked = self.environments.machines.iter();
        this.into_iter().chain(
            linked
                .filter(|machine| machine.is_online())
                .map(|machine| (machine.id.as_str(), machine.name.clone(), &machine.screen)),
        )
    }

    /// The settings of the page on show whose machines disagree.
    fn mixed(&self) -> Vec<String> {
        let settings = scoped(self.page()).map_or_else(Vec::new, global_settings);
        settings
            .into_iter()
            .flat_map(|setting| match setting {
                ScopedSetting::Key(SettingKey::AgentsEnabled) => self.switched_agents(),
                other => vec![other],
            })
            .filter(|setting| {
                let mut values = self
                    .answering()
                    .filter_map(|(_, _, screen)| screen.global(setting)?.own());
                let first = values.next();
                values.any(|value| Some(&value) != first.as_ref())
            })
            .map(|setting| setting_key_of(&setting))
            .collect()
    }

    /// Every agent some machine that answers switches: each has a control of its own.
    fn switched_agents(&self) -> Vec<ScopedSetting> {
        let all = ScopedSetting::Key(SettingKey::AgentsEnabled);
        let mut drivers: Vec<String> = self
            .answering()
            .filter_map(|(_, _, screen)| screen.global(&all)?.own()?)
            .flat_map(|value| AgentSwitches::from_value(&value).0.into_keys())
            .collect();
        drivers.sort();
        drivers.dedup();
        drivers.into_iter().map(ScopedSetting::Agent).collect()
    }

    /// The inspector's popover with All environments chosen: the machines by value.
    fn compared_view(&self) -> Option<SettingInspectorView> {
        let compared = self.environments.compared.as_ref()?;
        let mut groups: Vec<(Option<Value>, SettingMachinesView)> = Vec::new();
        let (mut skipped, mut loading) = (Vec::new(), false);
        for (id, name, screen) in self.answering() {
            let Some(global) = screen.global(&compared.setting) else {
                loading = true;
                continue;
            };
            let default = match &global.value {
                Ok((_, default)) => default.clone(),
                Err(failure) => {
                    skipped.push(format!("{name}: {}", why(failure)));
                    continue;
                }
            };
            let own = global.own().flatten();
            if let Some((_, group)) = groups.iter_mut().find(|(value, _)| *value == own) {
                group.names = format!("{}, {name}", group.names);
                continue;
            }
            let text = value_text(&compared.setting, own.as_ref().unwrap_or(&default), &[]);
            let value = if own.is_none() {
                format!("{text} (default)")
            } else {
                text
            };
            groups.push((
                own,
                SettingMachinesView {
                    environment: id.to_owned(),
                    value,
                    names: name,
                    can_apply: false,
                },
            ));
        }
        let env = &self.environments;
        for machine in env.machines.iter().filter(|m| !m.is_online()) {
            skipped.push(format!("{}: offline, keeps its value", machine.name));
        }
        let can_apply = groups.len() > 1 && !self.is_remote();
        let mut view = SettingInspectorView::of_machines(&compared.key, &compared.label);
        view.loading = loading && groups.is_empty();
        view.machines = groups
            .into_iter()
            .map(|(_, group)| SettingMachinesView { can_apply, ..group })
            .collect();
        view.skipped = skipped;
        Some(view)
    }
}

impl SettingsEnvironments {
    fn machine(&mut self, id: &str) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|machine| machine.id == id)
    }

    fn forget_refusals(&mut self) {
        self.refused_here = None;
        for machine in &mut self.machines {
            machine.refused = None;
        }
    }
}

/// `skipped`: the machine is one of all of them, and a change passes it by.
fn offline_notice(name: &str, state: &State, skipped: bool) -> Option<String> {
    let what = match state {
        State::Online => return None,
        State::Connecting => return Some(format!("Connecting to {name}…")),
        State::Offline(why) if skipped => {
            tracing::debug!(machine = name, why, "skipped in Settings");
            format!("{name} is offline, so it is skipped and keeps its values.")
        }
        State::Offline(why) => format!("{name} is offline: {}.", why.trim_end_matches('.')),
    };
    Some(what)
}

/// Turn off what only a client on the machine itself may change, with why.
fn lock_local(view: &mut SettingsView, why: &str) {
    for forge in &mut view.source_control.forges {
        if let Some(login) = &mut forge.credential {
            login.can_edit = false;
            login.can_clear = false;
            login.help = format!("{why}.");
        }
    }
    let linear = view
        .issues
        .linear
        .as_mut()
        .map(|linear| &mut linear.api_key);
    let jira = view
        .issues
        .jira
        .as_mut()
        .and_then(|jira| jira.login.as_mut());
    for login in linear.into_iter().chain(jira) {
        login.can_edit = false;
        login.can_clear = false;
        login.help = format!("{why}.");
    }
    for row in view.worktrees.commands.iter_mut().flat_map(|c| &mut c.rows) {
        row.can_approve = false;
        row.can_revoke = false;
        row.disabled_reason = Some(why.to_owned());
    }
    if let Some(inspector) = &mut view.inspector {
        inspector.can_reset = false;
        inspector.confirm = None;
        inspector.reset_disabled_reason = Some(why.to_owned());
    }
}
