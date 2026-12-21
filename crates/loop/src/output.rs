//! Live output: an agent turn's events as plan output lines, tagged with the task, so the app's
//! run screen can follow along. Streamed text is coalesced into whole lines; a tool call becomes
//! one summary line.

use ot_agents::{AgentEvent, Outcome};
use ot_store::Store;
use ot_store::domain::{PlanId, TaskId};
use serde_json::Value;

/// The longest line written; longer ones are cut.
const MAX_LINE: usize = 2000;
/// The longest tool-call detail shown.
const MAX_DETAIL: usize = 160;

/// Turns events into lines. Pure, so it is tested without a store.
#[derive(Debug, Default)]
pub(crate) struct Lines {
    /// Streamed text not yet ended by a newline.
    partial: String,
    /// Whether text streamed since the last complete text block (which then repeats it).
    streamed: bool,
}

impl Lines {
    /// The lines `event` completes.
    pub(crate) fn push(&mut self, event: &AgentEvent) -> Vec<String> {
        let mut lines = Vec::new();
        match event {
            AgentEvent::TextDelta(text) => {
                self.streamed = true;
                self.partial.push_str(text);
                while let Some(end) = self.partial.find('\n') {
                    let line: String = self.partial.drain(..=end).collect();
                    push_line(&mut lines, line.trim_end());
                }
            }
            AgentEvent::Text(text) => {
                if self.streamed {
                    self.flush_into(&mut lines);
                } else {
                    for line in text.lines() {
                        push_line(&mut lines, line);
                    }
                }
                self.streamed = false;
            }
            AgentEvent::ToolCall { name, input, .. } => {
                self.flush_into(&mut lines);
                lines.push(tool_line(name, input));
            }
            AgentEvent::ToolResult {
                output, is_error, ..
            } if *is_error => {
                self.flush_into(&mut lines);
                lines.push(format!(
                    "[tool] failed: {}",
                    cut(failure_line(output), MAX_DETAIL)
                ));
            }
            AgentEvent::PermissionDenied { tool, message } => {
                self.flush_into(&mut lines);
                lines.push(format!(
                    "[tool] permission denied: {tool}: {}",
                    cut(message.trim(), MAX_DETAIL)
                ));
            }
            // A result is the end of a turn, not necessarily of the task: the CLI can emit more
            // than one in a run (a background wait re-waking the session). The runner logs
            // `finished` once, for the result it acts on ([`finished_line`]).
            AgentEvent::Finished { outcome, turns, .. } => {
                self.flush_into(&mut lines);
                let mut line = format!("[agent] turn ended: {}", outcome_text(outcome));
                if let Some(turns) = turns {
                    line.push_str(&format!(", {turns} turns"));
                }
                lines.push(line);
            }
            AgentEvent::Compacted {
                pre_tokens,
                post_tokens,
                ..
            } => {
                self.flush_into(&mut lines);
                lines.push(match (pre_tokens, post_tokens) {
                    (Some(pre), Some(post)) => {
                        format!("[agent] compacted the context: {pre} → {post} tokens")
                    }
                    _ => "[agent] compacted the context".to_owned(),
                });
            }
            // Only a chat's run is steered, and only its composer lists commands.
            AgentEvent::Steered { .. }
            | AgentEvent::Commands(_)
            | AgentEvent::SessionStarted { .. }
            | AgentEvent::Thinking(_)
            | AgentEvent::ToolResult { .. }
            | AgentEvent::ToolOutput { .. }
            | AgentEvent::PermissionRequested { .. }
            | AgentEvent::QuestionAsked { .. }
            // A subagent's own steps are not the task's: the loop log keeps the agent's.
            | AgentEvent::SubagentStarted { .. }
            | AgentEvent::Subagent { .. }
            | AgentEvent::SubagentEnded { .. }
            | AgentEvent::Other { .. } => {}
        }
        lines
    }

    /// Whatever streamed text is left, as a line.
    pub(crate) fn flush(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        self.flush_into(&mut lines);
        lines
    }

    fn flush_into(&mut self, lines: &mut Vec<String>) {
        let rest = std::mem::take(&mut self.partial);
        push_line(lines, rest.trim_end());
    }
}

/// How a result reads in a line.
fn outcome_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Success => "success".to_owned(),
        Outcome::Error { message } | Outcome::ContextOverflow { message } => {
            format!("error: {}", cut(message.trim(), MAX_DETAIL))
        }
        Outcome::UsageLimited(_) => "usage limit reached".to_owned(),
    }
}

/// The line for the result the runner acts on, once a turn's process has exited. `cost_usd` is
/// the CLI's session total at that result.
pub(crate) fn finished_line(
    outcome: &Outcome,
    turns: Option<u32>,
    cost_usd: Option<f64>,
) -> String {
    let mut line = format!("[agent] finished: {}", outcome_text(outcome));
    if let Some(turns) = turns {
        line.push_str(&format!(", {turns} turns"));
    }
    if let Some(cost) = cost_usd {
        line.push_str(&format!(", ${cost:.4}"));
    }
    line
}

fn push_line(lines: &mut Vec<String>, line: &str) {
    if !line.trim().is_empty() {
        lines.push(cut(line, MAX_LINE));
    }
}

/// Words that mark a line of a failed tool's output as its error, matched case-insensitively.
const ERROR_MARKS: [&str; 10] = [
    "error",
    "fatal",
    "failed",
    "failure",
    "illegal",
    "invalid",
    "not found",
    "no such",
    "denied",
    "panicked",
];

/// The line of a failed tool's output that says why it failed. Output often starts with stdout
/// (`?? hello.txt`) and only later reaches the error, so the first line that reads as one wins;
/// failing that, the last line, where an error usually ends up. Claude's `Exit code N` header
/// says that it failed, not why, so it is passed over while anything else is left.
fn failure_line(output: &str) -> &str {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let telling: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !is_exit_code(line))
        .collect();
    let candidates = if telling.is_empty() { &lines } else { &telling };
    candidates
        .iter()
        .copied()
        .find(|line| {
            let lower = line.to_lowercase();
            ERROR_MARKS.iter().any(|mark| lower.contains(mark))
        })
        .or_else(|| candidates.last().copied())
        .unwrap_or("")
}

/// Whether `line` is Claude's `Exit code N` header.
fn is_exit_code(line: &str) -> bool {
    line.strip_prefix("Exit code ")
        .is_some_and(|code| code.trim_start_matches('-').parse::<i64>().is_ok())
}

/// `text` cut to at most `max` characters, marked when cut.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(max).collect();
    kept.push_str("...");
    kept
}

/// One line for a tool call: its name and the input field that says what it does.
fn tool_line(name: &str, input: &Value) -> String {
    let detail = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|key| input.get(*key).and_then(Value::as_str))
    .map(|detail| detail.split_whitespace().collect::<Vec<_>>().join(" "));
    match detail {
        Some(detail) if !detail.is_empty() => {
            format!("[tool] {name}: {}", cut(&detail, MAX_DETAIL))
        }
        _ => format!("[tool] {name}"),
    }
}

/// Writes lines to a plan's output for one task. Output is narration: a failed write is logged,
/// never a reason to stop the run.
#[derive(Debug)]
pub(crate) struct PlanOutput {
    store: Store,
    plan_id: PlanId,
}

impl PlanOutput {
    pub(crate) const fn new(store: Store, plan_id: PlanId) -> Self {
        Self { store, plan_id }
    }

    pub(crate) async fn line(&self, task_id: Option<TaskId>, line: &str) {
        if let Err(err) = self
            .store
            .append_output(self.plan_id, task_id, None, line)
            .await
        {
            tracing::warn!(plan_id = %self.plan_id, %err, "could not append plan output");
        }
    }

    pub(crate) async fn lines(&self, task_id: Option<TaskId>, lines: Vec<String>) {
        for line in lines {
            self.line(task_id, &line).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn streamed_text_becomes_whole_lines_once() {
        let mut lines = Lines::default();
        let mut out = Vec::new();
        for event in [
            AgentEvent::TextDelta("Hel".to_owned()),
            AgentEvent::TextDelta("lo\nwor".to_owned()),
            AgentEvent::TextDelta("ld".to_owned()),
            AgentEvent::Text("Hello\nworld".to_owned()),
        ] {
            out.extend(lines.push(&event));
        }
        assert_eq!(out, ["Hello", "world"]);
    }

    #[test]
    fn whole_text_without_deltas_is_written() {
        let mut lines = Lines::default();
        assert_eq!(
            lines.push(&AgentEvent::Text("a\n\nb".to_owned())),
            ["a", "b"]
        );
    }

    #[test]
    fn tool_calls_and_a_result_are_one_line_each() {
        let mut lines = Lines::default();
        let mut out = lines.push(&AgentEvent::TextDelta("thinking aloud".to_owned()));
        out.extend(lines.push(&AgentEvent::ToolCall {
            id: "1".to_owned(),
            name: "Bash".to_owned(),
            input: json!({"command": "cargo   test\n-p x", "description": "run"}),
        }));
        out.extend(lines.push(&AgentEvent::ToolCall {
            id: "2".to_owned(),
            name: "TodoWrite".to_owned(),
            input: json!({"todos": []}),
        }));
        out.extend(lines.push(&AgentEvent::Finished {
            outcome: Outcome::Success,
            result: Some("done".to_owned()),
            cost_usd: Some(0.01),
            turns: Some(3),
            usage: None,
            last_call_usage: None,
            context_window: None,
        }));
        assert_eq!(
            out,
            [
                "thinking aloud",
                "[tool] Bash: cargo test -p x",
                "[tool] TodoWrite",
                "[agent] turn ended: success, 3 turns",
            ]
        );
    }

    #[test]
    fn the_finished_line_carries_the_cost_once() {
        assert_eq!(
            finished_line(&Outcome::Success, Some(3), Some(0.01)),
            "[agent] finished: success, 3 turns, $0.0100"
        );
        assert_eq!(
            finished_line(&Outcome::Success, None, None),
            "[agent] finished: success"
        );
    }

    fn failed(output: &str) -> Vec<String> {
        Lines::default().push(&AgentEvent::ToolResult {
            id: "1".to_owned(),
            output: output.to_owned(),
            is_error: true,
        })
    }

    #[test]
    fn a_failure_shows_its_error_line_not_the_first_stdout_line() {
        assert_eq!(
            failed("?? hello.txt\ncat: illegal option -- A\nusage: cat [-belnstuv] [file ...]"),
            ["[tool] failed: cat: illegal option -- A"]
        );
    }

    #[test]
    fn a_failure_skips_claudes_exit_code_header() {
        assert_eq!(
            failed("Exit code 101\n   Compiling x\nerror[E0425]: cannot find value `y`"),
            ["[tool] failed: error[E0425]: cannot find value `y`"]
        );
    }

    #[test]
    fn a_failure_without_an_error_word_shows_its_last_line() {
        assert_eq!(
            failed("Exit code 1\nchecking a\nchecking b\n"),
            ["[tool] failed: checking b"]
        );
        assert_eq!(failed("Exit code 2"), ["[tool] failed: Exit code 2"]);
        assert_eq!(failed(""), ["[tool] failed: "]);
    }
}
