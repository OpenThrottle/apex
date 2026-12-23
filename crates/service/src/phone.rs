//! Phone access: the setting, its file, and the TCP+TLS listener it turns on and off (ADR-10,
//! ADR-15).
//!
//! The setting lives in `phone-access.json` beside the database. `otd` reads it at start, so the
//! macOS login item needs no extra arguments. Precedence, highest first:
//!
//! 1. `--tcp` / `OTD_TCP` (and `--advertise` / `OTD_ADVERTISE` with it): decides this run, ignores
//!    the file and cannot be changed over the API until the daemon restarts without it;
//! 2. the file;
//! 3. off.
//!
//! `phoneAccess.set` starts or stops only the TCP listener (the Unix socket and every job go on),
//! closes every open phone connection when it stops, and writes the file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use jsonrpsee::server::{ServerHandle, StopHandle};
use ot_api::{
    ApiError, DEFAULT_PHONE_BIND, PhoneAccess, PhoneAccessUpdate, check_advertise, parse_bind,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use std::sync::Arc;

use crate::Service;
use crate::serve::{ServeError, TcpListen, start_tcp};
use crate::settings_file::{load_json, save_json};
use crate::tls::TailscaleCerts;

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "phone-access.json";
/// Said in `fixedBy` when `--tcp` / `OTD_TCP` decided the run.
const FIXED_BY: &str = "--tcp or OTD_TCP";

/// What is saved. Missing fields take their defaults, so an older or hand-written file works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    pub(crate) enabled: bool,
    pub(crate) bind: String,
    pub(crate) advertise: Vec<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: DEFAULT_PHONE_BIND.to_owned(),
            advertise: Vec::new(),
        }
    }
}

impl Saved {
    /// The saved setting, or the default (off) when there is no file or it cannot be read.
    pub(crate) fn load(path: &Path) -> Self {
        load_json(path, "phone access file")
    }

    /// Write it atomically (a temporary file, then a rename), readable by the owner only.
    fn save(&self, path: &Path) -> std::io::Result<()> {
        save_json(path, self)
    }
}

/// A listener that is up.
struct Running {
    /// The address that was asked for (port 0 means "any").
    requested: SocketAddr,
    local: SocketAddr,
    fingerprint: String,
    endpoints: Vec<ot_api::Endpoint>,
    tailscale: Arc<TailscaleCerts>,
    stop: ServerHandle,
    task: JoinHandle<()>,
}

/// What [`start_tcp`] returns.
pub(crate) struct Started {
    pub(crate) local: SocketAddr,
    pub(crate) fingerprint: String,
    pub(crate) addresses: Vec<ot_api::Endpoint>,
    pub(crate) tailscale: Arc<TailscaleCerts>,
    pub(crate) stop: ServerHandle,
    pub(crate) task: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    fixed: bool,
    running: Option<Running>,
    /// Why the saved setting could not be brought up at start.
    error: Option<String>,
    /// Stops everything when the daemon shuts down; set once serving starts.
    daemon_stop: Option<StopHandle>,
}

/// The phone access setting and its listener. Shared by every clone of the [`Service`].
pub(crate) struct PhoneState {
    file: PathBuf,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for PhoneState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhoneState")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl PhoneState {
    /// Read the saved setting from `file`.
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = Saved::load(&file);
        Self {
            file,
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
        }
    }

    /// Bring the listener up at daemon start: from `flags` when given (fatal if it cannot bind, as
    /// before), else from the saved setting (not fatal: the daemon must come up regardless, and
    /// [`PhoneAccess::error`] says why phones cannot connect).
    pub(crate) async fn start(
        &self,
        service: &Service,
        daemon_stop: StopHandle,
        flags: Option<TcpListen>,
    ) -> Result<Option<(SocketAddr, String)>, ServeError> {
        let mut inner = self.inner.lock().await;
        inner.daemon_stop = Some(daemon_stop.clone());
        let (bind, advertise) = if let Some(flags) = flags {
            inner.fixed = true;
            inner.saved = Saved {
                enabled: true,
                bind: flags.bind.to_string(),
                advertise: flags.advertise.clone(),
            };
            (flags.bind, flags.advertise)
        } else if inner.saved.enabled {
            match parse_bind(&inner.saved.bind) {
                Ok(bind) => (bind, inner.saved.advertise.clone()),
                Err(err) => {
                    tracing::warn!(%err, "phone access is saved with a bad address; it stays off");
                    inner.error = Some(err);
                    return Ok(None);
                }
            }
        } else {
            return Ok(None);
        };
        match start_tcp(service, bind, &advertise, daemon_stop).await {
            Ok(started) => {
                let up = (started.local, started.fingerprint.clone());
                inner.running = Some(Running::new(bind, started));
                Ok(Some(up))
            }
            Err(err) if inner.fixed => Err(err),
            Err(err) => {
                tracing::warn!(%err, "phone access is on but the listener could not start");
                inner.error = Some(err.to_string());
                Ok(None)
            }
        }
    }

    /// The setting and what is listening now.
    pub(crate) async fn status(&self) -> PhoneAccess {
        status_of(&*self.inner.lock().await)
    }

    /// [`Self::status`], with the addresses worked out again now and Tailscale looked up: a phone
    /// that asks after this Mac changed networks hears where it is now. The pairing code carries
    /// the fresh list too.
    pub(crate) async fn refreshed(&self, service: &Service) -> PhoneAccess {
        let (local, advertise, certs) = {
            let inner = self.inner.lock().await;
            match &inner.running {
                Some(running) => (
                    running.local,
                    inner.saved.advertise.clone(),
                    running.tailscale.clone(),
                ),
                None => return status_of(&inner),
            }
        };
        let mut tailscale = crate::endpoints::tailscale_status().await;
        certs.overlay(&mut tailscale);
        let mut endpoints = crate::endpoints::advertised_with(local, &advertise, &tailscale);
        endpoints.extend(service.relay.endpoint());
        let mut inner = self.inner.lock().await;
        if let Some(running) = inner.running.as_mut().filter(|r| r.local == local) {
            running.endpoints.clone_from(&endpoints);
            service.pairing.set_endpoint(crate::pairing::Endpoint {
                fingerprint: running.fingerprint.clone(),
                endpoints,
                listen: local.to_string(),
            });
        }
        let mut status = status_of(&inner);
        status.tailscale = Some(tailscale);
        status
    }

    /// Apply `update`: validate, start or stop or retarget the listener, then save.
    pub(crate) async fn update(
        &self,
        service: &Service,
        update: PhoneAccessUpdate,
    ) -> Result<PhoneAccess, ApiError> {
        let mut inner = self.inner.lock().await;
        if inner.fixed {
            return Err(ApiError::Invalid(format!(
                "phone access is fixed by {FIXED_BY} for this daemon run; restart otd without it to change it"
            )));
        }
        let Some(daemon_stop) = inner.daemon_stop.clone() else {
            return Err(ApiError::Internal(
                "the daemon is not serving yet".to_owned(),
            ));
        };
        let mut next = inner.saved.clone();
        if let Some(enabled) = update.enabled {
            next.enabled = enabled;
        }
        if let Some(bind) = &update.bind {
            next.bind = parse_bind(bind).map_err(ApiError::Invalid)?.to_string();
        }
        if let Some(advertise) = update.advertise {
            let mut cleaned: Vec<String> = Vec::new();
            for address in advertise {
                let address = address.trim().to_owned();
                check_advertise(&address).map_err(ApiError::Invalid)?;
                if !cleaned.contains(&address) {
                    cleaned.push(address);
                }
            }
            next.advertise = cleaned;
        }
        let bind = parse_bind(&next.bind).map_err(ApiError::Invalid)?;

        if next.enabled {
            match inner.running.take() {
                Some(running) if running.requested == bind => {
                    // Only the addresses in the pairing code can differ: no restart needed.
                    inner.running = Some(retarget(service, running, &next.advertise).await);
                }
                previous => {
                    let before = match previous {
                        Some(running) => {
                            let requested = running.requested;
                            running.stop().await;
                            Some(requested)
                        }
                        None => None,
                    };
                    match start_tcp(service, bind, &next.advertise, daemon_stop.clone()).await {
                        Ok(started) => inner.running = Some(Running::new(bind, started)),
                        Err(err) => {
                            // Put back what was there, so a typo does not take phones offline.
                            if let Some(requested) = before {
                                let advertise = inner.saved.advertise.clone();
                                if let Ok(started) =
                                    start_tcp(service, requested, &advertise, daemon_stop).await
                                {
                                    inner.running = Some(Running::new(requested, started));
                                }
                            }
                            return Err(match err {
                                ServeError::Bind(..) => ApiError::Invalid(err.to_string()),
                                other => ApiError::Internal(other.to_string()),
                            });
                        }
                    }
                }
            }
        } else if let Some(running) = inner.running.take() {
            running.stop().await;
            service.pairing.clear_endpoint();
        }
        inner.error = None;
        inner.saved = next;
        let saved = inner.saved.clone();
        let status = status_of(&inner);
        drop(inner);
        saved.save(&self.file).map_err(|err| {
            tracing::error!(%err, file = %self.file.display(), "cannot save phone access");
            ApiError::Internal(format!(
                "phone access changed but could not be saved to {}: {err}",
                self.file.display()
            ))
        })?;
        tracing::info!(enabled = status.enabled, listening = ?status.listening, "phone access changed");
        Ok(status)
    }
}

fn status_of(inner: &Inner) -> PhoneAccess {
    PhoneAccess {
        enabled: inner.saved.enabled,
        bind: inner.saved.bind.clone(),
        advertise: inner.saved.advertise.clone(),
        listening: inner.running.as_ref().map(|r| r.local.to_string()),
        addresses: inner.running.as_ref().map_or_else(Vec::new, |r| {
            r.endpoints.iter().map(|e| e.address.clone()).collect()
        }),
        endpoints: inner
            .running
            .as_ref()
            .map_or_else(Vec::new, |r| r.endpoints.clone()),
        tailscale: None,
        fingerprint: inner.running.as_ref().map(|r| r.fingerprint.clone()),
        fixed_by: inner.fixed.then(|| FIXED_BY.to_owned()),
        error: inner.error.clone(),
    }
}

impl Running {
    fn new(requested: SocketAddr, started: Started) -> Self {
        Self {
            requested,
            local: started.local,
            fingerprint: started.fingerprint,
            endpoints: started.addresses,
            tailscale: started.tailscale,
            stop: started.stop,
            task: started.task,
        }
    }

    /// Stop accepting, close every open phone connection, and wait until the port is free.
    async fn stop(self) {
        let _ = self.stop.stop();
        if let Err(err) = self.task.await {
            tracing::warn!(%err, "the phone listener task ended badly");
        }
    }
}

/// Change the addresses a new pairing code carries, keeping the listener.
async fn retarget(service: &Service, mut running: Running, advertise: &[String]) -> Running {
    running.endpoints =
        crate::endpoints::advertised(running.local, advertise, &running.tailscale).await;
    running.endpoints.extend(service.relay.endpoint());
    service.pairing.set_endpoint(crate::pairing::Endpoint {
        fingerprint: running.fingerprint.clone(),
        endpoints: running.endpoints.clone(),
        listen: running.local.to_string(),
    });
    running
}
