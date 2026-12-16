//! The Firefox family's `cookies.sqlite`: plain values, read from a copy.

use std::path::Path;

use sqlx::Row;
use sqlx::sqlite::SqliteConnection;

use crate::copy::with_copy;
use crate::{Cookie, Error, Platform, SameSite};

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
            let rows = sqlx::query("SELECT host, COUNT(*) AS n FROM moz_cookies GROUP BY host")
                .fetch_all(&mut *conn)
                .await?;
            rows.iter()
                .map(|row| {
                    let count: i64 = row.try_get("n")?;
                    Ok((row.try_get("host")?, usize::try_from(count).unwrap_or(0)))
                })
                .collect()
        },
    )
    .await
}

/// The cookies whose domain `keep` accepts.
pub(crate) async fn cookies(
    scratch: &Path,
    store: &Path,
    platform: Platform,
    keep: &(dyn Fn(&str) -> bool + Sync),
) -> Result<Vec<Cookie>, Error> {
    with_copy(
        scratch,
        store,
        platform,
        async |conn: &mut SqliteConnection| {
            let rows = sqlx::query(
                "SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite \
             FROM moz_cookies",
            )
            .fetch_all(&mut *conn)
            .await?;
            let mut out = Vec::new();
            for row in rows {
                let domain: String = row.try_get("host")?;
                if !keep(&domain) {
                    continue;
                }
                out.push(Cookie {
                    domain,
                    name: row.try_get("name")?,
                    value: row.try_get("value")?,
                    path: row.try_get("path")?,
                    expires: expires(row.try_get("expiry")?),
                    secure: row.try_get::<i64, _>("isSecure")? != 0,
                    http_only: row.try_get::<i64, _>("isHttpOnly")? != 0,
                    same_site: match row.try_get::<i64, _>("sameSite")? {
                        0 => Some(SameSite::None),
                        1 => Some(SameSite::Lax),
                        2 => Some(SameSite::Strict),
                        _ => None,
                    },
                });
            }
            Ok(out)
        },
    )
    .await
}

/// Firefox's expiry as Unix seconds. Older stores hold seconds, newer ones milliseconds; no cookie
/// expires 3,000 years from now, so a value that large is milliseconds.
fn expires(expiry: i64) -> Option<f64> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "expiry times fit an f64's mantissa"
    )]
    let expiry = expiry as f64;
    if expiry <= 0.0 {
        None
    } else if expiry > 100_000_000_000.0 {
        Some(expiry / 1000.0)
    } else {
        Some(expiry)
    }
}
