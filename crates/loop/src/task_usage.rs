//! What the runner keeps of the task attempt in hand, for its `task_attempts` row (plan 01a28f12),
//! and the conversions from a driver's report to the stored shapes. The row's writes are the
//! runner's; a write that fails is logged and never fails the task.

use std::sync::{Mutex, PoisonError};

use ot_agents::{Outcome, TokenUsage};
use ot_store::domain::{SessionId, TaskCheckOutcome, TurnOutcome, TurnTokens};

/// The attempt open in a run's context: what its row is finished with when the attempt returns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AttemptLog {
    pub(crate) id: SessionId,
    pub(crate) check: Option<TaskCheckOutcome>,
    pub(crate) winner: Option<u32>,
    /// The first model a turn reported, for an attempt that began with none.
    pub(crate) model: Option<String>,
}

/// The attempt in hand, if any; shared by the runner's steps through `&Ctx`.
#[derive(Debug, Default)]
pub(crate) struct AttemptSlot(Mutex<Option<AttemptLog>>);

impl AttemptSlot {
    /// A slot already holding attempt `id`: a race candidate's turns belong to the race's.
    pub(crate) fn of(id: Option<SessionId>) -> Self {
        let slot = Self::default();
        if let Some(id) = id {
            slot.begin(id);
        }
        slot
    }

    fn with<T>(&self, change: impl FnOnce(&mut Option<AttemptLog>) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Attempt `id` begins; one left open by an earlier step is dropped.
    pub(crate) fn begin(&self, id: SessionId) {
        self.with(|slot| {
            *slot = Some(AttemptLog {
                id,
                check: None,
                winner: None,
                model: None,
            });
        });
    }

    pub(crate) fn id(&self) -> Option<SessionId> {
        self.with(|slot| slot.as_ref().map(|log| log.id))
    }

    /// The task's validation ended as `outcome`; the latest one counts.
    pub(crate) fn set_check(&self, outcome: TaskCheckOutcome) {
        self.with(|slot| {
            if let Some(log) = slot {
                log.check = Some(outcome);
            }
        });
    }

    pub(crate) fn set_winner(&self, candidate: u32) {
        self.with(|slot| {
            if let Some(log) = slot {
                log.winner = Some(candidate);
            }
        });
    }

    /// A model a turn reported; the first non-empty one is kept.
    pub(crate) fn note_model(&self, model: Option<&str>) {
        let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
            return;
        };
        self.with(|slot| {
            if let Some(log) = slot
                && log.model.is_none()
            {
                log.model = Some(model.to_owned());
            }
        });
    }

    /// Close attempt `id`, returning what it kept; `None` when the slot holds another (or none).
    pub(crate) fn take(&self, id: SessionId) -> Option<AttemptLog> {
        self.with(|slot| {
            if slot.as_ref().is_some_and(|log| log.id == id) {
                slot.take()
            } else {
                None
            }
        })
    }
}

/// A driver's token usage as a turn stores it.
pub(crate) fn tokens(usage: Option<TokenUsage>) -> Option<TurnTokens> {
    usage.map(|usage| TurnTokens {
        input: usage.input,
        output: usage.output,
        cache_read: usage.cache_read,
        cache_write: usage.cache_creation,
    })
}

/// How a turn ended, as stored: a cancel wins over the error it is reported as.
pub(crate) fn turn_outcome(outcome: &Outcome, cancelled: bool, timed_out: bool) -> TurnOutcome {
    if cancelled {
        return TurnOutcome::Cancelled;
    }
    if timed_out {
        return TurnOutcome::TimedOut;
    }
    match outcome {
        Outcome::Success => TurnOutcome::Success,
        Outcome::Error { .. } | Outcome::ContextOverflow { .. } => TurnOutcome::Error,
        Outcome::UsageLimited(_) => TurnOutcome::UsageLimited,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn a_slot_closes_only_its_own_attempt_and_keeps_the_first_model() {
        let slot = AttemptSlot::default();
        let id = SessionId::from(Uuid::now_v7());
        slot.begin(id);
        slot.note_model(Some(" "));
        slot.note_model(Some("m-1"));
        slot.note_model(Some("m-2"));
        slot.set_check(TaskCheckOutcome::Failed);
        slot.set_check(TaskCheckOutcome::PassedAfterFix);
        assert_eq!(slot.take(SessionId::from(Uuid::now_v7())), None);
        let log = slot.take(id);
        assert_eq!(
            log,
            Some(AttemptLog {
                id,
                check: Some(TaskCheckOutcome::PassedAfterFix),
                winner: None,
                model: Some("m-1".to_owned()),
            })
        );
        assert_eq!(slot.id(), None);
    }

    #[test]
    fn unreported_usage_stays_unknown() {
        assert_eq!(tokens(None), None);
        assert_eq!(
            turn_outcome(
                &Outcome::Error {
                    message: "x".into()
                },
                true,
                false
            ),
            TurnOutcome::Cancelled
        );
        assert_eq!(
            turn_outcome(
                &Outcome::Error {
                    message: "x".into()
                },
                false,
                true
            ),
            TurnOutcome::TimedOut
        );
    }
}
