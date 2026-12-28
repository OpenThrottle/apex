//! A made-up Simlock gateway for tests and the verification sandbox: what [`super::gateway::Gateway`]
//! asks is answered in memory, and the tools are those of `crate::fake`. It has two iPhones and a Pixel, and
//! gives a token one device at a time, as Simlock does unless its owner allows more.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::gateway::{Body, Call, Reply, Socket, Stream, Transport};
use super::{PoolAddress, PoolToken};
use crate::fake::{AVD_SERIAL, FRAME_EVERY, Fake, IPHONE_PRO, SCREEN, SCREEN_SIZE, SCREENSHOT};
use crate::run::BoxFuture;

/// Never answers.
const NOWHERE: &str = "nowhere.example.com";
/// The one token no gateway takes.
const WRONG_TOKEN: &str = "slk_wrong";

/// The gateways by name, so that one that is connected to again still has its leases.
#[derive(Default)]
pub(crate) struct Gateways(Mutex<HashMap<String, Arc<Gateway>>>);

impl Gateways {
    pub(crate) fn connect(
        &self,
        address: &PoolAddress,
        token: &PoolToken,
        fake: impl FnOnce() -> Fake,
    ) -> Result<Arc<dyn Transport>, String> {
        let mut gateways = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let gateway = gateways
            .entry(address.name().to_owned())
            .or_insert_with(|| {
                Arc::new(Gateway {
                    fake: fake(),
                    unreachable: address.name() == NOWHERE,
                    state: Mutex::default(),
                })
            });
        Ok(Arc::new(Connected {
            gateway: Arc::clone(gateway),
            refused: token.is(WRONG_TOKEN),
        }))
    }
}

#[derive(Default)]
struct State {
    /// The lease that is held, as Simlock writes it.
    lease: Option<Value>,
    /// How many were given so far.
    given: u32,
    /// The files of the lease.
    files: HashMap<String, Vec<u8>>,
}

pub(crate) struct Gateway {
    fake: Fake,
    unreachable: bool,
    state: Mutex<State>,
}

struct Connected {
    gateway: Arc<Gateway>,
    refused: bool,
}

fn reply(status: u16, body: &Value) -> Reply {
    Reply {
        status,
        body: body.to_string().into_bytes(),
    }
}

fn refusal(status: u16, code: &str, message: &str) -> Reply {
    reply(
        status,
        &json!({"error": {"code": code, "message": message}}),
    )
}

fn unknown_lease() -> Reply {
    refusal(404, "UNKNOWN_LEASE", "No such lease")
}

impl Gateway {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the device of the lease is called on its machine, when `id` is that lease.
    fn held(&self, id: &str) -> Option<&'static str> {
        let state = self.lock();
        let lease = state.lease.as_ref().filter(|lease| lease["id"] == id)?;
        Some(if lease["platform"] == "ios" {
            IPHONE_PRO
        } else {
            AVD_SERIAL
        })
    }

    fn give(&self, asked: &Value) -> Reply {
        let mut state = self.lock();
        if let Some(lease) = &state.lease {
            let message = format!("This token already holds {}", lease["id"]);
            return refusal(409, "REQUESTER_ALREADY_LEASED", &message);
        }
        state.given += 1;
        let ios = asked["platform"] == "ios";
        let mut lease = json!({
            "id": format!("mac-1.lse_{}", state.given),
            "platform": asked["platform"], "device": asked["device"], "os": asked["os"],
            "udid": if ios { IPHONE_PRO } else { AVD_SERIAL }, "deviceId": "dev_1",
            "createdAt": "2026-12-27T09:00:00.000Z", "expiresAt": "2026-12-27T09:15:00.000Z",
            "ttlMs": 900_000, "dataPlane": null,
        });
        if !ios {
            lease["address"] = AVD_SERIAL.into();
        }
        state.lease = Some(lease);
        self.fake.note(
            if ios { IPHONE_PRO } else { AVD_SERIAL },
            &format!("lease {}", asked["device"].as_str().unwrap_or_default()),
        );
        // Granted when it is asked after.
        let request = json!({"id": "req_1", "state": "booting", "etaSeconds": 9, "createdAt": ""});
        reply(201, &json!({"request": request}))
    }

    fn exec(&self, device: &str, body: &Value) -> Reply {
        let mut args: Vec<&str> = body["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if body["tool"] == "simctl" {
            args.insert(0, "simctl");
        } else {
            args.splice(0..0, ["-s", device]);
        }
        let printed = if let ["simctl", "io", _, "screenshot", _, file] = args[..] {
            let mut state = self.lock();
            state.files.insert(file.to_owned(), SCREENSHOT.to_vec());
            String::new()
        } else {
            self.fake.answer(&args).unwrap_or_default()
        };
        let output = json!({"stream": "stdout", "chunk": printed});
        let exit = json!({"exitCode": 0});
        Reply {
            status: 200,
            body: format!("event: output\ndata: {output}\n\nevent: exit\ndata: {exit}\n\n")
                .into_bytes(),
        }
    }

    fn answer(&self, call: Call) -> Reply {
        let path = call.path.split('?').next().unwrap_or_default();
        let parts: Vec<&str> = path.trim_start_matches("/v1/").split('/').collect();
        let body = match &call.body {
            Body::Json(body) => body.clone(),
            _ => Value::Null,
        };
        match (call.method, &parts[..]) {
            ("GET", ["status"]) => reply(
                200,
                &json!({"workers": [{"id": "mac-1", "capabilities": [
                    {"name": "stream", "state": "available"}, {"name": "input", "state": "available"},
                ]}]}),
            ),
            ("GET", ["catalog"]) => reply(
                200,
                &json!({"platforms": [
                    {"platform": "ios", "models": ["iPhone 17 Pro", "iPhone Air", "iPhone 8"],
                     "runtimes": ["26.4", "18.6"], "modelRuntimes": {"iPhone 17 Pro": ["18.6", "26.4"]},
                     "modelDetails": {"iPhone 8": {"id": "iPhone10,1", "legacy": true}}},
                    {"platform": "android", "models": ["Pixel 9"], "runtimes": ["36", "35"],
                     "modelRuntimes": {}},
                ]}),
            ),
            ("GET", ["leases"]) => {
                let state = self.lock();
                let ids = state.lease.iter().map(|lease| json!({"id": lease["id"]}));
                reply(200, &json!({"leases": ids.collect::<Vec<_>>()}))
            }
            ("POST", ["lease-requests"]) => self.give(&body),
            ("GET", ["lease-requests", id]) => {
                let lease = self.lock().lease.clone();
                let state = if lease.is_some() {
                    "granted"
                } else {
                    "cancelled"
                };
                let request = json!({"id": id, "state": state, "createdAt": "", "lease": lease});
                reply(200, &json!({"request": request}))
            }
            ("DELETE", ["lease-requests", _]) => {
                refusal(409, "REQUEST_NOT_CANCELLABLE", "It was granted")
            }
            (method, ["leases", id, rest @ ..]) => {
                let Some(device) = self.held(id) else {
                    return unknown_lease();
                };
                match (method, rest) {
                    ("GET", []) => {
                        let lease = self.lock().lease.clone();
                        reply(200, &json!({"lease": lease}))
                    }
                    ("DELETE", []) => {
                        let mut state = self.lock();
                        (state.lease, state.files) = (None, HashMap::new());
                        drop(state);
                        self.fake.note(device, "return");
                        reply(202, &json!({"released": true}))
                    }
                    ("POST", ["renew"]) => reply(200, &json!({"leaseId": id, "notices": []})),
                    ("POST", ["exec"]) => self.exec(device, &body),
                    ("PUT", ["files", name, ..]) => {
                        let Body::Bytes(bytes) = call.body else {
                            return refusal(400, "BAD_REQUEST", "No bytes");
                        };
                        let folder = if rest.len() == 3 { " as a folder" } else { "" };
                        self.fake.note(device, &format!("upload {name}{folder}"));
                        self.lock().files.insert((*name).to_owned(), bytes);
                        reply(201, &json!({"name": name}))
                    }
                    ("GET", ["files", name]) => match self.lock().files.get(*name) {
                        Some(bytes) => Reply {
                            status: 200,
                            body: bytes.clone(),
                        },
                        None => refusal(404, "UNKNOWN_FILE", "No such file"),
                    },
                    ("DELETE", ["files", name]) => {
                        self.lock().files.remove(*name);
                        reply(204, &Value::Null)
                    }
                    _ => refusal(404, "NOT_FOUND", "No such route"),
                }
            }
            _ => refusal(404, "NOT_FOUND", "No such route"),
        }
    }
}

/// A message of the screen stream.
fn message(tag: u8, data: &[u8]) -> Vec<u8> {
    crate::wire::message(tag, &[data])
}

impl Connected {
    fn reach(&self) -> Result<(), String> {
        if self.gateway.unreachable {
            return Err("connection refused".to_owned());
        }
        Ok(())
    }
}

/// The lease in a path such as `/v1/leases/<id>/stream`.
fn lease_in(path: &str) -> &str {
    path.split('/').nth(3).unwrap_or_default()
}

impl Transport for Connected {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, String>> {
        Box::pin(async move {
            self.reach()?;
            if self.refused {
                return Ok(refusal(401, "UNAUTHENTICATED", "Unknown token"));
            }
            Ok(self.gateway.answer(call))
        })
    }

    fn stream<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Stream, String>> {
        Box::pin(async move {
            self.reach()?;
            let id = lease_in(path).to_owned();
            let Some(device) = self.gateway.held(&id) else {
                return Ok(Stream::Refused(unknown_lease()));
            };
            let (send, incoming) = mpsc::channel(8);
            let gateway = Arc::clone(&self.gateway);
            tokio::spawn(async move {
                let (width, height) = SCREEN_SIZE;
                let meta = json!({"codec": "mjpeg", "width": width, "height": height, "fps": 40});
                let _ = send
                    .send(Ok(message(0x05, meta.to_string().as_bytes())))
                    .await;
                let mut ticks = tokio::time::interval(FRAME_EVERY);
                gateway.fake.note(device, "stream");
                loop {
                    ticks.tick().await;
                    let held = gateway.held(&id).is_some();
                    let next = if held {
                        message(0x03, SCREEN)
                    } else {
                        message(0x07, br#"{"reason":"explicit"}"#)
                    };
                    if send.send(Ok(next)).await.is_err() || !held {
                        break;
                    }
                }
                gateway.fake.note(device, "stream closed");
            });
            Ok(Stream::Open(incoming))
        })
    }

    fn socket<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Socket, String>> {
        Box::pin(async move {
            self.reach()?;
            let device = self.gateway.held(lease_in(path));
            let device = device.ok_or("No such lease")?;
            let (send, mut messages) = mpsc::channel::<Vec<u8>>(8);
            let (answers, receive) = mpsc::channel(8);
            let gateway = Arc::clone(&self.gateway);
            tokio::spawn(async move {
                let (width, height) = SCREEN_SIZE;
                let size = json!({"width": width, "height": height, "orientation": "portrait"});
                let size = [&[0x82], size.to_string().as_bytes()].concat();
                let _ = answers.send(Ok(vec![0x83])).await;
                let _ = answers.send(Ok(size)).await;
                while let Some(message) = messages.recv().await {
                    let Some((tag, body)) = message.split_first() else {
                        continue;
                    };
                    let body = String::from_utf8_lossy(body);
                    gateway
                        .fake
                        .note(device, &format!("input {tag:02x} {body}"));
                }
            });
            Ok(Socket { send, receive })
        })
    }
}
