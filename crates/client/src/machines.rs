//! Linked machines (plan 01a2344c): another machine's `otd`, reached the way a phone reaches it,
//! with the daemon's existing pairing (ADR-10, ADR-15). `ot-mcp` delegates to one and reads its
//! chats; the app lists their threads in the composer's `@` menu.
//!
//! A linked machine is a paired-device credentials file in the machines folder
//! (`~/.openthrottle/apex/machines/<name>.json`, or `$OT_MACHINES_DIR`), in the format the app's
//! remote source saves (`remote.json`): the device token, the pinned certificate fingerprint and the
//! addresses to try. Like that file it must be readable by its owner only.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Client, connect_tcp};

/// Why a linked machine could not be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MachineError(String);

impl MachineError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Overrides the machines folder (tests, or a non-default data folder).
const MACHINES_DIR_ENV: &str = "OT_MACHINES_DIR";
/// The machines folder under the home folder.
const MACHINES_DIR: &str = ".openthrottle/apex/machines";

/// A paired machine, as its credentials file holds it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    #[serde(skip)]
    pub name: String,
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
pub fn machines_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(MACHINES_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(MACHINES_DIR))
}

/// The names of the machines in `dir`, sorted: its `<name>.json` files. None when there is no
/// folder.
#[must_use]
pub fn names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name();
            let name = file.to_str()?.strip_suffix(".json")?;
            plain_name(name).then(|| name.to_owned())
        })
        .collect();
    names.sort_unstable();
    names
}

/// Whether `name` is a plain file name, as a machine's is.
#[must_use]
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The machine `name` from `dir`. Refused when the name is not a plain file name, the file is
/// missing or readable by others, or it does not hold credentials.
pub fn load(dir: &Path, name: &str) -> Result<Machine, MachineError> {
    if !plain_name(name) {
        return Err(MachineError::new(format!(
            "{name:?} is not a machine name: use the name of its credentials file in {}",
            dir.display()
        )));
    }
    let path = dir.join(format!("{name}.json"));
    let meta = std::fs::metadata(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            MachineError::new(format!(
                "no linked machine {name:?}: pair this machine with it (on {name}: `ot phone-access \
                 on`, then `ot pair --payload-only`) and save the credentials as {}",
                path.display()
            ))
        } else {
            MachineError::new(format!("cannot read {}: {err}", path.display()))
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(MachineError::new(format!(
                "{} is readable by others (mode {mode:o}); run `chmod 600` on it first",
                path.display()
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| MachineError::new(format!("cannot read {}: {err}", path.display())))?;
    let mut machine: Machine = serde_json::from_str(&text).map_err(|err| {
        MachineError::new(format!(
            "{} does not hold machine credentials: {err}",
            path.display()
        ))
    })?;
    if machine.addresses.is_empty() {
        return Err(MachineError::new(format!(
            "{} lists no address to reach {name} at",
            path.display()
        )));
    }
    machine.name = name.to_owned();
    Ok(machine)
}

/// A connection to the machine's daemon: the first of its addresses that answers.
pub async fn connect(machine: &Machine) -> Result<Client, MachineError> {
    let mut last = String::new();
    for address in &machine.addresses {
        match connect_tcp(address, &machine.fingerprint, &machine.token).await {
            Ok(client) => return Ok(client),
            Err(err) => last = format!("{address}: {err}"),
        }
    }
    Err(MachineError::new(format!(
        "could not reach {} ({last}). Is phone access on there (`ot phone-access status`)?",
        machine.name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(names(dir.path()), ["studio"]);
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
