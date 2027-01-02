//! The hold for running chat turns (plan 01a2d21b), driven through the store's turn events.

use std::sync::Arc;
use std::time::Duration;

use ot_api::domain::{
    ChatAccess, ChatTurnId, NewChat, NewChatTurn, PermissionAnswer, PermissionResolvedBy,
    SettingKey, SettingsScope, TurnStatus,
};
use ot_api::{KeepAwakeSetting, KeepAwakeSettingUpdate};
use ot_power::{FakePower, HostState};
use serde_json::json;
use tokio::sync::watch;

use crate::{Config, Service};

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    power: FakePower,
    shutdown: watch::Sender<bool>,
}

impl Rig {
    /// An `otd` with only the turn loop running, over a `keep-awake.json` holding `saved`.
    async fn start(saved: Option<&str>, turn_wait_hold: Duration) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        if let Some(saved) = saved {
            std::fs::write(dir.path().join(super::FILE), saved)?;
        }
        let power = FakePower::default();
        let config = Config {
            model_dir: dir.path().join("no-model"),
            power: Arc::new(power.clone()),
            turn_wait_hold,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let shutdown = watch::Sender::new(false);
        let looping = service.clone();
        let stop = shutdown.subscribe();
        tokio::spawn(async move { looping.turn_awake_loop(stop).await });
        Ok(Self {
            dir,
            service,
            power,
            shutdown,
        })
    }

    async fn running_turn(&self) -> anyhow::Result<ChatTurnId> {
        let store = self.service.store();
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?;
        let turn = store
            .append_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        store.start_chat_turn(turn.id).await?;
        Ok(turn.id)
    }

    async fn finish(&self, turn: ChatTurnId, status: TurnStatus) -> anyhow::Result<()> {
        self.service
            .store()
            .finish_chat_turn(turn, status, None, None)
            .await?;
        Ok(())
    }

    async fn holds(&self, expected: usize) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.power.holds() != expected {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("{} holds, not {expected}", self.power.holds()))
    }

    fn during_turns(&self, during_turns: bool) -> anyhow::Result<KeepAwakeSetting> {
        Ok(self.service.keep_awake_update(&KeepAwakeSettingUpdate {
            during_turns: Some(during_turns),
            ..KeepAwakeSettingUpdate::default()
        })?)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shutdown.send_replace(true);
    }
}

const LONG: Duration = Duration::from_secs(30 * 60);

#[tokio::test]
async fn one_hold_from_the_first_turn_until_the_last_ends_however_it_ends() -> anyhow::Result<()> {
    let rig = Rig::start(None, LONG).await?;
    for status in [
        TurnStatus::Completed,
        TurnStatus::Failed,
        TurnStatus::Cancelled,
    ] {
        let first = rig.running_turn().await?;
        rig.holds(1).await?;
        let second = rig.running_turn().await?;
        rig.finish(first, status).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(rig.power.holds(), 1, "{status:?}: one turn still runs");
        rig.finish(second, status).await?;
        rig.holds(0).await?;
    }
    assert_eq!(rig.power.display_holds(), 0);
    Ok(())
}

#[tokio::test]
async fn a_file_without_the_field_is_on_and_keeps_enabled() -> anyhow::Result<()> {
    let rig = Rig::start(Some(r#"{"enabled": true}"#), LONG).await?;
    let setting = rig.service.keep_awake_setting();
    assert!(setting.enabled && setting.during_turns, "{setting:?}");
    rig.during_turns(false)?;
    let saved = std::fs::read_to_string(rig.dir.path().join(super::FILE))?;
    let saved: serde_json::Value = serde_json::from_str(&saved)?;
    assert_eq!(saved, json!({"enabled": true, "duringTurns": false}));
    Ok(())
}

#[tokio::test]
async fn the_switch_lets_go_and_takes_again_mid_turn() -> anyhow::Result<()> {
    let rig = Rig::start(None, LONG).await?;
    rig.running_turn().await?;
    rig.holds(1).await?;
    assert!(!rig.during_turns(false)?.during_turns);
    assert_eq!(rig.power.holds(), 0, "at once");
    assert!(rig.during_turns(true)?.during_turns);
    assert_eq!(rig.power.holds(), 1);
    Ok(())
}

#[tokio::test]
async fn a_turn_that_waited_too_long_lets_go_until_it_is_answered() -> anyhow::Result<()> {
    let rig = Rig::start(None, Duration::from_secs(1)).await?;
    let turn = rig.running_turn().await?;
    rig.holds(1).await?;
    rig.service
        .store()
        .record_permission_request(turn, "r1", "Bash", &json!({"command": "ls"}), None, None)
        .await?;
    assert_eq!(rig.power.holds(), 1, "a fresh card still holds");
    rig.holds(0).await?;
    rig.service
        .store()
        .answer_permission_request(
            turn,
            "r1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    rig.holds(1).await?;
    Ok(())
}

#[tokio::test]
async fn battery_saver_lets_go_on_battery_only() -> anyhow::Result<()> {
    let rig = Rig::start(None, LONG).await?;
    let other = rig.power.clone();
    let run = ot_power::Power::keep_awake(&other, "an automation run")?;
    rig.running_turn().await?;
    rig.holds(2).await?;
    let on_battery = |on_battery| HostState {
        on_battery: Some(on_battery),
        ..HostState::default()
    };
    rig.power.set_host_state(on_battery(true));
    rig.service.refresh_background().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.power.holds(), 2, "Balanced holds on battery");

    rig.service
        .store()
        .set_setting(
            SettingsScope::Global,
            SettingKey::PowerProfile,
            &json!("batterySaver"),
        )
        .await?;
    rig.service.refresh_background().await;
    rig.holds(1).await?;
    rig.power.set_host_state(on_battery(false));
    rig.service.refresh_background().await;
    rig.holds(2).await?;
    drop(run);
    Ok(())
}
