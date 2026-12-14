//! macOS privacy permissions (plan 01a272da): `otd` reads its own Screen Recording status and,
//! when asked, resets a stale entry and asks macOS again. The platform calls are
//! [`ot_permissions::Permissions`].

use std::sync::Arc;

use ot_api::{ApiError, Permission, PermissionState, PermissionStatus};
use ot_permissions::Status;

use crate::Service;

/// What a loop run asks before it starts a plan with a screenshot task left.
#[derive(Debug)]
pub(crate) struct ScreenRecording(pub(crate) Arc<dyn ot_permissions::Permissions>);

impl ot_loop::PermissionCheck for ScreenRecording {
    fn screen_recording_granted(&self) -> bool {
        self.0.screen_recording() != Status::NotGranted
    }
}

fn state(status: Status) -> PermissionState {
    match status {
        Status::Granted => PermissionState::Granted,
        Status::NotGranted => PermissionState::NotGranted,
        Status::NotApplicable => PermissionState::NotApplicable,
    }
}

fn screen_recording(status: Status) -> PermissionStatus {
    PermissionStatus {
        permission: Permission::ScreenRecording,
        state: state(status),
    }
}

impl Service {
    /// Screen Recording as `otd` has it now.
    pub(crate) fn screen_recording_status(&self) -> PermissionStatus {
        screen_recording(self.config.permissions.screen_recording())
    }

    /// Reset the app's Screen Recording entry, ask macOS and read the status again.
    pub(crate) async fn ask_screen_recording(&self) -> Result<PermissionStatus, ApiError> {
        let permissions = self.config.permissions.clone();
        let status =
            tokio::task::spawn_blocking(move || permissions.reset_and_ask_screen_recording())
                .await
                .map_err(|e| ApiError::Internal(format!("the permission request stopped: {e}")))?
                .map_err(|e| ApiError::Internal(e.to_string()))?;
        Ok(screen_recording(status))
    }
}
