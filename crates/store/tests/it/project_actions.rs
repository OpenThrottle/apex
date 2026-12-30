//! Project actions against a real SQLite file: the cap, name and shortcut uniqueness, reorder and
//! the cascade when a repository is deleted.

use ot_store::domain::{
    ActionShortcut, MAX_ACTIONS_PER_REPOSITORY, NewProjectAction, NewRepository, Patch,
    ProjectActionPatch, Repository, ShortcutError,
};
use ot_store::{ProjectActionRefusal, Refusal, Store, StoreError};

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

fn new(
    repository: &Repository,
    name: &str,
    shortcut: Option<&str>,
) -> anyhow::Result<NewProjectAction> {
    Ok(NewProjectAction {
        repository_id: repository.id,
        name: name.to_owned(),
        command: "cargo test".to_owned(),
        shortcut: shortcut.map(str::parse).transpose()?,
        run_on_settle: false,
        stop_on_settle: false,
        preview_url: None,
        open_preview: false,
    })
}

fn refusal(err: StoreError) -> Option<ProjectActionRefusal> {
    match err {
        StoreError::Refused(Refusal::ProjectAction(refusal)) => Some(refusal),
        _ => None,
    }
}

#[tokio::test]
async fn actions_list_in_creation_order_and_trim_the_name() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let first = store
        .create_project_action(new(&repo, "  Test ", Some("option+cmd+t"))?, &[])
        .await?;
    let second = store
        .create_project_action(new(&repo, "Lint", None)?, &[])
        .await?;
    assert_eq!(first.name, "Test");
    assert_eq!(
        first.shortcut.as_ref().map(ToString::to_string).as_deref(),
        Some("cmd+alt+t")
    );
    assert_eq!((first.sort_order, second.sort_order), (0, 1));
    assert_eq!(
        store.list_project_actions(repo.id).await?,
        vec![first, second]
    );
    Ok(())
}

#[tokio::test]
async fn blank_fields_are_invalid_and_an_unknown_repository_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let blank = store
        .create_project_action(new(&repo, "  ", None)?, &[])
        .await;
    assert!(matches!(blank, Err(StoreError::Invalid(_))));
    let mut no_command = new(&repo, "Run", None)?;
    no_command.command = " \n".to_owned();
    assert!(matches!(
        store.create_project_action(no_command, &[]).await,
        Err(StoreError::Invalid(_))
    ));
    let mut stray = new(&repo, "Run", None)?;
    stray.repository_id = ot_store::domain::RepositoryId::new_v7();
    assert!(matches!(
        store.create_project_action(stray, &[]).await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn the_fifty_first_action_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    for n in 0..MAX_ACTIONS_PER_REPOSITORY {
        store
            .create_project_action(new(&repo, &format!("action {n}"), None)?, &[])
            .await?;
    }
    let err = store
        .create_project_action(new(&repo, "one too many", None)?, &[])
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("created a 51st action"))?;
    assert_eq!(
        refusal(err),
        Some(ProjectActionRefusal::CapReached {
            max: MAX_ACTIONS_PER_REPOSITORY
        })
    );
    assert_eq!(
        store.list_project_actions(repo.id).await?.len(),
        MAX_ACTIONS_PER_REPOSITORY
    );
    // The cap is per repository, and a delete makes room.
    store
        .create_project_action(new(&other, "action 0", None)?, &[])
        .await?;
    let first = store.list_project_actions(repo.id).await?.remove(0);
    store.delete_project_action(first.id).await?;
    store
        .create_project_action(new(&repo, "one more", None)?, &[])
        .await?;
    Ok(())
}

#[tokio::test]
async fn names_are_unique_per_repository_ignoring_case() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    let test = store
        .create_project_action(new(&repo, "Test", None)?, &[])
        .await?;
    let lint = store
        .create_project_action(new(&repo, "Lint", None)?, &[])
        .await?;
    let err = store
        .create_project_action(new(&repo, " test ", None)?, &[])
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("created a duplicate"))?;
    assert_eq!(
        refusal(err),
        Some(ProjectActionRefusal::NameTaken {
            name: "test".to_owned()
        })
    );
    store
        .create_project_action(new(&other, "Test", None)?, &[])
        .await?;
    // Renaming onto another's name is refused; renaming to its own name with new case is not.
    let clash = store
        .update_project_action(
            lint.id,
            ProjectActionPatch {
                name: Some("TEST".to_owned()),
                ..Default::default()
            },
            &[],
        )
        .await;
    assert!(matches!(
        clash.err().and_then(refusal),
        Some(ProjectActionRefusal::NameTaken { .. })
    ));
    let renamed = store
        .update_project_action(
            test.id,
            ProjectActionPatch {
                name: Some("TEST".to_owned()),
                ..Default::default()
            },
            &[],
        )
        .await?;
    assert_eq!(renamed.name, "TEST");
    Ok(())
}

#[tokio::test]
async fn a_shortcut_is_used_once_per_repository() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    let test = store
        .create_project_action(new(&repo, "Test", Some("cmd+alt+t"))?, &[])
        .await?;
    let lint = store
        .create_project_action(new(&repo, "Lint", None)?, &[])
        .await?;
    let dup = store
        .create_project_action(new(&repo, "Build", Some("cmd+alt+t"))?, &[])
        .await;
    assert!(matches!(
        dup.err().and_then(refusal),
        Some(ProjectActionRefusal::ShortcutTaken { .. })
    ));
    store
        .create_project_action(new(&other, "Test", Some("cmd+alt+t"))?, &[])
        .await?;

    let take = ProjectActionPatch {
        shortcut: Patch::Set("cmd+alt+t".parse()?),
        ..Default::default()
    };
    assert!(matches!(
        store
            .update_project_action(lint.id, take.clone(), &[])
            .await
            .err()
            .and_then(refusal),
        Some(ProjectActionRefusal::ShortcutTaken { .. })
    ));
    // Setting its own shortcut again is fine, clearing frees it, and then another may take it.
    store
        .update_project_action(test.id, take.clone(), &[])
        .await?;
    let cleared = store
        .update_project_action(
            test.id,
            ProjectActionPatch {
                shortcut: Patch::Clear,
                ..Default::default()
            },
            &[],
        )
        .await?;
    assert_eq!(cleared.shortcut, None);
    let taken = store.update_project_action(lint.id, take, &[]).await?;
    assert_eq!(
        taken.shortcut.map(|s| s.to_string()).as_deref(),
        Some("cmd+alt+t")
    );
    Ok(())
}

#[tokio::test]
async fn reserved_shortcuts_never_reach_the_store() {
    for reserved in ["cmd+b", "cmd+i", "cmd+f", "cmd+k", "cmd+shift+m"] {
        assert!(
            matches!(
                reserved.parse::<ActionShortcut>(),
                Err(ShortcutError::Reserved(_))
            ),
            "{reserved}"
        );
    }
    assert!("cmd+r".parse::<ActionShortcut>().is_err());
}

#[tokio::test]
async fn update_changes_only_what_the_patch_names() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let action = store
        .create_project_action(new(&repo, "Test", Some("cmd+alt+t"))?, &[])
        .await?;
    let updated = store
        .update_project_action(
            action.id,
            ProjectActionPatch {
                command: Some("cargo nextest run".to_owned()),
                ..Default::default()
            },
            &[],
        )
        .await?;
    assert_eq!(updated.command, "cargo nextest run");
    assert_eq!(
        (&updated.name, &updated.shortcut),
        (&action.name, &action.shortcut)
    );
    assert_eq!(store.get_project_action(action.id).await?, updated);
    let blank = store
        .update_project_action(
            action.id,
            ProjectActionPatch {
                name: Some(" ".to_owned()),
                ..Default::default()
            },
            &[],
        )
        .await;
    assert!(matches!(blank, Err(StoreError::Invalid(_))));
    store.delete_project_action(action.id).await?;
    assert!(matches!(
        store.delete_project_action(action.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store
            .update_project_action(action.id, ProjectActionPatch::default(), &[])
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn reorder_follows_the_given_ids_and_keeps_the_rest() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    let a = store
        .create_project_action(new(&repo, "a", None)?, &[])
        .await?;
    let b = store
        .create_project_action(new(&repo, "b", None)?, &[])
        .await?;
    let c = store
        .create_project_action(new(&repo, "c", None)?, &[])
        .await?;
    let d = store
        .create_project_action(new(&repo, "d", None)?, &[])
        .await?;
    let stranger = store
        .create_project_action(new(&other, "x", None)?, &[])
        .await?;

    // d, then c; a repeat, another repository's action and an unknown id are skipped; a and b follow.
    let reordered = store
        .reorder_project_actions(
            repo.id,
            &[
                d.id,
                c.id,
                c.id,
                stranger.id,
                ot_store::domain::ProjectActionId::new_v7(),
            ],
        )
        .await?;
    let names: Vec<_> = reordered
        .iter()
        .map(|action| action.name.as_str())
        .collect();
    assert_eq!(names, ["d", "c", "a", "b"]);
    assert_eq!(
        reordered
            .iter()
            .map(|action| action.sort_order)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(store.list_project_actions(repo.id).await?, reordered);
    assert_eq!(store.list_project_actions(other.id).await?, vec![stranger]);
    // A new action goes last, after a delete leaves a gap.
    store.delete_project_action(c.id).await?;
    let e = store
        .create_project_action(new(&repo, "e", None)?, &[])
        .await?;
    assert_eq!(e.sort_order, 4);
    let _ = (a, b);
    Ok(())
}

#[tokio::test]
async fn deleting_a_repository_deletes_its_actions() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    let action = store
        .create_project_action(new(&repo, "Test", None)?, &[])
        .await?;
    store
        .create_project_action(new(&other, "Test", None)?, &[])
        .await?;
    store.delete_repository(repo.id).await?;
    assert!(store.list_project_actions(repo.id).await?.is_empty());
    assert!(matches!(
        store.get_project_action(action.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(store.list_project_actions(other.id).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_settle_and_preview_options_are_kept_changed_and_cleared() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let dev = NewProjectAction {
        stop_on_settle: true,
        preview_url: Some(" http://localhost:3000 ".to_owned()),
        open_preview: true,
        ..new(&repo, "Dev", None)?
    };
    let saved = store.create_project_action(dev, &[]).await?;
    assert_eq!(store.get_project_action(saved.id).await?, saved);
    assert_eq!(saved.preview_url.as_deref(), Some("http://localhost:3000"));
    assert!(!saved.run_on_settle && saved.stop_on_settle && saved.open_preview);

    let patch = ProjectActionPatch {
        run_on_settle: Some(true),
        stop_on_settle: Some(false),
        ..ProjectActionPatch::default()
    };
    let changed = store.update_project_action(saved.id, patch, &[]).await?;
    assert!(changed.run_on_settle && !changed.stop_on_settle && changed.open_preview);
    assert_eq!(changed.preview_url, saved.preview_url);

    let clear = ProjectActionPatch {
        preview_url: Patch::Clear,
        open_preview: Some(false),
        ..ProjectActionPatch::default()
    };
    let cleared = store.update_project_action(saved.id, clear, &[]).await?;
    assert_eq!((cleared.preview_url, cleared.open_preview), (None, false));
    assert!(cleared.run_on_settle);

    let bad = "file:///etc/passwd".to_owned();
    let patch = ProjectActionPatch {
        preview_url: Patch::Set(bad.clone()),
        ..ProjectActionPatch::default()
    };
    let created = NewProjectAction {
        preview_url: Some(bad),
        ..new(&repo, "Other", None)?
    };
    assert!(matches!(
        store.update_project_action(saved.id, patch, &[]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.create_project_action(created, &[]).await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_shortcut_is_unique_among_own_and_shared_actions() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let chord: ActionShortcut = "cmd+alt+d".parse()?;
    let shared = ["Dev".to_owned(), "Clean".to_owned()];
    let taken = |action: &str| ProjectActionRefusal::ShortcutTaken {
        shortcut: "cmd+alt+d".to_owned(),
        action: action.to_owned(),
    };
    store
        .set_shared_action_shortcut(repo.id, "Dev", Some(&chord), &shared)
        .await?;
    // Setting it again is no clash with itself.
    store
        .set_shared_action_shortcut(repo.id, "DEV", Some(&chord), &shared)
        .await?;

    let clash = store
        .set_shared_action_shortcut(repo.id, "Clean", Some(&chord), &shared)
        .await;
    assert_eq!(clash.err().and_then(refusal), Some(taken("Dev")));
    let clash = store
        .create_project_action(new(&repo, "Mine", Some("cmd+alt+d"))?, &shared)
        .await;
    assert_eq!(clash.err().and_then(refusal), Some(taken("Dev")));
    let mine = store
        .create_project_action(new(&repo, "Mine", None)?, &shared)
        .await?;
    let take = ProjectActionPatch {
        shortcut: Patch::Set(chord.clone()),
        ..ProjectActionPatch::default()
    };
    let clash = store
        .update_project_action(mine.id, take.clone(), &shared)
        .await;
    assert_eq!(clash.err().and_then(refusal), Some(taken("Dev")));

    // Once Dev left the file it blocks nothing, and does not get the shortcut back.
    store
        .update_project_action(mine.id, take, &shared[1..])
        .await?;
    assert_eq!(store.shared_action_states(repo.id).await?[0].shortcut, None);
    let clash = store
        .set_shared_action_shortcut(repo.id, "Dev", Some(&chord), &shared)
        .await;
    assert_eq!(clash.err().and_then(refusal), Some(taken("Mine")));

    // An own action that replaces a shared one may have its shortcut.
    let other: ActionShortcut = "cmd+alt+k".parse()?;
    store
        .set_shared_action_shortcut(repo.id, "Clean", Some(&other), &shared)
        .await?;
    store
        .create_project_action(new(&repo, "clean", Some("cmd+alt+k"))?, &shared)
        .await?;
    Ok(())
}
