//! Projects, repository lifecycle and the plan/project/repository invariant against a real SQLite
//! file (ADR-25): every rule and every cascade.

use ot_api::domain::{
    ArtifactKind, CheckoutKind, MAX_AVATAR_BYTES, NewArtifact, NewCheckout, NewPlan, NewProject,
    NewRepository, Patch, PlanDraft, PlanId, PlanPatch, Project, ProjectColor, ProjectId,
    ProjectPatch, Repository, RepositoryPatch, project_color_for,
};
use ot_store::{Change, Refusal, Store, StoreError};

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

fn new_plan(project: Option<ProjectId>, repository: Option<&Repository>) -> NewPlan {
    NewPlan {
        title: "p".to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        project_id: project,
        repository_id: repository.map(|r| r.id.to_string()),
        ..NewPlan::default()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<Refusal> {
    match result {
        Err(StoreError::Refused(refusal)) => Ok(refusal),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_new_project_gets_the_seeded_color_unless_given_one() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let made = project(&store, "  OpenThrottle Apex ").await?;
    assert_eq!(made.name, "OpenThrottle Apex");
    assert_eq!(made.color, project_color_for(&made.id.to_string()));
    assert_eq!(made.avatar_version, None);
    assert_eq!(made.abbreviation, None);
    assert_eq!(made.effective_abbreviation().as_str(), "OA");

    let pinned: ProjectColor = "#112233".parse()?;
    let custom = store
        .create_project(NewProject {
            name: "x".to_owned(),
            color: Some(pinned.clone()),
            abbreviation: Some("zz".parse()?),
            ..NewProject::default()
        })
        .await?
        .project;
    assert_eq!(custom.color, pinned);
    assert_eq!(
        custom.abbreviation.map(|a| a.to_string()),
        Some("ZZ".into())
    );

    let id = ProjectId::new_v7();
    let kept = store
        .create_project(NewProject {
            id: Some(id),
            name: "imported".to_owned(),
            ..NewProject::default()
        })
        .await?;
    assert_eq!(kept.project.id, id);
    assert_eq!(kept.project.color, project_color_for(&id.to_string()));

    let blank = store
        .create_project(NewProject {
            name: "   ".to_owned(),
            ..NewProject::default()
        })
        .await;
    assert!(matches!(blank, Err(StoreError::Invalid(_))));
    Ok(())
}

#[tokio::test]
async fn list_is_by_name_with_repository_ids_and_plan_counts() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let zed = project(&store, "zed").await?;
    let alpha = project(&store, "Alpha").await?;
    let beta = project(&store, "beta").await?;
    let (b_repo, a_repo) = (
        repository(&store, "b-repo").await?,
        repository(&store, "a-repo").await?,
    );
    store.link_repository(alpha.id, b_repo.id).await?;
    store.link_repository(alpha.id, a_repo.id).await?;
    store.link_repository(beta.id, b_repo.id).await?;
    store.create_plan(new_plan(Some(alpha.id), None)).await?;
    store
        .create_plan(new_plan(Some(alpha.id), Some(&a_repo)))
        .await?;
    store.create_plan(new_plan(None, None)).await?;

    let listed = store.list_projects(false).await?;
    let names: Vec<_> = listed.iter().map(|s| s.project.name.as_str()).collect();
    assert_eq!(names, ["Alpha", "beta", "zed"], "by name, ignoring case");
    assert_eq!(
        listed[0].repository_ids,
        [a_repo.id, b_repo.id],
        "by repository name"
    );
    assert_eq!(listed[0].plan_count, 2);
    assert_eq!(listed[1].repository_ids, [b_repo.id]);
    assert_eq!(listed[1].plan_count, 0);
    assert!(listed[2].repository_ids.is_empty());

    let one = store.get_project(alpha.id).await?.expect("alpha");
    assert_eq!(one, listed[0]);
    assert_eq!(store.get_project(ProjectId::new_v7()).await?, None);
    assert_eq!(zed.id, listed[2].project.id);
    Ok(())
}

#[tokio::test]
async fn update_patches_fields_and_unpins_the_abbreviation() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let made = project(&store, "Old Name").await?;
    let updated = store
        .update_project(
            made.id,
            ProjectPatch {
                name: Some("New Name".to_owned()),
                description: Patch::Set("about".to_owned()),
                abbreviation: Patch::Set("qq".parse()?),
                color: Some("#abcdef".parse()?),
                title_style: Patch::Set("  sentence case  ".to_owned()),
                commit_instructions: Patch::Set("  name the ticket  ".to_owned()),
            },
        )
        .await?
        .project;
    assert_eq!(updated.name, "New Name");
    assert_eq!(updated.description.as_deref(), Some("about"));
    assert_eq!(updated.effective_abbreviation().as_str(), "QQ");
    assert_eq!(updated.color.as_str(), "#ABCDEF");
    assert_eq!(updated.title_style.as_deref(), Some("sentence case"));
    assert_eq!(
        updated.commit_instructions.as_deref(),
        Some("name the ticket")
    );
    assert!(updated.updated_at >= made.updated_at);

    let cleared = store
        .update_project(
            made.id,
            ProjectPatch {
                description: Patch::Clear,
                abbreviation: Patch::Clear,
                ..ProjectPatch::default()
            },
        )
        .await?
        .project;
    assert_eq!(cleared.description, None);
    assert_eq!(cleared.abbreviation, None);
    assert_eq!(
        cleared.effective_abbreviation().as_str(),
        "NN",
        "derived again"
    );
    assert_eq!(cleared.name, "New Name", "an untouched field stays");
    assert_eq!(
        cleared.title_style.as_deref(),
        Some("sentence case"),
        "an untouched title style stays"
    );
    let cleared = store
        .update_project(
            made.id,
            ProjectPatch {
                title_style: Patch::Clear,
                ..ProjectPatch::default()
            },
        )
        .await?
        .project;
    assert_eq!(cleared.title_style, None);
    assert!(matches!(
        store
            .update_project(
                made.id,
                ProjectPatch {
                    title_style: Patch::Set("x".repeat(301)),
                    ..ProjectPatch::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));

    assert!(matches!(
        store
            .update_project(ProjectId::new_v7(), ProjectPatch::default())
            .await,
        Err(StoreError::NotFound("project"))
    ));
    assert!(matches!(
        store
            .update_project(
                made.id,
                ProjectPatch {
                    name: Some(" ".to_owned()),
                    ..ProjectPatch::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn deleting_a_project_keeps_its_plans_and_repositories() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let doomed = project(&store, "doomed").await?;
    let repo = repository(&store, "app").await?;
    store.link_repository(doomed.id, repo.id).await?;
    store.set_avatar(doomed.id, "image/png", b"png").await?;
    let plan = store
        .create_plan(new_plan(Some(doomed.id), Some(&repo)))
        .await?;

    store.delete_project(doomed.id).await?;
    assert_eq!(store.get_project(doomed.id).await?, None);
    let kept = store.get_plan(plan.id).await?.expect("the plan stays");
    assert_eq!(kept.project_id, None, "only the project link goes");
    assert_eq!(kept.repository_id, Some(repo.id.to_string()));
    assert_eq!(kept.title, plan.title);
    assert!(store.get_repository(repo.id).await?.is_some());
    assert!(matches!(
        store.get_avatar(doomed.id).await,
        Err(StoreError::NotFound("project"))
    ));
    assert!(matches!(
        store.delete_project(doomed.id).await,
        Err(StoreError::NotFound("project"))
    ));
    Ok(())
}

#[tokio::test]
async fn linking_and_unlinking_are_idempotent() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store, "p").await?;
    let repo = repository(&store, "app").await?;
    let first = store.link_repository(p.id, repo.id).await?;
    let again = store.link_repository(p.id, repo.id).await?;
    assert_eq!(first.repository_ids, [repo.id]);
    assert_eq!(again, first, "linking twice changes nothing");

    // A repository can be in several projects.
    let q = project(&store, "q").await?;
    store.link_repository(q.id, repo.id).await?;

    let gone = store.unlink_repository(p.id, repo.id).await?;
    assert!(gone.repository_ids.is_empty());
    let twice = store.unlink_repository(p.id, repo.id).await?;
    assert_eq!(twice, gone);
    assert_eq!(
        store.get_project(q.id).await?.expect("q").repository_ids,
        [repo.id],
        "the other project keeps it"
    );
    assert!(matches!(
        store
            .link_repository(p.id, ot_api::domain::RepositoryId::new_v7())
            .await,
        Err(StoreError::NotFound("repository"))
    ));
    assert!(matches!(
        store.link_repository(ProjectId::new_v7(), repo.id).await,
        Err(StoreError::NotFound("project"))
    ));
    Ok(())
}

#[tokio::test]
async fn unlinking_is_refused_while_a_plan_runs_in_the_repository() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store, "p").await?;
    let repo = repository(&store, "app").await?;
    let other = repository(&store, "other").await?;
    store.link_repository(p.id, repo.id).await?;
    store.link_repository(p.id, other.id).await?;
    let plan = store.create_plan(new_plan(Some(p.id), Some(&repo))).await?;

    let why = refused(store.unlink_repository(p.id, repo.id).await)?;
    assert_eq!(
        why,
        Refusal::RepositoryInUse {
            project_id: p.id,
            repository_id: repo.id,
            plans: 1
        }
    );
    assert_eq!(
        store
            .get_project(p.id)
            .await?
            .expect("p")
            .repository_ids
            .len(),
        2,
        "nothing was unlinked"
    );
    // A repository no plan runs in is free to go, and so is this one once the plan lets go.
    store.unlink_repository(p.id, other.id).await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                repository_id: Patch::Clear,
                ..PlanPatch::default()
            },
        )
        .await?;
    store.unlink_repository(p.id, repo.id).await?;
    Ok(())
}

#[tokio::test]
async fn avatars_are_validated_and_bump_the_version() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store, "p").await?;
    assert_eq!(store.get_avatar(p.id).await?, None);

    assert_eq!(store.set_avatar(p.id, "image/png", b"one").await?, 1);
    assert_eq!(store.set_avatar(p.id, "image/webp", b"two").await?, 2);
    let avatar = store.get_avatar(p.id).await?.expect("an avatar");
    assert_eq!(avatar.bytes, b"two");
    assert_eq!(avatar.mime.as_str(), "image/webp");
    assert_eq!(avatar.version, 2);
    assert_eq!(
        store
            .get_project(p.id)
            .await?
            .expect("p")
            .project
            .avatar_version,
        Some(2)
    );

    // Refusals leave the avatar and the version alone.
    assert_eq!(
        refused(store.set_avatar(p.id, "image/gif", b"x").await)?,
        Refusal::AvatarType("image/gif".to_owned())
    );
    assert_eq!(
        refused(store.set_avatar(p.id, "image/png", b"").await)?,
        Refusal::AvatarEmpty
    );
    let big = vec![0_u8; MAX_AVATAR_BYTES + 1];
    assert_eq!(
        refused(store.set_avatar(p.id, "image/jpeg", &big).await)?,
        Refusal::AvatarTooLarge {
            len: MAX_AVATAR_BYTES + 1,
            max: MAX_AVATAR_BYTES
        }
    );
    store
        .set_avatar(p.id, "image/jpeg", &big[..MAX_AVATAR_BYTES])
        .await?;
    assert_eq!(store.get_avatar(p.id).await?.expect("max size").version, 3);

    // Clearing leaves no version; the counter still moves, so the next image is fresh.
    store.clear_avatar(p.id).await?;
    store.clear_avatar(p.id).await?;
    assert_eq!(store.get_avatar(p.id).await?, None);
    assert_eq!(
        store
            .get_project(p.id)
            .await?
            .expect("p")
            .project
            .avatar_version,
        None
    );
    assert_eq!(store.set_avatar(p.id, "image/png", b"again").await?, 5);
    store.clear_avatar(p.id).await?;
    assert!(matches!(
        store
            .set_avatar(ProjectId::new_v7(), "image/png", b"x")
            .await,
        Err(StoreError::NotFound("project"))
    ));
    assert!(matches!(
        store.clear_avatar(ProjectId::new_v7()).await,
        Err(StoreError::NotFound("project"))
    ));
    Ok(())
}

#[tokio::test]
async fn a_plans_repository_must_belong_to_its_project() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let a = project(&store, "a").await?;
    let b = project(&store, "b").await?;
    let in_a = repository(&store, "in-a").await?;
    let in_b = repository(&store, "in-b").await?;
    store.link_repository(a.id, in_a.id).await?;
    store.link_repository(b.id, in_b.id).await?;

    // Create.
    assert_eq!(
        refused(store.create_plan(new_plan(Some(a.id), Some(&in_b))).await)?,
        Refusal::RepositoryNotInProject {
            project_id: a.id,
            repository_id: in_b.id
        }
    );
    assert!(store.list_plans().await?.is_empty(), "nothing was written");
    // Either alone is fine, and so is a matching pair.
    store.create_plan(new_plan(None, Some(&in_b))).await?;
    store.create_plan(new_plan(Some(a.id), None)).await?;
    let plan = store.create_plan(new_plan(Some(a.id), Some(&in_a))).await?;
    // A batch is all or nothing.
    let drafts = vec![
        PlanDraft {
            plan: new_plan(Some(a.id), Some(&in_a)),
            status: None,
            summary: None,
        },
        PlanDraft {
            plan: new_plan(Some(a.id), Some(&in_b)),
            status: None,
            summary: None,
        },
    ];
    let before = store.list_plans().await?.len();
    refused(store.create_plans(drafts).await)?;
    assert_eq!(store.list_plans().await?.len(), before);
    // Unknown ids are not found, not a refusal.
    assert!(matches!(
        store
            .create_plan(new_plan(Some(ProjectId::new_v7()), None))
            .await,
        Err(StoreError::NotFound("project"))
    ));
    let ghost = NewPlan {
        repository_id: Some(ProjectId::new_v7().to_string()),
        ..new_plan(None, None)
    };
    assert!(matches!(
        store.create_plan(ghost).await,
        Err(StoreError::NotFound("repository"))
    ));

    // Update: the pair is the stored values with the patch merged in.
    let move_repo = PlanPatch {
        repository_id: Patch::Set(in_b.id.to_string()),
        ..PlanPatch::default()
    };
    refused(store.update_plan(plan.id, move_repo).await)?;
    let move_project = PlanPatch {
        project_id: Patch::Set(b.id),
        ..PlanPatch::default()
    };
    refused(store.update_plan(plan.id, move_project).await)?;
    let unchanged = store.get_plan(plan.id).await?.expect("plan");
    assert_eq!(unchanged.project_id, Some(a.id));
    assert_eq!(unchanged.repository_id, Some(in_a.id.to_string()));
    // Moving both at once to a consistent pair works.
    let moved = store
        .update_plan(
            plan.id,
            PlanPatch {
                project_id: Patch::Set(b.id),
                repository_id: Patch::Set(in_b.id.to_string()),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(moved.project_id, Some(b.id));
    assert_eq!(moved.repository_id, Some(in_b.id.to_string()));
    // Clearing the project frees the repository; an unrelated edit is never blocked.
    let freed = store
        .update_plan(
            plan.id,
            PlanPatch {
                project_id: Patch::Clear,
                title: Some("renamed".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(freed.project_id, None);
    assert_eq!(freed.title, "renamed");
    assert!(matches!(
        store
            .update_plan(
                PlanId::new_v7(),
                PlanPatch {
                    project_id: Patch::Set(a.id),
                    ..PlanPatch::default()
                }
            )
            .await,
        Err(StoreError::NotFound("plan"))
    ));
    Ok(())
}

#[tokio::test]
async fn plans_page_by_project_with_the_same_cursor() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store, "p").await?;
    let q = project(&store, "q").await?;
    let mut in_p = Vec::new();
    for i in 0..5 {
        let plan = store
            .create_plan(new_plan(
                if i % 2 == 0 { Some(p.id) } else { Some(q.id) },
                None,
            ))
            .await?;
        if i % 2 == 0 {
            in_p.push(plan.id);
        }
    }
    store.create_plan(new_plan(None, None)).await?;

    let first = store.page_plans(None, 2, None, Some(p.id)).await?;
    assert_eq!(first.items.len(), 2);
    let key = first.next.expect("a second page");
    let second = store.page_plans(Some(key), 2, None, Some(p.id)).await?;
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.next, None);
    let mut walked: Vec<_> = first
        .items
        .iter()
        .chain(&second.items)
        .map(|item| item.plan.id)
        .collect();
    walked.sort();
    in_p.sort();
    assert_eq!(walked, in_p);
    assert_eq!(
        first.counts.iter().map(|(_, n)| n).sum::<u32>(),
        3,
        "counts are the project's"
    );
    assert_eq!(
        store.page_plans(None, 100, None, None).await?.items.len(),
        6,
        "no project, every plan"
    );
    assert_eq!(store.list_plans_in_project(p.id).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn repositories_update_archive_and_list() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let keep = repository(&store, "keep").await?;
    let shelve = repository(&store, "shelve").await?;

    let renamed = store
        .update_repository(
            shelve.id,
            RepositoryPatch {
                name: Some(" shelved ".to_owned()),
                default_branch: Patch::Set("trunk".to_owned()),
            },
        )
        .await?;
    assert_eq!(renamed.name, "shelved");
    assert_eq!(renamed.default_branch.as_deref(), Some("trunk"));
    let cleared = store
        .update_repository(
            shelve.id,
            RepositoryPatch {
                default_branch: Patch::Clear,
                ..RepositoryPatch::default()
            },
        )
        .await?;
    assert_eq!(cleared.default_branch, None);
    assert_eq!(cleared.name, "shelved");
    assert!(matches!(
        store
            .update_repository(
                shelve.id,
                RepositoryPatch {
                    name: Some(String::new()),
                    ..RepositoryPatch::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store
            .update_repository(
                ot_api::domain::RepositoryId::new_v7(),
                RepositoryPatch::default()
            )
            .await,
        Err(StoreError::NotFound("repository"))
    ));

    let archived = store.archive_repository(shelve.id).await?;
    let at = archived.archived_at.expect("archived");
    assert_eq!(
        store.archive_repository(shelve.id).await?.archived_at,
        Some(at),
        "archiving again keeps the first time"
    );
    let ids = |repos: Vec<Repository>| repos.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(store.list_repositories(false).await?), [keep.id]);
    assert_eq!(ids(store.list_repositories(true).await?).len(), 2);
    assert!(
        store.get_repository(shelve.id).await?.is_some(),
        "get still finds it"
    );

    let back = store.unarchive_repository(shelve.id).await?;
    assert_eq!(back.archived_at, None);
    assert_eq!(
        store.unarchive_repository(shelve.id).await?.archived_at,
        None
    );
    assert_eq!(ids(store.list_repositories(false).await?).len(), 2);
    assert!(matches!(
        store
            .archive_repository(ot_api::domain::RepositoryId::new_v7())
            .await,
        Err(StoreError::NotFound("repository"))
    ));
    Ok(())
}

#[tokio::test]
async fn pinned_projects_come_first_and_archived_ones_are_left_out() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let alpha = project(&store, "Alpha").await?;
    let beta = project(&store, "beta").await?;
    let zed = project(&store, "zed").await?;
    let ids = |list: Vec<ot_api::ProjectSummary>| -> Vec<ProjectId> {
        list.into_iter().map(|s| s.project.id).collect()
    };

    let at = store.pin_project(zed.id).await?.project.pinned_at;
    assert!(at.is_some());
    assert_eq!(
        store.pin_project(zed.id).await?.project.pinned_at,
        at,
        "pinning again keeps the first time"
    );
    store.pin_project(beta.id).await?;
    assert_eq!(
        ids(store.list_projects(false).await?),
        [beta.id, zed.id, alpha.id],
        "the pinned ones by name, then the rest"
    );
    let unpinned = store.unpin_project(beta.id).await?.project;
    assert_eq!(unpinned.pinned_at, None);
    assert_eq!(unpinned.updated_at, beta.updated_at, "a pin is no edit");

    let at = store.archive_project(alpha.id).await?.project.archived_at;
    assert!(at.is_some());
    assert_eq!(
        store.archive_project(alpha.id).await?.project.archived_at,
        at,
        "archiving again keeps the first time"
    );
    assert_eq!(ids(store.list_projects(false).await?), [zed.id, beta.id]);
    assert_eq!(
        ids(store.list_projects(true).await?),
        [zed.id, alpha.id, beta.id]
    );
    assert!(
        store.get_project(alpha.id).await?.is_some(),
        "get still finds it"
    );
    for missing in [
        store.pin_project(ProjectId::new_v7()).await,
        store.unpin_project(ProjectId::new_v7()).await,
        store.archive_project(ProjectId::new_v7()).await,
        store.unarchive_project(ProjectId::new_v7()).await,
    ] {
        assert!(matches!(missing, Err(StoreError::NotFound("project"))));
    }
    Ok(())
}

#[tokio::test]
async fn an_archived_project_keeps_its_settings_repositories_and_plans() -> anyhow::Result<()> {
    use ot_api::domain::{SettingSource, SettingsScope, WorktreeSettings, WorktreeSettingsPatch};
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let shelved = project(&store, "Shelved").await?;
    store.link_repository(shelved.id, repo.id).await?;
    store
        .set_worktree_settings(
            SettingsScope::Project(shelved.id),
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set("team/".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let plan = store
        .create_plan(new_plan(Some(shelved.id), Some(&repo)))
        .await?;

    let archived = store.archive_project(shelved.id).await?;
    assert_eq!(archived.repository_ids, [repo.id]);
    let settings = store
        .resolve_worktree_settings(
            Some(repo.id),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &WorktreeSettings::default(),
        )
        .await?;
    assert_eq!(settings.settings.branch_prefix, "team/", "still applies");
    assert!(matches!(
        settings.sources.branch_prefix,
        SettingSource::Project
    ));

    let back = store.unarchive_project(shelved.id).await?;
    assert_eq!(back.project.archived_at, None);
    assert_eq!(back.repository_ids, [repo.id]);
    assert_eq!(back.plan_count, 1);
    let kept = store.get_plan(plan.id).await?.expect("the plan");
    assert_eq!(kept.project_id, Some(shelved.id));
    Ok(())
}

#[tokio::test]
async fn deleting_a_repository_cascades_links_and_nulls_plans() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store, "p").await?;
    let repo = repository(&store, "fresh").await?;
    store.link_repository(p.id, repo.id).await?;
    store.set_harvest_cursor(repo.id, "abc").await?;
    let direct = store.create_plan(new_plan(None, Some(&repo))).await?;
    let inside = store.create_plan(new_plan(Some(p.id), Some(&repo))).await?;

    store.delete_repository(repo.id).await?;
    assert_eq!(store.get_repository(repo.id).await?, None);
    for id in [direct.id, inside.id] {
        let plan = store.get_plan(id).await?.expect("the plan stays");
        assert_eq!(plan.repository_id, None, "SET NULL");
    }
    let summary = store.get_project(p.id).await?.expect("project stays");
    assert!(summary.repository_ids.is_empty(), "the link went");
    assert_eq!(summary.plan_count, 1, "the plan in the project stays in it");
    assert_eq!(
        store.harvest_cursor(repo.id).await?,
        None,
        "the cursor went"
    );
    assert!(matches!(
        store.delete_repository(repo.id).await,
        Err(StoreError::NotFound("repository"))
    ));
    Ok(())
}

#[tokio::test]
async fn a_repository_with_history_cannot_be_deleted_only_archived() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let with_checkout = repository(&store, "checked-out").await?;
    store
        .register_checkout(NewCheckout {
            repository_id: with_checkout.id,
            kind: CheckoutKind::Worktree,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    assert_eq!(
        refused(store.delete_repository(with_checkout.id).await)?,
        Refusal::RepositoryHasHistory {
            repository_id: with_checkout.id,
            checkouts: 1,
            artifacts: 0
        }
    );

    let with_ledger = repository(&store, "ledgered").await?;
    let plan = store.create_plan(new_plan(None, None)).await?;
    store
        .record_artifact(NewArtifact {
            plan_id: plan.id,
            task_id: None,
            run_id: None,
            kind: ArtifactKind::GitCommit,
            repository_id: with_ledger.id,
            sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
            pr_number: None,
            path: None,
        })
        .await?;
    assert_eq!(
        refused(store.delete_repository(with_ledger.id).await)?,
        Refusal::RepositoryHasHistory {
            repository_id: with_ledger.id,
            checkouts: 0,
            artifacts: 1
        }
    );
    // Archiving keeps all of it.
    store.archive_repository(with_ledger.id).await?;
    assert_eq!(store.list_artifacts(plan.id).await?.len(), 1);
    assert!(store.get_repository(with_ledger.id).await?.is_some());
    // Removing the checkout makes the first one deletable again.
    store.deregister_checkout("/w/app").await?;
    store.delete_repository(with_checkout.id).await?;
    Ok(())
}

#[tokio::test]
async fn changes_are_recorded_durably_and_published() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut live = store.subscribe_changes();
    let start = store.latest_event_id().await?;

    let p = project(&store, "p").await?;
    let repo = repository(&store, "app").await?;
    store.link_repository(p.id, repo.id).await?;
    store.link_repository(p.id, repo.id).await?; // a no-op: no event
    store.set_avatar(p.id, "image/png", b"x").await?;
    store.clear_avatar(p.id).await?;
    store.clear_avatar(p.id).await?; // a no-op: no event
    store
        .update_repository(
            repo.id,
            RepositoryPatch {
                name: Some("renamed".to_owned()),
                ..RepositoryPatch::default()
            },
        )
        .await?;
    store.archive_repository(repo.id).await?;
    store.unarchive_repository(repo.id).await?;
    store.delete_repository(repo.id).await?;
    store.delete_project(p.id).await?;

    let recorded: Vec<Change> = store
        .changes_after(start, 100)
        .await?
        .into_iter()
        .map(|e| e.change)
        .collect();
    let expected = vec![
        Change::ProjectChanged(p.id),
        Change::RepositoryChanged(repo.id),
        Change::ProjectChanged(p.id),
        Change::ProjectAvatarChanged(p.id),
        Change::ProjectAvatarChanged(p.id),
        Change::RepositoryChanged(repo.id),
        Change::RepositoryChanged(repo.id),
        Change::RepositoryChanged(repo.id),
        Change::RepositoryDeleted(repo.id),
        Change::ProjectChanged(p.id),
        Change::ProjectDeleted(p.id),
    ];
    assert_eq!(recorded, expected);

    let mut published = Vec::new();
    while let Ok(event) = live.try_recv() {
        published.push(event.change);
    }
    assert_eq!(published, expected, "the live channel mirrors the table");

    // Replay resumes from a cursor, and task status events are a separate stream.
    let all = store.changes_after(start, 100).await?;
    let tail = store.changes_after(all[5].event_id, 100).await?;
    assert_eq!(tail.len(), 5);
    assert!(store.events_after(start, None, 100).await?.is_empty());
    assert!(
        store
            .events_after(0, Some(PlanId::new_v7()), 100)
            .await?
            .is_empty(),
        "a replay by plan never sees entity events"
    );
    Ok(())
}

#[tokio::test]
async fn lists_carry_open_plan_activity_and_checkout_counts() -> anyhow::Result<()> {
    use ot_api::domain::WorkStatus;
    let (dir, store) = store().await?;
    let alpha = project(&store, "Alpha").await?;
    let idle = project(&store, "Idle").await?;
    let repo = repository(&store, "repo").await?;
    let other = repository(&store, "other").await?;
    store.link_repository(alpha.id, repo.id).await?;
    let mut statuses = Vec::new();
    for status in [
        WorkStatus::InProgress,
        WorkStatus::Blocked,
        WorkStatus::Pending,
        WorkStatus::Completed,
    ] {
        let plan = store
            .create_plan(new_plan(Some(alpha.id), Some(&repo)))
            .await?;
        let plan = store
            .update_plan(
                plan.id,
                PlanPatch {
                    status: Some(status),
                    ..PlanPatch::default()
                },
            )
            .await?;
        statuses.push(plan);
    }
    let newest = statuses.iter().map(|p| p.updated_at).max();

    let listed = store.list_projects(false).await?;
    let alpha_row = listed
        .iter()
        .find(|p| p.project.id == alpha.id)
        .expect("alpha");
    assert_eq!(alpha_row.plan_count, 4);
    assert_eq!(alpha_row.activity.open, 3, "pending, running and blocked");
    assert_eq!(alpha_row.activity.running, 1);
    assert_eq!(alpha_row.activity.blocked, 1);
    assert!(alpha_row.activity.last_activity_at >= newest);
    assert_eq!(store.get_project(alpha.id).await?.as_ref(), Some(alpha_row));
    let idle_row = listed
        .iter()
        .find(|p| p.project.id == idle.id)
        .expect("idle");
    assert_eq!(idle_row.activity.open, 0);
    assert_eq!(
        idle_row.activity.last_activity_at,
        Some(idle.updated_at),
        "with no plans it is the project's own time"
    );

    for name in ["main", "wt"] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path)?;
        store
            .register_checkout(NewCheckout {
                repository_id: repo.id,
                kind: if name == "main" {
                    CheckoutKind::Primary
                } else {
                    CheckoutKind::Worktree
                },
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
    }
    let checkouts = store.list_checkouts(Some(repo.id)).await?;
    let worktree = checkouts
        .iter()
        .find(|c| c.kind == CheckoutKind::Worktree)
        .expect("worktree");
    store
        .set_checkout_missing_since(worktree.id, Some(ot_api::domain::UnixMillis(7)))
        .await?;

    let activity = store.repository_activity().await?;
    let names: Vec<_> = activity.iter().map(|a| a.repository_id).collect();
    assert_eq!(names, [other.id, repo.id], "by name");
    let row = &activity[1];
    assert_eq!(row.checkout_count, 2);
    assert_eq!(row.missing_checkout_count, 1);
    assert_eq!(row.plans.open, 3);
    assert_eq!(row.plans.running, 1);
    assert_eq!(row.plans.blocked, 1);
    assert_eq!(activity[0].checkout_count, 0);
    assert_eq!(activity[0].plans.open, 0);
    Ok(())
}

#[tokio::test]
async fn commit_instructions_are_set_cleared_and_bounded() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let made = project(&store, "Rules").await?;
    let set = store
        .update_project(
            made.id,
            ProjectPatch {
                commit_instructions: Patch::Set(" body in two lines ".to_owned()),
                ..ProjectPatch::default()
            },
        )
        .await?
        .project;
    assert_eq!(
        set.commit_instructions.as_deref(),
        Some("body in two lines")
    );
    let too_long = store
        .update_project(
            made.id,
            ProjectPatch {
                commit_instructions: Patch::Set("x".repeat(1001)),
                ..ProjectPatch::default()
            },
        )
        .await;
    assert!(too_long.is_err());
    let cleared = store
        .update_project(
            made.id,
            ProjectPatch {
                commit_instructions: Patch::Clear,
                ..ProjectPatch::default()
            },
        )
        .await?
        .project;
    assert_eq!(cleared.commit_instructions, None);
    Ok(())
}
