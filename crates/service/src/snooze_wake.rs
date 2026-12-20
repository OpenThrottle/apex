//! The wake timer: ends the snooze of each chat whose wake time has come.
//!
//! [`Service::wake_snoozed`] is one pass: it wakes every chat due at the `now` it is given (the
//! store publishes each one's list event, so open clients move the row) and answers how long to
//! sleep. The loop runs a pass at startup, which catches wake times that passed while the daemon
//! was stopped, then again after that sleep or as soon as a snooze changes (`snooze_changed`).

use std::time::Duration;

use ot_store::StoreError;
use ot_store::domain::UnixMillis;
use tokio::sync::watch;

use crate::Service;

/// The longest the loop sleeps, so a Mac that slept past a wake time catches up within a minute of
/// waking: the sleep's own clock stops while the Mac does.
const MAX_SLEEP: Duration = Duration::from_secs(60);

impl Service {
    /// Wake snoozed chats on time until `shutdown`.
    pub(crate) async fn snooze_wake_loop(&self, mut shutdown: watch::Receiver<bool>) {
        while !*shutdown.borrow() {
            let sleep = match self.wake_snoozed(self.now()).await {
                Ok(sleep) => sleep,
                Err(err) => {
                    tracing::warn!(%err, "could not wake the snoozed chats that are due");
                    MAX_SLEEP
                }
            };
            tokio::select! {
                () = tokio::time::sleep(sleep) => {}
                // A change made during the pass above is kept, so it is never missed.
                () = self.snooze_changed.notified() => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Wake the chats whose wake time is at or before `now`. Returns how long until the next one,
    /// at most [`MAX_SLEEP`].
    pub(crate) async fn wake_snoozed(&self, now: UnixMillis) -> Result<Duration, StoreError> {
        let woken = self.store.wake_due_chats(now).await?;
        if !woken.is_empty() {
            tracing::info!(woken = woken.len(), "woke snoozed chats");
        }
        Ok(self.store.next_wake().await?.map_or(MAX_SLEEP, |next| {
            // At least 1 ms, so nothing can make the loop spin.
            let ms = u64::try_from(next.0.saturating_sub(now.0)).unwrap_or(0);
            Duration::from_millis(ms.max(1)).min(MAX_SLEEP)
        }))
    }
}

#[cfg(test)]
mod tests {
    use ot_api::OtApiServer as _;
    use ot_api::domain::{ChatAccess, ChatId, NewChat};

    use super::*;
    use crate::Config;

    const HOUR: i64 = 60 * 60 * 1000;

    async fn open(dir: &tempfile::TempDir) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        Ok(Service::open(&dir.path().join("otd.db"), config).await?)
    }

    async fn chat(service: &Service) -> anyhow::Result<ChatId> {
        Ok(service
            .store
            .create_chat(NewChat {
                id: None,
                title: "c".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?
            .id)
    }

    async fn snoozed(service: &Service, id: ChatId) -> anyhow::Result<bool> {
        let chat = service.store.get_chat(id).await?.expect("chat");
        Ok(chat.snoozed_at.is_some())
    }

    #[tokio::test]
    async fn a_pass_wakes_what_is_due_and_sleeps_until_the_next() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(&dir).await?;
        let now = UnixMillis::now();
        assert_eq!(service.wake_snoozed(now).await?, MAX_SLEEP, "nothing waits");

        let soon = chat(&service).await?;
        let later = chat(&service).await?;
        let never = chat(&service).await?;
        let due = UnixMillis(now.0 + HOUR);
        service.chat_snooze(soon, Some(due), None).await?;
        service
            .chat_snooze(later, Some(UnixMillis(due.0 + HOUR)), None)
            .await?;
        service.chat_snooze(never, None, None).await?;

        // An hour off: a minute at most.
        assert_eq!(service.wake_snoozed(now).await?, MAX_SLEEP);
        // Five seconds off: exactly that, and nothing woke yet.
        let close = UnixMillis(due.0 - 5_000);
        assert_eq!(service.wake_snoozed(close).await?, Duration::from_secs(5));
        assert!(snoozed(&service, soon).await?);

        assert_eq!(service.wake_snoozed(due).await?, MAX_SLEEP);
        let woken = service.store.get_chat(soon).await?.expect("chat");
        assert_eq!((woken.snoozed_at, woken.woke_at), (None, Some(due)));
        assert!(woken.unread);
        assert!(snoozed(&service, later).await? && snoozed(&service, never).await?);
        Ok(())
    }
}
