//! The scheduler in process (plan 9be2c046, D7 to D11): `Service::scheduler_tick` driven with a
//! manual clock, so no test waits for a fire time. The agent is a stand-in script behind a
//! `ClaudeDriver` (what `OT_CLAUDE_BIN` does for the daemon), so the real chat runner runs every
//! turn.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDriver;
use ot_api::domain::{
    AutomationId, AutomationRun, AutomationRunStatus, AutomationRunTrigger, CheckoutId,
    CheckoutKind, IssueTrackerKind, NewCheckout, NewRepository, RepositoryId, UnixMillis,
};
use ot_api::{AutomationListItem, OtApiServer as _, WakeSetting};
use ot_issues::FakeTracker;
use ot_power::FakePower;
use ot_service::{Clock as _, Config, Drivers, ManualClock, Service, UpdatesConfig, UsageSources};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::watch;

/// The longest a test waits for a run to reach a state. Generous on purpose: a passing test never
/// pays it, and a loaded machine has stalled spawning the fake agent CLI for over 15 s.
const PATIENCE: Duration = Duration::from_secs(60);

const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","total_cost_usd":0}"#;
const LIMIT_EVENT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1796065200,"rateLimitType":"five_hour"},"session_id":"s"}"#;
const LIMIT_RESULT: &str = r#"{"type":"result","subtype":"success","is_error":true,"result":"limit reached","session_id":"s","api_error_status":429,"total_cost_usd":0}"#;

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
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

/// `(year, month, day, hour, minute)` in UTC.
fn civil(at: UnixMillis) -> (i64, i64, i64, i64, i64) {
    let secs = at.0.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rem / 3600, rem % 3600 / 60)
}

fn at_time_spec(at: UnixMillis) -> Value {
    let (_, _, _, hour, minute) = civil(at);
    json!({"kind": "atTime", "time": format!("{hour:02}:{minute:02}"),
           "weekdays": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]})
}

pub(crate) fn once_spec(at: UnixMillis) -> Value {
    let (year, month, day, hour, minute) = civil(at);
    json!({"kind": "once", "at": format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}")})
}

pub(crate) fn every_five_minutes() -> Value {
    json!({"kind": "interval", "every": 5, "unit": "minutes"})
}

pub(crate) struct Rig {
    pub(crate) dir: Arc<tempfile::TempDir>,
    pub(crate) service: Service,
    pub(crate) module: RpcModule<Service>,
    pub(crate) clock: Arc<ManualClock>,
    pub(crate) repository: RepositoryId,
    pub(crate) checkout: CheckoutId,
    pub(crate) shutdown: watch::Sender<bool>,
    pub(crate) power: FakePower,
    /// Where every repository's issues and pull requests are, also after a restart.
    pub(crate) fake: Arc<FakeTracker>,
    /// Whether the workers started after the next restart also run the scheduler, and look for new
    /// issues and pull requests all the time.
    pub(crate) live: bool,
    updates: UpdatesConfig,
}

fn stand_in(dir: &Path) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let script = dir.join("fake-claude");
    let body = format!(
        "#!/bin/sh\nmode=$(cat '{dir}/mode')\ncase \"$mode\" in\n  usage) printf '%s\\n' '{LIMIT_EVENT}' '{LIMIT_RESULT}' ;;\n  hang) exec sleep 120 ;;\n  stream) cat '{dir}/stream' ;;\n  hear) head -n 1 >> '{dir}/heard'; printf '%s\\n' '{SUCCESS}' ;;\n  *) printf '%s\\n' '{SUCCESS}' ;;\nesac\n",
        dir = dir.display(),
    );
    std::fs::write(&script, body)?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(script)
}

/// The current time, on a whole minute.
fn real_now() -> UnixMillis {
    UnixMillis(UnixMillis::now().0 / 60_000 * 60_000)
}

impl Rig {
    pub(crate) async fn start(mode: &str) -> anyhow::Result<Self> {
        Self::start_with(mode, FakePower::default()).await
    }

    pub(crate) async fn start_with(mode: &str, power: FakePower) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        std::fs::create_dir_all(base.join("work"))?;
        std::fs::write(base.join("mode"), mode)?;
        let clock = Arc::new(ManualClock::new(real_now()));
        let updates = UpdatesConfig::default();
        let fake = Arc::new(FakeTracker::new(IssueTrackerKind::GitHub));
        let service = Self::open(&base, &clock, &power, &updates, &fake, false).await?;
        let module = service.clone().into_rpc();
        let repository = service
            .store()
            .register_repository(NewRepository {
                id: None,
                name: "apex".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        let checkout = service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: base.join("work").display().to_string(),
                branch: Some("main".to_owned()),
                display_name: Some("work".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            dir: Arc::new(dir),
            service,
            module,
            clock,
            repository: repository.id,
            checkout: checkout.id,
            shutdown: watch::channel(false).0,
            power,
            fake,
            live: false,
            updates,
        })
    }

    /// A service over the data folder, as `otd` opens it at startup.
    async fn open(
        base: &Path,
        clock: &Arc<ManualClock>,
        power: &FakePower,
        updates: &UpdatesConfig,
        fake: &Arc<FakeTracker>,
        live: bool,
    ) -> anyhow::Result<Service> {
        let program = stand_in(base)?;
        let config = Config {
            model_dir: base.join("no-model"),
            worktrees_root: base.join("worktrees"),
            clock: Arc::clone(clock) as _,
            power: Arc::new(power.clone()),
            drivers: Some(Drivers::default().with(
                "claude",
                Arc::new(ClaudeDriver {
                    program: program.into(),
                }),
            )),
            run_scheduler: live,
            item_watch_every: live.then_some(Duration::from_millis(50)),
            updates: updates.clone(),
            // Never this machine's own transcripts: scanning them holds up the test's one thread
            // long enough to interrupt runs.
            usage: UsageSources::Roots {
                claude: Vec::new(),
                codex: Vec::new(),
            },
            worker: ot_jobs::WorkerConfig {
                idle_poll: Duration::from_millis(20),
                ..ot_jobs::WorkerConfig::default()
            },
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config).await?;
        Ok(service.with_fake_tracker(Arc::clone(fake)))
    }

    /// Stop `otd` and start it again over the same data folder.
    pub(crate) async fn restart(&mut self) -> anyhow::Result<()> {
        self.service.stop_commands().await;
        self.service = Self::open(
            &self.base(),
            &self.clock,
            &self.power,
            &self.updates,
            &self.fake,
            self.live,
        )
        .await?;
        self.module = self.service.clone().into_rpc();
        Ok(())
    }

    /// [`Rig::restart`] with a release feed.
    pub(crate) async fn restart_with(&mut self, updates: UpdatesConfig) -> anyhow::Result<()> {
        self.updates = updates;
        self.restart().await
    }

    pub(crate) fn base(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap_or_default()
    }

    /// Run the job workers (and so the chat runner) in the background.
    pub(crate) async fn start_workers(&self) -> anyhow::Result<()> {
        self.service.spawn_worker(self.shutdown.subscribe()).await?;
        Ok(())
    }

    pub(crate) async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        Ok(self.module.call(method, params(value)?).await?)
    }

    pub(crate) fn draft(&self, name: &str, spec: Value) -> Value {
        json!({
            "name": name,
            "prompt": "Triage the inbox",
            "driver": "claude",
            "access": "autoAcceptEdits",
            "workspace": {
                "kind": "checkout", "repositoryId": self.repository, "checkoutId": self.checkout,
            },
            "spec": spec,
            "timezone": "UTC",
            "timeoutMinutes": 60,
        })
    }

    pub(crate) async fn create(&self, draft: Value) -> anyhow::Result<AutomationListItem> {
        self.call("automation.create", json!({"automation": draft}))
            .await
    }

    pub(crate) async fn automation(
        &self,
        id: AutomationId,
    ) -> anyhow::Result<ot_api::domain::Automation> {
        self.service
            .store()
            .get_automation(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no such automation"))
    }

    pub(crate) async fn runs(&self, id: AutomationId) -> anyhow::Result<Vec<AutomationRun>> {
        Ok(self
            .service
            .store()
            .page_automation_runs(id, None, 100)
            .await?
            .items)
    }

    /// Move the clock to `at` and tick there.
    pub(crate) async fn tick_at(&self, at: UnixMillis) -> anyhow::Result<ot_service::TickReport> {
        self.clock.set(at);
        Ok(self.service.scheduler_tick(at).await?)
    }

    /// Wait for the run to reach `status`.
    pub(crate) async fn wait_for(
        &self,
        run: &AutomationRun,
        status: AutomationRunStatus,
    ) -> anyhow::Result<AutomationRun> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let now = self
                .service
                .store()
                .get_automation_run(run.id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("run gone"))?;
            if now.status == status {
                return Ok(now);
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "run is {:?}, expected {status:?}",
                now.status
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

fn at(rig: &Rig, minutes: u64) -> UnixMillis {
    UnixMillis(rig.clock.now().0 + i64::try_from(minutes * 60_000).unwrap_or(0))
}

#[tokio::test]
async fn scheduler_fires_an_at_time_automation_once_at_its_time() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    rig.start_workers().await?;
    let item = rig
        .create(rig.draft("Morning", at_time_spec(at(&rig, 10))))
        .await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no next fire"))?;
    assert!(fire > at(&rig, 9) && fire <= at(&rig, 11));

    // Before its time, nothing happens.
    let early = rig.tick_at(UnixMillis(fire.0 - 1_000)).await?;
    assert!(early.fired.is_empty() && early.skipped.is_empty());

    let report = rig.tick_at(fire).await?;
    assert_eq!(report.fired.len(), 1);
    assert_eq!(report.fired[0].trigger, AutomationRunTrigger::Schedule);
    assert_eq!(report.fired[0].scheduled_for, fire);
    let done = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Completed)
        .await?;
    assert_eq!(done.outcome, None);

    // The same instant again fires nothing; the automation moved to tomorrow.
    let again = rig.tick_at(UnixMillis(fire.0 + 1_000)).await?;
    assert!(again.fired.is_empty() && again.skipped.is_empty());
    assert_eq!(rig.runs(id).await?.len(), 1);
    let next = rig.automation(id).await?.next_fire_at;
    assert_eq!(next, Some(UnixMillis(fire.0 + 24 * 60 * 60_000)));
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_fire_whose_agent_is_turned_off_and_says_why() -> anyhow::Result<()> {
    use ot_api::domain::{SettingKey, SettingsScope};

    let rig = Rig::start("success").await?;
    let item = rig.create(rig.draft("Often", every_five_minutes())).await?;
    let scope = SettingsScope::Repository(rig.repository);
    let off = json!({"claude": false});
    let store = rig.service.store();
    store
        .set_setting(scope, SettingKey::AgentsEnabled, &off)
        .await?;

    let report = rig.tick_at(at(&rig, 6)).await?;
    assert!(report.fired.is_empty(), "{:?}", report.fired);
    let runs = rig.runs(item.automation.id).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, AutomationRunStatus::Skipped);
    let why = format!("{:?}", runs[0]);
    assert!(
        why.contains("is turned off for the repository apex"),
        "{why}"
    );
    let now: anyhow::Result<Value> = rig
        .call("automation.runNow", json!({"id": item.automation.id}))
        .await;
    let refused = format!("{:?}", now.err());
    assert!(refused.contains("is turned off"), "{refused}");

    // Back on, its next fire runs.
    store
        .clear_setting(scope, SettingKey::AgentsEnabled)
        .await?;
    let report = rig.tick_at(at(&rig, 6)).await?;
    assert_eq!(report.fired.len(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduler_never_fires_a_disabled_automation() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let mut draft = rig.draft("Off", every_five_minutes());
    draft["enabled"] = json!(false);
    let item = rig.create(draft).await?;
    assert_eq!(item.automation.next_fire_at, None);
    for days in [1, 2, 30] {
        let report = rig.tick_at(at(&rig, days * 24 * 60)).await?;
        assert!(report.fired.is_empty() && report.skipped.is_empty());
    }
    assert!(rig.runs(item.automation.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn scheduler_fires_a_once_automation_and_disables_it() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let item = rig
        .create(rig.draft("Once", once_spec(at(&rig, 10))))
        .await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no next fire"))?;
    let report = rig.tick_at(fire).await?;
    assert_eq!(report.fired.len(), 1);
    let after = rig.automation(id).await?;
    assert!(!after.enabled);
    assert_eq!(after.next_fire_at, None);
    let again = rig.tick_at(at(&rig, 1_000)).await?;
    assert!(again.fired.is_empty() && again.skipped.is_empty());
    assert_eq!(rig.runs(id).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduler_runs_one_catch_up_after_a_restart_within_the_hour() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let item = rig.create(rig.draft("Often", every_five_minutes())).await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let base = rig.base();
    let (clock, fake) = (Arc::clone(&rig.clock), Arc::clone(&rig.fake));
    let _keep = Arc::clone(&rig.dir);
    drop(rig);

    // otd was off for 50 minutes: ten fires missed, one catch-up, never a burst.
    clock.set(UnixMillis(fire.0 + 50 * 60_000));
    let service = Rig::open(
        &base,
        &clock,
        &FakePower::default(),
        &UpdatesConfig::default(),
        &fake,
        false,
    )
    .await?;
    let report = service.scheduler_tick(clock.now()).await?;
    assert_eq!(report.fired.len(), 1);
    assert!(report.skipped.is_empty());
    assert_eq!(report.fired[0].trigger, AutomationRunTrigger::CatchUp);
    assert_eq!(report.fired[0].scheduled_for, fire);
    let automation = service
        .store()
        .get_automation(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert!(
        automation
            .next_fire_at
            .is_some_and(|next| next.0 > fire.0 + 50 * 60_000)
    );
    let again = service.scheduler_tick(clock.now()).await?;
    assert!(again.fired.is_empty() && again.skipped.is_empty());
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_long_gap_with_one_skipped_run() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let item = rig.create(rig.draft("Often", every_five_minutes())).await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let late = UnixMillis(fire.0 + 2 * 60 * 60_000);
    let report = rig.tick_at(late).await?;
    assert!(report.fired.is_empty());
    assert_eq!(report.skipped.len(), 1);
    let run = &report.skipped[0];
    assert_eq!(run.status, AutomationRunStatus::Skipped);
    assert_eq!(run.scheduled_for, fire);
    assert!(run.outcome.as_deref().is_some_and(|o| o.contains("missed")));
    assert!(
        rig.automation(id)
            .await?
            .next_fire_at
            .is_some_and(|next| next > late)
    );
    assert_eq!(rig.runs(id).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_missed_fire_under_the_skip_policy() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let mut draft = rig.draft("Strict", every_five_minutes());
    draft["misfire"] = json!("skip");
    let item = rig.create(draft).await?;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    // Five minutes late is past the on-time minute, so it is a miss, and `skip` never catches up.
    let report = rig.tick_at(UnixMillis(fire.0 + 5 * 60_000)).await?;
    assert!(report.fired.is_empty());
    assert_eq!(report.skipped.len(), 1);
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_fire_while_the_previous_run_is_still_running() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let item = rig.create(rig.draft("Slow", every_five_minutes())).await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let first = rig.tick_at(fire).await?;
    assert_eq!(first.fired.len(), 1);
    let running = rig
        .wait_for(&first.fired[0], AutomationRunStatus::Running)
        .await?;

    let second = rig.tick_at(UnixMillis(fire.0 + 5 * 60_000)).await?;
    assert!(second.fired.is_empty());
    assert_eq!(second.skipped.len(), 1);
    assert_eq!(second.skipped[0].status, AutomationRunStatus::Skipped);
    assert!(
        second.skipped[0]
            .outcome
            .as_deref()
            .is_some_and(|o| o.contains("previous run"))
    );
    // The first run is untouched.
    let still = rig.service.store().get_automation_run(running.id).await?;
    assert_eq!(
        still.map(|run| run.status),
        Some(AutomationRunStatus::Running)
    );
    assert_eq!(rig.runs(id).await?.len(), 2);

    // Stop it so the stand-in does not outlive the test.
    rig.call::<AutomationRun>("automation.cancelRun", json!({"runId": running.id}))
        .await?;
    rig.wait_for(&running, AutomationRunStatus::Cancelled)
        .await?;
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_fire_whose_checkout_another_automation_is_using() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let first = rig.create(rig.draft("First", every_five_minutes())).await?;
    let fire = first
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Running)
        .await?;

    let second = rig
        .create(rig.draft("Second", every_five_minutes()))
        .await?;
    let due = second
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(due.max(UnixMillis(fire.0 + 1_000))).await?;
    assert!(report.fired.is_empty());
    // The first automation's own fire is skipped as overlapping; the second one's names the checkout.
    assert_eq!(report.skipped.len(), 2);
    let line = report
        .skipped
        .iter()
        .filter_map(|run| run.outcome.clone())
        .find(|line| line.contains("another automation"))
        .unwrap_or_default();
    assert!(line.contains("work"), "{line}");

    rig.call::<AutomationRun>("automation.cancelRun", json!({"runId": running.id}))
        .await?;
    rig.wait_for(&running, AutomationRunStatus::Cancelled)
        .await?;
    Ok(())
}

#[tokio::test]
async fn scheduler_cancels_a_run_past_its_timeout_and_it_settles_failed() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let mut draft = rig.draft("Short leash", every_five_minutes());
    draft["timeoutMinutes"] = json!(1);
    let item = rig.create(draft).await?;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Running)
        .await?;

    // The run started a moment ago in real time; the clock says it has run for longer than a minute.
    let started = running
        .started_at
        .ok_or_else(|| anyhow::anyhow!("no start"))?;
    let report = rig.tick_at(UnixMillis(started.0 + 61_000)).await?;
    assert_eq!(report.timed_out, vec![running.id]);

    let settled = rig.wait_for(&running, AutomationRunStatus::Failed).await?;
    assert_eq!(settled.outcome.as_deref(), Some("timed out after 1 minute"));
    let turn = rig
        .service
        .store()
        .get_chat_turn(settled.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no turn"))?;
    assert_eq!(turn.status, ot_api::domain::TurnStatus::Cancelled);

    // It is not timed out twice.
    let again = rig.tick_at(UnixMillis(started.0 + 120_000)).await?;
    assert!(again.timed_out.is_empty());
    Ok(())
}

/// A run that was refused one command and times out on the next: what an app and
/// `list_automations` read (`automation.list`).
#[tokio::test]
async fn a_run_stuck_on_a_permission_says_so_in_the_list() -> anyhow::Result<()> {
    use ot_api::domain::{PermissionAnswer, PermissionResolvedBy};

    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let mut draft = rig.draft("Nightly audit", every_five_minutes());
    draft["timeoutMinutes"] = json!(1);
    let item = rig.create(draft).await?;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Running)
        .await?;
    let turn = running.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
    let store = rig.service.store();
    for (id, command) in [("a", "gh pr list"), ("b", "git fetch")] {
        store
            .record_permission_request(turn, id, "Bash", &json!({"command": command}), None, None)
            .await?;
    }
    let refused = PermissionAnswer::Deny { message: None };
    store
        .answer_permission_request(turn, "a", refused, PermissionResolvedBy::Unanswered)
        .await?;

    let started = running
        .started_at
        .ok_or_else(|| anyhow::anyhow!("no start"))?;
    rig.tick_at(UnixMillis(started.0 + 61_000)).await?;
    rig.wait_for(&running, AutomationRunStatus::Failed).await?;

    let listed: Value = rig.call("automation.list", json!({})).await?;
    let last = &listed[0]["lastRun"];
    assert_eq!(
        last["outcome"],
        "timed out after 1 minute, waiting for permission to run `git fetch`"
    );
    assert_eq!(last["permissionDenials"], 1);
    assert_eq!(last["refusedCommands"], json!(["gh pr list"]));
    Ok(())
}

#[tokio::test]
async fn scheduler_records_a_usage_limited_run_as_such() -> anyhow::Result<()> {
    let rig = Rig::start("usage").await?;
    rig.start_workers().await?;
    let item = rig
        .create(rig.draft("Limited", every_five_minutes()))
        .await?;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let run = rig
        .wait_for(&report.fired[0], AutomationRunStatus::UsageLimited)
        .await?;
    assert_eq!(run.usage_limit_window.as_deref(), Some("five_hour"));
    assert_eq!(run.usage_limit_resets_at, Some(1_796_065_200));

    // The next tick decides what becomes of it. That reset is long past, so the policy holds the
    // run and says why on the run; it is decided once, not on every tick.
    let after = rig.tick_at(fire).await?;
    assert_eq!(after.held.len(), 1);
    assert!(after.resumed.is_empty());
    assert_eq!(after.held[0].id, run.id);
    assert_eq!(
        after.held[0].held_reason.as_deref(),
        Some("not resumed: the limit reset more than 15 minutes ago")
    );
    let again = rig.tick_at(fire).await?;
    assert!(again.held.is_empty() && again.resumed.is_empty());
    Ok(())
}

#[tokio::test]
async fn scheduler_loop_fires_when_told_an_automation_changed() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let (stop, shutdown) = watch::channel(false);
    let handle = rig.service.spawn_scheduler(shutdown);
    let item = rig.create(rig.draft("Woken", every_five_minutes())).await?;
    let id = item.automation.id;
    let fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;

    // The loop sleeps until the fire (a minute at most); moving the clock and saying so wakes it.
    rig.clock.set(fire);
    rig.service.automation_changed().notify_one();
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while rig.runs(id).await?.is_empty() {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the loop never fired"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rig.runs(id).await?.len(), 1);

    stop.send(true)?;
    tokio::time::timeout(Duration::from_secs(5), handle).await??;
    Ok(())
}

#[tokio::test]
async fn scheduler_cleans_up_old_worktrees_after_runs_settle() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let base = rig.base();
    // A repository with an origin, so a worktree off `origin/main` has nothing unpushed.
    let origin = base.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    let primary = base.join("work");
    git(&primary, &["init", "-q", "-b", "main"])?;
    std::fs::write(primary.join("a.txt"), "a")?;
    git(&primary, &["add", "-A"])?;
    git(&primary, &["commit", "-q", "-m", "first"])?;
    let origin_path = origin.display().to_string();
    git(&primary, &["remote", "add", "origin", &origin_path])?;
    git(&primary, &["push", "-q", "origin", "main"])?;
    git(&primary, &["fetch", "-q", "origin"])?;
    rig.start_workers().await?;

    let mut draft = rig.draft("Tidy", every_five_minutes());
    draft["workspace"] = json!({
        "kind": "newWorktree", "repositoryId": rig.repository, "baseBranch": null,
    });
    let item = rig.create(draft).await?;
    let id = item.automation.id;
    let mut fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    for _ in 0..7 {
        let report = rig.tick_at(fire).await?;
        assert_eq!(report.fired.len(), 1, "{report:?}");
        rig.wait_for(&report.fired[0], AutomationRunStatus::Completed)
            .await?;
        fire = UnixMillis(fire.0 + 5 * 60_000);
    }
    // One more tick sees the last run settled and cleans up.
    let report = rig.tick_at(UnixMillis(fire.0 - 60_000)).await?;
    assert!(report.cleaned.contains(&id), "{report:?}");
    let worktrees = rig
        .service
        .store()
        .list_checkouts(Some(rig.repository))
        .await?
        .into_iter()
        .filter(|checkout| checkout.kind == CheckoutKind::Worktree)
        .count();
    assert_eq!(worktrees, 5);
    Ok(())
}

#[tokio::test]
async fn an_automations_own_limit_and_the_worktree_methods_guard_unpushed_work()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let base = rig.base();
    let origin = base.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    let primary = base.join("work");
    git(&primary, &["init", "-q", "-b", "main"])?;
    std::fs::write(primary.join("a.txt"), "a")?;
    git(&primary, &["add", "-A"])?;
    git(&primary, &["commit", "-q", "-m", "first"])?;
    let origin_path = origin.display().to_string();
    git(&primary, &["remote", "add", "origin", &origin_path])?;
    git(&primary, &["push", "-q", "origin", "main"])?;
    git(&primary, &["fetch", "-q", "origin"])?;
    rig.start_workers().await?;

    let mut draft = rig.draft("Tidy", every_five_minutes());
    draft["workspace"] = json!({
        "kind": "newWorktree", "repositoryId": rig.repository, "baseBranch": null,
    });
    draft["keepWorktrees"] = json!(2);
    let item = rig.create(draft).await?;
    assert_eq!(item.automation.draft.keep_worktrees, 2);
    let id = item.automation.id;
    let mut fire = item
        .automation
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    for _ in 0..4 {
        let report = rig.tick_at(fire).await?;
        rig.wait_for(&report.fired[0], AutomationRunStatus::Completed)
            .await?;
        fire = UnixMillis(fire.0 + 5 * MINUTE);
    }
    rig.tick_at(UnixMillis(fire.0 - MINUTE)).await?;

    let listed: Vec<ot_api::AutomationWorktree> = rig
        .call("automation.worktrees", json!({"automationId": id}))
        .await?;
    assert_eq!(listed.len(), 2, "its own limit of 2, not the default 5");
    assert!(
        listed
            .iter()
            .all(|w| w.state == ot_api::AutomationWorktreeState::Clean)
    );

    // Make the older one dirty: removing it needs the confirm flag.
    let dirty = listed.last().ok_or_else(|| anyhow::anyhow!("none"))?;
    std::fs::write(std::path::Path::new(&dirty.path).join("wip.txt"), "wip")?;
    let refused: ot_api::WorktreeRemoval = rig
        .call(
            "automation.removeWorktrees",
            json!({"checkoutIds": [dirty.checkout_id], "force": false}),
        )
        .await?;
    assert!(refused.removed.is_empty() && refused.kept.len() == 1);
    let clean: ot_api::WorktreeRemoval = rig
        .call(
            "automation.removeCleanWorktrees",
            json!({"automationId": id}),
        )
        .await?;
    assert_eq!(clean.removed.len(), 1);
    let forced: ot_api::WorktreeRemoval = rig
        .call(
            "automation.removeWorktrees",
            json!({"checkoutIds": [dirty.checkout_id], "force": true}),
        )
        .await?;
    assert_eq!(forced.removed.len(), 1);
    let left: Vec<ot_api::AutomationWorktree> = rig
        .call("automation.worktrees", json!({"automationId": id}))
        .await?;
    assert!(left.is_empty());
    Ok(())
}

const MINUTE: i64 = 60_000;

async fn wake_set(rig: &Rig, enabled: bool) -> anyhow::Result<WakeSetting> {
    rig.call("wake.set", json!({"update": {"enabled": enabled}}))
        .await
}

#[tokio::test]
async fn wake_is_off_by_default_and_registers_nothing() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let setting: WakeSetting = rig.call("wake.get", json!({})).await?;
    assert!(setting.supported && !setting.enabled && setting.next_wake_at.is_none());
    let item = rig
        .create(rig.draft("Morning", at_time_spec(at(&rig, 30))))
        .await?;
    assert!(item.automation.next_fire_at.is_some());
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.wake(), None);
    Ok(())
}

#[tokio::test]
async fn wake_follows_the_earliest_fire_a_minute_ahead_and_is_cancelled_when_turned_off()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    assert!(wake_set(&rig, true).await?.enabled);
    // Nothing to wake for yet.
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.wake(), None);

    let later = rig
        .create(rig.draft("Later", at_time_spec(at(&rig, 30))))
        .await?;
    let later_fire = later.automation.next_fire_at.expect("a fire time").0;
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.wake(), Some(later_fire - MINUTE));

    // An earlier automation replaces it: one pending wake, the earliest.
    let sooner = rig
        .create(rig.draft("Sooner", at_time_spec(at(&rig, 10))))
        .await?;
    let sooner_fire = sooner.automation.next_fire_at.expect("a fire time").0;
    assert!(sooner_fire < later_fire);
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.wake(), Some(sooner_fire - MINUTE));
    let setting: WakeSetting = rig.call("wake.get", json!({})).await?;
    assert_eq!(setting.next_wake_at, Some(UnixMillis(sooner_fire - MINUTE)));
    assert_eq!(setting.error, None);

    // An unchanged target is not asked for again.
    let calls = rig.power.wake_calls();
    rig.tick_at(UnixMillis(rig.clock.now().0 + MINUTE)).await?;
    assert_eq!(rig.power.wake_calls(), calls);

    // Off cancels it at once.
    assert!(!wake_set(&rig, false).await?.enabled);
    assert_eq!(rig.power.wake(), None);
    Ok(())
}

#[tokio::test]
async fn wake_ignores_a_disabled_automation() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    wake_set(&rig, true).await?;
    let mut draft = rig.draft("Off", at_time_spec(at(&rig, 30)));
    draft["enabled"] = json!(false);
    rig.create(draft).await?;
    rig.tick_at(rig.clock.now()).await?;
    assert_eq!(rig.power.wake(), None);
    Ok(())
}

#[tokio::test]
async fn wake_without_admin_rights_says_so_and_is_not_retried_every_tick() -> anyhow::Result<()> {
    let rig = Rig::start_with("success", FakePower::needs_admin()).await?;
    wake_set(&rig, true).await?;
    rig.create(rig.draft("Morning", at_time_spec(at(&rig, 30))))
        .await?;
    rig.tick_at(rig.clock.now()).await?;
    let setting: WakeSetting = rig.call("wake.get", json!({})).await?;
    assert!(setting.enabled && setting.next_wake_at.is_none());
    let error = setting.error.expect("the refusal is surfaced");
    assert!(error.contains("administrator"), "{error}");
    let calls = rig.power.wake_calls();
    rig.tick_at(UnixMillis(rig.clock.now().0 + MINUTE)).await?;
    assert_eq!(rig.power.wake_calls(), calls);
    Ok(())
}

#[tokio::test]
async fn the_mac_is_held_awake_while_a_run_is_going() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    // The run's chat turn has a hold of its own; only the run's is counted here.
    rig.call::<serde_json::Value>("keepAwake.set", json!({"update": {"duringTurns": false}}))
        .await?;
    rig.start_workers().await?;
    let item = rig.create(rig.draft("Slow", every_five_minutes())).await?;
    let fire = item.automation.next_fire_at.expect("a fire time");
    assert_eq!(rig.power.holds(), 0);

    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Running)
        .await?;
    // Held even with the wake setting off: a run must not be put to sleep.
    rig.tick_at(UnixMillis(fire.0 + MINUTE)).await?;
    assert_eq!(rig.power.holds(), 1);

    rig.call::<AutomationRun>("automation.cancelRun", json!({"runId": running.id}))
        .await?;
    rig.wait_for(&running, AutomationRunStatus::Cancelled)
        .await?;
    // The interval's next fire is 4 minutes off: no run, no lead-in, so the hold is let go.
    rig.tick_at(UnixMillis(fire.0 + MINUTE)).await?;
    assert_eq!(rig.power.holds(), 0);
    Ok(())
}

#[tokio::test]
async fn the_mac_is_held_from_the_wake_until_the_fire() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    wake_set(&rig, true).await?;
    let item = rig
        .create(rig.draft("Morning", at_time_spec(at(&rig, 30))))
        .await?;
    let fire = item.automation.next_fire_at.expect("a fire time");

    rig.tick_at(UnixMillis(fire.0 - 10 * MINUTE)).await?;
    assert_eq!(rig.power.holds(), 0);
    // The Mac woke a minute early: keep it up until the fire.
    rig.tick_at(UnixMillis(fire.0 - MINUTE)).await?;
    assert_eq!(rig.power.holds(), 1);
    Ok(())
}

/// Compaction between runs (plan 01a2aa8d): both chats report the 27,975 tokens a one-word Claude
/// Code turn did live, nearly all of them its own prompt; only the one that talked is compacted.
#[tokio::test]
async fn only_a_large_conversation_is_compacted_between_runs() -> anyhow::Result<()> {
    for (words, compacted) in [(1, false), (20_000, true)] {
        let rig = Rig::start("stream").await?;
        let init = json!({
            "type": "system", "subtype": "init", "session_id": "s", "model": "claude-sonnet-5",
            "cwd": "/", "permissionMode": "acceptEdits", "claude_code_version": "2.1.0",
        });
        let reply = json!({
            "type": "assistant", "session_id": "s", "parent_tool_use_id": null,
            "message": {
                "id": "m", "type": "message", "role": "assistant", "model": "claude-sonnet-5",
                "content": [{"type": "text", "text": "word ".repeat(words)}],
                "usage": {"input_tokens": 3, "cache_read_input_tokens": 13_000,
                          "cache_creation_input_tokens": 14_972, "output_tokens": 5},
            },
        });
        std::fs::write(
            rig.base().join("stream"),
            format!("{init}\n{reply}\n{SUCCESS}\n"),
        )?;
        rig.start_workers().await?;
        let mut draft = rig.draft(
            "Digest",
            json!({"kind": "interval", "every": 1, "unit": "hours"}),
        );
        draft["destination"] = json!("chat");
        let automation = rig.create(draft).await?.automation;
        let due = automation
            .next_fire_at
            .ok_or_else(|| anyhow::anyhow!("no next fire"))?;
        let report = rig.tick_at(due).await?;
        let run = rig
            .wait_for(&report.fired[0], AutomationRunStatus::Completed)
            .await?;
        let (Some(chat), Some(turn)) = (run.chat_id, run.turn_id) else {
            anyhow::bail!("the run has no turn");
        };
        let store = rig.service.store();
        assert_eq!(store.turn_context_tokens(turn).await?, Some(27_975));

        rig.tick_at(UnixMillis(due.0 + 60_000)).await?;
        let started = store
            .agent_sessions(chat)
            .await?
            .iter()
            .any(|session| session.compact_turn_seq.is_some());
        assert_eq!(started, compacted, "{words} words");
        rig.shutdown.send(true)?;
    }
    Ok(())
}
