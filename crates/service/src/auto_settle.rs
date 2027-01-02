//! The auto-settle sweep: settles chats nobody needs in the active list any more, without ever
//! touching `updated_at` and never cancelling anything.
//!
//! Two passes, each with its own cadence (`Config::auto_settle_idle_every` and
//! `auto_settle_pr_every`; both also run once at startup):
//!
//! Neither pass settles a chat while a chat below it (one it delegated, at any depth) has a turn
//! running (plan 01a29439); `Store::auto_settle_chat` re-tests that too.
//!
//! - **Idle**: an active, unpinned chat with `auto_settle` on, no turn running and `updated_at`
//!   (and `unsettled_at`, when it was brought back, and `woke_at`, when its snooze ran out) older than `Config::auto_settle_idle_after`
//!   settles as `idle`, so a reactivated chat gets a fresh idle period.
//! - **Pull request**: an active, unpinned chat with `auto_settle` on and no turn running whose
//!   *latest-linked* pull request (the last row of `chat_pull_requests`, so the newest one a
//!   multi-repository chat opened) reads `MERGED` from its forge settles as `pr_merged`. A chat
//!   brought back (`unsettled_at`, `woke_at`) after that pull request was linked is skipped. Earlier
//!   pull requests are not asked: the latest one is the chat's current work. A forge error, a
//!   missing checkout or an unreadable pull request is logged and skipped, never a settle.
//!
//! A snoozed chat is not active, so neither pass touches it.
//!
//! Each pass takes `now` as an argument, so a test calls one with a chosen time instead of
//! sleeping. Both settle through `Store::auto_settle_chat`, one conditional UPDATE that re-tests the
//! candidate's state, and it publishes the same list event as a manual `chat.settle` only when it
//! settled.

use std::path::PathBuf;
use std::time::Duration;

use ot_loop::PullRequestState;
use ot_store::domain::{Chat, ChatSettledBy, UnixMillis};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::background::Background;

/// The most chats one pass looks at; the rest wait for the next pass.
const PASS_LIMIT: u32 = 500;

/// The pull request number: the stored one, else the trailing digits of its address.
fn number_of(number: Option<i64>, url: &str) -> Option<i64> {
    number.or_else(|| {
        url.trim_end_matches('/')
            .rsplit('/')
            .next()
            .and_then(|last| last.parse().ok())
    })
}

impl Service {
    /// Run the idle and pull-request passes on their own cadences until `shutdown`.
    pub(crate) async fn auto_settle_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let tiny = Duration::from_millis(1);
        let mut idle = tokio::time::interval(self.config.auto_settle_idle_every.max(tiny));
        let mut prs = self.pace(
            Background::SettledPullRequests,
            self.config.auto_settle_pr_every,
            Duration::ZERO,
        );
        idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // An interval's first tick is immediate, as is the pull request pace's first: the passes at
        // startup.
        while !*shutdown.borrow() {
            tokio::select! {
                _ = idle.tick() => {
                    if let Err(err) = self.auto_settle_idle(UnixMillis::now()).await {
                        tracing::warn!(%err, "the idle auto-settle pass failed");
                    }
                }
                () = prs.due() => { self.auto_settle_merged().await; }
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Settle the chats idle since before `now` minus `auto_settle_idle_after`, as `idle`.
    /// Returns how many settled.
    pub(crate) async fn auto_settle_idle(
        &self,
        now: UnixMillis,
    ) -> Result<usize, ot_store::StoreError> {
        let after =
            i64::try_from(self.config.auto_settle_idle_after.as_millis()).unwrap_or(i64::MAX);
        let cutoff = UnixMillis(now.0.saturating_sub(after));
        let mut settled = 0;
        for id in self
            .store
            .idle_settle_candidates(cutoff, PASS_LIMIT)
            .await?
        {
            match self
                .store
                .auto_settle_chat(id, ChatSettledBy::Idle, Some(cutoff))
                .await
            {
                Ok(Some(_)) => settled += 1,
                Ok(None) => {}
                Err(err) => tracing::warn!(%err, chat = %id, "could not auto-settle an idle chat"),
            }
        }
        if settled > 0 {
            tracing::info!(settled, "auto-settled idle chats");
        }
        Ok(settled)
    }

    /// Settle the chats whose latest pull request has merged, as `pr_merged`. Returns how many
    /// settled.
    pub(crate) async fn auto_settle_merged(&self) -> usize {
        let chats = match self.store.pr_settle_candidates(PASS_LIMIT).await {
            Ok(chats) => chats,
            Err(err) => {
                tracing::warn!(%err, "could not list chats with pull requests to auto-settle");
                return 0;
            }
        };
        let mut settled = 0;
        for chat in chats {
            if self.latest_pull_request_merged(&chat).await {
                match self
                    .store
                    .auto_settle_chat(chat.id, ChatSettledBy::PrMerged, None)
                    .await
                {
                    Ok(Some(_)) => settled += 1,
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(%err, chat = %chat.id, "could not auto-settle a merged chat");
                    }
                }
            }
        }
        if settled > 0 {
            tracing::info!(settled, "auto-settled chats whose pull request merged");
        }
        settled
    }

    /// Whether `chat` may settle on its pull request: not pinned, not mid-turn, and the forge
    /// says its latest-linked pull request merged. Every failure is logged and answers no.
    async fn latest_pull_request_merged(&self, chat: &Chat) -> bool {
        if chat.pinned {
            return false;
        }
        match self.store.chat_is_running(chat.id).await {
            Ok(false) => {}
            Ok(true) => return false,
            Err(err) => {
                tracing::warn!(%err, chat = %chat.id, "could not tell if a chat is running");
                return false;
            }
        }
        match self.store.running_descendants(chat.id).await {
            Ok(running) if running.is_empty() => {}
            Ok(_) => return false,
            Err(err) => {
                tracing::warn!(%err, chat = %chat.id, "could not tell if a chat below it is running");
                return false;
            }
        }
        let Some(pr) = chat.pull_requests.last() else {
            return false;
        };
        let Some(number) = number_of(pr.number, &pr.url) else {
            tracing::warn!(chat = %chat.id, url = %pr.url, "a pull request has no number");
            return false;
        };
        let (checkouts, repository) = match tokio::try_join!(
            self.store.list_checkouts(None),
            self.store.get_repository(pr.repository_id),
        ) {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(%err, chat = %chat.id, "could not read a chat's checkouts");
                return false;
            }
        };
        let dir = checkouts
            .iter()
            .find(|c| c.repository_id == pr.repository_id && chat.targets.contains(&c.id))
            .map(|c| PathBuf::from(&c.path))
            .filter(|dir| dir.is_dir());
        let (Some(dir), Some(repository)) = (dir, repository) else {
            tracing::warn!(chat = %chat.id, "a chat's checkout for its pull request is missing");
            return false;
        };
        let resolved = match self.forges.resolve(&repository, None).await {
            Ok(resolved) => resolved,
            Err(unavailable) => {
                tracing::warn!(chat = %chat.id, why = %unavailable.0, "the forge is unavailable");
                return false;
            }
        };
        match resolved
            .forge
            .pull_request(&dir, number, &CancellationToken::new())
            .await
        {
            Ok(found) => found.state == PullRequestState::Merged,
            Err(err) => {
                tracing::warn!(%err, chat = %chat.id, number, "could not read a pull request");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::domain::{
        ChatAccess, ChatId, CheckoutId, CheckoutKind, NewChat, NewChatTurn, NewCheckout,
        NewRepository, RepositoryId,
    };

    use super::*;
    use crate::{Config, ForgeChoice};

    struct Rig {
        dir: tempfile::TempDir,
        service: Service,
        repository: RepositoryId,
        checkout: CheckoutId,
    }

    async fn rig() -> anyhow::Result<Rig> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: ForgeChoice::Fake(None),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let repository = service
            .store
            .register_repository(NewRepository {
                name: "r".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = register(&service, repository.id, dir.path()).await?;
        Ok(Rig {
            dir,
            service,
            repository: repository.id,
            checkout,
        })
    }

    async fn register(
        service: &Service,
        repository: RepositoryId,
        path: &Path,
    ) -> anyhow::Result<CheckoutId> {
        Ok(service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id)
    }

    impl Rig {
        async fn chat(&self) -> anyhow::Result<ChatId> {
            Ok(self
                .service
                .store
                .create_chat(NewChat {
                    id: None,
                    title: "c".to_owned(),
                    title_set_by_user: true,
                    driver: "claude".to_owned(),
                    model: None,
                    effort: None,
                    access: ChatAccess::Supervised,
                    targets: vec![self.checkout],
                })
                .await?
                .id)
        }

        async fn with_pr(&self, number: i64) -> anyhow::Result<ChatId> {
            let id = self.chat().await?;
            self.service
                .store
                .upsert_chat_pull_request(
                    id,
                    self.repository,
                    &format!("https://github.com/o/r/pull/{number}"),
                    Some(number),
                )
                .await?;
            Ok(id)
        }

        async fn run_turn(&self, chat: ChatId) -> anyhow::Result<()> {
            let turn = self
                .service
                .store
                .send_chat_turn(NewChatTurn {
                    chat_id: chat,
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
            self.service.store.start_chat_turn(turn.id).await?;
            Ok(())
        }

        async fn get(&self, id: ChatId) -> anyhow::Result<Chat> {
            Ok(self.service.store.get_chat(id).await?.expect("chat"))
        }

        fn fake(&self) -> &Arc<ot_loop::FakeForge> {
            self.service.forges.fake_forge().expect("fake forge")
        }
    }

    fn later(days: i64) -> UnixMillis {
        UnixMillis(UnixMillis::now().0 + days * 24 * 60 * 60 * 1000)
    }

    #[tokio::test]
    async fn an_idle_chat_settles_and_updated_at_stays() -> anyhow::Result<()> {
        let rig = rig().await?;
        let id = rig.chat().await?;
        let before = rig.get(id).await?;
        // Not idle for 7 days yet.
        assert_eq!(rig.service.auto_settle_idle(later(6)).await?, 0);
        assert!(rig.get(id).await?.settled_at.is_none());
        assert_eq!(rig.service.auto_settle_idle(later(8)).await?, 1);
        let after = rig.get(id).await?;
        assert!(after.settled_at.is_some());
        assert_eq!(after.settled_by, Some(ChatSettledBy::Idle));
        assert_eq!(after.updated_at, before.updated_at);
        Ok(())
    }

    #[tokio::test]
    async fn a_reactivated_chat_is_not_settled_again_until_idle_a_week_after() -> anyhow::Result<()>
    {
        let rig = rig().await?;
        let id = rig.chat().await?;
        let before = rig.get(id).await?;
        assert_eq!(rig.service.auto_settle_idle(later(8)).await?, 1);
        rig.service.store.unsettle_chat(id).await?;
        // Just after the reactivation, and a week short of it: stays active.
        assert_eq!(rig.service.auto_settle_idle(UnixMillis::now()).await?, 0);
        assert_eq!(rig.service.auto_settle_idle(later(6)).await?, 0);
        assert!(rig.get(id).await?.settled_at.is_none());
        // More than a week after the reactivation: settles again.
        assert_eq!(rig.service.auto_settle_idle(later(8)).await?, 1);
        assert_eq!(rig.get(id).await?.updated_at, before.updated_at);
        Ok(())
    }

    #[tokio::test]
    async fn a_chat_brought_back_after_its_merged_pull_request_stays_active() -> anyhow::Result<()>
    {
        let rig = rig().await?;
        let id = rig.with_pr(21).await?;
        rig.fake()
            .set_pull_request_state(21, PullRequestState::Merged);
        assert_eq!(rig.service.auto_settle_merged().await, 1);
        tokio::time::sleep(Duration::from_millis(3)).await;
        rig.service.store.unsettle_chat(id).await?;
        assert_eq!(rig.service.auto_settle_merged().await, 0);
        assert!(rig.get(id).await?.settled_at.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn pinned_running_and_opted_out_chats_are_never_settled() -> anyhow::Result<()> {
        let rig = rig().await?;
        let pinned = rig.with_pr(1).await?;
        let running = rig.with_pr(2).await?;
        let opted_out = rig.with_pr(3).await?;
        let idle_pinned = rig.chat().await?;
        let idle_running = rig.chat().await?;
        let idle_opted_out = rig.chat().await?;
        let store = &rig.service.store;
        for id in [pinned, idle_pinned] {
            store.pin_chat(id, true).await?;
        }
        for id in [running, idle_running] {
            rig.run_turn(id).await?;
        }
        for id in [opted_out, idle_opted_out] {
            store.set_chat_auto_settle(id, false).await?;
        }
        for n in 1..=3 {
            rig.fake()
                .set_pull_request_state(n, PullRequestState::Merged);
        }
        assert_eq!(rig.service.auto_settle_idle(later(30)).await?, 0);
        assert_eq!(rig.service.auto_settle_merged().await, 0);
        for id in [
            pinned,
            running,
            opted_out,
            idle_pinned,
            idle_running,
            idle_opted_out,
        ] {
            assert!(rig.get(id).await?.settled_at.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_merged_pull_request_settles_and_an_open_one_does_not() -> anyhow::Result<()> {
        let rig = rig().await?;
        let merged = rig.with_pr(7).await?;
        let open = rig.with_pr(8).await?;
        let closed = rig.with_pr(9).await?;
        rig.fake()
            .set_pull_request_state(7, PullRequestState::Merged);
        rig.fake()
            .set_pull_request_state(9, PullRequestState::Closed);
        let before = rig.get(merged).await?;
        assert_eq!(rig.service.auto_settle_merged().await, 1);
        let after = rig.get(merged).await?;
        assert_eq!(after.settled_by, Some(ChatSettledBy::PrMerged));
        assert_eq!(after.updated_at, before.updated_at);
        assert!(rig.get(open).await?.settled_at.is_none());
        assert!(rig.get(closed).await?.settled_at.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_forge_error_or_missing_checkout_never_settles() -> anyhow::Result<()> {
        let rig = rig().await?;
        let failing = rig.with_pr(4).await?;
        rig.fake().fail_pull_request(4, "gh exploded");
        // A merged pull request whose checkout is gone from disk.
        let gone = rig.dir.path().join("gone");
        std::fs::create_dir(&gone)?;
        let other = rig
            .service
            .store
            .register_repository(NewRepository {
                name: "other".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = register(&rig.service, other.id, &gone).await?;
        let missing = rig
            .service
            .store
            .create_chat(NewChat {
                id: None,
                title: "m".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout],
            })
            .await?
            .id;
        rig.service
            .store
            .upsert_chat_pull_request(missing, other.id, "https://github.com/o/x/pull/5", Some(5))
            .await?;
        rig.fake()
            .set_pull_request_state(5, PullRequestState::Merged);
        std::fs::remove_dir(&gone)?;
        assert_eq!(rig.service.auto_settle_merged().await, 0);
        assert!(rig.get(failing).await?.settled_at.is_none());
        assert!(rig.get(missing).await?.settled_at.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn only_the_latest_linked_pull_request_decides() -> anyhow::Result<()> {
        let rig = rig().await?;
        let second_repo = rig
            .service
            .store
            .register_repository(NewRepository {
                name: "second".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let second_dir = rig.dir.path().join("second");
        std::fs::create_dir(&second_dir)?;
        let second_checkout = register(&rig.service, second_repo.id, &second_dir).await?;
        let id = rig
            .service
            .store
            .create_chat(NewChat {
                id: None,
                title: "two".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![rig.checkout, second_checkout],
            })
            .await?
            .id;
        let store = &rig.service.store;
        store
            .upsert_chat_pull_request(
                id,
                rig.repository,
                "https://github.com/o/r/pull/10",
                Some(10),
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(3)).await;
        store
            .upsert_chat_pull_request(
                id,
                second_repo.id,
                "https://github.com/o/s/pull/11",
                Some(11),
            )
            .await?;
        // The earlier one merged, the latest is still open: no settle.
        rig.fake()
            .set_pull_request_state(10, PullRequestState::Merged);
        assert_eq!(rig.service.auto_settle_merged().await, 0);
        rig.fake()
            .set_pull_request_state(11, PullRequestState::Merged);
        assert_eq!(rig.service.auto_settle_merged().await, 1);
        Ok(())
    }

    #[test]
    fn a_number_comes_from_the_url_when_not_stored() {
        assert_eq!(number_of(Some(3), "x"), Some(3));
        assert_eq!(number_of(None, "https://github.com/o/r/pull/42/"), Some(42));
        assert_eq!(number_of(None, "https://example.com/nope"), None);
    }
}
