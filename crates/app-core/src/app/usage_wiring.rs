//! The app's wiring of which usage may be read (plan 01a2d21c): the switches live in the settings'
//! model ([`crate::usage_consent`]), and the Usage and Skills screens are told of them.
//! With it, the Model prices sheet ([`crate::usage_prices`]) over the Usage page, and what is left of the
//! subscriptions ([`crate::subscription_limits`]): the page's Limits view and the composer's card.
//! The linked machines reach all three from Settings' list of them.

use ot_client::domain::UsageConsentKind;

use super::App;
use crate::effect::Effect;
use crate::settings_environments;
use crate::subscription_limits::{
    self, Answer, Ask, Asker, Question, SubscriptionLimitsInput as LimitsInput, When,
};
use crate::usage::{self, UsageScreenView};
use crate::{settings, usage_consent, usage_prices};

impl App {
    /// Read the switches, and which agents are installed when that is not known yet: only those
    /// are asked about.
    pub(super) fn load_usage_consent(&self) -> Vec<Effect> {
        let mut effects = self.settings.usage_consent().load();
        if !effects.is_empty() && self.agent_setup.is_none() {
            effects.push(Effect::LoadAgents);
        }
        effects
    }

    pub(super) fn usage_consent_event(&mut self, event: usage_consent::Event) -> Vec<Effect> {
        let allowed = matches!(
            event,
            usage_consent::Event::Written {
                kind: UsageConsentKind::History,
                allowed: true,
                ..
            }
        );
        let mut effects = self.settings.update(settings::Event::UsageConsent(event));
        self.share_usage_consent();
        // The daemon scans at once: wait for it, so the numbers show without a Rescan.
        if allowed {
            effects.extend(self.usage.reread(None, true));
        }
        effects
    }

    /// Tell the screens drawn from the agents' history whose is read.
    pub(super) fn share_usage_consent(&mut self) {
        let history = self.settings.usage_consent().history_switches();
        self.usage.set_history(history.clone());
        self.skill_library.set_history(history);
    }

    /// A stored price changes every total read since, and no transcript: load, never scan.
    pub(super) fn usage_prices_event(&mut self, event: usage_prices::Event) -> Vec<Effect> {
        let stored_on = match &event {
            usage_prices::Event::Written { .. } => Some(None),
            usage_prices::Event::Of { machine, event }
                if matches!(**event, usage_prices::Event::Written { .. }) =>
            {
                Some(Some(machine.clone()))
            }
            _ => None,
        };
        let mut effects = self.usage_prices.update(event);
        if let Some(machine) = stored_on {
            effects.extend(self.usage.reread(machine.as_deref(), false));
        }
        effects
    }

    /// What this app's own otd is called when it is on another machine, as a phone's is.
    fn own_machine_name(&self) -> Option<&str> {
        self.catalog
            .environment()
            .filter(|_| self.settings.is_remote())
            .map(|environment| environment.name.as_str())
    }

    /// Tell the Usage page which machines are linked, and its Model prices whose prices it edits.
    fn share_usage_machines(&mut self) -> Vec<Effect> {
        let linked = self.settings.linked_machines();
        let any = !linked.is_empty();
        let own_name = self.own_machine_name().map(str::to_owned);
        self.usage.set_linked(own_name.as_deref(), linked);
        self.usage_prices
            .set_machines(self.usage.chosen_machines(), any)
    }

    /// The Usage page is on screen, or asked for anew: `event` on the machines it shows, and the limits
    /// while it shows those. Which machines are linked is asked each time, and one that does not answer
    /// is tried again.
    pub(super) fn read_usage(&mut self, event: usage::Event) -> Vec<Effect> {
        let mut effects = self.share_usage_machines();
        effects.extend(self.usage.update(event));
        effects.extend(self.load_usage_consent());
        effects.extend(self.usage_prices.refresh());
        effects.extend(self.read_shown_limits());
        if !self.subscription_limits.is_showing() && self.settings.lists_machines() {
            effects.push(Effect::ConnectSettingsEnvironments);
        }
        effects
    }

    /// The machine picker, or Rescan: one that did not answer before is tried again.
    pub(super) fn usage_machines_event(&mut self, event: usage::Event) -> Vec<Effect> {
        let mut effects = self.usage.update(event);
        effects.extend(self.share_usage_machines());
        if self.usage.misses_a_machine() && self.settings.lists_machines() {
            effects.push(Effect::ConnectSettingsEnvironments);
        }
        effects
    }

    /// The linked machines changed: the usage and the limits are read of the same ones.
    pub(super) fn settings_environments_event(
        &mut self,
        event: settings_environments::Event,
    ) -> Vec<Effect> {
        let heard = match &event {
            settings_environments::Event::State { id, state } => Some((id.clone(), state.clone())),
            _ => None,
        };
        let listed = heard.is_some() || matches!(event, settings_environments::Event::Listed(_));
        let consents_of = match &event {
            settings_environments::Event::Of { id, event }
                if matches!(**event, settings::Event::UsageConsent(_)) =>
            {
                Some(id.clone())
            }
            _ => None,
        };
        let mut effects = self.settings.update(settings::Event::Environments(event));
        if let Some(id) = consents_of {
            let off = self.settings.linked_history_off(&id);
            self.usage.set_linked_history(&id, off);
        }
        if listed {
            let linked = self.settings.linked_machines();
            self.subscription_limits.set_linked(linked);
            effects.extend(self.share_usage_machines());
        }
        if let Some((id, state)) = heard {
            effects.extend(self.subscription_limits.heard(&id, &state));
            effects.extend(self.usage.heard(&id, &state));
            effects.extend(self.share_usage_machines());
        }
        effects
    }

    /// Read every machine's limits, when the Usage page shows them.
    pub(super) fn read_shown_limits(&mut self) -> Vec<Effect> {
        if !self.subscription_limits.is_showing() {
            return Vec::new();
        }
        self.subscription_limits
            .set_linked(self.settings.linked_machines());
        // One that does not answer is tried again.
        let connecting = self.settings.lists_machines();
        let mut effects = self.subscription_limits.read(connecting);
        if connecting {
            effects.push(Effect::ConnectSettingsEnvironments);
        }
        effects
    }

    pub(super) fn subscription_limits_event(
        &mut self,
        event: subscription_limits::Event,
    ) -> Vec<Effect> {
        match event {
            subscription_limits::Event::Input(input) => match input {
                LimitsInput::Show { limits } => {
                    self.subscription_limits.show(limits);
                    self.read_shown_limits()
                }
                LimitsInput::Refresh => self.read_shown_limits(),
                LimitsInput::Answered {
                    machine,
                    agent,
                    allowed,
                } => self
                    .subscription_limits
                    .answer(machine.as_deref(), agent, allowed),
                LimitsInput::RefreshCard if self.composer.has_limits_card() => {
                    self.composer.open_limits_card()
                }
                LimitsInput::RefreshCard => Vec::new(),
                LimitsInput::CloseCard => {
                    self.composer.close_limits_card();
                    Vec::new()
                }
            },
            subscription_limits::Event::Answered { ask, answer } => match ask.asker {
                Asker::Page { .. } => self.page_limits_answered(&ask, answer),
                Asker::Thread { .. } => {
                    let limits = answer.map(|answer| match answer {
                        Answer::Limits(limits) => limits,
                        _ => ot_client::UsageLimits::default(),
                    });
                    self.composer.limits_answered(&ask, limits)
                }
            },
        }
    }

    fn page_limits_answered(
        &mut self,
        ask: &Ask,
        answer: Result<Answer, crate::client::ClientFailure>,
    ) -> Vec<Effect> {
        // This otd's own switches are in Settings too.
        let stored = match (&ask.asker, &ask.question, &answer) {
            (
                Asker::Page { machine: None },
                Question::Consent { .. },
                Ok(Answer::Consents(consents)),
            ) => Some(consents.clone()),
            _ => None,
        };
        let mut effects = self.subscription_limits.answered(ask, answer);
        if let Some(consents) = stored {
            effects.extend(self.usage_consent_event(usage_consent::Event::Loaded(consents)));
        }
        effects
    }

    /// `/usage-limits` is about the machine the thread is on: a started thread's calls go there by its
    /// id, and a new one's to the host picked for it.
    pub(super) fn place_limits_card(&mut self, effects: &mut [Effect]) {
        if !self.composer.has_limits_card() {
            return;
        }
        let machine = match self.composer.chat_id() {
            Some(chat) => self.environments.environment_of(chat).map(str::to_owned),
            None if self.on_new_thread() => {
                let host = self.with_hosts(|picker, env| picker.destination(env));
                // This app's own otd is among the hosts, and its calls are not routed.
                let linked = host.and_then(|to| {
                    let mut all = self.environments.linked_names().into_iter();
                    all.find(|(id, _)| *id == to.environment_id)
                });
                if let Some((id, _)) = &linked {
                    for effect in effects {
                        let Effect::AskLimits { ask } = &*effect else {
                            continue;
                        };
                        if ask.asker == (Asker::Thread { chat_id: None }) {
                            *effect = Effect::OnEnvironment {
                                id: id.clone(),
                                effect: Box::new(effect.clone()),
                            };
                        }
                    }
                }
                linked.map(|(_, name)| name)
            }
            None => None,
        };
        self.composer.set_limits_machine(machine);
    }

    pub(super) fn usage_view(&self) -> UsageScreenView {
        UsageScreenView {
            prices: self.usage_prices.view(),
            // They are about this app's own otd.
            consent: if self.usage.shows_own() {
                self.settings.usage_consent().cards()
            } else {
                Vec::new()
            },
            limits: self.subscription_limits.is_showing().then(|| {
                self.subscription_limits.view(
                    self.own_machine_name(),
                    When {
                        now_ms: self.config.clock.now_ms(),
                        utc_offset_secs: self.utc_offset_secs,
                    },
                )
            }),
            ..self.usage.view()
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, RepositoryId};

    use super::*;
    use crate::app::{AppConfig, ConnectionEvent, Event, Intent};
    use crate::environment_set::State;
    use crate::host_choice::HostOption;

    const STUDIO: &str = "remote:studio";

    /// A new thread in a repository that is here and on studio, with `host` picked, then
    /// `/usage-limits`: where its question goes, and the card's title.
    fn asked_of(host: &str) -> (Option<String>, String) {
        let config = AppConfig {
            linked_environments: vec![(STUDIO.to_owned(), "studio".to_owned())],
            ..AppConfig::default()
        };
        let own = config.daemon_key.clone();
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::Environment(crate::environment_set::Event::State {
            id: STUDIO.to_owned(),
            state: State::Online,
        }));
        app.update(Event::Intent(Intent::OpenChat { chat_id: None }));
        let repository = RepositoryId::new_v7();
        let options = [own.as_str(), STUDIO].map(|id| HostOption {
            id: id.to_owned(),
            name: id.to_owned(),
            repository_id: repository,
            checkout_id: CheckoutId::new_v7(),
        });
        let hosts = &mut app.new_thread.hosts;
        let read = hosts.sync(Some(repository), true);
        let Some(Effect::LoadHostOptions { token, .. }) = read.first() else {
            panic!("{read:?}");
        };
        hosts.loaded(*token, repository, options.to_vec(), Default::default());
        hosts.pick(Some(if host == STUDIO {
            STUDIO.to_owned()
        } else {
            own
        }));
        let mut effects = app.composer.open_limits_card();
        app.place_limits_card(&mut effects);
        let to = match effects.as_slice() {
            [Effect::OnEnvironment { id, .. }] => Some(id.clone()),
            [Effect::AskLimits { .. }] => None,
            other => panic!("{other:?}"),
        };
        let card = app.composer.view(false).limits_card.expect("open");
        (to, card.title)
    }

    #[test]
    fn a_new_thread_s_limits_are_asked_of_the_machine_it_will_start_on() {
        let (to, title) = asked_of(STUDIO);
        assert_eq!(to.as_deref(), Some(STUDIO));
        assert!(title.contains("studio"), "{title}");
        let (to, title) = asked_of("own");
        assert_eq!(to, None, "this app's own otd is no linked machine");
        assert!(!title.contains("studio"), "{title}");
    }
}
