//! A project's folders against a real SQLite file: the 128 caps, what removing a folder unlinks,
//! and a checkout's `missing_since`.

use ot_store::domain::{
    CheckoutKind, NewCheckout, NewProject, NewRepository, PROJECT_FOLDER_CAP,
    PROJECT_REPOSITORY_CAP, Project, ProjectFolderKind, Repository, UnixMillis,
};
use ot_store::{Refusal, Store, StoreError};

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

async fn project(store: &Store, name: &str) -> anyhow::Result<Project> {
    Ok(store
        .create_project(NewProject {
            name: name.to_owned(),
            ..NewProject::default()
        })
        .await?
        .project)
}

fn refused<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<Refusal> {
    match result {
        Err(StoreError::Refused(refusal)) => Ok(refusal),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn folders_list_in_order_and_adding_a_path_twice_returns_the_same_folder()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    let code = store
        .add_project_folder(project.id, "/Users/me/code/", ProjectFolderKind::Root)
        .await?;
    assert_eq!(code.path, "/Users/me/code");
    let again = store
        .add_project_folder(project.id, "/Users/me/code", ProjectFolderKind::External)
        .await?;
    assert_eq!(again, code);
    let lone = store
        .add_project_folder(project.id, "/Users/me/lone", ProjectFolderKind::External)
        .await?;
    assert_eq!(
        store.list_project_folders(project.id).await?,
        vec![code, lone]
    );
    assert!(
        store
            .add_project_folder(project.id, "relative", ProjectFolderKind::Root)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn the_129th_folder_is_refused_and_the_cap_is_per_project() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    let other = project_named(&store, "Other").await?;
    for n in 0..PROJECT_FOLDER_CAP {
        store
            .add_project_folder(project.id, &format!("/f/{n}"), ProjectFolderKind::Root)
            .await?;
    }
    let refusal = refused(
        store
            .add_project_folder(project.id, "/f/extra", ProjectFolderKind::Root)
            .await,
    )?;
    assert_eq!(
        refusal,
        Refusal::ProjectFolderCap {
            max: PROJECT_FOLDER_CAP
        }
    );
    assert_eq!(
        store.list_project_folders(project.id).await?.len(),
        PROJECT_FOLDER_CAP
    );
    // A path that is already there is not a new folder, and another project has its own room.
    store
        .add_project_folder(project.id, "/f/0", ProjectFolderKind::Root)
        .await?;
    store
        .add_project_folder(other.id, "/f/extra", ProjectFolderKind::Root)
        .await?;
    Ok(())
}

async fn project_named(store: &Store, name: &str) -> anyhow::Result<Project> {
    project(store, name).await
}

#[tokio::test]
async fn the_129th_repository_is_refused_by_hand_and_through_a_folder() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    let folder = store
        .add_project_folder(project.id, "/code", ProjectFolderKind::Root)
        .await?;
    let mut repositories = Vec::new();
    for n in 0..=PROJECT_REPOSITORY_CAP {
        repositories.push(repository(&store, &format!("r{n}")).await?);
    }
    for (n, repository) in repositories[..PROJECT_REPOSITORY_CAP].iter().enumerate() {
        if n % 2 == 0 {
            store.link_repository(project.id, repository.id).await?;
        } else {
            store
                .link_repository_via_folder(folder.id, repository.id)
                .await?;
        }
    }
    let last = &repositories[PROJECT_REPOSITORY_CAP];
    let cap = Refusal::ProjectRepositoryCap {
        max: PROJECT_REPOSITORY_CAP,
    };
    assert_eq!(
        refused(store.link_repository(project.id, last.id).await)?,
        cap
    );
    assert_eq!(
        refused(store.link_repository_via_folder(folder.id, last.id).await)?,
        cap
    );
    let summary = store
        .get_project(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), PROJECT_REPOSITORY_CAP);
    // Linking one that is already there is not a new link.
    store
        .link_repository(project.id, repositories[1].id)
        .await?;
    Ok(())
}

#[tokio::test]
async fn removing_a_folder_unlinks_only_the_repositories_nothing_else_holds() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    let first = store
        .add_project_folder(project.id, "/one", ProjectFolderKind::Root)
        .await?;
    let second = store
        .add_project_folder(project.id, "/two", ProjectFolderKind::Root)
        .await?;
    let only = repository(&store, "only-first").await?;
    let shared = repository(&store, "both-folders").await?;
    let manual = repository(&store, "also-manual").await?;
    let unrelated = repository(&store, "manual-only").await?;
    for repo in [&only, &shared, &manual] {
        store.link_repository_via_folder(first.id, repo.id).await?;
    }
    store
        .link_repository_via_folder(second.id, shared.id)
        .await?;
    // A manual link made after the folder's, and one made before it.
    store.link_repository(project.id, manual.id).await?;
    store.link_repository(project.id, unrelated.id).await?;

    let summary = store.remove_project_folder(project.id, first.id).await?;
    let mut kept = summary.repository_ids.clone();
    kept.sort();
    let mut expected = vec![shared.id, manual.id, unrelated.id];
    expected.sort();
    assert_eq!(kept, expected);
    assert_eq!(
        store
            .list_project_folders(project.id)
            .await?
            .iter()
            .map(|f| f.id)
            .collect::<Vec<_>>(),
        vec![second.id]
    );

    // The second folder was the last holder of `shared`.
    let summary = store.remove_project_folder(project.id, second.id).await?;
    let mut kept = summary.repository_ids;
    kept.sort();
    let mut expected = vec![manual.id, unrelated.id];
    expected.sort();
    assert_eq!(kept, expected);

    // A folder of another project is not this project's to remove.
    let other = project_named(&store, "Other").await?;
    let theirs = store
        .add_project_folder(other.id, "/theirs", ProjectFolderKind::Root)
        .await?;
    assert!(matches!(
        store.remove_project_folder(project.id, theirs.id).await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_repository_a_plan_runs_in_keeps_the_folder_from_being_removed() -> anyhow::Result<()> {
    use ot_store::domain::NewPlan;
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    let folder = store
        .add_project_folder(project.id, "/one", ProjectFolderKind::Root)
        .await?;
    let repo = repository(&store, "busy").await?;
    store.link_repository_via_folder(folder.id, repo.id).await?;
    store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            project_id: Some(project.id),
            repository_id: Some(repo.id.to_string()),
            ..NewPlan::default()
        })
        .await?;
    assert!(matches!(
        refused(store.remove_project_folder(project.id, folder.id).await)?,
        Refusal::RepositoryInUse { plans: 1, .. }
    ));
    assert_eq!(store.list_project_folders(project.id).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn deleting_a_project_takes_its_folders_with_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let project = project(&store, "Apex").await?;
    store
        .add_project_folder(project.id, "/one", ProjectFolderKind::Root)
        .await?;
    store.delete_project(project.id).await?;
    assert!(matches!(
        store.list_project_folders(project.id).await,
        Err(StoreError::NotFound("project"))
    ));
    Ok(())
}

#[tokio::test]
async fn missing_since_is_set_kept_and_cleared() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: "/code/api".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    assert_eq!(checkout.missing_since, None);

    let marked = store
        .set_checkout_missing_since(checkout.id, Some(UnixMillis(1_000)))
        .await?;
    assert_eq!(marked.missing_since, Some(UnixMillis(1_000)));
    // Still gone later: the first time stays.
    let again = store
        .set_checkout_missing_since(checkout.id, Some(UnixMillis(9_000)))
        .await?;
    assert_eq!(again.missing_since, Some(UnixMillis(1_000)));
    assert_eq!(
        store.list_checkouts(Some(repo.id)).await?[0].missing_since,
        Some(UnixMillis(1_000))
    );

    // Registering the same path again (the folder is back) clears it.
    let back = store
        .register_checkout(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: "/code/api".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    assert_eq!(back.missing_since, None);

    store
        .set_checkout_missing_since(checkout.id, Some(UnixMillis(2_000)))
        .await?;
    let cleared = store.set_checkout_missing_since(checkout.id, None).await?;
    assert_eq!(cleared.missing_since, None);
    Ok(())
}
