//! A device's screen: its frames for whoever watches, and input back.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncRead, AsyncWriteExt as _};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::device::{DeviceKind, HostDevice};
use crate::host::Error;
use crate::input::{self, Input, TouchPhase};
use crate::run::{Connection, Started, last_lines};
use crate::wire::{self, Message};

/// JPEG quality of a frame, as measured in docs/devices.md.
const FRAME_QUALITY: u32 = 60;
/// How many frames are kept for a slow viewer, which skips to the newest anyway.
const FRAME_BACKLOG: usize = 4;
/// The longest side a viewer gets, whatever it asks for.
const LONGEST_SIDE: u32 = 4096;
/// A helper loads its frameworks, or starts a Java runtime on the device.
const READY_LIMIT: Duration = Duration::from_secs(30);
/// Input is done within milliseconds; text that has to be pasted takes a second or two.
const INPUT_LIMIT: Duration = Duration::from_secs(20);
/// How long a tap holds its finger down.
const TAP: Duration = Duration::from_millis(50);

/// The largest frame a viewer wants, in pixels. Frames keep the shape of the screen, fit within this
/// and are never larger than the screen itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
}

impl FrameSize {
    fn valid(self) -> Self {
        Self {
            width: self.width.clamp(1, LONGEST_SIDE),
            height: self.height.clamp(1, LONGEST_SIDE),
        }
    }
}

/// One picture of the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Base64 JPEG.
    pub data: Arc<str>,
    /// The picture's size in pixels. Its shape changes when the device is turned or folded.
    pub width: u32,
    pub height: u32,
    /// When it reached this machine, in seconds since 1970.
    pub timestamp: f64,
}

/// What the viewers and the helper's messages change.
#[derive(Debug)]
struct State {
    /// None once the screen is closed, which ends every viewer's stream.
    frames: Option<broadcast::Sender<Frame>>,
    /// The newest frame while anyone watches. An unchanged screen sends none, so a viewer that joins
    /// starts with it.
    last: Option<Frame>,
    /// By viewer id.
    viewers: BTreeMap<u64, FrameSize>,
    next_viewer: u64,
    /// The size the helper was told to show.
    shown: Option<FrameSize>,
    next_command: u64,
    /// The commands the helper has not answered.
    waiting: HashMap<u64, oneshot::Sender<Result<String, String>>>,
    /// Why the helper ended.
    ended: Option<String>,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    /// Lines for the helper.
    lines: mpsc::UnboundedSender<String>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue a command and return its number.
    fn queue(&self, state: &mut State, command: &str) -> u64 {
        state.next_command += 1;
        let number = state.next_command;
        // A closed helper is noticed by its reader.
        let _ = self.lines.send(format!("{number} {command}\n"));
        number
    }

    /// Tell the helper to show what the viewers call for: the largest size, or nothing.
    fn sync(&self, state: &mut State) {
        let wanted = state.viewers.values().copied().reduce(|a, b| FrameSize {
            width: a.width.max(b.width),
            height: a.height.max(b.height),
        });
        if wanted == state.shown {
            return;
        }
        state.shown = wanted;
        match wanted {
            Some(FrameSize { width, height }) => {
                self.queue(state, &format!("show {width} {height} {FRAME_QUALITY}"));
            }
            None => {
                // The screen goes on changing unseen.
                state.last = None;
                self.queue(state, "hide");
            }
        }
    }

    fn take(&self, message: Message) {
        let mut state = self.lock();
        match message {
            Message::Frame {
                width,
                height,
                jpeg,
            } => {
                // One that was under way when the last viewer left.
                if state.viewers.is_empty() {
                    return;
                }
                let frame = Frame {
                    data: BASE64.encode(jpeg).into(),
                    width,
                    height,
                    timestamp: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0.0, |since| since.as_secs_f64()),
                };
                state.last = Some(frame.clone());
                if let Some(frames) = &state.frames {
                    let _ = frames.send(frame);
                }
            }
            Message::Answer(number, said) => {
                if let Some(waiting) = state.waiting.remove(&number) {
                    let _ = waiting.send(said.map(|()| String::new()));
                }
            }
            Message::Data(number, said) => {
                if let Some(waiting) = state.waiting.remove(&number) {
                    let _ = waiting.send(Ok(said));
                }
            }
            Message::Fatal(why) => state.ended = Some(why),
            Message::Ready(_) => {}
        }
    }

    fn close(&self, why: &str) {
        let mut state = self.lock();
        state.ended.get_or_insert_with(|| why.to_owned());
        state.frames = None;
        state.last = None;
        state.waiting.clear();
    }
}

/// A connection to a running device: its frames ([`Screen::watch`]) and input ([`Screen::send`]).
/// [`crate::DeviceHost::open`] makes one. The device sends frames only while someone watches. Closed
/// once the last [`Arc`] to it is dropped, viewers included; the device keeps running.
#[derive(Debug)]
pub struct Screen {
    name: String,
    kind: DeviceKind,
    shared: Arc<Shared>,
    /// Held for one input at a time, so a tap's two halves stay together.
    sending: tokio::sync::Mutex<()>,
    tasks: [AbortHandle; 2],
}

impl Drop for Screen {
    fn drop(&mut self) {
        // Which drops the connection, and with it the helper.
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Screen {
    /// Take over a helper that was just started, once it says it is ready.
    pub(crate) async fn start(
        device: &HostDevice,
        connection: Connection,
    ) -> Result<Arc<Self>, Error> {
        let Connection {
            input: mut to,
            output: mut from,
            mut process,
        } = connection;
        let failed = |why: String| Error::Screen(device.name.clone(), why);
        let ready = tokio::time::timeout(READY_LIMIT, wire::read(&mut *from))
            .await
            .map_err(|_| {
                failed(format!(
                    "its helper was not ready within {} s",
                    READY_LIMIT.as_secs()
                ))
            })?;
        match ready {
            Ok(Some(Message::Ready(version))) if version == wire::VERSION => {}
            Ok(Some(Message::Ready(_))) => {
                return Err(failed(
                    "OpenThrottle was updated: restart otd to use the new version".to_owned(),
                ));
            }
            Ok(Some(Message::Fatal(why))) => return Err(failed(why)),
            Ok(Some(_)) => return Err(failed("its helper did not say it was ready".to_owned())),
            Ok(None) => return Err(failed(last_words(&mut *process).await)),
            Err(err) => return Err(failed(err.to_string())),
        }

        let (lines, mut queued) = mpsc::unbounded_channel::<String>();
        let (frames, _) = broadcast::channel(FRAME_BACKLOG);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                frames: Some(frames),
                last: None,
                viewers: BTreeMap::new(),
                next_viewer: 0,
                shown: None,
                next_command: 0,
                waiting: HashMap::new(),
                ended: None,
            }),
            lines,
        });
        let write = tokio::spawn(async move {
            while let Some(line) = queued.recv().await {
                if to.write_all(line.as_bytes()).await.is_err() || to.flush().await.is_err() {
                    break;
                }
            }
        });
        let read = tokio::spawn(relay(Arc::clone(&shared), from, process));
        Ok(Arc::new(Self {
            name: device.name.clone(),
            kind: device.kind,
            shared,
            sending: tokio::sync::Mutex::new(()),
            tasks: [write.abort_handle(), read.abort_handle()],
        }))
    }

    #[must_use]
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// Whether its helper has ended: the device was shut down or unplugged. Open it again then.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.lock().frames.is_none()
    }

    /// Why it is closed, in words for the user; none while it is open.
    #[must_use]
    pub fn ended(&self) -> Option<String> {
        self.shared.lock().ended.clone()
    }

    /// Why it is closed.
    fn why_closed(&self) -> Error {
        Error::Screen(
            self.name.clone(),
            self.ended().unwrap_or_else(|| "it was closed".to_owned()),
        )
    }

    /// Watch the screen at up to `size`. The first viewer starts the frames, and they stop when the
    /// last one is dropped. With several, everyone gets the size of the largest.
    pub fn watch(self: &Arc<Self>, size: FrameSize) -> Result<Viewer, Error> {
        let mut state = self.shared.lock();
        let Some(frames) = state.frames.as_ref().map(broadcast::Sender::subscribe) else {
            drop(state);
            return Err(self.why_closed());
        };
        state.next_viewer += 1;
        let id = state.next_viewer;
        state.viewers.insert(id, size.valid());
        self.shared.sync(&mut state);
        Ok(Viewer {
            id,
            first: state.last.clone(),
            frames,
            screen: Arc::clone(self),
        })
    }

    /// Do `input` on the device, and wait until the device has it. One input runs at a time, in the
    /// order of the calls.
    pub async fn send(&self, input: &Input) -> Result<(), Error> {
        let command = input::command(self.kind, input)?;
        let _sending = self.sending.lock().await;
        self.run(&command).await?;
        if let Input::Tap { x, y } = *input {
            tokio::time::sleep(TAP).await;
            self.run(&input::touch(TouchPhase::Up, x, y)).await?;
        }
        Ok(())
    }

    /// Ask the helper something and return its answer. It does not wait for input that is under way.
    pub(crate) async fn ask(&self, command: &str) -> Result<String, Error> {
        self.run(command).await.map_err(|err| match err {
            Error::Input(name, why) => Error::Inspect(name, why),
            other => other,
        })
    }

    async fn run(&self, command: &str) -> Result<String, Error> {
        let (answer, answered) = oneshot::channel();
        let number = {
            let mut state = self.shared.lock();
            if state.frames.is_none() {
                drop(state);
                return Err(self.why_closed());
            }
            let number = self.shared.queue(&mut state, command);
            state.waiting.insert(number, answer);
            number
        };
        match tokio::time::timeout(INPUT_LIMIT, answered).await {
            Ok(Ok(said)) => said.map_err(|why| Error::Input(self.name.clone(), why)),
            Ok(Err(_)) => Err(self.why_closed()),
            Err(_) => {
                self.shared.lock().waiting.remove(&number);
                Err(Error::Input(
                    self.name.clone(),
                    format!("no answer within {} s", INPUT_LIMIT.as_secs()),
                ))
            }
        }
    }
}

/// Take in the helper's messages until it ends.
async fn relay(
    shared: Arc<Shared>,
    mut from: Box<dyn AsyncRead + Send + Unpin>,
    mut process: Box<dyn Started>,
) {
    let why = loop {
        match wire::read(&mut *from).await {
            Ok(Some(message)) => shared.take(message),
            Ok(None) => break last_words(&mut *process).await,
            Err(err) => break err.to_string(),
        }
    };
    shared.close(&why);
}

/// Why a helper that closed its output did so: the end of what it printed.
async fn last_words(process: &mut dyn Started) -> String {
    for _ in 0..20 {
        if let Some(log) = process.exited() {
            let said = last_lines(&log, 3);
            if !said.is_empty() {
                return said;
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    "the connection to it ended".to_owned()
}

/// Someone watching a [`Screen`], for as long as it is held.
#[derive(Debug)]
pub struct Viewer {
    id: u64,
    /// The frame that was newest when it joined.
    first: Option<Frame>,
    frames: broadcast::Receiver<Frame>,
    screen: Arc<Screen>,
}

impl Viewer {
    /// The newest frame this viewer has not had, or the next one there is; none once the screen is
    /// closed. An unchanged screen has no next frame.
    pub async fn frame(&mut self) -> Option<Frame> {
        use broadcast::error::{RecvError, TryRecvError};
        let mut newest = self.first.take();
        loop {
            // What waits is older than its last frame, which is all a viewer wants.
            loop {
                match self.frames.try_recv() {
                    Ok(frame) => newest = Some(frame),
                    Err(TryRecvError::Lagged(_)) => {}
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            if newest.is_some() {
                return newest;
            }
            match self.frames.recv().await {
                Ok(frame) => newest = Some(frame),
                Err(RecvError::Closed) => return None,
                Err(RecvError::Lagged(_)) => {}
            }
        }
    }

    /// Ask for another size from now on.
    pub fn resize(&mut self, size: FrameSize) {
        let mut state = self.screen.shared.lock();
        state.viewers.insert(self.id, size.valid());
        self.screen.shared.sync(&mut state);
    }

    #[must_use]
    pub fn screen(&self) -> &Arc<Screen> {
        &self.screen
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let mut state = self.screen.shared.lock();
        state.viewers.remove(&self.id);
        self.screen.shared.sync(&mut state);
    }
}

#[cfg(test)]
mod tests;
