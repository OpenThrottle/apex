//! `devices.agent.*` (plan 01a2a1bd): what agents do with the devices of this machine, for
//! `ot-mcp --devices` and `ot device`.
//!
//! **Who may.** A call shows the grant of its turn ([`ot_agents::device_grant`]), which names the
//! chat; the setting `devices.agentsAllowed` and the chat's own switch are read again at every call, so
//! switching either off stops an agent mid-turn. A call without a grant is the user's own, from a
//! shell: only [`Caller::Local`] is answered.
//!
//! **Take control.** An agent opens a device before it uses it, which puts it in the thread's Devices
//! pane. When the user takes control, or just touches the device, the agent's input is refused with a
//! message; it may still look. **Hand back** gives it the device again, with a note in its next
//! result. The hold also ends with the agent's use of the device: its turn is over, the tab is closed
//! or the thread archived.
//!
//! Nothing here is stored: a restarted `otd` has issued no grants, so no agent uses a device.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jsonrpsee::types::ErrorObjectOwned;
use ot_agents::device_grant::DeviceGrantView;
use ot_api::domain::{ChatId, McpInstanceId, SettingKey, SettingsScope};
use ot_api::{
    ApiError, Base64Bytes, HostDevice, HostDeviceAction, HostDeviceAgentList, HostDeviceAgentUse,
    HostDeviceInput, HostDeviceOutcome, HostDeviceReply, HostDeviceState, HostDeviceTab,
    HostDeviceTabs, HostDeviceTouch, RpcResult,
};
use ot_devices::{DeviceId, Error};

use crate::devices::{ATTACH_LIMIT, device_error, device_id, wire_device};
use crate::rpc::store_error;
use crate::{Caller, Service};

/// A picture for a model: larger ones are scaled down by the vendors anyway.
const PICTURE_SIDE: u32 = 1568;
const PICTURE_BYTES: usize = 1024 * 1024;
const SWIPE: Duration = Duration::from_millis(300);
const LONGEST_SWIPE: Duration = Duration::from_secs(5);
/// How often a finger that swipes is moved.
const SWIPE_STEP: Duration = Duration::from_millis(20);

const HANDED_BACK: &str = "The user had control of this device and has handed it back to you. It may show something else now: take a screenshot before you go on.";

/// The devices agents have open.
#[derive(Debug, Default)]
pub(crate) struct AgentDevices(Mutex<Table>);

#[derive(Debug, Default)]
struct Table {
    uses: HashMap<DeviceId, Use>,
    /// Who started a device, while it runs: that thread's agent may shut it down again.
    started: HashMap<DeviceId, ChatId>,
}

#[derive(Debug, Default)]
struct Use {
    held: bool,
    by: HashMap<ChatId, Opened>,
}

#[derive(Debug)]
struct Opened {
    /// The turn's grant; the use ends with it.
    instance: McpInstanceId,
    /// The agent has yet to hear that the user handed the device back.
    handed_back: bool,
}

impl Table {
    /// Forget the uses whose turn is over, and a hold with the last of them.
    fn prune(&mut self, live: impl Fn(McpInstanceId) -> bool) {
        self.uses.retain(|_, used| {
            used.by.retain(|_, opened| live(opened.instance));
            !used.by.is_empty()
        });
    }
}

fn forbidden(why: &str) -> ErrorObjectOwned {
    ApiError::Forbidden(why.to_owned()).into()
}

fn invalid(why: String) -> ErrorObjectOwned {
    ApiError::Invalid(why).into()
}

fn held_message(id: &DeviceId) -> String {
    format!(
        "The user has control of {id} now, so it did not take this. Leave it alone until they hand it back; you can still look at it."
    )
}

impl Service {
    /// The table, without the uses whose turn is over.
    fn agent_devices(&self) -> MutexGuard<'_, Table> {
        let grants = &self.mcp.device_grants;
        let mut table = self
            .agent_devices
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        table.prune(|instance| grants.is_live(instance));
        table
    }

    /// Whose agent asks; `None` for the user's own shell.
    async fn device_agent(&self, grant: Option<&str>) -> RpcResult<Option<DeviceGrantView>> {
        let Some(token) = grant else {
            return match self.caller {
                Caller::Local => Ok(None),
                _ => Err(forbidden(
                    "this thread may not use devices: the user can turn on its Devices switch, beside the message box",
                )),
            };
        };
        let view = self.mcp.device_grants.lookup(token);
        let view = view.ok_or_else(|| forbidden("the turn this device access was for is over"))?;
        let allowed = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::DevicesAgentsAllowed)
            .await
            .map_err(store_error)?;
        if allowed != Some(serde_json::Value::Bool(true)) {
            return Err(forbidden(
                "the user has turned off “Agents can use devices” in Settings › Devices",
            ));
        }
        let chat = self.store.get_chat(view.chat).await.map_err(store_error)?;
        if !chat.is_some_and(|chat| chat.devices) {
            return Err(forbidden(
                "the user has turned off this thread's Devices switch",
            ));
        }
        Ok(Some(view))
    }

    pub(crate) async fn devices_agent_list_now(
        &self,
        grant: Option<&str>,
    ) -> RpcResult<HostDeviceAgentList> {
        let agent = self.device_agent(grant).await?;
        let devices = self.devices_list_now().await;
        let table = self.agent_devices();
        let ids = |wanted: &dyn Fn(&Use) -> bool| {
            let uses = table.uses.iter().filter(|(_, used)| wanted(used));
            let mut ids: Vec<String> = uses.map(|(id, _)| id.to_string()).collect();
            ids.sort();
            ids
        };
        Ok(HostDeviceAgentList {
            open: agent.map_or_else(Vec::new, |agent| {
                ids(&|used| used.by.contains_key(&agent.chat))
            }),
            held: ids(&|used| used.held),
            devices,
        })
    }

    pub(crate) async fn devices_agent_act_now(
        &self,
        grant: Option<&str>,
        id: &str,
        action: HostDeviceAction,
    ) -> RpcResult<HostDeviceReply> {
        let agent = self.device_agent(grant).await?;
        let id = device_id(id)?;
        let looks = matches!(
            action,
            HostDeviceAction::Screenshot | HostDeviceAction::Inspect
        );
        let ends = matches!(action, HostDeviceAction::Close { .. });
        let opens = matches!(action, HostDeviceAction::Open);
        match agent {
            Some(agent) if opens || ends => {
                // Closing one the user holds only gives it up.
                if !ends || matches!(action, HostDeviceAction::Close { shut_down: true }) {
                    self.refuse_held(&id)?;
                }
                if ends && !self.agent_has_open(agent, &id) {
                    return Err(not_open(&id));
                }
            }
            Some(agent) => {
                if !self.agent_has_open(agent, &id) {
                    return Err(not_open(&id));
                }
                if !looks {
                    self.refuse_held(&id)?;
                }
            }
            // The user's own shell, in the way of an agent like their hand in the pane.
            None if !looks && !opens => self.user_uses_device(&id),
            None => {}
        }
        let outcome = self.agent_act(agent, &id, action).await?;
        let handed_back = agent.is_some_and(|agent| {
            self.agent_devices()
                .uses
                .get_mut(&id)
                .and_then(|used| used.by.get_mut(&agent.chat))
                .is_some_and(|opened| std::mem::take(&mut opened.handed_back))
        });
        Ok(HostDeviceReply {
            note: handed_back.then(|| HANDED_BACK.to_owned()),
            outcome,
        })
    }

    async fn agent_act(
        &self,
        agent: Option<DeviceGrantView>,
        id: &DeviceId,
        action: HostDeviceAction,
    ) -> RpcResult<HostDeviceOutcome> {
        let name = id.to_string();
        let send = |input| self.send_to_device_for(agent, id, input);
        match action {
            HostDeviceAction::Open => {
                let device = self.open_for_agent(agent, id).await?;
                return Ok(HostDeviceOutcome::Opened { device });
            }
            HostDeviceAction::Close { shut_down } => {
                self.close_for_agent(agent, id, shut_down).await?
            }
            HostDeviceAction::Screenshot => return self.picture(&name).await,
            HostDeviceAction::Inspect => {
                let inspection = self.devices_inspect_now(&name).await?;
                return Ok(HostDeviceOutcome::Inspection { inspection });
            }
            HostDeviceAction::Tap { x, y } => send(HostDeviceInput::Tap { x, y }).await?,
            HostDeviceAction::Swipe {
                from_x,
                from_y,
                to_x,
                to_y,
                duration_ms,
            } => {
                let time = duration_ms.map_or(SWIPE, |ms| Duration::from_millis(ms.into()));
                let time = time.min(LONGEST_SWIPE);
                self.swipe(agent, id, [from_x, from_y], [to_x, to_y], time)
                    .await?;
            }
            HostDeviceAction::Type { text, submit } => {
                if !text.is_empty() {
                    send(HostDeviceInput::Text { text }).await?;
                }
                if submit {
                    send(key("Enter".to_owned())).await?;
                }
            }
            HostDeviceAction::Key { key: name } => send(key(name)).await?,
            HostDeviceAction::Press { button } => {
                let button = crate::devices::button(button);
                self.send_to_device(&name, &ot_devices::Input::Button(button))
                    .await?;
            }
            HostDeviceAction::Rotate { rotation } => {
                let rotation = crate::devices::rotation(rotation);
                self.send_to_device(&name, &ot_devices::Input::Rotate(rotation))
                    .await?;
            }
            HostDeviceAction::Install { path } => {
                let (host, of) = (self.config.devices.clone(), id.clone());
                let path = PathBuf::from(path);
                // Goes on when the client stops waiting: half an install helps nobody.
                let installing = tokio::spawn(async move { host.install(&of, &path).await });
                match tokio::time::timeout(ATTACH_LIMIT, installing).await {
                    Ok(done) => done
                        .map_err(|err| ApiError::Internal(err.to_string()))?
                        .map_err(device_error)?,
                    Err(_) => {
                        return Err(invalid(format!(
                            "The app is still being installed on {id}: look again in a minute"
                        )));
                    }
                }
            }
            HostDeviceAction::Launch { app } => {
                let launched = self.config.devices.launch(id, &app).await;
                launched.map_err(device_error)?;
            }
        }
        Ok(HostDeviceOutcome::Done)
    }

    /// Input, unless the user took the device since the last of it.
    async fn send_to_device_for(
        &self,
        agent: Option<DeviceGrantView>,
        id: &DeviceId,
        input: HostDeviceInput,
    ) -> RpcResult<()> {
        if agent.is_some() {
            self.refuse_held(id)?;
        }
        self.send_to_device(&id.to_string(), &crate::devices::input(input)?)
            .await
    }

    async fn swipe(
        &self,
        agent: Option<DeviceGrantView>,
        id: &DeviceId,
        from: [f64; 2],
        to: [f64; 2],
        time: Duration,
    ) -> RpcResult<()> {
        let touch = |phase, [x, y]: [f64; 2]| HostDeviceInput::Touch { phase, x, y };
        let steps = (time.as_millis() / SWIPE_STEP.as_millis()).max(1);
        let steps = u32::try_from(steps).unwrap_or(1);
        self.send_to_device_for(agent, id, touch(HostDeviceTouch::Down, from))
            .await?;
        let mut at = from;
        for step in 1..=steps {
            tokio::time::sleep(SWIPE_STEP).await;
            let done = f64::from(step) / f64::from(steps);
            let next = [0, 1].map(|axis| from[axis] + (to[axis] - from[axis]) * done);
            let moved = self
                .send_to_device_for(agent, id, touch(HostDeviceTouch::Move, next))
                .await;
            if let Err(err) = moved {
                // Without this the finger would stay down for whoever is next.
                let up = crate::devices::input(touch(HostDeviceTouch::Up, at))?;
                let _ = self.send_to_device(&id.to_string(), &up).await;
                return Err(err);
            }
            at = next;
        }
        let up = crate::devices::input(touch(HostDeviceTouch::Up, at))?;
        self.send_to_device(&id.to_string(), &up).await
    }

    async fn picture(&self, id: &str) -> RpcResult<HostDeviceOutcome> {
        let taken = self.devices_screenshot_now(id).await?;
        let png = taken.data.0;
        let (png, smaller) = tokio::task::spawn_blocking(move || {
            let smaller = ot_file_drop::decode::shrink_to(&png, PICTURE_SIDE, PICTURE_BYTES);
            (png, smaller)
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(match smaller.map_err(ApiError::Internal)? {
            Some(picture) => HostDeviceOutcome::Screenshot {
                mime: picture.mime.to_owned(),
                data: Base64Bytes(picture.bytes),
            },
            None => HostDeviceOutcome::Screenshot {
                mime: "image/png".to_owned(),
                data: Base64Bytes(png),
            },
        })
    }

    /// Start the device unless it runs, show it in the thread's pane, and wait until it is ready.
    async fn open_for_agent(
        &self,
        agent: Option<DeviceGrantView>,
        id: &DeviceId,
    ) -> RpcResult<HostDevice> {
        let host = self.config.devices.clone();
        let deadline = tokio::time::Instant::now() + ATTACH_LIMIT;
        let running = match host.running(id).await {
            Err(Error::NotRunning(_) | Error::NotLeased(_) | Error::Boot(..)) => None,
            other => Some(other.map_err(device_error)?),
        };
        let was_off = running.is_none();
        let device = match running {
            Some(device) => device,
            None => host.boot(id).await.map_err(device_error)?,
        };
        if was_off && agent.is_none() {
            self.device_was_stopped(id);
        }
        if let Some(agent) = agent {
            {
                let mut table = self.agent_devices();
                if was_off {
                    table.started.insert(id.clone(), agent.chat);
                }
                let opened = Opened {
                    instance: agent.instance,
                    handed_back: false,
                };
                let used = table.uses.entry(id.clone()).or_default();
                used.by.entry(agent.chat).or_insert(opened).instance = agent.instance;
            }
            let shown = wire_device(device.clone());
            // Beside the tab the user looks at, not in place of it.
            self.store
                .open_device_tab(agent.chat, &shown.id, &shown.name, shown.kind, false)
                .await
                .map_err(store_error)?;
            self.device_tabs.changed(agent.chat);
        }
        let attached = tokio::time::timeout_at(deadline, host.attach(id)).await;
        match attached {
            Ok(attached) => attached.map(wire_device).map_err(device_error),
            Err(_) => Ok(HostDevice {
                state: HostDeviceState::Booting,
                ..wire_device(device)
            }),
        }
    }

    async fn close_for_agent(
        &self,
        agent: Option<DeviceGrantView>,
        id: &DeviceId,
        shut_down: bool,
    ) -> RpcResult<()> {
        if let Some(agent) = agent {
            {
                let mut table = self.agent_devices();
                let others = |used: &Use| used.by.keys().any(|chat| *chat != agent.chat);
                if shut_down
                    && (table.started.get(id) != Some(&agent.chat)
                        || table.uses.get(id).is_some_and(others))
                {
                    return Err(invalid(format!(
                        "{id} was not started for this thread, or another one uses it: close it without shutting it down"
                    )));
                }
                if let Some(used) = table.uses.get_mut(id) {
                    used.by.remove(&agent.chat);
                }
                table.prune(|_| true);
            }
            self.device_tabs.changed(agent.chat);
        }
        if shut_down {
            self.config
                .devices
                .shutdown(id)
                .await
                .map_err(device_error)?;
            self.device_was_stopped(id);
        }
        Ok(())
    }

    fn agent_has_open(&self, agent: DeviceGrantView, id: &DeviceId) -> bool {
        let table = self.agent_devices();
        let used = table.uses.get(id);
        used.is_some_and(|used| used.by.contains_key(&agent.chat))
    }

    fn refuse_held(&self, id: &DeviceId) -> RpcResult<()> {
        let held = self.agent_devices().uses.get(id).is_some_and(|u| u.held);
        if held {
            Err(invalid(held_message(id)))
        } else {
            Ok(())
        }
    }

    /// The user or their shell started or shut the device down: it is no agent's to shut down.
    pub(crate) fn device_was_stopped(&self, id: &DeviceId) {
        self.agent_devices().started.remove(id);
    }

    /// Set whether the user has control of a device agents have open. Their panes are told.
    fn hold_device(&self, id: &DeviceId, held: bool) {
        let chats: Vec<ChatId> = {
            let mut table = self.agent_devices();
            match table.uses.get_mut(id) {
                Some(used) if used.held != held => {
                    used.held = held;
                    for opened in used.by.values_mut() {
                        opened.handed_back = !held;
                    }
                    used.by.keys().copied().collect()
                }
                _ => Vec::new(),
            }
        };
        for chat in chats {
            self.device_tabs.changed(chat);
        }
    }

    /// The user's own input to a device: they have control of it now, if an agent has it open.
    pub(crate) fn user_uses_device(&self, id: &DeviceId) {
        self.hold_device(id, true);
    }

    /// The thread's tab of a device was closed: there is nowhere left to hand it back from.
    pub(crate) fn device_tab_was_closed(&self, chat: ChatId, id: &DeviceId) {
        let only = {
            let table = self.agent_devices();
            let used = table.uses.get(id);
            used.is_some_and(|used| used.by.contains_key(&chat) && used.by.len() == 1)
        };
        if only {
            self.hold_device(id, false);
        }
    }

    /// The thread was archived or deleted: what the user held of its agent's is handed back.
    pub(crate) fn hand_back_chat_devices(&self, chat: ChatId) {
        let open: HashSet<DeviceId> = {
            let table = self.agent_devices();
            let uses = table.uses.iter();
            uses.filter(|(_, used)| used.by.contains_key(&chat))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in open {
            self.device_tab_was_closed(chat, &id);
        }
    }

    pub(crate) async fn devices_agent_take_control_now(
        &self,
        chat_id: ChatId,
        id: &str,
    ) -> RpcResult<HostDeviceTabs> {
        let id = device_id(id)?;
        let has = {
            let table = self.agent_devices();
            let used = table.uses.get(&id);
            used.is_some_and(|used| used.by.contains_key(&chat_id))
        };
        if !has {
            return Err(ApiError::NotFound(format!("agent using {id}")).into());
        }
        self.hold_device(&id, true);
        self.device_tabs_of(chat_id).await
    }

    pub(crate) async fn devices_agent_hand_back_now(
        &self,
        chat_id: ChatId,
        id: &str,
    ) -> RpcResult<HostDeviceTabs> {
        self.hold_device(&device_id(id)?, false);
        self.device_tabs_of(chat_id).await
    }

    /// `tabs` with how the thread's agent stands with each device.
    pub(crate) fn with_device_agents(
        &self,
        chat_id: ChatId,
        mut tabs: Vec<HostDeviceTab>,
    ) -> Vec<HostDeviceTab> {
        let table = self.agent_devices();
        for tab in &mut tabs {
            let id: Option<DeviceId> = tab.device_id.parse().ok();
            let used = id.and_then(|id| table.uses.get(&id));
            tab.agent = used
                .filter(|used| used.by.contains_key(&chat_id))
                .map(|used| HostDeviceAgentUse { held: used.held });
        }
        tabs
    }
}

fn key(name: String) -> HostDeviceInput {
    HostDeviceInput::Key {
        key: name,
        modifiers: ot_api::HostDeviceModifiers::default(),
    }
}

fn not_open(id: &DeviceId) -> ErrorObjectOwned {
    invalid(format!("{id} is not open in this turn: open it first"))
}

#[cfg(test)]
mod tests;
