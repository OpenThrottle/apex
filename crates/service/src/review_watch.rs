//! Keeps the To review state current: when a chat's turn ends, read what it changed and record the
//! changed files (and their fingerprints) so the daemon can tell which the user has not looked at.
//!
//! Git computes a diff at read time, so `chat_states` cannot derive "has unreviewed changes" from
//! turns alone. This watch follows the chat list stream; a chat that goes from running to not
//! running with its latest turn finished gets one `chat.changes`-equivalent read, which writes the
//! snapshot (`Store::replace_chat_review_files`) and republishes the row when its count of files
//! not looked at moved. A chat that finished before this daemon started has no snapshot until its
//! changes are opened or its next turn ends.

use std::collections::HashMap;

use ot_api::domain::{ChatId, TurnStatus};
use ot_store::ChatStreamItem;
use tokio::sync::{broadcast, watch};

use crate::Service;

impl Service {
    /// Follow the chat list until `shutdown`, refreshing the changed-file snapshot of each chat whose
    /// turn just ended.
    pub(crate) async fn review_watch_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut list = self.store.subscribe_chat_list();
        let mut running: HashMap<ChatId, bool> = HashMap::new();
        while !*shutdown.borrow() {
            tokio::select! {
                item = list.recv() => match item {
                    Ok(ChatStreamItem::ListChanged(item)) => {
                        let was = running.insert(item.chat.id, item.running);
                        let finished = matches!(
                            item.detail.latest_turn,
                            Some(TurnStatus::Completed | TurnStatus::Cancelled)
                        );
                        if was == Some(true) && !item.running && finished {
                            let service = self.clone();
                            let chat_id = item.chat.id;
                            tokio::spawn(async move { service.refresh_review_files(chat_id).await });
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = shutdown.changed() => {}
            }
        }
    }
}
