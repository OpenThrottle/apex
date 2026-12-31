//! Watching for the shortcut: one thread while SnapShots are on, none while they are off.
//!
//! A chord is the system's to notice, and the thread sleeps. A pair of modifiers no system call
//! reports, so the thread looks at the keyboard every [`TICK`]. A shortcut takes over only once it
//! works: one that is refused leaves the one before it watched.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ot_app_core::snap_shot::{SnapShotChord, SnapShotModifier, SnapShotShortcut, SnapShotSink};

use crate::Chords;
use crate::pair::{Cooldown, Held, Pair};

/// The time between two looks at the keyboard: shorter than a press of two keys.
const TICK: Duration = Duration::from_millis(50);

const NO_CHORDS: &str = "Only a pair of modifier keys works here.";
const NOT_STARTED: &str = "The shortcut could not be watched. Turn SnapShots off and on again.";

/// The system's keyboard.
pub(crate) trait Keyboard: Send + Sync + 'static {
    /// Which keys of `modifier` are down, and how many keys were typed so far.
    fn look(&self, modifier: SnapShotModifier) -> Held;
    /// Sleep for `time`, and no longer though the app is in the background.
    fn tick(&self, time: Duration);
}

enum Command {
    Watch(SnapShotShortcut, SnapShotSink),
    Pause,
}

pub(crate) struct Watcher {
    tools: Arc<Tools>,
    running: Mutex<Running>,
}

/// What the thread works with.
struct Tools {
    keyboard: Box<dyn Keyboard>,
    chords: Option<Arc<dyn Chords>>,
    cooldown: Arc<Mutex<Cooldown>>,
}

#[derive(Default)]
struct Running {
    /// To the thread, which ends once this is dropped.
    commands: Option<Sender<Command>>,
    /// The newest thread, for the next to wait for: it may still be giving its chord back.
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub(crate) fn new(keyboard: impl Keyboard, chords: Option<Arc<dyn Chords>>) -> Self {
        Self {
            tools: Arc::new(Tools {
                keyboard: Box::new(keyboard),
                chords,
                cooldown: Arc::default(),
            }),
            running: Mutex::default(),
        }
    }

    pub(crate) fn watch(&self, shortcut: SnapShotShortcut, sink: SnapShotSink) {
        let mut running = lock(&self.running);
        let command = Command::Watch(shortcut, sink);
        let command = match &running.commands {
            Some(commands) => match commands.send(command) {
                Ok(()) => return,
                Err(mpsc::SendError(command)) => command,
            },
            None => command,
        };
        let Command::Watch(shortcut, sink) = &command else {
            return;
        };
        let (shortcut, sink) = (shortcut.clone(), sink.clone());
        let (commands, queue) = mpsc::channel();
        // Its queue is still in hand, so this cannot fail.
        let _ = commands.send(command);
        let tools = Arc::clone(&self.tools);
        let before = running.thread.take();
        let thread = thread::Builder::new()
            .name("snap-shot-keys".to_owned())
            .spawn(move || {
                if let Some(before) = before {
                    let _ = before.join();
                }
                tools.run(&queue);
            });
        match thread {
            Ok(thread) => {
                *running = Running {
                    commands: Some(commands),
                    thread: Some(thread),
                };
            }
            Err(_) => sink.watch_failed(shortcut, None, NOT_STARTED.to_owned()),
        }
    }

    /// Listen to nothing until the next `watch`, which falls back to the shortcut paused here.
    pub(crate) fn pause(&self) {
        if let Some(commands) = &lock(&self.running).commands {
            let _ = commands.send(Command::Pause);
        }
    }

    pub(crate) fn stop(&self) {
        lock(&self.running).commands = None;
    }
}

/// A shortcut being watched.
enum Live {
    Pair(SnapShotModifier, Pair, SnapShotSink),
    Chord(SnapShotChord),
}

impl Tools {
    fn run(&self, commands: &Receiver<Command>) {
        let mut live: Option<Live> = None;
        // What `live` watches, or did before a pause.
        let mut works: Option<SnapShotShortcut> = None;
        loop {
            let command = if let Some(Live::Pair(modifier, pair, sink)) = &mut live {
                self.keyboard.tick(TICK);
                match commands.try_recv() {
                    Ok(command) => command,
                    Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => {
                        if pair.look(self.keyboard.look(*modifier)) {
                            press(&self.cooldown, sink);
                        }
                        continue;
                    }
                }
            } else {
                match commands.recv() {
                    Ok(command) => command,
                    Err(mpsc::RecvError) => break,
                }
            };
            match command {
                Command::Pause => self.end(live.take()),
                Command::Watch(shortcut, _)
                    if live.is_some() && works.as_ref() == Some(&shortcut) => {}
                Command::Watch(shortcut, sink) => match self.begin(&shortcut, &sink) {
                    Ok(begun) => {
                        self.end(live.replace(begun));
                        works = Some(shortcut);
                    }
                    Err(why) => {
                        // After a pause the one before has to start again.
                        if live.is_none() {
                            live = works
                                .as_ref()
                                .filter(|works| **works != shortcut)
                                .and_then(|works| self.begin(works, &sink).ok());
                        }
                        if live.is_none() {
                            works = None;
                        }
                        sink.watch_failed(shortcut, works.clone(), why);
                    }
                },
            }
        }
        self.end(live);
    }

    fn begin(&self, shortcut: &SnapShotShortcut, sink: &SnapShotSink) -> Result<Live, String> {
        match shortcut {
            SnapShotShortcut::Pair(modifier) => {
                Ok(Live::Pair(*modifier, Pair::default(), sink.clone()))
            }
            SnapShotShortcut::Chord(chord) => {
                let chords = self.chords.as_ref().ok_or(NO_CHORDS)?;
                let (cooldown, sink) = (Arc::clone(&self.cooldown), sink.clone());
                chords.register(chord, Box::new(move || press(&cooldown, &sink)))?;
                Ok(Live::Chord(chord.clone()))
            }
        }
    }

    fn end(&self, live: Option<Live>) {
        if let (Some(Live::Chord(chord)), Some(chords)) = (live, &self.chords) {
            chords.unregister(&chord);
        }
    }
}

fn press(cooldown: &Mutex<Cooldown>, sink: &SnapShotSink) {
    if lock(cooldown).allows(Instant::now()) {
        sink.pressed();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) mod tests;
