//! How long logs and recordings are kept, and which recordings that removed (OT plan 01a2bf4f).

use ot_client::domain::{ChatId, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::AppClient;
use crate::storage::{RetentionEvent, RetentionKind};
use crate::{conversation, settings};

fn send(out: &Out, event: RetentionEvent) {
    out.send(Event::Settings(settings::Event::Storage(
        crate::storage::Event::Retention(event),
    )));
}

pub(super) async fn preview<C: AppClient>(
    client: &C,
    kind: RetentionKind,
    days: Option<u32>,
    out: &Out,
) {
    let asked = client.storage_retention_preview(kind.key(), days.into());
    let event = match asked.await {
        Ok(preview) => RetentionEvent::Previewed {
            kind,
            days,
            preview,
        },
        Err(failure) => RetentionEvent::Failed(failure),
    };
    send(out, event);
}

pub(super) async fn save<C: AppClient>(
    client: &C,
    kind: RetentionKind,
    days: Option<u32>,
    out: &Out,
) {
    let saved = client.set_setting(SettingsScope::Global, kind.key(), days.into());
    let event = match saved.await {
        Ok(_) => RetentionEvent::Saved,
        Err(failure) => RetentionEvent::Failed(failure),
    };
    send(out, event);
}

pub(super) async fn removed_captures<C: AppClient>(client: &C, chat_id: ChatId, out: &Out) {
    // An older daemon has no answer to give, and removes none.
    if let Ok(paths) = client.chat_removed_captures(chat_id).await {
        out.send(Event::Conversation(
            conversation::Event::RemovedCapturesLoaded { chat_id, paths },
        ));
    }
}
