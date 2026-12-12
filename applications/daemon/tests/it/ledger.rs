//! The work ledger through a real `otd`: settle writes artifacts, the manual fallback, and the
//! footer harvest over a real temporary git repository.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::domain::{
    ArtifactKind, CheckoutKind, NewCheckout, NewRepository, PlanId, Repository, RunStatus,
    WorkArtifact,
};
use ot_client::{Client, OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn commit(dir: &Path, message: &str) -> anyhow::Result<String> {
    git(dir, &["commit", "--allow-empty", "-m", message])?;
    git(dir, &["rev-parse", "HEAD"])
}

/// A repository registered with `dir` as its primary checkout.
async fn register(client: &Client, dir: &Path) -> anyhow::Result<Repository> {
    register_on(client, dir, "https://github.com/acme/app.git").await
}

/// Like [`register`], with the repository's remote (which decides its forge).
async fn register_on(client: &Client, dir: &Path, remote_url: &str) -> anyhow::Result<Repository> {
    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some(remote_url.to_owned()),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: dir.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(repo)
}

/// Poll the plan's ledger until it has `count` entries.
async fn wait_for(
    client: &Client,
    plan_id: PlanId,
    count: usize,
) -> anyhow::Result<Vec<WorkArtifact>> {
    for _ in 0..200 {
        let list = client.ledger_list(plan_id).await?;
        if list.len() >= count {
            return Ok(list);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("the ledger never reached {count} entries")
}

#[tokio::test]
async fn settling_records_the_commit_and_pull_request_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = register(&client, work.path()).await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;

    let run = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    client
        .run_set_checkout(run.id, work.path().to_string_lossy().into_owned())
        .await?;
    for _ in 0..2 {
        client
            .run_settle(
                run.id,
                RunStatus::Completed,
                Some(SHA.to_owned()),
                Some(5),
                None,
            )
            .await?;
    }
    let ledger = client.ledger_list(plan.id).await?;
    assert_eq!(ledger.len(), 2, "{ledger:?}");
    assert!(
        ledger
            .iter()
            .all(|a| a.run_id == Some(run.id) && a.task_id.is_none())
    );
    let mut kinds: Vec<_> = ledger.iter().map(|a| a.kind).collect();
    kinds.sort_by_key(|kind| kind.as_str());
    assert_eq!(kinds, [ArtifactKind::GitCommit, ArtifactKind::PullRequest]);

    // The manual fallback is idempotent against what settle wrote, and can name a task.
    let again = client
        .ledger_record_artifact(
            plan.id,
            None,
            ArtifactKind::GitCommit,
            repo.id,
            Some(SHA.to_owned()),
            None,
            None,
        )
        .await?;
    assert_eq!(client.ledger_list(plan.id).await?.len(), 2);
    assert_eq!(again.run_id, Some(run.id));
    let on_task = client
        .ledger_record_artifact(
            plan.id,
            Some(tasks[0].id),
            ArtifactKind::GitCommit,
            repo.id,
            Some(SHA.to_owned()),
            None,
            None,
        )
        .await?;
    assert_eq!(on_task.id, again.id);
    assert_eq!(client.ledger_list_for_task(tasks[0].id).await?, [on_task]);
    assert_eq!(client.ledger_list(plan.id).await?.len(), 3);

    let bad = client
        .ledger_record_artifact(
            plan.id,
            None,
            ArtifactKind::PullRequest,
            repo.id,
            Some(SHA.to_owned()),
            None,
            None,
        )
        .await;
    assert!(is_code(&bad, codes::INVALID), "{bad:?}");
    let no_plan = client
        .ledger_record_artifact(
            PlanId::new_v7(),
            None,
            ArtifactKind::PullRequest,
            repo.id,
            None,
            Some(1),
            None,
        )
        .await;
    assert!(is_code(&no_plan, codes::NOT_FOUND), "{no_plan:?}");
    let no_repo = client
        .ledger_harvest(ot_client::domain::RepositoryId::new_v7())
        .await;
    assert!(is_code(&no_repo, codes::NOT_FOUND), "{no_repo:?}");
    Ok(())
}

#[tokio::test]
async fn a_screenshot_is_copied_beside_the_database_and_read_back() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = register(&client, work.path()).await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;
    let task = tasks[0].id;
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    let source = work.path().join("rail.png");
    std::fs::write(&source, png)?;
    let shot = |task_id, path: &Path| {
        client.ledger_record_artifact(
            plan.id,
            task_id,
            ArtifactKind::Screenshot,
            repo.id,
            None,
            None,
            Some(path.to_string_lossy().into_owned()),
        )
    };

    // Only during a run of the plan: the copy goes into the run's folder.
    let idle = shot(Some(task), &source).await;
    assert!(is_code(&idle, codes::INVALID), "{idle:?}");
    let run = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    let recorded = shot(Some(task), &source).await?;
    let copy = dir
        .path()
        .join("runs")
        .join(run.id.to_string())
        .join(format!("{task}-rail.png"));
    assert_eq!(recorded.kind, ArtifactKind::Screenshot);
    assert_eq!(recorded.task_id, Some(task));
    assert_eq!(recorded.run_id, Some(run.id));
    assert_eq!(
        recorded.path.as_deref(),
        Some(copy.to_string_lossy().as_ref())
    );
    assert_eq!(std::fs::read(&copy)?, png);

    // Recording it again adds nothing, and the copy outlives the worktree's file.
    assert_eq!(shot(Some(task), &source).await?.id, recorded.id);
    std::fs::remove_file(&source)?;
    assert_eq!(
        client.ledger_list_for_task(task).await?,
        std::slice::from_ref(&recorded)
    );
    let read = client.ledger_screenshot(recorded.id).await?;
    assert_eq!(read.artifact, recorded);
    assert_eq!(read.mime, ot_client::domain::AttachmentMime::Png);
    assert_eq!(read.data.0, png);

    // Not an image, missing, relative, or without its task: refused, and nothing is copied.
    let text = work.path().join("secrets.txt");
    std::fs::write(&text, "token")?;
    for (task_id, path) in [
        (Some(task), text.as_path()),
        (Some(task), source.as_path()),
        (Some(task), Path::new("rail.png")),
        (None, copy.as_path()),
    ] {
        let refused = shot(task_id, path).await;
        assert!(is_code(&refused, codes::INVALID), "{path:?}: {refused:?}");
    }
    let copied = std::fs::read_dir(copy.parent().expect("a run folder"))?.count();
    assert_eq!(copied, 1);
    let commit = client
        .ledger_screenshot(ot_client::domain::ArtifactId::new_v7())
        .await;
    assert!(is_code(&commit, codes::NOT_FOUND), "{commit:?}");
    Ok(())
}

#[tokio::test]
async fn the_harvest_reads_footers_links_squashes_and_runs_at_startup() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    git(work.path(), &["init", "-b", "main"])?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = register(&client, work.path()).await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;

    // A settled run that opened PR 9, then the squash commit GitHub would land for it.
    let run = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    client
        .run_set_checkout(run.id, work.path().to_string_lossy().into_owned())
        .await?;
    client
        .run_settle(run.id, RunStatus::Completed, None, Some(9), None)
        .await?;
    assert_eq!(client.ledger_list(plan.id).await?.len(), 1);

    commit(work.path(), "chore: unrelated")?;
    let unknown = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let squash = commit(
        work.path(),
        &format!(
            "feat: shipped (#9)\n\n* first\n\nPlan-Id: {}\nPlan-Id: {unknown}\nTask-Id: {unknown}",
            plan.id
        ),
    )?;
    client.ledger_harvest(repo.id).await?;
    let ledger = wait_for(&client, plan.id, 2).await?;
    let found = ledger
        .iter()
        .find(|a| a.sha.as_deref() == Some(squash.as_str()))
        .ok_or_else(|| anyhow::anyhow!("the squash commit was not recorded: {ledger:?}"))?;
    assert_eq!(found.run_id, Some(run.id));
    assert_eq!(ledger.len(), 2);

    // A second harvest finds nothing new.
    client.ledger_harvest(repo.id).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(client.ledger_list(plan.id).await?.len(), 2);

    // A commit landed while the daemon was down is picked up by the startup harvest.
    otd.kill9().await?;
    let missed = commit(work.path(), &format!("fix: missed\n\nPlan-Id: {}", plan.id))?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let ledger = wait_for(&client, plan.id, 3).await?;
    assert!(
        ledger
            .iter()
            .any(|a| a.sha.as_deref() == Some(missed.as_str()))
    );
    Ok(())
}

#[tokio::test]
async fn the_harvest_reads_a_gitlab_repositorys_squash_form() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    git(work.path(), &["init", "-b", "main"])?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = register_on(&client, work.path(), "https://gitlab.com/acme/app.git").await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    let run = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    client
        .run_set_checkout(run.id, work.path().to_string_lossy().into_owned())
        .await?;
    client
        .run_settle(run.id, RunStatus::Completed, None, Some(9), None)
        .await?;

    // GitHub's `(#9)` is not GitLab's form: no pull request is attributed. GitLab's is `(!9)`.
    let github_form = commit(
        work.path(),
        &format!("feat: a (#9)\n\nPlan-Id: {}", plan.id),
    )?;
    let gitlab_form = commit(
        work.path(),
        &format!(
            "feat: b\n\nSee merge request acme/app!9\n\nPlan-Id: {}",
            plan.id
        ),
    )?;
    client.ledger_harvest(repo.id).await?;
    let ledger = wait_for(&client, plan.id, 3).await?;
    let run_of = |sha: &str| {
        ledger
            .iter()
            .find(|a| a.sha.as_deref() == Some(sha))
            .map(|a| a.run_id)
    };
    assert_eq!(run_of(&gitlab_form), Some(Some(run.id)), "{ledger:?}");
    assert_eq!(run_of(&github_form), Some(None), "{ledger:?}");
    Ok(())
}

#[tokio::test]
async fn a_failed_run_marked_recovered_takes_its_worktree_head_onto_the_ledger()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = tempfile::tempdir()?;
    git(work.path(), &["init", "-q", "-b", "main"])?;
    let head = commit(work.path(), "feat: finished by hand")?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    register(&client, work.path()).await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let run = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    client
        .run_set_checkout(run.id, work.path().to_string_lossy().into_owned())
        .await?;
    let failed = client
        .run_settle(
            run.id,
            RunStatus::Failed,
            None,
            None,
            Some("boom".to_owned()),
        )
        .await?;
    assert!(failed.changed);
    assert!(client.ledger_list(plan.id).await?.is_empty());

    // "Mark recovered" names only the pull request: the commit is the worktree's head.
    let recovered = client
        .run_settle(run.id, RunStatus::Completed, None, Some(128), None)
        .await?;
    assert!(recovered.changed);
    assert_eq!(recovered.run.status, RunStatus::Completed);
    assert_eq!(recovered.run.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(recovered.run.pr_number, Some(128));
    assert_eq!(recovered.run.settled_reason.as_deref(), Some("boom"));
    assert!(recovered.run.recovered_at.is_some());
    let mut kinds: Vec<_> = client
        .ledger_list(plan.id)
        .await?
        .iter()
        .map(|a| a.kind)
        .collect();
    kinds.sort_by_key(|kind| kind.as_str());
    assert_eq!(kinds, [ArtifactKind::GitCommit, ArtifactKind::PullRequest]);

    // Once completed, a second recovery changes nothing.
    let again = client
        .run_settle(run.id, RunStatus::Completed, None, Some(129), None)
        .await?;
    assert!(!again.changed);
    assert_eq!(again.run, recovered.run);

    // A failed run whose worktree is gone needs the commit named.
    let lost = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    client
        .run_set_checkout(
            lost.id,
            dir.path().join("gone").to_string_lossy().into_owned(),
        )
        .await?;
    client
        .run_settle(lost.id, RunStatus::Failed, None, None, None)
        .await?;
    let refused = client
        .run_settle(lost.id, RunStatus::Completed, None, Some(130), None)
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(format!("{refused:?}").contains("headSha"), "{refused:?}");
    Ok(())
}
