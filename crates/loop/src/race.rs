//! Race-and-judge (OT plan 01a24a2c): one task run on several drivers or models, each in its own
//! worktree, and the best result picked without a human reading the diffs.
//!
//! This module is the part that needs no git and no agent: the `run.race` config, the scoring and
//! the cost guardrails, the engine that runs the candidates at most [`MAX_PARALLEL`] at a time, and
//! the report written to the plan output. The runner supplies what one candidate does (a worktree,
//! an agent turn, job-owned validation) as the closure [`run_race`] calls.
//!
//! The pick: a candidate is *eligible* when it finished, committed and stayed within its caps. Of
//! the eligible ones, those whose validation passed are ranked by the smaller diff (changed lines),
//! then by fewer files. Candidates still tied are split by [`Tiebreak`]. When none passes
//! validation the race is [`Verdict::Blocked`]: nothing is picked automatically.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::Semaphore;

/// The fewest candidates a race has.
pub(crate) const MIN_CANDIDATES: usize = 2;
/// The most candidates a race has.
pub(crate) const MAX_CANDIDATES: usize = 4;
/// How many candidates work at once: each is a full agent turn plus a full validation pass.
pub(crate) const MAX_PARALLEL: usize = 2;

const MICROS: f64 = 1_000_000.0;

/// One driver and model a task is raced on.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RaceCandidate {
    pub driver: String,
    #[serde(default)]
    pub model: Option<String>,
}

impl RaceCandidate {
    /// `claude/opus`, or `claude` when no model is pinned.
    pub(crate) fn label(&self) -> String {
        match &self.model {
            Some(model) => format!("{}/{model}", self.driver),
            None => self.driver.clone(),
        }
    }
}

/// How candidates that tie on validation, diff lines and files are split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tiebreak {
    /// The cheaper candidate wins (a candidate with no reported cost loses to one with a cost).
    #[default]
    Cheapest,
    /// The one that finished sooner wins.
    Fastest,
    /// An LLM grader. It is not calibrated (the F1 judge scored kappa 0.25 against the 0.6 bar),
    /// so it is accepted in the config but the runner falls back to `Cheapest` and says so.
    Grader,
}

/// A plan's `run.race` block, read by [`RunConfig::from_plan`](crate::RunConfig).
///
/// ```json
/// { "run": { "race": { "candidates": [{"driver": "claude", "model": "opus"}, {"driver": "codex"}],
///                      "maxCostUsd": 6.0, "candidateMaxCostUsd": 3.0, "timeoutMinutes": 45,
///                      "tiebreak": "cheapest", "keepLosers": false, "tasks": ["<task id>"] } } }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaceConfig {
    pub candidates: Vec<RaceCandidate>,
    /// The most the whole race may cost, in millionths of a dollar (so the config stays `Eq`).
    pub max_cost_micros: u64,
    /// The most one candidate may cost; `None` is `max_cost / candidates`.
    pub candidate_max_cost_micros: Option<u64>,
    /// The longest one candidate may work (turns and validation); `None` leaves it to the lists'
    /// own timeouts.
    pub timeout: Option<Duration>,
    pub tiebreak: Tiebreak,
    /// Keep the losers' worktrees and branches instead of removing them (their diffs are kept as
    /// patches either way).
    pub keep_losers: bool,
    /// The tasks that race; empty races every task of the plan.
    pub tasks: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RaceSection {
    #[serde(default)]
    candidates: Vec<RaceCandidate>,
    #[serde(default)]
    max_cost_usd: Option<f64>,
    #[serde(default)]
    candidate_max_cost_usd: Option<f64>,
    #[serde(default)]
    timeout_minutes: Option<u64>,
    #[serde(default)]
    tiebreak: Tiebreak,
    #[serde(default)]
    keep_losers: bool,
    #[serde(default)]
    tasks: Vec<String>,
}

fn micros(usd: f64) -> u64 {
    // A config value: rounding to millionths of a dollar loses nothing that matters.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let micros = (usd * MICROS).round() as u64;
    micros
}

impl RaceConfig {
    /// Check a section; the error says what to fix.
    pub(crate) fn from_section(section: RaceSection) -> Result<Self, String> {
        let RaceSection {
            candidates,
            max_cost_usd,
            candidate_max_cost_usd,
            timeout_minutes,
            tiebreak,
            keep_losers,
            tasks,
        } = section;
        let candidates: Vec<RaceCandidate> = candidates
            .into_iter()
            .map(|c| RaceCandidate {
                driver: c.driver.trim().to_owned(),
                model: c
                    .model
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty()),
            })
            .collect();
        if !(MIN_CANDIDATES..=MAX_CANDIDATES).contains(&candidates.len()) {
            return Err(format!(
                "race needs {MIN_CANDIDATES} to {MAX_CANDIDATES} candidates, not {}",
                candidates.len()
            ));
        }
        for (i, candidate) in candidates.iter().enumerate() {
            if candidate.driver.is_empty() {
                return Err("a race candidate names no driver".to_owned());
            }
            if candidates[..i].contains(candidate) {
                return Err(format!(
                    "race candidate {} is listed twice",
                    candidate.label()
                ));
            }
        }
        let cost = |name: &str, usd: f64| -> Result<u64, String> {
            if usd.is_finite() && usd > 0.0 {
                Ok(micros(usd))
            } else {
                Err(format!("race {name} must be a positive number of dollars"))
            }
        };
        let max_cost_micros = match max_cost_usd {
            Some(usd) => cost("maxCostUsd", usd)?,
            None => return Err("race needs maxCostUsd: the most the whole race may cost".into()),
        };
        let candidate_max_cost_micros = candidate_max_cost_usd
            .map(|usd| cost("candidateMaxCostUsd", usd))
            .transpose()?;
        if timeout_minutes == Some(0) {
            return Err("race timeoutMinutes must be at least 1".to_owned());
        }
        Ok(Self {
            candidates,
            max_cost_micros,
            candidate_max_cost_micros,
            timeout: timeout_minutes.map(|m| Duration::from_secs(m * 60)),
            tiebreak,
            keep_losers,
            tasks: tasks.into_iter().map(|t| t.trim().to_owned()).collect(),
        })
    }

    /// Whether the task with this id races.
    pub(crate) fn applies_to(&self, task_id: &str) -> bool {
        self.tasks.is_empty() || self.tasks.iter().any(|t| t.eq_ignore_ascii_case(task_id))
    }

    /// The most one candidate may cost.
    pub(crate) fn candidate_cap_micros(&self) -> u64 {
        self.candidate_max_cost_micros
            .unwrap_or(self.max_cost_micros / self.candidates.len() as u64)
    }

    /// Refuse to start when the estimate for the whole race is over the cap. `estimate_usd` is the
    /// cost of one candidate's run from recent driver usage; `None` (no history) never refuses.
    #[cfg(test)]
    pub(crate) fn admit(&self, estimate_usd: Option<f64>) -> Result<(), String> {
        let Some(each) = estimate_usd else {
            return Ok(());
        };
        let total = micros(each) * self.candidates.len() as u64;
        if total > self.max_cost_micros {
            return Err(format!(
                "estimated ${:.2} for {} candidates is over the race cap of ${:.2}",
                total as f64 / MICROS,
                self.candidates.len(),
                self.max_cost_micros as f64 / MICROS
            ));
        }
        Ok(())
    }
}

/// What the race has spent, shared by its candidates.
#[derive(Debug)]
pub(crate) struct Budget {
    spent: AtomicU64,
    max: u64,
    candidate_cap: u64,
}

impl Budget {
    pub(crate) fn new(config: &RaceConfig) -> Self {
        Self {
            spent: AtomicU64::new(0),
            max: config.max_cost_micros,
            candidate_cap: config.candidate_cap_micros(),
        }
    }

    pub(crate) fn add(&self, cost_usd: f64) {
        self.spent.fetch_add(micros(cost_usd), Ordering::AcqRel);
    }

    /// Whether the whole race has spent its cap, so no further candidate or fix turn starts.
    pub(crate) fn exhausted(&self) -> bool {
        self.spent.load(Ordering::Acquire) >= self.max
    }

    /// Whether a candidate that has spent `usd` is over its own cap.
    pub(crate) fn over_candidate_cap(&self, usd: f64) -> bool {
        micros(usd) > self.candidate_cap
    }

    pub(crate) fn spent_usd(&self) -> f64 {
        self.spent.load(Ordering::Acquire) as f64 / MICROS
    }
}

/// How a candidate's work ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    /// Its turn ended and it committed.
    Committed,
    /// Its turn ended and it changed nothing.
    NoCommit,
    /// The agent failed, reported the task blocked, or hit a usage limit.
    Failed(String),
    /// Past its own cost cap, or the race's: stopped and scored ineligible.
    OverBudget,
    /// Past the race's timeout.
    TimedOut,
    /// Never started: the race's budget was spent first.
    Skipped,
}

/// What the repository's validation said about a candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Validation {
    Passed,
    /// The repository has no validation commands: nothing failed, nothing was proved.
    NoCommands,
    Failed(String),
    NotRun,
}

impl Validation {
    const fn passes(&self) -> bool {
        matches!(self, Self::Passed | Self::NoCommands)
    }
}

/// The size of a candidate's diff against the task's start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DiffSize {
    pub(crate) files: u64,
    /// Added plus removed lines (a binary file counts as one line).
    pub(crate) lines: u64,
}

impl DiffSize {
    /// Read `git diff --numstat` output.
    pub(crate) fn from_numstat(numstat: &str) -> Self {
        let mut size = Self::default();
        for line in numstat.lines() {
            let mut parts = line.split('\t');
            let (Some(added), Some(removed), Some(_)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            size.files += 1;
            size.lines += match (added.parse::<u64>(), removed.parse::<u64>()) {
                (Ok(a), Ok(r)) => a + r,
                _ => 1,
            };
        }
        size
    }
}

/// One candidate's result.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CandidateResult {
    pub(crate) candidate: RaceCandidate,
    pub(crate) finish: Finish,
    pub(crate) validation: Validation,
    pub(crate) diff: DiffSize,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) elapsed: Duration,
    /// The commit it ended on, when it committed.
    pub(crate) sha: Option<String>,
    pub(crate) branch: Option<String>,
}

impl CandidateResult {
    /// A candidate that never ran.
    pub(crate) fn skipped(candidate: RaceCandidate) -> Self {
        Self {
            candidate,
            finish: Finish::Skipped,
            validation: Validation::NotRun,
            diff: DiffSize::default(),
            cost_usd: None,
            elapsed: Duration::ZERO,
            sha: None,
            branch: None,
        }
    }

    fn eligible(&self) -> bool {
        self.finish == Finish::Committed && self.sha.is_some()
    }

    fn qualifies(&self) -> bool {
        self.eligible() && self.validation.passes()
    }
}

/// The race's outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The candidate at this index won.
    Winner(usize),
    /// None qualified; nothing is picked. The reason is for the plan output and the block.
    Blocked(String),
}

/// Pick the winner. `tiebreak` has `Grader` already resolved by the caller.
pub(crate) fn judge(results: &[CandidateResult], tiebreak: Tiebreak) -> Verdict {
    let mut order: Vec<usize> = (0..results.len())
        .filter(|&i| results[i].qualifies())
        .collect();
    if order.is_empty() {
        let why = if results.iter().any(CandidateResult::eligible) {
            "no candidate passed validation"
        } else {
            "no candidate finished with a commit"
        };
        return Verdict::Blocked(why.to_owned());
    }
    let size = |i: usize| (results[i].diff.lines, results[i].diff.files);
    let tie = |i: usize| match tiebreak {
        Tiebreak::Cheapest | Tiebreak::Grader => (
            results[i].cost_usd.map_or(u64::MAX, micros),
            results[i].elapsed,
        ),
        Tiebreak::Fastest => (
            results[i]
                .elapsed
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            Duration::ZERO,
        ),
    };
    // Stable: candidates equal on everything keep their listed order.
    order.sort_by_key(|&i| (size(i), tie(i)));
    Verdict::Winner(order[0])
}

/// Whether the best two qualifying candidates tie on diff size, which only a tiebreak can split.
pub(crate) fn tied_on_size(results: &[CandidateResult]) -> bool {
    let mut sizes: Vec<(u64, u64)> = results
        .iter()
        .filter(|r| r.qualifies())
        .map(|r| (r.diff.lines, r.diff.files))
        .collect();
    sizes.sort_unstable();
    sizes.len() > 1 && sizes[0] == sizes[1]
}

/// Everything the race decided, for the plan output.
#[derive(Debug)]
pub(crate) struct RaceReport {
    pub(crate) results: Vec<CandidateResult>,
    pub(crate) verdict: Verdict,
    pub(crate) spent_usd: f64,
}

fn cost_text(cost: Option<f64>) -> String {
    cost.map_or_else(|| "n/a".to_owned(), |c| format!("${c:.2}"))
}

impl RaceReport {
    /// One line per candidate (its score) and one for the verdict, ready for the plan output.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (i, r) in self.results.iter().enumerate() {
            let mut line = format!("[race] {}: ", r.candidate.label());
            let state = match &r.finish {
                Finish::Committed => "committed".to_owned(),
                Finish::NoCommit => "no changes".to_owned(),
                Finish::Failed(why) => format!("failed ({})", first_line(why)),
                Finish::OverBudget => "stopped over its cost cap".to_owned(),
                Finish::TimedOut => "timed out".to_owned(),
                Finish::Skipped => "not started (the race's budget was spent)".to_owned(),
            };
            let validation = match &r.validation {
                Validation::Passed => "validation passed".to_owned(),
                Validation::NoCommands => "no validation commands".to_owned(),
                Validation::Failed(why) => format!("validation failed ({})", first_line(why)),
                Validation::NotRun => "validation not run".to_owned(),
            };
            let _ = write!(
                line,
                "{state}, {validation}, {} lines in {} files, {}, {}s",
                r.diff.lines,
                r.diff.files,
                cost_text(r.cost_usd),
                r.elapsed.as_secs()
            );
            if self.verdict == Verdict::Winner(i) {
                line.push_str(" <- winner");
            }
            lines.push(line);
        }
        lines.push(match &self.verdict {
            Verdict::Winner(i) => format!(
                "[race] winner {} of {} candidates; race cost ${:.2}",
                self.results[*i].candidate.label(),
                self.results.len(),
                self.spent_usd
            ),
            Verdict::Blocked(why) => format!(
                "[race] blocked: {why}; every candidate's worktree is kept; race cost ${:.2}",
                self.spent_usd
            ),
        });
        lines
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

/// Run every candidate, at most [`MAX_PARALLEL`] at a time, and judge them. `work` does one
/// candidate (its index, the candidate and the shared budget). A candidate that has not started
/// when the budget is spent is skipped.
pub(crate) async fn run_race<F, Fut>(config: &RaceConfig, work: F) -> RaceReport
where
    F: Fn(usize, RaceCandidate, Arc<Budget>) -> Fut,
    Fut: std::future::Future<Output = CandidateResult>,
{
    let budget = Arc::new(Budget::new(config));
    let gate = Semaphore::new(MAX_PARALLEL);
    let slots: Mutex<Vec<Option<CandidateResult>>> =
        Mutex::new(vec![None; config.candidates.len()]);
    let runs = config
        .candidates
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, candidate)| {
            let (gate, slots, work) = (&gate, &slots, &work);
            let budget = Arc::clone(&budget);
            async move {
                // The semaphore is never closed, so acquiring cannot fail.
                let _permit = gate.acquire().await.ok();
                let result = if budget.exhausted() {
                    CandidateResult::skipped(candidate)
                } else {
                    work(i, candidate, Arc::clone(&budget)).await
                };
                if let Some(cost) = result.cost_usd {
                    // Candidates report their cost once, here, so the budget never double counts.
                    budget.add(cost);
                }
                if let Ok(mut slots) = slots.lock() {
                    slots[i] = Some(result);
                }
            }
        });
    futures_util::future::join_all(runs).await;
    let results: Vec<CandidateResult> = slots
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .zip(&config.candidates)
        .map(|(r, c)| r.unwrap_or_else(|| CandidateResult::skipped(c.clone())))
        .collect();
    let verdict = judge(&results, config.tiebreak);
    RaceReport {
        results,
        verdict,
        spent_usd: budget.spent_usd(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn section(value: serde_json::Value) -> Result<RaceConfig, String> {
        RaceConfig::from_section(serde_json::from_value(value).map_err(|e| e.to_string())?)
    }

    fn config() -> RaceConfig {
        section(json!({
            "candidates": [{"driver": "claude", "model": "opus"}, {"driver": "codex"}],
            "maxCostUsd": 6.0
        }))
        .expect("valid")
    }

    fn result(driver: &str, lines: u64, cost: f64) -> CandidateResult {
        CandidateResult {
            candidate: RaceCandidate {
                driver: driver.to_owned(),
                model: None,
            },
            finish: Finish::Committed,
            validation: Validation::Passed,
            diff: DiffSize { files: 2, lines },
            cost_usd: Some(cost),
            elapsed: Duration::from_secs(60),
            sha: Some(format!("sha-{driver}")),
            branch: Some(format!("race-{driver}")),
        }
    }

    #[test]
    fn a_race_needs_two_to_four_distinct_candidates_and_a_cap() {
        let one = section(json!({"candidates": [{"driver": "a"}], "maxCostUsd": 1}));
        assert!(one.is_err_and(|e| e.contains("2 to 4")));
        let five: Vec<_> = (0..5).map(|i| json!({"driver": format!("d{i}")})).collect();
        assert!(section(json!({"candidates": five, "maxCostUsd": 1})).is_err());
        let twice = section(json!({
            "candidates": [{"driver": "a", "model": "x"}, {"driver": "a", "model": " x "}],
            "maxCostUsd": 1
        }));
        assert!(twice.is_err_and(|e| e.contains("twice")));
        let uncapped = section(json!({"candidates": [{"driver": "a"}, {"driver": "b"}]}));
        assert!(uncapped.is_err_and(|e| e.contains("maxCostUsd")));
        let zero =
            section(json!({"candidates": [{"driver": "a"}, {"driver": "b"}], "maxCostUsd": 0}));
        assert!(zero.is_err());
    }

    #[test]
    fn the_config_is_read_with_its_defaults() {
        let race = config();
        assert_eq!(race.max_cost_micros, 6_000_000);
        assert_eq!(race.candidate_cap_micros(), 3_000_000);
        assert_eq!(race.tiebreak, Tiebreak::Cheapest);
        assert!(!race.keep_losers);
        assert!(race.applies_to("anything"), "no task list races every task");
        let named = section(json!({
            "candidates": [{"driver": "a"}, {"driver": "b"}], "maxCostUsd": 2,
            "candidateMaxCostUsd": 1.5, "timeoutMinutes": 45, "tiebreak": "fastest",
            "keepLosers": true, "tasks": ["T-1"]
        }))
        .expect("valid");
        assert_eq!(named.candidate_cap_micros(), 1_500_000);
        assert_eq!(named.timeout, Some(Duration::from_secs(45 * 60)));
        assert!(named.applies_to("t-1") && !named.applies_to("t-2"));
    }

    #[test]
    fn an_estimate_over_the_cap_refuses_the_race() {
        let race = config();
        assert!(race.admit(None).is_ok());
        assert!(race.admit(Some(3.0)).is_ok());
        assert!(
            race.admit(Some(3.01))
                .is_err_and(|e| e.contains("over the race cap"))
        );
    }

    #[test]
    fn numstat_is_summed() {
        let size = DiffSize::from_numstat("3\t1\ta.rs\n-\t-\timg.png\n10\t0\tb.rs\n");
        assert_eq!(
            size,
            DiffSize {
                files: 3,
                lines: 15
            }
        );
    }

    #[test]
    fn the_smaller_validated_diff_wins() {
        let mut big = result("big", 400, 0.1);
        big.validation = Validation::Passed;
        let small = result("small", 40, 5.0);
        let mut red = result("red", 5, 0.1);
        red.validation = Validation::Failed("tests".into());
        let results = [big, small, red];
        assert_eq!(judge(&results, Tiebreak::Cheapest), Verdict::Winner(1));
    }

    #[test]
    fn ties_on_size_split_by_cost_or_speed() {
        let mut a = result("a", 40, 2.0);
        let mut b = result("b", 40, 1.0);
        a.elapsed = Duration::from_secs(10);
        b.elapsed = Duration::from_secs(99);
        let results = [a, b];
        assert!(tied_on_size(&results));
        assert_eq!(judge(&results, Tiebreak::Cheapest), Verdict::Winner(1));
        assert_eq!(judge(&results, Tiebreak::Fastest), Verdict::Winner(0));
    }

    #[test]
    fn an_over_budget_or_uncommitted_candidate_cannot_win() {
        let mut stopped = result("stopped", 1, 9.0);
        stopped.finish = Finish::OverBudget;
        let mut nothing = result("nothing", 0, 0.1);
        nothing.finish = Finish::NoCommit;
        nothing.sha = None;
        let ok = result("ok", 500, 1.0);
        assert_eq!(
            judge(&[stopped.clone(), nothing.clone(), ok], Tiebreak::Cheapest),
            Verdict::Winner(2)
        );
        assert!(matches!(
            judge(&[stopped, nothing], Tiebreak::Cheapest),
            Verdict::Blocked(why) if why.contains("finished with a commit")
        ));
    }

    #[test]
    fn nothing_passing_validation_blocks_instead_of_picking() {
        let mut a = result("a", 5, 1.0);
        a.validation = Validation::Failed("clippy".into());
        let mut b = result("b", 6, 1.0);
        b.validation = Validation::NotRun;
        assert!(matches!(
            judge(&[a, b], Tiebreak::Cheapest),
            Verdict::Blocked(why) if why.contains("validation")
        ));
    }

    #[tokio::test]
    async fn the_engine_runs_everyone_judges_and_reports() {
        let race = config();
        let report = run_race(&race, |i, candidate, _budget| async move {
            let mut r = result(&candidate.driver, 100 - 10 * i as u64, 1.0 + i as f64);
            r.candidate = candidate;
            r
        })
        .await;
        assert_eq!(report.results.len(), 2);
        assert_eq!(report.verdict, Verdict::Winner(1));
        assert!((report.spent_usd - 3.0).abs() < 1e-9);
        let lines = report.lines();
        assert!(lines[1].ends_with("<- winner"), "{lines:?}");
        assert!(lines[2].contains("winner codex of 2 candidates"));
    }

    #[tokio::test]
    async fn a_spent_budget_skips_the_candidates_not_yet_started() {
        let race = section(json!({
            "candidates": [{"driver": "a"}, {"driver": "b"}, {"driver": "c"}],
            "maxCostUsd": 1.0
        }))
        .expect("valid");
        let report = run_race(&race, |_, candidate, budget| async move {
            let over = budget.over_candidate_cap(5.0);
            let mut r = result(&candidate.driver, 10, 5.0);
            r.candidate = candidate;
            if over {
                r.finish = Finish::OverBudget;
            }
            r
        })
        .await;
        // Two run at once and spend 10; the third finds the budget gone.
        assert_eq!(report.results[2].finish, Finish::Skipped);
        assert!(matches!(report.verdict, Verdict::Blocked(_)));
        assert!(
            report
                .lines()
                .last()
                .is_some_and(|l| l.contains("worktree is kept"))
        );
    }
}
