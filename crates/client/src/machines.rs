//! Linked machines (plan 01a2344c, R11 of plan 01a2a1cb): another machine's `otd`, reached the way
//! a phone reaches it, with the daemon's existing pairing (ADR-10, ADR-15). `ot-mcp` delegates to
//! one and reads its chats; the app lists their threads in the composer's `@` menu.
//!
//! The local daemon owns the links: it keeps each machine's device token (the Keychain on a Mac)
//! and lists them with `machines.list`. A client asks it for a machine's credentials with
//! `machines.credentials` (only a local client or an agent's tool server may) and connects with the
//! R7 connector, then tells the daemon which addresses the machine now advertises.

use std::path::PathBuf;

use ot_api::{LinkedMachine, OtApiClient as _};

use crate::Client;

/// Why a linked machine could not be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MachineError(String);

impl MachineError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Overrides the folder hand-made machine files were kept in (tests, or a non-default data
/// folder). The daemon imports what it finds there and deletes it.
const MACHINES_DIR_ENV: &str = "OT_MACHINES_DIR";
/// That folder under the home folder.
const MACHINES_DIR: &str = ".openthrottle/apex/machines";

/// A linked machine's credentials, as the daemon hands them out.
pub struct Machine {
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

/// The folder hand-made machine files are imported from: `$OT_MACHINES_DIR`, else
/// `~/.openthrottle/apex/machines`.
pub fn machines_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(MACHINES_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(MACHINES_DIR))
}

/// The machines the daemon `local` is linked to, by name.
pub async fn list(local: &Client) -> Result<Vec<LinkedMachine>, MachineError> {
    local
        .machines_list()
        .await
        .map_err(|err| MachineError::new(format!("could not list linked machines: {err}")))
}

/// Whether `name` is a plain name, as a machine's is.
#[must_use]
pub fn plain_name(name: &str) -> bool {
    ot_api::clean_machine_name(name).is_ok_and(|clean| clean == name)
}

/// The machine `name`, from the daemon `local`. Refused when the name is not a plain name or no
/// such machine is linked.
pub async fn load(local: &Client, name: &str) -> Result<Machine, MachineError> {
    if !plain_name(name) {
        return Err(MachineError::new(format!(
            "{name:?} is not a machine name: use the name Settings › Machines shows"
        )));
    }
    let credentials = local.machines_credentials(name.to_owned()).await.map_err(|err| {
        MachineError::new(format!(
            "no linked machine {name:?} ({err}): link it in Settings › Machines, or with `ot pair --request`"
        ))
    })?;
    if credentials.addresses.is_empty() {
        return Err(MachineError::new(format!(
            "{name} lists no address to reach it at"
        )));
    }
    Ok(Machine {
        name: name.to_owned(),
        token: credentials.token,
        fingerprint: credentials.fingerprint,
        addresses: credentials.addresses,
    })
}

/// A connection to the machine's daemon: its routes raced, the first to finish its handshake kept
/// (plan 01a2a1cb, R7). `local` is told what the machine now advertises.
pub async fn connect(local: &Client, machine: &Machine) -> Result<Client, MachineError> {
    let routes = crate::route::routes(&machine.addresses);
    let raced = crate::route::connect_routes(
        &routes,
        &machine.fingerprint,
        &machine.token,
        crate::route::STAGGER,
    )
    .await;
    if let Some(won) = raced.won {
        let client = won.value;
        // Follow the machine from network to network: keep what it says now (best effort).
        let fresh = crate::fresh_addresses(&client).await.unwrap_or_default();
        let _ = local.machines_seen(machine.name.clone(), fresh).await;
        return Ok(client);
    }
    let last = raced
        .errors
        .iter()
        .map(|(route, err)| format!("{}: {err}", route.address))
        .collect::<Vec<_>>()
        .join("; ");
    Err(MachineError::new(format!(
        "could not reach {} ({last}). Is phone access on there (`ot phone-access status`)?",
        machine.name
    )))
}
