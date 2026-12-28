//! `devices.agent.*` on made-up devices: who may call it, taking control and handing back, and what
//! ends an agent's use of a device.

use std::path::PathBuf;

use ot_agents::device_grant::DeviceGrant;
use ot_api::domain::NewChat;
use ot_api::{HostDeviceButton, HostDeviceInput, HostDeviceKind, OtApiServer as _, codes};

use super::*;
use crate::Config;

const IPHONE: &str = "ios:FAKE-IPHONE-17";
const PRO: &str = "ios:FAKE-IPHONE-17-PRO";
const TAP: HostDeviceAction = HostDeviceAction::Tap { x: 0.5, y: 0.25 };

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    chat: ChatId,
}

impl Rig {
    /// A daemon with agents allowed, and a thread with its Devices switch on.
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            devices: ot_devices::DeviceHosts::fake(Some(dir.path().join("devices.log"))),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let chat = Self::chat(&service).await?;
        let rig = Self { dir, service, chat };
        rig.allow(true).await?;
        Ok(rig)
    }

    async fn chat(service: &Service) -> anyhow::Result<ChatId> {
        let chat = service
            .store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ot_api::domain::ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?;
        service.store.set_chat_devices(chat.id, true).await?;
        Ok(chat.id)
    }

    async fn allow(&self, allowed: bool) -> anyhow::Result<()> {
        let key = SettingKey::DevicesAgentsAllowed;
        let value = serde_json::json!(allowed);
        self.service
            .store
            .set_setting(SettingsScope::Global, key, &value)
            .await?;
        Ok(())
    }

    /// The grant of a turn that runs now.
    fn turn(&self) -> anyhow::Result<DeviceGrant> {
        Ok(self.service.mcp.device_grants.issue(self.chat)?)
    }

    async fn act(
        &self,
        turn: &DeviceGrant,
        id: &str,
        action: HostDeviceAction,
    ) -> RpcResult<HostDeviceReply> {
        let grant = Some(turn.token().to_owned());
        self.service
            .devices_agent_act(grant, id.to_owned(), action)
            .await
    }

    /// The thread's tabs: each device, whether it is selected, and whether the user holds it from an
    /// agent.
    async fn tabs(&self) -> anyhow::Result<Vec<(String, bool, Option<bool>)>> {
        let tabs = self.service.device_tabs_of(self.chat).await?.tabs;
        let tabs = tabs.into_iter();
        Ok(tabs
            .map(|tab| (tab.device_id, tab.selected, tab.agent.map(|a| a.held)))
            .collect())
    }

    /// What `device` was told.
    fn told(&self, device: &str) -> Vec<String> {
        let log: PathBuf = self.dir.path().join("devices.log");
        let log = std::fs::read_to_string(log).unwrap_or_default();
        let lines = log.lines();
        lines
            .filter_map(|line| line.strip_prefix(device)?.strip_prefix(' '))
            .map(str::to_owned)
            .collect()
    }
}

/// The message of a refusal with `code`.
fn refused<T: std::fmt::Debug>(result: RpcResult<T>, code: i32) -> String {
    let err = result.expect_err("a refusal");
    assert_eq!(err.code(), code, "{err:?}");
    err.message().to_owned()
}

/// A device on a machine added over SSH, with this machine's of the same name left alone.
#[tokio::test]
async fn an_agent_uses_a_device_on_another_machine() -> anyhow::Result<()> {
    const REMOTE: &str = "ssh://studio/ios:FAKE-IPHONE-17";
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    refused(
        rig.act(&turn, REMOTE, HostDeviceAction::Open).await,
        codes::INVALID,
    );
    rig.service.devices_sources_add("studio".to_owned()).await?;
    let opened = rig.act(&turn, REMOTE, HostDeviceAction::Open).await?;
    let HostDeviceOutcome::Opened { device } = opened.outcome else {
        anyhow::bail!("not opened: {opened:?}");
    };
    let note = device.localhost_note().unwrap_or_default();
    assert!(note.contains("on studio"), "{note}");
    rig.act(&turn, REMOTE, TAP).await?;
    let told = rig.told("studio/FAKE-IPHONE-17");
    assert!(
        told.iter().any(|line| line.starts_with("touch down")),
        "{told:?}"
    );
    assert!(rig.told("FAKE-IPHONE-17").is_empty());
    assert_eq!(rig.tabs().await?, [(REMOTE.to_owned(), true, Some(false))]);
    Ok(())
}

#[tokio::test]
async fn only_a_turn_that_may_use_devices_is_answered() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    rig.act(&turn, IPHONE, TAP).await?;

    // Both switches are read again at each call.
    rig.allow(false).await?;
    let why = refused(rig.act(&turn, IPHONE, TAP).await, codes::FORBIDDEN);
    assert!(why.contains("Settings › Devices"), "{why}");
    rig.allow(true).await?;
    rig.service.store.set_chat_devices(rig.chat, false).await?;
    let why = refused(rig.act(&turn, IPHONE, TAP).await, codes::FORBIDDEN);
    assert!(why.contains("Devices switch"), "{why}");
    rig.service.store.set_chat_devices(rig.chat, true).await?;
    rig.act(&turn, IPHONE, TAP).await?;

    // The turn is over.
    let token = Some(turn.token().to_owned());
    drop(turn);
    refused(
        rig.service.devices_agent_list(token).await,
        codes::FORBIDDEN,
    );

    // Without a grant only the user's own shell is answered.
    let agent = rig.service.as_caller(Caller::LEGACY_AGENT);
    let why = refused(agent.devices_agent_list(None).await, codes::FORBIDDEN);
    assert!(why.contains("Devices switch"), "{why}");
    let list = rig.service.devices_agent_list(None).await?;
    assert!(list.devices.len() > 1 && list.open.is_empty());
    let id = IPHONE.to_owned();
    rig.service.devices_agent_act(None, id, TAP).await?;
    Ok(())
}

#[tokio::test]
async fn while_the_user_holds_a_device_the_agent_only_looks() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    let why = refused(rig.act(&turn, IPHONE, TAP).await, codes::INVALID);
    assert!(why.contains("open it first"), "{why}");
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    assert_eq!(rig.tabs().await?, [(IPHONE.to_owned(), true, Some(false))]);

    let held = rig
        .service
        .devices_agent_take_control(rig.chat, IPHONE.to_owned())
        .await?;
    assert!(held.tabs[0].agent.is_some_and(|agent| agent.held));
    let before = rig.told("FAKE-IPHONE-17").len();
    for action in [
        TAP,
        HostDeviceAction::Open,
        HostDeviceAction::Press {
            button: HostDeviceButton::Home,
        },
        HostDeviceAction::Type {
            text: "hi".to_owned(),
            submit: true,
        },
        HostDeviceAction::Launch {
            app: "com.example.app".to_owned(),
        },
        HostDeviceAction::Close { shut_down: true },
    ] {
        let why = refused(rig.act(&turn, IPHONE, action).await, codes::INVALID);
        assert!(why.contains("The user has control"), "{why}");
    }
    assert_eq!(
        rig.told("FAKE-IPHONE-17").len(),
        before,
        "nothing got there"
    );
    let list = rig
        .service
        .devices_agent_list(Some(turn.token().to_owned()));
    assert_eq!(list.await?.held, [IPHONE]);
    let seen = rig.act(&turn, IPHONE, HostDeviceAction::Inspect).await?;
    assert!(matches!(seen.outcome, HostDeviceOutcome::Inspection { .. }));

    rig.service
        .devices_agent_hand_back(rig.chat, IPHONE.to_owned())
        .await?;
    let reply = rig.act(&turn, IPHONE, TAP).await?;
    assert_eq!(reply.note.as_deref(), Some(HANDED_BACK), "told once");
    assert_eq!(rig.act(&turn, IPHONE, TAP).await?.note, None);
    Ok(())
}

#[tokio::test]
async fn the_users_own_input_takes_control() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    let tap = || HostDeviceInput::Tap { x: 0.1, y: 0.1 };
    // Of a device no agent has open there is nothing to take.
    rig.service.devices_input(IPHONE.to_owned(), tap()).await?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    rig.act(&turn, IPHONE, TAP).await?;
    rig.service.devices_input(IPHONE.to_owned(), tap()).await?;
    refused(rig.act(&turn, IPHONE, TAP).await, codes::INVALID);
    assert_eq!(rig.tabs().await?, [(IPHONE.to_owned(), true, Some(true))]);

    // Closing the tab leaves nowhere to hand it back from.
    let id = IPHONE.to_owned();
    rig.service.devices_tabs_close(rig.chat, id).await?;
    rig.act(&turn, IPHONE, TAP).await?;
    Ok(())
}

#[tokio::test]
async fn a_swipe_stops_when_the_user_takes_the_device() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    let swipe = HostDeviceAction::Swipe {
        from_x: 0.5,
        from_y: 0.8,
        to_x: 0.5,
        to_y: 0.2,
        duration_ms: Some(5000),
    };
    let take = async {
        while !rig
            .told("FAKE-IPHONE-17")
            .iter()
            .any(|line| line.starts_with("touch move"))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        rig.service
            .devices_agent_take_control(rig.chat, IPHONE.to_owned())
            .await
    };
    let take = tokio::time::timeout(Duration::from_secs(5), take);
    let (swiped, taken) = tokio::join!(rig.act(&turn, IPHONE, swipe), take);
    taken??;
    refused(swiped, codes::INVALID);
    let told = rig.told("FAKE-IPHONE-17");
    let last = told.last().expect("input");
    assert!(last.starts_with("touch up"), "the finger is lifted: {last}");
    Ok(())
}

#[tokio::test]
async fn archiving_hands_back_and_the_turns_end_lets_go() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    let take = || {
        rig.service
            .devices_agent_take_control(rig.chat, IPHONE.to_owned())
    };
    take().await?;
    rig.service.chat_archive(rig.chat, None).await?;
    rig.act(&turn, IPHONE, TAP).await?;
    rig.service.chat_unarchive(rig.chat).await?;

    take().await?;
    drop(turn);
    refused(take().await, codes::NOT_FOUND);
    let next = rig.turn()?;
    rig.act(&next, IPHONE, HostDeviceAction::Open).await?;
    rig.act(&next, IPHONE, TAP).await?;
    Ok(())
}

#[tokio::test]
async fn an_agent_shuts_down_only_what_its_thread_started() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let service = &rig.service;
    let turn = rig.turn()?;
    let end = HostDeviceAction::Close { shut_down: true };
    // The user looks at the phone: the agent's tab does not take its place.
    let (id, kind) = ("adb:FAKEPHONE".to_owned(), HostDeviceKind::AndroidPhysical);
    let name = "Pixel 8".to_owned();
    service.devices_tabs_open(rig.chat, id, name, kind).await?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    let opened = rig.act(&turn, PRO, HostDeviceAction::Open).await?;
    let HostDeviceOutcome::Opened { device } = opened.outcome else {
        anyhow::bail!("not opened: {opened:?}");
    };
    assert_eq!(device.state, HostDeviceState::Booted);
    let selected: Vec<_> = rig.tabs().await?.into_iter().map(|tab| tab.1).collect();
    assert_eq!(selected, [true, false, false]);

    let why = refused(rig.act(&turn, IPHONE, end.clone()).await, codes::INVALID);
    assert!(why.contains("was not started for this thread"), "{why}");
    // Another turn of the same thread may end it too.
    drop(turn);
    let turn = rig.turn()?;
    rig.act(&turn, PRO, HostDeviceAction::Open).await?;
    rig.act(&turn, PRO, end).await?;
    assert!(
        rig.told("FAKE-IPHONE-17-PRO")
            .contains(&"shutdown".to_owned())
    );
    let why = refused(rig.act(&turn, PRO, TAP).await, codes::INVALID);
    assert!(why.contains("open it first"), "{why}");
    Ok(())
}

#[tokio::test]
async fn an_agents_picture_is_one_a_model_takes() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn()?;
    rig.act(&turn, IPHONE, HostDeviceAction::Open).await?;
    let taken = rig.act(&turn, IPHONE, HostDeviceAction::Screenshot).await?;
    let HostDeviceOutcome::Screenshot { mime, data } = taken.outcome else {
        anyhow::bail!("no picture: {taken:?}");
    };
    assert!(mime.starts_with("image/") && !data.0.is_empty() && data.0.len() <= PICTURE_BYTES);
    Ok(())
}
