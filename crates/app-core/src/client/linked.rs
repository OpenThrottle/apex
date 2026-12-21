//! Listing linked machines' threads for the composer's `@` menu (plan 01a29437).

use std::time::Duration;

use ot_client::domain::ChatListView;
use ot_client::{OtApiClient, machines};
use tokio::task::JoinSet;

use crate::composer::{LinkedThreads, MentionThread};

/// How long one machine has to connect and answer.
const DEADLINE: Duration = Duration::from_secs(10);
/// The most threads of each machine the menu matches against.
const THREADS: u32 = 200;

/// Every linked machine's active threads, asked at once, in the machines' name order.
pub(super) async fn threads() -> Vec<LinkedThreads> {
    let Some(dir) = machines::machines_dir() else {
        return Vec::new();
    };
    let mut asked = JoinSet::new();
    for machine in machines::names(&dir) {
        let dir = dir.clone();
        asked.spawn(async move {
            let result = tokio::time::timeout(DEADLINE, ask(&dir, &machine))
                .await
                .unwrap_or_else(|_| Err(format!("{machine} did not answer")));
            LinkedThreads { machine, result }
        });
    }
    let mut linked = asked.join_all().await;
    linked.sort_by(|a, b| a.machine.cmp(&b.machine));
    linked
}

async fn ask(dir: &std::path::Path, name: &str) -> Result<Vec<MentionThread>, String> {
    let machine = machines::load(dir, name).map_err(|err| err.to_string())?;
    let client = machines::connect(&machine)
        .await
        .map_err(|err| err.to_string())?;
    let page = client
        .chat_list(
            None,
            Some(THREADS),
            Some(ChatListView::Active),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .map_err(|err| err.to_string())?;
    Ok(page
        .items
        .into_iter()
        .map(|item| MentionThread {
            id: item.chat.id,
            title: item.chat.title,
        })
        .collect())
}
