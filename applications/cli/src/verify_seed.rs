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
    AutomationId, AutomationSpec, CheckoutId, ContextKind, NewAutomation, NewContextItem,
    NewContextSource, NewPlan, NewProject, NewRepository, NewTask, PlanId, ProjectId, RepositoryId,
    RunStatus, SettingKey, SettingsScope, TaskId, WebhookCondition, WebhookConfig, WebhookOperator,
    WebhookPreset, WebhookSource, Workspace,
};
use serde_json::json;

use crate::daemon::{Where, connect};

/// The ids a scenario opens, and what `verify-seed` prints.
const PROJECT: &str = "01a2b000-0000-7000-8000-000000000001";
const PLAN: &str = "01a2b000-0000-7000-8000-000000000002";
const TASK: &str = "01a2b000-0000-7000-8000-000000000003";
const REPOSITORY: &str = "01a2b000-0000-7000-8000-000000000004";
/// The webhook automation of `--webhook`; xtask writes its deliveries by this id.
const WEBHOOK_AUTOMATION: &str = "01a2b000-0000-7000-8000-000000000006";
/// The fixture's remote: a host the forge table knows, never contacted (the forge is fake). A
/// repository is one remote, so it pins the id.
const REMOTE: &str = "https://github.com/ot-verify/fixture.git";
/// A second repository on another forge, with no checkout: the Pull requests page lists the
/// pull requests of more than one repository (the sandbox's forge is a fake, so nothing is read
/// from this remote).
const SECOND_REPOSITORY: &str = "01a2b000-0000-7000-8000-000000000005";
const SECOND_REMOTE: &str = "https://gitlab.com/ot-verify/docs.git";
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
    /// Also line up six plans for three loop slots: three run (held in review), three wait
    /// (the `plans-queued` scenario).
    #[arg(long)]
    queued: bool,
    /// Also make a webhook automation and fire it once (the `webhook-deliveries` scenario); its
    /// rendered prompt is printed as `webhookPrompt`.
    #[arg(long)]
    webhook: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct CommandArgs {
    #[command(flatten)]
    at: Where,
    /// The automation's name.
    name: String,
    /// The shell line it runs, in the fixture repository's checkout.
    command: String,
    /// New pull requests start it, and `command` is the prompt it sends, in a new worktree.
    #[arg(long)]
    pull_requests: bool,
    /// Each run gets a new worktree, so runs of two automations do not wait for one checkout.
    #[arg(long, conflicts_with = "pull_requests")]
    new_worktree: bool,
}

/// `ot verify-command`: an approved automation that runs a command, as the user makes one in the app.
/// A paired client cannot make one, so the phone scenario needs it made here. It fires at 03:00;
/// a scenario runs it by hand.
pub(crate) fn command(args: &CommandArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&socket).await?;
        let repository_id = REPOSITORY.parse()?;
        let checkout_id = client
            .checkout_list(Some(repository_id))
            .await?
            .first()
            .context("the fixture repository has no checkout")?
            .id;
        // The rest of a draft has defaults on the wire.
        let mut new = json!({
            "name": args.name,
            "prompt": "",
            "action": { "kind": "command", "command": args.command },
            "driver": "scripted",
            "access": "supervised",
            "destination": "newChat",
            "workspace": {
                "kind": "checkout", "repositoryId": repository_id, "checkoutId": checkout_id,
            },
            "spec": { "kind": "atTime", "time": "03:00", "weekdays": ["mon", "thu"] },
            "timezone": "Europe/London",
            "misfire": "skip",
            "timeoutMinutes": 15,
            "enabled": true,
        });
        if args.pull_requests {
            new["prompt"] = json!(args.command);
            new["action"] = json!({ "kind": "prompt" });
            new["workspace"] = json!({ "kind": "newWorktree", "repositoryId": repository_id });
            new["spec"] = json!({
                "kind": "pullRequestOpened",
                "authors": { "kind": "meAnd", "names": ["octocat"] },
                "labels": ["bug"],
                "checkOut": true,
                "fromForks": true,
            });
            new["overlap"] = json!({ "kind": "queue" });
            new["tags"] = json!(["review"]);
        }
        if args.new_worktree {
            new["workspace"] = json!({ "kind": "newWorktree", "repositoryId": repository_id });
        }
        let new = serde_json::from_value(new).context("the automation's draft")?;
        client
            .automation_create(new)
            .await
            .context("creating the automation")?;
        Ok(())
    })
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ItemsArgs {
    #[command(flatten)]
    at: Where,
}

/// `ot verify-items`: three issues on the fixture's tracker, then one automation that new pull
/// requests start and two that new issues do. What is there already never starts one by itself.
pub(crate) fn items(args: &ItemsArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&socket).await?;
        let repository_id: RepositoryId = REPOSITORY.parse()?;
        for title in [
            "The importer drops the last row",
            "Dark mode loses its colours after a restart",
            "Add a shortcut for the search field",
        ] {
            let issue = serde_json::from_value(json!({ "title": title, "labels": ["bug"] }))?;
            client
                .issues_create(repository_id, issue, None)
                .await
                .context("filing an issue")?;
        }
        for (name, kind, prompt, tags) in [
            (
                "Review new pull requests",
                "pullRequestOpened",
                "Review pull request {{item.key}}: {{item.title}}",
                &["review"][..],
            ),
            (
                "Triage new issues",
                "issueOpened",
                "Triage issue {{item.key}}: {{item.title}}",
                &["triage", "weekday-rota"],
            ),
            (
                "Label new issues",
                "issueOpened",
                "Label issue {{item.key}}: {{item.title}}",
                &["triage"],
            ),
        ] {
            let new = serde_json::from_value(json!({
                "name": name,
                "prompt": prompt,
                "action": { "kind": "prompt" },
                "driver": "scripted",
                "access": "supervised",
                "destination": "newChat",
                "workspace": { "kind": "newWorktree", "repositoryId": repository_id },
                "spec": { "kind": kind, "authors": { "kind": "anyone" } },
                "timezone": "Europe/London",
                "misfire": "skip",
                "timeoutMinutes": 15,
                "overlap": { "kind": "queue" },
                "tags": tags,
                "enabled": true,
            }))
            .context("the automation's draft")?;
            client
                .automation_create(new)
                .await
                .with_context(|| format!("creating {name}"))?;
        }
        Ok(())
    })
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
        // Every scenario but `welcome` starts past the Welcome page.
        client
            .settings_set(SettingsScope::Global, SettingKey::AppWelcomeDone, json!(true))
            .await
            .context("closing the Welcome page")?;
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

        client
            .repository_register(NewRepository {
                id: Some(SECOND_REPOSITORY.parse()?),
                name: "docs".to_owned(),
                remote_url: Some(SECOND_REMOTE.to_owned()),
                default_branch: Some("main".to_owned()),
            })
            .await
            .context("registering the second repository")?;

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
                    description: Some(
                        "A plan whose one task waits in review. See \
                         [the fixture notes](https://example.com/notes)."
                            .to_owned(),
                    ),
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
                    description: Some(
                        "Write the change, following \
                         [the fixture spec](https://example.com/spec)."
                            .to_owned(),
                    ),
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
        seed_plan_designs(&client, plan).await?;
        // The HTML a `scripted-visual` turn's `show_visual` call carries
        // (`VISUAL_HTML` in `crates/loop/src/scripted.rs`), kept as `show_visual` keeps it, so a thread that
        // shows it has a visual to attach.
        client
            .visual_record(SCRIPTED_VISUAL.to_owned())
            .await
            .context("keeping the scripted visual")?;
        if args.queued {
            seed_queued(&client, project, REPOSITORY).await?;
        }
        let webhook_prompt = if args.webhook {
            Some(seed_webhook(&client, repository_id, added.checkout.id).await?)
        } else {
            None
        };
        println!(
            "{}",
            json!({
                "project": PROJECT,
                "plan": PLAN,
                "task": TASK,
                "repository": REPOSITORY,
                "webhookPrompt": webhook_prompt,
            })
        );
        anyhow::Ok(())
    })
}

/// A GitHub webhook automation with two filter conditions, fired once by hand so it has a run with
/// a thread. The sandbox has no relay, so the deliveries themselves are written by xtask; the
/// prompt returned is the one the daemon renders for the accepted one.
async fn seed_webhook(
    client: &impl OtApiClient,
    repository_id: RepositoryId,
    checkout_id: CheckoutId,
) -> anyhow::Result<String> {
    let id: AutomationId = WEBHOOK_AUTOMATION.parse()?;
    let condition = |source, path: &str, value: &str| WebhookCondition {
        source,
        path: path.to_owned(),
        operator: WebhookOperator::Equals,
        value: Some(value.to_owned()),
    };
    let automation: NewAutomation = serde_json::from_value(json!({
        "id": id,
        "name": "Review new pull requests",
        "prompt": "Review pull request {{payload.number}} titled {{payload.pull_request.title}} and report.",
        "driver": "scripted",
        "workspace": Workspace::Checkout { repository_id, checkout_id },
        "spec": AutomationSpec::Webhook,
        "timezone": "Europe/London",
    }))?;
    client
        .automation_create_webhook(
            automation,
            WebhookConfig {
                preset: WebhookPreset::Github,
                conditions: vec![
                    condition(WebhookSource::Header, "X-GitHub-Event", "pull_request"),
                    condition(WebhookSource::Body, "action", "opened"),
                ],
                ..WebhookConfig::default()
            },
        )
        .await
        .context("creating the webhook automation")?;
    let payload = json!({
        "action": "opened",
        "number": 42,
        "pull_request": { "title": "Stream the lexer's input" },
    })
    .to_string();
    client
        .automation_fire_webhook(id, Some(payload.clone()))
        .await
        .context("firing the webhook automation")?;
    let rendered = client
        .automation_test_delivery(
            id,
            vec![("X-GitHub-Event".to_owned(), "pull_request".to_owned())],
            payload,
        )
        .await
        .context("rendering the delivery's prompt")?;
    rendered
        .prompt
        .context("the sample delivery rendered no prompt")
}

/// Six plans, each with one task that waits in review once run, started in one call with three
/// loop slots: the first three hold their slots, the other three wait in line.
async fn seed_queued(
    client: &impl OtApiClient,
    project: ProjectId,
    repository: &str,
) -> anyhow::Result<()> {
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::LoopsMaxConcurrent,
            json!(3),
        )
        .await
        .context("setting three loop slots")?;
    let titles = [
        "Add the export command",
        "Fix the sidebar flicker",
        "Cache the plan list (waits)",
        "Rename the usage tab (waits)",
        "Document the loop slots (waits)",
        "Trim the startup log (waits)",
    ];
    let mut ids = Vec::new();
    for (at, title) in titles.iter().enumerate() {
        let id: PlanId = format!("01a2b000-0000-7000-8000-0000000001{at:02}").parse()?;
        if client.plan_get(id).await?.is_none() {
            client
                .plan_create(NewPlan {
                    id: Some(id),
                    title: (*title).to_owned(),
                    description: Some("A plan lined up for a loop slot.".to_owned()),
                    author: "verify".to_owned(),
                    category: "feature".to_owned(),
                    assignee: None,
                    run_config: Some(json!({
                        "run": { "driver": "scripted", "reviewEachTask": true },
                    })),
                    job_run_hooks: None,
                    repository_id: Some(repository.to_owned()),
                    project_id: Some(project),
                    tags: Vec::new(),
                })
                .await
                .context("creating a queued plan")?;
            client
                .task_create(NewTask::new(id, "Make the change"))
                .await
                .context("creating a queued plan's task")?;
        }
        ids.push(id);
    }
    client
        .loop_start_many(ids)
        .await
        .context("starting the six loops")?;
    Ok(())
}

/// The tabs artboards, as `show_visual` would draw them with the app's design tokens: what the plan
/// page and its screenshot show inside the visual's sandboxed frame, in light and dark.
const DESIGN_VISUAL: &str = r#"<title>Tabs: pinned and plain</title>
<style>
  .board { display: flex; flex-direction: column; gap: var(--ot-space-sm, 8px); padding: var(--ot-space-md, 12px); }
  .strip { display: flex; gap: var(--ot-space-xs, 4px); align-items: center; padding: var(--ot-space-xs, 4px);
    background: var(--ot-color-surface-raised, #eee); border: 1px solid var(--ot-color-border, #ccc); border-radius: var(--ot-radius-md, 8px); }
  .tab { white-space: nowrap; padding: var(--ot-space-xs, 4px) var(--ot-space-md, 12px); border-radius: var(--ot-radius-sm, 6px); color: var(--ot-color-text-muted, #666); }
  .tab.pinned { width: 28px; padding: var(--ot-space-xs, 4px); text-align: center; }
  .tab.on { background: var(--ot-color-surface, #fff); color: var(--ot-color-text, #111); font-weight: 600; }
  .cap { color: var(--ot-color-text-muted, #666); font-size: 12px; }
</style>
<div class="board">
  <div class="cap">Board 1: plain tabs</div>
  <div class="strip"><span class="tab on">Plan</span><span class="tab">Threads</span><span class="tab">Usage</span></div>
  <div class="cap">Board 2: Plan is pinned, left of the rest</div>
  <div class="strip"><span class="tab pinned on">P</span><span class="tab">Threads</span><span class="tab">Usage</span></div>
</div>"#;

const SCRIPTED_VISUAL: &str = "<title>Scripted tabs</title><h1>Tabs</h1><p>Pinned and plain</p>";

/// A plan's own designs: a kept visual and a picture, so the plan page has both to draw. Written
/// once: a plan that has items of its own keeps them.
async fn seed_plan_designs(client: &impl OtApiClient, plan: PlanId) -> anyhow::Result<()> {
    let context = client.plan_context_effective(plan).await?;
    if context.items.iter().any(|i| i.owner.plan_id().is_some()) {
        return Ok(());
    }
    let visual = client
        .visual_record(DESIGN_VISUAL.to_owned())
        .await
        .context("keeping the design visual")?;
    let design = |title: &str, source: NewContextSource| NewContextItem {
        owner: plan.into(),
        kind: ContextKind::Design,
        title: title.to_owned(),
        source,
        feeds_plans: false,
    };
    client
        .project_context_create(
            design(
                "",
                NewContextSource::Visual {
                    visual_id: visual.id,
                },
            ),
            None,
        )
        .await
        .context("attaching the design visual to the plan")?;
    client
        .project_context_create_with_image(
            design(
                "Mockup picture",
                NewContextSource::Authored {
                    body: String::new(),
                },
            ),
            ot_client::Base64Bytes(
                include_bytes!("../../../xtask/fixtures/verify-design.png").to_vec(),
            ),
            None,
        )
        .await
        .context("attaching the design picture to the plan")?;
    Ok(())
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
        owner: project.into(),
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
    // Older than the fixture thread, so it stays the first row; the pin-order scenario needs
    // three threads to pin.
    for title in ["Older thread B", "Older thread A"] {
        client
            .chat_create(
                Some(title.to_owned()),
                None,
                None,
                None,
                None,
                Some(vec![checkout]),
                None,
            )
            .await
            .context("creating a thread to pin")?;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    client
        .chat_create(
            Some("Fixture thread".to_owned()),
            None,
            None,
            None,
            None,
            Some(vec![checkout]),
            None,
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

#[derive(Debug, ClapArgs)]
pub(crate) struct LinkArgs {
    #[command(flatten)]
    at: Where,
    /// The machines folder (`OT_MACHINES_DIR`) to save the credentials in.
    #[arg(long)]
    dir: PathBuf,
    /// The machine's name: its credentials are saved as `<name>.json`.
    #[arg(long)]
    name: String,
}

/// `ot verify-link`: pair a device with the daemon at `--socket` the way a phone does and save its
/// credentials as a linked machine, so a sandbox app can reach it (plan 01a2a1b0's sharing of
/// pull requests across machines).
pub(crate) fn link(args: &LinkArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = connect(&socket).await?;
        // The same repository as the sandbox's fixture (the same remote), with no checkout: the
        // fake forge needs none.
        client
            .repository_register(NewRepository {
                name: "fixture".to_owned(),
                remote_url: Some(REMOTE.to_owned()),
                ..NewRepository::default()
            })
            .await
            .context("registering the fixture repository")?;
        let invite = client
            .pairing_begin(None)
            .await
            .context("starting a pairing")?;
        let payload = ot_client::PairingPayload::parse(&invite.payload)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        let address = invite
            .addresses
            .first()
            .context("the daemon serves no phone address")?
            .clone();
        let pairing = ot_client::connect_pairing(&address, &payload.fingerprint)
            .await
            .context("connecting to pair")?;
        let paired = pairing
            .pairing_complete(payload.secret, "verify-app".to_owned())
            .await
            .context("completing the pairing")?;
        std::fs::create_dir_all(&args.dir)?;
        let path = args.dir.join(format!("{}.json", args.name));
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "token": paired.token,
                "deviceId": paired.device.id.to_string(),
                "deviceName": "verify-app",
                "fingerprint": payload.fingerprint,
                "addresses": [address],
            }))?,
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        println!("{}", path.display());
        anyhow::Ok(())
    })
}
