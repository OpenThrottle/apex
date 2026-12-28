//! The calls to a gateway that otd makes, and what they answer. How they travel is a [`Transport`]:
//! HTTPS (`http.rs`), or a made-up pool (`fake.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::run::{BoxFuture, Output};

/// A call that only reads.
pub(super) const READ_LIMIT: Duration = Duration::from_secs(20);
/// How long the gateway may hold back its answer until a request has moved on.
const WAIT: Duration = Duration::from_secs(30);
/// A lease is asked for with this, so that the pool's owner sees who holds a device.
const LABEL: &str = "OpenThrottle";

/// Bytes of a stream, or the messages of a socket. An error is the last thing in it.
pub(crate) type Incoming = mpsc::Receiver<Result<Vec<u8>, String>>;

/// One request, without the token.
pub(crate) struct Call {
    pub(crate) method: &'static str,
    /// From the root of the gateway, with its query.
    pub(crate) path: String,
    pub(crate) body: Body,
    pub(crate) limit: Duration,
}

pub(crate) enum Body {
    None,
    Json(Value),
    Bytes(Vec<u8>),
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// An answer that goes on.
pub(crate) enum Stream {
    Open(Incoming),
    Refused(Reply),
}

/// A WebSocket. Dropping it closes it.
pub(crate) struct Socket {
    pub(crate) send: mpsc::Sender<Vec<u8>>,
    pub(crate) receive: Incoming,
}

/// Carries requests to one gateway with one token. An error is why it was not reached.
pub(crate) trait Transport: Send + Sync {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, String>>;
    fn stream<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Stream, String>>;
    fn socket<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Socket, String>>;
}

/// Why a call did not do what it was to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    /// Simlock's name for it; empty when the gateway was not reached.
    pub(crate) code: String,
    pub(crate) message: String,
}

impl Fault {
    fn unreached(message: String) -> Self {
        Self {
            code: String::new(),
            message,
        }
    }

    /// From an answer that is no success.
    fn of(reply: &Reply) -> Self {
        #[derive(Deserialize)]
        struct Wrapped {
            error: Said,
        }
        if let Ok(Wrapped { error }) = serde_json::from_slice(&reply.body) {
            return error.into();
        }
        let message = match reply.status {
            401 | 403 => "it does not accept the agent token".to_owned(),
            404 => "it is no Simlock gateway, or an old one".to_owned(),
            status => format!("it answered with status {status}"),
        };
        Self {
            code: reply.status.to_string(),
            message,
        }
    }

    /// The lease is over, or was never this token's.
    pub(crate) fn is_lease_gone(&self) -> bool {
        matches!(self.code.as_str(), "UNKNOWN_LEASE" | "EXEC_LEASE_ENDED")
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message.trim_end_matches('.'))
    }
}

impl From<Fault> for std::io::Error {
    fn from(fault: Fault) -> Self {
        Self::other(fault.to_string())
    }
}

/// An error as Simlock says it.
#[derive(Clone, Debug, Default, Deserialize)]
struct Said {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

impl From<Said> for Fault {
    fn from(said: Said) -> Self {
        let Said { code, message } = said;
        let message = if message.is_empty() {
            code.clone()
        } else {
            message
        };
        Self { code, message }
    }
}

#[derive(Deserialize)]
pub(super) struct Catalog {
    pub(super) platforms: Vec<Platform>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Platform {
    pub(super) platform: String,
    #[serde(default)]
    pub(super) models: Vec<String>,
    #[serde(default)]
    pub(super) runtimes: Vec<String>,
    /// The versions a model runs, when it does not run them all.
    #[serde(default)]
    pub(super) model_runtimes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) model_details: BTreeMap<String, ModelDetails>,
    /// Versions that need a tag of the pool's owner to be asked for.
    #[serde(default)]
    pub(super) tag_only_runtimes: BTreeMap<String, Vec<String>>,
    /// Only `false` when it has phones alone.
    pub(super) virtual_devices: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct ModelDetails {
    pub(super) legacy: bool,
}

#[derive(Deserialize)]
pub(super) struct Status {
    #[serde(default)]
    pub(super) capabilities: Vec<Capability>,
    #[serde(default)]
    pub(super) workers: Vec<Worker>,
}

#[derive(Deserialize)]
pub(super) struct Worker {
    #[serde(default)]
    pub(super) capabilities: Vec<Capability>,
}

#[derive(Deserialize)]
pub(super) struct Capability {
    pub(super) name: String,
    pub(super) state: String,
}

/// A device that is leased.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Lease {
    pub(crate) id: String,
    pub(crate) platform: String,
    /// The model.
    pub(crate) device: String,
    pub(crate) os: String,
    pub(crate) udid: String,
    /// What `adb -s` takes.
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) ttl_ms: u64,
}

impl Lease {
    pub(crate) fn is_ios(&self) -> bool {
        self.platform == "ios"
    }
}

/// How a request for a device stands.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct Request {
    pub(super) id: String,
    pub(super) state: String,
    pub(super) lease: Option<Lease>,
    error: Option<Said>,
}

impl Request {
    /// What it ended in; none while it goes on.
    pub(super) fn outcome(self) -> Option<Result<Lease, Fault>> {
        let failed = |said: Option<Said>, or: &str| {
            Err(said.map_or_else(|| Fault::unreached(or.to_owned()), Fault::from))
        };
        match (self.state.as_str(), self.lease) {
            ("granted", Some(lease)) => Some(Ok(lease)),
            ("granted" | "failed", _) => Some(failed(self.error, "the pool gave no device")),
            ("cancelled", _) => Some(failed(self.error, "the request was cancelled")),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Requested {
    request: Request,
}

/// An id of the gateway's, which goes into a path as it is.
fn safe(id: &str) -> Result<&str, Fault> {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if id.is_empty() || id.starts_with('.') || !id.chars().all(fits) {
        return Err(Fault::unreached("it answered with a strange id".to_owned()));
    }
    Ok(id)
}

/// One gateway, spoken to with one token. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Gateway(Arc<dyn Transport>);

impl Gateway {
    pub(crate) fn new(transport: Arc<dyn Transport>) -> Self {
        Self(transport)
    }

    async fn call(
        &self,
        method: &'static str,
        path: String,
        body: Body,
        limit: Duration,
    ) -> Result<Vec<u8>, Fault> {
        let call = Call {
            method,
            path,
            body,
            limit,
        };
        let reply = self.0.call(call).await.map_err(Fault::unreached)?;
        if (200..300).contains(&reply.status) {
            Ok(reply.body)
        } else {
            Err(Fault::of(&reply))
        }
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: String,
        body: Body,
        limit: Duration,
    ) -> Result<T, Fault> {
        let body = self.call(method, path, body, limit).await?;
        serde_json::from_slice(&body)
            .map_err(|err| Fault::unreached(format!("its answer could not be read: {err}")))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Fault> {
        self.json("GET", path.to_owned(), Body::None, READ_LIMIT)
            .await
    }

    pub(super) async fn status(&self) -> Result<Status, Fault> {
        self.get("/v1/status").await
    }

    pub(super) async fn catalog(&self) -> Result<Catalog, Fault> {
        self.get("/v1/catalog").await
    }

    /// The ids of the leases this token holds.
    pub(super) async fn lease_ids(&self) -> Result<Vec<String>, Fault> {
        #[derive(Deserialize)]
        struct Leases {
            leases: Vec<Id>,
        }
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        let Leases { leases } = self.get("/v1/leases").await?;
        Ok(leases.into_iter().map(|lease| lease.id).collect())
    }

    pub(super) async fn lease(&self, id: &str) -> Result<Lease, Fault> {
        #[derive(Deserialize)]
        struct One {
            lease: Lease,
        }
        let One { lease } = self.get(&format!("/v1/leases/{}", safe(id)?)).await?;
        Ok(lease)
    }

    /// Ask for a device. The lease comes with [`Self::follow`].
    pub(super) async fn request(
        &self,
        platform: &str,
        model: &str,
        os: &str,
    ) -> Result<Request, Fault> {
        let body = json!({"platform": platform, "device": model, "os": os, "label": LABEL});
        let path = "/v1/lease-requests".to_owned();
        // It answers once the pool has decided whether it can make one.
        let limit = Duration::from_secs(50);
        let asked: Requested = self.json("POST", path, Body::Json(body), limit).await?;
        Ok(asked.request)
    }

    /// The request, once it has moved on or a while has passed.
    pub(super) async fn follow(&self, id: &str) -> Result<Request, Fault> {
        let path = format!("/v1/lease-requests/{}?wait={}", safe(id)?, WAIT.as_secs());
        let asked: Requested = self
            .json("GET", path, Body::None, WAIT + READ_LIMIT)
            .await?;
        Ok(asked.request)
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<(), Fault> {
        let path = format!("/v1/lease-requests/{}", safe(id)?);
        let cancelled = self.call("DELETE", path, Body::None, READ_LIMIT).await;
        cancelled.map(|_| ())
    }

    pub(super) async fn renew(&self, id: &str) -> Result<(), Fault> {
        let path = format!("/v1/leases/{}/renew", safe(id)?);
        let renewed = self.call("POST", path, Body::Json(json!({})), READ_LIMIT);
        renewed.await.map(|_| ())
    }

    /// Give a device back. The pool wipes it.
    pub(super) async fn release(&self, id: &str) -> Result<(), Fault> {
        let path = format!("/v1/leases/{}", safe(id)?);
        let released = self.call("DELETE", path, Body::None, Duration::from_secs(50));
        released.await.map(|_| ())
    }

    /// Run `simctl` or `adb` on the machine of the lease's device.
    pub(super) async fn exec(
        &self,
        id: &str,
        tool: &str,
        args: &[String],
        stdin: Option<&str>,
        limit: Duration,
    ) -> Result<Output, Fault> {
        let mut body = json!({"tool": tool, "args": args});
        if let Some(stdin) = stdin {
            body["stdin"] = stdin.into();
        }
        let path = format!("/v1/leases/{}/exec", safe(id)?);
        let events = self.call("POST", path, Body::Json(body), limit).await?;
        ran(&String::from_utf8_lossy(&events))
    }

    fn file(id: &str, name: &str) -> Result<String, Fault> {
        Ok(format!("/v1/leases/{}/files/{}", safe(id)?, safe(name)?))
    }

    /// Put a file into the lease's folder, where the tools run.
    pub(super) async fn put(&self, id: &str, name: &str, bytes: Vec<u8>) -> Result<(), Fault> {
        let path = Self::file(id, name)?;
        let put = self.call("PUT", path, Body::Bytes(bytes), UPLOAD_LIMIT);
        put.await.map(|_| ())
    }

    /// The same for a folder, as a tar of what is in it.
    pub(super) async fn put_folder(&self, id: &str, name: &str, tar: Vec<u8>) -> Result<(), Fault> {
        let path = Self::file(id, name)? + "/folder";
        let put = self.call("PUT", path, Body::Bytes(tar), UPLOAD_LIMIT);
        put.await.map(|_| ())
    }

    pub(super) async fn fetch(&self, id: &str, name: &str) -> Result<Vec<u8>, Fault> {
        let path = Self::file(id, name)?;
        self.call("GET", path, Body::None, UPLOAD_LIMIT).await
    }

    pub(super) async fn delete(&self, id: &str, name: &str) -> Result<(), Fault> {
        let path = Self::file(id, name)?;
        let deleted = self.call("DELETE", path, Body::None, READ_LIMIT).await;
        deleted.map(|_| ())
    }

    /// The device's screen, as `picture.rs` reads it.
    pub(super) async fn screen(&self, id: &str) -> Result<Incoming, Fault> {
        let path = format!("/v1/leases/{}/stream", safe(id)?);
        match self.0.stream(&path).await.map_err(Fault::unreached)? {
            Stream::Open(incoming) => Ok(incoming),
            Stream::Refused(reply) => Err(Fault::of(&reply)),
        }
    }

    pub(super) async fn input(&self, id: &str) -> Result<Socket, Fault> {
        let path = format!("/v1/leases/{}/input", safe(id)?);
        self.0.socket(&path).await.map_err(Fault::unreached)
    }
}

/// A large app over a slow line.
const UPLOAD_LIMIT: Duration = Duration::from_secs(600);

/// What a command did, from the server-sent events that tell of it.
fn ran(events: &str) -> Result<Output, Fault> {
    #[derive(Deserialize)]
    struct Chunk {
        stream: String,
        chunk: String,
        encoding: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Exit {
        exit_code: i32,
    }
    #[derive(Deserialize)]
    struct Failed {
        error: Said,
    }
    let strange = |err: serde_json::Error| {
        Fault::unreached(format!("what the command printed could not be read: {err}"))
    };
    let mut output = Output::default();
    let mut event = "";
    for line in events.lines() {
        if let Some(name) = line.strip_prefix("event:") {
            event = name.trim();
        }
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        match event {
            "output" => {
                let chunk: Chunk = serde_json::from_str(data).map_err(strange)?;
                let text = match chunk.encoding.as_deref() {
                    Some("base64") => {
                        let bytes = BASE64.decode(&chunk.chunk).unwrap_or_default();
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                    _ => chunk.chunk,
                };
                if chunk.stream == "stderr" {
                    output.stderr += &text;
                } else {
                    output.stdout += &text;
                }
            }
            "exit" => {
                let Exit { exit_code } = serde_json::from_str(data).map_err(strange)?;
                output.success = exit_code == 0;
                output.code = Some(exit_code);
                return Ok(output);
            }
            "error" => {
                let Failed { error } = serde_json::from_str(data).map_err(strange)?;
                return Err(error.into());
            }
            _ => {}
        }
    }
    Err(Fault::unreached(
        "the connection ended before the command did".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_command_printed_is_put_together() {
        let events = ": keepalive\n\nevent: output\ndata: {\"stream\":\"stdout\",\"chunk\":\"a\\nb\"}\n\n\
            event: output\ndata: {\"stream\":\"stderr\",\"chunk\":\"d2Fybg==\",\"encoding\":\"base64\"}\n\n\
            event: output\ndata: {\"stream\":\"stdout\",\"chunk\":\"c\"}\n\nevent: exit\ndata: {\"exitCode\":3}\n\n";
        let output = ran(events).expect("reads");
        assert_eq!((output.success, output.code), (false, Some(3)));
        assert_eq!(
            (output.stdout.as_str(), output.stderr.as_str()),
            ("a\nbc", "warn")
        );

        let late = "event: error\ndata: {\"error\":{\"code\":\"EXEC_TIMEOUT\",\"message\":\"too long\"}}\n\n";
        assert_eq!(ran(late).expect_err("failed").code, "EXEC_TIMEOUT");
        assert!(ran("event: output\ndata: {\"stream\":\"stdout\",\"chunk\":\"a\"}\n\n").is_err());
    }

    #[test]
    fn an_id_cannot_lead_to_another_path() {
        assert!(safe("mac-1.lse_01ABC").is_ok());
        for id in ["", "..", "a/b", "a?b", "a%2Fb", "a b"] {
            assert!(safe(id).is_err(), "{id:?}");
        }
    }
}
