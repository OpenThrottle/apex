//! What a panic or an error while drawing leaves behind. Dioxus catches both and hands them to the
//! nearest error boundary; without one of ours that is its own, above the launcher's root, which
//! replaces the whole app with red text and unmounts the window's handlers, so the window could not
//! even be reopened from the Dock. [`Guard`] sits right around the shell instead: the app's driver,
//! its tabs and the window's handlers live above it and carry on.
//!
//! [`log_panics`] keeps the reason: an app opened from the Dock has no stderr to read.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use ot_app_core::{Intent, Tab};

use crate::common::send;

/// A log larger than this starts again: a panic on every draw must not fill the disk.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

static LOG: OnceLock<PathBuf> = OnceLock::new();
/// The last panic, for the screen: the error Dioxus passes on holds no readable message.
static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);

/// Add each panic to the file at `path`, after the usual message on stderr. Call once, first thing.
pub fn log_panics(path: PathBuf) {
    let _ = LOG.set(path);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        before(panic);
        let message = panic.payload_as_str().unwrap_or("(no message)");
        let place = panic
            .location()
            .map_or_else(|| "an unknown place".to_owned(), ToString::to_string);
        let what = format!("{message} (at {place})");
        let thread = std::thread::current();
        record(&format!(
            "panic on thread {}: {what}",
            thread.name().unwrap_or("(unnamed)")
        ));
        if let Ok(mut last) = LAST_PANIC.lock() {
            *last = Some(what);
        }
    }));
}

fn record(what: &str) {
    if let Some(path) = LOG.get() {
        // A log that cannot be written must not make a panic worse.
        let _ = append(path, what);
    }
}

/// One line per entry, starting with the Unix time in seconds.
fn append(path: &Path, what: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let full = fs::metadata(path).is_ok_and(|file| file.len() > MAX_LOG_BYTES);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!full)
        .truncate(full)
        .open(path)?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    writeln!(file, "{at} {}", what.replace('\n', " "))
}

/// Draws `children`, or [`CrashScreen`] once one of them panicked or failed.
#[component]
pub(crate) fn Guard(children: Element) -> Element {
    rsx! {
        ErrorBoundary {
            handle_error: |errors: ErrorContext| rsx! { CrashScreen { errors } },
            {children}
        }
    }
}

#[component]
fn CrashScreen(errors: ErrorContext) -> Element {
    let reason = use_hook(|| {
        let panic = LAST_PANIC.lock().ok().and_then(|mut last| last.take());
        panic.unwrap_or_else(|| {
            let error = errors
                .error()
                .map_or_else(|| "Unknown error".to_owned(), |error| error.to_string());
            record(&format!("error while drawing: {error}"));
            error
        })
    });
    let log = LOG.get().map(|path| path.display().to_string());
    let again = errors.clone();
    rsx! {
        div { class: "crash", role: "alert",
            h1 { class: "h2", "This screen stopped working" }
            p { class: "para", "Your threads and loops are still running." }
            pre { class: "crash-reason", "{reason}" }
            if let Some(log) = log {
                p { class: "caption muted", "Saved to {log}" }
            }
            div { class: "crash-actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    onclick: move |_| again.clear_errors(),
                    "Try again"
                }
                // The way out when the screen on show fails every time.
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| {
                        send(Intent::OpenTab { tab: Tab::Chats });
                        errors.clear_errors();
                    },
                    "Go to Threads"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    thread_local! {
        static BROKEN: Cell<bool> = const { Cell::new(false) };
        static UNMOUNTED: Cell<bool> = const { Cell::new(false) };
        static ERRORS: RefCell<Option<ErrorContext>> = const { RefCell::new(None) };
        static DRAWN: Cell<u32> = const { Cell::new(0) };
    }

    #[component]
    fn Screen() -> Element {
        ERRORS.with(|slot| *slot.borrow_mut() = try_consume_context::<ErrorContext>());
        assert!(!BROKEN.get(), "the screen broke");
        DRAWN.set(DRAWN.get() + 1);
        rsx! { "drawn" }
    }

    /// Stands in for the launcher's root, whose drop takes the window off the list.
    fn root() -> Element {
        use_drop(|| UNMOUNTED.set(true));
        rsx! {
            Guard { Screen {} }
        }
    }

    #[test]
    fn a_panic_while_drawing_leaves_the_root_mounted_and_can_be_retried() {
        BROKEN.set(true);
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        assert_eq!(DRAWN.get(), 0);
        assert!(!UNMOUNTED.get(), "the root went with the screen");

        BROKEN.set(false);
        let errors = ERRORS
            .with(|slot| slot.borrow().clone())
            .expect("a boundary");
        assert!(errors.error().is_some(), "the panic reached our boundary");
        dom.in_runtime(|| errors.clear_errors());
        dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        assert_eq!(DRAWN.get(), 1, "the screen is drawn again");
        assert!(!UNMOUNTED.get());
    }

    #[test]
    fn the_log_appends_and_starts_again_when_full() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-crash-{}", std::process::id()));
        let path = dir.join("logs/app-panics.log");
        append(&path, "first\nline")?;
        append(&path, "second")?;
        let text = fs::read_to_string(&path)?;
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains(" first line\n"));

        fs::write(
            &path,
            vec![b'x'; usize::try_from(MAX_LOG_BYTES).unwrap_or(0) + 1],
        )?;
        append(&path, "third")?;
        let text = fs::read_to_string(&path)?;
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with(" third\n"));
        fs::remove_dir_all(dir)
    }
}
