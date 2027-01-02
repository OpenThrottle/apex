//! `/usage-limits` (plan 01a2d21c): a card above the composer with what is left of the limits of the
//! thread's agent, on the thread's machine. It is the app's on every agent: nothing is sent to one.

use ot_client::domain::{AccountLimits, LimitsGap};
use ot_client::{ComposerDraftTarget, UsageLimits};

use super::ComposerScreen;
use crate::client::{ClientFailure, FailureKind};
use crate::common::Tone;
use crate::effect::Effect;
use crate::session_commands::driver_label;
use crate::slash_commands;
use crate::subscription_limits::{
    Ask, Asker, LimitsAccountView, LimitsNoteView, Reader, When, account_view, gap_note,
    is_about_no_account, merged,
};

/// The command, without its slash.
pub(super) const NAME: &str = "usage-limits";

/// The card, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitsCardView {
    /// "Claude Code limits", or "Claude Code limits on studio".
    pub title: String,
    pub accounts: Vec<LimitsAccountView>,
    /// Why there is nothing, or nothing newer, to show.
    pub note: Option<LimitsNoteView>,
    pub reading_label: Option<String>,
    /// Reading again could show more.
    pub can_refresh: bool,
}

#[derive(Debug)]
pub(super) struct LimitsCard {
    target: ComposerDraftTarget,
    driver: String,
    /// The linked machine the thread is, or will be, on.
    machine: Option<String>,
    reader: Reader,
}

impl LimitsCard {
    const fn asker(&self) -> Asker {
        Asker::Thread {
            chat_id: match self.target {
                ComposerDraftTarget::Chat { chat_id } => Some(chat_id),
                _ => None,
            },
        }
    }
}

fn is_of(entry: &AccountLimits, driver: &str) -> bool {
    entry.provider.as_deref() == Some(driver)
}

/// What is worth reading again for `driver`: itself, the HTTP sources when one reports it, or nothing.
fn fresh(limits: &UsageLimits, driver: &str) -> Option<Option<String>> {
    let mut of_driver = limits.accounts.iter().filter(|entry| is_of(entry, driver));
    let is_own =
        |entry: &AccountLimits| entry.source.is_none() && entry.gap != Some(LimitsGap::NotReported);
    if of_driver.clone().any(is_own) {
        return Some(Some(driver.to_owned()));
    }
    of_driver
        .any(|entry| entry.source.is_some())
        .then_some(None)
}

/// What the card shows of `driver`: what its machine says of it, the account it is signed in to, which
/// otd lists first, and what the HTTP sources report.
fn entries<'a>(limits: &'a UsageLimits, driver: &str) -> Vec<&'a AccountLimits> {
    let (sources, own): (Vec<_>, Vec<_>) = limits
        .accounts
        .iter()
        .filter(|entry| is_of(entry, driver))
        .partition(|entry| entry.source.is_some());
    let said = own.iter().find(|entry| is_about_no_account(entry));
    // Signed out or on an API key, the stored accounts are not the thread's.
    let signed_in =
        said.is_none_or(|entry| matches!(entry.gap, None | Some(LimitsGap::Failed { .. })));
    let account = own
        .iter()
        .find(|entry| signed_in && !is_about_no_account(entry));
    said.into_iter()
        .chain(account)
        .copied()
        .chain(sources)
        .collect()
}

impl ComposerScreen {
    /// Open the card, or read again when it is open.
    pub(crate) fn open_limits_card(&mut self) -> Vec<Effect> {
        let (target, driver) = (self.draft_target(), self.driver.clone());
        let card = self.limits_card.get_or_insert_with(|| LimitsCard {
            target,
            driver,
            machine: None,
            reader: Reader::default(),
        });
        if card.reader.is_reading() {
            return Vec::new();
        }
        card.reader.start(&card.asker())
    }

    /// The draft is nothing but `/usage-limits`, which a send runs in the app: whether it was.
    pub(crate) fn run_limits_command(&mut self) -> Option<Vec<Effect>> {
        let word = slash_commands::whole_draft_word(&self.draft)?;
        if !word.eq_ignore_ascii_case(NAME) {
            return None;
        }
        self.slash.take();
        self.error = None;
        self.set_draft_from_app(String::new(), 0);
        Some(self.open_limits_card())
    }

    pub(crate) fn close_limits_card(&mut self) {
        self.limits_card = None;
    }

    pub(crate) fn has_limits_card(&self) -> bool {
        self.limits_card.is_some()
    }

    /// The linked machine the card's thread is on, by name.
    pub(crate) fn set_limits_machine(&mut self, machine: Option<String>) {
        if let Some(card) = &mut self.limits_card {
            card.machine = machine;
        }
    }

    /// Another thread or another agent: the card was not about it.
    pub(super) fn sync_limits_card(&mut self) {
        let target = self.draft_target();
        let driver = &self.driver;
        self.limits_card
            .take_if(|card| card.target != target || card.driver != *driver);
    }

    pub(crate) fn limits_answered(
        &mut self,
        ask: &Ask,
        answer: Result<UsageLimits, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(card) = self
            .limits_card
            .as_mut()
            .filter(|card| card.asker() == ask.asker)
        else {
            return Vec::new();
        };
        let driver = card.driver.clone();
        card.reader
            .answered(ask, answer, |limits| fresh(limits, &driver))
    }

    pub(super) fn limits_card_view(&self) -> Option<LimitsCardView> {
        let card = self.limits_card.as_ref()?;
        let when = When {
            now_ms: self.clock.now_ms(),
            utc_offset_secs: self.utc_offset_secs,
        };
        let agent = driver_label(&card.driver);
        let machine = card.machine.as_deref();
        let reading = card.reader.is_reading();
        let limits = card.reader.limits();
        let shown = limits.map_or_else(Vec::new, |limits| entries(limits, &card.driver));
        let place = machine.unwrap_or("this computer");
        let accounts: Vec<_> = merged(shown.iter().map(|entry| (place, *entry)))
            .iter()
            .map(|account| account_view(account, true, when))
            .collect();
        let warning = |text: String| LimitsNoteView {
            text,
            tone: Tone::Warning,
        };
        let plain = |text: String| LimitsNoteView {
            text,
            tone: Tone::Neutral,
        };
        let note = if let Some(failure) = card.reader.failure() {
            Some(warning(match failure.kind {
                FailureKind::MethodNotFound => {
                    "The OpenThrottle there is too old to show limits.".to_owned()
                }
                FailureKind::Unreachable | FailureKind::TimedOut => {
                    format!("{} did not answer.", machine.unwrap_or("OpenThrottle"))
                }
                _ => failure.message.clone(),
            }))
        } else if limits.is_none() {
            None
        } else if let Some(entry) = shown.iter().find(|entry| is_about_no_account(entry)) {
            match entry.gap {
                Some(LimitsGap::NotReported) => {
                    Some(plain(format!("{agent} does not report its limits.")))
                }
                Some(LimitsGap::NotInstalled) => {
                    Some(plain(format!("{agent} is not installed there.")))
                }
                Some(LimitsGap::NotAllowed) => Some(plain(match machine {
                    None => format!(
                        "OpenThrottle may not read {agent}\u{2019}s limits yet. Allow it in Usage › Limits."
                    ),
                    Some(machine) => format!(
                        "OpenThrottle may not read {agent}\u{2019}s limits on {machine} yet. Allow it in Usage › Limits."
                    ),
                })),
                _ => gap_note(entry, "", true, reading, when),
            }
        } else if accounts.is_empty() {
            Some(plain(format!("{agent} does not report its limits.")))
        } else {
            None
        };
        let silent = limits.is_some_and(|limits| fresh(limits, &card.driver).is_none());
        Some(LimitsCardView {
            title: match machine {
                None => format!("{agent} limits"),
                Some(machine) => format!("{agent} limits on {machine}"),
            },
            accounts,
            note,
            reading_label: reading.then(|| "Reading…".to_owned()),
            can_refresh: self.online && !reading && !silent,
        })
    }
}

#[cfg(test)]
mod tests;
