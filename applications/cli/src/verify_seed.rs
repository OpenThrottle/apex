//! `ot verify-seed`: put known data into a sandbox daemon, for `cargo xtask verify-app`.
//!
//! It registers a fixture git repository, a project, a plan on the `scripted` driver and one task,
//! starts the plan's run and waits until the task is in review: its commit is the diff, and the
//! run's worktree and branch are the task's refs. Every id is fixed, so a scenario opens the task by
//! a known id, and a second run on the same sandbox finds everything in place and changes nothing.
//! With `--browser` it also points the browser profile (`browser.location`) at that folder.
//!
//! Hidden from `--help`: it is repository tooling, not something a user runs. It only talks to the
//! daemon it is pointed at (`--socket`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Args as ClapArgs;
use ot_client::OtApiClient;
use ot_client::domain::{
    CheckoutId, ContextKind, NewContextItem, NewContextSource, NewPlan, NewProject, NewRepository,
    NewTask, PlanId, ProjectId, RunStatus, SettingKey, SettingsScope, TaskId,
};
use serde_json::json;

use crate::daemon::{Where, connect};

/// The ids a scenario opens, and what `verify-seed` prints.
const PROJECT: &str = "01a2b000-0000-7000-8000-000000000001";
const PLAN: &str = "01a2b000-0000-7000-8000-000000000002";
const TASK: &str = "01a2b000-0000-7000-8000-000000000003";
const REPOSITORY: &str = "01a2b000-0000-7000-8000-000000000004";
/// The fixture's remote: a host the forge table knows, never contacted (the forge is fake). A
/// repository is one remote, so it pins the id.
const REMOTE: &str = "https://github.com/ot-verify/fixture.git";
/// How long the task has to reach its review.
const REVIEW_WAIT: Duration = Duration::from_secs(90);

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The fixture git repository (a folder with a commit on `main` and an `origin` remote).
    #[arg(long)]
    repo: PathBuf,
    /// The browser profile's folder (`browser.location`), so a scenario that opens a page never
    /// uses the user's own profile.
    #[arg(long)]
    browser: Option<PathBuf>,
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let repo = std::path::absolute(&args.repo)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&socket).await?;
        if let Some(browser) = &args.browser {
            let browser = std::path::absolute(browser)?;
            client
                .settings_set(
                    SettingsScope::Global,
                    SettingKey::BrowserLocation,
                    json!(browser.display().to_string()),
                )
                .await
                .context("setting the browser profile's folder")?;
        }
        let (project, plan, task, repository): (ProjectId, PlanId, TaskId, String) = (
            PROJECT.parse()?,
            PLAN.parse()?,
            TASK.parse()?,
            REPOSITORY.to_owned(),
        );

        let repository_id = REPOSITORY.parse()?;
        client
            .repository_register(NewRepository {
                id: Some(repository_id),
                name: "fixture".to_owned(),
                remote_url: Some(REMOTE.to_owned()),
                default_branch: Some("main".to_owned()),
            })
            .await
            .context("registering the fixture repository")?;
        let added = client
            .repository_add_folder(repo.display().to_string(), None)
            .await
            .with_context(|| format!("adding {} as a checkout", repo.display()))?;
        if added.repository.id != repository_id {
            bail!(
                "the fixture resolved to repository {}, not {REPOSITORY}: is its `origin` {REMOTE}?",
                added.repository.id
            );
        }

        if client.project_get(project).await?.is_none() {
            client
                .project_create(NewProject {
                    id: Some(project),
                    name: "Verification fixture".to_owned(),
                    description: Some("Known data for a scripted app run.".to_owned()),
                    abbreviation: None,
                    color: None,
                })
                .await
                .context("creating the project")?;
        }
        // Linking one already linked changes nothing.
        client
            .project_link_repository(project, repository_id)
            .await
            .context("linking the repository to the project")?;
        if client.plan_get(plan).await?.is_none() {
            client
                .plan_create(NewPlan {
                    id: Some(plan),
                    title: "Review the fixture change".to_owned(),
                    description: Some("A plan whose one task waits in review.".to_owned()),
                    author: "verify".to_owned(),
                    category: "feature".to_owned(),
                    assignee: None,
                    run_config: Some(json!({
                        "run": { "driver": "scripted", "reviewEachTask": true },
                    })),
                    job_run_hooks: None,
                    repository_id: Some(repository),
                    project_id: Some(project),
                    tags: Vec::new(),
                })
                .await
                .context("creating the plan")?;
        }
        let tasks = client.task_list_by_plan(plan).await?;
        if tasks.is_empty() {
            client
                .task_create(NewTask {
                    id: Some(task),
                    ..NewTask::new(plan, "Add the scripted change")
                })
                .await
                .context("creating the task")?;
        }

        let started = Instant::now();
        let mut run_started = !client.run_list(plan).await?.is_empty();
        loop {
            let tasks = client.task_list_by_plan(plan).await?;
            let current = tasks
                .iter()
                .find(|t| t.id == task)
                .context("the plan lost its task")?;
            if current.in_review() {
                break;
            }
            if !run_started {
                client
                    .run_start(plan, None, None, Some("scripted".to_owned()))
                    .await
                    .context("starting the plan's run")?;
                run_started = true;
            }
            let runs = client.run_list(plan).await?;
            if let Some(ended) = runs.iter().find(|run| {
                matches!(
                    run.status,
                    RunStatus::Completed
                        | RunStatus::Failed
                        | RunStatus::Cancelled
                        | RunStatus::Stale
                )
            }) {
                bail!(
                    "the run ended {:?} before the task reached its review; start from a new sandbox",
                    ended.status
                );
            }
            if started.elapsed() > REVIEW_WAIT {
                bail!(
                    "the task was not in review after {} s",
                    REVIEW_WAIT.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        seed_race_output(&client, plan, task).await?;
        seed_context(&client, &socket, project, added.checkout.id).await?;
        println!(
            "{}",
            json!({
                "project": PROJECT,
                "plan": PLAN,
                "task": TASK,
                "repository": REPOSITORY,
            })
        );
        anyhow::Ok(())
    })
}

/// The project's context (plan 01a26736): two specs the user wrote and one an agent added, so the
/// "Added by agent" mark and a reorder have something to show, and a thread to attach. The agent's
/// item goes in over the agent connection (what `ot-mcp` opens), so the daemon records who made it.
/// Written once: a project that has context items keeps them.
async fn seed_context(
    client: &impl OtApiClient,
    socket: &std::path::Path,
    project: ProjectId,
    checkout: CheckoutId,
) -> anyhow::Result<()> {
    if !client.project_context_list(project).await?.is_empty() {
        return Ok(());
    }
    let spec = |title: &str, body: &str, feeds_plans: bool| NewContextItem {
        project_id: project,
        kind: ContextKind::Spec,
        title: title.to_owned(),
        source: NewContextSource::Authored {
            body: body.to_owned(),
        },
        feeds_plans,
    };
    client
        .project_context_create(
            spec("House style", "Use tabs. Keep functions short.", true),
            None,
        )
        .await
        .context("adding the user's first spec")?;
    client
        .project_context_create(
            spec("Error handling", "Return a Result with context.", true),
            None,
        )
        .await
        .context("adding the user's second spec")?;
    let agent = tokio::time::timeout(
        Duration::from_secs(10),
        ot_client::connect_unix_as_agent(socket, None),
    )
    .await
    .context("timed out connecting as an agent")?
    .context("connecting as an agent")?;
    // An agent's item never feeds plans, whatever it asks for.
    agent
        .project_context_create(
            spec("Notes from an agent", "Found while reading the repo.", true),
            None,
        )
        .await
        .context("adding the agent's spec")?;
    client
        .chat_create(
            Some("Fixture thread".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![checkout]),
        )
        .await
        .context("creating the thread to attach")?;
    Ok(())
}

/// The `[race]` lines `ot-loop` writes for a raced task, so the Output tab has a race to draw. Written
/// once: a sandbox that already has a `[race]` line keeps what it has.
async fn seed_race_output(
    client: &impl OtApiClient,
    plan: PlanId,
    task: TaskId,
) -> anyhow::Result<()> {
    const LINES: [&str; 5] = [
        "[race] claude/opus: committed, validation passed, 12 lines in 2 files, $0.41, 95s <- winner",
        "[race] codex/gpt-5: committed, validation passed, 31 lines in 3 files, $0.28, 128s",
        "[race] gemini: committed, validation failed (cargo test: 2 failed), 9 lines in 1 files, $0.17, 74s",
        "[race] claude/sonnet: timed out, validation not run, 0 lines in 0 files, $0.22, 600s",
        "[race] winner claude/opus of 4 candidates; race cost $1.08",
    ];
    let seeded = client
        .output_list(plan, None, Some(task), None)
        .await?
        .iter()
        .any(|chunk| chunk.content.starts_with("[race] "));
    if !seeded {
        for line in LINES {
            client
                .output_append(plan, line.to_owned(), Some(task), None)
                .await
                .context("writing the seeded race output")?;
        }
    }
    Ok(())
}
