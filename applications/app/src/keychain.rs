//! The iPhone's pairing token, in the Keychain rather than the credentials file.
//!
//! The rest of the credentials (the daemon's addresses and certificate fingerprint, the device id
//! and name) stay in `Library/Application Support/remote.json`; only the token is a secret. It is a
//! generic password readable while the phone is unlocked, and not synced to other devices.

use ot_ui::{SourceError, TokenStore};
use security_framework::passwords::{get_generic_password, set_generic_password};

const SERVICE: &str = "ai.openthrottle.apex";
const ACCOUNT: &str = "remote-device-token";
/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;

/// The app's Keychain item for the paired daemon's device token.
pub(crate) struct Keychain;

impl TokenStore for Keychain {
    fn save(&self, token: &str) -> Result<(), SourceError> {
        set_generic_password(SERVICE, ACCOUNT, token.as_bytes())
            .map_err(|err| SourceError(format!("saving the device token to the Keychain: {err}")))
    }

    fn save_named(&self, account: &str, token: &str) -> Result<bool, SourceError> {
        set_generic_password(SERVICE, &Self::named(account), token.as_bytes())
            .map(|()| true)
            .map_err(|err| SourceError(format!("saving a device token to the Keychain: {err}")))
    }

    fn load_named(&self, account: &str) -> Result<Option<String>, SourceError> {
        match get_generic_password(SERVICE, &Self::named(account)) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| SourceError("a device token in the Keychain is not UTF-8".to_owned())),
            Err(err) if err.code() == NOT_FOUND => Ok(None),
            Err(err) => Err(SourceError(format!(
                "reading a device token from the Keychain: {err}"
            ))),
        }
    }

    fn load(&self) -> Result<Option<String>, SourceError> {
        match get_generic_password(SERVICE, ACCOUNT) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
                SourceError("the device token in the Keychain is not UTF-8".to_owned())
            }),
            Err(err) if err.code() == NOT_FOUND => Ok(None),
            Err(err) => Err(SourceError(format!(
                "reading the device token from the Keychain: {err}"
            ))),
        }
    }
}

impl Keychain {
    fn named(account: &str) -> String {
        format!("{ACCOUNT}/{account}")
    }
}
