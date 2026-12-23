//! Keeping a client's address list current (plan 01a2a1cb, R7). A client's credentials freeze the
//! addresses the daemon had when it paired; on every connect it asks `endpoints.get` and keeps
//! the answer, so a phone paired at home still finds the Mac over Tailscale later.

use std::io::Write as _;
use std::path::Path;

use ot_api::OtApiClient as _;

use crate::Client;

/// The daemon's addresses right now, best route first, asked over `client`. `None` when the daemon
/// does not answer, is older than the call, or lists none: the client then keeps what it has.
pub async fn fresh_addresses(client: &Client) -> Option<Vec<String>> {
    let answer = client.endpoints_get().await.ok()?;
    let addresses = answer.addresses();
    (!addresses.is_empty()).then_some(addresses)
}

/// Replace the `addresses` list in the JSON credentials file at `path` with `addresses`, leaving
/// every other field, and the file's private mode, as they were. Returns whether the file changed.
pub fn store_addresses(path: &Path, addresses: &[String]) -> std::io::Result<bool> {
    let text = std::fs::read_to_string(path)?;
    let mut value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let fresh = serde_json::json!(addresses);
    let Some(object) = value.as_object_mut() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a JSON object",
        ));
    };
    if object.get("addresses") == Some(&fresh) {
        return Ok(false);
    }
    object.insert("addresses".to_owned(), fresh);
    let mut bytes = serde_json::to_vec_pretty(&value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    bytes.push(b'\n');
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storing_addresses_keeps_the_rest_and_stays_private() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("remote.json");
        std::fs::write(
            &path,
            r#"{"token":"t.x","deviceId":"d","fingerprint":"ab","addresses":["192.168.1.2:7420"]}"#,
        )?;
        let fresh = vec!["192.168.1.2:7420".to_owned(), "100.1.2.3:7420".to_owned()];
        assert!(store_addresses(&path, &fresh)?);
        assert!(
            !store_addresses(&path, &fresh)?,
            "unchanged the second time"
        );
        let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        assert_eq!(value["token"], "t.x");
        assert_eq!(value["addresses"][1], "100.1.2.3:7420");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path)?.permissions().mode() & 0o777,
                0o600
            );
        }
        Ok(())
    }
}
