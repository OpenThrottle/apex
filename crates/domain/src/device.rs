//! Paired devices (ADR-10).

use serde::{Deserialize, Serialize};

use crate::{DeviceId, UnixMillis};

/// A phone that has paired with the daemon. The token it authenticates with is never part of this
/// type: the daemon keeps only a hash of it, and hands the token out once, when pairing completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: DeviceId,
    /// What the user (or the phone) called it, e.g. "Matt's iPhone".
    pub name: String,
    pub created_at: UnixMillis,
    /// The last time the device authenticated; `None` if it never has since pairing.
    pub last_seen_at: Option<UnixMillis>,
}
