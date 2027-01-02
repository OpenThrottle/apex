//! A [`Power`] for tests: records what it was asked and touches nothing.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{Awake, DisplayAwake, DisplayHold, HostState, Power, PowerError};

#[derive(Debug, Default)]
struct State {
    wake: Option<i64>,
    wake_calls: usize,
    needs_admin: bool,
    host: HostState,
    display_failure: Option<String>,
    /// One flag per display hold not yet dropped: whether it still works.
    display: Vec<Arc<AtomicBool>>,
}

/// Records the wake it was given and counts live [`Awake`] and [`DisplayAwake`] holds, each
/// apart. Clones share state.
#[derive(Clone, Debug, Default)]
pub struct FakePower {
    state: Arc<Mutex<State>>,
    holds: Arc<AtomicUsize>,
}

/// Counts down the live holds when dropped.
struct Hold(Arc<AtomicUsize>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A display hold: leaves the list when dropped.
struct FakeDisplayHold {
    alive: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
}

impl DisplayHold for FakeDisplayHold {
    fn is_alive(&mut self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for FakeDisplayHold {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .display
            .retain(|alive| !Arc::ptr_eq(alive, &self.alive));
    }
}

impl FakePower {
    /// One that refuses to schedule a wake, as a non-root `otd` on a Mac does.
    #[must_use]
    pub fn needs_admin() -> Self {
        let fake = Self::default();
        fake.lock().needs_admin = true;
        fake
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Make every later `host_state` answer `state`; unknown until then.
    pub fn set_host_state(&self, state: HostState) {
        self.lock().host = state;
    }

    /// The wake it holds now.
    #[must_use]
    pub fn wake(&self) -> Option<i64> {
        self.lock().wake
    }

    /// How many times `set_wake` was called.
    #[must_use]
    pub fn wake_calls(&self) -> usize {
        self.lock().wake_calls
    }

    /// How many [`Awake`] holds are alive.
    #[must_use]
    pub fn holds(&self) -> usize {
        self.holds.load(Ordering::SeqCst)
    }

    /// How many [`DisplayAwake`] holds still work: neither dropped nor ended.
    #[must_use]
    pub fn display_holds(&self) -> usize {
        self.lock()
            .display
            .iter()
            .filter(|alive| alive.load(Ordering::SeqCst))
            .count()
    }

    /// Make every later `keep_display_awake` fail with `cause`; `None` lets it work again.
    pub fn fail_display(&self, cause: Option<&str>) {
        self.lock().display_failure = cause.map(str::to_owned);
    }

    /// End every live [`DisplayAwake`] hold, as when someone kills `caffeinate`.
    pub fn end_display_holds(&self) {
        for alive in &self.lock().display {
            alive.store(false, Ordering::SeqCst);
        }
    }
}

impl Power for FakePower {
    fn supported(&self) -> bool {
        true
    }

    fn host_state(&self) -> HostState {
        self.lock().host
    }

    fn set_wake(&self, at: Option<i64>) -> Result<(), PowerError> {
        let mut state = self.lock();
        state.wake_calls += 1;
        if state.needs_admin && at.is_some() {
            return Err(PowerError::NeedsAdmin);
        }
        state.wake = at;
        Ok(())
    }

    fn pending_wake(&self) -> Option<i64> {
        self.lock().wake
    }

    fn keep_awake(&self, _reason: &str) -> Result<Awake, PowerError> {
        self.holds.fetch_add(1, Ordering::SeqCst);
        Ok(Awake::new(Hold(self.holds.clone())))
    }

    fn keep_display_awake(&self) -> Result<DisplayAwake, PowerError> {
        let mut state = self.lock();
        if let Some(cause) = &state.display_failure {
            return Err(PowerError::Failed(cause.clone()));
        }
        let alive = Arc::new(AtomicBool::new(true));
        state.display.push(alive.clone());
        Ok(DisplayAwake::new(FakeDisplayHold {
            alive,
            state: self.state.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_holds_are_counted_apart_from_the_others() {
        let power = FakePower::default();
        let awake = power.keep_awake("test").expect("hold");
        let display = power.keep_display_awake().expect("display hold");
        assert_eq!((power.holds(), power.display_holds()), (1, 1));
        drop(awake);
        assert_eq!((power.holds(), power.display_holds()), (0, 1));
        drop(display);
        assert_eq!((power.holds(), power.display_holds()), (0, 0));
    }

    #[test]
    fn a_display_hold_can_end_and_be_taken_again() {
        let power = FakePower::default();
        let mut first = power.keep_display_awake().expect("first");
        assert!(first.is_alive());
        power.end_display_holds();
        assert!(!first.is_alive());
        assert_eq!(power.display_holds(), 0);
        let mut second = power.keep_display_awake().expect("second");
        drop(first);
        assert!(second.is_alive());
        assert_eq!(power.display_holds(), 1);
    }

    #[test]
    fn a_display_hold_can_fail_to_start() {
        let power = FakePower::default();
        power.fail_display(Some("no caffeinate"));
        assert_eq!(
            power.keep_display_awake().err(),
            Some(PowerError::Failed("no caffeinate".to_owned()))
        );
        assert_eq!(power.display_holds(), 0);
        power.fail_display(None);
        assert!(power.keep_display_awake().is_ok());
    }
}
