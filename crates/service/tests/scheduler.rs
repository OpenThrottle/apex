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
    CheckoutId, CheckoutKind, NewCheckout, NewRepository, RepositoryId, ScheduleId, ScheduleRun,
    ScheduleRunStatus, ScheduleRunTrigger, UnixMillis,
};
use ot_api::{OtApiServer as _, ScheduleListItem};
use ot_service::{Clock as _, Config, Drivers, ManualClock, Service};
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

fn once_spec(at: UnixMillis) -> Value {
    let (year, month, day, hour, minute) = civil(at);
    json!({"kind": "once", "at": format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}")})
}

fn every_five_minutes() -> Value {
    json!({"kind": "interval", "every": 5, "unit": "minutes"})
}

struct Rig {
    dir: Arc<tempfile::TempDir>,
    service: Service,
    module: RpcModule<Service>,
    clock: Arc<ManualClock>,
    repository: RepositoryId,
    checkout: CheckoutId,
    shutdown: watch::Sender<bool>,
}

fn stand_in(dir: &Path) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let script = dir.join("fake-claude");
    let body = format!(
        "#!/bin/sh\nmode=$(cat '{dir}/mode')\ncase \"$mode\" in\n  usage) printf '%s\\n' '{LIMIT_EVENT}' '{LIMIT_RESULT}' ;;\n  hang) exec sleep 120 ;;\n  *) printf '%s\\n' '{SUCCESS}' ;;\nesac\n",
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
    async fn start(mode: &str) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        std::fs::create_dir_all(base.join("work"))?;
        std::fs::write(base.join("mode"), mode)?;
        let clock = Arc::new(ManualClock::new(real_now()));
        let service = Self::open(&base, &clock).await?;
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
        })
    }

    /// A service over the data folder, as `otd` opens it at startup.
    async fn open(base: &Path, clock: &Arc<ManualClock>) -> anyhow::Result<Service> {
        let program = stand_in(base)?;
        let config = Config {
            model_dir: base.join("no-model"),
            worktrees_root: base.join("worktrees"),
            clock: Arc::clone(clock) as _,
            drivers: Some(Drivers::default().with(
                "claude",
                Arc::new(ClaudeDriver {
                    program: program.into(),
                }),
            )),
            run_scheduler: false,
            worker: ot_jobs::WorkerConfig {
                idle_poll: Duration::from_millis(20),
                ..ot_jobs::WorkerConfig::default()
            },
            ..Config::default()
        };
        Ok(Service::open(&base.join("otd.db"), config).await?)
    }

    fn base(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap_or_default()
    }

    /// Run the job workers (and so the chat runner) in the background.
    async fn start_workers(&self) -> anyhow::Result<()> {
        self.service.spawn_worker(self.shutdown.subscribe()).await?;
        Ok(())
    }

    async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        Ok(self.module.call(method, params(value)?).await?)
    }

    fn draft(&self, name: &str, spec: Value) -> Value {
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

    async fn create(&self, draft: Value) -> anyhow::Result<ScheduleListItem> {
        self.call("scheduling.create", json!({"schedule": draft}))
            .await
    }

    async fn schedule(&self, id: ScheduleId) -> anyhow::Result<ot_api::domain::Schedule> {
        self.service
            .store()
            .get_schedule(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no such schedule"))
    }

    async fn runs(&self, id: ScheduleId) -> anyhow::Result<Vec<ScheduleRun>> {
        Ok(self
            .service
            .store()
            .page_schedule_runs(id, None, 100)
            .await?
            .items)
    }

    /// Move the clock to `at` and tick there.
    async fn tick_at(&self, at: UnixMillis) -> anyhow::Result<ot_service::TickReport> {
        self.clock.set(at);
        Ok(self.service.scheduler_tick(at).await?)
    }

    /// Wait for the run to reach `status`.
    async fn wait_for(
        &self,
        run: &ScheduleRun,
        status: ScheduleRunStatus,
    ) -> anyhow::Result<ScheduleRun> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let now = self
                .service
                .store()
                .get_schedule_run(run.id)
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
async fn scheduler_fires_an_at_time_schedule_once_at_its_time() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    rig.start_workers().await?;
    let item = rig
        .create(rig.draft("Morning", at_time_spec(at(&rig, 10))))
        .await?;
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no next fire"))?;
    assert!(fire > at(&rig, 9) && fire <= at(&rig, 11));

    // Before its time, nothing happens.
    let early = rig.tick_at(UnixMillis(fire.0 - 1_000)).await?;
    assert!(early.fired.is_empty() && early.skipped.is_empty());

    let report = rig.tick_at(fire).await?;
    assert_eq!(report.fired.len(), 1);
    assert_eq!(report.fired[0].trigger, ScheduleRunTrigger::Schedule);
    assert_eq!(report.fired[0].scheduled_for, fire);
    let done = rig
        .wait_for(&report.fired[0], ScheduleRunStatus::Completed)
        .await?;
    assert_eq!(done.outcome, None);

    // The same instant again fires nothing; the schedule moved to tomorrow.
    let again = rig.tick_at(UnixMillis(fire.0 + 1_000)).await?;
    assert!(again.fired.is_empty() && again.skipped.is_empty());
    assert_eq!(rig.runs(id).await?.len(), 1);
    let next = rig.schedule(id).await?.next_fire_at;
    assert_eq!(next, Some(UnixMillis(fire.0 + 24 * 60 * 60_000)));
    Ok(())
}

#[tokio::test]
async fn scheduler_never_fires_a_disabled_schedule() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let mut draft = rig.draft("Off", every_five_minutes());
    draft["enabled"] = json!(false);
    let item = rig.create(draft).await?;
    assert_eq!(item.schedule.next_fire_at, None);
    for days in [1, 2, 30] {
        let report = rig.tick_at(at(&rig, days * 24 * 60)).await?;
        assert!(report.fired.is_empty() && report.skipped.is_empty());
    }
    assert!(rig.runs(item.schedule.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn scheduler_fires_a_once_schedule_and_disables_it() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let item = rig
        .create(rig.draft("Once", once_spec(at(&rig, 10))))
        .await?;
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no next fire"))?;
    let report = rig.tick_at(fire).await?;
    assert_eq!(report.fired.len(), 1);
    let after = rig.schedule(id).await?;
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
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let base = rig.base();
    let clock = Arc::clone(&rig.clock);
    let _keep = Arc::clone(&rig.dir);
    drop(rig);

    // otd was off for 50 minutes: ten fires missed, one catch-up, never a burst.
    clock.set(UnixMillis(fire.0 + 50 * 60_000));
    let service = Rig::open(&base, &clock).await?;
    let report = service.scheduler_tick(clock.now()).await?;
    assert_eq!(report.fired.len(), 1);
    assert!(report.skipped.is_empty());
    assert_eq!(report.fired[0].trigger, ScheduleRunTrigger::CatchUp);
    assert_eq!(report.fired[0].scheduled_for, fire);
    let schedule = service
        .store()
        .get_schedule(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert!(
        schedule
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
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let late = UnixMillis(fire.0 + 2 * 60 * 60_000);
    let report = rig.tick_at(late).await?;
    assert!(report.fired.is_empty());
    assert_eq!(report.skipped.len(), 1);
    let run = &report.skipped[0];
    assert_eq!(run.status, ScheduleRunStatus::Skipped);
    assert_eq!(run.scheduled_for, fire);
    assert!(run.outcome.as_deref().is_some_and(|o| o.contains("missed")));
    assert!(
        rig.schedule(id)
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
        .schedule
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
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let first = rig.tick_at(fire).await?;
    assert_eq!(first.fired.len(), 1);
    let running = rig
        .wait_for(&first.fired[0], ScheduleRunStatus::Running)
        .await?;

    let second = rig.tick_at(UnixMillis(fire.0 + 5 * 60_000)).await?;
    assert!(second.fired.is_empty());
    assert_eq!(second.skipped.len(), 1);
    assert_eq!(second.skipped[0].status, ScheduleRunStatus::Skipped);
    assert!(
        second.skipped[0]
            .outcome
            .as_deref()
            .is_some_and(|o| o.contains("previous run"))
    );
    // The first run is untouched.
    let still = rig.service.store().get_schedule_run(running.id).await?;
    assert_eq!(
        still.map(|run| run.status),
        Some(ScheduleRunStatus::Running)
    );
    assert_eq!(rig.runs(id).await?.len(), 2);

    // Stop it so the stand-in does not outlive the test.
    rig.call::<ScheduleRun>("scheduling.cancelRun", json!({"runId": running.id}))
        .await?;
    rig.wait_for(&running, ScheduleRunStatus::Cancelled).await?;
    Ok(())
}

#[tokio::test]
async fn scheduler_skips_a_fire_whose_checkout_another_schedule_is_using() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let first = rig.create(rig.draft("First", every_five_minutes())).await?;
    let fire = first
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], ScheduleRunStatus::Running)
        .await?;

    let second = rig
        .create(rig.draft("Second", every_five_minutes()))
        .await?;
    let due = second
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(due.max(UnixMillis(fire.0 + 1_000))).await?;
    assert!(report.fired.is_empty());
    // The first schedule's own fire is skipped as overlapping; the second one's names the checkout.
    assert_eq!(report.skipped.len(), 2);
    let line = report
        .skipped
        .iter()
        .filter_map(|run| run.outcome.clone())
        .find(|line| line.contains("another schedule"))
        .unwrap_or_default();
    assert!(line.contains("work"), "{line}");

    rig.call::<ScheduleRun>("scheduling.cancelRun", json!({"runId": running.id}))
        .await?;
    rig.wait_for(&running, ScheduleRunStatus::Cancelled).await?;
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
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], ScheduleRunStatus::Running)
        .await?;

    // The run started a moment ago in real time; the clock says it has run for longer than a minute.
    let started = running
        .started_at
        .ok_or_else(|| anyhow::anyhow!("no start"))?;
    let report = rig.tick_at(UnixMillis(started.0 + 61_000)).await?;
    assert_eq!(report.timed_out, vec![running.id]);

    let settled = rig.wait_for(&running, ScheduleRunStatus::Failed).await?;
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

#[tokio::test]
async fn scheduler_records_a_usage_limited_run_as_such() -> anyhow::Result<()> {
    let rig = Rig::start("usage").await?;
    rig.start_workers().await?;
    let item = rig
        .create(rig.draft("Limited", every_five_minutes()))
        .await?;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    let report = rig.tick_at(fire).await?;
    let run = rig
        .wait_for(&report.fired[0], ScheduleRunStatus::UsageLimited)
        .await?;
    assert_eq!(run.usage_limit_window.as_deref(), Some("five_hour"));
    assert_eq!(run.usage_limit_resets_at, Some(1_796_065_200));
    Ok(())
}

#[tokio::test]
async fn scheduler_loop_fires_when_told_a_schedule_changed() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let (stop, shutdown) = watch::channel(false);
    let handle = rig.service.spawn_scheduler(shutdown);
    let item = rig.create(rig.draft("Woken", every_five_minutes())).await?;
    let id = item.schedule.id;
    let fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;

    // The loop sleeps until the fire (a minute at most); moving the clock and saying so wakes it.
    rig.clock.set(fire);
    rig.service.schedule_changed().notify_one();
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
    let id = item.schedule.id;
    let mut fire = item
        .schedule
        .next_fire_at
        .ok_or_else(|| anyhow::anyhow!("no fire"))?;
    for _ in 0..7 {
        let report = rig.tick_at(fire).await?;
        assert_eq!(report.fired.len(), 1, "{report:?}");
        rig.wait_for(&report.fired[0], ScheduleRunStatus::Completed)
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
