//! Keeping otd's own helpers current: the program that streams simulators and the server that runs on
//! Android devices.
//!
//! Each has one version that this otd wants, its **pin**. The server is compiled into this crate, so its
//! pin is the hash of its contents; what is put on another machine is pinned to otd's version. Before a
//! helper is used, [`keep_current`] compares what is installed with the pin, installs the pinned version
//! when it is not there, and only then removes the others. A new otd thus updates its helpers the next
//! time they are used, wherever they are.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::device::HostDeviceId;

/// One of otd's own programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Helper {
    /// Streams simulators ([`crate::simulator_helper`]). It is part of `otd`.
    Simulator,
    /// Runs on an Android device and sends its screen.
    AndroidServer,
}

/// How a helper stands against its pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperState {
    Current,
    /// Another version is there. It is replaced before the next use.
    Stale,
    /// It was never put there. It is before the first use.
    Missing,
    /// It is being put there; this is what is going on.
    Updating(String),
    /// It could not be put there, or not be looked for, and why.
    Failed(String),
}

/// A helper in one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelperStatus {
    pub helper: Helper,
    /// The Android device it is on, with its name; none for the machine's own copy.
    pub device: Option<(HostDeviceId, String)>,
    pub installed: Option<String>,
    pub wanted: String,
    pub state: HelperState,
}

/// A platform tool on a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolVersion {
    /// "Xcode", "simctl".
    pub name: &'static str,
    /// None when it is not installed, or did not say.
    pub version: Option<String>,
    /// Why it did not say.
    pub problem: Option<String>,
}

/// What a machine has of everything devices need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineVersions {
    /// None for this one.
    pub machine: Option<String>,
    pub tools: Vec<ToolVersion>,
    pub helpers: Vec<HelperStatus>,
    /// Why it could not be asked.
    pub problem: Option<String>,
}

/// Somewhere one helper is installed.
pub(crate) trait Place: Sync {
    /// The versions that are there whole, the newest first.
    fn installed(&self) -> impl Future<Output = Result<Vec<String>, String>> + Send;
    /// Put the pinned version there, beside any other.
    fn install(&self) -> impl Future<Output = Result<(), String>> + Send;
    /// Remove every version but the pinned one.
    fn remove_others(&self) -> impl Future<Output = Result<(), String>> + Send;
}

/// Make sure that the version `pin` is at `place`. `step` is told what is going on, once there is
/// something to do. The old version goes only after the new one is seen there, so a failure leaves it.
pub(crate) async fn keep_current(
    place: &impl Place,
    pin: &str,
    step: impl Fn(&str) + Send + Sync,
) -> Result<(), String> {
    let is_pinned = |versions: &[String]| versions.iter().any(|version| version == pin);
    let before = place.installed().await?;
    if is_pinned(&before) {
        return Ok(());
    }
    step(if before.is_empty() {
        "Installing"
    } else {
        "Updating"
    });
    place.install().await?;
    if !is_pinned(&place.installed().await?) {
        return Err("it was installed but is not there".to_owned());
    }
    // One that stays takes some space and is never used.
    let _ = place.remove_others().await;
    Ok(())
}

/// The version to show and how it stands, from what is there and what was last done about it.
pub(crate) fn standing(
    installed: &[String],
    pin: &str,
    work: Option<Work>,
) -> (Option<String>, HelperState) {
    let current = installed.iter().find(|version| *version == pin);
    let state = match (work, current) {
        (Some(Work::Running(step)), _) => HelperState::Updating(step),
        (_, Some(_)) => HelperState::Current,
        (Some(Work::Failed(why)), None) => HelperState::Failed(why),
        (None, None) if installed.is_empty() => HelperState::Missing,
        (None, None) => HelperState::Stale,
    };
    (current.or_else(|| installed.first()).cloned(), state)
}

/// What is or was last done about a helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Running(String),
    Failed(String),
}

/// The [`Work`] on several helpers. A clone shares it.
#[derive(Debug)]
pub(crate) struct Progress<K>(Arc<Mutex<BTreeMap<K, Work>>>);

impl<K> Clone for Progress<K> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<K> Default for Progress<K> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<K: Ord + Clone> Progress<K> {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<K, Work>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn of(&self, key: &K) -> Option<Work> {
        self.lock().get(key).cloned()
    }

    /// What is going on now with any of them.
    pub(crate) fn running(&self) -> Option<String> {
        self.lock().values().find_map(|work| match work {
            Work::Running(step) => Some(step.clone()),
            Work::Failed(_) => None,
        })
    }

    /// [`keep_current`], followed under `key`. `name` is what the helper is called in a step.
    pub(crate) async fn keep_current(
        &self,
        key: K,
        name: &str,
        place: &impl Place,
        pin: &str,
    ) -> Result<(), String>
    where
        K: Send + Sync,
    {
        // Whoever waits may stop waiting, which ends this too.
        let _stopped = Stopped(self, key.clone());
        let kept = keep_current(place, pin, |step| {
            let step = Work::Running(format!("{step} {name}…"));
            self.lock().insert(key.clone(), step);
        })
        .await;
        match &kept {
            Ok(()) => self.lock().remove(&key),
            Err(why) => self.lock().insert(key.clone(), Work::Failed(why.clone())),
        };
        kept
    }
}

/// Nothing is running any more once this is dropped.
struct Stopped<'a, K: Ord + Clone>(&'a Progress<K>, K);

impl<K: Ord + Clone> Drop for Stopped<'_, K> {
    fn drop(&mut self) {
        let mut works = self.0.lock();
        if matches!(works.get(&self.1), Some(Work::Running(_))) {
            works.remove(&self.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs into a list, and writes down what it was asked.
    #[derive(Default)]
    struct FakeInstaller {
        there: Mutex<Vec<String>>,
        did: Mutex<Vec<&'static str>>,
        /// Why an install fails.
        broken: Option<&'static str>,
        /// An install says it worked and puts nothing there.
        lies: bool,
        /// What was going on during the install.
        seen: Mutex<Option<Work>>,
        progress: Progress<u8>,
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().expect("not poisoned")
    }

    impl Place for FakeInstaller {
        async fn installed(&self) -> Result<Vec<String>, String> {
            Ok(lock(&self.there).clone())
        }

        async fn install(&self) -> Result<(), String> {
            lock(&self.did).push("install");
            *lock(&self.seen) = self.progress.of(&1);
            if let Some(why) = self.broken {
                return Err(why.to_owned());
            }
            if !self.lies {
                lock(&self.there).insert(0, "2".to_owned());
            }
            Ok(())
        }

        async fn remove_others(&self) -> Result<(), String> {
            lock(&self.did).push("remove");
            lock(&self.there).retain(|version| version == "2");
            Ok(())
        }
    }

    fn with(versions: &[&str]) -> FakeInstaller {
        FakeInstaller {
            there: Mutex::new(versions.iter().map(|&v| v.to_owned()).collect()),
            ..FakeInstaller::default()
        }
    }

    async fn keep(place: &FakeInstaller) -> Result<(), String> {
        let kept = place.progress.keep_current(1, "the helper", place, "2");
        kept.await
    }

    fn state(place: &FakeInstaller) -> HelperState {
        standing(&lock(&place.there), "2", place.progress.of(&1)).1
    }

    #[tokio::test]
    async fn a_missing_or_stale_helper_is_installed_before_use_and_the_old_one_removed_after() {
        for (there, before, step) in [
            (&[][..], HelperState::Missing, "Installing the helper…"),
            (&["1", "0"][..], HelperState::Stale, "Updating the helper…"),
        ] {
            let place = with(there);
            assert_eq!(state(&place), before);
            keep(&place).await.expect("is installed");
            assert_eq!(*lock(&place.did), ["install", "remove"]);
            assert_eq!(*lock(&place.there), ["2"]);
            let seen = lock(&place.seen).clone();
            assert_eq!(seen, Some(Work::Running(step.to_owned())));
            assert_eq!(state(&place), HelperState::Current);

            keep(&place).await.expect("is there");
            assert_eq!(lock(&place.did).len(), 2, "a current one is left alone");
        }
    }

    #[tokio::test]
    async fn an_install_that_fails_leaves_the_old_version_and_says_why() {
        for (broken, lies, said) in [
            (Some("no space"), false, "no space"),
            (None, true, "it was installed but is not there"),
        ] {
            let place = FakeInstaller {
                broken,
                lies,
                ..with(&["1"])
            };
            assert_eq!(keep(&place).await, Err(said.to_owned()));
            assert_eq!(*lock(&place.did), ["install"], "nothing is removed");
            assert_eq!(*lock(&place.there), ["1"]);
            assert_eq!(state(&place), HelperState::Failed(said.to_owned()));
        }
    }

    #[test]
    fn work_nobody_waits_for_any_more_is_not_running() {
        let progress = Progress::<u8>::default();
        let stopped = Stopped(&progress, 1);
        let step = Work::Running("Installing".to_owned());
        progress.lock().insert(1, step);
        assert!(progress.running().is_some());
        drop(stopped);
        assert_eq!(progress.running(), None);
    }
}
