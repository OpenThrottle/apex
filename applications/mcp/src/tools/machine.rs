//! delegate_chat's linked-machine target (plan 01a2344c): a child chat on another machine's `otd`,
//! reached the way a phone reaches it, with the daemon's existing pairing (ADR-10, ADR-15).
//!
//! A linked machine is a paired-device credentials file in the machines folder
//! (`~/.openthrottle/apex/machines/<name>.json`, or `$OT_MACHINES_DIR`), in the format the app's
//! remote source saves (`remote.json`): the device token, the pinned certificate fingerprint and the
//! addresses to try. Like that file it must be readable by its owner only.
//!
//! The child works in that machine's checkout of the parent's repository (matched by the
//! repository's remote, else its name). Its access never exceeds the parent's. The daemons do not
//! talk to each other, so a remote child is not listed among the parent's children, does not stop
//! with it, and asks its own approvals on its own machine: its chat is opened there.

use std::path::{Path, PathBuf};

use ot_client::domain::{ChatAccess, ChatId, CheckoutKind, Repository};
use ot_client::{ChatSent, Client, OtApiClient, TurnSettings};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::ToolError;

/// Overrides the machines folder (tests, or a non-default data folder).
const MACHINES_DIR_ENV: &str = "OT_MACHINES_DIR";
/// The machines folder under the home folder.
const MACHINES_DIR: &str = ".openthrottle/apex/machines";

/// A paired machine, as its credentials file holds it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Machine {
    #[serde(skip)]
    pub(crate) name: String,
    token: String,
    fingerprint: String,
    addresses: Vec<String>,
}

// The token is a credential: keep it out of logs.
impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Machine")
            .field("name", &self.name)
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

/// The machines folder: `$OT_MACHINES_DIR`, else `~/.openthrottle/apex/machines`.
pub(crate) fn machines_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(MACHINES_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(MACHINES_DIR))
}

/// The machine `name` from `dir`. Refused when the name is not a plain file name, the file is
/// missing or readable by others, or it does not hold credentials.
pub(crate) fn load(dir: &Path, name: &str) -> Result<Machine, ToolError> {
    let plain = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !plain {
        return Err(ToolError::new(format!(
            "{name:?} is not a machine name: use the name of its credentials file in {}",
            dir.display()
        )));
    }
    let path = dir.join(format!("{name}.json"));
    let meta = std::fs::metadata(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ToolError::new(format!(
                "no linked machine {name:?}: pair this machine with it (on {name}: `ot phone-access \
                 on`, then `ot pair --payload-only`) and save the credentials as {}",
                path.display()
            ))
        } else {
            ToolError::new(format!("cannot read {}: {err}", path.display()))
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(ToolError::new(format!(
                "{} is readable by others (mode {mode:o}); run `chmod 600` on it first",
                path.display()
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| ToolError::new(format!("cannot read {}: {err}", path.display())))?;
    let mut machine: Machine = serde_json::from_str(&text).map_err(|err| {
        ToolError::new(format!(
            "{} does not hold machine credentials: {err}",
            path.display()
        ))
    })?;
    if machine.addresses.is_empty() {
        return Err(ToolError::new(format!(
            "{} lists no address to reach {name} at",
            path.display()
        )));
    }
    machine.name = name.to_owned();
    Ok(machine)
}

/// A connection to the machine's daemon: the first of its addresses that answers.
async fn connect(machine: &Machine) -> Result<Client, ToolError> {
    let mut last = String::new();
    for address in &machine.addresses {
        match ot_client::connect_tcp(address, &machine.fingerprint, &machine.token).await {
            Ok(client) => return Ok(client),
            Err(err) => last = format!("{address}: {err}"),
        }
    }
    Err(ToolError::new(format!(
        "could not reach {} ({last}). Is phone access on there (`ot phone-access status`)?",
        machine.name
    )))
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

    #[cfg(unix)]
    #[test]
    fn a_machine_is_a_private_credentials_file() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("studio.json");
        std::fs::write(
            &path,
            r#"{"token":"t.x","deviceId":"d","deviceName":"Desktop","fingerprint":"ab","addresses":["studio.ts.net:7420"]}"#,
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        assert!(load(dir.path(), "studio").is_err(), "readable by others");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let machine = load(dir.path(), "studio")
            .ok()
            .ok_or("a private file loads")?;
        assert_eq!(machine.name, "studio");
        assert_eq!(machine.addresses, ["studio.ts.net:7420"]);
        assert!(
            !format!("{machine:?}").contains("t.x"),
            "the token stays out of logs"
        );
        for bad in ["", "..", "../studio", "a/b"] {
            assert!(load(dir.path(), bad).is_err(), "{bad:?}");
        }
        assert!(load(dir.path(), "missing").is_err());
        Ok(())
    }
}
