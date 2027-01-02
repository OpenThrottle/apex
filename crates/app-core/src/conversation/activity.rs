//! The activity line: every thought and tool call of a turn, folded into one line (board 5 of
//! plan 01a26c40).
//!
//! A turn's steps are its thoughts and tool calls. However many stretches of work a turn had
//! between its pieces of text, they fold into one [`ActivityGroupView`] that sits where the first
//! step happened: a step count, the elapsed time, counts by kind, the failed steps, the cost
//! where known, and the steps in order. Everything else a turn holds (text, a permission or
//! question card, a warning, a visual, an app, a child-agent card) stays in its own place. Counts,
//! durations, notes and filters are computed here; a UI only draws them.
//!
//! While the turn runs the line only counts ("7 steps so far"); the step in flight is
//! the live line the status strip above the composer draws, so the transcript does not move on
//! every step.
//!
//! Open or closed is view state, held by the conversation per group id (closed by default), per
//! step, and the filter per group. A group's id comes from its first event, so it survives
//! streaming: later steps join the group without changing it.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{SUMMARY_MAX, ToolCallView, ToolCategory, drawer};
use crate::common::{Tone, clip};
use crate::tool_name::ToolName;

/// From how many steps an open line shows its filter row.
pub const FILTER_MIN_STEPS: usize = 6;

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
    pub(super) const fn of(category: ToolCategory) -> Self {
        match category {
            ToolCategory::Command => Self::Command,
            ToolCategory::Edit => Self::Edit,
            ToolCategory::Read => Self::Read,
            ToolCategory::Search => Self::Search,
            ToolCategory::Web => Self::Web,
            ToolCategory::Other => Self::Other,
        }
    }

    /// The step's label: "Read", "Run", "Thought".
    const fn label(self) -> &'static str {
        match self {
            Self::Thought => "Thought",
            Self::Read => "Read",
            Self::Search => "Search",
            Self::Edit => "Edit",
            Self::Command => "Run",
            Self::Web => "Web",
            Self::Other => "Tool",
        }
    }

    /// What the live line says while a step of this kind runs.
    pub(super) const fn live_verb(self) -> &'static str {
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

    /// Whether a turn with this step has changed or run something, rather than only looked.
    const fn works(self) -> bool {
        matches!(self, Self::Edit | Self::Command | Self::Other)
    }
}

/// Which steps an open line lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActivityFilter {
    #[default]
    All,
    Edits,
    Commands,
    Failed,
}

impl ActivityFilter {
    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Edits => "Edits",
            Self::Commands => "Commands",
            Self::Failed => "Failed",
        }
    }

    fn matches(self, step: &ActivityStepView) -> bool {
        match self {
            Self::All => true,
            Self::Edits => step.kind == ActivityKind::Edit,
            Self::Commands => step.kind == ActivityKind::Command,
            Self::Failed => failed(step),
        }
    }
}

/// One button of the filter row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityFilterView {
    pub filter: ActivityFilter,
    /// "Edits".
    pub label: String,
    pub count: u32,
    pub selected: bool,
}

/// What the folded line says about the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityState {
    /// Finished, nothing failed.
    Done,
    /// Finished with at least one failed step.
    Failed,
    /// The turn is working.
    Running,
    /// The turn waits on the user: a permission or a question.
    Waiting,
}

/// How many steps of one kind a group has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityCountView {
    pub kind: ActivityKind,
    pub count: u32,
    /// "3 files read".
    pub label: String,
}

/// The failed steps on a group's folded line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityFailureView {
    pub failed: u32,
    /// How many of the failed steps a later step of the same kind then succeeded at.
    pub fixed: u32,
    /// "1 step failed", "2 steps failed, then fixed" or "2 steps failed, 1 fixed later".
    pub note: String,
    /// The folded line's badge: "1 failed", or "2 failed, fixed" when later steps fixed them all.
    pub badge: String,
}

/// The step in flight: what the status strip says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityLiveView {
    /// "Reading".
    pub verb: String,
    /// The step's one-line target; for a tool of no known kind, its name in words and then its
    /// argument: "Register plan run: apex".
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

/// A file an edit step wrote, in one of the thread's repositories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepFileView {
    /// Its absolute path: what `ChangesInput::RevealPath` takes.
    pub path: String,
    /// The path inside its repository, and the repository's name in a thread with several.
    pub label: String,
    /// "Open diff of src/lib.rs".
    pub accessible_label: String,
    /// The turn that wrote it, when that turn still has a snapshot: the diff opens on what the
    /// turn changed (`ChangesInput::RevealPath`'s `turn_id`), not on the branch.
    pub turn_id: Option<String>,
}

/// One thought or tool call of a turn.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityStepView {
    /// Stable within the group: the tool call's id, or `thought-<event id>`.
    pub id: String,
    pub kind: ActivityKind,
    /// "Read", "Run", "Thought"; "Tool" for one of no known kind, which [`Self::tool_name`] names.
    pub kind_label: String,
    /// "Register plan run": the tool in words, only for a step of kind [`ActivityKind::Other`]. The
    /// agent's own name is the detail's [`ToolCallView::name`].
    pub tool_name: Option<String>,
    /// "openthrottle": the MCP server of [`Self::tool_name`], drawn quieter beside it.
    pub tool_server: Option<String>,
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
    /// A command step's command, whole: what Copy command and Open in Terminal use.
    pub command: Option<String>,
    /// A finished command's exit code, when its output names one (0 for one that succeeded).
    pub exit_code: Option<i32>,
    /// Under the output: "exit 100 · 44 lines".
    pub output_note: Option<String>,
    /// The files to offer "Open diff" for: none but on an edit step.
    pub files: Vec<StepFileView>,
}

/// Every thought and tool call of a turn, folded into one line.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityGroupView {
    /// Stable across live updates.
    pub id: String,
    /// "Explored" or "Worked" ("Thought" when only thinking); "Exploring", "Working" and
    /// "Thinking" while the turn runs.
    pub verb: String,
    pub state: ActivityState,
    pub step_count: u32,
    pub elapsed_ms: Option<i64>,
    /// "12s".
    pub elapsed_label: Option<String>,
    /// Thoughts, files read, searches, edits, commands, web requests and other tools, in that
    /// order, those with none left out.
    pub counts: Vec<ActivityCountView>,
    pub failure: Option<ActivityFailureView>,
    /// The folded line, before its badges: "9 steps · 9m 12s · 1 thought, 1 edit, 7 commands",
    /// or "7 steps so far" while the turn runs or waits: its time is the status strip's.
    pub line: String,
    /// "Needs approval" or "Needs your answer" while the turn waits on the user.
    pub waiting_label: Option<String>,
    /// "$1.35", once the turn reported a cost.
    pub cost_label: Option<String>,
    /// The whole line in words, for a tooltip and assistive technology.
    pub summary: String,
    /// Danger for a failure no later step fixed, Warning for one that was fixed or while waiting,
    /// Active while running, else Neutral.
    pub tone: Tone,
    pub running: bool,
    /// Only while a step is in flight.
    pub live: Option<ActivityLiveView>,
    /// The steps are showing: the user's choice, closed by default.
    pub open: bool,
    /// The filter row: All, Edits, Commands, and Failed when a step failed. Empty while closed or
    /// under [`FILTER_MIN_STEPS`] steps.
    pub filters: Vec<ActivityFilterView>,
    /// The steps the selected filter keeps, in order. Empty while the line is closed.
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
    Thought {
        text: String,
    },
    Tool {
        call: ToolCallView,
        input: Value,
        /// The files an edit wrote in the thread's repositories.
        files: Vec<StepFileView>,
    },
}

/// What the user opened and picked.
pub(super) struct OpenState<'a> {
    pub groups: &'a HashSet<String>,
    pub steps: &'a HashSet<(String, String)>,
    pub filters: &'a HashMap<String, ActivityFilter>,
}

/// Where the turn is, for its line.
pub(super) struct TurnActivity<'a> {
    pub turn_id: &'a str,
    /// The turn is still open.
    pub running: bool,
    /// Its last step is the newest thing in the turn, so it is the step in flight.
    pub live: bool,
    /// What the turn waits on the user for: "Needs approval".
    pub waiting: Option<&'static str>,
    pub cost_label: Option<String>,
    pub now_ms: i64,
    /// List and count only the steps that failed or are still running.
    pub unsuccessful_only: bool,
}

/// The id of the group whose first step is `event_id` in turn `turn_id`.
pub(super) fn group_id(turn_id: &str, event_id: i64) -> String {
    format!("activity-{turn_id}-{event_id}")
}

/// Fold a turn's steps into its line.
pub(super) fn group(
    turn: &TurnActivity<'_>,
    run: Vec<StepSource>,
    open: &OpenState<'_>,
) -> Option<ActivityGroupView> {
    let first = run.first()?;
    let id = group_id(turn.turn_id, first.event_id);
    let (running, now_ms) = (turn.running, turn.now_ms);
    let started = first.at_ms;
    let finished = run.iter().filter_map(|s| s.end_ms).max();
    let elapsed_ms = if running {
        Some((now_ms - started).max(0))
    } else {
        finished.map(|end| (end - started).max(0))
    };

    let live_index = (running && turn.live).then(|| run.len() - 1);
    let steps: Vec<ActivityStepView> = run
        .iter()
        .enumerate()
        .map(|(index, source)| step_view(source, now_ms, live_index == Some(index), &id, open))
        .collect();

    // Whether a failure was fixed is told from every step, the hidden ones too.
    let failure = failure(&steps);
    let (mut steps, mut run) = (steps, run);
    let mut live_index = live_index;
    if turn.unsuccessful_only {
        let keep: Vec<bool> = steps
            .iter()
            .enumerate()
            .map(|(i, s)| failed(s) || pending(s) || live_index == Some(i))
            .collect();
        live_index = live_index.map(|live| keep[..live].iter().filter(|k| **k).count());
        let mut kept = keep.iter();
        steps.retain(|_| kept.next() == Some(&true));
        let mut kept = keep.iter();
        run.retain(|_| kept.next() == Some(&true));
        if steps.is_empty() {
            return None;
        }
    }
    let counts = counts(&steps);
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
    let step_count = u32::try_from(steps.len()).unwrap_or(u32::MAX);
    let waiting_label = turn.waiting.filter(|_| running).map(str::to_owned);
    let state = match (&waiting_label, running, &failure) {
        (Some(_), _, _) => ActivityState::Waiting,
        (None, true, _) => ActivityState::Running,
        (None, false, Some(_)) => ActivityState::Failed,
        (None, false, None) => ActivityState::Done,
    };

    let steps_word = if step_count == 1 { "step" } else { "steps" };
    let mut parts = vec![if running {
        format!("{step_count} {steps_word} so far")
    } else {
        format!("{step_count} {steps_word}")
    }];
    // The running time lives in the status strip above the composer; the line keeps still.
    if !running {
        parts.extend(elapsed_label.clone());
    }
    if !running && !counts.is_empty() {
        parts.push(
            counts
                .iter()
                .map(|c| c.label.clone())
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    let line = parts.join(" · ");
    let cost_label = turn.cost_label.clone().filter(|_| !running);
    let summary = std::iter::once(line.clone())
        .chain(failure.as_ref().map(|f| f.note.clone()))
        .chain(waiting_label.clone())
        .chain(cost_label.clone())
        .collect::<Vec<_>>()
        .join(" · ");

    let tone = match (&failure, state) {
        (Some(f), _) if f.fixed < f.failed => Tone::Danger,
        (Some(_), _) | (None, ActivityState::Waiting) => Tone::Warning,
        (None, ActivityState::Running) => Tone::Active,
        (None, _) => Tone::Neutral,
    };
    let live = live_index.map(|index| {
        let (source, step) = (&run[index], &steps[index]);
        let elapsed_ms = (now_ms - source.at_ms).max(0);
        let step_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let elapsed_label = duration(elapsed_ms);
        let target = match &step.tool_name {
            Some(name) if step.target.is_empty() => name.clone(),
            Some(name) => format!("{name}: {}", step.target),
            None => step.target.clone(),
        };
        ActivityLiveView {
            line: format!(
                "{} {target} · step {step_number} · {elapsed_label}",
                step.kind.live_verb(),
            )
            .replace("  ", " "),
            verb: step.kind.live_verb().to_owned(),
            target,
            step_number,
            step_count,
            elapsed_ms,
            elapsed_label,
        }
    });

    let is_open = open.groups.contains(&id);
    let any_failed = failure.is_some();
    // A stale "Failed" (nothing fails any more) falls back to All.
    let filter = open
        .filters
        .get(&id)
        .copied()
        .filter(|f| *f != ActivityFilter::Failed || any_failed)
        .unwrap_or_default();
    let filters = if is_open && steps.len() >= FILTER_MIN_STEPS {
        [
            ActivityFilter::All,
            ActivityFilter::Edits,
            ActivityFilter::Commands,
            ActivityFilter::Failed,
        ]
        .into_iter()
        .filter(|f| *f != ActivityFilter::Failed || any_failed)
        .map(|f| ActivityFilterView {
            filter: f,
            label: f.label().to_owned(),
            count: u32::try_from(steps.iter().filter(|s| f.matches(s)).count()).unwrap_or(u32::MAX),
            selected: f == filter,
        })
        .collect()
    } else {
        Vec::new()
    };
    // A closed line draws its summary, counts and live line, all worked out above; its steps
    // (each tool call's full input and output) are drawn only once it is opened, so they are not
    // sent until then: they crossed the FFI on every push (plan f7745a8b).
    let steps = if is_open {
        steps.into_iter().filter(|s| filter.matches(s)).collect()
    } else {
        Vec::new()
    };
    Some(ActivityGroupView {
        open: is_open,
        id,
        verb,
        state,
        step_count,
        elapsed_ms,
        elapsed_label,
        counts,
        failure,
        line,
        waiting_label,
        cost_label,
        summary,
        tone,
        running,
        live,
        filters,
        steps,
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
        StepBody::Tool { call, input, .. } => {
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
    let (tool_name, tool_server) = match &source.body {
        StepBody::Tool { call, .. } if kind == ActivityKind::Other => {
            let tool = ToolName::of(&call.name);
            (Some(tool.name), tool.server)
        }
        _ => (None, None),
    };
    let (command, exit_code, output_note) = match &source.body {
        StepBody::Tool { call, input, .. } if kind == ActivityKind::Command => {
            let command = input
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| Some(call.summary.clone()).filter(|s| !s.is_empty()));
            let exit_code = (!call.pending).then(|| exit_code(call)).flatten();
            (command, exit_code, output_note(call, exit_code))
        }
        StepBody::Tool { call, .. } => (None, None, output_note(call, None)),
        StepBody::Thought { .. } => (None, None, None),
    };
    ActivityStepView {
        open: open.steps.contains(&(group_id.to_owned(), id.clone())),
        id,
        kind,
        kind_label: kind.label().to_owned(),
        tool_name,
        tool_server,
        target,
        result_note,
        duration_ms,
        duration_label: duration_ms.map(duration),
        tone,
        detail,
        command,
        exit_code,
        output_note,
        files: match &source.body {
            StepBody::Tool { files, .. } => files.clone(),
            StepBody::Thought { .. } => Vec::new(),
        },
    }
}

/// A finished command's exit code: the one its output names ("Exit code 100", "exit status: 2",
/// "EXIT CODE: 1"), else 0 for one that succeeded.
fn exit_code(call: &ToolCallView) -> Option<i32> {
    let output = call.output.as_deref().unwrap_or_default();
    let named = output.lines().find_map(|line| {
        let lower = line.trim().to_ascii_lowercase();
        ["exit code", "exit status", "exited with code"]
            .iter()
            .find_map(|prefix| lower.strip_prefix(prefix))
            .and_then(|rest| {
                let digits: String = rest
                    .trim_start_matches([':', ' ', '='])
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '-')
                    .collect();
                digits.parse().ok()
            })
    });
    named.or((!call.is_error).then_some(0))
}

/// "exit 100 · 44 lines": under a step's output.
fn output_note(call: &ToolCallView, exit_code: Option<i32>) -> Option<String> {
    // A running call's output is only its latest lines, so there is nothing to count.
    if call.pending {
        return None;
    }
    let lines = call.output.as_deref().map(|o| o.lines().count())?;
    let lines = match lines {
        1 => "1 line".to_owned(),
        n => format!("{n} lines"),
    };
    Some(match exit_code {
        Some(code) => format!("exit {code} \u{b7} {lines}"),
        None => lines,
    })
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
    let badge = if fixed == failed {
        format!("{failed} failed, fixed")
    } else {
        format!("{failed} failed")
    };
    Some(ActivityFailureView {
        failed,
        fixed,
        note,
        badge,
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
            files: Vec::new(),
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

    fn turn(running: bool, now: i64) -> TurnActivity<'static> {
        TurnActivity {
            turn_id: "t1",
            running,
            live: running,
            waiting: None,
            cost_label: None,
            now_ms: now,
            unsuccessful_only: false,
        }
    }

    /// The group of `run`, with `groups` open and `filter` picked for `activity-t1-1`.
    fn view(
        turn: &TurnActivity<'_>,
        run: Vec<StepSource>,
        groups: &HashSet<String>,
        filter: Option<ActivityFilter>,
    ) -> ActivityGroupView {
        let steps = HashSet::new();
        let filters: HashMap<String, ActivityFilter> = filter
            .map(|f| ("activity-t1-1".to_owned(), f))
            .into_iter()
            .collect();
        group(
            turn,
            run,
            &OpenState {
                groups,
                steps: &steps,
                filters: &filters,
            },
        )
        .expect("a group")
    }

    /// The group of `run`, opened, so its steps are in the view.
    fn build(run: Vec<StepSource>, running: bool, now: i64) -> ActivityGroupView {
        let groups = HashSet::from([format!("activity-t1-{}", run[0].event_id)]);
        view(&turn(running, now), run, &groups, None)
    }

    #[test]
    fn a_closed_group_sends_its_summary_but_not_its_steps() {
        let g = view(
            &turn(false, 10),
            vec![step(
                1,
                0,
                Some(5),
                call("a", "Read", &json!({"file_path": "a"}), Some("x"), false),
            )],
            &HashSet::new(),
            None,
        );
        assert!(!g.open);
        assert!(g.steps.is_empty() && g.filters.is_empty());
        assert_eq!(g.counts.len(), 1);
        assert_eq!(g.verb, "Explored");
        assert_eq!(g.state, ActivityState::Done);
        assert_eq!(g.line, "1 step · <1s · 1 file read");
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
        assert_eq!(g.line, "3 steps · 3s · 1 thought, 1 file read, 1 search");
        assert_eq!(g.summary, g.line);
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
        assert_eq!(f.badge, "1 failed");
        assert_eq!(unfixed.state, ActivityState::Failed);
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
        assert_eq!(f.badge, "1 failed, fixed");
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
        assert_eq!(g.state, ActivityState::Running);
        // While running the line only counts; the live step is the status strip's.
        assert_eq!(g.line, "2 steps so far");
        let live = g.live.expect("live");
        assert_eq!((live.step_number, live.step_count), (2, 2));
        assert_eq!(live.verb, "Searching");
        assert_eq!(live.line, "Searching needle · step 2 · 12s");
        assert_eq!(g.steps[1].tone, Tone::Active);
    }

    #[test]
    fn a_tool_step_is_named_in_words_and_keeps_its_raw_name_in_the_detail() {
        let raw = "mcp__openthrottle__register_plan_run";
        let input = json!({"planId": "01a2d481"});
        let g = build(
            vec![
                step(
                    1,
                    0,
                    Some(5),
                    call("a", "Read", &json!({"file_path": "a"}), Some("x"), false),
                ),
                step(
                    2,
                    5,
                    Some(9),
                    call("b", "spawn_agent", &json!({}), Some("x"), false),
                ),
                step(3, 9, None, call("c", raw, &input, None, false)),
            ],
            true,
            1_000,
        );
        let [read, spawn, run] = g.steps.as_slice() else {
            panic!("three steps: {:?}", g.steps);
        };
        assert_eq!((read.kind_label.as_str(), &read.tool_name), ("Read", &None));
        assert_eq!(spawn.tool_name.as_deref(), Some("Spawn agent"));
        assert_eq!(spawn.tool_server, None);
        assert_eq!(run.kind_label, "Tool");
        assert_eq!(run.tool_name.as_deref(), Some("Register plan run"));
        assert_eq!(run.tool_server.as_deref(), Some("openthrottle"));
        assert_eq!(run.target, "01a2d481");
        assert!(matches!(&run.detail, ActivityDetailView::Tool { call } if call.name == raw));
        let live = g.live.expect("live");
        assert_eq!(
            live.line,
            "Using Register plan run: 01a2d481 · step 3 · <1s"
        );

        let bare = build(
            vec![step(1, 0, None, call("a", raw, &json!({}), None, false))],
            true,
            1_000,
        );
        assert_eq!(bare.live.expect("live").target, "Register plan run");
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
        let filters = HashMap::new();
        let g = group(
            &turn(false, 0),
            run(),
            &OpenState {
                groups: &groups,
                steps: &steps,
                filters: &filters,
            },
        )
        .expect("group");
        assert!(g.open && g.steps[0].open);
        // The id is the same while later steps stream in.
        let mut longer = run();
        longer.push(step(8, 10, None, StepBody::Thought { text: "hm".into() }));
        let g = group(
            &turn(true, 20),
            longer,
            &OpenState {
                groups: &groups,
                steps: &steps,
                filters: &filters,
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

    /// A turn's worth of steps: two thoughts, two edits, three commands (one failed), a read.
    fn mixed_turn() -> Vec<StepSource> {
        let bash = |id: &str, cmd: &str, out: &str, err: bool| {
            call(id, "Bash", &json!({ "command": cmd }), Some(out), err)
        };
        vec![
            step(
                1,
                0,
                Some(1_000),
                StepBody::Thought {
                    text: "Plan it".into(),
                },
            ),
            step(
                2,
                1_000,
                Some(2_000),
                call("r", "Read", &json!({"file_path": "a.rs"}), Some("x"), false),
            ),
            step(
                3,
                2_000,
                Some(3_000),
                call(
                    "e1",
                    "Edit",
                    &json!({"file_path": "a.rs", "old_string": "x", "new_string": "y"}),
                    Some("ok"),
                    false,
                ),
            ),
            step(
                4,
                3_000,
                Some(30_000),
                bash(
                    "c1",
                    "cargo nextest run",
                    "FAIL a\nFAIL b\nExit code 100\n31 passed, 4 failed",
                    true,
                ),
            ),
            step(
                5,
                30_000,
                Some(31_000),
                StepBody::Thought { text: "Hm".into() },
            ),
            step(
                6,
                31_000,
                Some(32_000),
                call(
                    "e2",
                    "Write",
                    &json!({"file_path": "b.rs", "content": "1\n2"}),
                    Some("ok"),
                    false,
                ),
            ),
            step(
                7,
                32_000,
                Some(33_000),
                bash("c2", "git status", "clean", false),
            ),
            step(
                8,
                33_000,
                Some(40_000),
                bash("c3", "git push", "done", false),
            ),
        ]
    }

    #[test]
    fn a_turn_counts_its_edits_commands_thoughts_and_failure_on_one_line() {
        let mut t = turn(false, 50_000);
        t.cost_label = Some("$1.35".into());
        let g = view(&t, mixed_turn(), &HashSet::new(), None);
        assert_eq!(g.step_count, 8);
        let counts: Vec<_> = g.counts.iter().map(|c| (c.kind, c.count)).collect();
        assert_eq!(
            counts,
            [
                (ActivityKind::Thought, 2),
                (ActivityKind::Read, 1),
                (ActivityKind::Edit, 2),
                (ActivityKind::Command, 3),
            ]
        );
        assert_eq!(
            g.line,
            "8 steps · 40s · 2 thoughts, 1 file read, 2 edits, 3 commands"
        );
        // A later command succeeded, so the failure counts as fixed, but it still shows.
        let f = g.failure.as_ref().expect("a failure");
        assert_eq!((f.failed, f.fixed), (1, 1));
        assert_eq!(f.badge, "1 failed, fixed");
        assert_eq!(g.state, ActivityState::Failed);
        assert_eq!(g.cost_label.as_deref(), Some("$1.35"));
        assert!(
            g.summary.ends_with("1 step failed, then fixed · $1.35"),
            "{}",
            g.summary
        );
    }

    #[test]
    fn filters_keep_only_their_steps_and_failed_hides_when_nothing_failed() {
        let groups = HashSet::from(["activity-t1-1".to_owned()]);
        let t = turn(false, 50_000);
        let all = view(&t, mixed_turn(), &groups, None);
        let row: Vec<_> = all
            .filters
            .iter()
            .map(|f| (f.label.as_str(), f.count, f.selected))
            .collect();
        assert_eq!(
            row,
            [
                ("All", 8, true),
                ("Edits", 2, false),
                ("Commands", 3, false),
                ("Failed", 1, false),
            ]
        );
        assert_eq!(all.steps.len(), 8);

        let ids = |g: &ActivityGroupView| g.steps.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        let edits = view(&t, mixed_turn(), &groups, Some(ActivityFilter::Edits));
        assert_eq!(ids(&edits), ["e1", "e2"]);
        let commands = view(&t, mixed_turn(), &groups, Some(ActivityFilter::Commands));
        assert_eq!(ids(&commands), ["c1", "c2", "c3"]);
        let failed = view(&t, mixed_turn(), &groups, Some(ActivityFilter::Failed));
        assert_eq!(ids(&failed), ["c1"]);
        let c1 = &failed.steps[0];
        assert_eq!(c1.exit_code, Some(100));
        assert_eq!(c1.command.as_deref(), Some("cargo nextest run"));
        assert_eq!(c1.output_note.as_deref(), Some("exit 100 \u{b7} 4 lines"));

        // Nothing failed: no Failed filter, and a stale pick of it falls back to All.
        let mut clean = mixed_turn();
        clean.remove(3);
        let g = view(&t, clean, &groups, Some(ActivityFilter::Failed));
        assert!(g.failure.is_none());
        let labels: Vec<_> = g.filters.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["All", "Edits", "Commands"]);
        assert_eq!(g.steps.len(), 7);
        assert_eq!(g.steps[5].exit_code, Some(0));
    }

    #[test]
    fn a_short_turn_has_no_filter_row() {
        let groups = HashSet::from(["activity-t1-1".to_owned()]);
        let mut run = mixed_turn();
        run.truncate(FILTER_MIN_STEPS - 1);
        let g = view(&turn(false, 50_000), run, &groups, None);
        assert!(g.filters.is_empty());
        assert_eq!(g.steps.len(), FILTER_MIN_STEPS - 1);
    }

    #[test]
    fn a_turn_waiting_on_the_user_says_so() {
        let mut t = turn(true, 65_000);
        t.live = false;
        t.waiting = Some("Needs approval");
        t.cost_label = Some("$0.10".into());
        let mut run = mixed_turn();
        run.truncate(3);
        let g = view(&t, run, &HashSet::new(), None);
        assert_eq!(g.state, ActivityState::Waiting);
        assert_eq!(g.line, "3 steps so far");
        assert_eq!(g.waiting_label.as_deref(), Some("Needs approval"));
        assert_eq!(g.tone, Tone::Warning);
        assert!(g.live.is_none());
        // The cost is not final until the turn ends.
        assert!(g.cost_label.is_none());
    }
}
