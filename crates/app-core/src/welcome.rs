//! The Welcome page (OT plan 01a2a1c2): what a new data folder shows until it is finished or
//! skipped, and what ⌘K and Help reopen. Four steps, none of which has to be done: the agents,
//! the first project, the command-line tools and pairing a phone.
//!
//! The page owns only where it is and what linking the tools said. The agents, the past sessions
//! and the pairing code are Settings' own (the app shows them from the same models), and adding a
//! repository is the same flow as on the Repositories screen.

use crate::add_repository::{AddActionView, AddRepositoryView};
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::settings::{SettingsPage, SettingsView};

/// A step, in the order they are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WelcomeStep {
    #[default]
    Agents,
    Projects,
    Tools,
    Phone,
}

impl WelcomeStep {
    pub const ALL: [Self; 4] = [Self::Agents, Self::Projects, Self::Tools, Self::Phone];

    const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Projects => "Projects",
            Self::Tools => "Command-line tools",
            Self::Phone => "Phone",
        }
    }

    const fn line(self) -> &'static str {
        match self {
            Self::Agents => "OpenThrottle runs the agent CLIs on this computer, on your accounts.",
            Self::Projects => {
                "Add the code you work on, and bring in the agent sessions you already have."
            }
            Self::Tools => {
                "Put ot and ot-mcp on your PATH, and give your agents OpenThrottle's tools."
            }
            Self::Phone => "Follow and steer your runs from your phone.",
        }
    }

    /// The Settings page whose model this step shows, so it loads what the step needs.
    pub(crate) const fn settings_page(self) -> Option<SettingsPage> {
        match self {
            Self::Agents => Some(SettingsPage::AgentClis),
            Self::Projects => Some(SettingsPage::Import),
            Self::Tools => None,
            Self::Phone => Some(SettingsPage::PairedDevices),
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|step| *step == self).unwrap_or(0)
    }
}

/// What the user can do on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeInput {
    /// Show it again, from ⌘K or Help.
    Open,
    /// The next step; on the last one, finish.
    Next,
    Back,
    /// A step picked in the step list.
    Show {
        step: WelcomeStep,
    },
    /// Skip setup, or finish it: the page closes and stays closed.
    Close,
    /// "Install command-line tools".
    InstallTools,
    /// "Pair a phone": turns phone access on first when it is off, then shows the code.
    PairPhone,
}

/// What linking the tools said, one text each for `ot cli install` and `ot mcp install`: what the
/// command printed, or why it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliToolsOutcome {
    pub links: Result<String, String>,
    /// `None` when registering was not tried (the links failed).
    pub agents: Option<Result<String, String>>,
}

/// The platform's way of running `ot cli install` and `ot mcp install`: the app's, since the
/// links are on the computer the app runs on, and administrator rights are asked for by it.
pub trait CliTools: Send + Sync + 'static {
    /// Blocks until both commands have ended.
    fn install(&self) -> CliToolsOutcome;
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `app.welcomeDone` was read.
    Loaded {
        done: bool,
    },
    /// It could not be read: the page stays closed, and is asked for again on the next launch.
    LoadFailed(ClientFailure),
    ToolsInstalled(CliToolsOutcome),
}

/// One entry of the step list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WelcomeStepView {
    pub step: WelcomeStep,
    pub label: String,
    pub current: bool,
}

/// The command-line tools step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WelcomeToolsView {
    /// This app can install them.
    pub available: bool,
    pub busy: bool,
    pub button_label: String,
    /// What the commands printed, one line each.
    pub lines: Vec<String>,
    pub errors: Vec<String>,
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct WelcomeView {
    pub title: String,
    pub step: WelcomeStep,
    pub steps: Vec<WelcomeStepView>,
    /// One line on the current step.
    pub line: String,
    pub can_go_back: bool,
    /// "Next", "Skip" while the step has had nothing done, "Finish" on the last.
    pub next_label: String,
    pub skip_label: String,
    /// The agents, the past sessions and pairing, as Settings shows them.
    pub settings: SettingsView,
    /// Add folder, Clone repository and New project.
    pub add_actions: Vec<AddActionView>,
    /// The add flow that is open over the page.
    pub add: Option<AddRepositoryView>,
    /// The repositories already added, by name.
    pub repositories: Vec<String>,
    pub tools: WelcomeToolsView,
}

/// What the app hands the page to draw with.
pub(crate) struct Parts {
    pub(crate) settings: SettingsView,
    pub(crate) add_actions: Vec<AddActionView>,
    pub(crate) add: Option<AddRepositoryView>,
    pub(crate) repositories: Vec<String>,
}

/// The page's model.
#[derive(Debug, Default)]
pub struct Welcome {
    /// This app shows the page (a desktop app on its own daemon).
    enabled: bool,
    tools_available: bool,
    asked: bool,
    open: bool,
    step: WelcomeStep,
    installing: bool,
    outcome: Option<CliToolsOutcome>,
    /// "Pair a phone" was pressed while phone access was off: show the code once it is on.
    pub(crate) pair_wanted: bool,
}

fn lines(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
}

impl Welcome {
    #[must_use]
    pub fn new(enabled: bool, tools_available: bool) -> Self {
        Self {
            enabled,
            tools_available,
            ..Self::default()
        }
    }

    pub(crate) const fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) const fn step(&self) -> WelcomeStep {
        self.step
    }

    /// The daemon connected: ask once whether the page was already dealt with.
    pub(crate) fn connected(&mut self) -> Vec<Effect> {
        if !self.enabled || self.asked {
            return Vec::new();
        }
        self.asked = true;
        vec![Effect::LoadWelcome]
    }

    pub(crate) fn event(&mut self, event: Event) {
        match event {
            Event::Loaded { done } => {
                if !done {
                    self.show();
                }
            }
            // Asked again when the daemon next connects.
            Event::LoadFailed(_) => self.asked = false,
            Event::ToolsInstalled(outcome) => {
                self.installing = false;
                self.outcome = Some(outcome);
            }
        }
    }

    fn show(&mut self) {
        self.open = true;
        self.step = WelcomeStep::default();
    }

    /// The page's own part of an input; pairing is the app's to do.
    pub(crate) fn input(&mut self, input: WelcomeInput) -> Vec<Effect> {
        if input == WelcomeInput::Open {
            if self.enabled {
                self.show();
            }
            return Vec::new();
        }
        if !self.open {
            return Vec::new();
        }
        match input {
            WelcomeInput::Open | WelcomeInput::PairPhone => {}
            WelcomeInput::Next => match WelcomeStep::ALL.get(self.step.index() + 1) {
                Some(step) => self.step = *step,
                None => return self.close(),
            },
            WelcomeInput::Back => {
                self.step = WelcomeStep::ALL[self.step.index().saturating_sub(1)];
            }
            WelcomeInput::Show { step } => self.step = step,
            WelcomeInput::Close => return self.close(),
            WelcomeInput::InstallTools => {
                if self.tools_available && !self.installing {
                    self.installing = true;
                    self.outcome = None;
                    return vec![Effect::InstallCliTools];
                }
            }
        }
        Vec::new()
    }

    fn close(&mut self) -> Vec<Effect> {
        self.open = false;
        self.pair_wanted = false;
        vec![Effect::MarkWelcomeDone]
    }

    pub(crate) fn view(&self, parts: Parts) -> WelcomeView {
        let installed = self
            .outcome
            .as_ref()
            .is_some_and(|outcome| outcome.links.is_ok());
        let next_label = match self.step {
            WelcomeStep::Phone => "Finish",
            WelcomeStep::Projects if parts.repositories.is_empty() => "Skip",
            WelcomeStep::Tools if !installed => "Skip",
            _ => "Next",
        };
        let (mut said, mut errors) = (Vec::new(), Vec::new());
        if let Some(outcome) = &self.outcome {
            for result in std::iter::once(&outcome.links).chain(outcome.agents.as_ref()) {
                match result {
                    Ok(text) => said.extend(lines(text)),
                    Err(text) => errors.extend(lines(text)),
                }
            }
        }
        let mut settings = parts.settings;
        for install in settings
            .agents
            .iter_mut()
            .filter_map(|a| a.install.as_mut())
        {
            // Settings' button is Refresh, below; this page's is Re-check.
            "Installed it? Choose Re-check.".clone_into(&mut install.refresh_hint);
        }
        WelcomeView {
            title: "Welcome to OpenThrottle".to_owned(),
            step: self.step,
            steps: WelcomeStep::ALL
                .into_iter()
                .map(|step| WelcomeStepView {
                    step,
                    label: step.label().to_owned(),
                    current: step == self.step,
                })
                .collect(),
            line: self.step.line().to_owned(),
            can_go_back: self.step.index() > 0,
            next_label: next_label.to_owned(),
            skip_label: "Skip setup".to_owned(),
            settings,
            add_actions: parts.add_actions,
            add: parts.add,
            repositories: parts.repositories,
            tools: WelcomeToolsView {
                available: self.tools_available,
                busy: self.installing,
                button_label: if self.installing {
                    "Installing…".to_owned()
                } else {
                    "Install command-line tools".to_owned()
                },
                lines: said,
                errors,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Welcome {
        let mut welcome = Welcome::new(true, true);
        assert_eq!(welcome.connected(), [Effect::LoadWelcome]);
        assert_eq!(welcome.connected(), [], "asked once");
        welcome.event(Event::Loaded { done: false });
        welcome
    }

    #[test]
    fn a_new_data_folder_opens_it_and_finishing_or_skipping_closes_it_for_good() {
        let mut welcome = open();
        assert!(welcome.is_open());
        assert_eq!(
            welcome.input(WelcomeInput::Close),
            [Effect::MarkWelcomeDone]
        );
        assert!(!welcome.is_open());

        let mut welcome = open();
        for step in &WelcomeStep::ALL[1..] {
            assert_eq!(welcome.input(WelcomeInput::Next), []);
            assert_eq!(welcome.step(), *step);
        }
        assert_eq!(welcome.input(WelcomeInput::Next), [Effect::MarkWelcomeDone]);
        assert!(!welcome.is_open());
    }

    #[test]
    fn a_dealt_with_page_stays_closed_until_reopened() {
        let mut welcome = Welcome::new(true, false);
        welcome.connected();
        welcome.event(Event::Loaded { done: true });
        assert!(!welcome.is_open());
        welcome.input(WelcomeInput::Open);
        assert!(welcome.is_open());
    }

    #[test]
    fn an_app_without_the_page_never_asks_or_opens() {
        let mut welcome = Welcome::new(false, false);
        assert_eq!(welcome.connected(), []);
        welcome.input(WelcomeInput::Open);
        assert!(!welcome.is_open());
    }

    #[test]
    fn installing_runs_once_at_a_time() {
        let mut welcome = open();
        assert_eq!(
            welcome.input(WelcomeInput::InstallTools),
            [Effect::InstallCliTools]
        );
        assert_eq!(welcome.input(WelcomeInput::InstallTools), []);
        welcome.event(Event::ToolsInstalled(CliToolsOutcome {
            links: Ok("linked ot".to_owned()),
            agents: Some(Err("claude said no".to_owned())),
        }));
        assert_eq!(
            welcome.input(WelcomeInput::InstallTools),
            [Effect::InstallCliTools]
        );
    }
}
