//! A task's review: comments sent as its next turn, and the gate that holds the run after each
//! task (plan 01a263bd).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::{AccountResolver, Session};
use ot_jobs::{Handler, HandlerError, Job};
use ot_loop::{
    Drivers, FIX_LINE, ForgeRegistry, PlanRunner, PlanRuns, RunnerConfig, SCRIPTED_FILE,
    ScriptedDriver, StartOptions,
};
use ot_store::domain::{
    AgentAccount, NewTask, NewTaskReviewComment, PlanId, ReviewSide, RunId, RunStatus, Task,
    TaskId, TaskReviewState, TurnOutcome, UnattributedReason, WorkStatus,
};

use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::drivers::{Fake, Fixture, git_out};

/// Each turn changes a file of its own, so each has something to commit.
const CHANGE: &str = "echo x > turn-$$.txt";

struct Live {
    run: RunId,
    job: Job,
    cancel: CancellationToken,
    handle: JoinHandle<Result<(), HandlerError>>,
}

struct Rig {
    fx: Fixture,
    plan: PlanId,
    driver: Arc<Fake>,
    runner: PlanRunner,
}

impl Rig {
    /// A plan of one task with `run` as its run config's `run` section.
    async fn new(run: serde_json::Value, during: &'static str) -> anyhow::Result<Self> {
        Self::timed(run, during, Duration::from_secs(60)).await
    }

    /// [`Self::new`] with `minute` as the length of a minute of `turnTimeoutMinutes`.
    async fn timed(
        run: serde_json::Value,
        during: &'static str,
        minute: Duration,
    ) -> anyhow::Result<Self> {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", Some(json!({ "run": run }))).await?;
        let driver = Fake::with_mcp(during);
        let runner = PlanRunner::new(
            fx.store.clone(),
            RunnerConfig {
                cancel_poll: Duration::from_millis(10),
                turn_minute: minute,
                ..RunnerConfig::new(fx.worktrees())
            },
            Drivers::default().with("claude", driver.clone()),
            Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )));
        Ok(Self {
            fx,
            plan,
            driver,
            runner,
        })
    }

    async fn gated() -> anyhow::Result<Self> {
        Self::new(json!({ "reviewEachTask": true }), CHANGE).await
    }

    async fn start(&self) -> anyhow::Result<Live> {
        let run = PlanRuns::new(self.fx.store.clone(), self.fx.jobs.clone())
            .start(
                self.plan,
                StartOptions {
                    driver: Some("claude".to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        let lease = self
            .fx
            .jobs
            .claim("test")
            .await?
            .context("nothing to claim")?;
        Ok(self.attempt(run.id, lease.job))
    }

    fn attempt(&self, run: RunId, job: Job) -> Live {
        let cancel = CancellationToken::new();
        let (runner, token, work) = (self.runner.clone(), cancel.clone(), job.clone());
        Live {
            run,
            job,
            cancel,
            handle: tokio::spawn(async move { runner.handle(work, token).await }),
        }
    }

    /// As if otd died: the attempt stops where it is, and nothing is settled.
    async fn crash(&self, live: Live) -> anyhow::Result<(RunId, Job)> {
        live.cancel.cancel();
        ensure!(live.handle.await?.is_err(), "a lost lease is an error");
        Ok((live.run, live.job))
    }

    async fn end(&self, live: Live) -> anyhow::Result<RunStatus> {
        tokio::time::timeout(Duration::from_secs(60), live.handle)
            .await
            .context("the run did not end")???;
        let run = self.fx.store.get_run(live.run).await?.context("run gone")?;
        Ok(run.status)
    }

    async fn tasks(&self) -> anyhow::Result<Vec<Task>> {
        Ok(self.fx.store.list_tasks(self.plan).await?)
    }

    async fn task(&self) -> anyhow::Result<Task> {
        self.tasks().await?.into_iter().next().context("no task")
    }

    /// Wait until `done` says so of the task.
    async fn until(&self, id: TaskId, done: impl Fn(&Task) -> bool) -> anyhow::Result<Task> {
        for _ in 0..2_000 {
            let task = self.fx.store.get_task(id).await?.context("task gone")?;
            if done(&task) {
                return Ok(task);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::bail!("the task never got there")
    }

    /// Wait for the task to reach the gate.
    async fn at_gate(&self, id: TaskId) -> anyhow::Result<Task> {
        self.until(id, Task::in_review).await
    }

    /// Wait until `live` says it waits at the gate: the last line of the plan's output.
    async fn until_waiting(&self, live: &Live) -> anyhow::Result<()> {
        for _ in 0..2_000 {
            ensure!(!live.handle.is_finished(), "the run did not wait");
            let output = self.fx.store.list_output(self.plan, 0, None, 5_000).await?;
            if output
                .last()
                .is_some_and(|chunk| chunk.content.contains("waiting for your review"))
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::bail!("the run never waited")
    }

    async fn turns(&self) -> usize {
        self.driver.requests().len()
    }

    /// Comment on a line and send it.
    async fn send(&self, id: TaskId, body: &str) -> anyhow::Result<()> {
        self.comment(id, body).await?;
        self.fx.store.send_task_review(id, &[]).await?;
        Ok(())
    }

    async fn comment(&self, id: TaskId, body: &str) -> anyhow::Result<()> {
        self.fx
            .store
            .add_task_review_comment(
                id,
                &NewTaskReviewComment {
                    commit_sha: "a".repeat(40),
                    path: "work.txt".to_owned(),
                    side: ReviewSide::New,
                    line: 1,
                    line_text: "work".to_owned(),
                    body: body.to_owned(),
                },
            )
            .await?;
        Ok(())
    }

    async fn states(&self, id: TaskId) -> anyhow::Result<Vec<TaskReviewState>> {
        let rounds = self.fx.store.task_review_rounds(id).await?;
        Ok(rounds.into_iter().map(|round| round.state).collect())
    }

    async fn sql(&self, statement: &'static str) -> anyhow::Result<()> {
        sqlx::query(statement).execute(self.fx.store.pool()).await?;
        Ok(())
    }
}

/// A turn that outlives its limit is killed, its task blocked with a reason naming the limit and
/// where it is set, and the run stops as for any blocked task (plan 01a28f12).
#[tokio::test]
async fn a_turn_past_its_time_limit_is_stopped_and_its_task_blocked() -> anyhow::Result<()> {
    // The plan lowers the 300-minute default to 1 minute, 300 ms long here; the agent never
    // finishes on its own.
    let rig = Rig::timed(
        json!({ "turnTimeoutMinutes": 1 }),
        "sleep 120",
        Duration::from_millis(300),
    )
    .await?;
    rig.fx
        .store
        .create_task(NewTask::new(rig.plan, "Never reached"))
        .await?;
    let live = rig.start().await?;
    let started = std::time::Instant::now();
    assert_eq!(rig.end(live).await?, RunStatus::Failed);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the turn was not left to run: {:?}",
        started.elapsed()
    );
    let reason = "the agent turn hit the 1-minute limit and was stopped \
                  (run.turnTimeoutMinutes in the plan's run config)";
    let tasks = rig.tasks().await?;
    let [task, next] = tasks.as_slice() else {
        anyhow::bail!("expected two tasks, got {tasks:?}");
    };
    assert_eq!(task.status, WorkStatus::Blocked);
    let summary = task.summary.as_deref().unwrap_or_default();
    assert!(summary.contains(reason), "{summary}");
    assert_eq!(next.status, WorkStatus::Pending, "the run stopped there");
    assert_eq!(rig.turns().await, 1, "no fix turn after a timed-out turn");

    let turns = rig.fx.store.task_turns_of_task(task.id).await?;
    let [turn] = turns.as_slice() else {
        anyhow::bail!("expected one recorded turn, got {turns:?}");
    };
    assert_eq!(turn.outcome, TurnOutcome::TimedOut);
    assert_eq!(turn.cost_usd, None, "unknown, never $0");

    let output = rig.fx.store.list_output(rig.plan, 0, None, 5_000).await?;
    let text: String = output
        .iter()
        .map(|c| c.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains(
            "[loop] each agent turn may run up to 1 min \
             (run.turnTimeoutMinutes in the plan's run config)"
        ),
        "{text}"
    );
    assert!(text.contains(&format!("[loop] {reason}")), "{text}");
    Ok(())
}

/// A wait at the review gate is outside every turn, so it never counts toward the turn limit
/// (plan 01a28f12, decision 4): a run held at the gate far past it still completes.
#[tokio::test]
async fn a_wait_at_the_review_gate_does_not_count_toward_the_turn_limit() -> anyhow::Result<()> {
    let rig = Rig::timed(
        json!({ "reviewEachTask": true, "turnTimeoutMinutes": 1 }),
        CHANGE,
        Duration::from_secs(2),
    )
    .await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    // Twice the limit at the gate.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        rig.fx
            .store
            .get_task(id)
            .await?
            .is_some_and(|t| t.in_review())
    );
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert_eq!(rig.task().await?.status, WorkStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn the_gate_holds_each_task_until_it_is_approved() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    rig.fx
        .store
        .create_task(NewTask::new(rig.plan, "Then this"))
        .await?;
    let live = rig.start().await?;
    let first = rig.task().await?.id;
    let task = rig.at_gate(first).await?;
    assert_eq!(task.status, WorkStatus::InProgress);
    assert_eq!(task.summary.as_deref(), Some("did it"));
    assert_eq!(task.completed_at, None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let second = rig.tasks().await?.remove(1);
    assert_eq!(second.status, WorkStatus::Pending, "the run waits");
    assert_eq!(rig.turns().await, 1);

    rig.fx.store.approve_task_review(first).await?;
    rig.at_gate(second.id).await?;
    let first = rig.task().await?;
    assert_eq!(first.status, WorkStatus::Completed);
    assert_eq!(first.summary.as_deref(), Some("did it"));
    rig.fx.store.approve_task_review(second.id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert!(
        rig.fx.store.approve_task_review(second.id).await.is_err(),
        "nothing waits any more"
    );
    Ok(())
}

#[tokio::test]
async fn comments_sent_at_the_gate_are_the_tasks_next_turn() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    rig.comment(id, "First.").await?;
    rig.send(id, "Second.").await?;
    let task = rig
        .until(id, |task| {
            task.in_review() || task.status == WorkStatus::Completed
        })
        .await?;
    assert_eq!(task.status, WorkStatus::InProgress);
    assert_eq!(
        rig.states(id).await?,
        [TaskReviewState::Addressed, TaskReviewState::Awaiting]
    );
    let round = rig.fx.store.task_review_rounds(id).await?.remove(0);
    assert_eq!(round.reply.as_deref(), Some("did it"));

    let requests = rig.driver.requests();
    let [_, fix] = requests.as_slice() else {
        anyhow::bail!("expected two turns, got {}", requests.len());
    };
    assert!(
        matches!(&fix.session, Session::Resume(id) if id == "s-1"),
        "{:?}",
        fix.session
    );
    for part in ["# Review", "> work.txt:1\n> work\nFirst.", "Second."] {
        assert!(fix.prompt.contains(part), "{part}: {}", fix.prompt);
    }

    let commits = rig.fx.store.task_commits(id).await?;
    assert_eq!(commits.len(), 2);
    let repo = rig.fx.root.join("repo");
    let message = git_out(&repo, &["log", "-1", "--format=%B", &commits[1].sha])?;
    assert_eq!(
        message.trim(),
        format!(
            "chore: address review of Do it\n\nPlan-Id: {}\nTask-Id: {id}\nReview-Id: {}",
            rig.plan, round.id
        )
    );
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_cancel_at_the_gate_ends_the_run_and_the_next_one_waits_again() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    rig.fx.store.request_run_cancel(live.run).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Cancelled);
    let task = rig.task().await?;
    assert!(task.in_review(), "the review outlives the run");
    let plan = rig.fx.store.get_plan(rig.plan).await?.context("no plan")?;
    assert_eq!(plan.status, WorkStatus::Pending);

    let live = rig.start().await?;
    rig.until_waiting(&live).await?;
    let plan = rig.fx.store.get_plan(rig.plan).await?.context("no plan")?;
    assert_eq!(plan.status, WorkStatus::InProgress);
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert_eq!(rig.turns().await, 1);
    Ok(())
}

#[tokio::test]
async fn a_task_that_committed_nothing_skips_the_gate() -> anyhow::Result<()> {
    // The driver always leaves work.txt behind, so have the repository ignore it.
    let rig = Rig::new(json!({ "reviewEachTask": true }), "").await?;
    std::fs::write(rig.fx.root.join("repo/.git/info/exclude"), "work.txt\n")?;
    let live = rig.start().await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    let task = rig.task().await?;
    assert_eq!(task.status, WorkStatus::Completed);
    assert!(rig.states(task.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_crash_at_the_gate_waits_there_again() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    let (run, job) = rig.crash(live).await?;
    let live = rig.attempt(run, job);
    rig.until_waiting(&live).await?;
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert_eq!(rig.turns().await, 1);
    assert_eq!(rig.states(id).await?, [TaskReviewState::Approved]);
    Ok(())
}

#[tokio::test]
async fn a_crash_before_the_gate_opens_it() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    let (run, job) = rig.crash(live).await?;
    // As if otd died between the commit and the round.
    rig.sql("DELETE FROM task_reviews").await?;
    let live = rig.attempt(run, job);
    rig.at_gate(id).await?;
    assert_eq!(rig.turns().await, 1, "the work is not redone");
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_fix_turn_that_died_gets_its_comments_again() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    let (run, job) = rig.crash(live).await?;
    rig.send(id, "Rename it.").await?;
    // The turn that claimed the message is gone.
    let claimed = rig
        .fx
        .store
        .claim_messages(rig.plan, Some(run), Some(id))
        .await?;
    assert_eq!(claimed.len(), 1);
    let live = rig.attempt(run, job);
    rig.at_gate(id).await?;
    let fix = rig.driver.requests().pop().context("no turn")?;
    assert!(fix.prompt.contains("Rename it."), "{}", fix.prompt);
    assert!(matches!(fix.session, Session::New(_)), "none is held");
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert_eq!(
        rig.states(id).await?,
        [TaskReviewState::Addressed, TaskReviewState::Approved]
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_that_landed_before_a_crash_is_not_made_twice() -> anyhow::Result<()> {
    let rig = Rig::gated().await?;
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    rig.send(id, "Rename it.").await?;
    rig.until(id, Task::in_review).await?;
    let (run, job) = rig.crash(live).await?;
    assert_eq!(rig.turns().await, 2);
    // As if otd died between the fix's commit and the round's answer.
    rig.sql("DELETE FROM task_reviews WHERE state = 'AWAITING'")
        .await?;
    rig.sql(
        "UPDATE task_reviews SET state = 'CHANGES_REQUESTED', reply = NULL, resolved_at = NULL",
    )
    .await?;
    let live = rig.attempt(run, job);
    rig.at_gate(id).await?;
    assert_eq!(rig.turns().await, 2);
    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn comments_sent_mid_turn_are_worked_before_the_run_finishes() -> anyhow::Result<()> {
    let rig = Rig::new(json!({}), "sleep 1; echo x > turn-$$.txt").await?;
    let live = rig.start().await?;
    let id = rig.task().await?.id;
    while rig.turns().await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rig.send(id, "One more thing.").await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    assert_eq!(rig.turns().await, 2);
    assert_eq!(rig.states(id).await?, [TaskReviewState::Addressed]);
    assert_eq!(rig.task().await?.status, WorkStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn nothing_is_sent_behind_a_run_that_is_finishing_or_has_shipped() -> anyhow::Result<()> {
    let rig = Rig::new(json!({}), CHANGE).await?;
    let (waiting, go) = (rig.fx.root.join("waiting"), rig.fx.root.join("go"));
    let hold = format!(
        "touch {}; while [ ! -e {} ]; do sleep 0.05; done",
        waiting.display(),
        go.display()
    );
    let patch = ot_store::domain::PlanPatch {
        run_config: ot_store::domain::Patch::Set(
            json!({ "run": { "finalValidationCommands": [hold] } }),
        ),
        ..ot_store::domain::PlanPatch::default()
    };
    rig.fx.store.update_plan(rig.plan, patch).await?;
    let live = rig.start().await?;
    let id = rig.task().await?.id;
    for _ in 0..1_000 {
        if waiting.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rig.comment(id, "Too late?").await?;
    let refused = rig.fx.store.send_task_review(id, &[]).await;
    assert!(
        refused.is_err_and(|err| err.to_string().contains("finishing")),
        "the branch is about to be pushed"
    );
    assert_eq!(rig.task().await?.status, WorkStatus::Completed);
    std::fs::write(&go, "")?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    let shipped = rig.fx.store.send_task_review(id, &[]).await;
    assert!(
        shipped.is_err_and(|err| err.to_string().contains("pull request")),
        "review is on the pull request now"
    );
    Ok(())
}

#[tokio::test]
async fn the_scripted_driver_answers_a_review_with_a_commit() -> anyhow::Result<()> {
    let mut rig = Rig::gated().await?;
    // Swap in the scripted driver as `claude`: no agent CLI is run or needed.
    rig.runner = PlanRunner::new(
        rig.fx.store.clone(),
        RunnerConfig {
            cancel_poll: Duration::from_millis(10),
            ..RunnerConfig::new(rig.fx.worktrees())
        },
        Drivers::default().with("claude", ScriptedDriver::shared("claude")),
        Arc::new(ForgeRegistry::fake(rig.fx.store.clone(), None)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    let live = rig.start().await?;
    let id = rig.at_gate(rig.task().await?.id).await?.id;
    assert_eq!(rig.states(id).await?, [TaskReviewState::Awaiting]);

    rig.send(id, "Please fix this.").await?;
    rig.until(id, |_| true).await?;
    for _ in 0..2_000 {
        if rig.states(id).await? == [TaskReviewState::Addressed, TaskReviewState::Awaiting] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        rig.states(id).await?,
        [TaskReviewState::Addressed, TaskReviewState::Awaiting]
    );
    let commits = rig.fx.store.task_commits(id).await?;
    assert_eq!(commits.len(), 2, "the fix is its own commit");
    let repo = rig.fx.root.join("repo");
    let shown = git_out(
        &repo,
        &["show", &format!("{}:{SCRIPTED_FILE}", commits[1].sha)],
    )?;
    assert!(shown.contains(FIX_LINE), "{shown}");

    rig.fx.store.approve_task_review(id).await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    Ok(())
}

/// A rig for a two-candidate race, with `extra` merged into the plan's `run` config.
async fn race_rig(extra: serde_json::Value) -> anyhow::Result<Rig> {
    let mut run = json!({
        "race": {
            "candidates": [{ "driver": "claude" }, { "driver": "codex" }],
            "maxCostUsd": 5
        }
    });
    if let (Some(run), Some(extra)) = (run.as_object_mut(), extra.as_object()) {
        run.extend(extra.clone());
    }
    let mut rig = Rig::new(run, CHANGE).await?;
    rig.runner = PlanRunner::new(
        rig.fx.store.clone(),
        RunnerConfig {
            cancel_poll: Duration::from_millis(10),
            ..RunnerConfig::new(rig.fx.worktrees())
        },
        Drivers::default()
            .with("claude", ScriptedDriver::shared("claude"))
            .with("codex", ScriptedDriver::shared("codex")),
        Arc::new(ForgeRegistry::fake(rig.fx.store.clone(), None)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    Ok(rig)
}

#[tokio::test]
async fn a_raced_task_commits_the_winner_and_cleans_up_the_losers() -> anyhow::Result<()> {
    let rig = race_rig(json!({})).await?;
    let live = rig.start().await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    let task = rig.task().await?;
    assert_eq!(task.status, WorkStatus::Completed);
    assert_eq!(rig.fx.store.task_commits(task.id).await?.len(), 1);
    let output = rig.fx.store.list_output(rig.plan, 0, None, 5_000).await?;
    let text: String = output
        .iter()
        .map(|c| c.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("[race] claude: committed"), "{text}");
    assert!(text.contains("[race] codex: committed"), "{text}");
    assert!(text.contains("winner claude of 2 candidates"), "{text}");
    let repo = rig.fx.root.join("repo");
    let refs = git_out(&repo, &["for-each-ref", "refs/openthrottle/race/"])?;
    assert!(refs.contains("/2"), "the loser's commit is kept: {refs}");
    let branches = git_out(&repo, &["branch", "--list", "*-race-*"])?;
    assert!(
        branches.trim().is_empty(),
        "race branches are gone: {branches}"
    );
    Ok(())
}

/// A candidate's worktree holds the files the run's does (OT plan 01a2bf4f, decision 12).
#[tokio::test]
async fn a_raced_candidate_is_as_sparse_as_the_run() -> anyhow::Result<()> {
    let rig = race_rig(json!({
        "validationCommands": ["test -e kept.txt && test ! -e left-out.txt"]
    }))
    .await?;
    let repo = rig.fx.root.join("repo");
    for (name, text) in [
        ("kept.txt", "k"),
        ("left-out.txt", "l"),
        (".sparse", "/kept.txt\n"),
    ] {
        std::fs::write(repo.join(name), text)?;
    }
    git_out(&repo, &["add", "-A"])?;
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let commit = ["commit", "-q", "-m", "chore: files"];
    git_out(&repo, &[&identity[..], &commit[..]].concat())?;
    rig.fx
        .store
        .set_worktree_settings(
            ot_store::domain::SettingsScope::Global,
            ot_store::domain::WorktreeSettingsPatch {
                sparse_patterns_path: ot_store::domain::Patch::Set(".sparse".to_owned()),
                ..Default::default()
            },
        )
        .await?;
    let live = rig.start().await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    let commits = rig.fx.store.task_commits(rig.task().await?.id).await?;
    assert_eq!(commits.len(), 1);
    let show = ["show", "--name-status", "--format=", &commits[0].sha];
    let files = git_out(&repo, &show)?;
    assert!(!files.contains("D\t"), "{files}");
    Ok(())
}

#[tokio::test]
async fn a_raced_candidates_commit_carries_what_its_validation_changed() -> anyhow::Result<()> {
    let rig = race_rig(json!({ "validationCommands": ["echo formatted > formatted.txt"] })).await?;
    let live = rig.start().await?;
    assert_eq!(rig.end(live).await?, RunStatus::Completed);
    let task = rig.task().await?;
    let commits = rig.fx.store.task_commits(task.id).await?;
    assert_eq!(commits.len(), 1);
    let repo = rig.fx.root.join("repo");
    let files = git_out(
        &repo,
        &["show", "--name-only", "--format=", &commits[0].sha],
    )?;
    assert!(files.contains("formatted.txt"), "{files}");
    let output = rig.fx.store.list_output(rig.plan, 0, None, 5_000).await?;
    let text: String = output
        .iter()
        .map(|c| c.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("validation passed"), "{text}");
    Ok(())
}
