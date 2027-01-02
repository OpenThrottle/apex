//! How the background loops are paced (OT plan 01a2d21b): the one place `power.profile` and the
//! host's power state are turned into "how long until the next pass" and "not now".
//!
//! Each loop holds a [`Pace`] and waits on [`Pace::due`] instead of a timer. The interval is the
//! loop's own (from [`crate::Config`]), stretched by [`interval`] under Battery saver; [`paused`]
//! says when optional work waits. A change of either reaches a waiting loop at once. A loop that
//! fell due during a pause runs once when the pause ends, and the loops start
//! [`crate::Config::resume_stagger`] apart.
//!
//! Only the loops named in [`Background`] are paced. Running turns, loops, automations and what the
//! user asks for directly (Refresh, Pull now, Check for updates) never come through here.

use std::time::Duration;

use ot_api::PowerStatus;
use ot_api::domain::{PowerProfile, SettingKey};
use ot_power::HostState;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::Service;

/// A background loop the profile paces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Background {
    RepositoryPull,
    UsageScan,
    /// Auto-settle's check for merged pull requests.
    SettledPullRequests,
    WorktreeReap,
    UpdateCheck,
    /// The look for a local endpoint's models at start; it has no interval.
    LocalModels,
    /// It wakes agents, so it slows and never pauses.
    PullRequestWatch,
}

impl Background {
    const fn optional(self) -> bool {
        !matches!(self, Self::PullRequestWatch)
    }

    /// What Battery saver multiplies the interval by.
    const fn saver_factor(self) -> u32 {
        match self {
            Self::RepositoryPull => 4,
            Self::PullRequestWatch => 5,
            Self::UsageScan => 6,
            Self::SettledPullRequests
            | Self::WorktreeReap
            | Self::UpdateCheck
            | Self::LocalModels => 2,
        }
    }

    /// Its turn to start after a pause: this many staggers later.
    const fn place(self) -> u32 {
        match self {
            Self::LocalModels => 0,
            Self::UsageScan => 1,
            Self::RepositoryPull => 2,
            Self::SettledPullRequests => 3,
            Self::UpdateCheck => 4,
            Self::WorktreeReap => 5,
            Self::PullRequestWatch => 6,
        }
    }
}

/// What the pacing depends on. Until it was first read: Balanced, on a host of which nothing is
/// known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Conditions {
    pub(crate) profile: PowerProfile,
    pub(crate) host: HostState,
}

/// How long `which` waits between passes, where `base` is its usual interval.
fn interval(profile: PowerProfile, which: Background, base: Duration) -> Duration {
    match profile {
        PowerProfile::Performance | PowerProfile::Balanced => base,
        PowerProfile::BatterySaver => base.saturating_mul(which.saver_factor()),
    }
}

/// Whether `which` must wait. What is unknown about the host never pauses anything.
fn paused(conditions: Conditions, which: Background) -> bool {
    let host = conditions.host;
    which.optional()
        && match conditions.profile {
            PowerProfile::Performance => false,
            PowerProfile::Balanced => host.low_power == Some(true),
            PowerProfile::BatterySaver => {
                host.on_battery == Some(true) || host.locked == Some(true)
            }
        }
}

/// One loop's place in time.
#[derive(Debug)]
pub(crate) struct Pace {
    which: Background,
    base: Duration,
    /// When the first pass is due.
    first: Instant,
    last: Option<Instant>,
    stagger: Duration,
    /// A pause was seen and its end has not been.
    held: bool,
    /// No pass before this: its turn after a pause.
    not_before: Option<Instant>,
    conditions: watch::Receiver<Conditions>,
}

impl Pace {
    fn new(
        which: Background,
        base: Duration,
        first: Duration,
        stagger: Duration,
        conditions: watch::Receiver<Conditions>,
    ) -> Self {
        Self {
            which,
            base: base.max(Duration::from_millis(1)),
            first: Instant::now() + first,
            last: None,
            stagger,
            held: false,
            not_before: None,
            conditions,
        }
    }

    /// Wait until the next pass is due and may run. Safe to drop and call again.
    pub(crate) async fn due(&mut self) {
        loop {
            let conditions = *self.conditions.borrow_and_update();
            if paused(conditions, self.which) {
                self.held = true;
                self.not_before = None;
                if self.conditions.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                continue;
            }
            let now = Instant::now();
            if self.held {
                self.held = false;
                self.not_before = Some(now + self.stagger * self.which.place());
            }
            let due = self.last.map_or(self.first, |last| {
                last + interval(conditions.profile, self.which, self.base)
            });
            let at = self.not_before.map_or(due, |turn| due.max(turn));
            if at <= now {
                self.last = Some(now);
                self.not_before = None;
                return;
            }
            tokio::select! {
                () = tokio::time::sleep_until(at) => {}
                Ok(()) = self.conditions.changed() => {}
            }
        }
    }
}

impl Service {
    /// The pace of one loop: its first pass `first` from now, then every `base`, as the profile
    /// has it.
    pub(crate) fn pace(&self, which: Background, base: Duration, first: Duration) -> Pace {
        Pace::new(
            which,
            base,
            first,
            self.config.resume_stagger,
            self.background.subscribe(),
        )
    }

    /// Read `power.profile` and the host's state, and tell the loops when either changed. A setting
    /// that cannot be read leaves the profile as it was.
    pub(crate) async fn refresh_background(&self) {
        let profile = match self
            .store
            .resolve_setting(SettingKey::PowerProfile, None)
            .await
        {
            Ok(resolved) => resolved.value.as_str().and_then(PowerProfile::parse),
            Err(err) => {
                tracing::warn!(%err, "could not read the power profile");
                None
            }
        };
        let host = self.config.power.host_state();
        self.background.send_if_modified(|conditions| {
            let next = Conditions {
                profile: profile.unwrap_or(conditions.profile),
                host,
            };
            let changed = *conditions != next;
            if changed {
                tracing::debug!(profile = next.profile.as_str(), ?host, "power conditions");
                *conditions = next;
            }
            changed
        });
    }

    /// `power.get`: read the host now, so what is answered is also what the loops go by.
    pub(crate) async fn power_status(&self) -> PowerStatus {
        self.refresh_background().await;
        let conditions = *self.background.borrow();
        PowerStatus {
            profile: conditions.profile.as_str().to_owned(),
            supported: self.config.power.supported(),
            on_battery: conditions.host.on_battery,
            low_power: conditions.host.low_power,
            locked: conditions.host.locked,
            // Every optional loop waits on the same conditions.
            paused: paused(conditions, Background::RepositoryPull),
            during_turns: self.keep_awake_setting().during_turns,
        }
    }

    /// Look at the host every [`crate::Config::power_look_every`]: it announces no change itself.
    pub(crate) async fn power_look_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let every = self.config.power_look_every.max(Duration::from_millis(1));
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => self.refresh_background().await,
                _ = shutdown.changed() => {}
            }
        }
    }
}

#[cfg(test)]
#[path = "background/tests.rs"]
mod tests;
