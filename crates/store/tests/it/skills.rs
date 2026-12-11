//! Hidden skills (OT plan 01a23a7f) against a real SQLite file: the global list, repository
//! overrides, the change event, and what a run records.

use ot_api::domain::{
    NewPlan, NewRepository, Repository, SkillName, SkillScope, SkillVisibility, hidden_skills,
};
use ot_store::{Change, Store, StoreError};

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

fn skill(text: &str) -> anyhow::Result<SkillName> {
    Ok(text.parse()?)
}

fn hidden_names(list: &[SkillVisibility], repository: Option<&Repository>) -> Vec<String> {
    hidden_skills(list, repository.map(|r| r.id))
        .into_iter()
        .map(|s| s.name.to_string())
        .collect()
}

#[tokio::test]
async fn skills_hide_globally_and_repositories_override() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mine = repository(&store, "mine").await?;
    let other = repository(&store, "other").await?;
    let mut changes = store.subscribe_changes();

    store
        .set_skill_hidden(&skill("deploy")?, SkillScope::Global, Some(true))
        .await?;
    assert_eq!(changes.recv().await?.change, Change::SkillsChanged);
    store
        .set_skill_hidden(
            &skill("deploy")?,
            SkillScope::Repository(mine.id),
            Some(false),
        )
        .await?;
    let list = store
        .set_skill_hidden(&skill("blog")?, SkillScope::Repository(mine.id), Some(true))
        .await?;
    assert_eq!(hidden_names(&list, Some(&mine)), ["blog"]);
    assert_eq!(hidden_names(&list, Some(&other)), ["deploy"]);
    assert_eq!(hidden_names(&list, None), ["deploy"]);

    // Showing a skill globally removes its global row; `false` is the same as `None` there.
    let list = store
        .set_skill_hidden(&skill("deploy")?, SkillScope::Global, Some(false))
        .await?;
    let deploy = list.iter().find(|s| s.name.as_str() == "deploy");
    assert!(deploy.is_some_and(|s| !s.hidden_globally && s.repository_overrides.len() == 1));
    // Clearing the last override forgets the skill altogether.
    let list = store
        .set_skill_hidden(&skill("deploy")?, SkillScope::Repository(mine.id), None)
        .await?;
    assert!(list.iter().all(|s| s.name.as_str() != "deploy"));

    // Deleting a repository takes its overrides with it.
    store.delete_repository(mine.id).await?;
    assert!(store.list_skill_visibility().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unknown_repository_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let missing = store
        .set_skill_hidden(
            &skill("deploy")?,
            SkillScope::Repository(ot_api::domain::RepositoryId::new_v7()),
            Some(true),
        )
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound("repository"))));
    Ok(())
}

#[tokio::test]
async fn a_run_records_each_hidden_skill_with_why() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), None::<String>, None::<String>)
        .await?;
    store
        .set_skill_hidden(&skill("deploy")?, SkillScope::Global, Some(true))
        .await?;
    store
        .record_run_skills(run.id, &["ot-loop".to_owned()], "repository")
        .await?;
    let hidden = store.resolve_hidden_skills(None).await?;
    store.record_run_hidden_skills(run.id, &hidden).await?;
    let recorded: Vec<(String, String, Option<String>)> = store
        .run_skills(run.id)
        .await?
        .into_iter()
        .map(|s| (s.skill_slug, s.source, s.skip_reason))
        .collect();
    assert_eq!(
        recorded,
        [
            (
                "deploy".to_owned(),
                "global".to_owned(),
                Some("hidden in Settings".to_owned())
            ),
            ("ot-loop".to_owned(), "repository".to_owned(), None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn hiding_a_skill_reaches_the_change_stream() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let name = skill("deploy")?;
    let hide = store.set_skill_hidden(&name, SkillScope::Global, Some(true));
    hide.await?;
    let changes: Vec<Change> = store
        .changes_after(0, 10)
        .await?
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(changes, [Change::SkillsChanged]);
    Ok(())
}
