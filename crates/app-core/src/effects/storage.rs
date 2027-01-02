//! Settings › Storage's sizes and Reclaim.

use std::time::Duration;

use ot_client::StorageReclaimState;

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, ClientFailure, FailureKind};
use crate::{settings, storage};

/// How often a Reclaim that outlasted its call is asked after.
const RECLAIM_POLL: Duration = Duration::from_secs(3);

fn send(out: &Out, event: storage::Event) {
    out.send(Event::Settings(settings::Event::Storage(event)));
}

/// The sizes that are known at once, then all of them, which takes a walk of the folders.
pub(super) async fn load<C: AppClient>(client: &C, out: &Out) {
    // An older otd has no summary: the page then waits for all the sizes. Any other failure is
    // the next call's to report.
    if let Ok(summary) = client.storage_summary().await {
        send(out, storage::Event::Summary(summary.usage));
    }
    send(
        out,
        match client.storage_usage().await {
            Ok(usage) => storage::Event::Loaded(usage),
            Err(failure) => storage::Event::LoadFailed(failure),
        },
    );
}

pub(super) async fn reclaim<C: AppClient>(client: &C, out: &Out) {
    let event = match client.storage_reclaim().await {
        Ok(done) => storage::Event::Reclaimed(done),
        // otd goes on with it: the call is over, not the Reclaim.
        Err(failure) if failure.kind == FailureKind::TimedOut => {
            send(out, storage::Event::ReclaimSlow);
            outcome(client).await
        }
        Err(failure) => storage::Event::ReclaimFailed(failure),
    };
    send(out, event);
}

/// How the Reclaim ended whose call timed out, once it has.
async fn outcome<C: AppClient>(client: &C) -> storage::Event {
    loop {
        match client.storage_summary().await {
            Ok(summary) => match summary.reclaim {
                Some(StorageReclaimState::Running) => {}
                Some(StorageReclaimState::Done { result }) => {
                    return storage::Event::Reclaimed(result);
                }
                Some(StorageReclaimState::Failed { message }) => {
                    return storage::Event::ReclaimFailed(ClientFailure::new(
                        FailureKind::Other,
                        message,
                    ));
                }
                // otd started again since.
                None => return storage::Event::ReclaimUnknown,
            },
            // The database can be too busy to answer.
            Err(failure) if failure.kind == FailureKind::TimedOut => {}
            // An older otd, or one that went away: it may well have finished.
            Err(_) => return storage::Event::ReclaimUnknown,
        }
        tokio::time::sleep(RECLAIM_POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use ot_client::{StorageReclaimed, StorageSummary};

    use super::*;
    use crate::memory::{Demo, MemoryDaemon};

    async fn events(daemon: &MemoryDaemon, reclaims: bool) -> Vec<storage::Event> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        if reclaims {
            reclaim(daemon, &Out(tx)).await;
        } else {
            load(daemon, &Out(tx)).await;
        }
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Settings(settings::Event::Storage(event)) => events.push(event),
                other => panic!("{other:?}"),
            }
        }
        events
    }

    fn summary(reclaim: Option<StorageReclaimState>) -> StorageSummary {
        StorageSummary {
            reclaim,
            ..StorageSummary::default()
        }
    }

    #[tokio::test]
    async fn the_sizes_known_at_once_come_first() {
        let daemon = MemoryDaemon::new(Demo::default());
        let events = events(&daemon, false).await;
        assert!(
            matches!(
                events.as_slice(),
                [storage::Event::Summary(first), storage::Event::Loaded(all)]
                    if first.worktree_bytes == 0
                        && first.database_bytes == all.database_bytes
                        && all.worktree_bytes > 0
            ),
            "{events:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reclaim_that_outlasts_its_call_is_followed_to_its_end() {
        let daemon = MemoryDaemon::new(Demo::default());
        let result = StorageReclaimed {
            bytes_before: 9,
            bytes_after: 2,
            ..StorageReclaimed::default()
        };
        daemon.time_out_reclaim(vec![
            Ok(summary(Some(StorageReclaimState::Running))),
            Err(ClientFailure::new(FailureKind::TimedOut, "busy")),
            Ok(summary(Some(StorageReclaimState::Done { result }))),
        ]);
        assert_eq!(
            events(&daemon, true).await,
            [
                storage::Event::ReclaimSlow,
                storage::Event::Reclaimed(result)
            ]
        );

        daemon.time_out_reclaim(vec![Ok(summary(Some(StorageReclaimState::Failed {
            message: "disk full".to_owned(),
        })))]);
        assert_eq!(
            events(&daemon, true).await[1],
            storage::Event::ReclaimFailed(ClientFailure::new(FailureKind::Other, "disk full"))
        );

        // Started again since, or too old to say.
        let old = ClientFailure::new(FailureKind::MethodNotFound, "no such method");
        for said in [Ok(summary(None)), Err(old)] {
            daemon.time_out_reclaim(vec![said]);
            assert_eq!(
                events(&daemon, true).await,
                [storage::Event::ReclaimSlow, storage::Event::ReclaimUnknown]
            );
        }
    }
}
