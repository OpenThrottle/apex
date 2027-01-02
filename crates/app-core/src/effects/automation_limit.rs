//! How many automations may run at once (OT plan 01a2cfe3).

use ot_client::domain::{SettingKey, SettingsScope, automation_slots};

use super::Out;
use crate::app::Event;
use crate::automation_limit::Event as LimitEvent;
use crate::client::AppClient;
use crate::settings;

const KEY: SettingKey = SettingKey::AutomationsMaxConcurrent;

fn send(out: &Out, event: LimitEvent) {
    out.send(Event::Settings(settings::Event::AutomationLimit(event)));
}

pub(super) async fn load<C: AppClient>(client: &C, out: &Out) {
    let event = match client.get_setting(SettingsScope::Global, KEY).await {
        Ok(entry) => LimitEvent::Loaded(automation_slots(&entry.value)),
        Err(failure) => {
            out.failed(&failure);
            LimitEvent::LoadFailed(failure)
        }
    };
    send(out, event);
}

pub(super) async fn save<C: AppClient>(client: &C, most: Option<u32>, out: &Out) {
    let saved = match most {
        Some(most) => {
            client
                .set_setting(SettingsScope::Global, KEY, most.into())
                .await
        }
        None => client.clear_setting(SettingsScope::Global, KEY).await,
    };
    let event = match saved {
        Ok(entry) => LimitEvent::Saved(automation_slots(&entry.value)),
        Err(failure) => {
            out.failed(&failure);
            LimitEvent::SaveFailed(failure)
        }
    };
    send(out, event);
}
