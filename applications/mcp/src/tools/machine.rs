//! delegate_chat's linked-machine target (plan 01a2344c): a child chat on another machine's `otd`,
//! reached through [`ot_client::machines`].
//!
//! The child works in that machine's checkout of the parent's repository (matched by the
//! repository's remote, else its name). Its access never exceeds the parent's. The daemons do not
//! talk to each other, so a remote child does not stop with its parent and asks its own approvals
//! on its own machine: its chat is opened there. The parent records it (`chat.recordRemoteChild`),
//! so `get_chat` lists it after a restart, and `send_chat_message`, `wait_for_chat`, `get_events`
//! and `get_chat` take a `machine` to reach it.

use std::sync::Arc;

use ot_client::domain::{ChatAccess, ChatId, CheckoutKind, Repository};
pub(crate) use ot_client::machines::{Machine, load};
use ot_client::{ChatSent, Client, OtApiClient, TurnSettings, machines};

use crate::state::Shared;
use crate::support::ToolError;

/// A connection to the machine's daemon.
pub(crate) async fn connect(local: &Client, machine: &Machine) -> Result<Client, ToolError> {
    machines::connect(local, machine)
        .await
        .map_err(|err| ToolError::new(err.to_string()))
}

/// The variable a chat turn's agent gets with its chat's id (`ot_chat::CHAT_ID_ENV`).
const CHAT_ID_ENV: &str = "OT_CHAT_ID";

/// The daemon a tool call is for: the linked machine `machine` names, else the local one. Also
/// answers the machine's own name for it.
pub(crate) async fn client_for(
    shared: &Shared,
    machine: Option<&str>,
) -> Result<(Arc<Client>, Option<String>), ToolError> {
    let local = shared.client().await?;
    let Some(name) = machine.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok((local, None));
    };
    let linked = load(&local, name)
        .await
        .map_err(|err| ToolError::new(err.to_string()))?;
    let remote = connect(&local, &linked).await?;
    Ok((Arc::new(remote), Some(linked.name)))
}

/// The machine a call names, from its `machine` argument and a `?machine=` link: they must agree.
pub(crate) fn named<'a>(
    arg: Option<&'a str>,
    link: Option<&'a str>,
) -> Result<Option<&'a str>, ToolError> {
    let arg = arg.map(str::trim).filter(|name| !name.is_empty());
    match (arg, link) {
        (Some(a), Some(l)) if !a.eq_ignore_ascii_case(l) => Err(ToolError::new(format!(
            "`machine` is {a:?} but the link names {l:?}"
        ))),
        (a, l) => Ok(a.or(l)),
    }
}

/// Refuse a remote chat that allows more than the calling agent's own chat does: what an agent
/// reaches on another machine is capped at what it may do here, as a delegated child's is. With no
/// calling chat (a plain MCP client) the token's tier is the only limit.
pub(crate) async fn within_caller(
    local: &Client,
    remote: &Client,
    machine: &str,
    chat: ChatId,
) -> Result<(), ToolError> {
    let Some(caller) = std::env::var(CHAT_ID_ENV)
        .ok()
        .and_then(|id| id.trim().parse::<ChatId>().ok())
    else {
        return Ok(());
    };
    let Some(mine) = local.chat_get(caller).await? else {
        return Ok(());
    };
    let theirs = remote
        .chat_get(chat)
        .await?
        .ok_or_else(|| ToolError::new(format!("chat not found on {machine}: {chat}")))?;
    if theirs.chat.access.exceeds(mine.chat.access) {
        return Err(ToolError::new(format!(
            "that chat on {machine} allows more ({}) than this chat does ({})",
            theirs.chat.access.as_str(),
            mine.chat.access.as_str()
        )));
    }
    Ok(())
}

/// Whether `there` is the same repository as `here`: the same remote, or with no remote on either
/// side, the same name.
fn same_repository(here: &Repository, there: &Repository) -> bool {
    match (&here.remote_url, &there.remote_url) {
        (Some(a), Some(b)) => a == b,
        (None, None) => here.name == there.name,
        _ => false,
    }
}

/// What the remote child is asked to run with.
pub(crate) struct RemoteChild<'a> {
    pub(crate) prompt: &'a str,
    pub(crate) driver: Option<&'a str>,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) access: Option<ChatAccess>,
}

/// Start the child on `machine`, in its checkout of `parent`'s repository. Returns the remote
/// client (for waiting) and what `chat.send` answered there.
pub(crate) async fn delegate(
    shared: &Shared,
    machine: &Machine,
    parent: ChatId,
    child: RemoteChild<'_>,
) -> Result<(Client, ChatSent), ToolError> {
    let local = shared.client().await?;
    let parent = local
        .chat_get(parent)
        .await?
        .ok_or_else(|| ToolError::new(format!("chat not found: {parent}")))?
        .chat;
    let ceiling = parent.access;
    if let Some(access) = child.access
        && access.exceeds(ceiling)
    {
        return Err(ToolError::new(format!(
            "a delegated chat's access cannot exceed its parent's ({})",
            ceiling.as_str()
        )));
    }
    let first = parent.targets.first().ok_or_else(|| {
        ToolError::new(
            "the parent chat has no working directory, so there is no repository to work in",
        )
    })?;
    let checkout = local
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| c.id == *first)
        .ok_or_else(|| ToolError::new(format!("the parent's checkout {first} is gone")))?;
    let repository = local
        .repository_list(None)
        .await?
        .into_iter()
        .find(|r| r.id == checkout.repository_id)
        .ok_or_else(|| ToolError::new("the parent's repository is gone"))?;

    let remote = connect(&local, machine).await?;
    let there = remote
        .repository_list(None)
        .await?
        .into_iter()
        .find(|r| same_repository(&repository, r))
        .ok_or_else(|| {
            ToolError::new(format!(
                "{} has no repository matching {} ({}): register its checkout there first",
                machine.name,
                repository.name,
                repository.remote_url.as_deref().unwrap_or("no remote"),
            ))
        })?;
    let mut checkouts = remote.checkout_list(Some(there.id)).await?;
    // The primary checkout first, then whatever else is registered.
    checkouts.sort_by_key(|c| c.kind != CheckoutKind::Primary);
    let target = checkouts.first().ok_or_else(|| {
        ToolError::new(format!(
            "{} has repository {} but no checkout of it",
            machine.name, there.name
        ))
    })?;

    let driver = child
        .driver
        .map_or_else(|| parent.driver.clone(), str::to_owned);
    let same_driver = driver == parent.driver;
    let settings = TurnSettings {
        command_run_id: None,
        subject: None,
        model: child
            .model
            .map(str::to_owned)
            .or_else(|| parent.model.clone().filter(|_| same_driver)),
        effort: child
            .effort
            .map(str::to_owned)
            .or_else(|| parent.effort.clone().filter(|_| same_driver)),
        access: Some(child.access.unwrap_or(ceiling)),
        targets: Some(vec![target.id]),
        worktree: None,
        plan_id: None,
        browser: None,
        browser_profile_id: None,
        devices: None,
        goal: None,
    };
    let sent = remote
        .chat_send(
            None,
            child.prompt.to_owned(),
            Some(driver),
            Some(settings),
            None,
        )
        .await?;
    Ok((remote, sent))
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{RepositoryId, UnixMillis};

    use super::*;

    fn repo(name: &str, remote: Option<&str>) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            archived_at: None,
        }
    }

    #[test]
    fn repositories_match_by_remote_else_by_name() {
        let a = repo("apex", Some("github.com/o/apex"));
        assert!(same_repository(
            &a,
            &repo("other-name", Some("github.com/o/apex"))
        ));
        assert!(!same_repository(
            &a,
            &repo("apex", Some("github.com/o/fork"))
        ));
        assert!(!same_repository(&a, &repo("apex", None)));
        assert!(same_repository(&repo("notes", None), &repo("notes", None)));
    }
}
