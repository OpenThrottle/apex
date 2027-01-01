//! Being told that the user logs off or the computer shuts down.
//!
//! A program that loads `user32.dll`, as `otd` does, gets no console event for either: Windows
//! takes it for a windowed program, and tells those through their windows. So this makes a window
//! that is never shown, on a thread of its own.

#![allow(unsafe_code)]

use std::io;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, PoisonError};

use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW, WM_CLOSE,
    WM_ENDSESSION, WNDCLASSW,
};

use super::wide;

/// The class of the hidden window, by which a test finds it.
pub const WINDOW_CLASS: &str = "OpenThrottleSession";

/// Who is told. A window procedure can be given nothing of its own.
static LISTENER: Mutex<Option<mpsc::UnboundedSender<&'static str>>> = Mutex::new(None);

fn tell(why: &'static str) {
    let listener = LISTENER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(listener) = &*listener {
        // Nobody listens any more: the program is already stopping.
        let _ = listener.send(why);
    }
}

/// Start listening, and return where the word to stop arrives, with why: the session ends (a log
/// off, a restart or a shutdown), or another program asked this one to close (`taskkill`).
///
/// Once the session ends the program has about five seconds, and it must exit by itself: Windows
/// waits for the window's answer, which never comes, and ends what is still running after that.
///
/// Meant to be called once in a program; a second call takes over from the first.
///
/// # Errors
///
/// Returns the system's error when the window cannot be made.
pub fn ending() -> io::Result<mpsc::UnboundedReceiver<&'static str>> {
    let (send, receive) = mpsc::unbounded_channel();
    *LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = Some(send);
    let (made, is_made) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("session-end".to_owned())
        .spawn(move || {
            let window = make_window();
            let listens = window.is_ok();
            let _ = made.send(window);
            if listens {
                pump();
            }
        })?;
    is_made
        .recv()
        .map_err(|_| io::Error::other("the session window's thread ended"))??;
    Ok(receive)
}

fn make_window() -> io::Result<()> {
    let class = wide(WINDOW_CLASS);
    // SAFETY: a null name asks for this program's own module.
    let module = unsafe { GetModuleHandleW(null()) };
    let window_class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(on_message),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: module,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
    };
    // SAFETY: every pointer in the class is null or alive for the call. It fails when the class is
    // there from an earlier call, which the next call can use.
    unsafe { RegisterClassW(&raw const window_class) };
    // A top-level window: one made only for messages is not told that the session ends.
    // SAFETY: the class name is zero-terminated, and the rest are plain values.
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Hand the thread's messages to [`on_message`], for as long as the program runs.
fn pump() {
    let mut message = MSG::default();
    // SAFETY: `message` is writable, and what is dispatched is what was just received.
    unsafe {
        while GetMessageW(&raw mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&raw const message);
        }
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    match message {
        // With zero, the end was called off.
        WM_ENDSESSION if wide != 0 => {
            tell("the session is ending");
            // Windows may end the program as soon as this returns, so it does not.
            loop {
                std::thread::park();
            }
        }
        WM_CLOSE => {
            tell("asked to close");
            0
        }
        // Among them `WM_QUERYENDSESSION`, which this answers with yes.
        // SAFETY: the arguments are passed on as they came.
        _ => unsafe { DefWindowProcW(window, message, wide, long) },
    }
}
