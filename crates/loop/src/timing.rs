//! How long each stage of a run took, for the plan output (OT plan 01a25cdf).
//!
//! A line that ends a stage carries its duration; [`Timings`] adds the stages up so the run's
//! last line before `run settled` can total them. Totals cover the current attempt of the run.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Which kind of command list a stage runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The `setup` list of the repository's `.openthrottle/worktree.json`.
    WorktreeSetup,
    /// The loop's own setup list.
    Setup,
    /// A task's own validation.
    Validation,
    /// The final gate on the squashed head.
    Final,
}

impl Stage {
    /// The tag on the stage's output lines, and what the failure reason calls the list.
    pub(crate) fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::WorktreeSetup => ("worktree setup", "worktree setup"),
            Self::Setup => ("setup", "setup"),
            Self::Validation => ("validate", "validation"),
            Self::Final => ("validate", "final validation"),
        }
    }
}

/// `13m 02s`, `5s`, `1h 02m 03s`: whole seconds, rounded.
pub(crate) fn format(duration: Duration) -> String {
    let secs = duration.as_secs() + u64::from(duration.subsec_millis() >= 500);
    let (hours, minutes, seconds) = (secs / 3600, secs % 3600 / 60, secs % 60);
    if hours > 0 {
        format!("{hours}h {minutes:02}m {seconds:02}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Totals {
    setup: Duration,
    agent: Duration,
    validation: Duration,
    final_gate: Duration,
    squash: Duration,
    /// The task in hand: its agent turns and its validation.
    task_agent: Duration,
    task_validation: Duration,
    /// What the agent's turns cost, when the driver reported it: the run's, and the task in hand's.
    cost: Option<f64>,
    task_cost: Option<f64>,
    /// The run's agent turns that ran to an end and reported no cost: they make `cost` a floor.
    uncosted: u32,
    /// The "cost ceiling cannot apply" notice was written (once per run attempt).
    cost_notice: bool,
}

/// One run attempt's clock and per-stage totals.
#[derive(Debug)]
pub(crate) struct Timings {
    started: Instant,
    totals: Mutex<Totals>,
}

impl Timings {
    pub(crate) fn start() -> Self {
        Self {
            started: Instant::now(),
            totals: Mutex::new(Totals::default()),
        }
    }

    fn with(&self, change: impl FnOnce(&mut Totals)) {
        change(&mut self.totals.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn get(&self) -> Totals {
        *self.totals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new task begins: its own agent and validation times start from zero.
    pub(crate) fn begin_task(&self) {
        self.with(|t| {
            t.task_agent = Duration::ZERO;
            t.task_validation = Duration::ZERO;
            t.task_cost = None;
        });
    }

    /// One agent turn's cost: the CLI's session total at its last result, so a turn that ended
    /// more than once is counted once. A driver that reports none adds nothing.
    pub(crate) fn add_cost(&self, cost: Option<f64>) {
        let Some(cost) = cost else { return };
        self.with(|t| {
            t.cost = Some(t.cost.unwrap_or(0.0) + cost);
            t.task_cost = Some(t.task_cost.unwrap_or(0.0) + cost);
        });
    }

    /// One agent turn ran to its end and reported no cost: the run's spend is now only known
    /// as a floor. Returns whether this is the first such turn of a run that has no known cost
    /// at all and no notice written yet, so the caller writes the "cannot apply" line once.
    pub(crate) fn add_uncosted(&self) -> bool {
        let mut first = false;
        self.with(|t| {
            t.uncosted = t.uncosted.saturating_add(1);
            if t.cost.is_none() && !t.cost_notice {
                t.cost_notice = true;
                first = true;
            }
        });
        first
    }

    /// What the run's turns are known to have cost (`$0` before any reported one) and how many
    /// turns reported no cost.
    pub(crate) fn run_cost(&self) -> (f64, u32) {
        let t = self.get();
        (t.cost.unwrap_or(0.0), t.uncosted)
    }

    /// A race candidate's clock, which starts knowing what the run has spent so far, so the
    /// run's cost ceiling holds it too.
    pub(crate) fn for_candidate(run: &Self) -> Self {
        let spent = run.get();
        let timings = Self::start();
        timings.with(|t| {
            t.cost = spent.cost;
            t.uncosted = spent.uncosted;
            // The run speaks of an unknown cost, not each candidate.
            t.cost_notice = true;
        });
        timings
    }

    pub(crate) fn add_agent(&self, took: Duration) {
        self.with(|t| {
            t.agent += took;
            t.task_agent += took;
        });
    }

    pub(crate) fn add_stage(&self, stage: Stage, took: Duration) {
        self.with(|t| match stage {
            Stage::WorktreeSetup | Stage::Setup => t.setup += took,
            Stage::Validation => {
                t.validation += took;
                t.task_validation += took;
            }
            Stage::Final => t.final_gate += took,
        });
    }

    /// The task in hand's agent and validation time so far.
    pub(crate) fn task_times(&self) -> (Duration, Duration) {
        let t = self.get();
        (t.task_agent, t.task_validation)
    }

    pub(crate) fn add_squash(&self, took: Duration) {
        self.with(|t| t.squash += took);
    }

    /// `agent 13m 02s, validation 5m 52s, $0.40`: the task in hand (the cost when known).
    pub(crate) fn task_summary(&self) -> String {
        let t = self.get();
        let mut line = format!(
            "agent {}, validation {}",
            format(t.task_agent),
            format(t.task_validation)
        );
        if let Some(cost) = t.task_cost {
            line.push_str(&format!(", ${cost:.2}"));
        }
        line
    }

    /// The line before `run settled`: totals per stage kind and for the whole attempt.
    pub(crate) fn summary_line(&self) -> String {
        let t = self.get();
        format!(
            "[loop] run timing: agent {}, validation {}, final gate {}, setup {}, squash {}, \
             total {}{}",
            format(t.agent),
            format(t.validation),
            format(t.final_gate),
            format(t.setup),
            format(t.squash),
            format(self.started.elapsed()),
            t.cost
                .map_or_else(String::new, |cost| format!(", ${cost:.2}"))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_minutes_and_seconds() {
        assert_eq!(format(Duration::from_millis(400)), "0s");
        assert_eq!(format(Duration::from_secs(42)), "42s");
        assert_eq!(format(Duration::from_secs(13 * 60 + 2)), "13m 02s");
        assert_eq!(format(Duration::from_secs(16 * 60 + 27)), "16m 27s");
        assert_eq!(format(Duration::from_secs(3723)), "1h 02m 03s");
    }

    #[test]
    fn a_tasks_cost_is_the_sum_of_its_turns_and_shows_only_when_known() {
        let timings = Timings::start();
        timings.add_cost(None);
        assert_eq!(timings.task_summary(), "agent 0s, validation 0s");
        timings.add_cost(Some(0.25));
        timings.add_cost(Some(0.15));
        assert_eq!(timings.task_summary(), "agent 0s, validation 0s, $0.40");
        timings.begin_task();
        assert_eq!(timings.task_summary(), "agent 0s, validation 0s");
        assert!(timings.summary_line().ends_with(", $0.40"));
    }

    #[test]
    fn unknown_costs_are_counted_apart_and_noticed_once() {
        let timings = Timings::start();
        assert_eq!(timings.run_cost(), (0.0, 0));
        assert!(timings.add_uncosted(), "the first unknown cost is noticed");
        assert!(!timings.add_uncosted(), "and only once");
        timings.add_cost(Some(1.5));
        assert_eq!(timings.run_cost(), (1.5, 2));

        // A run whose driver did report cost first gets no notice.
        let reported = Timings::start();
        reported.add_cost(Some(0.5));
        assert!(!reported.add_uncosted());
        let candidate = Timings::for_candidate(&reported);
        assert_eq!(candidate.run_cost(), (0.5, 1));
        assert!(!candidate.add_uncosted());
    }

    #[test]
    fn a_task_starts_from_zero_but_the_run_keeps_adding_up() {
        let timings = Timings::start();
        timings.add_agent(Duration::from_secs(60));
        timings.add_stage(Stage::Validation, Duration::from_secs(30));
        assert_eq!(timings.task_summary(), "agent 1m 00s, validation 30s");
        timings.begin_task();
        timings.add_agent(Duration::from_secs(5));
        timings.add_stage(Stage::Final, Duration::from_secs(10));
        assert_eq!(timings.task_summary(), "agent 5s, validation 0s");
        let line = timings.summary_line();
        assert!(
            line.starts_with(
                "[loop] run timing: agent 1m 05s, validation 30s, final gate 10s, setup 0s, \
                 squash 0s, total "
            ),
            "{line}"
        );
    }
}
