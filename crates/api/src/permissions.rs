//! macOS privacy permissions `otd` needs (plan 01a272da): the status of each, read in `otd`'s own
//! process, and a request that resets a stale entry and asks again.

use serde::{Deserialize, Serialize};

/// A permission `otd` can need. One variant today; Accessibility (computer use) is the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    /// Capturing the screen, which a `screenshot` task needs.
    ScreenRecording,
}

/// Whether `otd` holds a permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    Granted,
    /// Never asked, refused, or switched on with an entry from an earlier signing certificate.
    NotGranted,
    /// This platform has no such permission.
    NotApplicable,
}

/// One permission and how it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
    pub permission: Permission,
    pub state: PermissionState,
}
