//! The helper's main loop: commands from stdin, messages to stdout.

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use super::frames::{self, Device, Show, Signal};
use super::hid::{Finger, Hid};
use super::objc;
use super::tree;
use crate::wire;

/// How long after the last wheel event a scroll is over.
const SCROLL_REST: Duration = Duration::from_millis(120);

/// Writes messages for `otd`, from any thread.
#[derive(Clone)]
pub(super) struct Out(Arc<Mutex<std::io::Stdout>>);

impl Out {
    pub(super) fn send(&self, kind: u8, parts: &[&[u8]]) {
        let message = wire::message(kind, parts);
        let mut to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if to.write_all(&message).and_then(|()| to.flush()).is_err() {
            // `otd` has gone.
            std::process::exit(0);
        }
    }

    fn fail(&self, why: &str) -> ! {
        self.send(wire::FATAL, &[why.as_bytes()]);
        std::process::exit(1);
    }
}

pub(super) fn run(udid: &str) {
    let out = Out(Arc::new(Mutex::new(std::io::stdout())));
    let developer_dir = std::env::var_os("DEVELOPER_DIR").map_or_else(
        || PathBuf::from("/Applications/Xcode.app/Contents/Developer"),
        PathBuf::from,
    );
    let connected = objc::guarded(|| {
        objc::load(&developer_dir)?;
        let device = objc::device(&developer_dir, udid)?;
        let hid = Hid::new(&device, udid, &developer_dir)?;
        Ok((Device(device.clone()), Device(device), hid))
    });
    let (device, inspected, mut hid) = match connected {
        Ok(connected) => connected,
        Err(why) => out.fail(&why),
    };

    let signal = Arc::new(Signal::default());
    std::thread::spawn({
        let (signal, out) = (Arc::clone(&signal), out.clone());
        move || out.fail(&frames::run(&device, &signal, &out))
    });
    let (ask, asked) = mpsc::channel();
    std::thread::spawn({
        let out = out.clone();
        move || tree::run(&inspected, &asked, &out)
    });
    let (lines, commands) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    out.send(wire::READY, &[wire::VERSION.as_bytes()]);

    loop {
        let next = if hid.is_scrolling() {
            commands.recv_timeout(SCROLL_REST)
        } else {
            commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(line) => {
                let (number, command) = line.split_once(' ').unwrap_or((&line, ""));
                if matches!(command, "app" | "tree") {
                    // Answered from its own thread.
                    let _ = ask.send((number.to_owned(), command.to_owned()));
                    continue;
                }
                match objc::guarded(|| obey(command, &mut hid, &signal)) {
                    Ok(()) => out.send(wire::ANSWER, &[number.as_bytes()]),
                    Err(why) => {
                        out.send(wire::ANSWER, &[number.as_bytes(), b" ", why.as_bytes()]);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let lifted = objc::guarded(|| {
                    hid.end_scroll();
                    Ok(())
                });
                if let Err(why) = lifted {
                    out.fail(&why);
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn obey(command: &str, hid: &mut Hid, signal: &Signal) -> Result<(), String> {
    fn number<T: std::str::FromStr>(word: &str) -> Result<T, String> {
        word.parse().map_err(|_| format!("{word:?} is no number"))
    }
    let words: Vec<&str> = command.split(' ').collect();
    match words[..] {
        ["show", width, height, quality] => {
            signal.show(Some(Show {
                width: number(width)?,
                height: number(height)?,
                quality: number(quality)?,
            }));
            Ok(())
        }
        ["hide"] => {
            signal.show(None);
            Ok(())
        }
        ["touch", phase, x, y] => {
            let finger = match phase {
                "down" => Finger::Down,
                "move" => Finger::Move,
                "up" => Finger::Up,
                _ => return Err(format!("unknown touch {phase}")),
            };
            hid.touch(finger, number(x)?, number(y)?)
        }
        ["scroll", x, y, dx, dy] => hid.scroll(number(x)?, number(y)?, number(dx)?, number(dy)?),
        ["key", usage, modifiers] => {
            hid.key(number(usage)?, number(modifiers)?);
            Ok(())
        }
        ["button", name] => hid.button(name),
        ["turn", "left"] => hid.rotate(true),
        ["turn", "right"] => hid.rotate(false),
        ["text", text] => {
            let text = BASE64.decode(text).map_err(|err| err.to_string())?;
            hid.text(&String::from_utf8_lossy(&text))
        }
        _ => Err(format!("unknown command {command:?}")),
    }
}
