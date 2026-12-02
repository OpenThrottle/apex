//! A [`Power`] for tests: records what it was asked and touches nothing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{Awake, Power, PowerError};

#[derive(Debug, Default)]
struct State {
    wake: Option<i64>,
    wake_calls: usize,
    needs_admin: bool,
}

/// Records the wake it was given and counts live [`Awake`] holds. Clones share state.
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
}

impl Power for FakePower {
    fn supported(&self) -> bool {
        true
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
}
