//! A leased device's screen and input, as if by one of otd's own helpers: this end speaks the protocol of
//! `wire.rs`, the other Simlock's stream (`picture.rs`) and the messages of its input socket, which
//! are those of serve-sim: a tag and JSON.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};

use super::gateway::{Gateway, Lease, READ_LIMIT, Socket};
use super::picture::{Jpeg, Pictures, Show};
use crate::controls::android::complaint;
use crate::input::us_key;
use crate::run::{Connection, Started};
use crate::wire;

const TOUCH: u8 = 0x03;
const BUTTON: u8 = 0x04;
const KEY: u8 = 0x06;
const TURN: u8 = 0x07;
const SCROLL: u8 = 0x0B;
const CONFIG: u8 = 0x82;

/// The USB HID usage of the left Control key; Shift, Option and Command follow.
const CONTROL: u32 = 0xE0;
const SHIFT: u32 = 1 << 1;
const COMMAND: u32 = 1 << 3;
/// The ways up a simulator can be, each a quarter turn to the left of the one before.
const TURNS: [&str; 4] = [
    "portrait",
    "landscape_left",
    "portrait_upside_down",
    "landscape_right",
];
/// How often a stream that broke off is opened again before it is given up.
const RETRIES: u32 = 3;

/// Ends the task that is the helper.
struct Bridge {
    task: tokio::task::AbortHandle,
}

impl Started for Bridge {
    fn exited(&mut self) -> Option<String> {
        self.task.is_finished().then(String::new)
    }

    fn stop(&mut self) {
        self.task.abort();
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn connect(gateway: Gateway, lease: Lease) -> Connection {
    let (input, commands) = tokio::io::duplex(64 * 1024);
    let (output, messages) = tokio::io::duplex(1024 * 1024);
    let helper = Helper {
        gateway,
        lease,
        socket: None,
        turned: 0,
        refused: Arc::default(),
    };
    let task = tokio::spawn(async move {
        // An error is the other end hanging up.
        let _ = helper.serve(commands, messages).await;
    });
    Connection {
        input: Box::new(input),
        output: Box::new(output),
        process: Box::new(Bridge {
            task: task.abort_handle(),
        }),
    }
}

struct Helper {
    gateway: Gateway,
    lease: Lease,
    socket: Option<Socket>,
    /// How far a simulator was turned from here: an index of [`TURNS`].
    turned: usize,
    /// Why input is not taken, once the pool has said so.
    refused: Arc<Mutex<Option<String>>>,
}

/// Until there is something new; never when nothing is shown.
async fn newest(pictures: &mut Option<Pictures>) -> Result<Jpeg, String> {
    let Some(pictures) = pictures else {
        return std::future::pending().await;
    };
    loop {
        if pictures.newest.changed().await.is_err() {
            return Err("its pictures could not be drawn".to_owned());
        }
        let newest = pictures.newest.borrow_and_update().clone();
        if let Some(newest) = newest {
            return newest;
        }
    }
}

impl Helper {
    async fn serve(
        mut self,
        commands: DuplexStream,
        mut messages: DuplexStream,
    ) -> std::io::Result<()> {
        let ready = wire::message(wire::READY, &[wire::VERSION.as_bytes()]);
        messages.write_all(&ready).await?;
        let mut lines = BufReader::new(commands).lines();
        let mut pictures: Option<Pictures> = None;
        let mut shown: Option<Show> = None;
        let mut broken = 0;
        loop {
            tokio::select! {
                line = lines.next_line() => {
                    let Some(line) = line? else { return Ok(()) };
                    let (number, command) = line.split_once(' ').unwrap_or((&line, ""));
                    let words: Vec<&str> = command.split(' ').collect();
                    let said = match words[..] {
                        ["show", width, height, quality] => {
                            let show = Show {
                                width: width.parse().unwrap_or(1),
                                height: height.parse().unwrap_or(1),
                                quality: quality.parse().unwrap_or(60),
                            };
                            shown = Some(show);
                            match &pictures {
                                Some(pictures) => pictures.show(show).await,
                                None => match self.gateway.screen(&self.lease.id).await {
                                    Ok(stream) => pictures = Some(Pictures::start(stream, show)),
                                    Err(why) => return fatal(&mut messages, &why.to_string()).await,
                                },
                            }
                            Ok(())
                        }
                        ["hide"] => {
                            (pictures, shown) = (None, None);
                            Ok(())
                        }
                        _ => self.input(&words).await,
                    };
                    let number = number.as_bytes();
                    let answer = match &said {
                        Ok(()) => wire::message(wire::ANSWER, &[number]),
                        Err(why) => wire::message(wire::ANSWER, &[number, b" ", why.as_bytes()]),
                    };
                    messages.write_all(&answer).await?;
                }
                frame = newest(&mut pictures) => match frame {
                    Ok(Jpeg { width, height, data }) => {
                        broken = 0;
                        let size = [width.to_be_bytes(), height.to_be_bytes()];
                        let frame = wire::message(wire::FRAME, &[&size[0], &size[1], &data]);
                        messages.write_all(&frame).await?;
                    }
                    Err(why) => {
                        // Whether it was the line that broke, or the lease that ended.
                        let held = self.gateway.lease(&self.lease.id).await;
                        let (Some(show), true) = (shown, broken < RETRIES) else {
                            return fatal(&mut messages, &why).await;
                        };
                        if held.is_err_and(|fault| fault.is_lease_gone()) {
                            return fatal(&mut messages, &why).await;
                        }
                        broken += 1;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        match self.gateway.screen(&self.lease.id).await {
                            Ok(stream) => pictures = Some(Pictures::start(stream, show)),
                            Err(_) => return fatal(&mut messages, &why).await,
                        }
                    }
                },
            }
        }
    }

    /// Do one command of `wire.rs`.
    async fn input(&mut self, words: &[&str]) -> Result<(), String> {
        let number = |text: &str| text.parse::<f64>().unwrap_or_default();
        match *words {
            ["touch", phase, x, y] => {
                let phase = match phase {
                    "down" => "begin",
                    "up" => "end",
                    _ => "move",
                };
                let touch = json!({"type": phase, "x": number(x), "y": number(y)});
                self.send(TOUCH, &touch).await
            }
            ["scroll", x, y, dx, dy] => {
                let scroll =
                    json!({"x": number(x), "y": number(y), "dx": number(dx), "dy": number(dy)});
                self.send(SCROLL, &scroll).await
            }
            ["key", code, held] => {
                let (code, held) = (
                    code.parse().unwrap_or_default(),
                    held.parse().unwrap_or_default(),
                );
                if self.lease.is_ios() {
                    self.press(code, held).await
                } else {
                    self.android_key(code, held).await
                }
            }
            ["button", button] => match button {
                "home" => self.button("home").await,
                "recents" => self.button("app_switcher").await,
                "power" => self.button("lock").await,
                _ => Err("Simlock has no volume buttons for simulators".to_owned()),
            },
            ["turn", way] => self.turn(way == "left").await,
            ["text", text] => {
                let text = BASE64.decode(text).unwrap_or_default();
                self.type_text(&String::from_utf8_lossy(&text)).await
            }
            ["app" | "tree"] => {
                Err("Simlock cannot tell what is on a simulator of a pool".to_owned())
            }
            _ => Err("this device does not take that".to_owned()),
        }
    }

    /// The input socket, opened by the first input and again after it was closed.
    async fn socket(&mut self) -> Result<&Socket, String> {
        if self
            .socket
            .as_ref()
            .is_none_or(|open| open.send.is_closed())
        {
            let mut opened = self
                .gateway
                .input(&self.lease.id)
                .await
                .map_err(|why| why.to_string())?;
            // It starts with the screen's size, and says there whether it takes input.
            let first = async {
                while let Some(message) = opened.receive.recv().await {
                    let message = message?;
                    if message.first() == Some(&CONFIG) {
                        return Ok(message);
                    }
                }
                Err("the connection ended".to_owned())
            };
            let first = tokio::time::timeout(READ_LIMIT, first).await;
            let first = first.unwrap_or_else(|_| Err("it did not answer in time".to_owned()))?;
            let refused = Arc::clone(&self.refused);
            let keep = move |why| *refused.lock().unwrap_or_else(PoisonError::into_inner) = why;
            keep(refusal(&first));
            let (closed, receive) = tokio::sync::mpsc::channel(1);
            let mut messages = std::mem::replace(&mut opened.receive, receive);
            tokio::spawn(async move {
                let _closed = closed;
                while let Some(Ok(message)) = messages.recv().await {
                    if message.first() == Some(&CONFIG) {
                        keep(refusal(&message));
                    }
                }
            });
            self.socket = Some(opened);
        }
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(why) = refused.clone() {
            return Err(why);
        }
        drop(refused);
        self.socket
            .as_ref()
            .ok_or_else(|| "it is closed".to_owned())
    }

    async fn send(&mut self, tag: u8, body: &Value) -> Result<(), String> {
        let mut message = vec![tag];
        message.extend_from_slice(body.to_string().as_bytes());
        let sent = self.socket().await?.send.send(message).await;
        sent.map_err(|_| "the connection to the pool ended".to_owned())
    }

    async fn button(&mut self, button: &str) -> Result<(), String> {
        self.send(BUTTON, &json!({"button": button})).await
    }

    /// Press a key by its USB HID usage, with the modifiers `held` has a bit for.
    async fn press(&mut self, usage: u32, held: u32) -> Result<(), String> {
        let modifiers = (0..4).filter(|bit| held & (1 << bit) != 0);
        let modifiers: Vec<u32> = modifiers.map(|bit| CONTROL + bit).collect();
        let down = modifiers.iter().copied().chain([usage]);
        let up = std::iter::once(usage).chain(modifiers.iter().rev().copied());
        let keys = down
            .map(|key| (key, "down"))
            .chain(up.map(|key| (key, "up")));
        for (usage, way) in keys.collect::<Vec<_>>() {
            self.send(KEY, &json!({"type": way, "usage": usage}))
                .await?;
        }
        Ok(())
    }

    /// An Android key or button. What Simlock's input has no name for goes through `adb`.
    async fn android_key(&mut self, code: u32, held: u32) -> Result<(), String> {
        match code {
            3 => return self.button("home").await,
            4 => return self.button("back").await,
            26 => return self.button("lock").await,
            187 => return self.button("app_switcher").await,
            _ => {}
        }
        // The bits of `KeyEvent.META_*_ON`, in the order of the HID usages.
        let bits = [0x1000, 0x01, 0x02, 0x1_0000];
        let held = (0..4).filter(|&bit| held & bits[bit] != 0);
        let held: u32 = held.map(|bit| 1 << bit).sum();
        match android_usage(code) {
            Some(usage) => self.press(usage, held).await,
            None if held == 0 => self.adb(&format!("input keyevent {code}")).await,
            None => Err("Simlock has no such shortcut for Android".to_owned()),
        }
    }

    async fn adb(&self, script: &str) -> Result<(), String> {
        let args = ["shell".to_owned(), script.to_owned()];
        let ran = self
            .gateway
            .exec(&self.lease.id, "adb", &args, None, READ_LIMIT);
        let ran = ran.await.map_err(|why| why.to_string())?;
        if ran.success {
            return Ok(());
        }
        Err(complaint(&ran.stderr).unwrap_or_else(|| "the command failed".to_owned()))
    }

    async fn turn(&mut self, left: bool) -> Result<(), String> {
        let by = if left { 1 } else { 3 };
        if self.lease.is_ios() {
            let turned = (self.turned + by) % TURNS.len();
            self.send(TURN, &json!({"orientation": TURNS[turned]}))
                .await?;
            self.turned = turned;
            return Ok(());
        }
        // As the device server does: from where it is, whether or not it turned by itself.
        self.adb(&format!(
            "r=$(settings get system user_rotation); settings put system accelerometer_rotation 0; \
             settings put system user_rotation $(( (${{r:-0}} + {by}) % 4 ))"
        ))
        .await
    }

    async fn type_text(&mut self, text: &str) -> Result<(), String> {
        let keys: Option<Vec<(u32, bool)>> = text.chars().map(us_key).collect();
        if let Some(keys) = keys {
            for (usage, shift) in keys {
                self.press(usage, if shift { SHIFT } else { 0 }).await?;
            }
            return Ok(());
        }
        if !self.lease.is_ios() {
            return Err(
                "only what is on a US keyboard can be typed on an Android device of a pool"
                    .to_owned(),
            );
        }
        // Put on the simulator's clipboard and pasted.
        let args = ["pbcopy".to_owned(), self.lease.udid.clone()];
        let copy = self
            .gateway
            .exec(&self.lease.id, "simctl", &args, Some(text), READ_LIMIT);
        let copied = copy.await.map_err(|why| why.to_string())?;
        if !copied.success {
            return Err(copied.stderr.trim().to_owned());
        }
        let (paste, _) = us_key('v').unwrap_or_default();
        self.press(paste, COMMAND).await
    }
}

async fn fatal(messages: &mut DuplexStream, why: &str) -> std::io::Result<()> {
    let message = wire::message(wire::FATAL, &[why.as_bytes()]);
    messages.write_all(&message).await
}

/// Why the device takes no input, if its configuration says so.
fn refusal(config: &[u8]) -> Option<String> {
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct Config {
        input_unavailable: bool,
    }
    let config: Config = serde_json::from_slice(config.get(1..)?).unwrap_or_default();
    config
        .input_unavailable
        .then(|| "the pool takes no input for it now".to_owned())
}

/// The USB HID usage of a `KeyEvent.KEYCODE_*` that Simlock knows on Android.
fn android_usage(code: u32) -> Option<u32> {
    Some(match code {
        7 => 0x27,
        8..=16 => 0x1E + code - 8,
        19 => 0x52,
        20 => 0x51,
        21 => 0x50,
        22 => 0x4F,
        29..=54 => 0x04 + code - 29,
        61 => 0x2B,
        62 => 0x2C,
        66 => 0x28,
        67 => 0x2A,
        111 => 0x29,
        _ => return None,
    })
}
