//! delegate_chat's linked-machine target (plan 01a2344c): a child chat on another machine's `otd`,
//! reached through [`ot_client::machines`].
//!
//! The child works in that machine's checkout of the parent's repository (matched by the
//! repository's remote, else its name). Its access never exceeds the parent's. The daemons do not
//! talk to each other, so a remote child is not listed among the parent's children, does not stop
//! with it, and asks its own approvals on its own machine: its chat is opened there.

use ot_client::domain::{ChatAccess, ChatId, CheckoutKind, Repository};
pub(crate) use ot_client::machines::{Machine, load, machines_dir};
use ot_client::{ChatSent, Client, OtApiClient, TurnSettings, machines};

use crate::state::Shared;
use crate::support::ToolError;

/// A connection to the machine's daemon.
pub(crate) async fn connect(machine: &Machine) -> Result<Client, ToolError> {
    machines::connect(machine)
        .await
        .map_err(|err| ToolError::new(err.to_string()))
}

/// The machine `name`, connected.
pub(crate) async fn open(name: &str) -> Result<Client, ToolError> {
    let dir = machines_dir().ok_or_else(|| ToolError::new("no machines folder"))?;
    let machine = load(&dir, name).map_err(|err| ToolError::new(err.to_string()))?;
    connect(&machine).await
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

    let remote = connect(machine).await?;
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
