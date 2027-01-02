//! Settings › General's power controls (plan 01a2d21b): the background activity profile, what the
//! daemon's machine is doing about power now, and "Keep awake while agents work".
//!
//! Both are the connected otd's, so a paired device sees and changes them too. The state is read
//! again every poll interval while the page is on screen, as the host announces no change.

use std::time::Duration;

use ot_client::PowerStatus;
use ot_client::domain::PowerProfile;

use crate::client::ClientFailure;
use crate::effect::Effect;

/// What the user does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerInput {
    /// A profile chosen, by its [`PowerProfileView::key`].
    SetProfile { key: String },
    /// "Keep awake while agents work" switched.
    SetDuringTurns { on: bool },
}

/// What happens to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(PowerInput),
    Loaded {
        generation: u64,
        status: PowerStatus,
    },
    LoadFailed {
        generation: u64,
        failure: ClientFailure,
    },
    Saved(Result<(), ClientFailure>),
}

/// One profile of the choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerProfileView {
    pub key: String,
    pub label: String,
    /// One line saying what it changes.
    pub description: String,
    pub selected: bool,
}

/// "Keep awake while agents work".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnsAwakeView {
    pub title: String,
    pub explanation: String,
    pub on: bool,
}

/// The section. app-core decides every word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerSettingsView {
    pub title: String,
    /// The state now, as "On battery: background work is paused".
    pub state: String,
    pub profiles: Vec<PowerProfileView>,
    /// What no profile touches.
    pub note: String,
    /// `None` where the daemon's machine cannot be kept awake.
    pub turns: Option<TurnsAwakeView>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is in flight.
    pub busy: bool,
    /// Why the last change was refused, or the state could not be read.
    pub error: Option<String>,
}

const NOTE: &str = "Background work is repository pulls, pull request watching, usage scans, clean-up and update checks. Running turns, loops and automations are never slowed or paused.";
const TURNS_EXPLANATION: &str = "Only while a chat turn runs, this Mac does not go to sleep when idle. The display can still sleep and lock, and closing the lid still sleeps the Mac. A turn waiting for your answer counts for 30 minutes. Loops and automation runs keep it awake either way.";

#[derive(Debug, Default)]
pub(crate) struct PowerSettings {
    status: Option<PowerStatus>,
    /// Reads of an earlier generation are dropped, which ends their polling.
    generation: u64,
    change: Option<PowerInput>,
    error: Option<String>,
    load_error: Option<String>,
}

impl PowerSettings {
    /// The page came on screen: read now, and go on reading.
    pub(crate) fn open(&mut self) -> Vec<Effect> {
        self.error = None;
        self.reload()
    }

    pub(crate) fn offline(&mut self) {
        self.generation += 1;
        self.change = None;
    }

    /// `watching`: the page is still on screen. `poll`: how long between reads.
    pub(crate) fn update(
        &mut self,
        event: Event,
        online: bool,
        watching: bool,
        poll: Duration,
    ) -> Vec<Effect> {
        match event {
            Event::Input(input) => {
                if !online || self.change.is_some() || self.status.is_none() {
                    return Vec::new();
                }
                self.error = None;
                let effect = match &input {
                    PowerInput::SetProfile { key } => {
                        let Some(profile) = PowerProfile::parse(key) else {
                            return Vec::new();
                        };
                        Effect::SetPowerProfile { profile }
                    }
                    PowerInput::SetDuringTurns { on } => Effect::SetAwakeDuringTurns { on: *on },
                };
                self.change = Some(input);
                vec![effect]
            }
            Event::Loaded { generation, status } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.status = Some(status);
                self.load_error = None;
                self.next(watching, poll)
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                // An otd from before `power.get`: nothing to show, and nothing to ask again.
                if failure.message.contains("Method not found") {
                    self.status = None;
                    return Vec::new();
                }
                // `None` while the daemon is away, which the page says already.
                self.load_error = failure.display();
                self.next(watching, poll)
            }
            Event::Saved(result) => {
                let change = self.change.take();
                match result {
                    Ok(()) => {
                        // Shown at once; the next read confirms it.
                        if let (Some(status), Some(change)) = (&mut self.status, change) {
                            match change {
                                PowerInput::SetProfile { key } => status.profile = key,
                                PowerInput::SetDuringTurns { on } => status.during_turns = on,
                            }
                        }
                    }
                    Err(failure) => {
                        // A link without `admin` is not offered the write at all.
                        self.error = if failure.message.contains("Method not found") {
                            Some(
                                "This device may not change this: it needs the admin scope"
                                    .to_owned(),
                            )
                        } else {
                            failure.display()
                        };
                    }
                }
                if watching { self.reload() } else { Vec::new() }
            }
        }
    }

    fn reload(&mut self) -> Vec<Effect> {
        self.generation += 1;
        vec![Effect::LoadPower {
            delay: Duration::ZERO,
            generation: self.generation,
        }]
    }

    fn next(&self, watching: bool, delay: Duration) -> Vec<Effect> {
        if !watching {
            return Vec::new();
        }
        vec![Effect::LoadPower {
            delay,
            generation: self.generation,
        }]
    }

    /// `offline_reason`: why nothing can be changed while the daemon is away.
    pub(crate) fn view(&self, offline_reason: Option<&str>) -> Option<PowerSettingsView> {
        let status = self.status.as_ref()?;
        let (chosen, during_turns) = match &self.change {
            Some(PowerInput::SetProfile { key }) => (
                PowerProfile::parse(key).unwrap_or_default(),
                status.during_turns,
            ),
            Some(PowerInput::SetDuringTurns { on }) => (status.profile(), *on),
            None => (status.profile(), status.during_turns),
        };
        let change_disabled_reason = offline_reason
            .map(str::to_owned)
            .or_else(|| self.change.as_ref().map(|_| "Saving…".to_owned()));
        Some(PowerSettingsView {
            title: "Background activity".to_owned(),
            state: state_line(status),
            profiles: PowerProfile::ALL
                .into_iter()
                .map(|profile| PowerProfileView {
                    key: profile.as_str().to_owned(),
                    label: label(profile).to_owned(),
                    description: description(profile, status.supported).to_owned(),
                    selected: profile == chosen,
                })
                .collect(),
            note: NOTE.to_owned(),
            turns: status.supported.then(|| TurnsAwakeView {
                title: "Keep awake while agents work".to_owned(),
                explanation: TURNS_EXPLANATION.to_owned(),
                on: during_turns,
            }),
            can_change: change_disabled_reason.is_none(),
            change_disabled_reason,
            busy: self.change.is_some(),
            error: self.error.clone().or_else(|| self.load_error.clone()),
        })
    }
}

const fn label(profile: PowerProfile) -> &'static str {
    match profile {
        PowerProfile::Performance => "Performance",
        PowerProfile::Balanced => "Balanced",
        PowerProfile::BatterySaver => "Battery saver",
    }
}

/// Off macOS nothing is known of the host, so only the intervals differ.
const fn description(profile: PowerProfile, power_known: bool) -> &'static str {
    match (profile, power_known) {
        (PowerProfile::Performance, true) => {
            "Background work runs at its usual pace and never pauses."
        }
        (PowerProfile::Performance, false) => "Background work runs at its usual pace.",
        (PowerProfile::Balanced, true) => "The usual pace. Optional work pauses in Low Power Mode.",
        (PowerProfile::Balanced, false) => "The default. The same as Performance on this computer.",
        (PowerProfile::BatterySaver, true) => {
            "Runs less often, pauses on battery or a locked screen, and lets chat turns sleep on battery."
        }
        (PowerProfile::BatterySaver, false) => "Background work runs less often.",
    }
}

fn state_line(status: &PowerStatus) -> String {
    let profile = status.profile();
    if status.paused {
        let cause = match profile {
            PowerProfile::BatterySaver if status.on_battery == Some(true) => "On battery",
            PowerProfile::BatterySaver => "Screen locked",
            PowerProfile::Performance | PowerProfile::Balanced => "Low Power Mode",
        };
        return format!("{cause}: background work is paused");
    }
    let work = if profile == PowerProfile::BatterySaver {
        "background work runs less often"
    } else {
        "background work is running"
    };
    match status.on_battery {
        Some(true) => format!("On battery: {work}"),
        Some(false) => format!("On mains power: {work}"),
        None => {
            let mut line = work.to_owned();
            line[..1].make_ascii_uppercase();
            line
        }
    }
}

#[cfg(test)]
#[path = "power_settings/tests.rs"]
mod tests;
