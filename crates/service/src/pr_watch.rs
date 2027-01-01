//! The pull request watch in otd (OT plan 700f39eb): queued once at startup and every
//! `pr_watch_every`, at most one waiting at a time. The job itself is `ot_loop::PullRequestWatcher`.

use std::time::Duration;

use ot_api::OtApiServer as _;
use ot_api::domain::ChatId;
use ot_loop::{BoxFuture, PrWatchEvent, PrWatchSink, PrWatchSubject};
use tokio::sync::watch;

use crate::Service;

/// Sends a watched pull request's activity to its thread as a message (OT plan 01a2a1b0).
#[derive(Clone, Debug)]
pub(crate) struct ThreadWake {
    pub(crate) service: Service,
}

impl PrWatchSink for ThreadWake {
    fn wake(&self, chat_id: ChatId, message: String) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            // `chat.send` queues the message behind a turn that is running.
            self.service
                .chat_send(Some(chat_id), message, None, None, None)
                .await
                .map(|_| ())
                .map_err(|err| err.message().to_owned())
        })
    }

    fn notify<'a>(
        &'a self,
        subject: PrWatchSubject,
        event: &'a PrWatchEvent,
        woke: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // The event is stored (`pr_watch_events`) either way.
            tracing::info!(?subject, url = %event.url, kind = ?event.kind, woke, "pull request activity");
        })
    }
}

impl Service {
    /// Queue a pull request watch every `pr_watch_every`, unless one is already waiting; startup
    /// already queued one.
    pub(crate) async fn pr_watch_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let Some(every) = self.config.pr_watch_every else {
            return;
        };
        let mut tick = tokio::time::interval(every.max(Duration::from_millis(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // the first tick is immediate; startup already queued a watch
        self.link_branch_pull_requests().await;
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    self.link_branch_pull_requests().await;
                    if let Err(err) = self.pr_watches.enqueue_if_idle().await {
                        tracing::warn!(%err, "could not queue a pull request watch");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::Change;
    use ot_api::domain::{
        ChatAccess, CheckoutKind, NewChat, NewCheckout, NewPlan, NewRepository, RunStatus,
    };
    use ot_loop::PullRequestState;
    use ot_store::ChatStreamItem;
    use tokio::sync::watch;

    use crate::{Config, ForgeChoice, Service};

    const CHAT_PR: &str = "https://github.com/acme/app/pull/4";
    const RUN_PR: &str = "https://github.com/acme/app/pull/7";

    #[tokio::test]
    async fn a_started_daemon_records_merges_and_tells_both_streams() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let primary = dir.path().join("app");
        std::fs::create_dir_all(&primary)?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: ForgeChoice::Fake(None),
            run_scheduler: false,
            // Only the startup pass: it must be enough.
            pr_watch_every: None,
            item_watch_every: None,
            worker: ot_jobs::WorkerConfig {
                idle_poll: Duration::from_millis(20),
                ..ot_jobs::WorkerConfig::default()
            },
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let store = service.store().clone();
        let repository = store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                remote_url: Some("https://github.com/acme/app".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout.id],
            })
            .await?;
        store
            .upsert_chat_pull_request(chat.id, repository.id, CHAT_PR, Some(4))
            .await?;
        let plan = store
            .create_plan(NewPlan {
                title: "p".to_owned(),
                author: "visormatt".to_owned(),
                category: "feature".to_owned(),
                repository_id: Some(repository.id.to_string()),
                ..NewPlan::default()
            })
            .await?;
        let run = store
            .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
            .await?;
        store
            .settle_run(run.id, RunStatus::Completed, None, Some(7), None, None)
            .await?;
        let fake = service
            .forges
            .fake_forge()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no fake forge"))?;
        fake.set_numbered_pull_request(4, PullRequestState::Merged, CHAT_PR);
        fake.set_numbered_pull_request(7, PullRequestState::Merged, RUN_PR);

        let mut changes = store.subscribe_changes();
        let mut list = store.subscribe_chat_list();
        let (stop, shutdown) = watch::channel(false);
        service.spawn_worker(shutdown).await?;

        let heard_run = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(event) = changes.recv().await
                    && event.change == Change::PlanRunsChanged(plan.id)
                {
                    return;
                }
            }
        })
        .await;
        let heard_chat = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(ChatStreamItem::ListChanged(item)) = list.recv().await
                    && item.chat.id == chat.id
                    && item
                        .chat
                        .pull_requests
                        .iter()
                        .any(|pr| pr.merged_at.is_some())
                {
                    return;
                }
            }
        })
        .await;
        let _ = stop.send(true);
        assert!(heard_run.is_ok(), "no PlanRunsChanged");
        assert!(heard_chat.is_ok(), "no merged chat on the list stream");

        let read = store
            .get_run(run.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?;
        assert_eq!(read.pr_url.as_deref(), Some(RUN_PR));
        Ok(())
    }
}
