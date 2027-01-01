//! What the loop records of each task attempt (plan 01a28f12): a recorded agent stream played
//! through the driver's own decoder, so the totals are what the CLI reported.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use ot_agents::claude::ClaudeDecoder;
use ot_agents::codex::CodexDecoder;
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, RunRequest};
use ot_store::domain::{
    AttemptEnding, NewTask, RunStatus, TaskAttemptKind, TaskCheckOutcome, TaskTurnKind, TurnCheck,
    TurnOutcome, TurnTokens, WorkStatus,
};
use serde_json::json;

use crate::drivers::Fixture;

/// A CLI of `id` that writes a file and prints a recorded turn's stdout, decoded by that CLI's
/// own decoder.
#[derive(Debug)]
struct Replayed {
    id: &'static str,
    stdout: PathBuf,
}

impl Replayed {
    fn new(id: &'static str, scenario: &str, dir: &Path) -> anyhow::Result<Arc<Self>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../fixtures/replays/{id}/{scenario}.ndjson"));
        let recording = Recording::load(&path)?;
        let stdout = dir.join(format!("{id}-{scenario}.stdout"));
        std::fs::write(&stdout, recording.stdout.join("\n") + "\n")?;
        Ok(Arc::new(Self { id, stdout }))
    }
}

impl AgentDriver for Replayed {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id.to_owned(),
            name: self.id.to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec![
                "-c".into(),
                format!("echo work >> work.txt; cat '{}'", self.stdout.display()).into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        match self.id {
            "codex" => Box::new(CodexDecoder::default()),
            _ => Box::new(ClaudeDecoder::default()),
        }
    }
}

#[tokio::test]
async fn a_completed_task_records_its_attempt_and_the_turns_reported_totals() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let plan = fx
        .plan(
            "chore",
            Some(json!({ "run": { "validationCommands": ["true"] } })),
        )
        .await?;
    let driver = Replayed::new("claude", "simple-turn", &fx.root)?;
    let (run, result) = fx.run(plan, "claude", driver, None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let task = fx.store.list_tasks(plan).await?.pop().context("no task")?;
    assert_eq!(task.status, WorkStatus::Completed, "{task:?}");

    let attempts = fx.store.task_attempts_of_run(run.id).await?;
    let [attempt] = attempts.as_slice() else {
        anyhow::bail!("expected one attempt: {attempts:?}");
    };
    assert_eq!(attempt.task_id, task.id);
    assert_eq!(attempt.kind, TaskAttemptKind::Task);
    assert_eq!(attempt.ending, Some(AttemptEnding::Committed));
    assert_eq!(attempt.check_outcome, Some(TaskCheckOutcome::Passed));
    assert_eq!(attempt.driver, "claude");
    assert_eq!(attempt.category, "chore");
    // The model the recorded session reported, since nothing was routed.
    assert!(attempt.model.is_some(), "{attempt:?}");
    assert!(attempt.ended_at.is_some());

    let turns = fx.store.task_turns_of_task(task.id).await?;
    let [turn] = turns.as_slice() else {
        anyhow::bail!("expected one turn: {turns:?}");
    };
    assert_eq!(turn.kind, TaskTurnKind::Task);
    assert_eq!(turn.attempt_id, Some(attempt.session_id));
    assert_eq!(turn.outcome, TurnOutcome::Success);
    assert_eq!(turn.cost_usd, Some(0.062_450_7));
    assert!(turn.turns.is_some(), "{turn:?}");
    assert_eq!(
        turn.tokens,
        Some(TurnTokens {
            input: 2,
            output: 4,
            cache_read: 24_747,
            cache_write: 14_983,
        })
    );
    assert_eq!(turn.check, Some(TurnCheck::Passed));
    // The id the CLI reported: what `usage_entries` rows of the session are keyed by.
    assert!(
        turn.agent_session_id
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        "{turn:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_blocked_task_records_each_turn_and_a_driver_without_cost_leaves_it_null()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan(
            "chore",
            Some(json!({ "run": { "validationCommands": ["false"] } })),
        )
        .await?;
    let driver = Replayed::new("codex", "simple-turn", &fx.root)?;
    let (run, _) = fx.run(plan, "codex", driver, None).await?;
    let task = fx.store.list_tasks(plan).await?.pop().context("no task")?;
    assert_eq!(task.status, WorkStatus::Blocked, "{task:?}");

    let attempts = fx.store.task_attempts_of_run(run.id).await?;
    let [attempt] = attempts.as_slice() else {
        anyhow::bail!("expected one attempt: {attempts:?}");
    };
    assert_eq!(attempt.ending, Some(AttemptEnding::Blocked));
    assert_eq!(attempt.check_outcome, Some(TaskCheckOutcome::Failed));
    assert_eq!(attempt.driver, "codex");

    let turns = fx.store.task_turns_of_task(task.id).await?;
    let kinds: Vec<_> = turns.iter().map(|t| (t.kind, t.check)).collect();
    assert_eq!(
        kinds,
        [
            (TaskTurnKind::Task, Some(TurnCheck::Failed)),
            (TaskTurnKind::ValidationFix, Some(TurnCheck::Failed)),
        ]
    );
    for turn in &turns {
        assert_eq!(turn.attempt_id, Some(attempt.session_id));
        // Codex reports tokens but no cost: the cost stays unknown, never $0.
        assert_eq!(turn.cost_usd, None, "{turn:?}");
        assert!(turn.tokens.is_some(), "{turn:?}");
    }
    Ok(())
}

/// The plan output of `plan`, one chunk per line.
async fn output_text(fx: &Fixture, plan: ot_store::domain::PlanId) -> anyhow::Result<String> {
    let output = fx.store.list_output(plan, 0, None, 5_000).await?;
    Ok(output
        .iter()
        .map(|c| c.content.as_str())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Once the run's reported spend reaches `maxRunCostUsd`, the next turn is not started: its
/// task is blocked naming the ceiling and the spend, and the run stops there (plan 01a28f12).
#[tokio::test]
async fn a_run_past_its_cost_ceiling_starts_no_further_turn() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // One recorded claude turn costs $0.06, over the $0.05 ceiling.
    let plan = fx
        .plan(
            "chore",
            Some(json!({ "run": { "validationCommands": ["true"], "maxRunCostUsd": 0.05 } })),
        )
        .await?;
    fx.store.create_task(NewTask::new(plan, "Second")).await?;
    fx.store.create_task(NewTask::new(plan, "Third")).await?;
    let driver = Replayed::new("claude", "simple-turn", &fx.root)?;
    let (run, _) = fx.run(plan, "claude", driver, None).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");

    let tasks = fx.store.list_tasks(plan).await?;
    let [first, second, third] = tasks.as_slice() else {
        anyhow::bail!("expected three tasks: {tasks:?}");
    };
    assert_eq!(first.status, WorkStatus::Completed, "{first:?}");
    assert_eq!(second.status, WorkStatus::Blocked, "{second:?}");
    assert_eq!(third.status, WorkStatus::Pending, "the run stopped there");
    let reason = "run cost ceiling $0.05 reached ($0.06 spent), so no further agent turn was \
                  started (run.maxRunCostUsd in the plan's run config)";
    let summary = second.summary.as_deref().unwrap_or_default();
    assert!(summary.contains(reason), "{summary}");
    assert_eq!(fx.store.task_turns_of_task(first.id).await?.len(), 1);
    assert!(
        fx.store.task_turns_of_task(second.id).await?.is_empty(),
        "the turn past the ceiling never started"
    );

    let text = output_text(&fx, plan).await?;
    assert!(
        text.contains(
            "[loop] the run starts no agent turn once it has cost $0.05 \
             (run.maxRunCostUsd in the plan's run config)"
        ),
        "{text}"
    );
    assert!(text.contains(&format!("[loop] {reason}")), "{text}");
    assert!(!text.contains("cannot apply"), "{text}");
    Ok(())
}

/// A driver that reports no cost is never stopped by the ceiling (unknown is not $0, nor over
/// it), and the run says so once, however many turns it takes.
#[tokio::test]
async fn a_driver_without_cost_is_not_stopped_and_says_so_once() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan(
            "chore",
            Some(json!({ "run": { "validationCommands": ["true"], "maxRunCostUsd": 0.01 } })),
        )
        .await?;
    fx.store.create_task(NewTask::new(plan, "Second")).await?;
    let driver = Replayed::new("codex", "simple-turn", &fx.root)?;
    let (run, result) = fx.run(plan, "codex", driver, None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let tasks = fx.store.list_tasks(plan).await?;
    assert_eq!(tasks.len(), 2);
    for task in &tasks {
        assert_eq!(task.status, WorkStatus::Completed, "{task:?}");
        assert_eq!(fx.store.task_turns_of_task(task.id).await?.len(), 1);
    }

    let text = output_text(&fx, plan).await?;
    let notice = "[loop] the cost ceiling of $0.01 cannot apply: codex does not report cost \
                  (run.maxRunCostUsd in the plan's run config)";
    assert_eq!(text.matches(notice).count(), 1, "{text}");
    assert!(!text.contains("run cost ceiling"), "{text}");
    Ok(())
}
