//! Two-task plans through the runner in scratch repos with different commit styles and hooks:
//! the loop follows each repo and never imposes a convention (OT plan 01a2801b).

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use ot_agents::AccountResolver;
use ot_jobs::Handler;
use ot_loop::{
    Drivers, FakeForge, ForgeRegistry, PlanRunner, PlanRuns, RunnerConfig, StartOptions,
};
use ot_store::domain::{AgentAccount, NewTask, PlanId, RunStatus, UnattributedReason, WorkStatus};
use ot_textgen::{GenError, GenFuture, Generator, Prompt, TextGen, TextKind};
use tokio_util::sync::CancellationToken;

use super::drivers::{Fake, Fixture, git, git_out};

/// Answers every commit message with a header scoped `(app)`.
#[derive(Debug)]
struct Scoped;

impl Generator for Scoped {
    fn label(&self) -> String {
        "scoped".to_owned()
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        let answer = match prompt.kind {
            TextKind::CommitMessage => Ok("chore(app): scoped subject".to_owned()),
            _ => Err(GenError::Unavailable("not scripted".to_owned())),
        };
        Box::pin(async move { answer })
    }
}

struct Scratch {
    run: ot_store::domain::PlanRun,
    plan: PlanId,
    agent: Arc<Fake>,
    fx: Fixture,
    pr_title: Option<String>,
    worktree: Option<PathBuf>,
}

impl Scratch {
    /// The first line of every message the run wrote: each task's commit, then the squash.
    async fn headers(&self) -> anyhow::Result<Vec<String>> {
        let repo = self.fx.root.join("repo");
        let mut headers = Vec::new();
        for task in self.fx.store.list_tasks(self.plan).await? {
            for commit in self.fx.store.task_commits(task.id).await? {
                headers.push(git_out(&repo, &["log", "-1", "--format=%s", &commit.sha])?);
            }
        }
        let worktree = self.worktree.as_ref().context("no pull request")?;
        headers.push(git_out(worktree, &["log", "-1", "--format=%s"])?);
        Ok(headers)
    }
}

/// Run a two-task plan in a repo whose history is `history` (oldest first) and whose
/// `commit-msg` hook is `hook`, if any.
async fn scratch(
    history: &[&str],
    hook: Option<&str>,
    generator: Option<Arc<dyn Generator>>,
) -> anyhow::Result<Scratch> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    std::fs::remove_dir_all(repo.join(".git"))?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    for subject in history {
        git(&repo, &["commit", "-q", "--allow-empty", "-m", subject])?;
    }
    if let Some(script) = hook {
        let hooks = repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks)?;
        let file = hooks.join("commit-msg");
        std::fs::write(&file, script)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    let plan = fx.plan("chore", None).await?;
    fx.store
        .create_task(NewTask::new(plan, "Then this"))
        .await?;
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("claude".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    let agent = Fake::with_mcp("echo x > turn-$$.txt");
    let forge = Arc::new(FakeForge::new(None));
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen: generator.map_or_else(TextGen::default, TextGen::new),
            ..RunnerConfig::new(fx.worktrees())
        },
        Drivers::default().with("claude", agent.clone()),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge.clone())),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    let _ = runner.handle(lease.job, CancellationToken::new()).await;
    let run = fx.store.get_run(run.id).await?.context("run gone")?;
    let opened = forge.opened();
    Ok(Scratch {
        run,
        plan,
        agent,
        pr_title: opened.first().map(|pr| pr.request.title.clone()),
        worktree: opened.first().map(|pr| pr.request.worktree.clone()),
        fx,
    })
}

/// Whether `header` starts `type(scope)?!?: `.
fn is_typed(header: &str) -> bool {
    header.split_once(": ").is_some_and(|(prefix, _)| {
        let prefix = prefix.trim_end_matches('!');
        let kind = prefix.split('(').next().unwrap_or_default();
        !kind.is_empty() && kind.chars().all(|c| c.is_ascii_lowercase())
    })
}

const SCOPE_LIST: &str = "#!/bin/sh
if head -n1 \"$1\" | grep -Eq '^[a-z]+\\((app|core)\\)!?: '; then exit 0; fi
echo '✖   scope must be one of [app, core] [scope-enum]' >&2
echo '✖   found 1 problems, 0 warnings' >&2
exit 1
";

#[tokio::test]
async fn a_conventional_repo_whose_hook_wants_a_listed_scope_lands() -> anyhow::Result<()> {
    let s = scratch(
        &["feat(app): first", "fix(core): second"],
        Some(SCOPE_LIST),
        Some(Arc::new(Scoped)),
    )
    .await?;
    assert_eq!(s.run.status, RunStatus::Completed, "{:?}", s.run);
    let headers = s.headers().await?;
    assert_eq!(headers.len(), 3, "{headers:?}");
    for header in &headers {
        assert!(header.starts_with("chore(app): "), "{header}");
    }
    assert!(s.agent.requests().len() == 2, "no fix turn");
    Ok(())
}

#[tokio::test]
async fn a_free_form_repo_gets_no_type_prefix_anywhere() -> anyhow::Result<()> {
    let s = scratch(&["Add x", "Fix y"], None, None).await?;
    assert_eq!(s.run.status, RunStatus::Completed, "{:?}", s.run);
    let mut headers = s.headers().await?;
    headers.extend(s.pr_title.clone());
    assert_eq!(headers.len(), 4, "{headers:?}");
    for header in &headers {
        assert!(!is_typed(header), "{header}");
    }
    Ok(())
}

#[tokio::test]
async fn a_plain_hook_wanting_a_capital_lands_a_free_form_repo() -> anyhow::Result<()> {
    let hook = "#!/bin/sh\nhead -n1 \"$1\" | grep -q '^[A-Z]' || { echo 'subject must be capitalised' >&2; exit 1; }\n";
    let s = scratch(&["Add x", "Fix y"], Some(hook), None).await?;
    assert_eq!(s.run.status, RunStatus::Completed, "{:?}", s.run);
    for task in s.fx.store.list_tasks(s.plan).await? {
        assert_ne!(task.status, WorkStatus::Blocked, "{task:?}");
    }
    for header in s.headers().await? {
        assert!(header.starts_with(|c: char| c.is_uppercase()), "{header}");
    }
    Ok(())
}

#[tokio::test]
async fn a_repo_with_no_usable_history_and_no_hooks_gets_todays_messages() -> anyhow::Result<()> {
    let s = scratch(&["chore(release): 1.0.0"], None, None).await?;
    assert_eq!(s.run.status, RunStatus::Completed, "{:?}", s.run);
    let mut headers = s.headers().await?;
    headers.extend(s.pr_title.clone());
    for header in &headers {
        assert!(header.starts_with("chore: "), "{header}");
    }
    Ok(())
}

#[tokio::test]
async fn a_hook_wanting_an_unknowable_ticket_key_blocks_naming_the_hook() -> anyhow::Result<()> {
    let hook = "#!/bin/sh\ngrep -Eq '[A-Z]+-[0-9]+' \"$1\" || { echo 'a ticket key like ABC-123 is required' >&2; exit 1; }\n";
    let s = scratch(&["Add x", "Fix y"], Some(hook), None).await?;
    assert_ne!(s.run.status, RunStatus::Completed, "{:?}", s.run);
    // The first task's turn only: no fix turn, and the second task never starts.
    assert_eq!(s.agent.requests().len(), 1);
    let tasks = s.fx.store.list_tasks(s.plan).await?;
    let blocked = tasks
        .iter()
        .find(|t| t.status == WorkStatus::Blocked)
        .context("no blocked task")?;
    let summary = blocked.summary.as_deref().unwrap_or_default();
    assert!(summary.contains("commit-msg hook"), "{summary}");
    assert!(summary.contains("ticket key"), "{summary}");
    Ok(())
}
