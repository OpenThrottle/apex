//! Activity groups: the thinking and tool calls between two pieces of assistant text, folded into
//! one summary per stretch of work.
//!
//! A *run* is a maximal sequence of consecutive thoughts and tool calls in a turn. Anything else
//! (text, a permission or question card, a warning, a visual, an app, a child-agent card) ends the
//! run and is never folded in. Each run becomes one [`ActivityGroupView`]: a verb for the kind of
//! work, the elapsed time, counts by kind, a failure note, and the steps in order. The group in
//! flight also exposes its current step as a live line. Counts, durations and notes are computed
//! here; a UI only draws them.
//!
//! Open or closed is view state, held by the conversation per group id (closed by default) and per
//! step. A group's id comes from its first event, so it survives streaming: later steps join the
//! group without changing it.

use std::collections::HashSet;

use serde_json::Value;

use super::{SUMMARY_MAX, ToolCallView, ToolCategory, drawer};
use crate::common::{Tone, clip};

/// What kind of step a [`ActivityStepView`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    Thought,
    Read,
    Search,
    Edit,
    Command,
    Web,
    Other,
}

impl ActivityKind {
    const fn of(category: ToolCategory) -> Self {
        match category {
            ToolCategory::Command => Self::Command,
            ToolCategory::Edit => Self::Edit,
            ToolCategory::Read => Self::Read,
            ToolCategory::Search => Self::Search,
            ToolCategory::Web => Self::Web,
            ToolCategory::Other => Self::Other,
        }
    }

    /// The step's label: "Read", "Ran", "Thought".
    const fn label(self) -> &'static str {
        match self {
            Self::Thought => "Thought",
            Self::Read => "Read",
            Self::Search => "Search",
            Self::Edit => "Edit",
            Self::Command => "Ran",
            Self::Web => "Web",
            Self::Other => "Tool",
        }
    }

    /// What the group's live line says while a step of this kind runs.
    const fn live_verb(self) -> &'static str {
        match self {
            Self::Thought => "Thinking",
            Self::Read => "Reading",
            Self::Search => "Searching",
            Self::Edit => "Editing",
            Self::Command => "Running",
            Self::Web => "Fetching",
            Self::Other => "Using",
        }
    }

    /// "3 files read", "1 search".
    fn count_label(self, n: u32) -> String {
        let (one, many) = match self {
            Self::Thought => ("thought", "thoughts"),
            Self::Read => ("file read", "files read"),
            Self::Search => ("search", "searches"),
            Self::Edit => ("edit", "edits"),
            Self::Command => ("command", "commands"),
            Self::Web => ("web request", "web requests"),
            Self::Other => ("other tool", "other tools"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }

    /// Whether a group with this step has changed or run something, rather than only looked.
    const fn works(self) -> bool {
        matches!(self, Self::Edit | Self::Command | Self::Other)
    }
}

/// How many steps of one kind a group has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityCountView {
    pub kind: ActivityKind,
    pub count: u32,
    /// "3 files read".
    pub label: String,
}

/// A failed step on a group's closed summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityFailureView {
    pub failed: u32,
    /// How many of the failed steps a later step of the same kind then succeeded at.
    pub fixed: u32,
    /// "1 step failed", "2 steps failed, then fixed" or "2 steps failed, 1 fixed later".
    pub note: String,
}

/// The group in flight: its current step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityLiveView {
    /// "Reading".
    pub verb: String,
    /// The step's one-line target.
    pub target: String,
    /// 1-based.
    pub step_number: u32,
    pub step_count: u32,
    pub elapsed_ms: i64,
    /// "12s".
    pub elapsed_label: String,
    /// "Reading src/lib.rs · step 3 · 12s".
    pub line: String,
}

/// A step's full detail, for showing on demand.
#[derive(Clone, Debug, PartialEq)]
pub enum ActivityDetailView {
    Thought { text: String },
    Tool { call: ToolCallView },
}

/// One thought or tool call of a group.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityStepView {
    /// Stable within the group: the tool call's id, or `thought-<event id>`.
    pub id: String,
    pub kind: ActivityKind,
    /// "Read", "Ran", "Thought".
    pub kind_label: String,
    /// One line: the path, command, query or URL, or the first line of the thought.
    pub target: String,
    /// "+3 -1", "passed", "2 failed", "5 hits".
    pub result_note: Option<String>,
    pub duration_ms: Option<i64>,
    /// "1.2s", "<1s".
    pub duration_label: Option<String>,
    pub tone: Tone,
    /// The step's detail is showing: the user's choice.
    pub open: bool,
    pub detail: ActivityDetailView,
}

/// A run of thoughts and tool calls, folded.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityGroupView {
    /// Stable across live updates.
    pub id: String,
    /// "Explored" or "Worked" ("Thought" when only thinking); "Exploring", "Working" and
    /// "Thinking" while the group runs.
    pub verb: String,
    pub elapsed_ms: Option<i64>,
    /// "12s".
    pub elapsed_label: Option<String>,
    /// Thoughts, files read, searches, edits, commands, web requests and other tools, in that
    /// order, those with none left out.
    pub counts: Vec<ActivityCountView>,
    pub failure: Option<ActivityFailureView>,
    /// The closed summary in one line: "Explored · 12s · 3 files read, 2 searches · 1 step failed".
    pub summary: String,
    /// Danger for a failure no later step fixed, Warning for one that was fixed, Active while
    /// running, else Neutral.
    pub tone: Tone,
    pub running: bool,
    /// Only while running.
    pub live: Option<ActivityLiveView>,
    /// The steps are showing: the user's choice, closed by default.
    pub open: bool,
    /// Empty while the group is closed.
    pub steps: Vec<ActivityStepView>,
}

/// One step as the conversation has it, before it is viewed.
pub(super) struct StepSource {
    pub event_id: i64,
    pub at_ms: i64,
    /// When the step finished: the result's time, or the next event's. `None` while it runs.
    pub end_ms: Option<i64>,
    pub body: StepBody,
}

pub(super) enum StepBody {
    Thought { text: String },
    Tool { call: ToolCallView, input: Value },
}

/// What the user opened.
pub(super) struct OpenState<'a> {
    pub groups: &'a HashSet<String>,
    pub steps: &'a HashSet<(String, String)>,
}

/// The id of the group whose first step is `event_id` in turn `turn_id`.
pub(super) fn group_id(turn_id: &str, event_id: i64) -> String {
    format!("activity-{turn_id}-{event_id}")
}

/// Fold one run into a group. `running` is whether the turn is still working on it: nothing
/// followed it and the turn is open.
pub(super) fn group(
    turn_id: &str,
    run: Vec<StepSource>,
    running: bool,
    now_ms: i64,
    open: &OpenState<'_>,
) -> Option<ActivityGroupView> {
    let first = run.first()?;
    let id = group_id(turn_id, first.event_id);
    let started = first.at_ms;
    let finished = run.iter().filter_map(|s| s.end_ms).max();
    let elapsed_ms = if running {
        Some((now_ms - started).max(0))
    } else {
        finished.map(|end| (end - started).max(0))
    };

    let mut steps: Vec<ActivityStepView> = Vec::with_capacity(run.len());
    let mut live_source = None;
    for (index, source) in run.iter().enumerate() {
        let step = step_view(source, now_ms, running && index + 1 == run.len(), &id, open);
        if running && index + 1 == run.len() {
            live_source = Some((source, step.clone(), index));
        }
        steps.push(step);
    }

    let counts = counts(&steps);
    let failure = failure(&steps);
    let works = steps.iter().any(|s| s.kind.works());
    let only_thoughts = steps.iter().all(|s| s.kind == ActivityKind::Thought);
    let verb = match (running, works, only_thoughts) {
        (true, _, true) => "Thinking",
        (true, true, _) => "Working",
        (true, false, _) => "Exploring",
        (false, _, true) => "Thought",
        (false, true, _) => "Worked",
        (false, false, _) => "Explored",
    }
    .to_owned();
    let elapsed_label = elapsed_ms.map(duration);

    let mut parts = vec![verb.clone()];
    parts.extend(elapsed_label.clone());
    if !counts.is_empty() {
        parts.push(
            counts
                .iter()
                .map(|c| c.label.clone())
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    parts.extend(failure.as_ref().map(|f| f.note.clone()));

    let tone = match &failure {
        Some(f) if f.fixed < f.failed => Tone::Danger,
        Some(_) => Tone::Warning,
        None if running => Tone::Active,
        None => Tone::Neutral,
    };
    let live = live_source.map(|(source, step, index)| {
        let elapsed_ms = (now_ms - source.at_ms).max(0);
        let step_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let elapsed_label = duration(elapsed_ms);
        ActivityLiveView {
            line: format!(
                "{} {} · step {step_number} · {elapsed_label}",
                step.kind.live_verb(),
                step.target
            )
            .replace("  ", " "),
            verb: step.kind.live_verb().to_owned(),
            target: step.target,
            step_number,
            step_count: u32::try_from(steps.len()).unwrap_or(u32::MAX),
            elapsed_ms,
            elapsed_label,
        }
    });

    let is_open = open.groups.contains(&id);
    Some(ActivityGroupView {
        open: is_open,
        id,
        verb,
        elapsed_ms,
        elapsed_label,
        counts,
        failure,
        summary: parts.join(" · "),
        tone,
        running,
        live,
        // A closed group draws its summary, counts and live line, all worked out above; its steps
        // (each tool call's full input and output) are drawn only once it is opened, so they are
        // not sent until then: they crossed the FFI on every push (plan f7745a8b).
        steps: if is_open { steps } else { Vec::new() },
    })
}

fn step_view(
    source: &StepSource,
    now_ms: i64,
    current: bool,
    group_id: &str,
    open: &OpenState<'_>,
) -> ActivityStepView {
    let (id, kind, target, result_note, tone, detail) = match &source.body {
        StepBody::Thought { text } => (
            format!("thought-{}", source.event_id),
            ActivityKind::Thought,
            first_line(text),
            None,
            Tone::Neutral,
            ActivityDetailView::Thought { text: text.clone() },
        ),
        StepBody::Tool { call, input } => {
            let kind = ActivityKind::of(call.category);
            let tone = if call.is_error {
                Tone::Danger
            } else if call.pending {
                Tone::Active
            } else {
                Tone::Neutral
            };
            (
                call.id.clone(),
                kind,
                call.summary.clone(),
                result_note(kind, call, input),
                tone,
                ActivityDetailView::Tool { call: call.clone() },
            )
        }
    };
    let duration_ms = match source.end_ms {
        Some(end) => Some((end - source.at_ms).max(0)),
        None if current => Some((now_ms - source.at_ms).max(0)),
        None => None,
    };
    let kind_label = match &source.body {
        StepBody::Tool { call, .. } if kind == ActivityKind::Other => call.name.clone(),
        _ => kind.label().to_owned(),
    };
    ActivityStepView {
        open: open.steps.contains(&(group_id.to_owned(), id.clone())),
        id,
        kind,
        kind_label,
        target,
        result_note,
        duration_ms,
        duration_label: duration_ms.map(duration),
        tone,
        detail,
    }
}

fn counts(steps: &[ActivityStepView]) -> Vec<ActivityCountView> {
    [
        ActivityKind::Thought,
        ActivityKind::Read,
        ActivityKind::Search,
        ActivityKind::Edit,
        ActivityKind::Command,
        ActivityKind::Web,
        ActivityKind::Other,
    ]
    .into_iter()
    .filter_map(|kind| {
        let count = u32::try_from(steps.iter().filter(|s| s.kind == kind).count()).ok()?;
        (count > 0).then(|| ActivityCountView {
            kind,
            count,
            label: kind.count_label(count),
        })
    })
    .collect()
}

/// A failed step is fixed when a later step of the same kind succeeded.
fn failure(steps: &[ActivityStepView]) -> Option<ActivityFailureView> {
    let failed_at: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| failed(s))
        .map(|(i, _)| i)
        .collect();
    if failed_at.is_empty() {
        return None;
    }
    let fixed = failed_at
        .iter()
        .filter(|&&i| {
            steps[i + 1..]
                .iter()
                .any(|later| later.kind == steps[i].kind && !failed(later) && !pending(later))
        })
        .count();
    let (failed, fixed) = (
        u32::try_from(failed_at.len()).unwrap_or(u32::MAX),
        u32::try_from(fixed).unwrap_or(u32::MAX),
    );
    let steps_word = if failed == 1 { "step" } else { "steps" };
    let note = if fixed == 0 {
        format!("{failed} {steps_word} failed")
    } else if fixed == failed {
        format!("{failed} {steps_word} failed, then fixed")
    } else {
        format!("{failed} {steps_word} failed, {fixed} fixed later")
    };
    Some(ActivityFailureView {
        failed,
        fixed,
        note,
    })
}

fn failed(step: &ActivityStepView) -> bool {
    matches!(&step.detail, ActivityDetailView::Tool { call } if call.is_error)
}

fn pending(step: &ActivityStepView) -> bool {
    matches!(&step.detail, ActivityDetailView::Tool { call } if call.pending)
}

/// The first non-empty line, clipped.
fn first_line(text: &str) -> String {
    clip(
        text.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default(),
        SUMMARY_MAX,
    )
}

/// "<1s", "12s", "2m 10s": a step's or group's time.
fn duration(ms: i64) -> String {
    if ms < 1000 {
        "<1s".to_owned()
    } else {
        drawer::elapsed(ms)
    }
}

/// The short note beside a finished step: a diff stat, "passed", "2 failed", "5 hits".
fn result_note(kind: ActivityKind, call: &ToolCallView, input: &Value) -> Option<String> {
    if call.pending {
        return None;
    }
    let output = call.output.as_deref().unwrap_or_default();
    match kind {
        ActivityKind::Edit if !call.is_error => diff_stat(&call.name, input),
        ActivityKind::Search if !call.is_error => {
            let hits = output.lines().filter(|l| !l.trim().is_empty()).count();
            Some(match hits {
                0 => "no hits".to_owned(),
                1 => "1 hit".to_owned(),
                n => format!("{n} hits"),
            })
        }
        ActivityKind::Command => {
            let failures = failed_count(output);
            match (call.is_error, failures) {
                (_, Some(n)) if n > 0 => Some(format!("{n} failed")),
                (true, _) => Some("failed".to_owned()),
                (false, _) if verifies(&call.summary) => Some("passed".to_owned()),
                (false, _) => None,
            }
        }
        _ if call.is_error => Some("failed".to_owned()),
        _ => None,
    }
}

/// Whether a command is a test, build or lint run, which "passed" says something about.
fn verifies(command: &str) -> bool {
    ["test", "check", "clippy", "build", "lint", "fmt"]
        .iter()
        .any(|word| command.contains(word))
}

/// The last "N failed" in a command's output.
fn failed_count(output: &str) -> Option<u32> {
    output
        .match_indices(" failed")
        .filter_map(|(at, _)| {
            let digits: String = output[..at]
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            digits.parse().ok()
        })
        .last()
}

/// "+3 -1": the lines an edit added and removed.
fn diff_stat(tool: &str, input: &Value) -> Option<String> {
    let lines = |v: Option<&Value>| v.and_then(Value::as_str).map_or(0, |s| s.lines().count());
    let (added, removed) = match tool.to_ascii_lowercase().as_str() {
        "write" => (lines(input.get("content")), 0),
        "notebookedit" => (lines(input.get("new_source")), 0),
        "multiedit" => input
            .get("edits")
            .and_then(Value::as_array)
            .map_or((0, 0), |edits| {
                edits.iter().fold((0, 0), |(a, r), e| {
                    (
                        a + lines(e.get("new_string")),
                        r + lines(e.get("old_string")),
                    )
                })
            }),
        _ => (
            lines(input.get("new_string")),
            lines(input.get("old_string")),
        ),
    };
    match (added, removed) {
        (0, 0) => None,
        (a, 0) => Some(format!("+{a}")),
        (0, r) => Some(format!("-{r}")),
        (a, r) => Some(format!("+{a} -{r}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(id: &str, name: &str, input: &Value, output: Option<&str>, is_error: bool) -> StepBody {
        let category = ToolCategory::of_tool(name);
        StepBody::Tool {
            call: ToolCallView {
                id: id.to_owned(),
                name: name.to_owned(),
                category,
                summary: super::super::tool_summary(category, input),
                input: input.to_string(),
                output: output.map(str::to_owned),
                is_error,
                pending: output.is_none(),
            },
            input: input.clone(),
        }
    }

    fn step(event_id: i64, at: i64, end: Option<i64>, body: StepBody) -> StepSource {
        StepSource {
            event_id,
            at_ms: at,
            end_ms: end,
            body,
        }
    }

    fn closed() -> (HashSet<String>, HashSet<(String, String)>) {
        (HashSet::new(), HashSet::new())
    }

    /// The group of `run`, opened, so its steps are in the view.
    fn build(run: Vec<StepSource>, running: bool, now: i64) -> ActivityGroupView {
        let (_, steps) = closed();
        let groups = HashSet::from([format!("activity-t1-{}", run[0].event_id)]);
        group(
            "t1",
            run,
            running,
            now,
            &OpenState {
                groups: &groups,
                steps: &steps,
            },
        )
        .expect("a group")
    }

    #[test]
    fn a_closed_group_sends_its_summary_but_not_its_steps() {
        let (groups, steps) = closed();
        let g = group(
            "t1",
            vec![step(
                1,
                0,
                Some(5),
                call("a", "Read", &json!({"file_path": "a"}), Some("x"), false),
            )],
            false,
            10,
            &OpenState {
                groups: &groups,
                steps: &steps,
            },
        )
        .expect("a group");
        assert!(!g.open);
        assert!(g.steps.is_empty());
        assert_eq!(g.counts.len(), 1);
        assert!(g.summary.starts_with("Explored"), "{}", g.summary);
    }

    #[test]
    fn exploring_only_reads_and_searches() {
        let g = build(
            vec![
                step(
                    1,
                    1000,
                    Some(1500),
                    StepBody::Thought {
                        text: "Let me look\nmore".into(),
                    },
                ),
                step(
                    2,
                    1500,
                    Some(2500),
                    call(
                        "a",
                        "Read",
                        &json!({"file_path": "src/a.rs"}),
                        Some("x"),
                        false,
                    ),
                ),
                step(
                    3,
                    2500,
                    Some(4000),
                    call(
                        "b",
                        "Grep",
                        &json!({"pattern": "foo"}),
                        Some("a\nb\nc"),
                        false,
                    ),
                ),
            ],
            false,
            9000,
        );
        assert_eq!(g.verb, "Explored");
        assert!(g.open);
        assert_eq!(g.elapsed_ms, Some(3000));
        assert_eq!(g.elapsed_label.as_deref(), Some("3s"));
        let labels: Vec<_> = g.counts.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["1 thought", "1 file read", "1 search"]);
        assert_eq!(g.steps[0].target, "Let me look");
        assert_eq!(g.steps[2].result_note.as_deref(), Some("3 hits"));
        assert_eq!(g.steps[1].duration_label.as_deref(), Some("1s"));
        assert!(g.failure.is_none());
        assert_eq!(
            g.summary,
            "Explored · 3s · 1 thought, 1 file read, 1 search"
        );
        assert_eq!(g.id, "activity-t1-1");
    }

    #[test]
    fn an_edit_or_command_makes_it_worked_with_a_diff_stat() {
        let g = build(
            vec![
                step(
                    1,
                    0,
                    Some(100),
                    call(
                        "a",
                        "Edit",
                        &json!({"file_path": "a.rs", "old_string": "x", "new_string": "y\nz"}),
                        Some("ok"),
                        false,
                    ),
                ),
                step(
                    2,
                    100,
                    Some(900),
                    call(
                        "b",
                        "Bash",
                        &json!({"command": "cargo test"}),
                        Some("ok. 3 passed"),
                        false,
                    ),
                ),
            ],
            false,
            5000,
        );
        assert_eq!(g.verb, "Worked");
        assert_eq!(g.steps[0].result_note.as_deref(), Some("+2 -1"));
        assert_eq!(g.steps[0].duration_label.as_deref(), Some("<1s"));
        assert_eq!(g.steps[1].result_note.as_deref(), Some("passed"));
    }

    #[test]
    fn a_failed_step_is_on_the_summary_and_a_later_fix_is_noted() {
        let unfixed = build(
            vec![step(
                1,
                0,
                Some(10),
                call(
                    "a",
                    "Bash",
                    &json!({"command": "cargo test"}),
                    Some("test result: FAILED. 1 passed; 2 failed"),
                    true,
                ),
            )],
            false,
            100,
        );
        let f = unfixed.failure.as_ref().expect("failure");
        assert_eq!((f.failed, f.fixed), (1, 0));
        assert_eq!(f.note, "1 step failed");
        assert_eq!(unfixed.tone, Tone::Danger);
        assert_eq!(unfixed.steps[0].result_note.as_deref(), Some("2 failed"));
        assert!(unfixed.summary.ends_with("1 step failed"));

        let fixed = build(
            vec![
                step(
                    1,
                    0,
                    Some(10),
                    call(
                        "a",
                        "Bash",
                        &json!({"command": "cargo test"}),
                        Some("boom"),
                        true,
                    ),
                ),
                step(
                    2,
                    10,
                    Some(20),
                    call(
                        "b",
                        "Edit",
                        &json!({"file_path": "a", "new_string": "q"}),
                        Some("ok"),
                        false,
                    ),
                ),
                step(
                    3,
                    20,
                    Some(30),
                    call(
                        "c",
                        "Bash",
                        &json!({"command": "cargo test"}),
                        Some("ok"),
                        false,
                    ),
                ),
            ],
            false,
            100,
        );
        let f = fixed.failure.as_ref().expect("failure");
        assert_eq!((f.failed, f.fixed), (1, 1));
        assert_eq!(f.note, "1 step failed, then fixed");
        assert_eq!(fixed.tone, Tone::Warning);
    }

    #[test]
    fn a_running_group_has_a_live_line_for_its_last_step() {
        let g = build(
            vec![
                step(
                    1,
                    0,
                    Some(1000),
                    call("a", "Read", &json!({"file_path": "a.rs"}), Some("x"), false),
                ),
                step(
                    2,
                    1000,
                    None,
                    call("b", "Grep", &json!({"pattern": "needle"}), None, false),
                ),
            ],
            true,
            13_000,
        );
        assert_eq!(g.verb, "Exploring");
        assert!(g.running);
        assert_eq!(g.elapsed_ms, Some(13_000));
        let live = g.live.expect("live");
        assert_eq!((live.step_number, live.step_count), (2, 2));
        assert_eq!(live.verb, "Searching");
        assert_eq!(live.line, "Searching needle · step 2 · 12s");
        assert_eq!(g.steps[1].tone, Tone::Active);
    }

    #[test]
    fn open_state_is_per_group_and_per_step() {
        let run = || {
            vec![step(
                7,
                0,
                Some(10),
                call("a", "Read", &json!({"file_path": "a"}), Some("x"), false),
            )]
        };
        let groups = HashSet::from(["activity-t1-7".to_owned()]);
        let steps = HashSet::from([("activity-t1-7".to_owned(), "a".to_owned())]);
        let g = group(
            "t1",
            run(),
            false,
            0,
            &OpenState {
                groups: &groups,
                steps: &steps,
            },
        )
        .expect("group");
        assert!(g.open && g.steps[0].open);
        // The id is the same while later steps stream in.
        let mut longer = run();
        longer.push(step(8, 10, None, StepBody::Thought { text: "hm".into() }));
        let g = group(
            "t1",
            longer,
            true,
            20,
            &OpenState {
                groups: &groups,
                steps: &steps,
            },
        )
        .expect("group");
        assert!(g.open && g.id == "activity-t1-7");
        assert!(!g.steps[1].open);
    }

    #[test]
    fn only_thoughts_is_thought() {
        let g = build(
            vec![step(
                1,
                0,
                Some(2000),
                StepBody::Thought { text: "hmm".into() },
            )],
            false,
            5000,
        );
        assert_eq!(g.verb, "Thought");
    }
}
