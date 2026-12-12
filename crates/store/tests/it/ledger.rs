//! The work ledger against a real SQLite file: idempotent artifacts, subjects, the run link, and
//! what a settled run writes.

use ot_api::domain::{
    ArtifactKind, CheckoutKind, NewArtifact, NewCheckout, NewPlan, NewRepository, NewTask, PlanId,
    Repository, RunStatus, Task,
};
use ot_store::{Store, StoreError};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str) -> anyhow::Result<Repository> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?)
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

async fn task(store: &Store, plan_id: PlanId) -> anyhow::Result<Task> {
    Ok(store.create_task(NewTask::new(plan_id, "t")).await?)
}

fn commit(plan_id: PlanId, repo: &Repository, sha: &str) -> NewArtifact {
    NewArtifact {
        plan_id,
        task_id: None,
        run_id: None,
        kind: ArtifactKind::GitCommit,
        repository_id: repo.id,
        sha: Some(sha.to_owned()),
        pr_number: None,
        path: None,
    }
}

#[tokio::test]
async fn recording_is_idempotent_on_kind_repository_and_key() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app").await?;
    let other_repo = repository(&store, "other").await?;
    let plan_id = plan(&store).await?;

    let first = store.record_artifact(commit(plan_id, &repo, SHA)).await?;
    let again = store
        .record_artifact(commit(plan_id, &repo, &SHA.to_uppercase()))
        .await?;
    assert_eq!(again, first, "same commit, any case, is the same artifact");
    assert_eq!(
        store.list_artifacts(plan_id).await?,
        std::slice::from_ref(&first)
    );

    // A different repository, or a different key, is a different artifact.
    store
        .record_artifact(commit(plan_id, &other_repo, SHA))
        .await?;
    store
        .record_artifact(commit(plan_id, &repo, OTHER_SHA))
        .await?;
    let pr = NewArtifact {
        kind: ArtifactKind::PullRequest,
        sha: None,
        pr_number: Some(12),
        ..commit(plan_id, &repo, SHA)
    };
    let pr_first = store.record_artifact(pr.clone()).await?;
    assert_eq!(store.record_artifact(pr).await?, pr_first);
    assert_eq!(store.list_artifacts(plan_id).await?.len(), 4);
    assert_eq!(pr_first.external_key, "12");
    Ok(())
}

#[tokio::test]
async fn an_artifact_has_a_subject_per_plan_and_task_and_learns_its_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app").await?;
    let plan_a = plan(&store).await?;
    let plan_b = plan(&store).await?;
    let task_a = task(&store, plan_a).await?;

    let plan_level = store.record_artifact(commit(plan_a, &repo, SHA)).await?;
    let task_level = store
        .record_artifact(NewArtifact {
            task_id: Some(task_a.id),
            ..commit(plan_a, &repo, SHA)
        })
        .await?;
    store.record_artifact(commit(plan_b, &repo, SHA)).await?;
    assert_eq!(
        plan_level.id, task_level.id,
        "one artifact, several subjects"
    );
    assert_eq!(store.list_artifacts(plan_a).await?.len(), 2);
    assert_eq!(store.list_artifacts(plan_b).await?.len(), 1);
    assert_eq!(
        store.list_task_artifacts(task_a.id).await?,
        std::slice::from_ref(&task_level)
    );

    // The run link is filled in once, by whoever knows it first.
    let run = store
        .register_run(plan_a, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    let linked = store
        .record_artifact(NewArtifact {
            run_id: Some(run.id),
            ..commit(plan_a, &repo, SHA)
        })
        .await?;
    assert_eq!(linked.run_id, Some(run.id));
    let other_run = store
        .register_run(plan_a, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    let kept = store
        .record_artifact(NewArtifact {
            run_id: Some(other_run.id),
            ..commit(plan_a, &repo, SHA)
        })
        .await?;
    assert_eq!(kept.run_id, Some(run.id));

    // Deleting a task drops its subject but not the plan-level one.
    store.delete_task(task_a.id).await?;
    assert_eq!(store.list_task_artifacts(task_a.id).await?, []);
    assert_eq!(store.list_artifacts(plan_a).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn bad_artifacts_are_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app").await?;
    let plan_a = plan(&store).await?;
    let plan_b = plan(&store).await?;
    let task_b = task(&store, plan_b).await?;

    let invalid = |result: Result<_, StoreError>| matches!(result, Err(StoreError::Invalid(_)));
    let missing = |result: Result<_, StoreError>| matches!(result, Err(StoreError::NotFound(_)));
    assert!(invalid(
        store.record_artifact(commit(plan_a, &repo, "abc123")).await
    ));
    assert!(invalid(
        store
            .record_artifact(NewArtifact {
                pr_number: Some(3),
                ..commit(plan_a, &repo, SHA)
            })
            .await
    ));
    assert!(invalid(
        store
            .record_artifact(NewArtifact {
                kind: ArtifactKind::PullRequest,
                sha: None,
                pr_number: Some(0),
                ..commit(plan_a, &repo, SHA)
            })
            .await
    ));
    assert!(invalid(
        store
            .record_artifact(NewArtifact {
                task_id: Some(task_b.id),
                ..commit(plan_a, &repo, SHA)
            })
            .await
    ));
    assert!(missing(
        store
            .record_artifact(commit(PlanId::new_v7(), &repo, SHA))
            .await
    ));
    let ghost = Repository {
        id: ot_api::domain::RepositoryId::new_v7(),
        ..repo
    };
    assert!(missing(
        store.record_artifact(commit(plan_a, &ghost, SHA)).await
    ));
    Ok(())
}

#[tokio::test]
async fn settling_writes_the_commit_and_pull_request_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app").await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let plan_id = plan(&store).await?;
    let run = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    store.set_run_checkout(run.id, "/w/app/.wt/feat").await?;

    let done = store
        .settle_run(run.id, RunStatus::Completed, Some(SHA), Some(7), None, None)
        .await?;
    assert_eq!(done.status, RunStatus::Completed);
    let artifacts = store.list_artifacts(plan_id).await?;
    let kinds: Vec<_> = artifacts.iter().map(|a| (a.kind, a.run_id)).collect();
    assert_eq!(
        kinds.len(),
        2,
        "one commit and one pull request: {artifacts:?}"
    );
    assert!(kinds.contains(&(ArtifactKind::GitCommit, Some(run.id))));
    assert!(kinds.contains(&(ArtifactKind::PullRequest, Some(run.id))));
    assert!(artifacts.iter().all(|a| a.repository_id == repo.id));
    assert_eq!(
        store.pull_request_run(repo.id, 7, plan_id).await?,
        Some(run.id)
    );

    // A second settle changes nothing, and neither does recording by hand.
    store
        .settle_run(run.id, RunStatus::Completed, Some(SHA), Some(7), None, None)
        .await?;
    store.record_artifact(commit(plan_id, &repo, SHA)).await?;
    assert_eq!(store.list_artifacts(plan_id).await?.len(), 2);
    Ok(())
}

/// A `FAILED` run that opened a pull request shipped it, whatever it failed on: the ledger records
/// its commit and pull request (a loop run's reported block, or a run settled `FAILED` by hand
/// with its PR), so a squash of that pull request merging is attributed to the run. A `FAILED`
/// run with a head but no pull request shipped nothing and records nothing (see below).
#[tokio::test]
async fn a_failed_settle_with_a_pull_request_records_what_it_shipped() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app").await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let plan_id = plan(&store).await?;
    let run = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    store.set_run_checkout(run.id, "/w/app/.wt/feat").await?;

    let failed = store
        .settle_run(
            run.id,
            RunStatus::Failed,
            Some(SHA),
            Some(9),
            None,
            Some("checks failed"),
        )
        .await?;
    assert_eq!(failed.status, RunStatus::Failed);
    let kinds: Vec<_> = store
        .list_artifacts(plan_id)
        .await?
        .iter()
        .map(|a| (a.kind, a.run_id))
        .collect();
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    assert!(kinds.contains(&(ArtifactKind::GitCommit, Some(run.id))));
    assert!(kinds.contains(&(ArtifactKind::PullRequest, Some(run.id))));
    assert_eq!(
        store.pull_request_run(repo.id, 9, plan_id).await?,
        Some(run.id)
    );
    Ok(())
}

#[tokio::test]
async fn settling_without_a_repository_still_settles_and_records_nothing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan_id = plan(&store).await?;
    let run = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    // A folder no registered checkout contains.
    store.set_run_checkout(run.id, "/nowhere").await?;
    let done = store
        .settle_run(run.id, RunStatus::Completed, Some(SHA), Some(7), None, None)
        .await?;
    assert_eq!(done.status, RunStatus::Completed);
    assert_eq!(done.head_sha.as_deref(), Some(SHA));
    assert_eq!(store.list_artifacts(plan_id).await?, []);

    // A run that did not complete writes nothing either, even inside a repository.
    let repo = repository(&store, "app").await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let failed = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    store.set_run_checkout(failed.id, "/w/app").await?;
    store
        .settle_run(
            failed.id,
            RunStatus::Failed,
            Some(SHA),
            None,
            None,
            Some("boom"),
        )
        .await?;
    assert_eq!(store.list_artifacts(plan_id).await?, []);
    Ok(())
}
