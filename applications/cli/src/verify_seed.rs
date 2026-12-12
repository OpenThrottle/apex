//! `ot verify-seed`: put known data into a sandbox daemon, for `cargo xtask verify-app`.
//!
//! It registers a fixture git repository, a project, a plan on the `scripted` driver and one task,
//! starts the plan's run and waits until the task is in review: its commit is the diff, and the
//! run's worktree and branch are the task's refs. Every id is fixed, so a scenario opens the task by
//! a known id, and a second run on the same sandbox finds everything in place and changes nothing.
//!
//! Hidden from `--help`: it is repository tooling, not something a user runs. It only talks to the
//! daemon it is pointed at (`--socket`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Args as ClapArgs;
use ot_client::OtApiClient;
use ot_client::domain::{
    NewPlan, NewProject, NewRepository, NewTask, PlanId, ProjectId, RunStatus, TaskId,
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
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let repo = std::path::absolute(&args.repo)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&socket).await?;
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
