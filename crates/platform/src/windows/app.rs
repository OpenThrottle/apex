//! What Windows knows about the app, all of it in the user's own part of the registry: that it opens
//! `openthrottle:` links, that it can be the default browser, and its name on notifications. Windows lets
//! no program make itself the default browser: the user picks it in Settings, from the programs
//! registered as here.

#![allow(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::UI::Shell::{
    ASSOCF_NONE, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_PROGID,
    AssocQueryStringW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

use super::environment::{Hive, registry_text};
use super::{registry, wide};

/// The app's name, in Settings and on notifications.
const NAME: &str = "OpenThrottle";
/// What a web link opens with once the user picked the app.
const WEB: &str = "OpenThrottleURL";
const SCHEME: &str = "openthrottle";
const CLIENT: &str = r"Software\Clients\StartMenuInternet\OpenThrottle";
const REGISTERED: &str = r"Software\RegisteredApplications";

/// Who notifications are from.
pub const TOAST_ID: &str = "OpenThrottle.App";

fn class(name: &str) -> String {
    format!(r"Software\Classes\{name}")
}

fn toast_key() -> String {
    class(&format!(r"AppUserModelId\{TOAST_ID}"))
}

/// Tell Windows that `exe` opens the app's links and can be the default browser, and that
/// notifications from [`TOAST_ID`] are the app's, with the picture `icon`.
///
/// # Errors
///
/// Returns the system's error.
pub fn register(exe: &Path, icon: Option<&Path>) -> io::Result<()> {
    let exe = exe.display();
    let open = format!("\"{exe}\" \"%1\"");
    let picture = format!("{exe},0");
    for (name, what) in [(SCHEME, "URL:OpenThrottle"), (WEB, NAME)] {
        let class = class(name);
        registry::set_text(&class, "", what)?;
        registry::set_text(&class, "URL Protocol", "")?;
        registry::set_text(&format!(r"{class}\DefaultIcon"), "", &picture)?;
        registry::set_text(&format!(r"{class}\shell\open\command"), "", &open)?;
    }
    let application = format!(r"{}\Application", class(WEB));
    registry::set_text(&application, "ApplicationName", NAME)?;
    registry::set_text(&application, "ApplicationIcon", &picture)?;

    registry::set_text(CLIENT, "", NAME)?;
    registry::set_text(&format!(r"{CLIENT}\DefaultIcon"), "", &picture)?;
    registry::set_text(
        &format!(r"{CLIENT}\shell\open\command"),
        "",
        &format!("\"{exe}\""),
    )?;
    let capabilities = format!(r"{CLIENT}\Capabilities");
    registry::set_text(&capabilities, "ApplicationName", NAME)?;
    registry::set_text(&capabilities, "ApplicationIcon", &picture)?;
    registry::set_text(
        &capabilities,
        "ApplicationDescription",
        "Opens links in OpenThrottle",
    )?;
    for scheme in ["http", "https"] {
        registry::set_text(&format!(r"{capabilities}\URLAssociations"), scheme, WEB)?;
    }
    registry::set_text(REGISTERED, NAME, &capabilities)?;

    let toast = toast_key();
    registry::set_text(&toast, "DisplayName", NAME)?;
    if let Some(icon) = icon {
        registry::set_text(&toast, "IconUri", &icon.display().to_string())?;
    }
    Ok(())
}

/// Whether [`register`] was called for this user.
#[must_use]
pub fn is_registered() -> bool {
    registry_text(Hive::User, REGISTERED, NAME).is_some()
}

/// Take back what [`register`] wrote.
///
/// # Errors
///
/// Returns the system's error; what is not there is none.
pub fn unregister() -> io::Result<()> {
    registry::delete_value(REGISTERED, NAME)?;
    for key in [CLIENT.to_owned(), class(WEB), class(SCHEME), toast_key()] {
        registry::delete_key(&key)?;
    }
    Ok(())
}

/// The program a kind of link opens with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    /// What Windows calls it: [`program`] and [`name`] take it.
    pub id: String,
    pub name: Option<String>,
}

impl Handler {
    /// Whether it is this app, as [`register`] wrote it.
    #[must_use]
    pub fn is_app(&self) -> bool {
        self.id.eq_ignore_ascii_case(WEB)
    }
}

/// What web links open with now.
#[must_use]
pub fn web_handler() -> Option<Handler> {
    Some(Handler {
        id: associated("https", ASSOCSTR_PROGID)?,
        name: associated("https", ASSOCSTR_FRIENDLYAPPNAME),
    })
}

/// The name of the handler `id`, as Windows shows it.
#[must_use]
pub fn name(id: &str) -> Option<String> {
    associated(id, ASSOCSTR_FRIENDLYAPPNAME)
}

/// The program of the handler `id`.
#[must_use]
pub fn program(id: &str) -> Option<PathBuf> {
    associated(id, ASSOCSTR_EXECUTABLE).map(PathBuf::from)
}

fn associated(with: &str, what: ASSOCSTR) -> Option<String> {
    let with = wide(with);
    let mut length = 0_u32;
    // SAFETY: the name ends in a zero; with no buffer only the length is written.
    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            what,
            with.as_ptr(),
            null(),
            null_mut(),
            &raw mut length,
        );
    }
    if length == 0 {
        return None;
    }
    let mut text = vec![0_u16; usize::try_from(length).ok()?];
    // SAFETY: as above, and `text` has room for `length` units.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            what,
            with.as_ptr(),
            null(),
            text.as_mut_ptr(),
            &raw mut length,
        )
    };
    if result != 0 {
        return None;
    }
    let end = text.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&text[..end])).filter(|text| !text.is_empty())
}

/// Let any program of this user take the front next. The one the user just started has that right,
/// and passes it on to the one that is to show its window.
pub fn let_others_come_forward() {
    // SAFETY: it takes no pointer, and a refusal only leaves the other window behind.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}
