//! The actions a repository shares in `.openthrottle/project.json` (plan 01a2bf50): listed beside
//! the user's own, and run only as the user approved them.

use std::path::{Path, PathBuf};

use ot_api::domain::{
    CheckoutId, CheckoutKind, NewCheckout, NewProjectAction, NewRepository, Patch, ProjectAction,
    ProjectActionPatch, RepositoryId, SettingKey, SettingSource, SettingsScope,
    SharedActionApproval, Submodules, ThreadMode, WorktreeSettingsPatch,
};
use ot_api::{Conflict, OtApiServer as _, codes};
use ot_service::{Config, Service};
use serde_json::{Value, json};

struct Fixture {
    dir: tempfile::TempDir,
    service: Service,
    repository: RepositoryId,
    checkout: CheckoutId,
}

async fn open(dir: &Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

impl Fixture {
    async fn new(actions: Value) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let work = dir.path().join("repo");
        std::fs::create_dir_all(work.join(".openthrottle"))?;
        let repository = service
            .store()
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        let checkout = service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository,
                kind: CheckoutKind::Primary,
                path: work.display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id;
        let fixture = Self {
            dir,
            service,
            repository,
            checkout,
        };
        fixture.write(actions)?;
        Ok(fixture)
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn write(&self, actions: Value) -> anyhow::Result<()> {
        let text = json!({ "actions": actions }).to_string();
        std::fs::write(self.work().join(".openthrottle/project.json"), text)?;
        Ok(())
    }

    /// The listed action called `name`, with its approval hash.
    async fn listed(&self, name: &str) -> anyhow::Result<(ProjectAction, String)> {
        let action = self
            .service
            .actions_list(self.repository)
            .await?
            .into_iter()
            .find(|action| action.name == name)
            .ok_or_else(|| anyhow::anyhow!("{name} is not listed"))?;
        let hash = action.shared.clone().map(|shared| shared.hash);
        Ok((action, hash.unwrap_or_default()))
    }

    async fn approve(&self, name: &str) -> anyhow::Result<()> {
        let (_, hash) = self.listed(name).await?;
        self.service
            .actions_approve_shared(self.repository, name.to_owned(), hash)
            .await?;
        Ok(())
    }

    async fn own(&self, name: &str) -> anyhow::Result<ProjectAction> {
        Ok(self
            .service
            .actions_create(NewProjectAction {
                repository_id: self.repository,
                name: name.to_owned(),
                command: "true".to_owned(),
                shortcut: None,
                run_on_settle: false,
                stop_on_settle: false,
                preview_url: None,
                open_preview: false,
            })
            .await?)
    }

    /// Why a run of `action` is refused.
    async fn refused(&self, action: &ProjectAction) -> anyhow::Result<Conflict> {
        let Err(err) = self
            .service
            .actions_run(action.id, self.checkout, None)
            .await
        else {
            anyhow::bail!("{} ran", action.name);
        };
        assert_eq!(err.code(), codes::ACTION_REFUSED);
        assert!(self.service.terminals_list().await?.is_empty());
        Conflict::from_error(&err).ok_or_else(|| anyhow::anyhow!("not a conflict: {err}"))
    }
}

fn approval(action: &ProjectAction) -> Option<SharedActionApproval> {
    action.shared.as_ref().map(|shared| shared.approval)
}

#[tokio::test]
async fn a_shared_action_runs_only_as_it_was_approved() -> anyhow::Result<()> {
    let app = Fixture::new(json!([{ "name": "Dev", "command": "touch ran" }])).await?;
    let (dev, hash) = app.listed("Dev").await?;
    let not_approved = |changed| Conflict::SharedActionNotApproved {
        name: "Dev".to_owned(),
        changed,
    };
    assert_eq!(app.refused(&dev).await?, not_approved(false));

    // The file changed after the client looked: what it saw cannot be approved any more.
    app.write(json!([{ "name": "Dev", "command": "touch other" }]))?;
    let stale = app
        .service
        .actions_approve_shared(app.repository, "Dev".to_owned(), hash)
        .await;
    assert!(stale.is_err());
    assert_eq!(app.refused(&dev).await?, not_approved(false));

    // Approved, then edited, an option as much as the command: refused until approved again.
    app.approve("Dev").await?;
    for edited in [
        json!([{ "name": "Dev", "command": "touch third" }]),
        json!([{ "name": "Dev", "command": "touch other", "runOnSettle": true }]),
    ] {
        app.write(edited)?;
        let (listed, _) = app.listed("Dev").await?;
        assert_eq!(approval(&listed), Some(SharedActionApproval::Changed));
        assert_eq!(app.refused(&dev).await?, not_approved(true));
    }

    app.approve("Dev").await?;
    let terminal = app.service.actions_run(dev.id, app.checkout, None).await?;
    assert_eq!(
        (terminal.command.as_str(), terminal.action_id),
        ("touch other", Some(dev.id))
    );
    // A restart is a run: revoked, it is refused, and the terminal is left alone.
    app.service
        .actions_revoke_shared(app.repository, "dev".to_owned())
        .await?;
    let restarted = app.service.terminals_restart(terminal.id.clone()).await;
    assert_eq!(
        restarted.err().as_ref().and_then(Conflict::from_error),
        Some(not_approved(false))
    );
    let left = app.service.terminals_list().await?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, terminal.id);
    app.service.stop_terminals().await;
    Ok(())
}

#[tokio::test]
async fn what_the_user_decided_survives_a_restart() -> anyhow::Result<()> {
    let app = Fixture::new(json!([
        { "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000", "openPreview": true },
        { "name": "Clean", "command": "cargo clean" },
        { "name": "Lint", "command": "cargo clippy" },
    ]))
    .await?;
    app.approve("Dev").await?;
    app.approve("Clean").await?;
    let repository = app.repository;
    let service = &app.service;
    service
        .actions_revoke_shared(repository, "Clean".to_owned())
        .await?;
    service
        .actions_set_shared_hidden(repository, "Clean".to_owned(), true)
        .await?;
    service
        .actions_set_shared_shortcut(repository, "Dev".to_owned(), Some("cmd+alt+d".parse()?))
        .await?;
    let before = service.actions_list(repository).await?;
    let [dev, clean, lint] = before.as_slice() else {
        anyhow::bail!("expected three actions, got {before:?}");
    };
    assert_eq!(approval(dev), Some(SharedActionApproval::Approved));
    assert_eq!(dev.shortcut, Some("cmd+alt+d".parse()?));
    assert_eq!(dev.preview_url.as_deref(), Some("http://localhost:3000"));
    assert!(dev.open_preview);
    assert_eq!(approval(clean), Some(SharedActionApproval::Unapproved));
    assert!(clean.shared.as_ref().is_some_and(|shared| shared.hidden));
    assert_eq!(approval(lint), Some(SharedActionApproval::Unapproved));

    // The same shortcut for another one, shared or own, is refused with the holder's name.
    let clash = service
        .actions_set_shared_shortcut(repository, "Lint".to_owned(), Some("cmd+alt+d".parse()?))
        .await;
    assert_eq!(
        clash.err().as_ref().and_then(Conflict::from_error),
        Some(Conflict::ActionShortcutTaken {
            shortcut: "cmd+alt+d".to_owned(),
            action: "Dev".to_owned(),
        })
    );

    // A second service on the same data is the daemon started again.
    let again = open(app.dir.path()).await?;
    assert_eq!(again.actions_list(repository).await?, before);
    assert_eq!(again.actions_get(dev.id).await?, *dev);
    Ok(())
}

#[tokio::test]
async fn listing_reads_the_file_each_time_and_writes_nothing() -> anyhow::Result<()> {
    let app = Fixture::new(json!([{ "name": "Dev", "command": "one" }])).await?;
    let service = &app.service;
    let (first, _) = app.listed("Dev").await?;
    app.write(json!([{ "name": "dev", "command": "two" }, { "command": "no name" }]))?;
    let (second, _) = app.listed("dev").await?;
    assert_eq!(second.id, first.id);
    assert_eq!(second.command, "two");
    assert!(
        service
            .store()
            .shared_action_states(app.repository)
            .await?
            .is_empty()
    );
    assert!(
        service
            .store()
            .list_project_actions(app.repository)
            .await?
            .is_empty()
    );
    // What was wrong with the file is told apart from the list.
    let config = service.project_config_get(app.repository).await?;
    assert_eq!((config.actions.len(), config.warnings.len()), (1, 1));
    Ok(())
}

#[tokio::test]
async fn an_own_action_replaces_the_shared_one_of_its_name() -> anyhow::Result<()> {
    let app = Fixture::new(json!([
        { "name": "Dev", "command": "pnpm dev" },
        { "name": "Clean", "command": "cargo clean" },
    ]))
    .await?;
    let (shared, _) = app.listed("Dev").await?;
    app.approve("Dev").await?;
    let own = app.own("dev").await?;
    let names = |list: &[ProjectAction]| -> Vec<String> {
        list.iter().map(|action| action.name.clone()).collect()
    };
    let list = app.service.actions_list(app.repository).await?;
    assert_eq!(names(&list), ["dev", "Clean"]);
    assert_eq!((&list[0], approval(&list[0])), (&own, None));
    assert!(list[0].sort_order < list[1].sort_order);
    let run = app.service.actions_run(shared.id, app.checkout, None).await;
    assert_eq!(run.err().map(|err| err.code()), Some(codes::NOT_FOUND));

    app.service.actions_delete(own.id).await?;
    let list = app.service.actions_list(app.repository).await?;
    assert_eq!(names(&list), ["Dev", "Clean"]);
    Ok(())
}

#[tokio::test]
async fn a_shared_action_cannot_be_edited_deleted_or_moved() -> anyhow::Result<()> {
    let app = Fixture::new(json!([{ "name": "Dev", "command": "pnpm dev" }])).await?;
    let own = app.own("Mine").await?;
    let (dev, _) = app.listed("Dev").await?;
    let service = &app.service;
    let patch = ProjectActionPatch {
        command: Some("true".to_owned()),
        ..ProjectActionPatch::default()
    };
    let refusals = [
        service.actions_update(dev.id, patch).await.err(),
        service.actions_delete(dev.id).await.err(),
        service
            .actions_reorder(app.repository, vec![dev.id, own.id])
            .await
            .err(),
    ];
    for refusal in refusals {
        let refusal = refusal.ok_or_else(|| anyhow::anyhow!("a shared action was changed"))?;
        assert_eq!(
            Conflict::from_error(&refusal),
            Some(Conflict::ActionIsShared)
        );
        assert!(refusal.message().contains(".openthrottle/project.json"));
    }
    assert_eq!(app.listed("Dev").await?.0, dev);
    Ok(())
}

/// Settings beat the file, which beats the built-in defaults, and each answer says which it was.
#[tokio::test]
async fn the_files_worktree_values_and_thread_mode_apply_until_a_setting_does() -> anyhow::Result<()>
{
    let fx = Fixture::new(json!([])).await?;
    let service = &fx.service;
    let scope = SettingsScope::Repository(fx.repository);
    let key = SettingKey::ChatDefaultThreadMode;
    let file = fx.work().join(".openthrottle/project.json");
    let mode = async || -> anyhow::Result<(ThreadMode, SettingSource)> {
        let defaults = service.chat_thread_mode_defaults().await?;
        Ok(defaults.resolve(&[fx.repository]))
    };
    let submodules = async || -> anyhow::Result<(Submodules, SettingSource)> {
        let state = service.settings_worktrees_get(scope).await?;
        Ok((state.effective.submodules, state.sources.submodules))
    };

    assert_eq!(
        mode().await?,
        (ThreadMode::Checkout, SettingSource::Default)
    );
    assert_eq!(
        submodules().await?,
        (Submodules::None, SettingSource::Default)
    );

    let text = json!({"defaultThreadMode": "worktree", "worktree": {"submodules": "top"}});
    std::fs::write(&file, text.to_string())?;
    assert_eq!(
        mode().await?,
        (ThreadMode::Worktree, SettingSource::ProjectFile)
    );
    assert_eq!(
        submodules().await?,
        (Submodules::Top, SettingSource::ProjectFile)
    );

    // A stored `null` is the same as no setting.
    service
        .settings_set(SettingsScope::Global, key, Value::Null)
        .await?;
    assert_eq!(mode().await?.1, SettingSource::ProjectFile);
    service
        .settings_set(SettingsScope::Global, key, json!("checkout"))
        .await?;
    assert_eq!(mode().await?, (ThreadMode::Checkout, SettingSource::Global));
    service.settings_set(scope, key, json!("worktree")).await?;
    assert_eq!(
        mode().await?,
        (ThreadMode::Worktree, SettingSource::Repository)
    );
    let patch = WorktreeSettingsPatch {
        submodules: Patch::Set(Submodules::Recursive),
        ..WorktreeSettingsPatch::default()
    };
    service
        .settings_worktrees_set(SettingsScope::Global, patch)
        .await?;
    assert_eq!(
        submodules().await?,
        (Submodules::Recursive, SettingSource::Global)
    );

    // An unreadable file gives nothing and refuses nothing.
    std::fs::write(&file, "{ not json")?;
    assert!(service.chat_thread_mode_defaults().await?.files.is_empty());
    service
        .settings_worktrees_reset(SettingsScope::Global)
        .await?;
    assert_eq!(submodules().await?.1, SettingSource::Default);
    Ok(())
}
