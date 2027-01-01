//! Repositories, checkouts and run skills through a real `otd`.

use crate::common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, RepositoryId, RunId, RunStatus};
use ot_client::{Client, OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn new_checkout(repository_id: RepositoryId, kind: CheckoutKind, path: &str) -> NewCheckout {
    NewCheckout {
        repository_id,
        kind,
        path: path.to_owned(),
        branch: None,
        display_name: None,
        foreign_skill_injection_enabled: false,
        managed: false,
    }
}

async fn app_repository(client: &Client) -> anyhow::Result<ot_client::domain::Repository> {
    Ok(client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("git@github.com:org/app.git".to_owned()),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?)
}

#[tokio::test]
async fn repositories_and_checkouts_register_resolve_and_list() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let repo = app_repository(&client).await?;
    assert_eq!(
        repo.remote_url.as_deref(),
        Some("https://github.com/org/app")
    );
    assert_eq!(repo.default_branch.as_deref(), Some("main"));
    let again = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/org/app.git".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    assert_eq!(again.id, repo.id);
    assert_eq!(client.repository_get(repo.id).await?, Some(again.clone()));
    assert_eq!(
        client.repository_list(None).await?,
        std::slice::from_ref(&again)
    );
    assert_eq!(client.repository_get(RepositoryId::new_v7()).await?, None);

    let primary = client
        .checkout_register(NewCheckout {
            branch: Some("main".to_owned()),
            display_name: Some("App".to_owned()),
            ..new_checkout(
                repo.id,
                CheckoutKind::Primary,
                ot_platform::abs!("/work/app"),
            )
        })
        .await?;
    let wt = client
        .checkout_register(new_checkout(
            repo.id,
            CheckoutKind::Worktree,
            ot_platform::abs!("/work/app/.wt/feat"),
        ))
        .await?;
    assert_eq!(
        (primary.kind, primary.busy, primary.display_name.as_str()),
        (CheckoutKind::Primary, false, "App")
    );
    assert_eq!(wt.display_name, "feat");
    assert_eq!(
        client
            .checkout_list(Some(repo.id))
            .await?
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        [primary.id, wt.id]
    );
    assert_eq!(
        client.checkout_list(Some(RepositoryId::new_v7())).await?,
        []
    );

    let nested = client
        .checkout_resolve(ot_platform::abs!("/work/app/.wt/feat/src/main.rs").to_owned())
        .await?
        .ok_or_else(|| anyhow::anyhow!("did not resolve"))?;
    assert_eq!((nested.checkout.id, nested.repository.id), (wt.id, repo.id));
    let outer = client
        .checkout_resolve(ot_platform::abs!("/work/app/README.md").to_owned())
        .await?;
    assert_eq!(outer.map(|r| r.checkout.id), Some(primary.id));
    assert_eq!(
        client
            .checkout_resolve(ot_platform::abs!("/work/other").to_owned())
            .await?,
        None
    );

    let relative = client.checkout_resolve("work/app".to_owned()).await;
    assert!(is_code(&relative, codes::INVALID), "{relative:?}");
    let root = client
        .checkout_register(new_checkout(repo.id, CheckoutKind::Worktree, "/"))
        .await;
    assert!(is_code(&root, codes::INVALID), "{root:?}");
    let no_repo = client
        .checkout_register(new_checkout(
            RepositoryId::new_v7(),
            CheckoutKind::Primary,
            ot_platform::abs!("/work/x"),
        ))
        .await;
    assert!(is_code(&no_repo, codes::NOT_FOUND), "{no_repo:?}");
    let bad_remote = client
        .repository_register(NewRepository {
            name: "x".to_owned(),
            remote_url: Some("nonsense".to_owned()),
            ..NewRepository::default()
        })
        .await;
    assert!(is_code(&bad_remote, codes::INVALID), "{bad_remote:?}");
    let nameless = client
        .repository_register(NewRepository {
            name: " ".to_owned(),
            ..NewRepository::default()
        })
        .await;
    assert!(is_code(&nameless, codes::INVALID), "{nameless:?}");
    Ok(())
}

#[tokio::test]
async fn a_run_links_to_its_checkout_which_is_busy_until_the_run_settles() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let repo = app_repository(&client).await?;
    client
        .checkout_register(new_checkout(
            repo.id,
            CheckoutKind::Primary,
            ot_platform::abs!("/work/app"),
        ))
        .await?;
    let wt = client
        .checkout_register(new_checkout(
            repo.id,
            CheckoutKind::Worktree,
            ot_platform::abs!("/work/app/.wt/feat"),
        ))
        .await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let run = client
        .run_register(
            plan.id,
            Some("opus".to_owned()),
            Some("feat".to_owned()),
            None,
        )
        .await?;
    assert_eq!(run.checkout_id, None);

    let linked = client
        .run_set_checkout(
            run.id,
            ot_platform::abs!("/work/app/.wt/feat/crates").to_owned(),
        )
        .await?;
    assert_eq!(linked.checkout_id, Some(wt.id));
    assert_eq!(
        linked.checkout.as_deref(),
        Some(ot_platform::abs!("/work/app/.wt/feat/crates"))
    );
    let busy = client
        .checkout_resolve(ot_platform::abs!("/work/app/.wt/feat").to_owned())
        .await?
        .map(|r| r.checkout.busy);
    assert_eq!(busy, Some(true));
    assert_eq!(
        client
            .checkout_list(None)
            .await?
            .iter()
            .map(|c| c.busy)
            .collect::<Vec<_>>(),
        [false, true]
    );

    // Deregistering refuses while the run is unsettled, and a primary checkout always.
    let refused = client
        .checkout_deregister(ot_platform::abs!("/work/app/.wt/feat").to_owned())
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    let message = format!("{refused:?}");
    assert!(message.contains("SKIPPED_ACTIVE_RUN"), "{message}");
    let primary = client
        .checkout_deregister(ot_platform::abs!("/work/app").to_owned())
        .await;
    assert!(is_code(&primary, codes::INVALID), "{primary:?}");
    assert!(format!("{primary:?}").contains("primary"), "{primary:?}");
    assert_eq!(client.checkout_list(None).await?.len(), 2);

    client
        .run_settle(run.id, RunStatus::Completed, None, None, None)
        .await?;
    let removed = client
        .checkout_deregister(ot_platform::abs!("/work/app/.wt/feat/").to_owned())
        .await?;
    assert_eq!((removed.id, removed.busy), (wt.id, false));
    assert_eq!(client.checkout_list(None).await?.len(), 1);
    let kept = client
        .run_get(run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(kept.checkout_id, None);
    assert_eq!(
        kept.checkout.as_deref(),
        Some(ot_platform::abs!("/work/app/.wt/feat/crates"))
    );

    let ghost = client
        .checkout_deregister(ot_platform::abs!("/work/app/.wt/feat").to_owned())
        .await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");

    // A path no checkout contains is recorded as is, unlinked.
    let elsewhere = client
        .run_set_checkout(run.id, ot_platform::abs!("/tmp/scratch").to_owned())
        .await?;
    assert_eq!(
        (elsewhere.checkout_id, elsewhere.checkout.as_deref()),
        (None, Some(ot_platform::abs!("/tmp/scratch")))
    );
    Ok(())
}

#[tokio::test]
async fn make_primary_swaps_a_clone_and_the_primary_unless_a_run_works_there() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let repo = app_repository(&client).await?;
    let primary = client
        .checkout_register(new_checkout(
            repo.id,
            CheckoutKind::Primary,
            ot_platform::abs!("/work/app"),
        ))
        .await?;
    let clone = client
        .checkout_register(new_checkout(
            repo.id,
            CheckoutKind::Clone,
            ot_platform::abs!("/work/app-2"),
        ))
        .await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let run = client
        .run_register(plan.id, Some("opus".to_owned()), None, None)
        .await?;
    client
        .run_set_checkout(run.id, ot_platform::abs!("/work/app").to_owned())
        .await?;

    // A run in the primary refuses the swap; the primary itself is no clone.
    let refused = client.checkout_make_primary(clone.id).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(
        format!("{refused:?}").contains("SKIPPED_ACTIVE_RUN"),
        "{refused:?}"
    );
    let not_a_clone = client.checkout_make_primary(primary.id).await;
    assert!(is_code(&not_a_clone, codes::INVALID), "{not_a_clone:?}");

    client
        .run_settle(run.id, RunStatus::Completed, None, None, None)
        .await?;
    let promoted = client.checkout_make_primary(clone.id).await?;
    assert_eq!(
        (promoted.id, promoted.kind),
        (clone.id, CheckoutKind::Primary)
    );
    let kinds: Vec<_> = client
        .checkout_list(Some(repo.id))
        .await?
        .into_iter()
        .map(|c| (c.path, c.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (
                ot_platform::abs!("/work/app").to_owned(),
                CheckoutKind::Clone
            ),
            (
                ot_platform::abs!("/work/app-2").to_owned(),
                CheckoutKind::Primary
            ),
        ]
    );
    let ghost = client
        .checkout_make_primary(ot_client::domain::CheckoutId::new_v7())
        .await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");
    Ok(())
}

#[tokio::test]
async fn a_run_records_and_lists_the_skills_it_injects() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    let run = client
        .run_register(plan.id, Some("opus".to_owned()), Some("b".to_owned()), None)
        .await?;
    assert_eq!(client.run_skills(run.id).await?, []);

    let slugs = |names: &[&str]| names.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let recorded = client
        .run_record_skills(run.id, slugs(&["ot-plans", "ot-loop"]), "plan".to_owned())
        .await?;
    assert_eq!(recorded.len(), 2);
    let after = client
        .run_record_skills(
            run.id,
            slugs(&["ot-plans", "ot-folders"]),
            "repository".to_owned(),
        )
        .await?;
    let pairs: Vec<_> = after
        .iter()
        .map(|s| (s.skill_slug.as_str(), s.source.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("ot-folders", "repository"),
            ("ot-loop", "plan"),
            ("ot-plans", "repository")
        ]
    );
    assert!(after.iter().all(|s| s.run_id == run.id));
    assert_eq!(client.run_skills(run.id).await?, after);

    let blank_source = client
        .run_record_skills(run.id, slugs(&["a"]), " ".to_owned())
        .await;
    assert!(is_code(&blank_source, codes::INVALID), "{blank_source:?}");
    let blank_slug = client
        .run_record_skills(run.id, slugs(&[""]), "plan".to_owned())
        .await;
    assert!(is_code(&blank_slug, codes::INVALID), "{blank_slug:?}");
    let ghost = RunId::new_v7();
    assert!(is_code(&client.run_skills(ghost).await, codes::NOT_FOUND));
    assert!(is_code(
        &client
            .run_record_skills(ghost, slugs(&["a"]), "plan".to_owned())
            .await,
        codes::NOT_FOUND
    ));
    Ok(())
}
