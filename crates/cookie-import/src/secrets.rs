//! Where Chromium's cookie key comes from: the macOS Keychain, the Secret Service on Linux and
//! DPAPI on Windows. Behind [`Secrets`] so tests use their own.

use std::fmt::Debug;

use crate::SourceBrowser;

/// The platform's secret stores, as Chromium uses them.
pub trait Secrets: Send + Sync + Debug {
    /// macOS and Linux: the browser's Safe Storage password, `None` when there is none.
    ///
    /// # Errors
    /// The store refused (on macOS, the user denied the Keychain's prompt).
    fn safe_storage_password(&self, browser: SourceBrowser) -> Result<Option<Vec<u8>>, String>;

    /// Windows: DPAPI-unprotect `data` as the current user.
    ///
    /// # Errors
    /// DPAPI could not unprotect it, or this is not Windows.
    fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>, String>;
}

/// This machine's secret stores.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemSecrets;

/// macOS: the Keychain item (service, account) holding each browser's Safe Storage password, in
/// the order tried.
#[cfg_attr(not(target_os = "macos"), expect(dead_code, reason = "macOS only"))]
fn keychain_items(browser: SourceBrowser) -> &'static [(&'static str, &'static str)] {
    match browser {
        SourceBrowser::Chrome => &[("Chrome Safe Storage", "Chrome")],
        SourceBrowser::Chromium => &[("Chromium Safe Storage", "Chromium")],
        SourceBrowser::Edge => &[("Microsoft Edge Safe Storage", "Microsoft Edge")],
        SourceBrowser::Brave => &[("Brave Safe Storage", "Brave")],
        SourceBrowser::Arc => &[("Arc Safe Storage", "Arc")],
        SourceBrowser::Helium => &[
            ("Helium Storage Key", "Helium"),
            ("Helium Safe Storage", "Helium"),
        ],
        _ => &[],
    }
}

/// Linux: the `application` attribute Chromium stores its Secret Service key under.
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "Linux only"))]
fn secret_service_apps(browser: SourceBrowser) -> &'static [&'static str] {
    match browser {
        SourceBrowser::Chrome => &["chrome"],
        SourceBrowser::Chromium | SourceBrowser::Helium => &["chromium"],
        SourceBrowser::Edge => &["microsoft-edge", "chromium"],
        SourceBrowser::Brave => &["brave", "chromium"],
        _ => &[],
    }
}

impl Secrets for SystemSecrets {
    #[cfg(target_os = "macos")]
    fn safe_storage_password(&self, browser: SourceBrowser) -> Result<Option<Vec<u8>>, String> {
        /// `errSecItemNotFound`.
        const NOT_FOUND: i32 = -25_300;
        for (service, account) in keychain_items(browser) {
            match security_framework::passwords::get_generic_password(service, account) {
                Ok(password) => return Ok(Some(password)),
                Err(err) if err.code() == NOT_FOUND => {}
                Err(err) => return Err(err.to_string()),
            }
        }
        Ok(None)
    }

    #[cfg(target_os = "linux")]
    fn safe_storage_password(&self, browser: SourceBrowser) -> Result<Option<Vec<u8>>, String> {
        // `secret-tool` (libsecret) asks the Secret Service; without it there is no key, and only
        // `v10` values can be read.
        for app in secret_service_apps(browser) {
            let output = std::process::Command::new("secret-tool")
                .args(["lookup", "application", app])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output();
            if let Ok(output) = output
                && output.status.success()
            {
                let mut password = output.stdout;
                while password.last().is_some_and(|b| *b == b'\n') {
                    password.pop();
                }
                if !password.is_empty() {
                    return Ok(Some(password));
                }
            }
        }
        Ok(None)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn safe_storage_password(&self, _browser: SourceBrowser) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    #[cfg(windows)]
    fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        use std::io::Write as _;

        use base64::Engine as _;
        // PowerShell's ProtectedData is DPAPI without FFI; the blob goes in and out as base64 on
        // the pipes, never on the command line.
        const SCRIPT: &str = "Add-Type -AssemblyName System.Security; \
            $b = [Convert]::FromBase64String([Console]::In.ReadToEnd().Trim()); \
            $p = [Security.Cryptography.ProtectedData]::Unprotect($b, $null, 'CurrentUser'); \
            [Console]::Out.Write([Convert]::ToBase64String($p))";
        let engine = base64::engine::general_purpose::STANDARD;
        let mut child = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|err| format!("starting PowerShell: {err}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(engine.encode(data).as_bytes())
                .map_err(|err| err.to_string())?;
        }
        let output = child.wait_with_output().map_err(|err| err.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "DPAPI: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        engine
            .decode(String::from_utf8_lossy(&output.stdout).trim())
            .map_err(|err| err.to_string())
    }

    #[cfg(not(windows))]
    fn unprotect(&self, _data: &[u8]) -> Result<Vec<u8>, String> {
        Err("DPAPI is only on Windows".to_owned())
    }
}
