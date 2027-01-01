//! Linked machines (plan 01a2a1cb, R11): other daemons this one is a paired device of.
//!
//! The rows are in SQLite; each device token is in the secret store (the Keychain), or where the
//! platform has none, in a file only this user can read beside the database. A hand-made
//! `machines/*.json` file (the first version of linking) is imported once and deleted.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ot_agents::secrets::{SecretError, SecretValue};
use ot_api::domain::{DeviceId, DeviceScope, DeviceScopes, UnixMillis};
use ot_api::{
    ApiError, EndpointKind, LinkState, LinkedMachine, MachineCredentials, MachineGrant,
    MachineOffer, OfferResult, PairedDevice, PairingPayload, PendingLink, clean_machine_name,
    machine_name_from,
};
use ot_client::OtApiClient as _;
use ot_store::MachineRecord;
use serde::Deserialize;
use tokio::task::AbortHandle;

use ot_api::RpcResult;

use crate::rpc::{DEVICE_NAME_MAX, store_error};
use crate::{Caller, Service};

/// How long a link made by code waits for approval (the access request's own lifetime).
const CODE_TTL: Duration = Duration::from_secs(10 * 60);
/// How many links made by code are kept (waiting or settled) at once.
const MAX_PENDING: usize = 8;
/// How long unlinking waits for the other machine before forgetting it anyway.
const REVOKE_DEADLINE: Duration = Duration::from_secs(10);
/// How long a linked machine has to mint a token.
const MINT_DEADLINE: Duration = Duration::from_secs(15);
/// How long learning a new machine's own name may take.
const NAME_DEADLINE: Duration = Duration::from_secs(5);

/// The links being made by code.
#[derive(Debug, Default)]
pub(crate) struct Machines {
    pending: Mutex<Vec<Pending>>,
}

#[derive(Debug)]
struct Pending {
    view: PendingLink,
    abort: Option<AbortHandle>,
}

impl Machines {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_state(&self, id: &str, state: LinkState) {
        if let Some(found) = self.lock().iter_mut().find(|p| p.view.id == id) {
            found.view.state = state;
            found.abort = None;
        }
    }
}

/// The folder hand-made linked-machine files are imported from: `$OT_MACHINES_DIR`, else
/// `~/.openthrottle/apex/machines`.
#[must_use]
pub fn default_machines_dir() -> Option<PathBuf> {
    ot_client::machines::machines_dir()
}

/// What a hand-made credentials file holds (the format of the app's `remote.json`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyFile {
    token: String,
    fingerprint: String,
    addresses: Vec<String>,
}

fn invalid(why: impl Into<String>) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(why.into()).into()
}

fn secret_ref(id: &str) -> String {
    format!("machines/{id}")
}

impl Service {
    /// Only a local client, or a device whose registered methods include these (it holds `admin`),
    /// may manage links; an agent's tool server and an anonymous caller may not.
    pub(crate) fn manage_links(&self) -> RpcResult<()> {
        match self.caller {
            Caller::Local | Caller::Device(_) => Ok(()),
            Caller::Anonymous | Caller::Agent { .. } => Err(ApiError::Forbidden(
                "only a local client or an admin device may manage linked machines".to_owned(),
            )
            .into()),
        }
    }

    /// Whoever may connect to a machine for the user: a local client, or an agent's tool server
    /// (its tier decides whether it has this method at all). Never a device.
    fn use_links(&self) -> RpcResult<()> {
        match self.caller {
            Caller::Local | Caller::Agent { .. } => Ok(()),
            Caller::Device(_) | Caller::Anonymous => Err(ApiError::Forbidden(
                "only a local client may take a linked machine's credentials".to_owned(),
            )
            .into()),
        }
    }

    // --- the token ---------------------------------------------------------------------------

    fn token_file(&self, id: &str) -> Option<PathBuf> {
        Some(
            self.db_path
                .parent()?
                .join("machine-tokens")
                .join(format!("{id}.token")),
        )
    }

    fn save_token(&self, id: &str, token: &str) -> RpcResult<()> {
        // The other machine chose it: saved as a reference, it would be sent the user's own secret.
        if ot_agents::secrets::is_reference(token) {
            return Err(invalid("the machine gave a token that is not one"));
        }
        match self
            .mcp
            .secrets
            .put(&secret_ref(id), &SecretValue::new(token))
        {
            Ok(()) => Ok(()),
            Err(SecretError::Unsupported) => {
                let file = self
                    .token_file(id)
                    .ok_or_else(|| invalid("no data folder to keep the token in"))?;
                write_private(&file, token)
                    .map_err(|err| ApiError::Internal(format!("saving the token: {err}")).into())
            }
            Err(err) => Err(crate::mcp::secret_error(err)),
        }
    }

    pub(crate) async fn read_token(&self, id: &str) -> RpcResult<Option<String>> {
        match ot_agents::secrets::get(&self.mcp.secrets, secret_ref(id)).await {
            Ok(Some(value)) => return Ok(Some(value.expose().to_owned())),
            Ok(None) | Err(SecretError::Unsupported) => {}
            Err(err) => return Err(crate::mcp::secret_error(err)),
        }
        Ok(self
            .token_file(id)
            .and_then(|file| std::fs::read_to_string(file).ok())
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty()))
    }

    fn delete_token(&self, id: &str) {
        if let Err(err) = self.mcp.secrets.delete(&secret_ref(id)) {
            tracing::warn!(%err, "deleting a machine's token from the secret store");
        }
        if let Some(file) = self.token_file(id) {
            let _ = std::fs::remove_file(file);
        }
    }

    // --- linking -----------------------------------------------------------------------------

    /// A name for a new machine: `wanted` or the machine's own, made file-safe and unique.
    async fn free_machine_name(&self, wanted: &str) -> RpcResult<String> {
        let base = machine_name_from(wanted);
        let taken: Vec<String> = self
            .store
            .list_machines()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|m| m.name.to_lowercase())
            .collect();
        let mut candidate = base.clone();
        let mut n = 2;
        while taken.contains(&candidate.to_lowercase()) {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        Ok(candidate)
    }

    /// The name the machine at these addresses calls itself, if it answers soon.
    pub(crate) async fn machine_own_name(
        addresses: &[String],
        fingerprint: &str,
        token: &str,
    ) -> Option<String> {
        let routes = ot_client::route::routes(addresses);
        let raced = tokio::time::timeout(
            NAME_DEADLINE,
            ot_client::route::connect_routes(
                &routes,
                fingerprint,
                token,
                ot_client::route::STAGGER,
            ),
        )
        .await
        .ok()?;
        let client = raced.won?.value;
        client.environment_get().await.ok().map(|env| env.name)
    }

    /// Record a machine this daemon was just paired with.
    pub(crate) async fn add_machine(
        &self,
        name: Option<String>,
        paired: &PairedDevice,
        fingerprint: &str,
        addresses: Vec<String>,
    ) -> RpcResult<LinkedMachine> {
        let wanted = match name {
            Some(name) => clean_machine_name(&name).map_err(invalid)?,
            None => Self::machine_own_name(&addresses, fingerprint, &paired.token)
                .await
                .or_else(|| {
                    addresses.first().map(|a| {
                        a.rsplit_once(':')
                            .map_or(a.as_str(), |(host, _)| host)
                            .to_owned()
                    })
                })
                .unwrap_or_else(|| "machine".to_owned()),
        };
        let name = self.free_machine_name(&wanted).await?;
        let id = crate::pairing::random_bytes()
            .map(|bytes| ot_api::to_hex(&bytes[..16]))
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        let record = MachineRecord {
            id: id.clone(),
            name,
            fingerprint: fingerprint.to_owned(),
            addresses,
            device_id: paired.device.id.to_string(),
            scopes: Some(paired.device.scopes),
            created_at: UnixMillis::now(),
            last_seen_at: None,
        };
        self.save_token(&id, &paired.token)?;
        if let Err(err) = self.store.create_machine(&record).await {
            self.delete_token(&id);
            return Err(store_error(err));
        }
        tracing::info!(machine = %record.name, "linked a machine");
        Ok(view(&record))
    }

    /// The name this daemon gives itself to the machine it links.
    pub(crate) async fn link_device_name(&self) -> RpcResult<String> {
        Ok(self.environment().await?.name)
    }

    pub(crate) async fn machines_list_now(&self) -> RpcResult<Vec<LinkedMachine>> {
        self.import_machine_files().await;
        Ok(self
            .store
            .list_machines()
            .await
            .map_err(store_error)?
            .iter()
            .map(view)
            .collect())
    }

    pub(crate) async fn machines_link_now(
        &self,
        target: String,
        name: Option<String>,
    ) -> RpcResult<LinkedMachine> {
        self.manage_links()?;
        let payload =
            PairingPayload::parse(target.trim()).map_err(|err| invalid(err.to_string()))?;
        let device_name = self.link_device_name().await?;
        let routes = ot_client::route::routes(&payload.addresses);
        let raced = ot_client::route::connect_pairing_routes(
            &routes,
            &payload.fingerprint,
            ot_client::route::STAGGER,
        )
        .await;
        let Some(won) = raced.won else {
            let last = raced
                .errors
                .last()
                .map(|(_, err)| err.to_string())
                .unwrap_or_default();
            return Err(invalid(format!(
                "could not reach that machine ({last}). Is phone access on there, and are the two on the same network or on Tailscale?"
            )));
        };
        let paired = won
            .value
            .pairing_complete(payload.secret.clone(), device_name)
            .await
            .map_err(|err| invalid(format!("that machine refused the code: {err}")))?;
        self.add_machine(name, &paired, &payload.fingerprint, payload.addresses)
            .await
    }

    pub(crate) async fn machines_request_link_now(
        &self,
        address: String,
        name: Option<String>,
    ) -> RpcResult<PendingLink> {
        self.manage_links()?;
        let address = address.trim().to_owned();
        if address.is_empty() || !address.contains(':') {
            return Err(invalid("give the machine's address as host:port"));
        }
        let name = match name {
            Some(name) => Some(clean_machine_name(&name).map_err(invalid)?),
            None => None,
        };
        {
            let mut pending = self.machines.lock();
            pending.retain(|p| {
                matches!(p.view.state, LinkState::Waiting)
                    || p.view.expires_at.0 + 60_000 > UnixMillis::now().0
            });
            if pending.len() >= MAX_PENDING {
                return Err(invalid("too many links are waiting; cancel one first"));
            }
        }
        let device_name = self.link_device_name().await?;
        let requested = ot_client::access::request_access(&address, &device_name)
            .await
            .map_err(|err| {
                invalid(format!(
                    "could not ask {address} for access ({err}). Is phone access on there?"
                ))
            })?;
        let id = requested.ticket.id.clone();
        let view = PendingLink {
            id: id.clone(),
            address: address.clone(),
            code: requested.ticket.code.clone(),
            fingerprint: requested.fingerprint.chars().take(12).collect(),
            expires_at: requested.ticket.expires_at,
            state: LinkState::Waiting,
        };
        let service = self.clone();
        let task = tokio::spawn(async move {
            let waited = tokio::time::timeout(
                CODE_TTL + Duration::from_secs(30),
                ot_client::access::await_access(
                    &address,
                    &requested,
                    ot_client::access::POLL_INTERVAL,
                ),
            )
            .await;
            let state = match waited {
                Ok(Ok(paired)) => match service
                    .add_machine(name, &paired, &requested.fingerprint, vec![address.clone()])
                    .await
                {
                    Ok(machine) => LinkState::Linked {
                        machine: machine.name,
                    },
                    Err(err) => LinkState::Failed {
                        message: err.message().to_owned(),
                    },
                },
                Ok(Err(err)) => LinkState::Failed {
                    message: format!("Not let in: {err}."),
                },
                Err(_) => LinkState::Failed {
                    message: "The request ran out of time; ask again.".to_owned(),
                },
            };
            service.machines.set_state(&id, state);
        });
        self.machines.lock().push(Pending {
            view: view.clone(),
            abort: Some(task.abort_handle()),
        });
        Ok(view)
    }

    pub(crate) fn machines_pending_now(&self) -> RpcResult<Vec<PendingLink>> {
        self.manage_links()?;
        Ok(self
            .machines
            .lock()
            .iter()
            .map(|p| p.view.clone())
            .collect())
    }

    pub(crate) fn machines_cancel_link_now(&self, id: &str) -> RpcResult<()> {
        self.manage_links()?;
        let mut pending = self.machines.lock();
        if let Some(at) = pending.iter().position(|p| p.view.id == id) {
            let gone = pending.remove(at);
            if let Some(abort) = gone.abort {
                abort.abort();
            }
        }
        Ok(())
    }

    pub(crate) async fn machines_rename_now(
        &self,
        name: String,
        new_name: String,
    ) -> RpcResult<LinkedMachine> {
        self.manage_links()?;
        let new_name = clean_machine_name(&new_name).map_err(invalid)?;
        let Some(found) = self.store.get_machine(&name).await.map_err(store_error)? else {
            return Err(ApiError::NotFound("machine".to_owned()).into());
        };
        let taken = self
            .store
            .get_machine(&new_name)
            .await
            .map_err(store_error)?
            .is_some_and(|other| other.id != found.id);
        if taken {
            return Err(invalid(format!("{new_name} is already a linked machine")));
        }
        self.store
            .rename_machine(&found.name, &new_name)
            .await
            .map_err(store_error)?;
        Ok(view(&MachineRecord {
            name: new_name,
            ..found
        }))
    }

    pub(crate) async fn machines_unlink_now(&self, name: String) -> RpcResult<bool> {
        self.manage_links()?;
        let Some(found) = self.store.get_machine(&name).await.map_err(store_error)? else {
            return Err(ApiError::NotFound("machine".to_owned()).into());
        };
        let token = self.read_token(&found.id).await?;
        let revoked = match (token, found.device_id.parse::<DeviceId>()) {
            (Some(token), Ok(device)) => {
                revoke_there(&found.addresses, &found.fingerprint, &token, device).await
            }
            _ => false,
        };
        self.store
            .delete_machine(&found.name)
            .await
            .map_err(store_error)?;
        self.delete_token(&found.id);
        tracing::info!(machine = %found.name, revoked, "unlinked a machine");
        Ok(revoked)
    }

    pub(crate) async fn machines_credentials_now(
        &self,
        name: String,
    ) -> RpcResult<MachineCredentials> {
        self.use_links()?;
        let mut found = self.store.get_machine(&name).await.map_err(store_error)?;
        if found.is_none() {
            self.import_machine_files().await;
            found = self.store.get_machine(&name).await.map_err(store_error)?;
        }
        let Some(found) = found else {
            return Err(ApiError::NotFound(format!(
                "linked machine {name:?}: link it in Settings › Machines"
            ))
            .into());
        };
        let Some(token) = self.read_token(&found.id).await? else {
            return Err(invalid(format!(
                "the token for {} is gone from the secret store: unlink it and link it again",
                found.name
            )));
        };
        let _ = self.store.touch_machine(&found.name, None).await;
        Ok(MachineCredentials {
            name: found.name,
            token,
            fingerprint: found.fingerprint,
            addresses: found.addresses,
        })
    }

    pub(crate) async fn machines_seen_now(
        &self,
        name: String,
        addresses: Vec<String>,
    ) -> RpcResult<()> {
        self.use_links()?;
        // An SSH host's route is the one thing its own daemon cannot advertise (it listens on its
        // loopback only): keep it, and drop what that loopback listener says about itself.
        let kept: Vec<String> = self
            .store
            .get_machine(&name)
            .await
            .map_err(store_error)?
            .map(|machine| {
                machine
                    .addresses
                    .into_iter()
                    .filter(|a| a.starts_with(ot_ssh::SCHEME))
                    .collect()
            })
            .unwrap_or_default();
        let addresses = if kept.is_empty() {
            addresses
        } else {
            let mut merged: Vec<String> = addresses
                .into_iter()
                .filter(|a| {
                    !a.starts_with(ot_ssh::SCHEME)
                        && !a.starts_with("127.0.0.1:")
                        && !a.starts_with("localhost:")
                        && !a.starts_with("[::1]:")
                })
                .collect();
            merged.extend(kept);
            merged
        };
        let addresses = (!addresses.is_empty()).then_some(addresses);
        self.store
            .touch_machine(&name, addresses.as_deref())
            .await
            .map_err(store_error)?;
        Ok(())
    }

    // --- offering linked machines to a paired device (R3) ------------------------------------

    /// The device making this call and what it may do here, or `None` for any other caller.
    async fn calling_device(&self) -> RpcResult<Option<ot_api::domain::Device>> {
        match self.caller {
            Caller::Device(me) => Ok(self.store.get_device(me).await.map_err(store_error)?),
            _ => Ok(None),
        }
    }

    pub(crate) async fn machines_offers_now(&self) -> RpcResult<Vec<MachineOffer>> {
        let Some(me) = self.calling_device().await? else {
            return Ok(Vec::new());
        };
        self.import_machine_files().await;
        Ok(self
            .store
            .open_machine_offers(me.id)
            .await
            .map_err(store_error)?
            .into_iter()
            // A machine that granted this daemon less than `admin` cannot mint a token.
            .filter(|m| m.scopes.is_none_or(|s| s.contains(DeviceScope::Admin)))
            .map(|m| MachineOffer {
                name: m.name,
                addresses: m.addresses,
            })
            .collect())
    }

    pub(crate) async fn machines_accept_offers_now(
        &self,
        names: Vec<String>,
    ) -> RpcResult<Vec<OfferResult>> {
        let Some(me) = self.calling_device().await? else {
            return Err(invalid("only a paired device is offered linked machines"));
        };
        let open = self
            .store
            .open_machine_offers(me.id)
            .await
            .map_err(store_error)?;
        let mut results = Vec::new();
        for name in names {
            let Some(machine) = open.iter().find(|m| m.name == name) else {
                results.push(OfferResult::Failed {
                    message: "that machine is not on offer".to_owned(),
                    name,
                });
                continue;
            };
            match self.mint_on(machine, &me).await {
                Ok(grant) => {
                    self.store
                        .answer_machine_offer(me.id, &machine.id, true)
                        .await
                        .map_err(store_error)?;
                    tracing::info!(device = %me.id, machine = %machine.name, "minted a device token on a linked machine");
                    results.push(OfferResult::Granted { grant });
                }
                Err(message) => results.push(OfferResult::Failed { name, message }),
            }
        }
        Ok(results)
    }

    pub(crate) async fn machines_decline_offers_now(&self, names: Vec<String>) -> RpcResult<()> {
        let Some(me) = self.calling_device().await? else {
            return Ok(());
        };
        for name in names {
            if let Some(machine) = self.store.get_machine(&name).await.map_err(store_error)? {
                self.store
                    .answer_machine_offer(me.id, &machine.id, false)
                    .await
                    .map_err(store_error)?;
            }
        }
        Ok(())
    }

    /// Ask `machine`, over this daemon's link, for a token for `device` with the device's scopes.
    async fn mint_on(
        &self,
        machine: &MachineRecord,
        device: &ot_api::domain::Device,
    ) -> Result<MachineGrant, String> {
        let token = self
            .read_token(&machine.id)
            .await
            .map_err(|err| err.message().to_owned())?
            .ok_or_else(|| {
                "this machine's token is gone; unlink it and link it again".to_owned()
            })?;
        let routes = ot_client::route::routes(&machine.addresses);
        let raced = tokio::time::timeout(
            MINT_DEADLINE,
            ot_client::route::connect_routes(
                &routes,
                &machine.fingerprint,
                &token,
                ot_client::route::STAGGER,
            ),
        )
        .await
        .map_err(|_| "it did not answer in time".to_owned())?;
        let Some(won) = raced.won else {
            return Err("it could not be reached".to_owned());
        };
        let name = format!("{} (via {})", device.name, self.environment_name().await);
        let name: String = name.chars().take(DEVICE_NAME_MAX).collect();
        let paired = won
            .value
            .device_mint(name, device.scopes)
            .await
            .map_err(|err| format!("it refused: {err}"))?;
        // The grant carries every route the machine offers now, its relay's included, so the
        // device reaches it away from home too (plan 01a2a1cb, R2 and R3).
        let addresses = ot_client::fresh_addresses(&won.value)
            .await
            .unwrap_or_else(|| machine.addresses.clone());
        Ok(MachineGrant {
            name: machine.name.clone(),
            fingerprint: machine.fingerprint.clone(),
            addresses,
            token: paired.token,
            device_id: paired.device.id,
            scopes: paired.device.scopes,
        })
    }

    async fn environment_name(&self) -> String {
        self.environment()
            .await
            .map_or_else(|_| "another machine".to_owned(), |env| env.name)
    }

    pub(crate) async fn device_mint_now(
        &self,
        name: String,
        scopes: DeviceScopes,
    ) -> RpcResult<PairedDevice> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > DEVICE_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return Err(invalid(
                "a device name is 1 to 64 characters, with no control characters",
            ));
        }
        let scopes = DeviceScopes::new(scopes.iter());
        match self.caller {
            Caller::Local => {}
            Caller::Device(me) => {
                // Never hand out more than the caller itself holds.
                let held = self
                    .store
                    .get_device(me)
                    .await
                    .map_err(store_error)?
                    .map(|d| d.scopes)
                    .ok_or_else(|| ApiError::Forbidden("not authenticated".to_owned()))?;
                if scopes.iter().any(|s| !held.contains(s)) {
                    return Err(ApiError::Forbidden(
                        "a device cannot mint a token with scopes it does not hold".to_owned(),
                    )
                    .into());
                }
            }
            Caller::Anonymous | Caller::Agent { .. } => {
                return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
            }
        }
        let id = DeviceId::new_v7();
        let (token, hash) = crate::pairing::new_token(id)
            .map_err(|err| ApiError::Internal(format!("no randomness for a token: {err}")))?;
        let device = self
            .store
            .create_device(id, name, &hash, scopes)
            .await
            .map_err(store_error)?;
        tracing::info!(device = %device.id, name = %device.name, "minted a device token for a linked daemon");
        Ok(PairedDevice { device, token })
    }

    // --- the old files -----------------------------------------------------------------------

    /// Import each `<name>.json` in the machines folder and delete it. A file that does not parse
    /// is left alone; one whose name is taken is left for the user to sort out.
    pub(crate) async fn import_machine_files(&self) {
        let Some(dir) = self.config.machines_dir.clone() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut files: Vec<(String, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let file = entry.file_name();
                let stem = file.to_str()?.strip_suffix(".json")?.to_owned();
                (clean_machine_name(&stem).ok()? == stem).then(|| (stem, entry.path()))
            })
            .collect();
        files.sort();
        for (name, path) in files {
            if let Err(why) = self.import_machine_file(&name, &path).await {
                tracing::warn!(machine = %name, %why, "not importing a linked machine file");
            }
        }
    }

    async fn import_machine_file(&self, name: &str, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
        let file: LegacyFile = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        if file.addresses.is_empty() {
            return Err("it lists no address".to_owned());
        }
        if self
            .store
            .get_machine(name)
            .await
            .map_err(|err| err.to_string())?
            .is_some()
        {
            return Err("a machine with that name is already linked".to_owned());
        }
        let device_id = file.token.split('.').next().unwrap_or_default().to_owned();
        let id = crate::pairing::random_bytes()
            .map(|bytes| ot_api::to_hex(&bytes[..16]))
            .map_err(|err| err.to_string())?;
        let record = MachineRecord {
            id: id.clone(),
            name: name.to_owned(),
            fingerprint: file.fingerprint,
            addresses: file.addresses,
            device_id,
            scopes: None,
            created_at: UnixMillis::now(),
            last_seen_at: None,
        };
        self.save_token(&id, &file.token)
            .map_err(|err| err.message().to_owned())?;
        if let Err(err) = self.store.create_machine(&record).await {
            self.delete_token(&id);
            return Err(err.to_string());
        }
        std::fs::remove_file(path).map_err(|err| format!("imported, but not deleted: {err}"))?;
        tracing::info!(machine = %name, "imported a linked machine file");
        Ok(())
    }
}

fn view(record: &MachineRecord) -> LinkedMachine {
    LinkedMachine {
        name: record.name.clone(),
        addresses: record.addresses.clone(),
        route: record
            .addresses
            .first()
            .map_or(EndpointKind::Lan, |a| EndpointKind::of_address(a)),
        scopes: record.scopes,
        linked_at: record.created_at,
        last_seen_at: record.last_seen_at,
    }
}

/// Revoke this daemon's own device on the other machine. Whether it was reached and did.
async fn revoke_there(
    addresses: &[String],
    fingerprint: &str,
    token: &str,
    device: DeviceId,
) -> bool {
    let routes = ot_client::route::routes(addresses);
    let attempt = async {
        let raced = ot_client::route::connect_routes(
            &routes,
            fingerprint,
            token,
            ot_client::route::STAGGER,
        )
        .await;
        let client = raced.won?.value;
        client.device_revoke(device).await.ok()
    };
    tokio::time::timeout(REVOKE_DEADLINE, attempt)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// Write `text` to `file`, readable by its owner only, in a folder of the same kind.
pub(crate) fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};

    if let Some(dir) = file.parent() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(file)?.write_all(text.as_bytes())
}
