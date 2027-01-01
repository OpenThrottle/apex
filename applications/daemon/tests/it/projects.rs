//! Projects, repository management, avatars, the run target and change events through a real
//! `otd` (ADR-25).

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    CheckoutKind, NewCheckout, NewPlan, NewProject, NewRepository, Patch, PlanPatch, Project,
    ProjectPatch, Repository, RepositoryPatch,
};
use ot_client::{
    Base64Bytes, Change, Client, ClientError, Conflict, EntityChanged, OtApiClient,
    RunTargetSource, Subscription, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn repository(client: &Client, name: &str) -> anyhow::Result<Repository> {
    Ok(client
        .repository_register(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?)
}

async fn project(client: &Client, name: &str) -> anyhow::Result<Project> {
    Ok(client
        .project_create(NewProject {
            name: name.to_owned(),
            ..NewProject::default()
        })
        .await?
        .project)
}

fn new_plan(
    project_id: Option<ot_client::domain::ProjectId>,
    repo: Option<&Repository>,
) -> NewPlan {
    NewPlan {
        title: "p".to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        project_id,
        repository_id: repo.map(|r| r.id.to_string()),
        ..NewPlan::default()
    }
}

/// The conflict an error response carries.
fn conflict<T: std::fmt::Debug>(result: Result<T, ClientError>) -> anyhow::Result<Conflict> {
    match result {
        Err(ClientError::Call(err)) => {
            let conflict = Conflict::from_error(&err)
                .ok_or_else(|| anyhow::anyhow!("no conflict in {err:?}"))?;
            assert_eq!(err.code(), conflict.code());
            Ok(conflict)
        }
        other => anyhow::bail!("expected a conflict, got {other:?}"),
    }
}

#[tokio::test]
async fn projects_are_created_updated_linked_listed_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let api = repository(&client, "api").await?;
    let web = repository(&client, "web").await?;

    let created = client
        .project_create(NewProject {
            name: "OpenThrottle Apex".to_owned(),
            ..NewProject::default()
        })
        .await?;
    let id = created.project.id;
    assert_eq!(created.project.effective_abbreviation().as_str(), "OA");
    assert_eq!(created.project.avatar_version, None);
    assert_eq!(client.project_get(id).await?, Some(created.clone()));

    let renamed = client
        .project_update(
            id,
            ProjectPatch {
                name: Some("Apex".to_owned()),
                description: Patch::Set("the rebuild".to_owned()),
                ..ProjectPatch::default()
            },
        )
        .await?;
    assert_eq!(renamed.project.name, "Apex");
    assert_eq!(renamed.project.description.as_deref(), Some("the rebuild"));

    client.project_link_repository(id, api.id).await?;
    let linked = client.project_link_repository(id, web.id).await?;
    assert_eq!(linked.repository_ids.len(), 2);
    assert_eq!(
        client.project_link_repository(id, web.id).await?,
        linked,
        "linking twice changes nothing"
    );
    assert!(is_code(
        &client
            .project_link_repository(id, ot_client::domain::RepositoryId::new_v7())
            .await,
        codes::NOT_FOUND
    ));

    // A plan joins the project, and the page can be filtered to it.
    let inside = client.plan_create(new_plan(Some(id), None)).await?;
    let outside = client.plan_create(new_plan(None, None)).await?;
    assert_eq!(inside.project_id, Some(id));
    let all = client
        .plan_page(None, None, None, None, None, None, None, None)
        .await?;
    assert_eq!(all.page.items.len(), 2);
    let only = client
        .plan_page(None, None, None, Some(id), None, None, None, None)
        .await?;
    assert_eq!(only.page.items.len(), 1);
    assert_eq!(only.page.items[0].plan.id, inside.id);
    let none = client
        .plan_page(None, None, None, None, None, None, Some(true), None)
        .await?;
    assert_eq!(none.page.items.len(), 1);
    assert_eq!(none.page.items[0].plan.id, outside.id);
    assert_eq!(client.project_list(Some(true)).await?[0].plan_count, 1);

    // plan.update moves a plan between projects, and a repository must belong to its project.
    let moved = client
        .plan_update(
            outside.id,
            PlanPatch {
                project_id: Patch::Set(id),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(moved.project_id, Some(id));
    let other = repository(&client, "elsewhere").await?;
    let refused = conflict(
        client
            .plan_update(
                outside.id,
                PlanPatch {
                    repository_id: Patch::Set(other.id.to_string()),
                    ..PlanPatch::default()
                },
            )
            .await,
    )?;
    assert_eq!(
        refused,
        Conflict::RepositoryNotInProject {
            project_id: id,
            repository_id: other.id
        }
    );
    let refused_create = client.plan_create(new_plan(Some(id), Some(&other))).await;
    assert!(is_code(&refused_create, codes::REPOSITORY_NOT_IN_PROJECT));

    // Unlinking is refused while a plan runs in the repository.
    client
        .plan_update(
            outside.id,
            PlanPatch {
                repository_id: Patch::Set(api.id.to_string()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let in_use = conflict(client.project_unlink_repository(id, api.id).await)?;
    assert_eq!(
        in_use,
        Conflict::RepositoryInUse {
            project_id: id,
            repository_id: api.id,
            plans: 1
        }
    );
    let unlinked = client.project_unlink_repository(id, web.id).await?;
    assert_eq!(unlinked.repository_ids, vec![api.id]);

    // Deleting the project keeps its plans.
    client.project_delete(id).await?;
    assert_eq!(client.project_get(id).await?, None);
    assert_eq!(
        client.plan_get(inside.id).await?.map(|p| p.project_id),
        Some(None)
    );
    assert!(is_code(&client.project_delete(id).await, codes::NOT_FOUND));
    Ok(())
}

#[tokio::test]
async fn avatars_travel_as_base64_with_a_version() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;

    assert_eq!(client.project_avatar(p.id).await?, None);
    let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3];
    let set = client
        .project_set_avatar(p.id, "image/png".to_owned(), Base64Bytes(png.clone()))
        .await?;
    let version = set
        .project
        .avatar_version
        .ok_or_else(|| anyhow::anyhow!("no version"))?;
    let avatar = client
        .project_avatar(p.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no avatar"))?;
    assert_eq!(avatar.data.0, png);
    assert_eq!(avatar.version, version);
    assert_eq!(avatar.mime.as_str(), "image/png");

    // On the wire the bytes are one standard-alphabet string.
    assert_eq!(serde_json::to_value(Base64Bytes(vec![1, 2, 3]))?, "AQID");

    let wrong = conflict(
        client
            .project_set_avatar(p.id, "image/gif".to_owned(), Base64Bytes(png.clone()))
            .await,
    )?;
    assert_eq!(
        wrong,
        Conflict::AvatarType {
            mime: "image/gif".to_owned()
        }
    );
    let big = conflict(
        client
            .project_set_avatar(
                p.id,
                "image/png".to_owned(),
                Base64Bytes(vec![0; 512 * 1024 + 1]),
            )
            .await,
    )?;
    assert_eq!(
        big,
        Conflict::AvatarTooLarge {
            len: 512 * 1024 + 1,
            max: 512 * 1024
        }
    );
    assert!(is_code(
        &client
            .project_set_avatar(p.id, "image/png".to_owned(), Base64Bytes(Vec::new()))
            .await,
        codes::INVALID
    ));
    client.project_clear_avatar(p.id).await?;
    assert_eq!(client.project_avatar(p.id).await?, None);
    assert_eq!(
        client
            .project_get(p.id)
            .await?
            .map(|s| s.project.avatar_version),
        Some(None)
    );
    assert!(is_code(
        &client
            .project_avatar(ot_client::domain::ProjectId::new_v7())
            .await,
        codes::NOT_FOUND
    ));
    Ok(())
}

#[tokio::test]
async fn repositories_are_edited_archived_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository(&client, "app").await?;

    let updated = client
        .repository_update(
            repo.id,
            RepositoryPatch {
                name: Some("app-2".to_owned()),
                default_branch: Patch::Set("trunk".to_owned()),
            },
        )
        .await?;
    assert_eq!(updated.name, "app-2");
    assert_eq!(updated.default_branch.as_deref(), Some("trunk"));

    let archived = client.repository_archive(repo.id).await?;
    assert!(archived.archived_at.is_some());
    assert!(client.repository_list(None).await?.is_empty());
    assert!(client.repository_list(Some(false)).await?.is_empty());
    assert_eq!(client.repository_list(Some(true)).await?.len(), 1);
    let back = client.repository_unarchive(repo.id).await?;
    assert_eq!(back.archived_at, None);
    assert_eq!(client.repository_list(None).await?.len(), 1);

    // History makes a delete a conflict; a repository without any is deleted.
    client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: ot_platform::abs!("/work/app").to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let history = conflict(client.repository_delete(repo.id).await)?;
    assert_eq!(
        history,
        Conflict::RepositoryHasHistory {
            repository_id: repo.id,
            checkouts: 1,
            artifacts: 0
        }
    );
    let bare = repository(&client, "bare").await?;
    client.repository_delete(bare.id).await?;
    assert_eq!(client.repository_get(bare.id).await?, None);
    assert!(is_code(
        &client.repository_delete(bare.id).await,
        codes::NOT_FOUND
    ));
    Ok(())
}

#[tokio::test]
async fn the_run_target_is_resolved_or_the_candidates_are_named() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let api = repository(&client, "api").await?;
    let web = repository(&client, "web").await?;
    let p = project(&client, "Apex").await?;
    client.project_link_repository(p.id, api.id).await?;

    // No project and no repository: nothing to run in.
    let bare = client.plan_create(new_plan(None, None)).await?;
    let none = conflict(client.plan_run_target(bare.id).await)?;
    assert_eq!(
        none,
        Conflict::RunTargetNone {
            plan_id: bare.id,
            project_id: None
        }
    );
    assert!(is_code(
        &client.plan_run_target(bare.id).await,
        codes::RUN_TARGET_NONE
    ));

    // A project with one repository: that one.
    let plan = client.plan_create(new_plan(Some(p.id), None)).await?;
    let target = client.plan_run_target(plan.id).await?;
    assert_eq!(target.repository.id, api.id);
    assert_eq!(target.source, RunTargetSource::Project);

    // Two: ambiguous, and both are listed.
    client.project_link_repository(p.id, web.id).await?;
    let ambiguous = conflict(client.plan_run_target(plan.id).await)?;
    let Conflict::RunTargetAmbiguous {
        plan_id,
        project_id,
        candidates,
    } = ambiguous
    else {
        anyhow::bail!("expected ambiguous");
    };
    assert_eq!((plan_id, project_id), (plan.id, p.id));
    assert_eq!(
        candidates
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["api", "web"]
    );
    assert!(is_code(
        &client.plan_run_target(plan.id).await,
        codes::RUN_TARGET_AMBIGUOUS
    ));

    // Archiving one makes the other the only candidate.
    client.repository_archive(web.id).await?;
    assert_eq!(client.plan_run_target(plan.id).await?.repository.id, api.id);

    // Picking one on the plan settles it, whatever the project holds.
    client.repository_unarchive(web.id).await?;
    client
        .plan_update(
            plan.id,
            PlanPatch {
                repository_id: Patch::Set(web.id.to_string()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let picked = client.plan_run_target(plan.id).await?;
    assert_eq!(
        (picked.repository.id, picked.source, picked.project_id),
        (web.id, RunTargetSource::Plan, Some(p.id))
    );

    assert!(is_code(
        &client
            .plan_run_target(ot_client::domain::PlanId::new_v7())
            .await,
        codes::NOT_FOUND
    ));
    Ok(())
}

async fn next_change(events: &mut Subscription<EntityChanged>) -> anyhow::Result<EntityChanged> {
    Ok(tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

#[tokio::test]
async fn changes_stream_live_and_replay_from_a_cursor() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let writer = otd.unix().await?;

    let phone = otd.tcp().await?;
    let mut live = phone.entity_subscribe_changes(None).await?;
    let p = project(&writer, "Apex").await?;
    let first = next_change(&mut live).await?;
    assert_eq!(first.change, Change::ProjectChanged(p.id));
    drop(live);
    drop(phone);

    // Changes made while it was away.
    let repo = repository(&writer, "api").await?;
    writer.project_link_repository(p.id, repo.id).await?;
    writer
        .project_set_avatar(p.id, "image/png".to_owned(), Base64Bytes(vec![1]))
        .await?;
    writer.project_delete(p.id).await?;

    let phone = otd.tcp().await?;
    let mut replay = phone.entity_subscribe_changes(Some(first.event_id)).await?;
    let mut seen = Vec::new();
    while seen.len() < 4 {
        seen.push(next_change(&mut replay).await?.change);
    }
    assert_eq!(
        seen,
        [
            Change::RepositoryChanged(repo.id),
            Change::ProjectChanged(p.id),
            Change::ProjectAvatarChanged(p.id),
            Change::ProjectDeleted(p.id),
        ]
    );
    // Then live, with nothing repeated.
    repository(&writer, "web").await?;
    let live_one = next_change(&mut replay).await?;
    assert!(matches!(live_one.change, Change::RepositoryChanged(id) if id != repo.id));
    Ok(())
}
