//! macOS: the SnapShots chord (plan 01a2bf4e), registered through Dioxus on the main thread.
//!
//! Dioxus keeps one registry of global chords for the app and reaches it through a window: the
//! primary, which outlives the others. The main queue takes the calls and not a task of that
//! window's app, as they must also run while it is hidden.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use dioxus::desktop::{HotKeyState, ShortcutHandle};
use dispatch2::DispatchQueue;
use ot_snap_shot::Chords;
use ot_ui::snap_shot::{SnapShotChord, SnapShotShortcut};

use crate::windows;

/// How long the main thread may take to register one.
const LIMIT: Duration = Duration::from_secs(5);

type Pressed = Box<dyn Fn() + Send>;

thread_local! {
    /// The chords registered, on the main thread.
    static HELD: RefCell<HashMap<SnapShotChord, ShortcutHandle>> = RefCell::default();
}

#[derive(Debug)]
pub(crate) struct AppChords;

impl Chords for AppChords {
    fn register(&self, chord: &SnapShotChord, pressed: Pressed) -> Result<(), String> {
        let (done, registered) = mpsc::channel();
        let wanted = chord.clone();
        DispatchQueue::main().exec_async(move || {
            let _ = done.send(hold(wanted, pressed));
        });
        registered.recv_timeout(LIMIT).unwrap_or_else(|_| {
            // It may still be registered: given back right after.
            self.unregister(chord);
            Err("macOS took too long to set the shortcut. Try again.".to_owned())
        })
    }

    fn unregister(&self, chord: &SnapShotChord) {
        let chord = chord.clone();
        DispatchQueue::main().exec_async(move || {
            let held = HELD.with(|held| held.borrow_mut().remove(&chord));
            if let (Some(handle), Some(window)) = (held, windows::window_of(windows::PRIMARY)) {
                window.remove_shortcut(handle);
            }
        });
    }
}

/// Register `chord`, on the main thread.
fn hold(chord: SnapShotChord, pressed: Pressed) -> Result<(), String> {
    if let Some(why) = ot_snap_shot::chord_taken(&chord) {
        return Err(why);
    }
    let shortcut = SnapShotShortcut::Chord(chord.clone());
    let refused = || format!("macOS did not accept {}. Choose another.", shortcut.label());
    let window = windows::window_of(windows::PRIMARY).ok_or_else(refused)?;
    // Its text form is also how `global-hotkey` writes one.
    let hotkey = shortcut.to_string().parse().map_err(|_| refused())?;
    let handle = window
        .create_shortcut(hotkey, move |state| {
            if state == HotKeyState::Pressed {
                pressed();
            }
        })
        .map_err(|_| refused())?;
    HELD.with(|held| held.borrow_mut().insert(chord, handle));
    Ok(())
}
