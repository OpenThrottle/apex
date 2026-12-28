//! `devices.tabs.*` (plan 01a2a1bd): the devices a thread shows beside its chat, kept in
//! `chat_device_tabs`. A tab never changes its device: closing one leaves it running, and its stream
//! (`devices.stream`) is the client's to end.

use std::time::Duration;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use ot_api::domain::ChatId;
use ot_api::{HostDeviceKind, HostDeviceTab, HostDeviceTabs, RpcResult};
use ot_store::StoreError;
use tokio::sync::broadcast;

use crate::Service;
use crate::devices::device_id;
use crate::rpc::store_error;

/// How often a followed list looks whether the agents of its devices are still at work.
const AGENT_POLL: Duration = Duration::from_secs(2);

/// The threads whose tabs changed.
#[derive(Debug)]
pub(crate) struct TabFeed(broadcast::Sender<ChatId>);

impl Default for TabFeed {
    fn default() -> Self {
        Self(broadcast::channel(64).0)
    }
}

impl TabFeed {
    /// `chat_id`'s tabs changed, or went with it.
    pub(crate) fn changed(&self, chat_id: ChatId) {
        // An error is nobody following.
        let _ = self.0.send(chat_id);
    }
}

impl Service {
    fn device_tabs_after(
        &self,
        chat_id: ChatId,
        changed: Result<Vec<HostDeviceTab>, StoreError>,
    ) -> RpcResult<HostDeviceTabs> {
        let tabs = changed.map_err(store_error)?;
        self.device_tabs.changed(chat_id);
        let tabs = self.with_device_agents(chat_id, tabs);
        Ok(HostDeviceTabs { chat_id, tabs })
    }

    /// A thread's tabs as they are now.
    pub(crate) async fn device_tabs_of(&self, chat_id: ChatId) -> RpcResult<HostDeviceTabs> {
        let tabs = self.store.device_tabs(chat_id).await.map_err(store_error)?;
        let tabs = self.with_device_agents(chat_id, tabs);
        Ok(HostDeviceTabs { chat_id, tabs })
    }

    pub(crate) async fn devices_tabs_open_now(
        &self,
        chat_id: ChatId,
        id: &str,
        name: &str,
        kind: HostDeviceKind,
    ) -> RpcResult<HostDeviceTabs> {
        let id = device_id(id)?.to_string();
        let opened = self
            .store
            .open_device_tab(chat_id, &id, name, kind, true)
            .await;
        self.device_tabs_after(chat_id, opened)
    }

    pub(crate) async fn devices_tabs_close_now(
        &self,
        chat_id: ChatId,
        id: &str,
    ) -> RpcResult<HostDeviceTabs> {
        let closed = self.store.close_device_tab(chat_id, id).await;
        if let Ok(id) = device_id(id) {
            self.device_tab_was_closed(chat_id, &id);
        }
        self.device_tabs_after(chat_id, closed)
    }

    pub(crate) async fn devices_tabs_select_now(
        &self,
        chat_id: ChatId,
        id: &str,
    ) -> RpcResult<HostDeviceTabs> {
        let selected = self.store.select_device_tab(chat_id, id).await;
        self.device_tabs_after(chat_id, selected)
    }

    pub(crate) async fn devices_tabs_subscribe_now(
        &self,
        pending: PendingSubscriptionSink,
        chat_id: ChatId,
    ) -> SubscriptionResult {
        // Listening before the first list, so no change in between is missed.
        let mut changed = self.device_tabs.0.subscribe();
        let mut list = match self.device_tabs_of(chat_id).await {
            Ok(list) => list,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let sink = pending.accept().await?;
        let mut poll = tokio::time::interval(AGENT_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            sink.send(serde_json::value::to_raw_value(&list)?).await?;
            loop {
                tokio::select! {
                    () = sink.closed() => return Ok(()),
                    // A turn that ends takes its agent off the devices without a word.
                    _ = poll.tick() => {
                        let now = self.with_device_agents(chat_id, list.tabs.clone());
                        if now != list.tabs {
                            break;
                        }
                    },
                    got = changed.recv() => match got {
                        Ok(chat) if chat == chat_id => break,
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    },
                }
            }
            // A chat that is gone ends the stream.
            let Ok(now) = self.device_tabs_of(chat_id).await else {
                return Ok(());
            };
            list = now;
        }
    }
}
