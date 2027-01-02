use std::sync::Arc;

use ot_api::domain::SettingsScope;
use ot_power::FakePower;
use tokio::task::JoinSet;

use super::*;
use crate::Config;

const ALL: [Background; 7] = [
    Background::RepositoryPull,
    Background::UsageScan,
    Background::SettledPullRequests,
    Background::WorktreeReap,
    Background::UpdateCheck,
    Background::LocalModels,
    Background::PullRequestWatch,
];

const MINUTE: Duration = Duration::from_secs(60);

fn host(on_battery: bool, low_power: bool, locked: bool) -> HostState {
    HostState {
        on_battery: Some(on_battery),
        low_power: Some(low_power),
        locked: Some(locked),
    }
}

fn conditions(profile: PowerProfile, host: HostState) -> Conditions {
    Conditions { profile, host }
}

#[test]
fn only_battery_saver_stretches_the_intervals() {
    for which in ALL {
        for profile in [PowerProfile::Performance, PowerProfile::Balanced] {
            assert_eq!(interval(profile, which, MINUTE), MINUTE, "{which:?}");
        }
    }
    let saver = |which, minutes: u32| {
        interval(PowerProfile::BatterySaver, which, MINUTE * minutes).as_secs() / 60
    };
    assert_eq!(saver(Background::RepositoryPull, 15), 60);
    assert_eq!(saver(Background::PullRequestWatch, 2), 10);
    assert_eq!(saver(Background::UsageScan, 5), 30);
    assert_eq!(saver(Background::SettledPullRequests, 15), 30);
    assert_eq!(saver(Background::WorktreeReap, 60), 120);
    assert_eq!(saver(Background::UpdateCheck, 360), 720);
}

#[test]
fn each_profile_pauses_for_its_own_reasons() {
    use PowerProfile::{Balanced, BatterySaver, Performance};
    let cases = [
        (Performance, host(true, true, true), false),
        (Balanced, host(true, false, true), false),
        (Balanced, host(false, true, false), true),
        (BatterySaver, host(false, false, false), false),
        (BatterySaver, host(true, false, false), true),
        (BatterySaver, host(false, false, true), true),
        (Balanced, HostState::default(), false),
        (BatterySaver, HostState::default(), false),
    ];
    for (profile, host, expected) in cases {
        let now = conditions(profile, host);
        assert_eq!(paused(now, Background::RepositoryPull), expected, "{now:?}");
        assert!(!paused(now, Background::PullRequestWatch), "{now:?}");
    }
}

/// Seconds from `start` to the next pass.
async fn after(pace: &mut Pace, start: Instant) -> u64 {
    pace.due().await;
    start.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn a_change_of_profile_applies_to_a_wait_under_way() {
    let (send, receive) = watch::channel(Conditions::default());
    let start = Instant::now();
    let mut pace = Pace::new(
        Background::UsageScan,
        5 * MINUTE,
        Duration::ZERO,
        Duration::ZERO,
        receive,
    );
    assert_eq!(after(&mut pace, start).await, 0);
    assert_eq!(after(&mut pace, start).await, 300);
    tokio::spawn(async move {
        tokio::time::sleep(MINUTE).await;
        send.send_replace(conditions(PowerProfile::BatterySaver, HostState::default()));
        tokio::time::sleep(60 * MINUTE).await;
        drop(send);
    });
    assert_eq!(after(&mut pace, start).await, 300 + 30 * 60);
}

#[tokio::test(start_paused = true)]
async fn overdue_loops_run_once_and_apart_when_a_pause_ends() {
    let battery = conditions(PowerProfile::BatterySaver, host(true, false, false));
    let mains = conditions(PowerProfile::BatterySaver, host(false, false, false));
    let (send, receive) = watch::channel(battery);
    let start = Instant::now();
    let mut runs = JoinSet::new();
    for which in [Background::UsageScan, Background::RepositoryPull] {
        let mut pace = Pace::new(
            which,
            MINUTE,
            Duration::ZERO,
            Duration::from_secs(5),
            receive.clone(),
        );
        runs.spawn(async move {
            let first = after(&mut pace, start).await;
            let second = after(&mut pace, start).await;
            (which, first, second)
        });
    }
    // Many intervals pass paused.
    tokio::time::sleep(60 * MINUTE).await;
    send.send_replace(mains);
    let mut ran = Vec::new();
    while let Some(run) = runs.join_next().await {
        ran.push(run.expect("a pace"));
    }
    ran.sort_by_key(|(_, first, _)| *first);
    assert_eq!(
        ran,
        [
            // Five and ten seconds after the pause, then one interval later: no backlog.
            (Background::UsageScan, 3605, 3605 + 6 * 60),
            (Background::RepositoryPull, 3610, 3610 + 4 * 60),
        ]
    );
}

#[tokio::test]
async fn the_conditions_follow_the_setting_and_the_host() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let power = FakePower::default();
    let config = Config {
        power: Arc::new(power.clone()),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("apex.db"), config).await?;
    let seen = service.background.subscribe();
    service.refresh_background().await;
    assert_eq!(*seen.borrow(), Conditions::default());

    power.set_host_state(host(true, false, false));
    service
        .store
        .set_setting(
            SettingsScope::Global,
            SettingKey::PowerProfile,
            &serde_json::json!("batterySaver"),
        )
        .await?;
    service.on_setting_changed(SettingKey::PowerProfile).await;
    assert_eq!(
        *seen.borrow(),
        conditions(PowerProfile::BatterySaver, host(true, false, false))
    );
    Ok(())
}

#[tokio::test]
async fn the_reported_power_state_follows_the_host() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let power = FakePower::default();
    let config = Config {
        power: Arc::new(power.clone()),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("apex.db"), config).await?;
    let before = service.power_status().await;
    assert_eq!(before.profile, "balanced");
    assert!(before.supported && before.during_turns && !before.paused);
    assert_eq!(before.on_battery, None);

    // No loop looked in between: the read looks itself.
    power.set_host_state(host(false, true, false));
    let after = service.power_status().await;
    assert_eq!(after.low_power, Some(true));
    assert!(after.paused);
    Ok(())
}
