//! Repositories and checkouts against a real SQLite file: path resolution, the derived `busy`, and
//! the deregister refusals, which live in SQL.

use ot_api::domain::{
    Checkout, CheckoutId, CheckoutKind, NewCheckout, NewPlan, NewRepository, PlanId, Repository,
    RunId, RunStatus,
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
        .settle_run(run.id, RunStatus::Completed, None, None, None, None)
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
        .settle_run(early.id, RunStatus::Cancelled, None, None, None, None)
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
        .settle_run(run.id, RunStatus::Failed, None, None, None, Some("boom"))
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
    let ghost = RunId::new_v7();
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

const REMOTE: &str = "https://github.com/acme/app.git";

/// A folder under `dir`, made on disk when `exists`, as a registrable path.
fn folder(dir: &tempfile::TempDir, name: &str, exists: bool) -> anyhow::Result<String> {
    let path = dir.path().join(name);
    if exists {
        std::fs::create_dir_all(&path)?;
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("non-UTF-8 temp path"))
}

/// The paths of a repository's primary checkouts.
async fn primaries(store: &Store, repository: &Repository) -> anyhow::Result<Vec<String>> {
    Ok(store
        .list_checkouts(Some(repository.id))
        .await?
        .into_iter()
        .filter(|c| c.kind == CheckoutKind::Primary)
        .map(|c| c.path)
        .collect())
}

#[tokio::test]
async fn a_merge_with_one_primary_keeps_every_checkout() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let survivor = repository(&store, "app", Some(REMOTE)).await?;
    let clone_wt = folder(&dir, "clone-wt", true)?;
    checkout(&store, &survivor, CheckoutKind::Worktree, &clone_wt).await?;
    let local = repository(&store, "app", None).await?;
    let local_path = folder(&dir, "local", true)?;
    checkout(&store, &local, CheckoutKind::Primary, &local_path).await?;

    let set = store.set_repository_remote(local.id, REMOTE, None).await?;
    assert_eq!(set.repository.id, survivor.id);
    assert_eq!(set.demoted_checkout, None);
    assert_eq!(primaries(&store, &survivor).await?, [local_path]);
    assert_eq!(store.list_checkouts(Some(survivor.id)).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_merge_keeps_the_survivors_primary_when_both_are_on_disk() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let survivor = repository(&store, "app", Some(REMOTE)).await?;
    let clone = folder(&dir, "clone", true)?;
    checkout(&store, &survivor, CheckoutKind::Primary, &clone).await?;
    let local = repository(&store, "app", None).await?;
    let local_path = folder(&dir, "local", true)?;
    let moved = checkout(&store, &local, CheckoutKind::Primary, &local_path).await?;
    let local_wt = folder(&dir, "local-wt", true)?;
    checkout(&store, &local, CheckoutKind::Worktree, &local_wt).await?;
    // A run that settled in the demoted folder keeps its checkout.
    let plan = plan(&store).await?;
    let run = store
        .register_run(plan, "claude".to_owned(), "opus".to_owned(), "x".to_owned())
        .await?;
    store.set_run_checkout(run.id, &local_path).await?;
    store
        .settle_run(run.id, RunStatus::Completed, None, None, None, None)
        .await?;

    let set = store.set_repository_remote(local.id, REMOTE, None).await?;
    let demoted = set
        .demoted_checkout
        .ok_or_else(|| anyhow::anyhow!("nothing demoted"))?;
    assert_eq!(
        (demoted.id, demoted.kind, demoted.repository_id),
        (moved.id, CheckoutKind::Clone, survivor.id)
    );
    assert_eq!(primaries(&store, &survivor).await?, [clone]);
    assert_eq!(
        store.list_checkouts(Some(survivor.id)).await?.len(),
        3,
        "the demoted clone and the worktree moved over"
    );
    assert!(
        std::path::Path::new(&local_path).is_dir(),
        "folder untouched"
    );
    let kept = store
        .get_run(run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(
        (kept.checkout_id, kept.checkout.as_deref()),
        (Some(moved.id), Some(local_path.as_str()))
    );
    Ok(())
}

#[tokio::test]
async fn a_merge_keeps_the_moved_primary_when_the_survivors_folder_is_gone() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let survivor = repository(&store, "app", Some(REMOTE)).await?;
    let gone = folder(&dir, "gone", false)?;
    let stale = checkout(&store, &survivor, CheckoutKind::Primary, &gone).await?;
    let local = repository(&store, "app", None).await?;
    let local_path = folder(&dir, "local", true)?;
    checkout(&store, &local, CheckoutKind::Primary, &local_path).await?;

    let set = store.set_repository_remote(local.id, REMOTE, None).await?;
    assert_eq!(
        set.demoted_checkout.map(|c| (c.id, c.kind)),
        Some((stale.id, CheckoutKind::Clone))
    );
    assert_eq!(primaries(&store, &survivor).await?, [local_path]);
    Ok(())
}

#[tokio::test]
async fn a_merge_demotes_a_busy_primary_without_refusing() -> anyhow::Result<()> {
    let (dir, store) = store().await?;
    let survivor = repository(&store, "app", Some(REMOTE)).await?;
    let clone = folder(&dir, "clone", true)?;
    checkout(&store, &survivor, CheckoutKind::Primary, &clone).await?;
    let local = repository(&store, "app", None).await?;
    let local_path = folder(&dir, "local", true)?;
    let moved = checkout(&store, &local, CheckoutKind::Primary, &local_path).await?;
    let plan = plan(&store).await?;
    let run = store
        .register_run(plan, "claude".to_owned(), "opus".to_owned(), "x".to_owned())
        .await?;
    store.set_run_checkout(run.id, &local_path).await?;

    let set = store.set_repository_remote(local.id, REMOTE, None).await?;
    let demoted = set
        .demoted_checkout
        .ok_or_else(|| anyhow::anyhow!("nothing demoted"))?;
    assert_eq!(
        (demoted.id, demoted.kind, demoted.busy),
        (moved.id, CheckoutKind::Clone, true)
    );
    assert_eq!(primaries(&store, &survivor).await?, [clone]);
    let live = store
        .get_run(run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(
        live.checkout_id,
        Some(moved.id),
        "the live run keeps its checkout"
    );
    Ok(())
}

/// Register `path` as `repository`'s primary checkout, keeping the store's own error.
async fn primary_at(
    store: &Store,
    repository: &Repository,
    path: &str,
) -> Result<Checkout, StoreError> {
    store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await
}

#[tokio::test]
async fn a_second_primary_checkout_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    primary_at(&store, &repo, "/w/app").await?;
    checkout(&store, &repo, CheckoutKind::Worktree, "/w/app-wt").await?;

    let second = primary_at(&store, &repo, "/w/app-2").await;
    assert!(
        is_invalid(&second, "primary checkout is /w/app"),
        "{second:?}"
    );
    // A worktree turned into a primary is the same second primary.
    let promoted = primary_at(&store, &repo, "/w/app-wt").await;
    assert!(
        is_invalid(&promoted, "primary checkout is /w/app"),
        "{promoted:?}"
    );
    assert_eq!(primaries(&store, &repo).await?, ["/w/app"]);
    // Re-registering the primary itself is still an upsert.
    primary_at(&store, &repo, "/w/app").await?;
    Ok(())
}

#[tokio::test]
async fn a_second_clone_of_a_registered_remote_joins_as_a_clone() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let remote = |url: &str| NewRepository {
        name: "app".to_owned(),
        remote_url: Some(url.to_owned()),
        ..NewRepository::default()
    };
    let (repo, first) = store
        .register_folder(remote("git@github.com:org/app.git"), "/w/b-app", None)
        .await?;
    assert_eq!(first.kind, CheckoutKind::Primary);
    // A clone at a path that sorts first: lookups still find the one primary.
    let (same, clone) = store
        .register_folder(
            remote("https://github.com/org/app"),
            "/w/a-scratch",
            Some("spike".to_owned()),
        )
        .await?;
    assert_eq!(same.id, repo.id);
    assert_eq!(clone.kind, CheckoutKind::Clone);
    assert_eq!(clone.branch.as_deref(), Some("spike"));
    assert_eq!(primaries(&store, &repo).await?, ["/w/b-app"]);
    assert_eq!(
        store
            .list_checkouts(Some(repo.id))
            .await?
            .into_iter()
            .find(|c| c.kind == CheckoutKind::Primary)
            .map(|c| c.id),
        Some(first.id)
    );
    // A third clone joins the same way, and registering one again is unchanged.
    let (_, third) = store
        .register_folder(remote("https://github.com/org/app.git"), "/w/c-other", None)
        .await?;
    assert_eq!(third.kind, CheckoutKind::Clone);
    let (_, again) = store
        .register_folder(remote("https://github.com/org/app"), "/w/a-scratch", None)
        .await?;
    assert_eq!((again.id, again.kind), (clone.id, CheckoutKind::Clone));
    // A path inside the clone resolves to the clone, not the primary.
    assert_eq!(
        store
            .resolve_checkout("/w/a-scratch/src/lib.rs")
            .await?
            .map(|r| r.checkout.id),
        Some(clone.id)
    );
    // A clone is the user's own, so it can be deregistered; the primary stays.
    assert_eq!(
        store.deregister_checkout("/w/a-scratch").await?.id,
        clone.id
    );
    assert_eq!(primaries(&store, &repo).await?, ["/w/b-app"]);
    Ok(())
}

/// Every checkout of `repository` as `(path, kind)`, by path.
async fn kinds(
    store: &Store,
    repository: &Repository,
) -> anyhow::Result<Vec<(String, CheckoutKind)>> {
    Ok(store
        .list_checkouts(Some(repository.id))
        .await?
        .into_iter()
        .map(|c| (c.path, c.kind))
        .collect())
}

/// An unsettled run working in `path`.
async fn run_in(store: &Store, path: &str) -> anyhow::Result<RunId> {
    let plan = plan(store).await?;
    let run = store
        .register_run(plan, "claude".to_owned(), "opus".to_owned(), "x".to_owned())
        .await?;
    store.set_run_checkout(run.id, path).await?;
    Ok(run.id)
}

#[tokio::test]
async fn making_a_clone_the_primary_swaps_the_two() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    let old = checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let clone = checkout(&store, &repo, CheckoutKind::Clone, "/w/app-2").await?;
    checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat").await?;

    let promoted = store.make_primary_checkout(clone.id).await?;
    assert_eq!(
        (promoted.id, promoted.kind),
        (clone.id, CheckoutKind::Primary)
    );
    assert_eq!(
        kinds(&store, &repo).await?,
        [
            ("/w/app".to_owned(), CheckoutKind::Clone),
            ("/w/app-2".to_owned(), CheckoutKind::Primary),
            ("/w/app/.wt/feat".to_owned(), CheckoutKind::Worktree),
        ]
    );
    // And back again: the old primary is a clone now, so it can be promoted in turn.
    store.make_primary_checkout(old.id).await?;
    assert_eq!(primaries(&store, &repo).await?, ["/w/app"]);
    Ok(())
}

#[tokio::test]
async fn making_a_busy_clone_the_primary_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let clone = checkout(&store, &repo, CheckoutKind::Clone, "/w/app-2").await?;
    let run = run_in(&store, "/w/app-2/src").await?;

    let refused = store.make_primary_checkout(clone.id).await;
    assert!(
        is_invalid(
            &refused,
            "SKIPPED_ACTIVE_RUN: a run that has not settled is working in /w/app-2"
        ),
        "{refused:?}"
    );
    assert_eq!(primaries(&store, &repo).await?, ["/w/app"]);
    store
        .settle_run(run, RunStatus::Completed, None, None, None, None)
        .await?;
    store.make_primary_checkout(clone.id).await?;
    assert_eq!(primaries(&store, &repo).await?, ["/w/app-2"]);
    Ok(())
}

#[tokio::test]
async fn making_a_clone_the_primary_while_the_primary_is_busy_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let clone = checkout(&store, &repo, CheckoutKind::Clone, "/w/app-2").await?;
    run_in(&store, "/w/app").await?;

    let refused = store.make_primary_checkout(clone.id).await;
    assert!(
        is_invalid(
            &refused,
            "SKIPPED_ACTIVE_RUN: a run that has not settled is working in /w/app"
        ),
        "{refused:?}"
    );
    assert_eq!(
        kinds(&store, &repo).await?,
        [
            ("/w/app".to_owned(), CheckoutKind::Primary),
            ("/w/app-2".to_owned(), CheckoutKind::Clone),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn only_a_clone_can_be_made_the_primary() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    let primary = checkout(&store, &repo, CheckoutKind::Primary, "/w/app").await?;
    let wt = checkout(&store, &repo, CheckoutKind::Worktree, "/w/app/.wt/feat").await?;

    let worktree = store.make_primary_checkout(wt.id).await;
    assert!(
        is_invalid(&worktree, "is a worktree checkout"),
        "{worktree:?}"
    );
    let already = store.make_primary_checkout(primary.id).await;
    assert!(is_invalid(&already, "is a primary checkout"), "{already:?}");
    let ghost = store.make_primary_checkout(CheckoutId::new_v7()).await;
    assert!(
        matches!(ghost, Err(StoreError::NotFound("checkout"))),
        "{ghost:?}"
    );
    assert_eq!(primaries(&store, &repo).await?, ["/w/app"]);
    Ok(())
}

#[tokio::test]
async fn a_clone_of_a_repository_without_a_primary_is_just_promoted() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "app", None).await?;
    let clone = checkout(&store, &repo, CheckoutKind::Clone, "/w/app-2").await?;
    checkout(&store, &repo, CheckoutKind::Clone, "/w/app-3").await?;

    store.make_primary_checkout(clone.id).await?;
    assert_eq!(
        kinds(&store, &repo).await?,
        [
            ("/w/app-2".to_owned(), CheckoutKind::Primary),
            ("/w/app-3".to_owned(), CheckoutKind::Clone),
        ]
    );
    Ok(())
}
