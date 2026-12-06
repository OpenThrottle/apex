//! The footer harvest over a real temporary git repository.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use ot_loop::{ForgeRegistry, HarvestRunner, LEDGER_HARVEST, LedgerHarvests};
use ot_store::Store;
use ot_store::domain::{
    ArtifactKind, CheckoutKind, NewCheckout, NewPlan, NewRepository, NewTask, PlanId, Repository,
    RunStatus, SettingKey, SettingsScope,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

const HEAD_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const UNKNOWN_PLAN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const UNKNOWN_TASK: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

/// Run git in `dir`, committing as a fixed identity with no signing.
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

/// Commit with `message`; returns the new commit's sha.
fn commit(dir: &Path, message: &str) -> anyhow::Result<String> {
    git(dir, &["commit", "--allow-empty", "-m", message])?;
    git(dir, &["rev-parse", "HEAD"])
}

struct Fixture {
    _db: tempfile::TempDir,
    repo_dir: tempfile::TempDir,
    store: Store,
    repository: Repository,
}

async fn fixture() -> anyhow::Result<Fixture> {
    fixture_with(None).await
}

fn runner(store: &Store) -> HarvestRunner {
    HarvestRunner::new(
        store.clone(),
        Arc::new(ForgeRegistry::fake(store.clone(), None)),
    )
}

async fn fixture_with(remote_url: Option<&str>) -> anyhow::Result<Fixture> {
    let db = tempfile::tempdir()?;
    let repo_dir = tempfile::tempdir()?;
    git(repo_dir.path(), &["init", "-b", "main"])?;
    let store = Store::open(&db.path().join("otd.db")).await?;
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: remote_url.map(str::to_owned),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: repo_dir.path().to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(Fixture {
        _db: db,
        repo_dir,
        store,
        repository,
    })
}

async fn plan(store: &Store) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id)
}

#[tokio::test]
async fn footers_are_harvested_unknown_ids_skipped_and_the_cursor_advances() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let dir = fx.repo_dir.path();
    let plan_id = plan(&fx.store).await?;
    let other_plan = plan(&fx.store).await?;
    let task = fx.store.create_task(NewTask::new(plan_id, "t")).await?;
    let runner = runner(&fx.store);
    let cancel = CancellationToken::new();

    commit(dir, "chore: no footers")?;
    let tagged = commit(
        dir,
        &format!(
            "feat: tagged\n\nbody text\n\nPlan-Id: {plan_id}\nTask-Id: {}\nPlan-Id: {UNKNOWN_PLAN}\n\
             Task-Id: {UNKNOWN_TASK}\nPlan-Id: {other_plan}",
            task.id
        ),
    )?;

    let first = runner.harvest(fx.repository.id, &cancel).await?;
    assert_eq!((first.commits, first.recorded, first.skipped), (2, 2, 2));
    let artifacts = fx.store.list_artifacts(plan_id).await?;
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].kind, ArtifactKind::GitCommit);
    assert_eq!(artifacts[0].sha.as_deref(), Some(tagged.as_str()));
    assert_eq!(artifacts[0].task_id, Some(task.id));
    assert_eq!(artifacts[0].run_id, None);
    // The second named plan gets a plan-level subject on the same artifact.
    let other = fx.store.list_artifacts(other_plan).await?;
    assert_eq!(other.len(), 1);
    assert_eq!((other[0].id, other[0].task_id), (artifacts[0].id, None));
    assert_eq!(fx.store.list_task_artifacts(task.id).await?.len(), 1);
    assert_eq!(
        fx.store.harvest_cursor(fx.repository.id).await?.as_deref(),
        Some(tagged.as_str())
    );

    // Nothing new: nothing read, nothing recorded.
    let second = runner.harvest(fx.repository.id, &cancel).await?;
    assert_eq!((second.commits, second.recorded, second.skipped), (0, 0, 0));

    // Only what came after the cursor is read.
    let later = commit(dir, &format!("fix: later\n\nPlan-Id: {plan_id}"))?;
    let third = runner.harvest(fx.repository.id, &cancel).await?;
    assert_eq!((third.commits, third.recorded), (1, 1));
    assert_eq!(fx.store.list_artifacts(plan_id).await?.len(), 2);
    assert_eq!(
        fx.store.harvest_cursor(fx.repository.id).await?.as_deref(),
        Some(later.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_squash_commit_links_to_the_run_that_opened_its_pull_request() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let dir = fx.repo_dir.path();
    let plan_id = plan(&fx.store).await?;
    let runner = runner(&fx.store);
    let cancel = CancellationToken::new();

    let run = fx
        .store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    fx.store
        .set_run_checkout(run.id, &dir.to_string_lossy())
        .await?;
    fx.store
        .settle_run(
            run.id,
            RunStatus::Completed,
            Some(HEAD_SHA),
            Some(9),
            None,
            None,
        )
        .await?;

    let wrong_pr = commit(dir, &format!("feat: other (#10)\n\nPlan-Id: {plan_id}"))?;
    let squash = commit(dir, &format!("feat: shipped (#9)\n\nPlan-Id: {plan_id}"))?;
    let no_number = commit(dir, &format!("feat: direct push\n\nPlan-Id: {plan_id}"))?;
    let report = runner.harvest(fx.repository.id, &cancel).await?;
    assert_eq!((report.commits, report.recorded), (3, 3));

    let linked = |sha: &str, artifacts: &[ot_store::domain::WorkArtifact]| {
        artifacts
            .iter()
            .find(|a| a.sha.as_deref() == Some(sha))
            .map(|a| a.run_id)
    };
    let artifacts = fx.store.list_artifacts(plan_id).await?;
    assert_eq!(linked(&squash, &artifacts), Some(Some(run.id)));
    assert_eq!(linked(&wrong_pr, &artifacts), Some(None));
    assert_eq!(linked(&no_number, &artifacts), Some(None));
    // The run's own settle artifacts are there too: head commit and pull request.
    assert_eq!(artifacts.len(), 5);
    Ok(())
}

#[tokio::test]
async fn the_job_runs_the_harvest_and_a_repository_without_a_primary_checkout_is_skipped()
-> anyhow::Result<()> {
    use ot_jobs::{Handler, Jobs};

    let fx = fixture().await?;
    let plan_id = plan(&fx.store).await?;
    commit(
        fx.repo_dir.path(),
        &format!("feat: x\n\nPlan-Id: {plan_id}"),
    )?;
    let jobs = Jobs::new(fx.store.pool().clone(), std::time::Duration::from_secs(30));
    let harvests = LedgerHarvests::new(fx.store.clone(), jobs);
    let runner = runner(&fx.store);

    let bare = fx
        .store
        .register_repository(NewRepository {
            name: "bare".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    assert_eq!(harvests.enqueue_all().await?, 2);
    let job = harvests.enqueue(fx.repository.id).await?;
    assert_eq!(job.kind, LEDGER_HARVEST);
    runner.handle(job, CancellationToken::new()).await?;
    assert_eq!(fx.store.list_artifacts(plan_id).await?.len(), 1);

    let nothing = runner.harvest(bare.id, &CancellationToken::new()).await?;
    assert_eq!(nothing.commits, 0);
    assert!(
        harvests
            .enqueue(ot_store::domain::RepositoryId::new_v7())
            .await
            .is_err()
    );
    Ok(())
}

/// A plan with a settled run that opened pull request 12, in the fixture's repository.
async fn plan_with_run_for_pr_12(
    fx: &Fixture,
) -> anyhow::Result<(PlanId, ot_store::domain::RunId)> {
    let plan_id = plan(&fx.store).await?;
    let run = fx
        .store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    fx.store
        .set_run_checkout(run.id, &fx.repo_dir.path().to_string_lossy())
        .await?;
    fx.store
        .settle_run(
            run.id,
            RunStatus::Completed,
            Some(HEAD_SHA),
            Some(12),
            None,
            None,
        )
        .await?;
    Ok((plan_id, run.id))
}

fn run_of(
    artifacts: &[ot_store::domain::WorkArtifact],
    sha: &str,
) -> Option<Option<ot_store::domain::RunId>> {
    artifacts
        .iter()
        .find(|a| a.sha.as_deref() == Some(sha))
        .map(|a| a.run_id)
}

#[tokio::test]
async fn each_forges_squash_form_attributes_its_pull_request_and_no_other_does()
-> anyhow::Result<()> {
    // (remote, a squash message in that forge's form, a message in another forge's form)
    let cases = [
        (
            "https://github.com/acme/app.git",
            "feat: x (#12)",
            "Merged PR 12: feat x",
        ),
        (
            "https://gitlab.com/g/p.git",
            "feat: x\n\nSee merge request g/p!12",
            "feat: x (#12)",
        ),
        (
            "https://gitlab.com/g/p.git",
            "feat: x (!12)",
            "Merged in feat/x (pull request #12)",
        ),
        (
            "https://codeberg.org/acme/app.git",
            "feat: x (#12)",
            "feat: x (!12)",
        ),
        (
            "https://bitbucket.org/acme/app.git",
            "Merged in feat/x (pull request #12)",
            "feat: x (#12)",
        ),
        (
            "https://dev.azure.com/org/proj/_git/app",
            "Merged PR 12: feat x",
            "feat: x (#12)",
        ),
    ];
    for (remote, matching, mismatched) in cases {
        let fx = fixture_with(Some(remote)).await?;
        let (plan_id, run_id) = plan_with_run_for_pr_12(&fx).await?;
        let dir = fx.repo_dir.path();
        let footer = format!("\n\nPlan-Id: {plan_id}");
        let good = commit(
            dir,
            &format!("{}{footer}", matching.replace("\n\n", "\n\nbody\n\n")),
        )?;
        let bad = commit(dir, &format!("{mismatched}{footer}"))?;
        let report = runner(&fx.store)
            .harvest(fx.repository.id, &CancellationToken::new())
            .await?;
        assert_eq!((report.commits, report.recorded), (2, 2), "{remote}");
        assert!(!report.forge_unresolved, "{remote}");
        let artifacts = fx.store.list_artifacts(plan_id).await?;
        assert_eq!(
            run_of(&artifacts, &good),
            Some(Some(run_id)),
            "{remote}: {matching}"
        );
        assert_eq!(
            run_of(&artifacts, &bad),
            Some(None),
            "{remote}: {mismatched}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_host_or_a_disabled_forge_harvests_footers_with_no_pull_request()
-> anyhow::Result<()> {
    for disabled in [false, true] {
        let remote = if disabled {
            "https://github.com/acme/app.git"
        } else {
            "https://git.example.com/acme/app.git"
        };
        let fx = fixture_with(Some(remote)).await?;
        if disabled {
            fx.store
                .set_setting(
                    SettingsScope::Repository(fx.repository.id),
                    SettingKey::ForgeGithubEnabled,
                    &json!(false),
                )
                .await?;
        }
        let (plan_id, _) = plan_with_run_for_pr_12(&fx).await?;
        let dir = fx.repo_dir.path();
        let first = commit(dir, &format!("feat: x (#12)\n\nPlan-Id: {plan_id}"))?;
        let second = commit(dir, &format!("feat: y (#12)\n\nPlan-Id: {plan_id}"))?;
        let report = runner(&fx.store)
            .harvest(fx.repository.id, &CancellationToken::new())
            .await?;
        // Both commits are recorded; the reason is reported once for the sweep, not per commit.
        assert_eq!((report.commits, report.recorded), (2, 2), "{remote}");
        assert!(report.forge_unresolved, "{remote}");
        let artifacts = fx.store.list_artifacts(plan_id).await?;
        assert_eq!(run_of(&artifacts, &first), Some(None), "{remote}");
        assert_eq!(run_of(&artifacts, &second), Some(None), "{remote}");
    }
    Ok(())
}
