//! The Chromium family's `Cookies` SQLite store and its encrypted values.
//!
//! A value is prefixed with its scheme. `v10` on macOS is AES-128-CBC under a key derived from the
//! Keychain's Safe Storage password; on Linux `v10` uses the fixed password `peanuts` and `v11` the
//! Secret Service's. On Windows `v10` is AES-256-GCM under the key in `Local State`, itself
//! protected with DPAPI; `v20` (app-bound, Chrome 127+) cannot be read outside Chrome and is
//! skipped. Since store version 24 the plain text starts with the SHA-256 of the host, dropped here.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use base64::Engine as _;
use sqlx::Row;
use sqlx::sqlite::SqliteConnection;

use crate::copy::with_copy;
use crate::{Cookie, Cookies, Error, Platform, SameSite, Secrets, SourceProfile};

/// Each domain in the store and its number of cookies.
pub(crate) async fn domains(
    scratch: &Path,
    store: &Path,
    platform: Platform,
) -> Result<Vec<(String, usize)>, Error> {
    with_copy(
        scratch,
        store,
        platform,
        async |conn: &mut SqliteConnection| {
            let rows = sqlx::query("SELECT host_key, COUNT(*) AS n FROM cookies GROUP BY host_key")
                .fetch_all(&mut *conn)
                .await?;
            rows.iter()
                .map(|row| {
                    let count: i64 = row.try_get("n")?;
                    Ok((
                        row.try_get("host_key")?,
                        usize::try_from(count).unwrap_or(0),
                    ))
                })
                .collect()
        },
    )
    .await
}

struct StoredCookie {
    host: String,
    name: String,
    value: String,
    encrypted: Vec<u8>,
    path: String,
    expires_utc: i64,
    secure: bool,
    http_only: bool,
    same_site: i64,
}

/// The cookies whose domain `keep` accepts, decrypted.
pub(crate) async fn cookies(
    scratch: &Path,
    profile: &SourceProfile,
    platform: Platform,
    secrets: Arc<dyn Secrets>,
    keep: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Cookies, Error> {
    let (version, rows) = with_copy(
        scratch,
        &profile.store,
        platform,
        async |conn: &mut SqliteConnection| {
            let version: Option<String> =
                sqlx::query_scalar("SELECT value FROM meta WHERE key = 'version'")
                    .fetch_optional(&mut *conn)
                    .await?;
            let rows = sqlx::query(
                "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, \
             is_httponly, samesite FROM cookies",
            )
            .fetch_all(&mut *conn)
            .await?;
            let mut out = Vec::new();
            for row in rows {
                let host: String = row.try_get("host_key")?;
                if !keep(&host) {
                    continue;
                }
                out.push(StoredCookie {
                    host,
                    name: row.try_get("name")?,
                    value: row.try_get("value")?,
                    encrypted: row
                        .try_get::<Option<Vec<u8>>, _>("encrypted_value")?
                        .unwrap_or_default(),
                    path: row.try_get("path")?,
                    expires_utc: row.try_get("expires_utc")?,
                    secure: row.try_get::<i64, _>("is_secure")? != 0,
                    http_only: row.try_get::<i64, _>("is_httponly")? != 0,
                    same_site: row.try_get("samesite")?,
                });
            }
            Ok((
                version.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0),
                out,
            ))
        },
    )
    .await?;

    let needs_key = rows
        .iter()
        .any(|row| row.value.is_empty() && !row.encrypted.is_empty());
    let keys = if needs_key {
        let browser = profile.browser;
        let local_state = profile.user_data.join("Local State");
        tokio::task::spawn_blocking(move || Keys::get(platform, browser, &local_state, secrets))
            .await
            .map_err(|join| Error::Key {
                browser: profile.browser.name(),
                reason: join.to_string(),
            })??
    } else {
        Keys::default()
    };

    let mut out = Cookies::default();
    for row in rows {
        let value = if row.value.is_empty() && !row.encrypted.is_empty() {
            match keys.decrypt(&row.encrypted, version) {
                Some(value) => value,
                None => {
                    out.skipped += 1;
                    continue;
                }
            }
        } else {
            row.value
        };
        out.cookies.push(Cookie {
            domain: row.host,
            name: row.name,
            value,
            path: row.path,
            expires: expires(row.expires_utc),
            secure: row.secure,
            http_only: row.http_only,
            same_site: match row.same_site {
                0 => Some(SameSite::None),
                1 => Some(SameSite::Lax),
                2 => Some(SameSite::Strict),
                _ => None,
            },
        });
    }
    Ok(out)
}

/// Chromium's time (microseconds since 1601) as Unix seconds; 0 is a session cookie.
fn expires(expires_utc: i64) -> Option<f64> {
    const EPOCH_DELTA_SECS: f64 = 11_644_473_600.0;
    #[expect(
        clippy::cast_precision_loss,
        reason = "microseconds fit an f64's mantissa"
    )]
    (expires_utc > 0).then(|| expires_utc as f64 / 1_000_000.0 - EPOCH_DELTA_SECS)
}

/// The keys a store's values may need.
#[derive(Default)]
pub(crate) struct Keys {
    /// AES-128-CBC for `v10` (macOS: the Keychain's; Linux: `peanuts`).
    v10_cbc: Option<[u8; 16]>,
    /// AES-128-CBC for `v11` (Linux: the Secret Service's).
    v11_cbc: Option<[u8; 16]>,
    /// AES-256-GCM for `v10` on Windows.
    v10_gcm: Option<[u8; 32]>,
    /// Windows: values with no prefix are DPAPI blobs, unprotected one by one.
    dpapi: Option<Arc<dyn Secrets>>,
}

/// PBKDF2-HMAC-SHA1 with Chromium's salt.
pub(crate) fn derive(password: &[u8], iterations: u32) -> [u8; 16] {
    let mut key = [0; 16];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA1,
        NonZeroU32::new(iterations).unwrap_or(NonZeroU32::MIN),
        b"saltysalt",
        password,
        &mut key,
    );
    key
}

impl Keys {
    fn get(
        platform: Platform,
        browser: crate::SourceBrowser,
        local_state: &Path,
        secrets: Arc<dyn Secrets>,
    ) -> Result<Self, Error> {
        let key_error = |reason: String| Error::Key {
            browser: browser.name(),
            reason,
        };
        match platform {
            Platform::MacOs => {
                let password = secrets
                    .safe_storage_password(browser)
                    .map_err(key_error)?
                    .ok_or_else(|| key_error("the Keychain has no Safe Storage item".to_owned()))?;
                Ok(Self {
                    v10_cbc: Some(derive(&password, 1003)),
                    ..Self::default()
                })
            }
            Platform::Linux => {
                // Without a Secret Service key only the `v10` values can be read.
                let v11 = secrets.safe_storage_password(browser).ok().flatten();
                Ok(Self {
                    v10_cbc: Some(derive(b"peanuts", 1)),
                    v11_cbc: v11.map(|password| derive(&password, 1)),
                    ..Self::default()
                })
            }
            Platform::Windows => {
                let state = std::fs::read(local_state)
                    .map_err(|source| Error::io(local_state, source, platform))?;
                let state: serde_json::Value = serde_json::from_slice(&state)
                    .map_err(|err| key_error(format!("Local State: {err}")))?;
                let encoded = state
                    .pointer("/os_crypt/encrypted_key")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| key_error("Local State has no encrypted key".to_owned()))?;
                let blob = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|err| key_error(format!("Local State: {err}")))?;
                let blob = blob.strip_prefix(b"DPAPI").ok_or_else(|| {
                    key_error("Local State's key is not DPAPI-protected".to_owned())
                })?;
                let key = secrets.unprotect(blob).map_err(key_error)?;
                let key: [u8; 32] = key
                    .try_into()
                    .map_err(|_| key_error("the key is not 32 bytes".to_owned()))?;
                Ok(Self {
                    v10_gcm: Some(key),
                    dpapi: Some(secrets),
                    ..Self::default()
                })
            }
        }
    }

    /// One value's plain text, or `None` when it cannot be decrypted.
    fn decrypt(&self, encrypted: &[u8], version: i64) -> Option<String> {
        let plain = if let Some(rest) = encrypted.strip_prefix(b"v10") {
            if let Some(key) = &self.v10_gcm {
                gcm(key, rest)?
            } else {
                cbc(self.v10_cbc.as_ref()?, rest)?
            }
        } else if let Some(rest) = encrypted.strip_prefix(b"v11") {
            cbc(self.v11_cbc.as_ref()?, rest)?
        } else if encrypted.starts_with(b"v20") {
            return None;
        } else {
            self.dpapi.as_ref()?.unprotect(encrypted).ok()?
        };
        let plain = if version >= 24 {
            plain.get(32..)?.to_vec()
        } else {
            plain
        };
        String::from_utf8(plain).ok()
    }
}

fn cbc(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
        .decrypt_padded_vec_mut::<Pkcs7>(data)
        .ok()
}

fn gcm(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let nonce = Nonce::try_assume_unique_for_key(data.get(..12)?).ok()?;
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let mut buf = data.get(12..)?.to_vec();
    let plain = key.open_in_place(nonce, Aad::empty(), &mut buf).ok()?;
    Some(plain.to_vec())
}
