//! The `openthrottle://events` resource (plan 01a23a7f): the same feed as `get_events`, for clients
//! that subscribe to resources. otd has no push for it, so a subscription polls `events.list` and
//! sends `notifications/resources/updated` when anything new landed; the client then reads the
//! resource or calls `get_events`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ot_client::{FEED_PAGE_MAX, OtApiClient};
use rmcp::model::Resource;
use serde_json::json;
use tokio::sync::OnceCell;

use crate::state::Shared;
use crate::support::{ToolError, to_json};

/// The feed's URI.
pub(crate) const FEED_URI: &str = "openthrottle://events";

/// How often a subscription looks for new events.
const POLL_EVERY: Duration = Duration::from_secs(2);

/// The most events a read of the resource returns: the newest ones.
const READ_MAX: usize = 50;

/// The feed as `resources/list` shows it.
pub(crate) fn resource() -> Resource {
    Resource::new(FEED_URI, "events")
        .with_description(
            "What you may be waiting on in OpenThrottle since this server first looked: chat \
             turns settled, turns needing an approval or an answer, pull requests opened, plan \
             runs settled. Subscribe to be told when it changes; read it, or call get_events \
             with `since`, to see what changed.",
        )
        .with_mime_type("application/json")
}

/// Where this server's view of the feed starts: the newest event when it first looked.
#[derive(Debug, Default)]
pub(crate) struct FeedStart(OnceCell<i64>);

impl FeedStart {
    async fn get(&self, shared: &Shared) -> Result<i64, ToolError> {
        self.0
            .get_or_try_init(|| async {
                let client = shared.client().await?;
                Ok::<_, ToolError>(client.events_list(None, None, None, None, None).await?.next)
            })
            .await
            .copied()
    }
}

/// The resource's text: the newest events since `start` (at most [`READ_MAX`]), oldest first,
/// and the cursor to pass `get_events` as `since`.
pub(crate) async fn read(shared: &Shared, start: &FeedStart) -> Result<String, ToolError> {
    let mut cursor = start.get(shared).await?;
    let client = shared.client().await?;
    let mut events = Vec::new();
    loop {
        let page = client
            .events_list(Some(cursor), None, None, None, Some(FEED_PAGE_MAX))
            .await?;
        events.extend(page.events);
        if events.len() > READ_MAX {
            events.drain(..events.len() - READ_MAX);
        }
        cursor = page.next;
        if !page.more {
            break;
        }
    }
    Ok(serde_json::to_string_pretty(&json!({
        "events": to_json(&events)?,
        "next": cursor,
    }))
    .unwrap_or_default())
}

/// Poll the feed from where this server's view starts, calling `notify` once for each poll that
/// found something new, until the task is dropped or `notify` returns `false` (the client is
/// gone). A failed poll (otd down or restarting) is retried at the next tick.
pub(crate) async fn watch<F, Fut>(shared: Arc<Shared>, start: Arc<FeedStart>, mut notify: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut cursor = None;
    loop {
        if cursor.is_none() {
            cursor = start.get(&shared).await.ok();
        }
        if let Some(since) = cursor
            && let Ok(client) = shared.client().await
            && let Ok(page) = client
                .events_list(Some(since), None, None, None, Some(FEED_PAGE_MAX))
                .await
        {
            cursor = Some(page.next);
            if !page.events.is_empty() && !notify().await {
                return;
            }
        }
        tokio::time::sleep(POLL_EVERY).await;
    }
}
