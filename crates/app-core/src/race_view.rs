//! The race panel on the run screen's Output (plan 01a24a2c): a task raced on several drivers
//! writes one `[race]` line per candidate and one for the verdict into the plan output (the OT
//! Loop job, `ot-loop`'s `race` module). This reads those lines back into the candidates, their
//! scores and the selection for each raced task, and totals the plan's races per driver/model:
//! how often each won, and what it cost.
//!
//! Pure functions over the output lines the run screen keeps; both UIs draw the result. A line
//! that does not parse stays plain output and is never dropped.

use std::collections::VecDeque;

use crate::common::Tone;
use crate::run_output::{BlockTask, OutputLine};

const PREFIX: &str = "[race] ";

/// One candidate's score, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaceCandidateView {
    /// `claude/opus`: the driver and model.
    pub label: String,
    /// "Committed", "Timed out", "Failed".
    pub outcome: String,
    pub outcome_tone: Tone,
    /// "Validation passed", "Validation failed".
    pub validation: String,
    pub validation_tone: Tone,
    /// "42 lines in 3 files".
    pub diff: String,
    /// "$0.31", or "n/a" when the driver reported no cost.
    pub cost: String,
    /// "3 min 12 s".
    pub time: String,
    pub winner: bool,
}

/// One raced task: its candidates and how the race ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaceView {
    /// The task's id; `None` for a race whose task the plan no longer has.
    pub task_id: Option<String>,
    /// "Task 3 · Nav + footer".
    pub heading: String,
    /// "Winner claude/opus", or "Blocked".
    pub verdict: String,
    pub verdict_tone: Tone,
    /// Why the race blocked; `None` when it has a winner.
    pub detail: Option<String>,
    /// "Race cost $0.82".
    pub cost: String,
    pub candidates: Vec<RaceCandidateView>,
}

/// One driver/model's totals over the plan's races.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverStatView {
    pub label: String,
    pub entered: u32,
    pub wins: u32,
    /// "50%".
    pub win_rate: String,
    /// What its candidates cost in all: "$1.20", or "n/a" when none reported a cost.
    pub cost: String,
    /// The cost of one candidate on average, "n/a" likewise.
    pub average_cost: String,
}

/// Everything the panel draws; empty when the plan has not raced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RacesView {
    pub races: Vec<RaceView>,
    /// Best win rate first.
    pub drivers: Vec<DriverStatView>,
    /// "2 races · $1.64".
    pub summary: String,
}

impl RacesView {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.races.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    label: String,
    finish: String,
    validation: String,
    lines: u64,
    files: u64,
    cost: Option<f64>,
    seconds: u64,
    winner: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Verdict {
    Winner(String),
    Blocked(String),
}

fn parse_candidate(rest: &str) -> Option<Candidate> {
    let (label, rest) = rest.split_once(": ")?;
    let (rest, winner) = rest
        .strip_suffix(" <- winner")
        .map_or((rest, false), |r| (r, true));
    // From the right: seconds, cost and the diff size never hold ", ".
    let mut tail = rest.rsplitn(4, ", ");
    let seconds = tail.next()?.strip_suffix('s')?.parse().ok()?;
    let cost = match tail.next()? {
        "n/a" => None,
        text => Some(text.strip_prefix('$')?.parse().ok()?),
    };
    let diff = tail.next()?;
    let (lines, files) = diff.split_once(" lines in ")?;
    let files = files.strip_suffix(" files")?;
    let head = tail.next()?;
    let at = head
        .rfind(", validation ")
        .or_else(|| head.rfind(", no validation commands"))?;
    Some(Candidate {
        label: label.to_owned(),
        finish: head[..at].to_owned(),
        validation: head[at + 2..].to_owned(),
        lines: lines.parse().ok()?,
        files: files.parse().ok()?,
        cost,
        seconds,
        winner,
    })
}

/// The verdict line: the verdict and the race's cost.
fn parse_verdict(rest: &str) -> Option<(Verdict, f64)> {
    let (body, cost) = rest.rsplit_once("; race cost $")?;
    let cost = cost.parse().ok()?;
    if let Some(blocked) = body.strip_prefix("blocked: ") {
        let why = blocked
            .strip_suffix("; every candidate's worktree is kept")
            .unwrap_or(blocked);
        return Some((Verdict::Blocked(why.to_owned()), cost));
    }
    let winner = body.strip_prefix("winner ")?;
    let (label, _) = winner.rsplit_once(" of ")?;
    Some((Verdict::Winner(label.to_owned()), cost))
}

fn money(cost: f64) -> String {
    format!("${cost:.2}")
}

fn duration(seconds: u64) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, s) => format!("{m} min {s} s"),
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn candidate_view(c: &Candidate) -> RaceCandidateView {
    let outcome_tone = if c.finish == "committed" {
        Tone::Success
    } else if c.finish == "no changes" || c.finish.starts_with("not started") {
        Tone::Neutral
    } else {
        Tone::Danger
    };
    let validation_tone = if c.validation.starts_with("validation passed") {
        Tone::Success
    } else if c.validation.starts_with("validation failed") {
        Tone::Danger
    } else {
        Tone::Neutral
    };
    RaceCandidateView {
        label: c.label.clone(),
        outcome: sentence_case(&c.finish),
        outcome_tone,
        validation: sentence_case(&c.validation),
        validation_tone,
        diff: format!("{} lines in {} files", c.lines, c.files),
        cost: c.cost.map_or_else(|| "n/a".to_owned(), money),
        time: duration(c.seconds),
        winner: c.winner,
    }
}

/// Read the races out of the run's output: per task, the candidate lines up to the verdict line.
/// A race with no verdict line yet (still running) is left out until the verdict arrives.
#[must_use]
pub fn races(lines: &VecDeque<OutputLine>, tasks: &[BlockTask]) -> RacesView {
    let mut pending: Vec<(Option<usize>, Vec<Candidate>)> = Vec::new();
    let mut races = Vec::new();
    let mut tallies: Vec<Tally> = Vec::new();
    let mut spent = 0.0;
    for line in lines {
        let Some(rest) = line.text.strip_prefix(PREFIX) else {
            continue;
        };
        let owner = line
            .task
            .and_then(|id| tasks.iter().position(|t| t.id == id));
        if let Some((verdict, cost)) = parse_verdict(rest) {
            let at = pending.iter().position(|(who, _)| *who == owner);
            let candidates = at.map_or_else(Vec::new, |at| pending.remove(at).1);
            spent += cost;
            for c in &candidates {
                let won = c.winner || matches!(&verdict, Verdict::Winner(w) if *w == c.label);
                tally(&mut tallies, c, won);
            }
            let (text, tone, detail) = match &verdict {
                Verdict::Winner(label) => (format!("Winner {label}"), Tone::Success, None),
                Verdict::Blocked(why) => (
                    "Blocked".to_owned(),
                    Tone::Warning,
                    Some(sentence_case(why)),
                ),
            };
            races.push(RaceView {
                task_id: owner.map(|i| tasks[i].id.to_string()),
                heading: crate::run_output::heading(owner, tasks),
                verdict: text,
                verdict_tone: tone,
                detail,
                cost: format!("Race cost {}", money(cost)),
                candidates: candidates.iter().map(candidate_view).collect(),
            });
        } else if let Some(candidate) = parse_candidate(rest) {
            match pending.iter_mut().find(|(who, _)| *who == owner) {
                Some((_, list)) => list.push(candidate),
                None => pending.push((owner, vec![candidate])),
            }
        }
    }
    let mut drivers: Vec<DriverStatView> = tallies.iter().map(Tally::view).collect();
    // Best win rate first (compare wins/entered exactly), then more races, then by name.
    drivers.sort_by(|a, b| {
        (u64::from(b.wins) * u64::from(a.entered))
            .cmp(&(u64::from(a.wins) * u64::from(b.entered)))
            .then(b.entered.cmp(&a.entered))
            .then_with(|| a.label.cmp(&b.label))
    });
    let summary = if races.is_empty() {
        String::new()
    } else {
        format!(
            "{} race{} · {}",
            races.len(),
            if races.len() == 1 { "" } else { "s" },
            money(spent)
        )
    };
    RacesView {
        races,
        drivers,
        summary,
    }
}

struct Tally {
    label: String,
    entered: u32,
    wins: u32,
    cost: f64,
    costed: u32,
}

fn tally(tallies: &mut Vec<Tally>, c: &Candidate, won: bool) {
    let at = tallies
        .iter()
        .position(|t| t.label == c.label)
        .unwrap_or_else(|| {
            tallies.push(Tally {
                label: c.label.clone(),
                entered: 0,
                wins: 0,
                cost: 0.0,
                costed: 0,
            });
            tallies.len() - 1
        });
    let t = &mut tallies[at];
    t.entered += 1;
    t.wins += u32::from(won);
    if let Some(cost) = c.cost {
        t.cost += cost;
        t.costed += 1;
    }
}

impl Tally {
    fn view(&self) -> DriverStatView {
        let rate = (self.wins * 100 + self.entered / 2)
            .checked_div(self.entered)
            .unwrap_or(0);
        DriverStatView {
            label: self.label.clone(),
            entered: self.entered,
            wins: self.wins,
            win_rate: format!("{rate}%"),
            cost: if self.costed == 0 {
                "n/a".to_owned()
            } else {
                money(self.cost)
            },
            average_cost: if self.costed == 0 {
                "n/a".to_owned()
            } else {
                money(self.cost / f64::from(self.costed))
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{TaskId, WorkStatus};

    use super::*;

    fn task(number: usize) -> BlockTask {
        BlockTask {
            id: TaskId::new_v7(),
            number,
            title: format!("task {number}"),
            status: WorkStatus::Pending,
            status_label: "Pending".to_owned(),
            tone: Tone::Neutral,
            is_active: false,
            stalled: false,
        }
    }

    fn out(task: &BlockTask, texts: &[&str]) -> Vec<OutputLine> {
        texts
            .iter()
            .map(|t| OutputLine {
                task: Some(task.id),
                text: (*t).to_owned(),
            })
            .collect()
    }

    const WON: [&str; 3] = [
        "[race] claude/opus: committed, validation passed, 12 lines in 2 files, $0.40, 95s <- winner",
        "[race] codex: failed (exit 1, no output), validation not run, 0 lines in 0 files, n/a, 12s",
        "[race] winner claude/opus of 2 candidates; race cost $0.52",
    ];

    #[test]
    fn a_race_reads_back_into_candidates_and_a_winner() {
        let t = task(1);
        let lines: VecDeque<_> = out(&t, &WON).into();
        let view = races(&lines, std::slice::from_ref(&t));
        assert_eq!(view.races.len(), 1);
        let race = &view.races[0];
        assert_eq!(race.heading, "Task 1 · task 1");
        assert_eq!(race.verdict, "Winner claude/opus");
        assert_eq!(race.cost, "Race cost $0.52");
        assert!(race.candidates[0].winner && !race.candidates[1].winner);
        assert_eq!(race.candidates[0].time, "1 min 35 s");
        assert_eq!(race.candidates[0].diff, "12 lines in 2 files");
        // A reason holding ", " still splits right.
        assert_eq!(race.candidates[1].outcome, "Failed (exit 1, no output)");
        assert_eq!(race.candidates[1].validation, "Validation not run");
        assert_eq!(race.candidates[1].cost, "n/a");
        assert_eq!(view.summary, "1 race · $0.52");
    }

    #[test]
    fn a_blocked_race_has_no_winner_and_says_why() {
        let t = task(2);
        let lines: VecDeque<_> = out(
            &t,
            &[
                "[race] claude: committed, validation failed (tests), 3 lines in 1 files, $0.10, 20s",
                "[race] blocked: no candidate passed validation; every candidate's worktree is kept; race cost $0.10",
            ],
        )
        .into();
        let view = races(&lines, &[t]);
        let race = &view.races[0];
        assert_eq!(race.verdict, "Blocked");
        assert_eq!(
            race.detail.as_deref(),
            Some("No candidate passed validation")
        );
        assert_eq!(race.candidates[0].validation_tone, Tone::Danger);
        assert_eq!(view.drivers[0].wins, 0);
    }

    #[test]
    fn drivers_total_win_rate_and_cost_across_races() {
        let (a, b) = (task(1), task(2));
        let mut all = out(&a, &WON);
        all.extend(out(
            &b,
            &[
                "[race] claude/opus: committed, validation failed (lint), 9 lines in 1 files, $0.60, 50s",
                "[race] codex: committed, validation passed, 4 lines in 1 files, $0.20, 40s <- winner",
                "[race] winner codex of 2 candidates; race cost $0.80",
            ],
        ));
        let lines: VecDeque<_> = all.into();
        let view = races(&lines, &[a, b]);
        assert_eq!(view.summary, "2 races · $1.32");
        let opus = view.drivers.iter().find(|d| d.label == "claude/opus");
        let opus = opus.expect("opus");
        assert_eq!((opus.entered, opus.wins), (2, 1));
        assert_eq!(opus.win_rate, "50%");
        assert_eq!(opus.cost, "$1.00");
        assert_eq!(opus.average_cost, "$0.50");
        let codex = view.drivers.iter().find(|d| d.label == "codex");
        let codex = codex.expect("codex");
        assert_eq!((codex.wins, codex.cost.as_str()), (1, "$0.20"));
        // Equal rates: the one with more races first? Both are 50%, both entered 2.
        assert_eq!(view.drivers[0].label, "claude/opus");
    }

    #[test]
    fn plain_output_and_a_race_still_running_draw_no_panel() {
        let t = task(1);
        let lines: VecDeque<_> = out(
            &t,
            &[
                "agent said hi",
                "[race] claude: committed, validation passed, 1 lines in 1 files, $0.10, 5s",
            ],
        )
        .into();
        assert!(races(&lines, &[t]).is_empty());
    }
}
