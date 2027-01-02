//! Settings › Automations' "Run at most N automations at once" (OT plan 01a2cfe3, B1):
//! `automations.maxConcurrent`, a switch and a count. Off, the setting is cleared.
//!
//! A count outside 1 to [`MAX_AUTOMATION_SLOTS`] is never sent: it stays in the field with what is
//! wrong beside it, and the saved one stands. Only the computer itself may change the limit, so a
//! paired device has no row (the daemon refuses it too).

use ot_client::domain::MAX_AUTOMATION_SLOTS;

use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// The limit it starts at when it is first switched on: one run after the other.
const FIRST_LIMIT: u32 = 1;

/// What the user does to the row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationLimitInput {
    /// The switch.
    Toggled { on: bool },
    /// The count as typed, on blur or Return.
    Committed { text: String },
}

/// What can happen to the row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Settings › Automations was opened.
    Opened,
    Input(AutomationLimitInput),
    /// The limit the daemon has; `None` is no limit.
    Loaded(Option<u32>),
    LoadFailed(ClientFailure),
    Saved(Option<u32>),
    SaveFailed(ClientFailure),
}

/// The row, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationLimitView {
    pub title: String,
    pub explanation: String,
    /// A limit is set: the count shows.
    pub on: bool,
    /// The count, or what was typed and refused.
    pub value: String,
    /// What is wrong with `value`, or why the last change did not go through.
    pub error: Option<String>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is in flight.
    pub busy: bool,
}

#[derive(Debug, Default)]
pub(crate) struct AutomationLimit {
    /// What the daemon has; `None` until it has said.
    saved: Option<Option<u32>>,
    /// The change in flight.
    saving: Option<Option<u32>>,
    /// The last limit there was, which switching it on again brings back.
    last: Option<u32>,
    /// A typed count that was refused.
    refused: Option<String>,
    error: Option<String>,
    online: bool,
}

impl AutomationLimit {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.saving = None;
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                self.refused = None;
                self.error = None;
                if self.online {
                    return vec![Effect::LoadAutomationLimit];
                }
            }
            Event::Input(AutomationLimitInput::Toggled { on }) => {
                return self.save(on.then(|| self.last.unwrap_or(FIRST_LIMIT)));
            }
            Event::Input(AutomationLimitInput::Committed { text }) => {
                let typed = text.trim();
                let most = typed
                    .parse::<u32>()
                    .ok()
                    .filter(|most| (1..=MAX_AUTOMATION_SLOTS).contains(most));
                if most.is_some() {
                    return self.save(most);
                }
                if self.disabled_reason().is_none() {
                    self.refused = Some(typed.to_owned());
                    self.error = Some(format!(
                        "Enter a whole number from 1 to {MAX_AUTOMATION_SLOTS}"
                    ));
                }
            }
            // An answer from before the change in flight says nothing about it.
            Event::Loaded(most) => {
                if self.saving.is_none() {
                    self.settle(most);
                }
            }
            Event::Saved(most) => {
                self.saving = None;
                self.settle(most);
            }
            Event::LoadFailed(failure) => self.error = failure.display(),
            Event::SaveFailed(failure) => {
                self.saving = None;
                self.error = failure.display();
            }
        }
        Vec::new()
    }

    fn settle(&mut self, most: Option<u32>) {
        self.saved = Some(most);
        self.last = most.or(self.last);
    }

    fn save(&mut self, most: Option<u32>) -> Vec<Effect> {
        if self.disabled_reason().is_some() {
            return Vec::new();
        }
        self.refused = None;
        self.error = None;
        if self.saved == Some(most) {
            return Vec::new();
        }
        self.saving = Some(most);
        vec![Effect::SaveAutomationLimit { most }]
    }

    fn disabled_reason(&self) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if self.saving.is_some() {
            Some("Saving…")
        } else if self.saved.is_none() {
            Some("Waiting for the daemon")
        } else {
            None
        }
    }

    pub(crate) fn view(&self) -> AutomationLimitView {
        let most = self.saving.or(self.saved).flatten();
        let reason = self.disabled_reason();
        AutomationLimitView {
            title: "Run at most N automations at once".to_owned(),
            explanation: "Extra runs wait their turn. Run now ignores the limit.".to_owned(),
            on: most.is_some(),
            value: self
                .refused
                .clone()
                .unwrap_or_else(|| most.map_or_else(String::new, |most| most.to_string())),
            error: self.error.clone(),
            can_change: reason.is_none(),
            change_disabled_reason: reason.map(str::to_owned),
            busy: self.saving.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn loaded(most: Option<u32>) -> AutomationLimit {
        let mut row = AutomationLimit::default();
        row.set_online(true);
        assert_eq!(row.update(Event::Opened), [Effect::LoadAutomationLimit]);
        assert!(!row.view().can_change, "not before the daemon has said");
        row.update(Event::Loaded(most));
        row
    }

    fn toggle(row: &mut AutomationLimit, on: bool) -> Vec<Effect> {
        row.update(Event::Input(AutomationLimitInput::Toggled { on }))
    }

    fn commit(row: &mut AutomationLimit, text: &str) -> Vec<Effect> {
        row.update(Event::Input(AutomationLimitInput::Committed {
            text: text.to_owned(),
        }))
    }

    #[test]
    fn it_is_turned_on_changed_and_turned_off_and_remembers_its_count() {
        let mut row = loaded(None);
        assert!(!row.view().on);
        assert_eq!(
            toggle(&mut row, true),
            [Effect::SaveAutomationLimit { most: Some(1) }]
        );
        assert!(row.view().on && row.view().busy);
        assert!(toggle(&mut row, false).is_empty(), "one change at a time");
        row.update(Event::Saved(Some(1)));
        assert_eq!(
            commit(&mut row, " 3 "),
            [Effect::SaveAutomationLimit { most: Some(3) }]
        );
        row.update(Event::Loaded(Some(1)));
        assert_eq!(row.view().value, "3", "an older answer changes nothing");
        row.update(Event::Saved(Some(3)));
        assert!(commit(&mut row, "3").is_empty(), "nothing to change");
        assert_eq!(
            toggle(&mut row, false),
            [Effect::SaveAutomationLimit { most: None }]
        );
        row.update(Event::Saved(None));
        assert!(!row.view().on);
        assert_eq!(
            toggle(&mut row, true),
            [Effect::SaveAutomationLimit { most: Some(3) }]
        );
    }

    #[test]
    fn a_count_outside_one_to_twenty_stays_in_the_field_with_why() {
        let mut row = loaded(Some(2));
        for bad in ["0", "21", "-1", "1.5", "two", ""] {
            assert!(commit(&mut row, bad).is_empty(), "{bad:?}");
            let view = row.view();
            assert_eq!((view.on, view.value.as_str()), (true, bad));
            assert_eq!(
                view.error.as_deref(),
                Some("Enter a whole number from 1 to 20")
            );
        }
        // The saved count typed again takes the error away.
        assert!(commit(&mut row, "2").is_empty());
        assert_eq!(row.view().error, None);
        assert_eq!(commit(&mut row, "20").len(), 1);
    }

    #[test]
    fn a_refused_change_says_why_and_shows_what_is_saved() {
        let mut row = loaded(Some(2));
        commit(&mut row, "4");
        row.update(Event::SaveFailed(ClientFailure::new(
            FailureKind::Invalid,
            "not now",
        )));
        let view = row.view();
        assert_eq!(view.value, "2");
        assert!(view.error.is_some_and(|error| error.contains("not now")));
        assert!(view.can_change);

        row.set_online(false);
        assert_eq!(
            row.view().change_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }
}
