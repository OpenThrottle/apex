//! `devices.pools.*` (alpha, plan 01a2a1bd): the Simlock pools whose devices are leased. They are only used
//! while the setting `devices.simlockEnabled` is on.
//!
//! A pool's agent token is kept where the Linear and Jira keys are, the secret store, and is given to
//! [`ot_devices`] alone, which sends it to the pool's gateway over HTTPS and nowhere else. No answer,
//! event or log line has it. Only a local client may add or remove a pool, and agents may call nothing
//! here.

use ot_agents::SecretValue;
use ot_api::domain::{SettingKey, SettingsScope};
use ot_api::{ApiError, HostDevicePool, HostDevicePoolState, RpcResult};
use ot_devices::{DeviceHosts, PoolAddress, PoolStatus, PoolToken, Reached};
use ot_store::{Store, StoreError};

use crate::rpc::store_error;
use crate::{SecretStore, Service};

/// Where the token of the pool at `name` is in the secret store.
fn token_ref(name: &str) -> String {
    format!("devices/simlock/{name}")
}

/// What is said of a pool whose token cannot be read.
const NO_TOKEN: &str = "Its agent token is missing from the Keychain: add the pool again";

async fn enabled(store: &Store) -> Result<bool, StoreError> {
    let key = SettingKey::DevicesSimlockEnabled;
    let saved = store.get_setting(SettingsScope::Global, key).await?;
    Ok(saved == Some(serde_json::Value::Bool(true)))
}

/// Give `devices` the pools that were added before, or take them away while they are off. Nothing is
/// connected to yet.
pub(crate) async fn apply(
    store: &Store,
    secrets: &dyn SecretStore,
    devices: &DeviceHosts,
) -> Result<(), StoreError> {
    let on = enabled(store).await?;
    for name in store.device_pools().await? {
        if !on {
            devices.remove_pool(&name);
            continue;
        }
        let added = || {
            let address = PoolAddress::parse(&format!("https://{name}"))?;
            let token = secrets
                .get(&token_ref(&name))
                .map_err(|err| err.to_string())?;
            let token = PoolToken::parse(token.ok_or(NO_TOKEN)?.expose())?;
            devices.add_pool(&address, &token)
        };
        if let Err(error) = added() {
            tracing::warn!(pool = name, error, "a device pool is left out");
        }
    }
    Ok(())
}

fn wire_pool(name: String, on: bool, status: Option<PoolStatus>) -> HostDevicePool {
    let (state, problem) = match status.as_ref().map(|status| status.reached.clone()) {
        _ if !on => (HostDevicePoolState::Off, None),
        None => (HostDevicePoolState::Offline, Some(NO_TOKEN.to_owned())),
        Some(Reached::Unknown) => (HostDevicePoolState::Connecting, None),
        Some(Reached::Yes) => (HostDevicePoolState::Connected, None),
        Some(Reached::No(why)) => (HostDevicePoolState::Offline, Some(why)),
    };
    let (note, leased) = status
        .filter(|_| on)
        .map(|status| (status.note, status.leased))
        .unwrap_or_default();
    HostDevicePool {
        url: format!("https://{name}"),
        name,
        state,
        problem,
        note,
        leased,
    }
}

impl Service {
    fn pool_secrets(&self) -> &dyn SecretStore {
        self.issues.secrets().as_ref()
    }

    /// The switch was turned.
    pub(crate) async fn refresh_device_pools(&self) {
        let applied = apply(&self.store, self.pool_secrets(), &self.config.devices).await;
        if let Err(error) = applied {
            tracing::warn!(%error, "the device pools could not be read");
        }
    }

    pub(crate) async fn device_pools_now(&self) -> RpcResult<Vec<HostDevicePool>> {
        let names = self.store.device_pools().await.map_err(store_error)?;
        let on = enabled(&self.store).await.map_err(store_error)?;
        if on && !names.is_empty() {
            self.config.devices.refresh_pools().await;
        }
        let mut known = self.config.devices.pools();
        let pools = names.into_iter().map(|name| {
            let at = known.iter().position(|status| status.name == name);
            wire_pool(name, on, at.map(|at| known.swap_remove(at)))
        });
        Ok(pools.collect())
    }

    pub(crate) async fn device_pool_add_now(
        &self,
        url: &str,
        token: &str,
    ) -> RpcResult<HostDevicePool> {
        self.local_only("add a Simlock pool")?;
        if !enabled(&self.store).await.map_err(store_error)? {
            let off = "Simlock device hosts are off: turn them on in Settings › Devices first";
            return Err(ApiError::Invalid(off.to_owned()).into());
        }
        // Before the token goes anywhere: an address that is not HTTPS ends here.
        let address = PoolAddress::parse(url).map_err(ApiError::Invalid)?;
        let read = PoolToken::parse(token).map_err(ApiError::Invalid)?;
        let name = address.name().to_owned();
        let devices = &self.config.devices;
        let checked = devices.check_pool(&address, &read).await;
        checked.map_err(|why| ApiError::Invalid(format!("{name} did not work: {why}")))?;

        let secret = SecretValue::new(token.trim());
        let kept = self.pool_secrets().put(&token_ref(&name), &secret);
        kept.map_err(crate::mcp::secret_error)?;
        self.store
            .add_device_pool(&name)
            .await
            .map_err(store_error)?;
        // One that was there gets the new token, and finds its leases again.
        devices.remove_pool(&name);
        devices
            .add_pool(&address, &read)
            .map_err(ApiError::Internal)?;
        let pools = self.device_pools_now().await?;
        let added = pools.into_iter().find(|pool| pool.name == name);
        // Another client may have removed it by now.
        added.ok_or_else(|| ApiError::NotFound(format!("Simlock pool {name}")).into())
    }

    pub(crate) async fn device_pool_remove_now(&self, url: &str) -> RpcResult<()> {
        self.local_only("remove a Simlock pool")?;
        let address = PoolAddress::parse(url).map_err(ApiError::Invalid)?;
        let name = address.name();
        // Its token is what the devices are returned with. A pool that does not answer is removed all
        // the same: what is leased from it runs out there.
        if let Err(error) = self.config.devices.return_pool(name).await {
            tracing::warn!(pool = name, %error, "a device was not returned to its pool");
        }
        let removed = self.store.remove_device_pool(name).await;
        if !removed.map_err(store_error)? {
            return Err(ApiError::NotFound(format!("Simlock pool {name}")).into());
        }
        self.config.devices.remove_pool(name);
        self.pool_secrets()
            .delete(&token_ref(name))
            .map_err(crate::mcp::secret_error)
    }
}
