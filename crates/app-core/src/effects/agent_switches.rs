//! Settings › Agents' switches: reading every layer of a scope, and writing one agent's switch
//! into the scope's own (`agents.enabled` is stored whole, so a write keeps the others).

use ot_client::domain::{AgentSwitches, ScopedSetting, SettingKey, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, ClientFailure};
use crate::{agent_switch_settings, settings};

const KEY: SettingKey = SettingKey::AgentsEnabled;

pub(super) async fn load<C: AppClient>(client: &C, scope: SettingsScope, out: &Out) {
    let (inspection, agents) = tokio::join!(
        client.inspect_setting(ScopedSetting::Key(KEY), scope),
        client.agents_list()
    );
    let event = match inspection.and_then(|inspection| Ok((inspection, agents?))) {
        Ok((inspection, agents)) => agent_switch_settings::Event::Loaded { inspection, agents },
        Err(failure) => {
            out.failed(&failure);
            agent_switch_settings::Event::LoadFailed { scope, failure }
        }
    };
    send(out, event);
}

/// Switch one agent at `scope`, or make it inherit (`None`), and keep the scope's other switches.
pub(super) async fn write<C: AppClient>(
    client: &C,
    scope: SettingsScope,
    driver: &str,
    on: Option<bool>,
) -> Result<(), ClientFailure> {
    let entry = client.get_setting(scope, KEY).await?;
    let own = if entry.is_set {
        AgentSwitches::from_value(&entry.value)
    } else {
        AgentSwitches::default()
    };
    match own.with(driver, on).stored() {
        Some(value) => client.set_setting(scope, KEY, value).await.map(drop),
        None => client.clear_setting(scope, KEY).await.map(drop),
    }
}

/// Tell the page how a write at `scope` went.
pub(super) fn written(out: &Out, scope: SettingsScope, result: Result<(), ClientFailure>) {
    let event = match result {
        Ok(()) => agent_switch_settings::Event::Written { scope },
        Err(failure) => {
            out.failed(&failure);
            agent_switch_settings::Event::WriteFailed { scope, failure }
        }
    };
    send(out, event);
}

/// Read which agents are off where, for everything that picks one. A daemon that cannot say
/// leaves every agent pickable, and refuses on its own.
pub(super) async fn load_off<C: AppClient>(client: &C, out: &Out) {
    if let Ok(off) = client.chat_agents_off().await {
        out.send(Event::AgentsOffLoaded(off));
    }
}

fn send(out: &Out, event: agent_switch_settings::Event) {
    out.send(Event::Settings(settings::Event::AgentSwitches(event)));
}
