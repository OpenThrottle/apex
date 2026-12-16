//! macOS: OpenThrottle as the default browser (plan 01a27bad).
//!
//! The bundle declares http and https (`CFBundleURLTypes`, written by `cargo xtask package-dioxus`
//! and `dev-app`), so macOS lists it as a browser. Settings › Browser's **Make OpenThrottle the
//! default browser** asks `NSWorkspace` to make this bundle the default for both schemes, and macOS
//! confirms in its own dialog. The browser that was the default before is remembered by bundle id
//! in `~/.openthrottle/apex/previous-browser`, for the links OpenThrottle hands back to it: a
//! browser tab's **Open in …** and a scheme the app does not handle ([`open_in_other`]).
//!
//! Opened links themselves arrive as tao's `Event::Opened` (`main.rs`), at launch and while the
//! app runs, and go to [`ot_ui::open_opened_links`].

use std::fs;
use std::path::PathBuf;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSBundle, NSError, NSFileManager, NSString, NSURL};
use ot_ui::{DefaultBrowserHost, DefaultBrowserStatus, PreviousBrowser};

/// The host Settings › Browser asks.
pub(crate) const HOST: DefaultBrowserHost = DefaultBrowserHost {
    status,
    make_default,
    open_in_other,
};

/// Where the browser before OpenThrottle is remembered: its bundle id, one line.
fn previous_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".openthrottle/apex/previous-browser")
}

/// The app that opens an https link now, as macOS says.
fn web_handler() -> Option<Retained<NSURL>> {
    let probe = NSURL::URLWithString(&NSString::from_str("https://example.com/"))?;
    NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&probe)
}

fn bundle_id(app: &NSURL) -> Option<String> {
    NSBundle::bundleWithURL(app)?
        .bundleIdentifier()
        .map(|id| id.to_string())
}

/// An app's name as Finder shows it, without `.app`.
fn display_name(app: &NSURL) -> Option<String> {
    let path = app.path()?;
    let name = NSFileManager::defaultManager()
        .displayNameAtPath(&path)
        .to_string();
    Some(name.strip_suffix(".app").unwrap_or(&name).to_owned())
}

/// This app's bundle id, when it runs from a bundle.
fn own_bundle_id() -> Option<String> {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
}

fn previous() -> Option<PreviousBrowser> {
    let bundle_id = fs::read_to_string(previous_path()).ok()?.trim().to_owned();
    if bundle_id.is_empty() {
        return None;
    }
    let app = NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(&bundle_id));
    let name = app
        .as_deref()
        .and_then(display_name)
        .unwrap_or_else(|| bundle_id.clone());
    Some(PreviousBrowser { bundle_id, name })
}

fn status() -> DefaultBrowserStatus {
    let own = own_bundle_id();
    let handler = web_handler();
    let current_id = handler.as_deref().and_then(bundle_id);
    DefaultBrowserStatus {
        can_register: own.is_some(),
        is_default: own.is_some() && current_id == own,
        current: handler.as_deref().and_then(display_name),
        previous: previous(),
    }
}

/// Remember the browser that is the default now, then ask macOS for http and then https. macOS
/// shows its confirmation for the first; the second follows once it is answered.
fn make_default() {
    let Some(own) = own_bundle_id() else {
        return;
    };
    if let Some(current) = web_handler().as_deref().and_then(bundle_id)
        && current != own
    {
        let path = previous_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Err(error) = fs::write(&path, format!("{current}\n")) {
            eprintln!(
                "ot-app: could not remember the previous browser in {}: {error}",
                path.display()
            );
        }
    }
    let app = NSBundle::mainBundle().bundleURL();
    let then_https = {
        let app = app.clone();
        RcBlock::new(move |error: *mut NSError| {
            // Declined or failed: leave https as it is, so both schemes keep one browser.
            if error.is_null() {
                NSWorkspace::sharedWorkspace()
                    .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                        &app,
                        &NSString::from_str("https"),
                        None,
                    );
            }
        })
    };
    NSWorkspace::sharedWorkspace()
        .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
            &app,
            &NSString::from_str("http"),
            Some(&then_https),
        );
}

/// Open `url` in the browser that was the default before OpenThrottle while the app is the
/// default; else let macOS open it as it would (the default browser, or the app for its scheme).
/// `false` when OpenThrottle is the default and the one before it is unknown or gone: macOS would
/// hand a web link straight back.
fn open_in_other(url: &str) -> bool {
    let Some(link) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return false;
    };
    let workspace = NSWorkspace::sharedWorkspace();
    if !status().is_default {
        return workspace.openURL(&link);
    }
    let Some(app) = previous().and_then(|previous| {
        workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(&previous.bundle_id))
    }) else {
        return false;
    };
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_retained_slice(&[link]),
        &app,
        &NSWorkspaceOpenConfiguration::configuration(),
        None,
    );
    true
}
