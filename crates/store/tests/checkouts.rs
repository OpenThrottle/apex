//! Repositories and checkouts against a real SQLite file: path resolution, the derived `busy`, and
//! the deregister refusals, which live in SQL.

use ot_api::domain::{
    Checkout, CheckoutKind, NewCheckout, NewPlan, NewRepository, PlanId, Repository, RunStatus,
};
use ot_store::{Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str, remote: Option<&str>) -> anyhow::Result<Repository> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?)
}

async fn checkout(
    store: &Store,
    repository: &Repository,
    kind: CheckoutKind,
    path: &str,
) -> anyhow::Result<Checkout> {
    Ok(store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind,
            path: path.to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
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

fn is_invalid<T: std::fmt::Debug>(result: &Result<T, StoreError>, needle: &str) -> bool {
    matches!(result, Err(StoreError::Invalid(why)) if why.contains(needle))
}

#[tokio::test]
async fn a_path_resolves_to_the_longest_checkout_that_contains_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", Some("git@github.com:org/app.git")).await?;
    let other = repository(&store, "other", None).await?;
    let primary = checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    // A worktree nested inside the primary, a sibling whose name merely starts the same way, and
    // a worktree nested inside that worktree.
    let nested = checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat/").await?;
    let sibling = checkout(&store, &other, CheckoutKind::Primary, "/w/app-feat").await?;
    let deep = checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat/sub").await?;
    assert_eq!(nested.path, "/w/app/.wt/feat", "stored normalized");
    assert_eq!(nested.display_name, "feat", "defaults to the last folder");

    let resolve = |path: &'static str| {
        let store = store.clone();
        async move { store.resolve_checkout(path).await }
    };
    let id_of = |found: Option<ot_api::domain::ResolvedCheckout>| found.map(|r| r.checkout.id);
    assert_eq!(id_of(resolve("/w/app").await?), Some(primary.id));
    assert_eq!(id_of(resolve("/w/app/src/lib.rs").await?), Some(primary.id));
    assert_eq!(id_of(resolve("/w/app/.wt/feat").await?), Some(nested.id));
    assert_eq!(
        id_of(resolve("/w/app/.wt/feat/src").await?),
        Some(nested.id)
    );
    assert_eq!(
        id_of(resolve("/w/app/.wt/feat/sub/x").await?),
        Some(deep.id)
    );
    assert_eq!(
        id_of(resolve("/w/app/.wt/feature").await?),
        Some(primary.id)
    );
    assert_eq!(id_of(resolve("/w/app-feat/x").await?), Some(sibling.id));
    assert_eq!(
        id_of(resolve("/w/app/../app/./src").await?),
        Some(primary.id)
    );
    assert_eq!(id_of(resolve("/w/ap").await?), None);
    assert_eq!(id_of(resolve("/elsewhere").await?), None);

    let found = resolve("/w/app/.wt/feat/x")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no match"))?;
    assert_eq!(found.repository.id, repo.id);
    assert_eq!(
        found.repository.remote_url.as_deref(),
        Some("https://github.com/org/app")
    );
    assert!(is_invalid(
        &store.resolve_checkout("relative/x").await,
        "absolute"
    ));
    Ok(())
}

#[tokio::test]
async fn registering_is_idempotent_by_remote_and_by_path() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let a = repository(&store, "app", Some("git@github.com:org/app.git")).await?;
    let b = repository(&store, "renamed", Some("https://GitHub.com/org/app")).await?;
    assert_eq!(b.id, a.id, "one remote is one repository");
    assert_eq!(store.list_repositories(false).await?.len(), 1);
    let local_one = repository(&store, "scratch", None).await?;
    let local_two = repository(&store, "scratch", None).await?;
    assert_ne!(local_one.id, local_two.id, "no remote, no identity");
    assert!(
        store
            .register_repository(NewRepository {
                name: "bad".to_owned(),
                remote_url: Some("not a remote".to_owned()),
                ..NewRepository::default()
            })
            .await
            .is_err()
    );

    let first = checkout(&store, &a, CheckoutKind::Primary, "/w/app").await?;
    let again = store
        .register_checkout(NewCheckout {
            repository_id: a.id,
            kind: CheckoutKind::Primary,
            path: "/w/app/".to_owned(),
            branch: Some("main".to_owned()),
            display_name: Some("App".to_owned()),
            foreign_skill_injection_enabled: true,
            managed: false,
        })
        .await?;
    assert_eq!(again.id, first.id);
    assert_eq!(again.branch.as_deref(), Some("main"));
    assert_eq!(again.display_name, "App");
    assert!(again.foreign_skill_injection_enabled);
    assert_eq!(store.list_checkouts(None).await?.len(), 1);

    let stolen = store
        .register_checkout(NewCheckout {
            repository_id: local_one.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await;
    assert!(is_invalid(&stolen, "another repository"), "{stolen:?}");
    let ghost = store
        .register_checkout(NewCheckout {
            repository_id: ot_api::domain::RepositoryId::new_v7(),
            kind: CheckoutKind::Primary,
            path: "/w/ghost".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await;
    assert!(
        matches!(ghost, Err(StoreError::NotFound("repository"))),
        "{ghost:?}"
    );
    assert_eq!(store.list_checkouts(Some(local_one.id)).await?, []);
    Ok(())
}

#[tokio::test]
async fn a_checkout_is_busy_exactly_while_an_unsettled_run_works_in_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let wt = checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat").await?;
    assert!(!wt.busy);

    let plan = plan(&store).await?;
    let run = store
        .register_run(
            plan,
            "claude".to_owned(),
            "opus".to_owned(),
            "feat".to_owned(),
        )
        .await?;
    // A subfolder of the worktree links the run to the worktree, not to the primary.
    let run = store
        .set_run_checkout(run.id, "/w/app/.wt/feat/crates/x")
        .await?;
    assert_eq!(run.checkout_id, Some(wt.id));
    assert_eq!(run.checkout.as_deref(), Some("/w/app/.wt/feat/crates/x"));
    let busy: Vec<_> = store
        .list_checkouts(None)
        .await?
        .into_iter()
        .map(|c| (c.path, c.busy))
        .collect();
    assert_eq!(
        busy,
        [
            ("/w/app".to_owned(), false),
            ("/w/app/.wt/feat".to_owned(), true)
        ]
    );

    store
        .settle_run(run.id, RunStatus::Completed, None, None, None)
        .await?;
    assert!(store.list_checkouts(None).await?.iter().all(|c| !c.busy));

    // A run whose folder was recorded before the checkout was registered is matched by path.
    let early = store
        .register_run(plan, "claude".to_owned(), "opus".to_owned(), "x".to_owned())
        .await?;
    let early = store.set_run_checkout(early.id, "/w/late").await?;
    assert_eq!(early.checkout_id, None, "nothing registered there yet");
    let late = checkout(&store, &repo, CheckoutKind::Worktree, "/w/late").await?;
    assert!(late.busy, "matched by path");
    store
        .settle_run(early.id, RunStatus::Cancelled, None, None, None)
        .await?;
    assert!(
        !store
            .resolve_checkout("/w/late")
            .await?
            .is_some_and(|r| r.checkout.busy)
    );

    // Moving a run to a folder no checkout contains drops the link.
    let moved = store.set_run_checkout(run.id, "/nowhere").await?;
    assert_eq!(
        (moved.checkout_id, moved.checkout.as_deref()),
        (None, Some("/nowhere"))
    );
    Ok(())
}

#[tokio::test]
async fn deregistering_refuses_primary_and_busy_checkouts() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let wt = checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat").await?;
    let plan = plan(&store).await?;
    let run = store
        .register_run(
            plan,
            "claude".to_owned(),
            "opus".to_owned(),
            "feat".to_owned(),
        )
        .await?;
    store.set_run_checkout(run.id, "/w/app/.wt/feat").await?;

    let primary = store.deregister_checkout("/w/app").await;
    assert!(is_invalid(&primary, "primary"), "{primary:?}");
    let busy = store.deregister_checkout("/w/app/.wt/feat/").await;
    assert!(is_invalid(&busy, "SKIPPED_ACTIVE_RUN"), "{busy:?}");
    assert_eq!(
        store.list_checkouts(None).await?.len(),
        2,
        "nothing was removed"
    );
    let ghost = store.deregister_checkout("/w/ghost").await;
    assert!(
        matches!(ghost, Err(StoreError::NotFound("checkout"))),
        "{ghost:?}"
    );

    store
        .settle_run(run.id, RunStatus::Failed, None, None, Some("boom"))
        .await?;
    let removed = store.deregister_checkout("/w/app/.wt/feat").await?;
    assert_eq!(removed.id, wt.id);
    assert_eq!(store.list_checkouts(None).await?.len(), 1);
    assert_eq!(
        store
            .resolve_checkout("/w/app/.wt/feat")
            .await?
            .map(|r| r.checkout.path),
        Some("/w/app".to_owned())
    );
    // The settled run keeps its path and loses the link.
    let kept = store
        .get_run(run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(
        (kept.checkout_id, kept.checkout.as_deref()),
        (None, Some("/w/app/.wt/feat"))
    );
    Ok(())
}

#[tokio::test]
async fn run_skills_are_recorded_once_per_slug_and_need_a_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let run = store
        .register_run(plan, "claude".to_owned(), "opus".to_owned(), "b".to_owned())
        .await?;
    assert_eq!(store.run_skills(run.id).await?, []);
    let slugs = |names: &[&str]| names.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    store
        .record_run_skills(run.id, &slugs(&["b", "a"]), "plan")
        .await?;
    let all = store
        .record_run_skills(run.id, &slugs(&["b", "c"]), "repository")
        .await?;
    let pairs: Vec<_> = all
        .iter()
        .map(|s| (s.skill_slug.as_str(), s.source.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [("a", "plan"), ("b", "repository"), ("c", "repository")]
    );
    let ghost = ot_api::domain::RunId::new_v7();
    assert!(matches!(
        store.run_skills(ghost).await,
        Err(StoreError::NotFound("run"))
    ));
    assert!(matches!(
        store.record_run_skills(ghost, &slugs(&["a"]), "plan").await,
        Err(StoreError::NotFound("run"))
    ));
    assert!(matches!(
        store.record_run_skills(ghost, &[], "plan").await,
        Err(StoreError::NotFound("run"))
    ));
    Ok(())
}
