//! Resume after a usage limit for interactive threads (plan 01a29ab9, decision 7).
//!
//! Resume now is a `chat.send` of [`RESUME_PROMPT`]; `chat.resumeAtReset` stores a time a minute
//! after the reset (`chats.resume_at`), and the resume timer here sends it then. The
//! store hands each due chat out once ([`ot_store::Store::take_due_resumes`]), so a resume never
//! fires twice, and a pass at startup catches the ones that came due while the daemon was stopped.
//! The send goes through `chat.send`, so a turn already running then is waited for.

use std::time::Duration;

use ot_api::domain::{Chat, ChatId, RESUME_PROMPT};
use ot_api::{OtApiServer as _, RpcResult};
use ot_store::StoreError;
use ot_store::domain::UnixMillis;
use tokio::sync::watch;

use crate::Service;
use crate::rpc::store_error;

/// The longest the timer sleeps, so a resume set by a settling turn (which does not notify) or a
/// Mac that slept past one is caught within a minute.
const MAX_SLEEP: Duration = Duration::from_secs(60);

impl Service {
    /// `chat.resumeAtReset`.
    pub(crate) async fn resume_chat_at_reset(&self, id: ChatId) -> RpcResult<Chat> {
        let chat = self
            .store
            .resume_chat_at_reset(id)
            .await
            .map_err(store_error)?;
        self.resume_changed.notify_one();
        Ok(chat)
    }

    /// Send the due resumes until `shutdown`.
    pub(crate) async fn chat_resume_loop(&self, mut shutdown: watch::Receiver<bool>) {
        while !*shutdown.borrow() {
            let sleep = match self.fire_due_resumes(self.now()).await {
                Ok(sleep) => sleep,
                Err(err) => {
                    tracing::warn!(%err, "could not resume the threads that are due");
                    MAX_SLEEP
                }
            };
            tokio::select! {
                () = tokio::time::sleep(sleep) => {}
                () = self.resume_changed.notified() => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Send the resume of every chat due at `now`. Returns how long until the next one, at most
    /// [`MAX_SLEEP`]. A send that is refused (the chat was archived meanwhile, its agent is gone)
    /// is logged and dropped: the resume was taken, so it is not tried again.
    pub(crate) async fn fire_due_resumes(&self, now: UnixMillis) -> Result<Duration, StoreError> {
        for id in self.store.take_due_resumes(now).await? {
            match self
                .chat_send(Some(id), RESUME_PROMPT.to_owned(), None, None, None)
                .await
            {
                Ok(sent) => {
                    tracing::info!(chat = %id, queued = sent.queued, "resumed a usage-limited thread");
                }
                Err(err) => {
                    tracing::warn!(chat = %id, err = err.message(), "could not resume a thread");
                }
            }
        }
        Ok(self.store.next_resume().await?.map_or(MAX_SLEEP, |next| {
            // At least 1 ms, so nothing can make the loop spin.
            let ms = u64::try_from(next.0.saturating_sub(now.0)).unwrap_or(0);
            Duration::from_millis(ms.max(1)).min(MAX_SLEEP)
        }))
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::{
        ChatAccess, ChatRunOutcome, CheckoutKind, NewChat, NewChatTurn, NewCheckout, NewRepository,
        RESUME_DELAY_MS, TurnStatus,
    };

    use super::*;
    use crate::Config;

    /// A chat in `dir` whose one turn stopped on a limit resetting in an hour.
    async fn limited(service: &Service, dir: &std::path::Path) -> anyhow::Result<ChatId> {
        let store = &service.store;
        let repository = store
            .register_repository(NewRepository {
                name: "r".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: dir.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id;
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "limited".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout],
            })
            .await?;
        let turn = store
            .send_chat_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: true,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        store.start_chat_turn(turn.id).await?;
        let outcome = ChatRunOutcome::UsageLimited {
            window: Some("5h".to_owned()),
            resets_at: Some(UnixMillis::now().0 / 1000 + 3600),
        };
        let payload = serde_json::json!({ "kind": "finished", "outcome": outcome });
        store
            .append_chat_event(chat.id, Some(turn.id), "finished", &payload)
            .await?;
        store
            .finish_chat_turn(turn.id, TurnStatus::Failed, Some("usage limit"), None)
            .await?;
        Ok(chat.id)
    }

    #[tokio::test]
    async fn a_due_resume_sends_the_resume_text_once() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let id = limited(&service, dir.path()).await?;
        let chat = service.chat_resume_at_reset(id).await?;
        let at = chat.resume_at.expect("pending");
        // A minute after a reset an hour away, give or take the second the reset is rounded to.
        assert!(at.0 >= UnixMillis::now().0 + 3_600_000 + RESUME_DELAY_MS - 2_000);

        // Not yet due: nothing is sent, and the timer sleeps until it is.
        assert_eq!(
            service.fire_due_resumes(UnixMillis(at.0 - 1)).await?,
            Duration::from_millis(1)
        );
        assert_eq!(
            service
                .fire_due_resumes(UnixMillis(at.0 - 3_600_000))
                .await?,
            MAX_SLEEP
        );
        assert_eq!(service.store.list_chat_turns(id).await?.len(), 1);

        service.fire_due_resumes(at).await?;
        let turns = service.store.list_chat_turns(id).await?;
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].prompt, RESUME_PROMPT);
        let chat = service.store.get_chat(id).await?.expect("chat");
        assert_eq!(chat.resume_at, None);

        service.fire_due_resumes(at).await?;
        assert_eq!(
            service.store.list_chat_turns(id).await?.len(),
            2,
            "never twice"
        );
        Ok(())
    }
}
