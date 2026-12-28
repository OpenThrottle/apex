//! Simlock device pools (alpha, docs/devices.md): a gateway that leases iOS Simulators and Android emulators
//! which run on other machines, over HTTPS.
//!
//! A [`Pool`] lists what the gateway can make, asks for a lease when a device is started, renews it for
//! as long as it is held and returns it. A leased device is a [`crate::DeviceHost`] with one device in it
//! ([`crate::DeviceHost::leased`]): its commands run through the gateway (`lease.rs`), and its screen and
//! input are translated to what otd's own helpers say (`screen.rs`), so everything above it is the same
//! code as for a device of this machine.
//!
//! The token goes into the `Authorization` header of a request to the gateway and nowhere else
//! (`http.rs`): it has no `Debug`, no error or log line holds it, and only `https://` is spoken.

pub(crate) mod fake;
mod gateway;
mod http;
mod lease;
mod picture;
mod pool;
mod screen;
#[cfg(test)]
mod tests;

pub(crate) use gateway::Transport;
pub use http::PoolToken;
pub(crate) use http::connect;
pub(crate) use pool::Pool;
pub use pool::PoolStatus;

/// Where a pool's gateway is: a name and maybe a port, always spoken to over HTTPS.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolAddress(String);

/// What is said of an address that is not `https://`.
const HTTPS_ONLY: &str =
    "The gateway URL must start with https://: the agent token is never sent over plain HTTP";

impl PoolAddress {
    /// Read a gateway's URL as a user types it. Only `https://<host>[:<port>]` will do.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err(
                "Enter the URL of the gateway, such as https://pool.example.com".to_owned(),
            );
        }
        let bare = "Enter the gateway's URL alone, such as https://pool.example.com:8443";
        let url = url::Url::parse(text).map_err(|_| {
            if text.contains("://") {
                bare
            } else {
                HTTPS_ONLY
            }
        })?;
        if url.scheme() != "https" {
            return Err(HTTPS_ONLY.to_owned());
        }
        let alone = matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        let host = url.host_str().filter(|_| alone).ok_or(bare)?;
        Ok(Self(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        }))
    }

    /// `<host>[:<port>]`: what the pool is called, and what a [`crate::PoolDevice`] names it by.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.0
    }

    /// `https://<host>[:<port>]`
    #[must_use]
    pub fn url(&self) -> String {
        format!("https://{}", self.0)
    }
}
