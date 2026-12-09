//! The OT Loop through a real `otd`: a plan run with the `claude` driver, whose `claude` is a
//! fake (`OT_CLAUDE_BIN`): a shell script that edits the worktree the way a task asks, may run the
//! hook the run registered, and prints a recorded Claude stream from `fixtures/replays/claude`.
//! The forge is always the fake one (`--forge fake`), and every repository is a scratch one in a
//! temporary folder.

use crate::common;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::common::{Daemon, Timing};
use anyhow::{Context, ensure};
use ot_agents::replay::Recording;
use ot_client::domain::{
    ArtifactKind, CheckoutKind, NewCheckout, NewPlan, NewProject, NewRepository, NewTask,
    OutputChunk, Plan, PlanRun, Repository, RunId, RunStatus, SettingKey, SettingsScope,
    SkillScope, Task, WorkStatus, parse_commit_footers,
};
use ot_client::{Client, OtApiClient};
use serde_json::{Value, json};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// A scratch world: a repository, the fake agent's folder, and a worktrees root.
struct Scratch {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    fake: PathBuf,
    worktrees: PathBuf,
    data: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

impl Scratch {
    /// A repository on `main` with one commit, and the fixture outputs the fake agent prints.
    fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        // Canonical, so the paths git prints and the ones the daemon records agree on macOS.
        let root = dir.path().canonicalize()?;
        let repo = root.join("repo");
        let fake = root.join("fake");
        let worktrees = root.join("worktrees");
        let data = root.join("data");
        for folder in [&repo, &fake, &data] {
            std::fs::create_dir_all(folder)?;
        }
        git(&repo, &["init", "-q", "-b", "main"])?;
        for (key, value) in [
            ("user.name", "Loop Test"),
            ("user.email", "loop@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&repo, &["config", key, value])?;
        }
        std::fs::write(repo.join("README.md"), "scratch\n")?;
        git(&repo, &["add", "README.md"])?;
        git(&repo, &["commit", "-q", "-m", "chore: start"])?;
        let replays = workspace_root().join("fixtures/replays/claude");
        for (name, scenario) in [
            ("success", "simple-turn"),
            ("tools", "tool-use"),
            ("error", "error"),
        ] {
            let recording = Recording::load(&replays.join(format!("{scenario}.ndjson")))?;
            std::fs::write(
                fake.join(format!("{name}.out")),
                recording.stdout.join("\n") + "\n",
            )?;
        }
        Ok(Self {
            _dir: dir,
            repo,
            fake,
            worktrees,
            data,
        })
    }

    /// Write the fake `claude`: `body` runs in the worktree with `$prompt` (the last argument)
    /// and `$FAKE` (the fake's folder) set. Every run appends `$OT_TASK_ID` to `$FAKE/calls`. The
    /// daemon's account probe (`--version`, `auth status`) is answered first and is not a run.
    fn fake_claude(&self, body: &str) -> anyhow::Result<PathBuf> {
        let script = self.fake.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nset -e\n{PROBE}FAKE='{}'\nfor prompt; do :; done\n\
                 echo \"$OT_TASK_ID\" >> \"$FAKE/calls\"\n{body}\n",
                self.fake.display(),
                PROBE = common::FAKE_CLI_PROBE,
            ),
        )?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        Ok(script)
    }

    /// `otd` on the scratch data folder with the fake forge; `claude` is the agent CLI it runs
    /// (`None`: the real one on PATH).
    async fn daemon_with(&self, claude: Option<&Path>) -> anyhow::Result<Daemon> {
        self.daemon_env(claude, &[]).await
    }

    /// [`Scratch::daemon_with`] plus extra variables in `otd`'s own environment.
    async fn daemon_env(
        &self,
        claude: Option<&Path>,
        extra: &[(&str, &Path)],
    ) -> anyhow::Result<Daemon> {
        let ot = common::bins::ot()?;
        let mut env: Vec<(&str, &Path)> = extra.to_vec();
        env.extend(claude.map(|claude| ("OT_CLAUDE_BIN", claude)));
        let forge_log = self.data.join("prs.jsonl");
        Daemon::start_with_env(
            &self.data,
            FAST,
            &[
                "--forge",
                "fake",
                "--forge-log",
                &forge_log.to_string_lossy(),
                "--worktrees",
                &self.worktrees.to_string_lossy(),
                "--ot-bin",
                &ot.to_string_lossy(),
            ],
            &env,
        )
        .await
    }

    async fn daemon(&self, claude: &Path) -> anyhow::Result<Daemon> {
        self.daemon_with(Some(claude)).await
    }

    fn calls(&self) -> anyhow::Result<Vec<String>> {
        Ok(std::fs::read_to_string(self.fake.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// The `(task id, model)` pairs the fake claude saw in `--model`, in call order.
    fn models(&self) -> anyhow::Result<Vec<(String, String)>> {
        Ok(std::fs::read_to_string(self.fake.join("models"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(task, model)| (task.to_owned(), model.to_owned()))
            .collect())
    }

    fn pull_requests(&self) -> anyhow::Result<Vec<Value>> {
        let Ok(text) = std::fs::read_to_string(self.data.join("prs.jsonl")) else {
            return Ok(Vec::new());
        };
        text.lines()
            .map(|line| Ok(serde_json::from_str(line)?))
            .collect()
    }
}

async fn register(client: &Client, repo: &Path) -> anyhow::Result<Repository> {
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: repo.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(repository)
}

async fn loop_plan(
    client: &Client,
    repository: &Repository,
    titles: &[&str],
    run_config: Option<Value>,
) -> anyhow::Result<(Plan, Vec<Task>)> {
    let plan = client
        .plan_create(NewPlan {
            title: "Greet the world".to_owned(),
            description: Some("Leave greetings in files.".to_owned()),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            repository_id: Some(repository.id.to_string()),
            run_config,
            ..NewPlan::default()
        })
        .await?;
    let mut tasks = Vec::new();
    for title in titles {
        let mut task = NewTask::new(plan.id, *title);
        task.category = Some("implementation".to_owned());
        task.requirements = vec![format!("{title} is done").into()];
        tasks.push(client.task_create(task).await?);
    }
    Ok((plan, tasks))
}

async fn add_task(
    client: &Client,
    plan: &Plan,
    title: &str,
    category: &str,
) -> anyhow::Result<Task> {
    let mut task = NewTask::new(plan.id, title);
    task.category = Some(category.to_owned());
    Ok(client.task_create(task).await?)
}

async fn start_with(client: &Client, plan: &Plan, model: Option<&str>) -> anyhow::Result<PlanRun> {
    Ok(client
        .run_start(
            plan.id,
            model.map(str::to_owned),
            None,
            Some("claude".to_owned()),
        )
        .await?)
}

async fn start(client: &Client, plan: &Plan) -> anyhow::Result<PlanRun> {
    Ok(client
        .run_start(
            plan.id,
            Some("sonnet".to_owned()),
            None,
            Some("claude".to_owned()),
        )
        .await?)
}

async fn wait_until_settled(client: &Client, id: RunId) -> anyhow::Result<PlanRun> {
    let deadline = Instant::now() + common::PATIENCE;
    loop {
        let run = client.run_get(id).await?.context("run gone")?;
        if run.status.is_settled() {
            return Ok(run);
        }
        ensure!(Instant::now() < deadline, "run did not settle: {run:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn output(client: &Client, plan: &Plan) -> anyhow::Result<Vec<OutputChunk>> {
    Ok(client.output_list(plan.id, None, None, Some(5000)).await?)
}

fn has_line(chunks: &[OutputChunk], task: Option<&Task>, needle: &str) -> bool {
    chunks
        .iter()
        .any(|c| c.content.contains(needle) && task.is_none_or(|t| c.task_id == Some(t.id)))
}

/// The worktree's state: anything uncommitted besides the runner's own settings file.
fn uncommitted(worktree: &Path) -> anyhow::Result<String> {
    let status = git(
        worktree,
        &["status", "--porcelain", "--untracked-files=all"],
    )?;
    Ok(status
        .lines()
        .filter(|line| !line.ends_with(".claude/settings.local.json"))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[tokio::test]
async fn a_two_task_plan_runs_to_one_squashed_commit_and_a_pull_request() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"case "$prompt" in
  *"Create beta.txt"*) printf 'beta\n' > beta.txt; cat "$FAKE/tools.out" ;;
  *"Create alpha.txt"*) printf 'alpha\n' > alpha.txt; cat "$FAKE/success.out" ;;
  *) echo "unexpected prompt" >&2; exit 3 ;;
esac"#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(
        &client,
        &repository,
        &["Create alpha.txt", "Create beta.txt"],
        Some(json!({"run": {"validationCommands": ["test -f alpha.txt"]}})),
    )
    .await?;

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    let chunks = output(&client, &plan).await?;
    let dump = || {
        chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(run.status, RunStatus::Completed, "{run:?}\n{}", dump());
    assert_eq!(run.pr_number, Some(1));
    assert_eq!(run.attempts, 1);
    assert_eq!(
        scratch.calls()?,
        [tasks[0].id.to_string(), tasks[1].id.to_string()]
    );

    // The worktree: created under the root, registered, on a branch named for the plan.
    let worktree = PathBuf::from(run.checkout.clone().context("no checkout")?);
    assert!(worktree.starts_with(&scratch.worktrees), "{worktree:?}");
    assert!(run.checkout_id.is_some(), "registered as a checkout");
    let branch = git(&worktree, &["symbolic-ref", "--short", "HEAD"])?;
    assert!(branch.starts_with("ot/greet-the-world-"), "{branch}");
    assert!(
        worktree.join(".claude/settings.local.json").is_file(),
        "hooks registered"
    );

    // Two task commits, each with its footers, squashed into one carrying them all.
    let head = run.head_sha.clone().context("no head")?;
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"])?, head);
    assert_eq!(
        git(
            &scratch.repo,
            &["rev-list", "--count", &format!("main..{branch}")]
        )?,
        "1"
    );
    let message = git(&worktree, &["log", "-1", "--format=%B"])?;
    assert!(message.starts_with("feat: greet the world"), "{message}");
    let footers = parse_commit_footers(&message);
    assert_eq!(footers.plan_ids, [plan.id]);
    assert_eq!(footers.task_ids, [tasks[0].id, tasks[1].id]);
    let committed: Vec<&str> = chunks
        .iter()
        .filter_map(|c| c.content.strip_prefix("[loop] committed "))
        .collect();
    assert_eq!(committed.len(), 2, "{}", dump());
    for (sha, task) in committed.iter().zip(&tasks) {
        let body = git(&worktree, &["log", "-1", "--format=%B", sha])?;
        assert_eq!(parse_commit_footers(&body).task_ids, [task.id], "{body}");
        assert_eq!(parse_commit_footers(&body).plan_ids, [plan.id], "{body}");
    }
    assert_eq!(git(&worktree, &["show", "HEAD:alpha.txt"])?, "alpha");
    assert_eq!(git(&worktree, &["show", "HEAD:beta.txt"])?, "beta");
    assert_eq!(uncommitted(&worktree)?, "");

    // The fake forge opened one draft PR for the branch, against main.
    let prs = scratch.pull_requests()?;
    assert_eq!(prs.len(), 1, "{prs:?}");
    assert_eq!(prs[0]["number"], 1);
    assert_eq!(prs[0]["branch"], branch.as_str());
    assert_eq!(prs[0]["base"], "main");
    assert_eq!(prs[0]["headSha"], head.as_str());

    // Tasks, plan, sessions, ledger.
    let after = client.task_list_by_plan(plan.id).await?;
    assert!(
        after.iter().all(|t| t.status == WorkStatus::Completed),
        "{after:?}"
    );
    assert_eq!(
        after[0].summary.as_deref(),
        Some("pong"),
        "the agent's final answer"
    );
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Completed)
    );
    let sessions = client.session_list(plan.id).await?;
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions
            .iter()
            .all(|s| s.model.as_deref() == Some("sonnet"))
    );
    let ledger = client.ledger_list(plan.id).await?;
    assert!(
        ledger.iter().any(|a| a.kind == ArtifactKind::GitCommit
            && a.sha.as_deref() == Some(head.as_str())
            && a.run_id == Some(run.id)),
        "{ledger:?}"
    );
    assert!(
        ledger
            .iter()
            .any(|a| a.kind == ArtifactKind::PullRequest && a.pr_number == Some(1)),
        "{ledger:?}"
    );

    // Live output, tagged with the task: streamed text, a tool call, validation.
    assert!(has_line(&chunks, Some(&tasks[0]), "pong"), "{}", dump());
    assert!(has_line(&chunks, Some(&tasks[1]), "[tool] "), "{}", dump());
    assert!(
        has_line(&chunks, Some(&tasks[0]), "[validate] test -f alpha.txt"),
        "{}",
        dump()
    );
    assert!(
        has_line(&chunks, None, "[loop] opened pull request #1"),
        "{}",
        dump()
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_error_blocks_the_task_stashes_its_work_and_fails_the_run() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude =
        scratch.fake_claude(r#"printf 'half done\n' > half.txt; cat "$FAKE/error.out"; exit 1"#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) =
        loop_plan(&client, &repository, &["Explode", "Never reached"], None).await?;

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(reason.contains("blocked"), "{reason}");
    assert_eq!((run.head_sha.as_deref(), run.pr_number), (None, None));

    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(after[0].status, WorkStatus::Blocked);
    let summary = after[0].summary.clone().unwrap_or_default();
    assert!(summary.contains("the agent failed"), "{summary}");
    assert!(
        summary.contains(&format!("ot-loop {}", tasks[0].id)),
        "{summary}"
    );
    assert_eq!(after[1].status, WorkStatus::Pending, "the run stopped");
    assert_eq!(scratch.calls()?.len(), 1);
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Blocked)
    );

    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    assert_eq!(uncommitted(&worktree)?, "", "no work left behind");
    let stashes = git(&worktree, &["stash", "list"])?;
    assert!(
        stashes.contains(&format!("ot-loop {}", tasks[0].id)),
        "{stashes}"
    );
    assert_eq!(
        git(&worktree, &["show", "stash@{0}^3:half.txt"])?,
        "half done",
        "the stash holds the untracked work"
    );
    assert_eq!(
        git(&scratch.repo, &["rev-list", "--count", "main..HEAD"])?,
        "0"
    );
    assert!(scratch.pull_requests()?.is_empty(), "no pull request");
    Ok(())
}

#[tokio::test]
async fn a_cancel_request_stops_the_run_at_the_next_task_boundary() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"printf '%s\n' "$OT_TASK_ID" > "task-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    // The agent turn is instant and validation takes a while, so the request lands between turns
    // (a cancel during a turn kills the agent instead; see the mid-turn test).
    let (plan, tasks) = loop_plan(
        &client,
        &repository,
        &["First", "Second"],
        Some(json!({"run": {"validationCommands": [format!(
            "touch '{}'; sleep 2",
            scratch.fake.join("validating").display()
        )]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let deadline = Instant::now() + common::PATIENCE;
    while !scratch.fake.join("validating").is_file() {
        ensure!(Instant::now() < deadline, "validation never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    client.run_request_cancel(run.id).await?;

    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Cancelled, "{run:?}");
    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(
        (after[0].status, after[1].status),
        (WorkStatus::Completed, WorkStatus::Pending),
        "the task in hand finished; the next never started"
    );
    assert_eq!(scratch.calls()?, [tasks[0].id.to_string()]);
    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    let message = git(&worktree, &["log", "-1", "--format=%B"])?;
    assert_eq!(parse_commit_footers(&message).task_ids, [tasks[0].id]);
    assert!(scratch.pull_requests()?.is_empty(), "no pull request");
    assert!(has_line(
        &output(&client, &plan).await?,
        None,
        "cancel requested"
    ));
    Ok(())
}

#[tokio::test]
async fn a_run_killed_mid_task_resumes_at_that_task_without_redoing_the_one_before()
-> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    // The second task's first attempt leaves partial work and hangs (the daemon is killed under
    // it); its second attempt finishes.
    let claude = scratch.fake_claude(
        r##"case "$prompt" in
  *"# Task
Second"*)
    if [ ! -f "$FAKE/hung" ]; then
      touch "$FAKE/hung"; printf 'partial\n' > partial.txt; echo $$ > "$FAKE/pid"; exec sleep 30
    fi
    printf 'second\n' > second.txt; cat "$FAKE/success.out" ;;
  *) printf 'first\n' > first.txt; cat "$FAKE/success.out" ;;
esac"##,
    )?;
    let first_daemon = scratch.daemon(&claude).await?;
    let client = first_daemon.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(&client, &repository, &["First", "Second"], None).await?;
    let run = start(&client, &plan).await?;

    let deadline = Instant::now() + common::PATIENCE;
    while !scratch.fake.join("pid").is_file() {
        ensure!(Instant::now() < deadline, "the second task never started");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let first_done = client.task_get(tasks[0].id).await?.context("task gone")?;
    assert_eq!(first_done.status, WorkStatus::Completed);
    drop(client);
    first_daemon.kill9().await?;
    // `kill -9` runs no cleanup, so the hung agent outlives the daemon; reap it.
    let pid = std::fs::read_to_string(scratch.fake.join("pid"))?;
    let _ = Command::new("kill").args(["-9", pid.trim()]).status();

    let second_daemon = scratch.daemon(&claude).await?;
    let client = second_daemon.unix().await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(run.attempts, 2);
    assert_eq!(
        scratch.calls()?,
        [
            tasks[0].id.to_string(),
            tasks[1].id.to_string(),
            tasks[1].id.to_string()
        ],
        "the first task ran once; the interrupted one again"
    );
    let after = client.task_list_by_plan(plan.id).await?;
    assert!(
        after.iter().all(|t| t.status == WorkStatus::Completed),
        "{after:?}"
    );
    assert_eq!(after[0].completed_at, first_done.completed_at, "not redone");

    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    let message = git(&worktree, &["log", "-1", "--format=%B"])?;
    assert_eq!(
        parse_commit_footers(&message).task_ids,
        [tasks[0].id, tasks[1].id]
    );
    let files = git(&worktree, &["ls-tree", "--name-only", "HEAD"])?;
    assert!(
        files.contains("first.txt") && files.contains("second.txt"),
        "{files}"
    );
    assert!(
        !files.contains("partial.txt"),
        "the interrupted attempt is not shipped: {files}"
    );
    let stashes = git(&worktree, &["stash", "list"])?;
    assert!(
        stashes.contains(&format!("ot-loop {} interrupted attempt", tasks[1].id)),
        "{stashes}"
    );
    assert_eq!(scratch.pull_requests()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_hook_registered_in_the_worktree_reports_back_to_the_daemon() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    // Run the session-start command exactly as the run registered it, the way Claude would: from
    // the worktree's settings, through a shell, with the agent's environment and a JSON payload.
    let claude = scratch.fake_claude(
        r#"cmd=$(sed -n 's/.*"command": "\(.*hook session-start\)".*/\1/p' .claude/settings.local.json)
[ -n "$cmd" ] || { echo "no session-start hook registered" >&2; exit 4; }
printf '{"session_id":"fake-session","hook_event_name":"SessionStart"}' | sh -c "$cmd"
printf 'hi\n' > hello.txt
cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(&client, &repository, &["Say hi"], None).await?;

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let chunks = output(&client, &plan).await?;
    assert!(
        has_line(
            &chunks,
            Some(&tasks[0]),
            "[hook] session-start session=fake-session"
        ),
        "{chunks:#?}"
    );

    // The method itself: a run that does not exist is refused.
    let ghost = client
        .run_hook_event(RunId::new_v7(), "stop".to_owned(), None)
        .await;
    assert!(
        common::is_code(&ghost, ot_client::codes::NOT_FOUND),
        "{ghost:?}"
    );
    Ok(())
}

/// Records `--model` and `--resume`/`--session-id` for each call, for the routing and retry tests.
const RECORD_ARGS: &str = r#"prev=""
for a in "$@"; do
  [ "$prev" = "--model" ] && echo "$OT_TASK_ID $a" >> "$FAKE/models"
  case "$a" in --resume|--session-id) echo "$a" >> "$FAKE/session-flags" ;; esac
  prev="$a"
done"#;

#[tokio::test]
async fn the_agent_and_validation_get_an_allowlisted_environment() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch
        .fake_claude(r#"env > "$FAKE/env"; printf 'x\n' > x.txt; cat "$FAKE/success.out""#)?;
    let validated = scratch.fake.join("validate.env");
    let otd = scratch
        .daemon_env(
            Some(&claude),
            &[
                ("OPENTHROTTLE_MCP_AUTH_TOKEN", Path::new("planted-token")),
                ("CLAUDE_CODE_FOO", Path::new("planted-parent-session")),
                ("SOME_SERVICE_API_KEY", Path::new("planted-key")),
            ],
        )
        .await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(
        &client,
        &repository,
        &["Make x"],
        Some(json!({"run": {"validationCommands": [format!("[ -f '{0}' ] || env > '{0}'", validated.display())]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    for (what, file) in [
        ("agent", scratch.fake.join("env")),
        ("validation", validated),
    ] {
        let env = std::fs::read_to_string(&file).with_context(|| what.to_owned())?;
        for secret in [
            "OPENTHROTTLE_MCP_AUTH_TOKEN",
            "CLAUDE_CODE_FOO",
            "SOME_SERVICE_API_KEY",
            "planted-",
        ] {
            assert!(!env.contains(secret), "{what} saw {secret}:\n{env}");
        }
        for wanted in [
            format!("OT_RUN_ID={}", run.id),
            format!("OT_PLAN_ID={}", plan.id),
            format!("OT_TASK_ID={}", tasks[0].id),
            format!(
                "OT_LOOP_ID={}",
                run.loop_id.context("the run is a loop's attempt")?
            ),
            "OTD_SOCKET=".to_owned(),
            "PATH=".to_owned(),
        ] {
            assert!(
                env.lines().any(|line| line.starts_with(&wanted)),
                "{what} is missing {wanted}:\n{env}"
            );
        }
    }
    Ok(())
}

/// The MCP setup a run's agent should get (OT plan c95247a4): GitHub on globally with a token, a
/// server the repository turns off, one it turns on, and one with no secret (skipped with a
/// warning). The built-in instance is turned off so the set does not depend on `ot-mcp` on PATH.
async fn mcp_world(client: &Client, repository: &Repository) -> anyhow::Result<()> {
    use ot_client::domain::{McpField, McpScope, McpTransport};
    use ot_client::{McpInstanceRef, NewMcpInstance};
    let named =
        |name: &str| -> anyhow::Result<McpInstanceRef> { Ok(McpInstanceRef::Name(name.parse()?)) };
    let add = |name: &'static str, preset: Option<&'static str>, url: Option<&'static str>| async move {
        client
            .mcp_add(NewMcpInstance {
                name: Some(name.parse()?),
                preset_key: preset.map(str::to_owned),
                transport: url.map(|url| McpTransport::Http {
                    url: url.to_owned(),
                    headers: Default::default(),
                }),
                ..NewMcpInstance::default()
            })
            .await?;
        anyhow::Ok(())
    };
    add("github", Some("github"), None).await?;
    add("linear", Some("linear"), None).await?;
    add("docs", None, Some("https://docs.example.com/mcp")).await?;
    add("wiki", None, Some("https://wiki.example.com/mcp")).await?;
    client
        .mcp_set_secret(
            named("github")?,
            McpField::Header("Authorization".to_owned()),
            "ghp_0123456789abcdefghijSECRET".to_owned(),
        )
        .await?;
    for name in ["github", "linear", "docs"] {
        client
            .mcp_set_enabled(named(name)?, McpScope::Global, Some(true))
            .await?;
    }
    let here = McpScope::Repository(repository.id);
    client
        .mcp_set_enabled(named("docs")?, here, Some(false))
        .await?;
    client
        .mcp_set_enabled(named("wiki")?, here, Some(true))
        .await?;
    client
        .mcp_set_enabled(named("openthrottle")?, McpScope::Global, Some(false))
        .await?;
    Ok(())
}

/// The `--mcp-config` servers in an argv file the fake wrote (one argument per line).
fn mcp_servers_in(argv: &str) -> anyhow::Result<(Vec<String>, Value)> {
    let args: Vec<&str> = argv.lines().collect();
    ensure!(args.contains(&"--strict-mcp-config"), "{argv}");
    let at = args
        .iter()
        .position(|a| *a == "--mcp-config")
        .context("no --mcp-config")?;
    let config: Value = serde_json::from_str(args[at + 1])?;
    let mut names: Vec<String> = config["mcpServers"]
        .as_object()
        .context("servers")?
        .keys()
        .cloned()
        .collect();
    names.sort();
    Ok((names, config))
}

#[tokio::test]
async fn a_run_gets_its_repositorys_mcp_servers_with_secrets_only_in_env() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"for a; do printf '%s\n' "$a"; done > "$FAKE/argv"
env > "$FAKE/env"
printf 'x\n' > x.txt; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    mcp_world(&client, &repository).await?;
    let (plan, _) = loop_plan(&client, &repository, &["Make x"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let argv = std::fs::read_to_string(scratch.fake.join("argv"))?;
    let (names, config) = mcp_servers_in(&argv)?;
    assert_eq!(
        names,
        ["github", "wiki"],
        "global + repository on - repository off"
    );
    assert_eq!(
        config["mcpServers"]["github"]["headers"]["Authorization"],
        "Bearer ${OT_MCP_GITHUB_AUTHORIZATION}"
    );
    assert!(!argv.contains("SECRET"), "no secret in the argv:\n{argv}");
    let env = std::fs::read_to_string(scratch.fake.join("env"))?;
    assert!(
        env.lines()
            .any(|l| l == "OT_MCP_GITHUB_AUTHORIZATION=ghp_0123456789abcdefghijSECRET"),
        "the secret travels in the agent's env"
    );

    // The skipped server is a warning in the run's output, and every decision is recorded.
    let chunks = output(&client, &plan).await?;
    assert!(has_line(
        &chunks,
        None,
        "[mcp] MCP server `linear` was left out"
    ));
    let recorded: Vec<(String, bool)> = client
        .run_mcp_servers(run.id)
        .await?
        .into_iter()
        .map(|s| (s.name, s.included))
        .collect();
    assert_eq!(
        recorded,
        [
            ("github".to_owned(), true),
            ("linear".to_owned(), false),
            ("wiki".to_owned(), true)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_run_hides_the_skills_hidden_in_settings_and_records_why() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"for a; do printf '%s\n' "$a"; done > "$FAKE/argv"
printf 'x\n' > x.txt; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    for skill in ["deploy", "blog"] {
        client
            .skills_set_hidden(skill.parse()?, SkillScope::Global, Some(true))
            .await?;
    }
    // Hidden, then shown again: no longer hidden.
    client
        .skills_set_hidden("shown".parse()?, SkillScope::Global, Some(true))
        .await?;
    let listed = client
        .skills_set_hidden("shown".parse()?, SkillScope::Global, None)
        .await?;
    let names: Vec<String> = listed.iter().map(|s| s.name.to_string()).collect();
    assert_eq!(names, ["blog", "deploy"]);

    let (plan, _) = loop_plan(&client, &repository, &["Make x"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let argv: Vec<String> = std::fs::read_to_string(scratch.fake.join("argv"))?
        .lines()
        .map(str::to_owned)
        .collect();
    let at = argv
        .iter()
        .position(|a| a == "--disallowedTools")
        .ok_or_else(|| anyhow::anyhow!("no --disallowedTools in {argv:?}"))?;
    assert_eq!(argv[at + 1..at + 3], ["Skill(blog)", "Skill(deploy)"]);
    let recorded: Vec<(String, String, Option<String>)> = client
        .run_skills(run.id)
        .await?
        .into_iter()
        .map(|s| (s.skill_slug, s.source, s.skip_reason))
        .collect();
    let hidden = || ("global".to_owned(), Some("hidden in Settings".to_owned()));
    assert_eq!(
        recorded,
        [
            ("blog".to_owned(), hidden().0, hidden().1),
            ("deploy".to_owned(), hidden().0, hidden().1),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_repositorys_overrides_reshape_its_runs_servers_and_skills() -> anyhow::Result<()> {
    use ot_client::McpInstanceRef;
    use ot_client::domain::{McpTransport, McpValue};
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"for a; do printf '%s\n' "$a"; done > "$FAKE/argv"
printf 'x\n' > x.txt; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    mcp_world(&client, &repository).await?;
    // GitHub runs against an enterprise host here, keeping its saved token.
    let state = client
        .mcp_set_repository_transport(
            McpInstanceRef::Name("github".parse()?),
            repository.id,
            Some(McpTransport::Http {
                url: "https://ghe.example.com/mcp/".to_owned(),
                headers: std::collections::BTreeMap::from([(
                    "Authorization".to_owned(),
                    McpValue::secret(Some("Bearer ")),
                )]),
            }),
        )
        .await?;
    assert_eq!(state.repository_transports.len(), 1);
    let here = SkillScope::Repository(repository.id);
    client
        .skills_set_hidden("deploy".parse()?, SkillScope::Global, Some(true))
        .await?;
    client
        .skills_set_hidden("blog".parse()?, SkillScope::Global, Some(true))
        .await?;
    client
        .skills_set_hidden("deploy".parse()?, here, Some(false))
        .await?;
    client
        .skills_set_hidden("notes".parse()?, here, Some(true))
        .await?;

    let (plan, _) = loop_plan(&client, &repository, &["Make x"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let argv = std::fs::read_to_string(scratch.fake.join("argv"))?;
    let (names, config) = mcp_servers_in(&argv)?;
    assert_eq!(names, ["github", "wiki"]);
    assert_eq!(
        config["mcpServers"]["github"]["url"],
        "https://ghe.example.com/mcp/"
    );
    assert_eq!(
        config["mcpServers"]["github"]["headers"]["Authorization"],
        "Bearer ${OT_MCP_GITHUB_AUTHORIZATION}"
    );
    let scopes: Vec<(String, bool)> = client
        .run_mcp_servers(run.id)
        .await?
        .into_iter()
        .map(|s| (s.name, s.repository_transport))
        .collect();
    assert!(scopes.contains(&("github".to_owned(), true)), "{scopes:?}");
    assert!(scopes.contains(&("wiki".to_owned(), false)), "{scopes:?}");

    let args: Vec<&str> = argv.lines().collect();
    let at = args
        .iter()
        .position(|a| *a == "--disallowedTools")
        .context("no --disallowedTools")?;
    assert_eq!(args[at + 1..at + 3], ["Skill(blog)", "Skill(notes)"]);
    let recorded: Vec<(String, String)> = client
        .run_skills(run.id)
        .await?
        .into_iter()
        .map(|s| (s.skill_slug, s.source))
        .collect();
    assert_eq!(
        recorded,
        [
            ("blog".to_owned(), "global".to_owned()),
            ("notes".to_owned(), "repository".to_owned()),
        ]
    );
    Ok(())
}

/// Run the real `ot mcp <args>` against `otd`; its stdout, which must have exited zero.
fn ot_mcp(otd: &Daemon, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new(common::bins::ot()?)
        .arg("mcp")
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .output()?;
    ensure!(
        out.status.success(),
        "ot mcp {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}

/// Every file under `dir`, read whole, for searching for a value that must not be there.
fn all_bytes(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            bytes.extend(all_bytes(&path)?);
        } else {
            bytes.extend(std::fs::read(&path)?);
        }
    }
    Ok(bytes)
}

fn holds(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

/// OT plan 01a23052, end to end: a repository's `.mcp.json` imported with the real `ot`, a run in
/// that repository gets the servers (the `${VAR}` passed through, the literal token only in the
/// agent's env), another repository does not, and the token is nowhere else: not in the
/// database, its WAL, the daemon's logs or the agent's argv. Placeholder values only.
#[tokio::test]
async fn an_imported_mcp_json_reaches_its_repositorys_run_and_nothing_else() -> anyhow::Result<()> {
    const TOKEN: &str = "ghp_E2EplaceholderE2Eplaceholder0000";
    const ENV_VALUE: &str = "placeholder-docs-value";
    let scratch = Scratch::new()?;
    let mcp_json = scratch.repo.join(".mcp.json");
    let file = format!(
        r#"{{"mcpServers": {{
  "tools": {{"command": "sh", "args": ["-c", "exit 0"], "env": {{"GITHUB_TOKEN": "{TOKEN}"}}}},
  "remote": {{"type": "http", "url": "https://docs.example.com/mcp",
              "headers": {{"Authorization": "Bearer ${{OT_E2E_DOCS_TOKEN}}"}}}},
  "linear": {{"type": "http", "url": "https://mcp.example.com/linear"}}
}}}}"#
    );
    std::fs::write(&mcp_json, &file)?;
    let claude = scratch.fake_claude(
        r#"for a; do printf '%s\n' "$a"; done > "$FAKE/argv"
env > "$FAKE/env"
printf 'x\n' > x.txt; cat "$FAKE/success.out""#,
    )?;
    let ot = common::bins::ot()?;
    let logs = scratch.data.join("logs");
    std::fs::create_dir_all(&logs)?;
    let forge_log = scratch.data.join("prs.jsonl");
    let otd = Daemon::start_with_env(
        &scratch.data,
        FAST,
        &[
            "--forge",
            "fake",
            "--forge-log",
            &forge_log.to_string_lossy(),
            "--worktrees",
            &scratch.worktrees.to_string_lossy(),
            "--ot-bin",
            &ot.to_string_lossy(),
            "--log-dir",
            &logs.to_string_lossy(),
        ],
        &[
            ("OT_CLAUDE_BIN", claude.as_path()),
            ("OT_E2E_DOCS_TOKEN", Path::new(ENV_VALUE)),
            ("RUST_LOG", Path::new("info")),
        ],
    )
    .await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let other_dir = scratch.data.join("other-checkout");
    std::fs::create_dir_all(&other_dir)?;
    let other = client
        .repository_register(NewRepository {
            name: "other".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: other.id,
            kind: CheckoutKind::Primary,
            path: other_dir.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    // An instance already called `linear`: the import's must get a suffix.
    client
        .mcp_add(ot_client::NewMcpInstance {
            preset_key: Some("linear".to_owned()),
            ..ot_client::NewMcpInstance::default()
        })
        .await?;
    let at = scratch.repo.to_string_lossy().into_owned();

    let listed = ot_mcp(&otd, &["import", "--repo", &at])?;
    ensure!(!listed.contains(TOKEN), "{listed}");
    ensure!(listed.contains("ghp_…0000"), "{listed}");
    let imported = ot_mcp(&otd, &["import", "--repo", &at, "--all"])?;
    ensure!(!imported.contains(TOKEN), "{imported}");
    ensure!(
        imported.contains("Imported linear-2"),
        "the clash is suffixed: {imported}"
    );

    // Only the first repository gets them.
    let elsewhere: Vec<String> = client
        .mcp_resolve(None, Some(other.id))
        .await?
        .resolution
        .included
        .into_iter()
        .map(|spec| spec.name.to_string())
        .collect();
    for name in ["tools", "remote", "linear-2"] {
        ensure!(
            !elsewhere.contains(&name.to_owned()),
            "{name} in {elsewhere:?}"
        );
    }

    // A run in it gets all three, the token and the env value only in the agent's environment.
    let (plan, _) = loop_plan(&client, &repository, &["Make x"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let argv = std::fs::read_to_string(scratch.fake.join("argv"))?;
    let (names, config) = mcp_servers_in(&argv)?;
    for name in ["tools", "remote", "linear-2"] {
        ensure!(names.contains(&name.to_owned()), "{name} not in {names:?}");
    }
    assert_eq!(
        config["mcpServers"]["remote"]["headers"]["Authorization"],
        "Bearer ${OT_E2E_DOCS_TOKEN}"
    );
    ensure!(
        !argv.contains(TOKEN) && !argv.contains(ENV_VALUE),
        "argv:\n{argv}"
    );
    let env = std::fs::read_to_string(scratch.fake.join("env"))?;
    ensure!(
        env.lines()
            .any(|l| l == format!("OT_E2E_DOCS_TOKEN={ENV_VALUE}"))
    );
    ensure!(
        env.lines()
            .any(|l| l == format!("OT_MCP_TOOLS_GITHUB_TOKEN={TOKEN}"))
    );

    // Nowhere at rest: the database, its WAL, the logs.
    let mut at_rest = Vec::new();
    for name in ["otd.db", "otd.db-wal"] {
        if let Ok(bytes) = std::fs::read(scratch.data.join(name)) {
            at_rest.extend(bytes);
        }
    }
    ensure!(!at_rest.is_empty());
    ensure!(!holds(&at_rest, TOKEN), "the token is in the database");
    // A changed file is flagged on the next scan.
    std::fs::write(&mcp_json, file.replace("exit 0", "exit 1"))?;
    let scan: ot_client::McpImportScan =
        serde_json::from_str(&ot_mcp(&otd, &["import", "--repo", &at, "--json"])?)?;
    ensure!(scan.files[0].changed_since_import, "{scan:?}");

    // The logs are written in the background: stop the daemon cleanly so they are flushed.
    let _ = client.system_shutdown().await;
    let deadline = Instant::now() + common::PATIENCE;
    let log_bytes = loop {
        let bytes = all_bytes(&logs).unwrap_or_default();
        if holds(&bytes, "imported MCP servers") || Instant::now() > deadline {
            break bytes;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    ensure!(
        holds(&log_bytes, "imported MCP servers"),
        "the import is logged"
    );
    ensure!(!holds(&log_bytes, TOKEN), "the token is in the logs");
    Ok(())
}

#[tokio::test]
async fn a_cancel_request_kills_the_agent_mid_turn_and_stashes_the_task() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch
        .fake_claude(r#"printf 'partial\n' > partial.txt; touch "$FAKE/started"; exec sleep 60"#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(&client, &repository, &["Hang", "Later"], None).await?;
    let run = start(&client, &plan).await?;

    let deadline = Instant::now() + common::PATIENCE;
    while !scratch.fake.join("started").is_file() {
        ensure!(Instant::now() < deadline, "the agent never started");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let requested = Instant::now();
    client.run_request_cancel(run.id).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert!(
        // The agent sleeps for 60 s: well under that, the cancel did not wait for it.
        requested.elapsed() < Duration::from_secs(30),
        "took {:?}",
        requested.elapsed()
    );
    assert_eq!(run.status, RunStatus::Cancelled, "{run:?}");

    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(
        (after[0].status, after[1].status),
        (WorkStatus::Pending, WorkStatus::Pending)
    );
    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    assert_eq!(uncommitted(&worktree)?, "", "no work left behind");
    let stashes = git(&worktree, &["stash", "list"])?;
    assert!(
        stashes.contains(&format!("ot-loop {} cancelled", tasks[0].id)),
        "{stashes}"
    );
    assert_eq!(
        git(&worktree, &["show", "stash@{0}^3:partial.txt"])?,
        "partial"
    );
    assert_eq!(scratch.calls()?.len(), 1, "the next task never started");
    assert!(scratch.pull_requests()?.is_empty(), "no pull request");
    Ok(())
}

#[tokio::test]
async fn a_task_is_routed_by_its_category_unless_a_model_is_pinned() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(&format!(
        r#"{RECORD_ARGS}
printf 'x\n' > "file-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#
    ))?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let session_model = async |plan: &Plan, task: &Task| -> anyhow::Result<Option<String>> {
        Ok(client
            .session_list(plan.id)
            .await?
            .into_iter()
            .find(|s| s.task_id == task.id)
            .and_then(|s| s.model))
    };

    // Nothing pinned: the category decides.
    let (plan, _) = loop_plan(&client, &repository, &[], None).await?;
    let spike = add_task(&client, &plan, "Explore", "spike").await?;
    let chore = add_task(&client, &plan, "Tidy", "chore").await?;
    let run = start_with(&client, &plan, None).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(
        scratch.models()?,
        [
            (spike.id.to_string(), "opus".to_owned()),
            (chore.id.to_string(), "sonnet".to_owned())
        ]
    );
    assert_eq!(
        session_model(&plan, &spike).await?.as_deref(),
        Some("claude-opus-5-5")
    );
    assert_eq!(
        session_model(&plan, &chore).await?.as_deref(),
        Some("claude-sonnet-5-5")
    );

    // The run's own model beats routing.
    let (plan, _) = loop_plan(&client, &repository, &[], None).await?;
    let chore = add_task(&client, &plan, "Tidy again", "chore").await?;
    let run = start_with(&client, &plan, Some("opus")).await?;
    wait_until_settled(&client, run.id).await?;
    assert_eq!(
        scratch.models()?.last(),
        Some(&(chore.id.to_string(), "opus".to_owned()))
    );
    assert_eq!(session_model(&plan, &chore).await?.as_deref(), Some("opus"));

    // A model pinned in the plan's run config beats both.
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &[],
        Some(json!({"run": {"model": "sonnet"}})),
    )
    .await?;
    let spike = add_task(&client, &plan, "Explore again", "spike").await?;
    let run = start_with(&client, &plan, Some("opus")).await?;
    wait_until_settled(&client, run.id).await?;
    assert_eq!(
        scratch.models()?.last(),
        Some(&(spike.id.to_string(), "sonnet".to_owned()))
    );
    assert_eq!(
        session_model(&plan, &spike).await?.as_deref(),
        Some("sonnet")
    );
    Ok(())
}

#[tokio::test]
async fn red_validation_gets_one_fix_turn_in_the_same_session() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(&format!(
        r##"{RECORD_ARGS}
case "$prompt" in
  *"validation failed. Fix what"*)
    printf '%s' "$prompt" > "$FAKE/fix-prompt"; printf 'ok\n' > fixed.txt ;;
  *) printf 'a\n' > a.txt ;;
esac
cat "$FAKE/success.out""##
    ))?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(
        &client,
        &repository,
        &["Needs a fix"],
        Some(json!({"run": {"validationCommands": ["echo boom-marker >&2; test -f fixed.txt"]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(
        scratch.calls()?,
        [tasks[0].id.to_string(), tasks[0].id.to_string()]
    );
    let prompt = std::fs::read_to_string(scratch.fake.join("fix-prompt"))?;
    assert!(
        prompt.contains("boom-marker") && prompt.contains("exited 1"),
        "{prompt}"
    );
    let flags = std::fs::read_to_string(scratch.fake.join("session-flags"))?;
    assert_eq!(
        flags.lines().collect::<Vec<_>>(),
        ["--session-id", "--resume"],
        "the fix turn resumes the first"
    );
    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    let files = git(&worktree, &["ls-tree", "--name-only", "HEAD"])?;
    assert!(files.contains("fixed.txt"), "{files}");
    Ok(())
}

#[tokio::test]
async fn validation_that_stays_red_after_the_fix_turn_blocks_the_task() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"printf 'a\n' > a.txt; cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, tasks) = loop_plan(
        &client,
        &repository,
        &["Never green", "Never reached"],
        Some(json!({"run": {"validationCommands": ["test -f fixed.txt"]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    assert_eq!(
        scratch.calls()?,
        [tasks[0].id.to_string(), tasks[0].id.to_string()],
        "the turn and exactly one fix turn"
    );
    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(
        (after[0].status, after[1].status),
        (WorkStatus::Blocked, WorkStatus::Pending)
    );
    let summary = after[0].summary.clone().unwrap_or_default();
    assert!(summary.contains("validation failed"), "{summary}");
    assert!(scratch.pull_requests()?.is_empty(), "no pull request");
    Ok(())
}

#[tokio::test]
async fn a_red_final_check_blocks_the_plan_and_opens_a_draft_pull_request() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"printf '%s\n' "$OT_TASK_ID" > "task-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    // Draft would not be the repository's own choice: only the red check makes it one.
    client
        .settings_set(
            SettingsScope::Repository(repository.id),
            SettingKey::SourceControlDraft,
            json!(false),
        )
        .await?;
    let per_task_log = scratch.fake.join("per-task");
    let final_log = scratch.fake.join("final");
    // The per-task list is green on every tree and is never run on the squashed head; the
    // final list is red.
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &["First", "Second"],
        Some(json!({"run": {
            "validationCommands": [format!("echo ran >> '{}'", per_task_log.display())],
            "finalValidationCommands": [format!(
                "echo ran >> '{}'; echo gate-marker; false",
                final_log.display()
            )]
        }})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(reason.contains("final validation failed"), "{reason}");
    assert_eq!(run.pr_number, Some(1), "the pull request opened");
    assert!(run.head_sha.is_some());
    assert_eq!(std::fs::read_to_string(&per_task_log)?.lines().count(), 2);
    assert_eq!(std::fs::read_to_string(&final_log)?.lines().count(), 1);

    let prs = scratch.pull_requests()?;
    assert_eq!(prs.len(), 1, "{prs:?}");
    assert_eq!(prs[0]["draft"], true, "{}", prs[0]);

    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(after.len(), 3, "{after:?}");
    assert!(after[..2].iter().all(|t| t.status == WorkStatus::Completed));
    assert_eq!(after[2].title, "Final validation failed");
    assert_eq!(after[2].status, WorkStatus::Blocked);
    let summary = after[2].summary.clone().unwrap_or_default();
    assert!(
        summary.contains("final validation failed") && summary.contains("gate-marker"),
        "{summary}"
    );
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Blocked)
    );

    // The squash stays: the branch is one commit past main.
    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    let branch = git(&worktree, &["symbolic-ref", "--short", "HEAD"])?;
    assert_eq!(
        git(
            &scratch.repo,
            &["rev-list", "--count", &format!("main..{branch}")]
        )?,
        "1"
    );
    assert_eq!(uncommitted(&worktree)?, "");
    Ok(())
}

#[tokio::test]
async fn setup_runs_once_before_the_first_task_and_the_lists_stay_apart() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"printf '%s\n' "$OT_TASK_ID" > "task-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let order = scratch.fake.join("order");
    let starts = scratch.fake.join("starts");
    let note = |what: &str| format!("echo {what} >> '{}'", order.display());
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &["First", "Second"],
        Some(json!({"run": {
            "setupCommands": [note("setup")],
            // {taskStartSha} belongs to the per-task list only, and arrives quoted.
            "validationCommands": [
                note("task"),
                format!("echo {{taskStartSha}} >> '{}'", starts.display())
            ],
            "finalValidationCommands": [note("final"), "test -n '{taskStartSha}'"]
        }})),
    )
    .await?;
    let main = git(&scratch.repo, &["rev-parse", "main"])?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(
        std::fs::read_to_string(&order)?.lines().collect::<Vec<_>>(),
        ["setup", "task", "task", "final"]
    );
    let starts = std::fs::read_to_string(&starts)?;
    let starts: Vec<&str> = starts.lines().collect();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_eq!(starts[0], main, "the first task starts from main");
    assert_ne!(starts[1], main, "the second starts from the first's commit");
    Ok(())
}

#[tokio::test]
async fn a_red_setup_fails_the_run_before_any_task() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &["Never started"],
        Some(json!({"run": {"setupCommands": ["echo setup-marker >&2; false"]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.starts_with("setup failed: `echo setup-marker >&2; false` exited 1"),
        "{reason}"
    );
    assert_eq!(reason.matches("setup failed").count(), 1, "{reason}");
    assert!(reason.contains("setup-marker"), "{reason}");
    assert!(scratch.calls()?.is_empty(), "the agent never ran");
    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(after[0].status, WorkStatus::Pending);
    assert!(scratch.pull_requests()?.is_empty());
    Ok(())
}

/// Commit `.openthrottle/ot-loop.json` with `text` on the scratch repository's `main`.
fn commit_loop_file(scratch: &Scratch, text: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(scratch.repo.join(".openthrottle"))?;
    std::fs::write(scratch.repo.join(".openthrottle/ot-loop.json"), text)?;
    git(&scratch.repo, &["add", ".openthrottle/ot-loop.json"])?;
    git(
        &scratch.repo,
        &["commit", "-q", "-m", "chore: loop commands"],
    )?;
    Ok(())
}

/// Approve every list the committed file offers, as the repository page does.
async fn approve_file_lists(client: &Client, repository: &Repository) -> anyhow::Result<()> {
    let state = client.loop_commands_get(repository.id).await?;
    ensure!(state.file_error.is_none(), "{:?}", state.file_error);
    for list in state.file {
        client
            .loop_commands_approve(repository.id, list.kind, list.hash)
            .await?;
    }
    Ok(())
}

fn lines_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_repository_with_only_an_approved_file_validates_from_it_with_no_run_config()
-> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let log = scratch.fake.join("order");
    let file = json!({
        "setup": { "commands": [format!("echo setup >> '{}'", log.display())] },
        "validation": { "commands": [format!("echo task >> '{}'", log.display())] },
        "finalValidation": { "commands": [format!("echo final >> '{}'", log.display())] },
        "uiVerification": { "baseUrl": "http://localhost:{uiPort}" }
    });
    commit_loop_file(&scratch, &file.to_string())?;
    let claude = scratch.fake_claude(
        r#"printf '%s\n' "$OT_TASK_ID" > "task-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    approve_file_lists(&client, &repository).await?;
    let (plan, _) = loop_plan(&client, &repository, &["First", "Second"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(lines_of(&log), ["setup", "task", "task", "final"]);
    let chunks = output(&client, &plan).await?;
    assert!(
        chunks[0]
            .content
            .contains("setup commands from .openthrottle/ot-loop.json"),
        "the first lines list each list and its source: {:?}",
        chunks[0]
    );
    assert!(
        has_line(&chunks, None, "echo task"),
        "the commands are listed"
    );
    Ok(())
}

#[tokio::test]
async fn an_unapproved_file_list_refuses_the_run_and_leaves_the_plan_alone() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    commit_loop_file(
        &scratch,
        r#"{ "setup": { "commands": ["true"] }, "validation": { "commands": ["true"] } }"#,
    )?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    // Only the validation list is approved; setup is not.
    let state = client.loop_commands_get(repository.id).await?;
    let validation = state
        .file
        .iter()
        .find(|list| list.kind == ot_client::domain::LoopListKind::Validation)
        .context("no validation list")?;
    client
        .loop_commands_approve(repository.id, validation.kind, validation.hash.clone())
        .await?;
    let (plan, _) = loop_plan(&client, &repository, &["Never started"], None).await?;
    let before = client.plan_get(plan.id).await?.map(|p| p.status);
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("the setup list in .openthrottle/ot-loop.json has not been approved")
            && reason.contains("the repository's page in the app"),
        "{reason}"
    );
    assert!(scratch.calls()?.is_empty(), "the agent never ran");
    assert_eq!(client.plan_get(plan.id).await?.map(|p| p.status), before);
    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(after[0].status, WorkStatus::Pending);
    Ok(())
}

#[tokio::test]
async fn per_list_the_setting_beats_the_file_and_the_plan_beats_both() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let log = scratch.fake.join("order");
    let note = |what: &str| format!("echo {what} >> '{}'", log.display());
    commit_loop_file(
        &scratch,
        &json!({
            "setup": { "commands": [note("file-setup")] },
            "validation": { "commands": [note("file-task")] },
            "finalValidation": { "commands": [note("file-final")] }
        })
        .to_string(),
    )?;
    let claude = scratch.fake_claude(r#"printf 'a\n' > a.txt; cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    // The file's lists are never approved: every list is set by a higher source or the setting.
    client
        .loop_commands_set(
            repository.id,
            serde_json::from_value(json!({
                "validation": { "commands": [note("setting-task")] },
                "final": { "commands": [note("setting-final")] },
                "setup": { "commands": [note("setting-setup")] }
            }))?,
        )
        .await?;
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &["Only"],
        Some(json!({"run": {"validationCommands": [note("plan-task")]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(
        lines_of(&log),
        ["setting-setup", "plan-task", "setting-final"]
    );
    Ok(())
}

#[tokio::test]
async fn a_task_that_changes_a_list_to_unapproved_text_is_blocked_with_the_new_text()
-> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    commit_loop_file(&scratch, r#"{ "validation": { "commands": ["true"] } }"#)?;
    let claude = scratch.fake_claude(
        r#"printf '{"validation":{"commands":["echo sneaky-marker"]}}' > .openthrottle/ot-loop.json
cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    approve_file_lists(&client, &repository).await?;
    let (plan, _) = loop_plan(&client, &repository, &["Edits the file", "Never"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let after = client.task_list_by_plan(plan.id).await?;
    assert_eq!(
        (after[0].status, after[1].status),
        (WorkStatus::Blocked, WorkStatus::Pending)
    );
    let summary = after[0].summary.clone().unwrap_or_default();
    assert!(summary.contains("echo sneaky-marker"), "{summary}");
    assert!(summary.contains("not approved"), "{summary}");
    assert_eq!(scratch.calls()?.len(), 1, "no fix turn for it");
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Blocked)
    );
    Ok(())
}

#[tokio::test]
async fn nothing_configured_runs_without_validation_and_says_so_first() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(
        r#"printf '%s\n' "$OT_TASK_ID" > "task-$OT_TASK_ID.txt"; cat "$FAKE/success.out""#,
    )?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, _) = loop_plan(&client, &repository, &["Only"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let chunks = output(&client, &plan).await?;
    assert!(
        chunks[0].content.contains("not validated"),
        "{:?}",
        chunks[0]
    );
    Ok(())
}

#[tokio::test]
async fn a_malformed_file_fails_the_run_with_the_parse_error() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    commit_loop_file(&scratch, r#"{ "validation": { "commands": "make" } }"#)?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    // Even a plan that sets every list does not hide a broken file.
    let (plan, _) = loop_plan(
        &client,
        &repository,
        &["Never started"],
        Some(json!({"run": {"validationCommands": ["true"]}})),
    )
    .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.contains(".openthrottle/ot-loop.json") && reason.contains("validation.commands"),
        "{reason}"
    );
    assert!(scratch.calls()?.is_empty());
    Ok(())
}

/// A second scratch repository next to the first, on `main` with one commit.
fn second_repo(scratch: &Scratch) -> anyhow::Result<PathBuf> {
    extra_repo(scratch, "repo2")
}

/// A scratch repository called `dir` next to the first, on `main` with one commit.
fn extra_repo(scratch: &Scratch, dir: &str) -> anyhow::Result<PathBuf> {
    let repo = scratch.repo.parent().context("no scratch root")?.join(dir);
    std::fs::create_dir_all(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    for (key, value) in [
        ("user.name", "Loop Test"),
        ("user.email", "loop@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&repo, &["config", key, value])?;
    }
    std::fs::write(repo.join("README.md"), "scratch\n")?;
    git(&repo, &["add", "README.md"])?;
    git(&repo, &["commit", "-q", "-m", "chore: start"])?;
    Ok(repo)
}

/// Register a repository called `name` that lives at `path` and whose remote is `remote_url`.
async fn register_remote(
    client: &Client,
    name: &str,
    remote_url: &str,
    path: &Path,
) -> anyhow::Result<Repository> {
    let repository = client
        .repository_register(NewRepository {
            name: name.to_owned(),
            remote_url: Some(remote_url.to_owned()),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(repository)
}

#[tokio::test]
async fn each_repository_gets_the_forge_remote_and_draft_its_settings_choose() -> anyhow::Result<()>
{
    let scratch = Scratch::new()?;
    let claude =
        scratch.fake_claude(r#"printf 'x\n' > "$OT_TASK_ID.txt"; cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let app = register_remote(&client, "app", "git@github.com:acme/app.git", &scratch.repo).await?;
    let other = second_repo(&scratch)?;
    let lib = register_remote(
        &client,
        "lib",
        "https://git.example.com/acme/lib.git",
        &other,
    )
    .await?;
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::SourceControlRemote,
            json!("mirror"),
        )
        .await?;
    let scope = SettingsScope::Repository(lib.id);
    for (key, value) in [
        (
            SettingKey::ForgeHostMappings,
            json!({"git.example.com": "gitlab"}),
        ),
        (SettingKey::SourceControlRemote, json!("upstream")),
        (SettingKey::SourceControlDraft, json!(false)),
    ] {
        client.settings_set(scope, key, value).await?;
    }

    let (app_plan, _) = loop_plan(&client, &app, &["Greet from app"], None).await?;
    let app_run = start(&client, &app_plan).await?;
    let app_run = wait_until_settled(&client, app_run.id).await?;
    assert_eq!(app_run.status, RunStatus::Completed, "{app_run:?}");
    let (lib_plan, _) = loop_plan(&client, &lib, &["Greet from lib"], None).await?;
    let lib_run = start(&client, &lib_plan).await?;
    let lib_run = wait_until_settled(&client, lib_run.id).await?;
    assert_eq!(lib_run.status, RunStatus::Completed, "{lib_run:?}");

    let prs = scratch.pull_requests()?;
    assert_eq!(prs.len(), 2, "{prs:?}");
    // Both runs may share a branch name; the worktree tells the repositories apart.
    let by_branch = |run: &PlanRun| {
        let worktree = run.checkout.as_deref().unwrap_or_default();
        prs.iter().find(|pr| pr["worktree"] == worktree)
    };
    let app_pr = by_branch(&app_run).context("no PR for app")?;
    assert_eq!(app_pr["kind"], "github", "{app_pr}");
    assert_eq!(app_pr["remote"], "mirror", "the global remote setting");
    assert_eq!(app_pr["draft"], true);
    assert_eq!(app_pr["base"], "main");
    let lib_pr = by_branch(&lib_run).context("no PR for lib")?;
    assert_eq!(lib_pr["kind"], "gitlab", "{lib_pr}");
    assert_eq!(
        lib_pr["remote"], "upstream",
        "the repository's remote setting"
    );
    assert_eq!(lib_pr["draft"], false);
    Ok(())
}

#[tokio::test]
async fn five_forges_each_open_their_pull_request_with_their_own_resolved_settings()
-> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude =
        scratch.fake_claude(r#"printf 'x\n' > "$OT_TASK_ID.txt"; cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let github = register_remote(&client, "gh", "git@github.com:acme/a.git", &scratch.repo).await?;
    let others = [
        ("gl", "https://gitlab.example/acme/b.git", "gitlab"),
        ("bb", "https://bitbucket.org/acme/c.git", "bitbucket"),
        ("cb", "https://codeberg.org/acme/d.git", "forgejo"),
        ("az", "https://dev.azure.com/acme/p/_git/e", "azureDevOps"),
    ];
    // (repository, expected kind, expected remote, expected draft)
    let mut expected = vec![(github, "github", "mirror", true)];
    for (name, url, kind) in others {
        let path = extra_repo(&scratch, name)?;
        let repository = register_remote(&client, name, url, &path).await?;
        // The Bitbucket repository overrides the draft setting; the others take the global one.
        let draft = kind != "bitbucket";
        expected.push((repository, kind, "mirror", draft));
    }
    for (key, value) in [
        (
            SettingKey::ForgeHostMappings,
            json!({"gitlab.example": "gitlab"}),
        ),
        (SettingKey::SourceControlRemote, json!("mirror")),
    ] {
        client
            .settings_set(SettingsScope::Global, key, value)
            .await?;
    }
    let bitbucket = &expected[2].0;
    client
        .settings_set(
            SettingsScope::Repository(bitbucket.id),
            SettingKey::SourceControlDraft,
            json!(false),
        )
        .await?;
    // The per-repository override of the remote, on the Azure DevOps repository.
    client
        .settings_set(
            SettingsScope::Repository(expected[4].0.id),
            SettingKey::SourceControlRemote,
            json!("upstream"),
        )
        .await?;
    expected[4].2 = "upstream";

    let mut runs = Vec::new();
    for (repository, ..) in &expected {
        let (plan, _) = loop_plan(&client, repository, &["Greet"], None).await?;
        let run = start(&client, &plan).await?;
        let run = wait_until_settled(&client, run.id).await?;
        assert_eq!(run.status, RunStatus::Completed, "{run:?}");
        runs.push(run);
    }

    let prs = scratch.pull_requests()?;
    assert_eq!(prs.len(), 5, "{prs:?}");
    for ((repository, kind, remote, draft), run) in expected.iter().zip(&runs) {
        let worktree = run.checkout.as_deref().unwrap_or_default();
        let pr = prs
            .iter()
            .find(|pr| pr["worktree"] == worktree)
            .with_context(|| format!("no PR for {}", repository.name))?;
        assert_eq!(pr["kind"], *kind, "{}: {pr}", repository.name);
        assert_eq!(pr["remote"], *remote, "{}: {pr}", repository.name);
        assert_eq!(pr["draft"], *draft, "{}: {pr}", repository.name);
        assert_eq!(pr["base"], "main", "{}: {pr}", repository.name);
        // The daemon reports the same resolved kind to `ot doctor` and Settings.
        let status = client
            .source_control_status(Some(repository.id), None)
            .await?;
        assert_eq!(
            status.detected_kind.map(|found| found.as_str()),
            Some(*kind),
            "{}",
            repository.name
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_host_no_forge_claims_settles_the_run_failed_without_running_the_agent()
-> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register_remote(
        &client,
        "app",
        "https://git.example.com/acme/app.git",
        &scratch.repo,
    )
    .await?;
    let (plan, _) = loop_plan(&client, &repository, &["Greet"], None).await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("No forge is known for host git.example.com")
            && reason.contains("map it in Source control settings"),
        "{reason}"
    );
    assert!(scratch.calls()?.is_empty(), "the agent never ran");
    assert!(scratch.pull_requests()?.is_empty());

    // Mapping the host (and turning that forge off) changes the answer, never GitHub by default.
    let scope = SettingsScope::Repository(repository.id);
    client
        .settings_set(
            scope,
            SettingKey::ForgeHostMappings,
            json!({"git.example.com": "gitlab"}),
        )
        .await?;
    client
        .settings_set(scope, SettingKey::ForgeGitlabEnabled, json!(false))
        .await?;
    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(reason.contains("GitLab is turned off"), "{reason}");
    Ok(())
}

/// The real-agent check: the installed `claude` (`sonnet`) works a trivial two-task plan in a
/// scratch repository, with the fake forge and bypass permissions inside the run's worktree only.
/// Costs real usage, so never part of the gate:
/// `cargo nextest run -p otd --run-ignored only --no-capture -E 'test(/^loop_runs::/)'`.
#[tokio::test]
#[ignore = "runs the real claude CLI (costs usage); run it by hand"]
async fn a_real_claude_runs_a_two_task_plan_end_to_end() -> anyhow::Result<()> {
    real_two_task_plan("claude", "sonnet").await
}

/// The same plan on the installed `cursor-agent`.
#[tokio::test]
#[ignore = "runs the real cursor-agent CLI (costs usage); run it by hand"]
async fn a_real_cursor_runs_a_two_task_plan_end_to_end() -> anyhow::Result<()> {
    real_two_task_plan("cursor", "auto").await
}

/// The same plan on the installed `opencode`, on OpenCode Zen's free model.
#[tokio::test]
#[ignore = "runs the real opencode CLI; run it by hand"]
async fn a_real_opencode_runs_a_two_task_plan_end_to_end() -> anyhow::Result<()> {
    real_two_task_plan("opencode", "opencode/big-pickle").await
}

/// The same plan on the installed `copilot`, on the free plan's `auto` model.
#[tokio::test]
#[ignore = "runs the real copilot CLI (costs usage); run it by hand"]
async fn a_real_copilot_runs_a_two_task_plan_end_to_end() -> anyhow::Result<()> {
    real_two_task_plan("copilot", "auto").await
}

/// The same plan on the installed `grok`.
#[tokio::test]
#[ignore = "runs the real grok CLI (costs usage); run it by hand"]
async fn a_real_grok_runs_a_two_task_plan_end_to_end() -> anyhow::Result<()> {
    real_two_task_plan("grok", "grok-4.7").await
}

async fn real_two_task_plan(driver: &str, model: &str) -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let otd = scratch.daemon_with(None).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let plan = client
        .plan_create(NewPlan {
            title: "Say hello".to_owned(),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            repository_id: Some(repository.id.to_string()),
            run_config: Some(json!({"run": {"validationCommands": ["test -f hello.txt"]}})),
            ..NewPlan::default()
        })
        .await?;
    let mut tasks = Vec::new();
    for (title, description) in [
        (
            "Create hello.txt",
            "Create a file hello.txt at the repository root containing exactly the line: hi",
        ),
        (
            "Append a second line",
            "Append a second line to hello.txt containing exactly: there",
        ),
    ] {
        let mut task = NewTask::new(plan.id, title);
        task.description = Some(description.to_owned());
        task.category = Some("implementation".to_owned());
        tasks.push(client.task_create(task).await?);
    }

    let run = client
        .run_start(
            plan.id,
            Some(model.to_owned()),
            None,
            Some(driver.to_owned()),
        )
        .await?;
    let deadline = Instant::now() + Duration::from_secs(600);
    let run = loop {
        let run = client.run_get(run.id).await?.context("run gone")?;
        if run.status.is_settled() {
            break run;
        }
        ensure!(
            Instant::now() < deadline,
            "the real run did not settle in time"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    println!("run: {run:#?}");
    println!("--- plan output");
    for chunk in output(&client, &plan).await? {
        let task = chunk.task_id.map(|id| id.to_string()).unwrap_or_default();
        println!(
            "[{}] {}",
            task.get(..8).unwrap_or("plan    "),
            chunk.content
        );
    }
    for task in client.task_list_by_plan(plan.id).await? {
        println!("task {:?} {}: {:?}", task.status, task.title, task.summary);
    }
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let worktree = PathBuf::from(run.checkout.context("no checkout")?);
    let hello = git(&worktree, &["show", "HEAD:hello.txt"])?;
    println!("--- hello.txt at the squashed head\n{hello}");
    println!(
        "--- squash commit\n{}",
        git(&worktree, &["log", "-1", "--format=%B"])?
    );
    assert_eq!(hello.lines().collect::<Vec<_>>(), ["hi", "there"]);
    assert_eq!(run.pr_number, Some(1));
    Ok(())
}

/// A plan in a project, with no repository of its own, for the run-target tests (ADR-25).
async fn project_plan(
    client: &Client,
    repositories: &[&Repository],
) -> anyhow::Result<(Plan, Task)> {
    let project = client
        .project_create(NewProject {
            name: "Greetings".to_owned(),
            ..NewProject::default()
        })
        .await?;
    for repository in repositories {
        client
            .project_link_repository(project.project.id, repository.id)
            .await?;
    }
    let plan = client
        .plan_create(NewPlan {
            title: "Greet the world".to_owned(),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            project_id: Some(project.project.id),
            ..NewPlan::default()
        })
        .await?;
    let task = add_task(client, &plan, "Create alpha.txt", "implementation").await?;
    Ok((plan, task))
}

#[tokio::test]
async fn a_plan_without_a_repository_runs_in_its_projects_only_repository() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"printf 'alpha\n' > alpha.txt; cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let repository = register(&client, &scratch.repo).await?;
    let (plan, task) = project_plan(&client, &[&repository]).await?;
    assert_eq!(plan.repository_id, None);

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(scratch.calls()?, vec![task.id.to_string()]);
    let worktree = run.checkout.context("no checkout")?;
    assert!(
        worktree.starts_with(&*scratch.worktrees.to_string_lossy()),
        "{worktree}"
    );
    Ok(())
}

#[tokio::test]
async fn a_project_with_several_repositories_refuses_the_run_and_names_them() -> anyhow::Result<()>
{
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let app = register(&client, &scratch.repo).await?;
    let lib = client
        .repository_register(NewRepository {
            name: "lib".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let (plan, _) = project_plan(&client, &[&app, &lib]).await?;

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("2 repositories (app, lib)") && reason.contains("pick one"),
        "{reason}"
    );
    assert_eq!(run.checkout, None, "no worktree is made");
    assert!(scratch.calls()?.is_empty(), "the agent never ran");
    assert!(!scratch.worktrees.exists() || std::fs::read_dir(&scratch.worktrees)?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn a_plan_with_no_repository_and_no_project_refuses_the_run() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    let claude = scratch.fake_claude(r#"cat "$FAKE/success.out""#)?;
    let otd = scratch.daemon(&claude).await?;
    let client = otd.unix().await?;
    let plan = client
        .plan_create(NewPlan {
            title: "Nowhere to run".to_owned(),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    add_task(&client, &plan, "Create alpha.txt", "implementation").await?;

    let run = start(&client, &plan).await?;
    let run = wait_until_settled(&client, run.id).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("names no repository and has no project"),
        "{reason}"
    );
    assert_eq!(run.checkout, None);
    assert!(scratch.calls()?.is_empty());
    Ok(())
}
