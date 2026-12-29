//! Settings › Threads' reads and writes, and the read of a setting with what it inherits that
//! Settings › Permissions shares.

use ot_client::SettingEntry;
use ot_client::domain::{SettingKey, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, ClientFailure};
use crate::{settings, thread_settings};

/// What `scope` stores for `key`, and the entry it inherits: its project's when that is set, else
/// the global one. The same entry twice at All repositories.
pub(super) async fn own_and_inherited<C: AppClient>(
    client: &C,
    scope: SettingsScope,
    key: SettingKey,
) -> Result<(SettingEntry, SettingEntry), ClientFailure> {
    let own = client.get_setting(scope, key).await?;
    let project = match scope {
        SettingsScope::Global => return Ok((own.clone(), own)),
        SettingsScope::Project(_) => None,
        SettingsScope::Repository(id) => {
            client.resolve_repository_setting(id, key).await?.project_id
        }
    };
    if let Some(project) = project {
        let inherited = client
            .get_setting(SettingsScope::Project(project), key)
            .await?;
        if inherited.is_set {
            return Ok((own, inherited));
        }
    }
    let global = client.get_setting(SettingsScope::Global, key).await?;
    Ok((own, global))
}

pub(super) async fn load<C: AppClient>(
    client: &C,
    scope: SettingsScope,
) -> Result<thread_settings::Event, ClientFailure> {
    let mut rows = Vec::new();
    for key in thread_settings::KEYS {
        if key.never_global() && scope == SettingsScope::Global {
            continue;
        }
        rows.push(own_and_inherited(client, scope, key).await?);
    }
    // The agents a default can name; only a project or repository has one.
    let capabilities = if scope == SettingsScope::Global {
        Vec::new()
    } else {
        client.chat_capabilities().await?
    };
    Ok(thread_settings::Event::Loaded {
        scope,
        rows,
        capabilities,
    })
}

/// Tell the page how a write at `scope` went.
pub(super) fn written(out: &Out, scope: SettingsScope, result: Result<(), ClientFailure>) {
    let event = match result {
        Ok(()) => thread_settings::Event::Written { scope },
        Err(failure) => {
            out.failed(&failure);
            thread_settings::Event::WriteFailed { scope, failure }
        }
    };
    out.send(Event::Settings(settings::Event::Threads(event)));
}
