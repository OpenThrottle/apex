//! Reaching linked machines: their threads for the composer's `@` menu (plan 01a29437), and
//! their updater for "Update everything" (plan 01a2a1c2).

use std::time::Duration;

use ot_client::domain::{ChatListView, DeviceScope};
use ot_client::{Client, OtApiClient, machines};

use crate::client::{ClientFailure, Fallible};
use crate::composer::{LinkedThreads, MentionThread};
use crate::update_everything::{self, Daemon as _, MachineProgress};

/// How long one machine has to connect and answer.
const DEADLINE: Duration = Duration::from_secs(10);
/// The most threads of each machine the menu matches against.
const THREADS: u32 = 200;

/// Every linked machine's active threads, asked at once, in the machines' name order.
pub(super) async fn threads(local: &Client) -> Vec<LinkedThreads> {
    let Ok(names) = machines::list(local).await else {
        return Vec::new();
    };
    let mut linked = futures_util::future::join_all(names.into_iter().map(|machine| async move {
        let machine = machine.name;
        let result = tokio::time::timeout(DEADLINE, ask(local, &machine))
            .await
            .unwrap_or_else(|_| Err(format!("{machine} did not answer")));
        LinkedThreads { machine, result }
    }))
    .await;
    linked.sort_by(|a, b| a.machine.cmp(&b.machine));
    linked
}

async fn ask(local: &Client, name: &str) -> Result<Vec<MentionThread>, String> {
    let machine = machines::load(local, name)
        .await
        .map_err(|err| err.to_string())?;
    let client = machines::connect(local, &machine)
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

pub(super) async fn connect(local: &Client, name: &str) -> Fallible<Client> {
    let reach = async {
        let machine = machines::load(local, name).await?;
        machines::connect(local, &machine).await
    };
    tokio::time::timeout(DEADLINE, reach)
        .await
        .map_err(|_| ClientFailure::unreachable(format!("{name} did not answer")))?
        .map_err(|err| ClientFailure::unreachable(err.to_string()))
}

pub(super) async fn update(
    local: &Client,
    name: &str,
    track: &str,
    report: &(dyn Fn(MachineProgress) + Send + Sync),
) {
    // A machine linked by hand has no known scopes: it is tried.
    let admin = machines::list(local).await.ok().is_none_or(|all| {
        all.iter()
            .find(|machine| machine.name == name)
            .and_then(|machine| machine.scopes)
            .is_none_or(|scopes| scopes.contains(DeviceScope::Admin))
    });
    update_everything::run(|| connect(local, name), admin, track, report).await;
}

pub(super) async fn push_track(local: &Client, name: &str, track: &str) -> Fallible<()> {
    connect(local, name).await?.set_track(track).await
}
