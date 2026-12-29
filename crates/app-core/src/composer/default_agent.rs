//! The agent a new thread starts on where its first repository has a default one
//! (`chat.defaultAgent`, its own or its project's; OT plan 01a2bf4f, decision 7).
//!
//! In order: what the user picked for this draft, the repository's default, the device's own
//! choice ("Use this for new threads", else the agent picked last). A pick is kept when the
//! repository changes. A default this computer cannot run gives way to the device's choice, with
//! a line saying why. A default is never remembered as the device's choice.

use ot_client::domain::{DefaultAgent, RepositoryAgentDefault};

use super::ComposerScreen;
use crate::agents;
use crate::chat_prefs::{DriverPrefs, ModelChoice};
use crate::session_commands::driver_label;

impl ComposerScreen {
    /// Set a new thread's agent where a default applies, or put the device's choice back where one
    /// no longer does. The folders stay: only the agent, model, effort and access follow.
    pub(super) fn sync_agent(&mut self) {
        if self.chat_id.is_some() {
            self.agent_from = None;
            self.agent_fallback = None;
            return;
        }
        // What the agents offer is not known yet, or the message is on its way.
        if !self.setup_loaded || self.sending.is_some() {
            return;
        }
        let picked = self.new_agent.contains_key(&self.new_slot());
        let wanted = (!picked)
            .then(|| self.start_repository())
            .flatten()
            .and_then(|repository| self.agent_defaults.of(repository))
            .cloned();
        self.agent_fallback = wanted
            .as_ref()
            .and_then(|default| self.unusable_default(default));
        let wanted = wanted.filter(|_| self.agent_fallback.is_none());
        if wanted == self.agent_from {
            return;
        }
        let was_default = std::mem::replace(&mut self.agent_from, wanted.clone()).is_some();
        match wanted {
            Some(RepositoryAgentDefault { agent, .. }) => {
                self.start_on(agent.driver, agent.model, agent.effort);
            }
            None if was_default && !picked => {
                let driver = self.default_driver();
                let (model, effort) = self.device_model(&driver);
                self.start_on(driver, model, effort);
            }
            None => {}
        }
    }

    fn start_on(&mut self, driver: String, model: Option<String>, effort: Option<String>) {
        let prefs = self
            .prefs
            .driver(&driver)
            .cloned()
            .unwrap_or_else(|| DriverPrefs::new(&driver));
        self.driver = driver;
        self.model = model;
        self.effort = effort;
        self.remember = prefs.remember_access;
        // The agent's own remembered mode, as when it is picked by hand, but never above a lower one
        // the user picked for this draft.
        self.access = match self.new_access.get(&self.new_slot()) {
            Some(picked) if picked.rank() < prefs.access.rank() => *picked,
            _ => prefs.access,
        };
        self.normalize();
        if self.browser_unsupported() {
            self.browser = false;
        }
    }

    /// The model and effort this device starts new threads of `driver` on.
    pub(super) fn device_model(&self, driver: &str) -> (Option<String>, Option<String>) {
        // "Use this for new threads" wins over the driver's last model and effort.
        if let Some(default) = &self.prefs.new_thread_default
            && default.driver == driver
        {
            return (default.model.clone(), default.effort.clone());
        }
        self.prefs
            .driver(driver)
            .map(|prefs| (prefs.model.clone(), prefs.effort.clone()))
            .unwrap_or_default()
    }

    /// The driver whose remembered folders a new thread starts in and whose are saved: a default
    /// agent moves neither.
    pub(super) fn folders_driver(&self) -> &str {
        let known = |id: &str| self.capabilities.iter().any(|c| c.id == id);
        if self.chat_id.is_none() && known(&self.folders_of) {
            &self.folders_of
        } else {
            &self.driver
        }
    }

    /// Why a default agent cannot run: it is off in the repository, or its CLI cannot run. The
    /// line it goes in says what starts instead, so it does not say what to do.
    fn default_block(&self, default: &RepositoryAgentDefault) -> Option<String> {
        let driver = &default.agent.driver;
        match self.agents_off.of(&[default.repository_id], driver) {
            Some(off) => {
                let caps = self.capabilities.iter().find(|c| c.id == *driver);
                let name = caps.map_or_else(|| driver_label(driver), |c| c.name.as_str());
                Some(off.reason(name))
            }
            None => agents::unusable_reason(&self.agents, driver),
        }
    }

    /// Why a default agent cannot start the thread, in a line that also says what does.
    fn unusable_default(&self, default: &RepositoryAgentDefault) -> Option<String> {
        let DefaultAgent { driver, model, .. } = &default.agent;
        let whose = if default.from_project {
            "this repository's project"
        } else {
            "this repository"
        };
        let caps = self.capabilities.iter().find(|c| c.id == *driver);
        let name = caps.map_or_else(|| driver_label(driver), |c| c.name.as_str());
        let why = match caps {
            None => format!("{name} is not available on this computer"),
            Some(caps) => match (self.default_block(default), model) {
                (Some(reason), _) => reason,
                (None, Some(model))
                    if !caps.models.iter().any(|m| m.id == *model && !m.removed) =>
                {
                    format!("{name} no longer lists the model {model}")
                }
                (None, _) => return None,
            },
        };
        let device = self.default_driver();
        let device = self
            .capabilities
            .iter()
            .find(|c| c.id == device)
            .map_or_else(|| driver_label(&device), |c| c.name.as_str());
        Some(format!(
            "This thread starts on this device's choice, {device}, not the default agent for \
             {whose}: {why}"
        ))
    }

    /// Where a new thread's agent came from, when a default chose it.
    pub(super) fn agent_note(&self) -> Option<String> {
        self.agent_from.as_ref().map(|default| {
            if default.from_project {
                "Default for this repository's project"
            } else {
                "Default for this repository"
            }
            .to_owned()
        })
    }

    /// The user picked the agent, model or effort of the thread being written.
    pub(super) fn note_agent_pick(&mut self) {
        if self.chat_id.is_none() {
            self.new_agent.insert(
                self.new_slot(),
                ModelChoice {
                    driver: self.driver.clone(),
                    model: self.model.clone(),
                    effort: self.effort.clone(),
                },
            );
        }
    }

    /// The draft in the current slot opened: its pick is put back while it holds anything. One
    /// left empty is a fresh start.
    pub(super) fn restore_agent_pick(&mut self) {
        let slot = self.new_slot();
        if self.draft.is_empty() && self.attachments.is_empty() {
            self.new_agent.remove(&slot);
            return;
        }
        let offered =
            |choice: &ModelChoice| self.capabilities.iter().any(|c| c.id == choice.driver);
        if let Some(choice) = self.new_agent.get(&slot).filter(|c| offered(c)).cloned() {
            self.driver = choice.driver;
            self.apply_prefs();
            self.model = choice.model;
            self.effort = choice.effort;
            self.normalize();
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{
        AgentDefaults, CheckoutId, CheckoutKind, DriverCapabilities, LoginStatus,
    };

    use super::super::Event;
    use super::super::tests::{caps, checkout_in, id_of, repository};
    use super::*;
    use crate::chat_prefs::ChatPrefs;
    use crate::effect::Effect;

    fn codex() -> DriverCapabilities {
        let mut codex = caps();
        codex.id = "codex".to_owned();
        codex.name = "Codex".to_owned();
        codex.models[0].id = "gpt".to_owned();
        codex.models[1].id = "gpt-mini".to_owned();
        codex
    }

    /// Two repositories, `apex` (whose project's default agent is `agent`) and `plain` (none), on
    /// a device whose own choice is Claude Code on Sonnet at low.
    struct Fixture {
        screen: ComposerScreen,
        apex: CheckoutId,
        plain: CheckoutId,
    }

    fn agent(driver: &str, model: Option<&str>, effort: Option<&str>) -> DefaultAgent {
        DefaultAgent {
            driver: driver.to_owned(),
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
        }
    }

    fn fixture(agent: DefaultAgent) -> Fixture {
        let mut claude = DriverPrefs::new("claude");
        claude.model = Some("sonnet".to_owned());
        claude.effort = Some("low".to_owned());
        let mut screen = ComposerScreen::new(ChatPrefs {
            drivers: vec![claude],
            ..ChatPrefs::default()
        });
        screen.set_online(true);
        let (apex, plain) = (
            repository("apex", None, false),
            repository("plain", None, false),
        );
        let checkouts = vec![
            checkout_in(apex.id, "apex", CheckoutKind::Primary),
            checkout_in(plain.id, "plain", CheckoutKind::Primary),
        ];
        let repository_id = apex.id;
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps(), codex()],
            checkouts: checkouts.clone(),
            repositories: vec![apex, plain],
        });
        screen.update(Event::AgentDefaultsLoaded(AgentDefaults {
            repositories: vec![RepositoryAgentDefault {
                repository_id,
                agent,
                from_project: true,
            }],
        }));
        Fixture {
            screen,
            apex: id_of(&checkouts, "apex"),
            plain: id_of(&checkouts, "plain"),
        }
    }

    impl Fixture {
        /// Leave `from` and work in `to`.
        fn switch(&mut self, from: CheckoutId, to: CheckoutId) {
            self.screen.update(Event::TargetToggled(from));
            self.screen.update(Event::TargetToggled(to));
        }

        fn on(&self) -> (&str, Option<&str>, Option<&str>) {
            (
                &self.screen.driver,
                self.screen.model.as_deref(),
                self.screen.effort.as_deref(),
            )
        }
    }

    #[test]
    fn a_new_thread_starts_on_its_projects_agent_and_elsewhere_on_the_devices() {
        let mut f = fixture(agent("codex", Some("gpt"), Some("high")));
        f.screen.update(Event::TargetToggled(f.apex));
        assert_eq!(f.on(), ("codex", Some("gpt"), Some("high")));
        let view = f.screen.view(false);
        assert_eq!(
            view.agent_note.as_deref(),
            Some("Default for this repository's project")
        );
        assert_eq!(view.agent_fallback, None);
        // The folder it was picked for is still the one chosen.
        assert_eq!(f.screen.targets, [f.apex]);

        f.switch(f.apex, f.plain);
        assert_eq!(f.on(), ("claude", Some("sonnet"), Some("low")));
        assert_eq!(f.screen.view(false).agent_note, None);
    }

    #[test]
    fn a_default_is_sent_but_never_becomes_the_devices_choice() {
        let mut f = fixture(agent("codex", Some("gpt"), Some("high")));
        f.screen.update(Event::TargetToggled(f.apex));
        f.screen.update(Event::DraftChanged("go".to_owned()));
        let sent = f.screen.update(Event::SendTapped).into_iter().any(|e| {
            matches!(e, Effect::SendChat { driver, settings, .. }
                if driver.as_deref() == Some("codex")
                    && settings.model.as_deref() == Some("gpt")
                    && settings.effort.as_deref() == Some("high"))
        });
        assert!(sent);
        assert_ne!(f.screen.default_driver(), "codex");
        assert_eq!(
            f.screen.device_model("claude"),
            (Some("sonnet".to_owned()), Some("low".to_owned()))
        );
    }

    #[test]
    fn a_picked_agent_is_kept_when_the_repository_changes() {
        let mut f = fixture(agent("codex", Some("gpt"), Some("high")));
        f.screen.update(Event::TargetToggled(f.plain));
        f.screen.update(Event::DriverSelected("claude".to_owned()));
        f.screen.update(Event::ModelSelected("opus".to_owned()));
        f.switch(f.plain, f.apex);
        assert_eq!(f.on().0, "claude");
        assert_eq!(f.on().1, Some("opus"));
        let view = f.screen.view(false);
        assert_eq!((view.agent_note, view.agent_fallback), (None, None));

        // Picked over the default, and kept away from it too.
        let mut f = fixture(agent("claude", None, None));
        f.screen.update(Event::TargetToggled(f.apex));
        f.screen.update(Event::DriverSelected("codex".to_owned()));
        f.switch(f.apex, f.plain);
        assert_eq!(f.on().0, "codex");
        f.switch(f.plain, f.apex);
        assert_eq!(f.on().0, "codex");
    }

    /// `driver` switched off by the project of the fixture's `apex`.
    fn off_in_apex(f: &Fixture, driver: &str) -> Event {
        use ot_client::domain::{AgentOff, AgentsOff, RepositoryAgentsOff, SettingSource};
        let mut checkouts = f.screen.checkouts.iter();
        let apex = checkouts.find(|c| c.id == f.apex).map(|c| c.repository_id);
        Event::AgentsOffLoaded(AgentsOff {
            global: Vec::new(),
            repositories: apex
                .into_iter()
                .map(|repository_id| RepositoryAgentsOff {
                    repository_id,
                    off: vec![AgentOff {
                        driver: driver.to_owned(),
                        source: SettingSource::Project,
                        scope_name: Some("Apex".to_owned()),
                    }],
                })
                .collect(),
        })
    }

    #[test]
    fn a_default_that_is_off_gives_way_to_the_device() {
        let mut f = fixture(agent("codex", Some("gpt"), None));
        f.screen.update(Event::TargetToggled(f.apex));
        assert_eq!(f.on().0, "codex");
        f.screen.update(off_in_apex(&f, "codex"));
        assert_eq!(f.on().0, "claude");
        let line = f.screen.view(false).agent_fallback.unwrap_or_default();
        assert!(
            line.ends_with("Codex is turned off for the project Apex"),
            "{line}"
        );
    }

    #[test]
    fn an_agent_that_is_off_leaves_the_pickers_there_and_blocks_a_thread_on_it() {
        let mut f = fixture(agent("claude", None, None));
        f.screen.update(Event::TargetToggled(f.apex));
        f.screen.update(Event::DriverSelected("claude".to_owned()));
        f.screen.update(Event::DraftChanged("go".to_owned()));
        assert!(f.screen.view(false).can_send);
        f.screen.update(off_in_apex(&f, "claude"));
        let view = f.screen.view(false);
        let why = "Claude Code is turned off for the project Apex. Turn it on in Settings › \
                   Agent CLIs, or pick another agent.";
        assert_eq!(view.driver_warning.as_deref(), Some(why));
        assert_eq!(view.send_disabled_reason.as_deref(), Some(why));
        assert_eq!(
            view.agent_off_action.as_deref(),
            Some("Choose another agent")
        );
        assert_eq!(f.screen.update(Event::SendTapped), []);
        // The picker opens on an agent that can run.
        f.screen.update(Event::ModelPickerOpened);
        let picker = f.screen.view(false).model_picker;
        let offered: Vec<_> = picker.agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(offered, ["codex"]);
        assert!(picker.agents[0].browsing && !picker.groups.is_empty());

        f.screen.update(Event::DriverSelected("codex".to_owned()));
        // Each agent starts in the folders it was last used in.
        f.screen.update(Event::TargetToggled(f.apex));
        let view = f.screen.view(false);
        assert_eq!((view.driver_warning, view.agent_off_action), (None, None));
        assert!(view.can_send);
        assert!(!view.drivers.iter().any(|d| d.id == "claude"), "left out");
        f.screen.update(Event::DriverSelected("claude".to_owned()));
        assert_eq!(f.on().0, "codex", "it cannot be picked");

        // The other repository keeps it.
        f.switch(f.apex, f.plain);
        assert_eq!(f.screen.view(false).drivers.len(), 2);
    }

    #[test]
    fn a_default_that_cannot_run_gives_way_to_the_device_and_says_so() {
        let mut f = fixture(agent("codex", Some("gpt"), None));
        f.screen.update(Event::TargetToggled(f.apex));
        assert_eq!(f.on().0, "codex");
        f.screen
            .update(Event::AgentsLoaded(vec![crate::agents::tests::status(
                "codex",
                false,
                LoginStatus::Unknown,
            )]));
        assert_eq!(f.on(), ("claude", Some("sonnet"), Some("low")));
        let line = f.screen.view(false).agent_fallback.unwrap_or_default();
        assert!(
            line.starts_with(
                "This thread starts on this device's choice, Claude Code, not the default agent \
                 for this repository's project: "
            ) && line.contains("not installed"),
            "{line}"
        );
        // Not where it does not apply.
        f.switch(f.apex, f.plain);
        assert_eq!(f.screen.view(false).agent_fallback, None);

        for (default, why) in [
            (
                agent("codex", Some("gpt-3"), None),
                "Codex no longer lists the model gpt-3",
            ),
            (
                agent("gone", None, None),
                "is not available on this computer",
            ),
        ] {
            let mut f = fixture(default);
            f.screen.update(Event::TargetToggled(f.apex));
            assert_eq!(f.on(), ("claude", Some("sonnet"), Some("low")));
            let line = f.screen.view(false).agent_fallback.unwrap_or_default();
            assert!(line.ends_with(why), "{line}");
        }
    }
}
