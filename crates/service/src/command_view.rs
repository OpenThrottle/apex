//! Reading a command run (plan 735b50a9): its steps, questions and threads, and its log, in pages
//! or as it is written.

use std::pin::pin;
use std::time::Duration;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use ot_api::domain::{AutomationId, AutomationRun, AutomationRunId, ChatListItem};
use ot_api::{
    ApiError, Base64Bytes, COMMAND_EVENT_MAX, COMMAND_LOG_PAGE_DEFAULT, CommandLogEvent,
    CommandLogPage, CommandRunDetail, CommandRunEvent, CommandStepOutput, RpcResult,
    command_log_page_limit,
};
use ot_store::{Change, EntityChanged};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::Service;
use crate::command_log::{read_from, read_page};
use crate::rpc::store_error;

/// How often a followed log is looked at. The file is the only thing its writer and its readers
/// share, so one that follows costs the command nothing.
const LOOK_AGAIN: Duration = Duration::from_millis(200);
/// The most of a log in one message.
const CHUNK: u64 = 256 * 1024;

/// Wait until it is time to look at the log again; `true` when the run may have changed too.
async fn look_again(changes: &mut broadcast::Receiver<EntityChanged>, of: AutomationId) -> bool {
    let mut sleep = pin!(tokio::time::sleep(LOOK_AGAIN));
    loop {
        tokio::select! {
            () = &mut sleep => return false,
            change = changes.recv() => match change {
                Ok(EntityChanged { change: Change::AutomationRunChanged(id), .. }) if id == of => {
                    return true;
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => return true,
                Err(RecvError::Closed) => {
                    sleep.await;
                    return true;
                }
            },
        }
    }
}

impl Service {
    async fn command_run(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun> {
        self.store
            .get_automation_run(run_id)
            .await
            .map_err(store_error)?
            .filter(|run| run.command.is_some())
            .ok_or_else(|| ApiError::NotFound("command run".to_owned()).into())
    }

    pub(crate) async fn command_chats(
        &self,
        run_id: AutomationRunId,
    ) -> RpcResult<Vec<ChatListItem>> {
        let mut chats = Vec::new();
        for id in self
            .store
            .command_run_chats(run_id)
            .await
            .map_err(store_error)?
        {
            chats.extend(self.store.get_chat(id).await.map_err(store_error)?);
        }
        self.store.chat_items(chats).await.map_err(store_error)
    }

    pub(crate) async fn command_detail(
        &self,
        run_id: AutomationRunId,
    ) -> RpcResult<CommandRunDetail> {
        let run = self.command_run(run_id).await?;
        let automation = self
            .store
            .get_automation(run.automation_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("automation".to_owned()))?;
        Ok(CommandRunDetail {
            automation_name: automation.draft.name,
            steps: self
                .store
                .command_step_items(&run)
                .await
                .map_err(store_error)?,
            questions: self
                .store
                .command_questions(run_id)
                .await
                .map_err(store_error)?,
            chats: self.command_chats(run_id).await?,
            run,
        })
    }

    pub(crate) async fn command_step_output(
        &self,
        run_id: AutomationRunId,
        name: &str,
    ) -> RpcResult<CommandStepOutput> {
        let step = self
            .store
            .get_command_step(run_id, name)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("finished step {name:?}")))?;
        Ok(CommandStepOutput {
            output: Base64Bytes(step.output),
            truncated: step.output_truncated,
        })
    }

    pub(crate) async fn command_event_text(
        &self,
        run_id: AutomationRunId,
    ) -> RpcResult<CommandRunEvent> {
        self.command_run(run_id).await?;
        let mut bytes = match tokio::fs::read(self.command_event(run_id)).await {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(CommandRunEvent {
                    text: None,
                    truncated: false,
                });
            }
            Err(err) => {
                return Err(
                    ApiError::Internal(format!("could not read the run's event: {err}")).into(),
                );
            }
        };
        let truncated = bytes.len() > COMMAND_EVENT_MAX;
        bytes.truncate(COMMAND_EVENT_MAX);
        Ok(CommandRunEvent {
            text: Some(String::from_utf8_lossy(&bytes).into_owned()),
            truncated,
        })
    }

    pub(crate) async fn command_log_page(
        &self,
        run_id: AutomationRunId,
        before: Option<u64>,
        limit: Option<u32>,
    ) -> RpcResult<CommandLogPage> {
        self.command_run(run_id).await?;
        let path = self.command_log(run_id);
        let limit = command_log_page_limit(limit);
        let page = tokio::task::spawn_blocking(move || read_page(&path, before, limit)).await;
        page.map_err(std::io::Error::other)
            .flatten()
            .map_err(|err| {
                ApiError::Internal(format!("could not read the run's log: {err}")).into()
            })
    }

    /// Send a run's log from `from` on, or from its last page, until the run has ended.
    pub(crate) async fn follow_command_log(
        &self,
        pending: PendingSubscriptionSink,
        run_id: AutomationRunId,
        from: Option<u64>,
    ) -> SubscriptionResult {
        // Before the first look at the run, so that its end is not missed.
        let mut changes = self.store.subscribe_changes();
        let run = match self.command_run(run_id).await {
            Ok(run) => run,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let from = match from {
            Some(from) => from,
            None => {
                let page = self
                    .command_log_page(run_id, None, Some(COMMAND_LOG_PAGE_DEFAULT))
                    .await;
                match page {
                    Ok(page) => page.start,
                    Err(err) => {
                        pending.reject(err).await;
                        return Ok(());
                    }
                }
            }
        };
        let sink = pending.accept().await?;
        let send = |event: CommandLogEvent| serde_json::value::to_raw_value(&event);
        let mut next = from;
        let mut open = run.status.is_open();
        loop {
            // A run settles after the last of its output is in the log, so what is there after it
            // was seen settled is all of it.
            loop {
                let path = self.command_log(run_id);
                let (start, data) =
                    tokio::task::spawn_blocking(move || read_from(&path, next, CHUNK)).await??;
                next = start + data.len() as u64;
                if data.is_empty() {
                    break;
                }
                let data = Base64Bytes(data);
                sink.send(send(CommandLogEvent::Data { start, data })?)
                    .await?;
            }
            if !open {
                sink.send(send(CommandLogEvent::Ended)?).await?;
                return Ok(());
            }
            let changed = tokio::select! {
                changed = look_again(&mut changes, run.automation_id) => changed,
                () = sink.closed() => return Ok(()),
            };
            if changed {
                open = self
                    .store
                    .get_automation_run(run_id)
                    .await
                    .map_err(store_error)?
                    .is_some_and(|run| run.status.is_open());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jsonrpsee::Methods;
    use jsonrpsee::core::params::ObjectParams;
    use ot_api::domain::{
        ApprovalState, AutomationRunStatus as Status, AutomationRunTrigger, CheckoutKind, DeviceId,
        DevicePreset, NewCheckout, NewRepository, UnixMillis,
    };
    use ot_api::{AutomationListItem, AutomationRunStarted, CommandAskState, CommandStepState};
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::{Caller, Config};

    const PATIENCE: Duration = Duration::from_secs(60);
    /// Prints a line, and another once `work/go` is there.
    const WAITS: &str = "echo one; until [ -e go ]; do sleep 0.02; done; echo two";

    struct Rig {
        _dir: tempfile::TempDir,
        work: PathBuf,
        service: Service,
        user: Methods,
        phone: Methods,
        agent: Methods,
        workspace: Value,
    }

    fn params(value: Value) -> anyhow::Result<ObjectParams> {
        let mut object = ObjectParams::new();
        for (name, value) in value.as_object().into_iter().flatten() {
            object.insert(name, value)?;
        }
        Ok(object)
    }

    async fn call<T: DeserializeOwned + Clone>(
        client: &Methods,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        Ok(client.call(method, params(value)?).await?)
    }

    async fn refused(client: &Methods, method: &str, value: Value) -> anyhow::Result<String> {
        match call::<Value>(client, method, value).await {
            Ok(done) => anyhow::bail!("{method} was not refused: {done}"),
            Err(err) => Ok(err.to_string()),
        }
    }

    impl Rig {
        async fn start() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let base = ot_platform::files::canonicalize(dir.path())?;
            let work = base.join("work");
            std::fs::create_dir_all(&work)?;
            let config = Config {
                model_dir: base.join("no-model"),
                run_scheduler: false,
                ..Config::default()
            };
            let service = Service::open(&base.join("otd.db"), config).await?;
            let repository = service
                .store
                .register_repository(NewRepository {
                    name: "apex".to_owned(),
                    ..NewRepository::default()
                })
                .await?;
            let checkout = service
                .store
                .register_checkout(NewCheckout {
                    repository_id: repository.id,
                    kind: CheckoutKind::Primary,
                    path: work.display().to_string(),
                    branch: None,
                    display_name: None,
                    foreign_skill_injection_enabled: false,
                    managed: false,
                })
                .await?;
            Ok(Self {
                _dir: dir,
                work,
                user: service.methods_for(Caller::Local)?,
                // Every scope a paired device can hold.
                phone: service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes()),
                agent: service.methods_for(Caller::LEGACY_AGENT)?,
                service,
                workspace: json!({
                    "kind": "checkout", "repositoryId": repository.id, "checkoutId": checkout.id,
                }),
            })
        }

        fn command(&self, line: &str) -> Value {
            json!({
                "name": "Build",
                "action": {"kind": "command", "command": line},
                "workspace": self.workspace,
                "spec": {"kind": "interval", "every": 5, "unit": "minutes"},
                "timezone": "UTC",
            })
        }

        fn prompt(&self) -> Value {
            json!({
                "name": "Triage",
                "prompt": "Triage the inbox",
                "driver": "claude",
                "access": "autoAcceptEdits",
                "workspace": self.workspace,
                "spec": {"kind": "interval", "every": 5, "unit": "minutes"},
                "timezone": "UTC",
                "timeoutMinutes": 60,
            })
        }

        async fn create(&self, by: &Methods, draft: Value) -> anyhow::Result<AutomationListItem> {
            call(by, "automation.create", json!({"automation": draft})).await
        }

        async fn wait_for(&self, run: &AutomationRun, status: Status) -> anyhow::Result<()> {
            let deadline = tokio::time::Instant::now() + PATIENCE;
            loop {
                let now = self.service.store.get_automation_run(run.id).await?;
                let now = now.ok_or_else(|| anyhow::anyhow!("the run is gone"))?;
                if now.status == status {
                    return Ok(());
                }
                anyhow::ensure!(
                    tokio::time::Instant::now() < deadline,
                    "it is {:?}, not {status:?}: {:?}",
                    now.status,
                    now.outcome
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    #[tokio::test]
    async fn only_the_user_here_makes_or_changes_what_issues_and_pull_requests_start()
    -> anyhow::Result<()> {
        let rig = Rig::start().await?;
        for kind in ["issueOpened", "pullRequestOpened"] {
            let mut item = rig.prompt();
            item["spec"] = json!({"kind": kind});
            let theirs = rig.create(&rig.user, item.clone()).await?.automation;
            let clock = rig.create(&rig.phone, rig.prompt()).await?.automation;
            for (by, why) in [
                (&rig.agent, "an agent may not"),
                (&rig.phone, "only a local client may"),
            ] {
                for (method, args) in [
                    ("automation.create", json!({"automation": item})),
                    (
                        "automation.update",
                        json!({"id": clock.id, "automation": item}),
                    ),
                    (
                        "automation.update",
                        json!({"id": theirs.id, "automation": rig.prompt()}),
                    ),
                    ("automation.delete", json!({"id": theirs.id})),
                ] {
                    let said = refused(by, method, args).await?;
                    assert!(said.contains(why), "{kind} {method}: {said}");
                }
            }
            // A phone may stop one.
            let off: AutomationListItem = call(
                &rig.phone,
                "automation.setEnabled",
                json!({"id": theirs.id, "enabled": false}),
            )
            .await?;
            assert!(!off.automation.enabled);
            refused(&rig.user, "automation.runNow", json!({"id": theirs.id})).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_device_may_not_make_or_change_what_runs_a_command() -> anyhow::Result<()> {
        let rig = Rig::start().await?;
        let phone = &rig.phone;
        let theirs = rig.create(&rig.user, rig.command("make")).await?.automation;
        let prompt = rig.create(phone, rig.prompt()).await?.automation;
        let mut renamed = rig.command("make");
        renamed["name"] = json!("Renamed");

        for (method, args) in [
            (
                "automation.create",
                json!({"automation": rig.command("make")}),
            ),
            (
                "automation.update",
                json!({"id": theirs.id, "automation": renamed}),
            ),
            // Neither out of a command nor into one.
            (
                "automation.update",
                json!({"id": theirs.id, "automation": rig.prompt()}),
            ),
            (
                "automation.update",
                json!({"id": prompt.id, "automation": rig.command("make")}),
            ),
            (
                "automation.addAllowedCommand",
                json!({"id": theirs.id, "command": "git status"}),
            ),
            ("automation.duplicate", json!({"id": theirs.id})),
            (
                "automation.setEnabled",
                json!({"id": theirs.id, "enabled": true}),
            ),
            ("automation.approve", json!({"id": theirs.id})),
            ("automation.delete", json!({"id": theirs.id})),
        ] {
            let said = refused(phone, method, args).await?;
            assert!(said.contains("runs a command"), "{method}: {said}");
        }
        let store = &rig.service.store;
        assert_eq!(store.get_automation(theirs.id).await?, Some(theirs.clone()));
        assert_eq!(store.get_automation(prompt.id).await?, Some(prompt.clone()));

        // A prompt's stays the device's to change, and it may stop a command's.
        let mut changed = rig.prompt();
        changed["name"] = json!("Triage v2");
        let _: AutomationListItem = call(
            phone,
            "automation.update",
            json!({"id": prompt.id, "automation": changed}),
        )
        .await?;
        let off: AutomationListItem = call(
            phone,
            "automation.setEnabled",
            json!({"id": theirs.id, "enabled": false}),
        )
        .await?;
        assert!(!off.automation.enabled);
        Ok(())
    }

    #[tokio::test]
    async fn a_device_runs_answers_cancels_and_resumes_a_command() -> anyhow::Result<()> {
        let rig = Rig::start().await?;
        let phone = &rig.phone;
        let id = rig
            .create(&rig.user, rig.command(WAITS))
            .await?
            .automation
            .id;
        let started: AutomationRunStarted =
            call(phone, "automation.runNow", json!({"id": id})).await?;
        let run = started.run;
        rig.wait_for(&run, Status::Running).await?;
        rig.service
            .store
            .save_command_step(run.id, "one", "make", b"made", false, UnixMillis::now())
            .await?;

        let ask = json!({"ask": {
            "runId": run.id, "name": "ship", "title": "Ship it?", "choices": ["yes", "no"],
            "timeoutMs": null, "pid": std::process::id(),
        }});
        let answer = json!({"runId": run.id, "name": "ship", "choice": "yes", "note": null});
        let (asked, answered) = tokio::join!(
            call::<CommandAskState>(&rig.user, "commandRuns.ask", ask),
            async {
                rig.wait_for(&run, Status::Waiting).await?;
                refused(&rig.agent, "commandRuns.answer", answer.clone()).await?;
                call::<Value>(phone, "commandRuns.answer", answer.clone()).await
            }
        );
        answered?;
        assert!(matches!(asked?, CommandAskState::Answered { .. }));
        rig.wait_for(&run, Status::Running).await?;

        let args = json!({"runId": run.id});
        let detail: CommandRunDetail = call(phone, "commandRuns.get", args.clone()).await?;
        assert_eq!(detail.automation_name, "Build");
        let event: CommandRunEvent = call(phone, "commandRuns.event", args.clone()).await?;
        let event: Value = serde_json::from_str(event.text.as_deref().unwrap_or_default())?;
        assert_eq!(event["trigger"], "runNow");
        assert_eq!(event["runId"], json!(run.id));
        std::fs::remove_file(rig.service.command_event(run.id))?;
        let gone: CommandRunEvent = call(phone, "commandRuns.event", args.clone()).await?;
        assert_eq!(gone.text, None);
        assert_eq!(detail.steps.len(), 1);
        assert_eq!(
            detail.steps[0].state,
            CommandStepState::Finished {
                output_bytes: 4,
                truncated: false
            }
        );
        let choice = detail.questions[0].answer.as_ref().map(|a| &*a.choice);
        assert_eq!(choice, Some("yes"));
        assert!(detail.chats.is_empty());
        let step = json!({"runId": run.id, "name": "one"});
        let output: CommandStepOutput = call(phone, "commandRuns.stepOutput", step).await?;
        assert_eq!(output.output.0, b"made");

        let _: AutomationRun = call(phone, "automation.cancelRun", args.clone()).await?;
        rig.wait_for(&run, Status::Cancelled).await?;
        let _: AutomationRun = call(phone, "automation.resumeRun", args.clone()).await?;
        rig.wait_for(&run, Status::Running).await?;
        std::fs::write(rig.work.join("go"), "")?;
        rig.wait_for(&run, Status::Completed).await?;
        let page: CommandLogPage = call(phone, "commandRuns.log", args.clone()).await?;
        assert!(String::from_utf8_lossy(&page.data.0).contains("two\n"));

        for method in ["commandRuns.get", "commandRuns.log", "automation.resumeRun"] {
            refused(&rig.agent, method, args.clone()).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_agents_command_waits_for_approval_and_a_webhook_is_never_its() -> anyhow::Result<()>
    {
        let rig = Rig::start().await?;
        let agent = &rig.agent;
        let mut draft = rig.command("touch ran");
        draft["idempotencyKey"] = json!("k");
        let made = rig.create(agent, draft.clone()).await?.automation;
        assert_eq!(made.approval_state, ApprovalState::Pending);
        assert!(!made.enabled);
        let id = json!({"id": made.id});
        refused(agent, "automation.runNow", id.clone()).await?;
        refused(agent, "automation.approve", id.clone()).await?;
        let later = UnixMillis(UnixMillis::now().0 + 60 * 60 * 1000);
        assert!(rig.service.scheduler_tick(later).await?.fired.is_empty());

        let mut webhook = draft.clone();
        webhook["spec"] = json!({"kind": "webhook"});
        webhook["idempotencyKey"] = json!("k2");
        let said = refused(agent, "automation.create", json!({"automation": webhook})).await?;
        assert!(said.contains("webhook"), "{said}");
        let change = json!({"id": made.id, "automation": webhook});
        let said = refused(agent, "automation.update", change).await?;
        assert!(said.contains("webhook"), "{said}");
        let both = json!({"automation": webhook, "webhook": {}});
        refused(agent, "automation.createWebhook", both).await?;

        let runs = rig.service.store.page_automation_runs(made.id, None, 10);
        assert!(runs.await?.items.is_empty());
        assert!(!rig.work.join("ran").exists());

        // Approved by the user, it runs.
        let _: AutomationListItem = call(&rig.user, "automation.approve", id.clone()).await?;
        let started: AutomationRunStarted = call(agent, "automation.runNow", id).await?;
        assert_eq!(started.run.trigger, AutomationRunTrigger::RunNow);
        rig.wait_for(&started.run, Status::Completed).await?;
        assert!(rig.work.join("ran").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_second_client_follows_the_log_while_the_command_runs() -> anyhow::Result<()> {
        let rig = Rig::start().await?;
        let id = rig
            .create(&rig.user, rig.command(WAITS))
            .await?
            .automation
            .id;
        let started: AutomationRunStarted =
            call(&rig.user, "automation.runNow", json!({"id": id})).await?;
        let run = started.run;
        let mut log = rig
            .phone
            .subscribe(
                "commandRuns.subscribeLog",
                params(json!({"runId": run.id, "from": 0}))?,
                16,
            )
            .await?;
        let mut seen = Vec::new();
        let mut ended = false;
        while let Some(event) = tokio::time::timeout(PATIENCE, log.next()).await? {
            match event?.0 {
                CommandLogEvent::Data { start, data } => {
                    assert_eq!(start, seen.len() as u64);
                    seen.extend(data.0);
                    let text = String::from_utf8_lossy(&seen).into_owned();
                    if text.contains("one\n") && !rig.work.join("go").exists() {
                        // Read while it runs: it cannot end before this.
                        assert!(!text.contains("two\n"));
                        rig.wait_for(&run, Status::Running).await?;
                        std::fs::write(rig.work.join("go"), "")?;
                    }
                }
                CommandLogEvent::Ended => {
                    ended = true;
                    break;
                }
            }
        }
        assert!(ended);
        rig.wait_for(&run, Status::Completed).await?;
        let page: CommandLogPage =
            call(&rig.phone, "commandRuns.log", json!({"runId": run.id})).await?;
        assert_eq!((page.start, page.end), (0, seen.len() as u64));
        assert_eq!(page.data.0, seen);
        assert!(String::from_utf8_lossy(&seen).ends_with("two\n"));
        Ok(())
    }
}
