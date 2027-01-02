//! The `automation.*` methods in process: save-time validation with typed field errors, the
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
    AllowedCommandGrant, AutomationField, AutomationListChanged, AutomationListItem,
    AutomationPreview, AutomationRunStarted, FieldError, OtApiServer as _, Page, codes,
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
        let base = ot_platform::files::canonicalize(dir.path())?;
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
    async fn bad_field(&self, edit: Value) -> anyhow::Result<AutomationField> {
        let mut draft = self.draft();
        if let (Value::Object(draft), Value::Object(edit)) = (&mut draft, edit) {
            draft.extend(edit);
        }
        let err = self
            .refused("automation.create", json!({"automation": draft}))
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

    async fn create(&self, edit: Value) -> anyhow::Result<AutomationListItem> {
        let mut draft = self.draft();
        if let (Value::Object(draft), Value::Object(edit)) = (&mut draft, edit) {
            draft.extend(edit);
        }
        self.call("automation.create", json!({"automation": draft}))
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
async fn automations_are_created_edited_duplicated_and_deleted() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let notified = rig.service.automation_changed();
    let created = rig.create(json!({})).await?;
    assert_eq!(created.description, "Mon, Tue at 09:00 (Europe/Berlin)");
    assert!(created.automation.enabled);
    assert!(created.automation.next_fire_at.is_some());
    assert!(created.last_run.is_none());
    // The scheduler is told, and the permit is kept for a waiter that comes later.
    tokio::time::timeout(Duration::from_secs(1), notified.notified()).await?;

    let listed: Vec<AutomationListItem> = rig.call("automation.list", json!({})).await?;
    assert_eq!(listed.len(), 1);
    let id = created.automation.id;
    let got: Option<AutomationListItem> = rig.call("automation.get", json!({"id": id})).await?;
    assert_eq!(got.map(|item| item.automation.id), Some(id));

    let mut edited = rig.draft();
    edited["name"] = json!("Evening triage");
    let updated: AutomationListItem = rig
        .call("automation.update", json!({"id": id, "automation": edited}))
        .await?;
    assert_eq!(updated.automation.draft.name, "Evening triage");
    tokio::time::timeout(Duration::from_secs(1), notified.notified()).await?;

    let copy: AutomationListItem = rig.call("automation.duplicate", json!({"id": id})).await?;
    assert!(!copy.automation.enabled);
    assert_eq!(copy.automation.draft.name, "Evening triage (copy)");
    assert_eq!(copy.automation.next_fire_at, None);

    let on: AutomationListItem = rig
        .call(
            "automation.setEnabled",
            json!({"id": copy.automation.id, "enabled": true}),
        )
        .await?;
    assert!(on.automation.next_fire_at.is_some());
    let off: AutomationListItem = rig
        .call(
            "automation.setEnabled",
            json!({"id": copy.automation.id, "enabled": false}),
        )
        .await?;
    assert_eq!(off.automation.next_fire_at, None);

    let gone: AutomationListItem = rig.call("automation.delete", json!({"id": id})).await?;
    assert!(gone.automation.deleted_at.is_some());
    let listed: Vec<AutomationListItem> = rig.call("automation.list", json!({})).await?;
    assert_eq!(listed.len(), 1);
    // A deleted automation can be read but not edited.
    let err = rig
        .refused(
            "automation.update",
            json!({"id": id, "automation": rig.draft()}),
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
        AutomationField::Name
    );
    assert_eq!(
        rig.bad_field(json!({"prompt": ""})).await?,
        AutomationField::Prompt
    );
    // A command names its own fields, and no driver or prompt is asked of it.
    let command = |line: &str| json!({"kind": "command", "command": line});
    assert_eq!(
        rig.bad_field(json!({"action": command(" ")})).await?,
        AutomationField::Command
    );
    assert_eq!(
        rig.bad_field(json!({"action": command("make"), "timeoutMinutes": 1441}))
            .await?,
        AutomationField::Timeout
    );
    assert_eq!(
        rig.bad_field(json!({
            "action": command("make"),
            "overlap": {"kind": "parallel", "limit": 2},
        }))
        .await?,
        AutomationField::Overlap
    );
    let made = rig
        .create(
            json!({"action": command("make"), "prompt": "", "driver": "", "model": null,
                       "effort": null, "timeoutMinutes": 1440}),
        )
        .await?;
    assert_eq!(made.automation.draft.command(), Some("make"));
    assert_eq!(
        rig.bad_field(json!({"timezone": "Mars/Base"})).await?,
        AutomationField::Timezone
    );
    assert_eq!(
        rig.bad_field(json!({"allowedCommands": ["git status)"]}))
            .await?,
        AutomationField::AllowedCommands
    );
    assert_eq!(
        rig.bad_field(json!({"allowedCommands": ["bash -c *"]}))
            .await?,
        AutomationField::AllowedCommands
    );
    // Codex cannot take them: refused for it, kept for Claude.
    assert_eq!(
        rig.bad_field(json!({"driver": "codex", "allowedCommands": ["git status"]}))
            .await?,
        AutomationField::AllowedCommands
    );
    let kept = rig
        .create(json!({"allowedCommands": ["pnpm run social:x-post *"]}))
        .await?;
    assert_eq!(
        kept.automation.draft.allowed_commands,
        ["pnpm run social:x-post *"]
    );
    assert_eq!(
        rig.bad_field(json!({"timeoutMinutes": 0})).await?,
        AutomationField::Timeout
    );
    assert_eq!(
        rig.bad_field(json!({"timeoutMinutes": 241})).await?,
        AutomationField::Timeout
    );
    assert_eq!(
        rig.bad_field(json!({"spec": {"kind": "interval", "every": 2, "unit": "minutes"}}))
            .await?,
        AutomationField::Spec
    );
    assert_eq!(
        rig.bad_field(json!({"spec": {"kind": "once", "at": "2020-01-01T09:00"}}))
            .await?,
        AutomationField::Spec
    );
    assert_eq!(
        rig.bad_field(json!({"driver": "nope"})).await?,
        AutomationField::Driver
    );
    assert_eq!(
        rig.bad_field(json!({"model": "gpt-9"})).await?,
        AutomationField::Model
    );
    assert_eq!(
        rig.bad_field(json!({"effort": "extreme"})).await?,
        AutomationField::Effort
    );
    // Full access only with a new worktree per run.
    assert_eq!(
        rig.bad_field(json!({"access": "fullAccess"})).await?,
        AutomationField::Access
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
        AutomationField::Destination
    );
    // A checkout of another repository.
    assert_eq!(
        rig.bad_field(json!({"workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.other_checkout,
        }}))
        .await?,
        AutomationField::Workspace
    );
    assert_eq!(
        rig.bad_field(json!({"workspace": {
            "kind": "checkout", "repositoryId": RepositoryId::new_v7(), "checkoutId": rig.checkout,
        }}))
        .await?,
        AutomationField::Workspace
    );
    // The base branch must resolve.
    assert_eq!(
        rig.bad_field(worktree(json!("no-such-branch"))).await?,
        AutomationField::BaseBranch
    );

    // The same worktree automation is fine with a real base, or none (the default branch).
    for base in [json!("release"), Value::Null] {
        let mut edit = worktree(base);
        edit["access"] = json!("fullAccess");
        rig.create(edit).await?;
    }
    // Nothing was saved by the refusals: the two worktree automations, the one
    // with allowed commands and the command one.
    let listed: Vec<AutomationListItem> = rig.call("automation.list", json!({})).await?;
    assert_eq!(listed.len(), 4);
    Ok(())
}

#[tokio::test]
async fn allowed_command_forms_say_what_each_entry_grants_on_the_driver() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let forms: Vec<AllowedCommandGrant> = rig
        .call(
            "automation.allowedCommandForms",
            json!({"driver": "claude", "commands": ["git log *", "cargo xtask ci"]}),
        )
        .await?;
    // Claude takes every entry as it is.
    assert_eq!(
        forms
            .iter()
            .map(|f| (
                f.command.as_str(),
                f.effective.is_none() && f.refused.is_none()
            ))
            .collect::<Vec<_>>(),
        [("git log *", true), ("cargo xtask ci", true)]
    );
    // An agent that cannot allow commands per run, or an unknown one, refuses each.
    for driver in ["codex", "nope"] {
        let forms: Vec<AllowedCommandGrant> = rig
            .call(
                "automation.allowedCommandForms",
                json!({"driver": driver, "commands": ["git log *"]}),
            )
            .await?;
        assert!(
            matches!(forms.as_slice(), [f] if f.refused.is_some() && f.effective.is_none()),
            "{driver}: {forms:?}"
        );
    }
    Ok(())
}

/// The capability matrix PR2 and PR3 of plan 01a2804e left, as the automation editor reads it: each
/// entry's widened form (`Some`), or `None` when the agent takes it as it is, or `refused`.
#[tokio::test]
async fn allowed_command_forms_follow_each_agents_live_tested_allow_list() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let forms = |driver: &'static str, commands: &'static [&'static str]| {
        let rig = &rig;
        async move {
            let forms: Vec<AllowedCommandGrant> = rig
                .call(
                    "automation.allowedCommandForms",
                    json!({"driver": driver, "commands": commands}),
                )
                .await?;
            anyhow::Ok(
                forms
                    .into_iter()
                    .map(|f| match (f.effective, f.refused) {
                        (_, Some(_)) => "refused".to_owned(),
                        (Some(wider), None) => wider,
                        (None, None) => "exact".to_owned(),
                    })
                    .collect::<Vec<_>>(),
            )
        }
    };
    // Antigravity, Copilot and OpenCode ask the app over ACP (PR3), which enforces the list
    // exactly: Antigravity's own `command(…)` rules, which widen a bare entry, are not used, and
    // OpenCode's `?` wildcard no longer refuses an entry (a headless fork leaves it out).
    for driver in ["antigravity", "copilot", "opencode"] {
        assert_eq!(
            forms(driver, &["git log *", "git status", "echo a?c"]).await?,
            ["exact", "exact", "exact"],
            "{driver}"
        );
    }
    assert_eq!(forms("hermes", &["git log *"]).await?, ["exact"]);
    assert_eq!(forms("pi", &["git log *", "ls"]).await?, ["exact", "exact"]);
    // Failed their live tests: Cursor (a `VAR=…` prefix runs any program, and its ACP mode
    // drops the extra folders and cannot resume a headless chat), Grok (`--allow` limits nothing
    // headless, and its ACP mode runs the shell unasked), Codex (no per-run route to its rules),
    // Goose (full access only; its ACP shell request is not a shell call the app can match) and
    // Cline (its ACP mode cannot run a provider set up with `cline auth`).
    for driver in ["cursor", "grok", "codex", "goose", "cline"] {
        assert_eq!(
            forms(driver, &["git log *"]).await?,
            ["refused"],
            "{driver}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn preview_lists_five_fires_and_refuses_a_bad_timing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let preview: AutomationPreview = rig
        .call(
            "automation.preview",
            json!({
                "spec": {"kind": "atTime", "time": "09:00", "weekdays": ["mon","tue","wed","thu","fri"]},
                "timezone": "Europe/Berlin",
            }),
        )
        .await?;
    assert_eq!(preview.next_fires.len(), 5);
    assert!(preview.next_fires.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(preview.description, "Weekdays at 09:00 (Europe/Berlin)");

    let every: AutomationPreview = rig
        .call(
            "automation.preview",
            json!({"spec": {"kind": "interval", "every": 30, "unit": "minutes"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(every.next_fires.len(), 5);
    assert_eq!(every.next_fires[1].0 - every.next_fires[0].0, 30 * 60_000);

    let once: AutomationPreview = rig
        .call(
            "automation.preview",
            json!({"spec": {"kind": "once", "at": "2999-01-01T09:00"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(once.next_fires.len(), 1);

    let cron: AutomationPreview = rig
        .call(
            "automation.preview",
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
                "automation.preview",
                json!({"spec": {"kind": "cron", "expression": bad}, "timezone": "UTC"}),
            )
            .await?;
        assert_eq!(
            FieldError::from_error(&err).map(|f| f.field),
            Some(AutomationField::Spec),
            "{bad}"
        );
    }

    let err = rig
        .refused(
            "automation.preview",
            json!({"spec": {"kind": "interval", "every": 1, "unit": "minutes"}, "timezone": "UTC"}),
        )
        .await?;
    assert_eq!(
        FieldError::from_error(&err).map(|f| f.field),
        Some(AutomationField::Spec)
    );
    let err = rig
        .refused(
            "automation.preview",
            json!({"spec": {"kind": "interval", "every": 1, "unit": "hours"}, "timezone": "Nope"}),
        )
        .await?;
    assert_eq!(
        FieldError::from_error(&err).map(|f| f.field),
        Some(AutomationField::Timezone)
    );
    Ok(())
}

#[tokio::test]
async fn a_steer_automation_on_a_driver_that_cannot_steer_queues_and_says_why() -> anyhow::Result<()>
{
    let rig = Rig::start().await?;
    let created = rig
        .create(json!({
            "enabled": false,
            "driver": "codex",
            "destination": "chat",
            "whenBusy": "steer",
        }))
        .await?;
    let id = created.automation.id;
    assert_eq!(
        created.automation.draft.when_busy,
        ot_api::domain::WhenBusy::Steer
    );
    let store = rig.service.store();

    let first: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    store
        .start_chat_turn(first.turn.expect("a turn").id)
        .await?;
    let second: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    assert!(second.queued);

    let run = store
        .get_automation_run(second.run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no run"))?;
    let why = run.queued_reason.unwrap_or_default();
    assert!(
        why.contains("cannot take a message while it works"),
        "{why}"
    );
    // The first run, which was not busy, has no reason.
    let first_run = store.get_automation_run(first.run.id).await?;
    assert_eq!(first_run.and_then(|r| r.queued_reason), None);
    Ok(())
}

#[tokio::test]
async fn run_now_writes_a_run_that_can_be_cancelled_and_listed() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({"enabled": false})).await?;
    let id = created.automation.id;
    let before = created.automation.next_fire_at;

    let started: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    assert_eq!(started.run.trigger.as_str(), "runNow");
    assert_eq!(started.run.status.as_str(), "QUEUED");
    assert!(started.run.turn_id.is_some());
    assert_eq!(started.run.turn_id, started.turn.map(|turn| turn.id));
    let chat = started.chat.expect("a chat");
    assert_eq!(started.run.chat_id, Some(chat.id));
    assert!(!started.queued);
    assert_eq!(chat.automation_id, Some(id));

    // A second run now overlaps the first on purpose.
    let second: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    assert_ne!(second.run.id, started.run.id);

    // The turn has its job but has not started: it is cancelled at once.
    let cancelled: ot_api::domain::AutomationRun = rig
        .call("automation.cancelRun", json!({"runId": started.run.id}))
        .await?;
    assert_eq!(cancelled.status.as_str(), "CANCELLED");
    // Cancelling a settled run changes nothing.
    let again: ot_api::domain::AutomationRun = rig
        .call("automation.cancelRun", json!({"runId": started.run.id}))
        .await?;
    assert_eq!(again.status.as_str(), "CANCELLED");

    let page: Page<ot_api::domain::AutomationRun> = rig
        .call("automation.runs", json!({"automationId": id, "limit": 1}))
        .await?;
    assert_eq!(page.items.len(), 1);
    let next = page.next.ok_or_else(|| anyhow::anyhow!("a second page"))?;
    let rest: Page<ot_api::domain::AutomationRun> = rig
        .call(
            "automation.runs",
            json!({"automationId": id, "after": next, "limit": 1}),
        )
        .await?;
    assert_eq!(rest.items.len(), 1);
    assert_ne!(rest.items[0].id, page.items[0].id);
    assert!(rest.next.is_none());

    let item: Option<AutomationListItem> = rig.call("automation.get", json!({"id": id})).await?;
    let item = item.ok_or_else(|| anyhow::anyhow!("automation"))?;
    assert!(item.last_run.is_some());
    // Run now leaves the clock alone.
    assert_eq!(item.automation.next_fire_at, before);

    let err = rig
        .refused(
            "automation.cancelRun",
            json!({"runId": ot_api::domain::AutomationRunId::new_v7()}),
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
        .subscribe_unbounded("automation.subscribeList", params(json!({}))?)
        .await?;
    let created = rig.create(json!({})).await?;
    let id = created.automation.id;
    let change: AutomationListChanged = next(&mut sub).await?;
    assert_eq!(change.item.automation.id, id);
    assert!(change.item.last_run.is_none());

    let started: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    // The fire writes the run and its settle later; read until the run shows.
    let mut seen = None;
    for _ in 0..4 {
        let change: AutomationListChanged = next(&mut sub).await?;
        if let Some(run) = change.item.last_run {
            seen = Some(run);
            break;
        }
    }
    assert_eq!(seen.map(|run| run.id), Some(started.run.id));

    let _: AutomationListItem = rig.call("automation.delete", json!({"id": id})).await?;
    let change: AutomationListChanged = next(&mut sub).await?;
    assert!(change.item.automation.deleted_at.is_some());
    Ok(())
}

/// `automation.addAllowedCommand` with `command` on automation `id`.
async fn add_allowed(
    rig: &Rig,
    id: ot_api::domain::AutomationId,
    command: &str,
) -> anyhow::Result<AutomationListItem> {
    rig.call(
        "automation.addAllowedCommand",
        json!({"id": id, "command": command}),
    )
    .await
}

#[tokio::test]
async fn an_allowed_command_is_appended_without_moving_the_automation() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig
        .create(json!({
            "spec": {"kind": "interval", "every": 2, "unit": "hours"},
            "allowedCommands": ["git status"],
        }))
        .await?;
    let before = created.automation;
    // A re-anchor would move the anchor to a later millisecond.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let notified = rig.service.automation_changed();
    let added = add_allowed(&rig, before.id, "pnpm run social:x-post *").await?;
    tokio::time::timeout(Duration::from_secs(1), notified.notified()).await?;
    let after = added.automation;
    assert_eq!(
        after.draft.allowed_commands,
        ["git status", "pnpm run social:x-post *"]
    );
    assert_eq!(after.anchor_at, before.anchor_at);
    assert_eq!(after.next_fire_at, before.next_fire_at);
    assert_eq!(after.enabled, before.enabled);
    assert_eq!(after.approval_state, before.approval_state);
    assert!(after.updated_at > before.updated_at);
    // Everything else of the draft is as it was.
    let mut expected = before.draft.clone();
    expected
        .allowed_commands
        .clone_from(&after.draft.allowed_commands);
    assert_eq!(after.draft, expected);

    // An entry already on the list changes nothing, not even `updatedAt`.
    let again = add_allowed(&rig, before.id, "git status").await?;
    assert_eq!(again.automation, after);
    Ok(())
}

#[tokio::test]
async fn a_full_list_is_a_typed_conflict() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let full: Vec<String> = (0..20).map(|n| format!("echo step{n}")).collect();
    let created = rig.create(json!({"allowedCommands": full})).await?;
    let id = created.automation.id;
    let err = rig
        .refused(
            "automation.addAllowedCommand",
            json!({"id": id, "command": "git status"}),
        )
        .await?;
    assert_eq!(err.code(), codes::ALLOWED_COMMANDS_FULL);
    assert_eq!(
        ot_api::Conflict::from_error(&err),
        Some(ot_api::Conflict::AllowedCommandsFull { max: 20 })
    );
    // One already on a full list is still a no-op, not a refusal.
    let same = add_allowed(&rig, id, "echo step3").await?;
    assert_eq!(same.automation.draft.allowed_commands.len(), 20);
    Ok(())
}

#[tokio::test]
async fn a_refused_entry_or_driver_is_a_field_error() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({})).await?;
    let id = created.automation.id;
    for bad in [
        "git status && rm -rf /",
        "bash -c *",
        "git diff:*",
        "",
        "ls * x",
    ] {
        let err = rig
            .refused(
                "automation.addAllowedCommand",
                json!({"id": id, "command": bad}),
            )
            .await?;
        let field = FieldError::from_error(&err).ok_or_else(|| anyhow::anyhow!("no field"))?;
        assert_eq!(field.field, AutomationField::AllowedCommands, "{bad:?}");
    }

    // A driver that cannot allow a command per run is refused too. The store takes a codex
    // automation with no allowed commands; adding one is what fails.
    let mut draft = rig.draft();
    draft["driver"] = json!("codex");
    let new: ot_api::domain::NewAutomation = serde_json::from_value(draft)?;
    let codex = rig
        .service
        .store()
        .create_automation(new, ot_api::domain::UnixMillis::now())
        .await?;
    let err = rig
        .refused(
            "automation.addAllowedCommand",
            json!({"id": codex.id, "command": "git status"}),
        )
        .await?;
    let field = FieldError::from_error(&err).ok_or_else(|| anyhow::anyhow!("no field"))?;
    assert_eq!(field.field, AutomationField::AllowedCommands);
    let kept: Option<AutomationListItem> =
        rig.call("automation.get", json!({"id": codex.id})).await?;
    assert_eq!(
        kept.map(|item| item.automation.draft.allowed_commands),
        Some(Vec::new())
    );
    Ok(())
}

#[tokio::test]
async fn a_deleted_automation_takes_no_allowed_command() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({})).await?;
    let id = created.automation.id;
    let _: AutomationListItem = rig.call("automation.delete", json!({"id": id})).await?;
    let err = rig
        .refused(
            "automation.addAllowedCommand",
            json!({"id": id, "command": "git status"}),
        )
        .await?;
    assert_eq!(err.code(), codes::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn adding_an_allowed_command_keeps_an_agent_automation_s_approval() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let mut draft = rig.draft();
    draft["idempotencyKey"] = json!("poster");
    let new: ot_api::domain::NewAutomation = serde_json::from_value(draft.clone())?;
    let store = rig.service.store();
    let pending = store
        .create_automation_as_agent(new, ot_api::domain::UnixMillis::now())
        .await?;
    assert_eq!(
        pending.approval_state,
        ot_api::domain::ApprovalState::Pending
    );
    let added = add_allowed(&rig, pending.id, "git status").await?;
    assert_eq!(added.automation.draft.allowed_commands, ["git status"]);
    assert_eq!(
        added.automation.approval_state,
        ot_api::domain::ApprovalState::Pending
    );
    assert!(!added.automation.enabled);
    assert_eq!(added.automation.next_fire_at, None);

    // Approved, it stays approved and enabled.
    let approved: AutomationListItem = rig
        .call("automation.approve", json!({"id": pending.id}))
        .await?;
    assert!(approved.automation.enabled);
    let added = add_allowed(&rig, pending.id, "git log *").await?;
    assert_eq!(
        added.automation.approval_state,
        ot_api::domain::ApprovalState::Approved
    );
    assert!(added.automation.enabled);
    assert_eq!(added.automation.anchor_at, approved.automation.anchor_at);
    assert_eq!(
        added.automation.next_fire_at,
        approved.automation.next_fire_at
    );
    assert_eq!(
        added.automation.created_via,
        ot_api::domain::AutomationCreatedVia::Mcp
    );
    Ok(())
}

/// A run of automation `id` fired now, with its turn started as the runner would: the chat and turn.
async fn started_run(
    rig: &Rig,
    id: ot_api::domain::AutomationId,
) -> anyhow::Result<(ot_api::domain::ChatId, ot_api::domain::ChatTurnId)> {
    let started: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    let (chat, turn) = started
        .chat
        .zip(started.turn)
        .ok_or_else(|| anyhow::anyhow!("no chat turn"))?;
    rig.service.store().start_chat_turn(turn.id).await?;
    Ok((chat.id, turn.id))
}

/// The turn asks to run `command` as request `request`: the stored request.
async fn ask(
    rig: &Rig,
    turn: ot_api::domain::ChatTurnId,
    request: &str,
    command: &str,
) -> anyhow::Result<ot_api::domain::PermissionRequest> {
    Ok(rig
        .service
        .store()
        .record_permission_request(
            turn,
            request,
            "Bash",
            &json!({"command": command}),
            None,
            None,
        )
        .await?)
}

/// `chat.permission.respond` with `allowOnSchedule` and the picked scope, if any.
fn on_automation(
    chat: ot_api::domain::ChatId,
    turn: ot_api::domain::ChatTurnId,
    request: &str,
    rule: Option<Value>,
) -> Value {
    json!({
        "chatId": chat, "turnId": turn, "requestId": request,
        "decision": "allowOnSchedule", "rule": rule,
    })
}

async fn still_waiting(
    rig: &Rig,
    turn: ot_api::domain::ChatTurnId,
    request: &str,
) -> anyhow::Result<bool> {
    let stored = rig
        .service
        .store()
        .get_permission_request(turn, request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("request gone"))?;
    Ok(stored.answer.is_none())
}

async fn allowed_of(rig: &Rig, id: ot_api::domain::AutomationId) -> anyhow::Result<Vec<String>> {
    let item: Option<AutomationListItem> = rig.call("automation.get", json!({"id": id})).await?;
    Ok(item
        .ok_or_else(|| anyhow::anyhow!("automation"))?
        .automation
        .draft
        .allowed_commands)
}

#[tokio::test]
async fn allow_on_automation_adds_the_entry_answers_and_reaches_the_next_run() -> anyhow::Result<()>
{
    let rig = Rig::start().await?;
    let created = rig
        .create(json!({"enabled": false, "allowedCommands": ["git status"]}))
        .await?;
    let id = created.automation.id;
    let (chat, turn) = started_run(&rig, id).await?;
    ask(&rig, turn, "r1", "pnpm run social:x-post --today").await?;
    let prefix = json!({"tool": "Bash", "kind": "prefix", "value": "pnpm run social:x-post"});
    let () = rig
        .call(
            "chat.permission.respond",
            on_automation(chat, turn, "r1", Some(prefix)),
        )
        .await?;

    // The request is allowed by the user, the thread keeps the rule, the automation the entry.
    let store = rig.service.store();
    let answered = store
        .get_permission_request(turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("request"))?;
    assert_eq!(
        answered.answer,
        Some(ot_api::domain::PermissionAnswer::Allow)
    );
    assert_eq!(
        answered.decided_by,
        Some(ot_api::domain::PermissionResolvedBy::User)
    );
    let rules = store.list_chat_rules(chat).await?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].spec.value, "pnpm run social:x-post");
    assert_eq!(
        allowed_of(&rig, id).await?,
        ["git status", "pnpm run social:x-post *"]
    );

    // The automation's next run carries the entry, and its request is answered from it.
    let (_, next) = started_run(&rig, id).await?;
    assert_eq!(
        store.chat_turn_allowed_commands(next).await?,
        ["git status", "pnpm run social:x-post *"]
    );
    let asked = ask(&rig, next, "r2", "pnpm run social:x-post --today").await?;
    assert_eq!(
        asked.decided_by,
        Some(ot_api::domain::PermissionResolvedBy::Automation)
    );

    // The thread rule covers a later request of this turn: nobody is asked.
    let covered = ask(&rig, turn, "r3", "pnpm run social:x-post --tomorrow").await?;
    assert_eq!(
        covered.decided_by,
        Some(ot_api::domain::PermissionResolvedBy::Rule)
    );

    // An entry the automation already lists (added since this run fired) adds nothing and still
    // allows the request.
    add_allowed(&rig, id, "git log *").await?;
    ask(&rig, turn, "r4", "git log -1").await?;
    let family = json!({"tool": "Bash", "kind": "command", "value": "git log"});
    let () = rig
        .call(
            "chat.permission.respond",
            on_automation(chat, turn, "r4", Some(family)),
        )
        .await?;
    assert!(!still_waiting(&rig, turn, "r4").await?);
    assert_eq!(
        allowed_of(&rig, id).await?,
        ["git status", "pnpm run social:x-post *", "git log *"]
    );
    Ok(())
}

#[tokio::test]
async fn allow_on_automation_is_refused_on_the_user_s_own_follow_up() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({"enabled": false})).await?;
    let id = created.automation.id;
    let started: AutomationRunStarted = rig.call("automation.runNow", json!({"id": id})).await?;
    let _: ot_api::domain::AutomationRun = rig
        .call("automation.cancelRun", json!({"runId": started.run.id}))
        .await?;
    let chat = started.chat.expect("a chat");
    // The user writes in the thread the automation made: that turn is theirs, not the automation's.
    let store = rig.service.store();
    let follow_up = store
        .append_turn(ot_api::domain::NewChatTurn {
            chat_id: chat.id,
            prompt: "and post it".to_owned(),
            model: None,
            effort: None,
            access: ot_api::domain::ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(follow_up.id).await?;
    ask(&rig, follow_up.id, "r1", "git log").await?;
    let err = rig
        .refused(
            "chat.permission.respond",
            on_automation(chat.id, follow_up.id, "r1", None),
        )
        .await?;
    assert_eq!(err.code(), codes::INVALID);
    assert!(still_waiting(&rig, follow_up.id, "r1").await?);
    assert!(allowed_of(&rig, id).await?.is_empty());
    assert!(store.list_chat_rules(chat.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn allow_on_automation_is_refused_in_a_chat_no_automation_made() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let store = rig.service.store();
    let chat = store
        .create_chat(ot_api::domain::NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ot_api::domain::ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let turn = store
        .append_turn(ot_api::domain::NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ot_api::domain::ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(turn.id).await?;
    ask(&rig, turn.id, "r1", "git log").await?;
    let err = rig
        .refused(
            "chat.permission.respond",
            on_automation(chat.id, turn.id, "r1", None),
        )
        .await?;
    assert_eq!(err.code(), codes::INVALID);
    assert!(still_waiting(&rig, turn.id, "r1").await?);
    assert!(store.list_chat_rules(chat.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn allow_on_automation_refuses_a_compound_command_and_a_full_list() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let full: Vec<String> = (0..20).map(|n| format!("echo step{n}")).collect();
    let created = rig
        .create(json!({"enabled": false, "allowedCommands": full}))
        .await?;
    let id = created.automation.id;
    let (chat, turn) = started_run(&rig, id).await?;

    // A compound command forms no entry the automation could keep: nothing is answered.
    ask(&rig, turn, "r1", "git status && rm -rf build").await?;
    let err = rig
        .refused(
            "chat.permission.respond",
            on_automation(chat, turn, "r1", None),
        )
        .await?;
    assert!(
        [codes::INVALID, codes::INVALID_FIELD].contains(&err.code()),
        "{err:?}"
    );
    assert!(still_waiting(&rig, turn, "r1").await?);

    // A full list is the typed conflict, and the card stays open.
    let () = rig
        .call(
            "chat.permission.respond",
            json!({"chatId": chat, "turnId": turn, "requestId": "r1", "decision": "deny"}),
        )
        .await?;
    ask(&rig, turn, "r2", "git log --oneline").await?;
    let err = rig
        .refused(
            "chat.permission.respond",
            on_automation(chat, turn, "r2", None),
        )
        .await?;
    assert_eq!(err.code(), codes::ALLOWED_COMMANDS_FULL);
    assert!(still_waiting(&rig, turn, "r2").await?);
    assert_eq!(allowed_of(&rig, id).await?.len(), 20);
    assert!(rig.service.store().list_chat_rules(chat).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn allow_on_automation_of_a_deleted_automation_is_not_found() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.create(json!({"enabled": false})).await?;
    let id = created.automation.id;
    let (chat, turn) = started_run(&rig, id).await?;
    ask(&rig, turn, "r1", "git log").await?;
    rig.service
        .store()
        .delete_automation(id, ot_api::domain::UnixMillis::now())
        .await?;
    let err = rig
        .refused(
            "chat.permission.respond",
            on_automation(chat, turn, "r1", None),
        )
        .await?;
    assert_eq!(err.code(), codes::NOT_FOUND);
    assert!(still_waiting(&rig, turn, "r1").await?);
    Ok(())
}

/// `chat.permission.automationOffer` for request `request` of `turn`.
async fn offer(
    rig: &Rig,
    chat: ot_api::domain::ChatId,
    turn: ot_api::domain::ChatTurnId,
    request: &str,
) -> anyhow::Result<Option<ot_api::AutomationGrantOffer>> {
    rig.call(
        "chat.permission.automationOffer",
        json!({"chatId": chat, "turnId": turn, "requestId": request}),
    )
    .await
}

#[tokio::test]
async fn the_automation_offer_lists_the_scopes_the_driver_takes_or_says_why_none()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig
        .create(json!({"enabled": false, "name": "Daily poster"}))
        .await?;
    let id = created.automation.id;
    let (chat, turn) = started_run(&rig, id).await?;

    ask(&rig, turn, "r1", "git log --oneline").await?;
    let offered = offer(&rig, chat, turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no offer"))?;
    assert_eq!(offered.automation_id, id);
    assert_eq!(offered.automation_name, "Daily poster");
    let entries: Vec<&str> = offered.scopes.iter().map(|s| s.entry.as_str()).collect();
    assert_eq!(entries, ["git log --oneline", "git log *"]);
    assert!(offered.scopes.iter().all(|s| s.effective.is_none()));
    assert_eq!(
        (offered.refused, offered.full, offered.max),
        (None, false, 20)
    );

    // A compound command offers no scope, and says why.
    ask(&rig, turn, "r2", "git status && git log").await?;
    let compound = offer(&rig, chat, turn, "r2")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no offer"))?;
    assert!(compound.scopes.is_empty());
    assert!(compound.refused.is_some_and(|r| !r.is_empty()));

    // Not a shell command: nothing to offer.
    rig.service
        .store()
        .record_permission_request(
            turn,
            "r3",
            "Edit",
            &json!({"file_path": "/tmp/a"}),
            None,
            None,
        )
        .await?;
    assert_eq!(offer(&rig, chat, turn, "r3").await?, None);
    Ok(())
}

#[tokio::test]
async fn the_automation_offer_is_none_on_a_follow_up_and_marks_a_full_list() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let full: Vec<String> = (0..20).map(|n| format!("echo step{n}")).collect();
    let created = rig
        .create(json!({"enabled": false, "allowedCommands": full}))
        .await?;
    let id = created.automation.id;
    let (chat, turn) = started_run(&rig, id).await?;
    ask(&rig, turn, "r1", "git log").await?;
    let offered = offer(&rig, chat, turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no offer"))?;
    assert!(offered.full);

    let store = rig.service.store();
    let follow_up = store
        .append_turn(ot_api::domain::NewChatTurn {
            chat_id: chat,
            prompt: "and post it".to_owned(),
            model: None,
            effort: None,
            access: ot_api::domain::ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(follow_up.id).await?;
    ask(&rig, follow_up.id, "r2", "git log").await?;
    assert_eq!(offer(&rig, chat, follow_up.id, "r2").await?, None);
    Ok(())
}
