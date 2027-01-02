//! `keepAwake.get` and `keepAwake.set`, and the hold behind them (plan 01a2cdeb).

use std::sync::Arc;
use std::time::Duration;

use ot_api::domain::AutomationRunStatus;
use ot_api::{KeepAwakeSetting, OtApiServer as _};
use ot_power::{FakePower, NoPower};
use ot_service::{Clock as _, Config, Service};
use serde_json::json;

use crate::scheduler::{Rig, every_five_minutes};

async fn get(rig: &Rig) -> anyhow::Result<KeepAwakeSetting> {
    rig.call("keepAwake.get", json!({})).await
}

async fn set(rig: &Rig, enabled: bool) -> anyhow::Result<KeepAwakeSetting> {
    rig.call("keepAwake.set", json!({"update": {"enabled": enabled}}))
        .await
}

async fn tick(rig: &Rig) -> anyhow::Result<()> {
    rig.tick_at(rig.clock.now()).await?;
    Ok(())
}

fn setting(enabled: bool, active: bool) -> KeepAwakeSetting {
    KeepAwakeSetting {
        enabled,
        supported: true,
        active,
        error: None,
        during_turns: true,
    }
}

#[tokio::test]
async fn keep_awake_is_off_by_default_and_with_an_unreadable_file() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    assert_eq!(get(&rig).await?, setting(false, false));
    tick(&rig).await?;
    assert_eq!(rig.power.display_holds(), 0);

    std::fs::write(rig.base().join("keep-awake.json"), "{not json")?;
    rig.restart().await?;
    tick(&rig).await?;
    assert_eq!(get(&rig).await?, setting(false, false));
    assert_eq!(rig.power.display_holds(), 0);
    Ok(())
}

#[tokio::test]
async fn keep_awake_holds_once_while_on_and_lets_go_when_turned_off() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    assert_eq!(set(&rig, true).await?, setting(true, true));
    assert_eq!(rig.power.display_holds(), 1);
    set(&rig, true).await?;
    tick(&rig).await?;
    assert_eq!(rig.power.display_holds(), 1);

    assert_eq!(set(&rig, false).await?, setting(false, false));
    assert_eq!(rig.power.display_holds(), 0);
    tick(&rig).await?;
    assert_eq!(rig.power.display_holds(), 0);
    Ok(())
}

#[tokio::test]
async fn keep_awake_saved_as_on_is_held_from_startup() -> anyhow::Result<()> {
    let mut rig = Rig::start("success").await?;
    set(&rig, true).await?;
    rig.restart().await?;
    assert_eq!(rig.power.display_holds(), 0, "the old otd's hold went");
    assert!(get(&rig).await?.enabled);

    // No automation exists, and the clock never moves.
    let scheduler = rig.service.spawn_scheduler(rig.shutdown.subscribe());
    tokio::time::timeout(Duration::from_secs(60), async {
        while rig.power.display_holds() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(get(&rig).await?, setting(true, true));
    rig.shutdown.send(true)?;
    scheduler.await?;
    Ok(())
}

#[tokio::test]
async fn a_keep_awake_hold_that_ended_is_taken_again_on_the_next_tick() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    set(&rig, true).await?;
    rig.power.end_display_holds();
    assert_eq!(get(&rig).await?, setting(true, false));
    tick(&rig).await?;
    assert_eq!(get(&rig).await?, setting(true, true));
    assert_eq!(rig.power.display_holds(), 1);
    Ok(())
}

#[tokio::test]
async fn a_failed_keep_awake_start_is_reported_and_tried_again() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    rig.power.fail_display(Some("no caffeinate"));
    let failed = KeepAwakeSetting {
        error: Some("no caffeinate".to_owned()),
        ..setting(true, false)
    };
    assert_eq!(set(&rig, true).await?, failed);
    tick(&rig).await?;
    assert_eq!(get(&rig).await?, failed);

    rig.power.fail_display(None);
    tick(&rig).await?;
    assert_eq!(get(&rig).await?, setting(true, true));

    // Turned off after a failure, nothing is left to report.
    rig.power.end_display_holds();
    rig.power.fail_display(Some("no caffeinate"));
    tick(&rig).await?;
    assert_eq!(get(&rig).await?, failed);
    assert_eq!(set(&rig, false).await?, setting(false, false));
    Ok(())
}

#[tokio::test]
async fn a_failed_keep_awake_start_leaves_the_wake_working() -> anyhow::Result<()> {
    let power = FakePower::default();
    power.fail_display(Some("no caffeinate"));
    let rig = Rig::start_with("success", power).await?;
    set(&rig, true).await?;
    rig.call::<serde_json::Value>("wake.set", json!({"update": {"enabled": true}}))
        .await?;
    let item = rig.create(rig.draft("Soon", every_five_minutes())).await?;
    let fire = item.automation.next_fire_at.expect("a fire time");
    tick(&rig).await?;
    assert_eq!(rig.power.wake(), Some(fire.0 - 60_000));
    Ok(())
}

#[tokio::test]
async fn keep_awake_is_refused_where_it_is_unsupported() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        power: Arc::new(NoPower),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.into_rpc();
    let mut params = jsonrpsee::core::params::ObjectParams::new();
    params.insert("update", json!({"enabled": true}))?;
    let refused = module
        .call::<_, KeepAwakeSetting>("keepAwake.set", params)
        .await
        .expect_err("unsupported")
        .to_string();
    assert!(refused.contains("only supported on macOS"), "{refused}");
    let seen: KeepAwakeSetting = module
        .call(
            "keepAwake.get",
            jsonrpsee::core::params::ObjectParams::new(),
        )
        .await?;
    assert_eq!(
        seen,
        KeepAwakeSetting {
            during_turns: true,
            ..KeepAwakeSetting::default()
        }
    );
    Ok(())
}

#[tokio::test]
async fn turning_keep_awake_off_leaves_a_runs_own_hold() -> anyhow::Result<()> {
    let rig = Rig::start("hang").await?;
    rig.start_workers().await?;
    let item = rig.create(rig.draft("Slow", every_five_minutes())).await?;
    let fire = item.automation.next_fire_at.expect("a fire time");
    let report = rig.tick_at(fire).await?;
    let running = rig
        .wait_for(&report.fired[0], AutomationRunStatus::Running)
        .await?;
    // The run's chat turn has a hold of its own: off, the run keeps its one.
    rig.call::<KeepAwakeSetting>("keepAwake.set", json!({"update": {"duringTurns": false}}))
        .await?;
    tick(&rig).await?;
    assert_eq!((rig.power.holds(), rig.power.display_holds()), (1, 0));
    set(&rig, true).await?;
    assert_eq!((rig.power.holds(), rig.power.display_holds()), (1, 1));
    set(&rig, false).await?;
    assert_eq!((rig.power.holds(), rig.power.display_holds()), (1, 0));
    rig.call::<serde_json::Value>("automation.cancelRun", json!({"runId": running.id}))
        .await?;
    Ok(())
}
