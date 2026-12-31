use std::sync::atomic::{AtomicUsize, Ordering};

use ot_app_core::app;
use ot_app_core::snap_shot::Event;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::*;

/// How long a test waits for the thread.
const PATIENCE: Duration = Duration::from_secs(10);

/// Holds what a test says, and counts the looks at it.
#[derive(Clone, Default)]
pub(crate) struct FakeKeyboard {
    held: Arc<Mutex<Held>>,
    looks: Arc<AtomicUsize>,
}

impl Keyboard for FakeKeyboard {
    fn look(&self, _modifier: SnapShotModifier) -> Held {
        let held = *lock(&self.held);
        self.looks.fetch_add(1, Ordering::SeqCst);
        held
    }
    fn tick(&self, _time: Duration) {
        thread::sleep(Duration::from_millis(1));
    }
}

impl FakeKeyboard {
    fn looks(&self) -> usize {
        self.looks.load(Ordering::SeqCst)
    }

    /// Hold both keys or neither until the thread has seen it.
    fn hold(&self, both: bool) {
        *lock(&self.held) = Held {
            left: both,
            right: both,
            typed: 0,
        };
        let seen = self.looks();
        until("two looks", || self.looks() >= seen + 2);
    }

    /// Both keys up, down and up again.
    fn press(&self) {
        for both in [false, true, false] {
            self.hold(both);
        }
    }
}

type Pressed = Box<dyn Fn() + Send>;

/// Records what is registered, as `+cmd+alt+s` and `-cmd+alt+s`; refuses the chords in `taken`.
#[derive(Default)]
struct FakeChords {
    calls: Mutex<Vec<String>>,
    held: Mutex<Vec<(SnapShotChord, Pressed)>>,
    taken: Mutex<Vec<SnapShotShortcut>>,
}

impl FakeChords {
    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    fn record(&self, sign: char, chord: &SnapShotChord) {
        let chord = SnapShotShortcut::Chord(chord.clone());
        lock(&self.calls).push(format!("{sign}{chord}"));
    }

    fn press(&self) {
        for (_, pressed) in lock(&self.held).iter() {
            pressed();
        }
    }
}

impl Chords for FakeChords {
    fn register(&self, chord: &SnapShotChord, pressed: Pressed) -> Result<(), String> {
        if lock(&self.taken).contains(&SnapShotShortcut::Chord(chord.clone())) {
            return Err("Taken.".to_owned());
        }
        self.record('+', chord);
        lock(&self.held).push((chord.clone(), pressed));
        Ok(())
    }
    fn unregister(&self, chord: &SnapShotChord) {
        self.record('-', chord);
        lock(&self.held).retain(|(held, _)| held != chord);
    }
}

struct Rig {
    keyboard: FakeKeyboard,
    chords: Arc<FakeChords>,
    watcher: Watcher,
    sink: SnapShotSink,
    events: UnboundedReceiver<app::Event>,
}

impl Rig {
    fn new() -> Self {
        let (keyboard, chords) = (FakeKeyboard::default(), Arc::new(FakeChords::default()));
        let (out, events) = unbounded_channel();
        Self {
            watcher: Watcher::new(
                keyboard.clone(),
                Some(Arc::clone(&chords) as Arc<dyn Chords>),
            ),
            keyboard,
            chords,
            sink: SnapShotSink::new(out),
            events,
        }
    }

    fn watch(&self, text: &str) {
        self.watcher.watch(shortcut(text), self.sink.clone());
    }

    fn next(&mut self) -> Event {
        match self.events.blocking_recv() {
            Some(app::Event::SnapShot(event)) => event,
            _ => panic!("the watcher did not report"),
        }
    }

    fn quiet(&mut self) -> bool {
        self.events.try_recv().is_err()
    }

    /// Whether the thread has ended.
    fn ended(&self) -> bool {
        lock(&self.watcher.running)
            .thread
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }
}

fn shortcut(text: &str) -> SnapShotShortcut {
    text.parse().unwrap()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "waited for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

fn refused(text: &str, kept: Option<&str>) -> Event {
    Event::WatchFailed {
        shortcut: shortcut(text),
        kept: kept.map(shortcut),
        message: "Taken.".to_owned(),
    }
}

#[test]
fn a_pair_fires_once_and_stopping_ends_the_thread() {
    let mut rig = Rig::new();
    assert!(rig.ended(), "no thread before it is asked");
    rig.watch("both-shift");
    rig.keyboard.press();
    assert_eq!(rig.next(), Event::Pressed);
    // Within the cooldown.
    rig.keyboard.press();
    assert!(rig.quiet());

    rig.watcher.stop();
    until("the thread's end", || rig.ended());
    let looks = rig.keyboard.looks();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(rig.keyboard.looks(), looks);
    assert!(rig.quiet());
}

#[test]
fn a_chord_is_registered_once_and_given_back_on_stop() {
    let mut rig = Rig::new();
    rig.watch("cmd+alt+s");
    rig.watch("cmd+alt+s");
    until("the chord", || !rig.chords.calls().is_empty());
    rig.chords.press();
    rig.chords.press();
    assert_eq!(rig.next(), Event::Pressed);
    assert!(rig.quiet(), "the second press is within the cooldown");
    assert_eq!(rig.keyboard.looks(), 0, "a chord needs no look");

    rig.watcher.stop();
    until("the thread's end", || rig.ended());
    assert_eq!(rig.chords.calls(), ["+cmd+alt+s", "-cmd+alt+s"]);

    // On again at once: the new thread waits for the old one's chord.
    rig.watch("cmd+alt+s");
    rig.watcher.stop();
    rig.watch("cmd+alt+s");
    rig.watcher.stop();
    until("the thread's end", || rig.ended());
    assert_eq!(
        rig.chords.calls()[2..],
        ["+cmd+alt+s", "-cmd+alt+s", "+cmd+alt+s", "-cmd+alt+s"]
    );
}

#[test]
fn a_taken_chord_is_reported_and_the_one_before_goes_on() {
    let mut rig = Rig::new();
    lock(&rig.chords.taken).push(shortcut("cmd+alt+d"));
    rig.watch("cmd+alt+s");
    rig.watch("cmd+alt+d");
    assert_eq!(rig.next(), refused("cmd+alt+d", Some("cmd+alt+s")));
    assert_eq!(rig.chords.calls(), ["+cmd+alt+s"]);
    rig.chords.press();
    assert_eq!(rig.next(), Event::Pressed);

    // One that works takes over, and only then is the old one given back.
    rig.watch("cmd+alt+k");
    until("the swap", || rig.chords.calls().len() == 3);
    assert_eq!(
        rig.chords.calls(),
        ["+cmd+alt+s", "+cmd+alt+k", "-cmd+alt+s"]
    );
}

#[test]
fn a_taken_chord_with_none_before_is_reported_as_that() {
    let mut rig = Rig::new();
    lock(&rig.chords.taken).push(shortcut("cmd+alt+d"));
    rig.watch("cmd+alt+d");
    assert_eq!(rig.next(), refused("cmd+alt+d", None));
}

#[test]
fn a_pause_listens_to_nothing_and_falls_back_to_what_worked() {
    let mut rig = Rig::new();
    lock(&rig.chords.taken).push(shortcut("cmd+alt+d"));
    rig.watch("cmd+alt+s");
    rig.watcher.pause();
    until("the pause", || rig.chords.calls().len() == 2);
    rig.watch("cmd+alt+d");
    assert_eq!(rig.next(), refused("cmd+alt+d", Some("cmd+alt+s")));
    assert_eq!(
        rig.chords.calls(),
        ["+cmd+alt+s", "-cmd+alt+s", "+cmd+alt+s"]
    );
    rig.chords.press();
    assert_eq!(rig.next(), Event::Pressed);
}
