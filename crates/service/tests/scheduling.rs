//! The `scheduling.*` methods in process: save-time validation with typed field errors, the
//! run-now and cancel paths, the preview and the list subscription.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use jsonrpsee::{MethodsError, types::ErrorObjectOwned};
use ot_api::domain::{CheckoutId, CheckoutKind, NewCheckout, NewRepository, RepositoryId};
use ot_api::{
    FieldError, OtApiServer as _, Page, ScheduleField, ScheduleListChanged, ScheduleListItem,
    SchedulePreview, ScheduleRunStarted, codes,
};
use ot_service::{Config, Service};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    repository: RepositoryId,
    checkout: CheckoutId,
    other_checkout: CheckoutId,
}

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let primary = base.join("apex");
        std::fs::create_dir_all(&primary)?;
        git(&primary, &["init", "-q", "-b", "main"])?;
        std::fs::write(primary.join("a.txt"), "a")?;
        git(&primary, &["add", "-A"])?;
        git(&primary, &["commit", "-q", "-m", "first"])?;
        git(&primary, &["branch", "release"])?;
        let config = Config {
            model_dir: base.join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        let store = service.store();
        let repository = store
            .register_repository(NewRepository {
                id: None,
                name: "apex".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.display().to_string(),
                branch: Some("main".to_owned()),
                display_name: Some("apex".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let other = store
            .register_repository(NewRepository {
                id: None,
                name: "other".to_owned(),
                remote_url: None,
                default_branch: None,
            })
            .await?;
        let other_checkout = store
            .register_checkout(NewCheckout {
                repository_id: other.id,
                kind: CheckoutKind::Primary,
                path: base.join("other").display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            _dir: dir,
            service,
            module,
            repository: repository.id,
            checkout: checkout.id,
            other_checkout: other_checkout.id,
        })
    }

    async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        Ok(self.module.call(method, params(value)?).await?)
    }

    /// The error a call is refused with.
    async fn refused(&self, method: &str, value: Value) -> anyhow::Result<ErrorObjectOwned> {
        match self.module.call::<_, Value>(method, params(value)?).await {
            Err(MethodsError::JsonRpc(err)) => Ok(err),
            other => anyhow::bail!("expected a refusal, got {other:?}"),
        }
    }

    /// The field a `create` with `edit` applied to a valid draft is refused on.
    async fn bad_field(&self, edit: Value) -> anyhow::Result<ScheduleField> {
        let mut draft = self.draft();
        if let (Value::Object(draft), Value::Object(edit)) = (&mut draft, edit) {
            draft.extend(edit);
        }
        let err = self
            .refused("scheduling.create", json!({"schedule": draft}))
            .await?;
        assert_eq!(err.code(), codes::INVALID_FIELD);
        let field = FieldError::from_error(&err).ok_or_else(|| anyhow::anyhow!("no field"))?;
        Ok(field.field)
    }

    fn draft(&self) -> Value {
        json!({
            "name": "Morning triage",
            "prompt": "Triage the inbox",
            "driver": "claude",
            "access": "autoAcceptEdits",
            "destination": "newChat",
            "workspace": {
                "kind": "checkout",
                "repositoryId": self.repository,
                "checkoutId": self.checkout,
            },
            "spec": {"kind": "atTime", "time": "09:00", "weekdays": ["mon", "tue"]},
            "timezone": "Europe/Berlin",
        })
    }

    async fn create(&self, edit: Value) -> anyhow::Result<ScheduleListItem> {
        let mut draft = self.draft();
        if let (Value::Object(draft), Value::Object(edit)) = (&mut draft, edit) {
            draft.extend(edit);
        }
        self.call("scheduling.create", json!({"schedule": draft}))
            .await
    }
}

async fn next<T: DeserializeOwned>(sub: &mut Subscription) -> anyhow::Result<T> {
    let item = tokio::time::timeout(Duration::from_secs(5), sub.next::<T>())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    Ok(item.0)
}

#[tokio::test]
async fn schedules_are_created_edited_duplicated_and_deleted() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let notified = rig.service.schedule_changed();
    let created = rig.create(json!({})).await?;
    assert_eq!(created.description, "Mon, Tue at 09:00 (Europe/Berlin)");
    assert!(created.schedule.enabled);
    assert!(created.schedule.next_fire_at.is_some());
    assert!(created.last_run.is_none());
    // The scheduler is told, and the permit is kept for a waiter that comes later.
    tokio::time::timeout(Duration::from_secs(1), notified.notified()).await?;

    let listed: Vec<ScheduleListItem> = rig.call("scheduling.list", json!({})).await?;
    assert_eq!(listed.len(), 1);
    let id = created.schedule.id;
    let got: Option<ScheduleListItem> = rig.call("scheduling.get", json!({"id": id})).await?;
    assert_eq!(got.map(|item| item.schedule.id), Some(id));

    let mut edited = rig.draft();
    edited["name"] = json!("Evening triage");
    let updated: ScheduleListItem = rig
        .call("scheduling.update", json!({"id": id, "schedule": edited}))
        .await?;
    assert_eq!(updated.schedule.draft.name, "Evening triage");
    tokio::time::timeout(Duration::from_secs(1), notified.notified()).await?;

    let copy: ScheduleListItem = rig.call("scheduling.duplicate", json!({"id": id})).await?;
    assert!(!copy.schedule.enabled);
    assert_eq!(copy.schedule.draft.name, "Evening triage (copy)");
    assert_eq!(copy.schedule.next_fire_at, None);

    let on: ScheduleListItem = rig
        .call(
            "scheduling.setEnabled",
            json!({"id": copy.schedule.id, "enabled": true}),
        )
        .await?;
    assert!(on.schedule.next_fire_at.is_some());
    let off: ScheduleListItem = rig
        .call(
            "scheduling.setEnabled",
            json!({"id": copy.schedule.id, "enabled": false}),
        )
        .await?;
    assert_eq!(off.schedule.next_fire_at, None);

    let gone: ScheduleListItem = rig.call("scheduling.delete", json!({"id": id})).await?;
    assert!(gone.schedule.deleted_at.is_some());
    let listed: Vec<ScheduleListItem> = rig.call("scheduling.list", json!({})).await?;
    assert_eq!(listed.len(), 1);
    // A deleted schedule can be read but not edited.
    let err = rig
        .refused(
            "scheduling.update",
            json!({"id": id, "schedule": rig.draft()}),
        )
        .await?;
    assert_eq!(err.code(), codes::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn a_wrong_field_is_refused_by_name() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    assert_eq!(
        rig.bad_field(json!({"name": "  "})).await?,
        ScheduleField::Name
    );
    assert_eq!(
        rig.bad_field(json!({"prompt": ""})).await?,
        ScheduleField::Prompt
    );
    assert_eq!(
        rig.bad_field(json!({"timezone": "Mars/Base"})).await?,
        ScheduleField::Timezone
    );
    assert_eq!(
        rig.bad_field(json!({"allowedCommands": ["git status)"]}))
            .await?,
        ScheduleField::AllowedCommands
    );
    assert_eq!(
        rig.bad_field(json!({"allowedCommands": ["bash -c *"]}))
            .await?,
        ScheduleField::AllowedCommands
    );
    // Codex cannot take them: refused for it, kept for Claude.
    assert_eq!(
        rig.bad_field(json!({"driver": "codex", "allowedCommands": ["git status"]}))
            .await?,
        ScheduleField::AllowedCommands
    );
    let kept = rig
        .create(json!({"allowedCommands": ["pnpm run social:x-post *"]}))
        .await?;
    assert_eq!(
        kept.schedule.draft.allowed_commands,
        ["pnpm run social:x-post *"]
    );
    assert_eq!(
        rig.bad_field(json!({"timeoutMinutes": 0})).await?,
        ScheduleField::Timeout
    );
    assert_eq!(
        rig.bad_field(json!({"timeoutMinutes": 241})).await?,
        ScheduleField::Timeout
    );
    assert_eq!(
        rig.bad_field(json!({"spec": {"kind": "interval", "every": 2, "unit": "minutes"}}))
            .await?,
        ScheduleField::Spec
    );
    assert_eq!(
        rig.bad_field(json!({"spec": {"kind": "once", "at": "2020-01-01T09:00"}}))
            .await?,
        ScheduleField::Spec
    );
    assert_eq!(
        rig.bad_field(json!({"driver": "nope"})).await?,
        ScheduleField::Driver
    );
    assert_eq!(
        rig.bad_field(json!({"model": "gpt-9"})).await?,
        ScheduleField::Model
    );
    assert_eq!(
        rig.bad_field(json!({"effort": "extreme"})).await?,
        ScheduleField::Effort
    );
    // Full access only with a new worktree per run.
    assert_eq!(
        rig.bad_field(json!({"access": "fullAccess"})).await?,
        ScheduleField::Access
    );
    let worktree = |base: Value| {
        json!({"workspace": {
            "kind": "newWorktree", "repositoryId": rig.repository, "baseBranch": base,
        }})
    };
    assert_eq!(
        rig.bad_field(
            json!({"destination": "chat", "workspace": worktree(Value::Null)["workspace"]})
        )
        .await?,
        ScheduleField::Destination
    );
    // A checkout of another repository.
    assert_eq!(
        rig.bad_field(json!({"workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.other_checkout,
        }}))
        .await?,
        ScheduleField::Workspace
    );
    assert_eq!(
        rig.bad_field(json!({"workspace": {
            "kind": "checkout", "repositoryId": RepositoryId::new_v7(), "checkoutId": rig.checkout,
        }}))
        .await?,
        ScheduleField::Workspace
    );
    // The base branch must resolve.
    assert_eq!(
        rig.bad_field(worktree(json!("no-such-branch"))).await?,
        ScheduleField::BaseBranch
    );

    // The same worktree schedule is fine with a real base, or none (the default branch).
    for base in [json!("release"), Value::Null] {
        let mut edit = worktree(base);
        edit["access"] = json!("fullAccess");
        rig.create(edit).await?;
    }
    // Nothing was saved by the refusals: the two worktree schedules and the one with commands.
    let listed: Vec<ScheduleListItem> = rig.call("scheduling.list", json!({})).await?;
    assert_eq!(listed.len(), 3);
    Ok(())
}

#[tokio::test]
async fn preview_lists_five_fires_and_refuses_a_bad_timing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let preview: SchedulePreview = rig
        .call(
            "scheduling.preview",
            json!({
                "spec": {"kind": "atTime", "time": "09:00", "weekdays": ["mon","tue","wed","thu","fri"]},
                "timezone": "Europe/Berlin",
            }),
        )
        .await?;
    assert_eq!(preview.next_fires.len(), 5);
    assert!(preview.next_fires.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(preview.description, "Weekdays at 09:00 (Europe/Berlin)");

    let every: SchedulePreview = rig
        .call(
            "scheduling.preview",
            json!({"spec": {"kind": "interval", "every": 30, "unit": "minutes"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(every.next_fires.len(), 5);
    assert_eq!(every.next_fires[1].0 - every.next_fires[0].0, 30 * 60_000);

    let once: SchedulePreview = rig
        .call(
            "scheduling.preview",
            json!({"spec": {"kind": "once", "at": "2999-01-01T09:00"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(once.next_fires.len(), 1);

    let cron: SchedulePreview = rig
        .call(
            "scheduling.preview",
            json!({"spec": {"kind": "cron", "expression": "0 9 1,15 * *"}, "timezone": "Europe/Berlin"}),
        )
        .await?;
    assert_eq!(cron.next_fires.len(), 5);
    assert!(cron.next_fires.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        cron.description,
        "On days 1, 15 of the month at 09:00 (Europe/Berlin)"
    );
    for bad in ["* * * * *", "0 0 9 * * *", "0 0 30 2 *", "nonsense"] {
        let err = rig
            .refused(
                "scheduling.preview",
                json!({"spec": {"kind": "cron", "expression": bad}, "timezone": "UTC"}),
            )
            .await?;
        assert_eq!(
            FieldError::from_error(&err).map(|f| f.field),
            Some(ScheduleField::Spec),
            "{bad}"
        );
    }

    let err = rig
        .refused(
            "scheduling.preview",
            json!({"spec": {"kind": "interval", "every": 1, "unit": "minutes"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(
        FieldError::from_error(&err).map(|f| f.field),
        Some(ScheduleField::Spec)
    );
    let err = rig
        .refused(
            "scheduling.preview",
            json!({"spec": {"kind": "interval", "every": 1, "unit": "hours"}, "timezone": "Nope"}),
        )
        .await?;
    assert_eq!(
        FieldError::from_error(&err).map(|f| f.field),
        Some(ScheduleField::Timezone)
    );
    Ok(())
}

#[tokio::test]
async fn run_now_writes_a_run_that_can_be_cancelled_and_listed() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({"enabled": false})).await?;
    let id = created.schedule.id;
    let before = created.schedule.next_fire_at;

    let started: ScheduleRunStarted = rig.call("scheduling.runNow", json!({"id": id})).await?;
    assert_eq!(started.run.trigger.as_str(), "runNow");
    assert_eq!(started.run.status.as_str(), "QUEUED");
    assert_eq!(started.run.turn_id, Some(started.turn.id));
    assert_eq!(started.run.chat_id, Some(started.chat.id));
    assert!(!started.queued);
    assert_eq!(started.chat.schedule_id, Some(id));

    // A second run now overlaps the first on purpose.
    let second: ScheduleRunStarted = rig.call("scheduling.runNow", json!({"id": id})).await?;
    assert_ne!(second.run.id, started.run.id);

    // The turn has its job but has not started: it is cancelled at once.
    let cancelled: ot_api::domain::ScheduleRun = rig
        .call("scheduling.cancelRun", json!({"runId": started.run.id}))
        .await?;
    assert_eq!(cancelled.status.as_str(), "CANCELLED");
    // Cancelling a settled run changes nothing.
    let again: ot_api::domain::ScheduleRun = rig
        .call("scheduling.cancelRun", json!({"runId": started.run.id}))
        .await?;
    assert_eq!(again.status.as_str(), "CANCELLED");

    let page: Page<ot_api::domain::ScheduleRun> = rig
        .call("scheduling.runs", json!({"scheduleId": id, "limit": 1}))
        .await?;
    assert_eq!(page.items.len(), 1);
    let next = page.next.ok_or_else(|| anyhow::anyhow!("a second page"))?;
    let rest: Page<ot_api::domain::ScheduleRun> = rig
        .call(
            "scheduling.runs",
            json!({"scheduleId": id, "after": next, "limit": 1}),
        )
        .await?;
    assert_eq!(rest.items.len(), 1);
    assert_ne!(rest.items[0].id, page.items[0].id);
    assert!(rest.next.is_none());

    let item: Option<ScheduleListItem> = rig.call("scheduling.get", json!({"id": id})).await?;
    let item = item.ok_or_else(|| anyhow::anyhow!("schedule"))?;
    assert!(item.last_run.is_some());
    // Run now leaves the clock alone.
    assert_eq!(item.schedule.next_fire_at, before);

    let err = rig
        .refused(
            "scheduling.cancelRun",
            json!({"runId": ot_api::domain::ScheduleRunId::new_v7()}),
        )
        .await?;
    assert_eq!(err.code(), codes::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn the_list_stream_carries_changes_and_runs() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let mut sub = rig
        .module
        .subscribe_unbounded("scheduling.subscribeList", params(json!({}))?)
        .await?;
    let created = rig.create(json!({})).await?;
    let id = created.schedule.id;
    let change: ScheduleListChanged = next(&mut sub).await?;
    assert_eq!(change.item.schedule.id, id);
    assert!(change.item.last_run.is_none());

    let started: ScheduleRunStarted = rig.call("scheduling.runNow", json!({"id": id})).await?;
    // The fire writes the run and its settle later; read until the run shows.
    let mut seen = None;
    for _ in 0..4 {
        let change: ScheduleListChanged = next(&mut sub).await?;
        if let Some(run) = change.item.last_run {
            seen = Some(run);
            break;
        }
    }
    assert_eq!(seen.map(|run| run.id), Some(started.run.id));

    let _: ScheduleListItem = rig.call("scheduling.delete", json!({"id": id})).await?;
    let change: ScheduleListChanged = next(&mut sub).await?;
    assert!(change.item.schedule.deleted_at.is_some());
    Ok(())
}
