//! Windows: power requests (`ot_platform::windows::power`).

use ot_platform::windows::power::Request;

use crate::{Awake, DisplayAwake, DisplayHold, Power, PowerError};

/// Keeps the PC awake; it cannot wake one that sleeps.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsPower;

/// A request lasts until it is dropped: Windows never ends one by itself.
struct Display(#[allow(dead_code)] Request);

impl DisplayHold for Display {
    fn is_alive(&mut self) -> bool {
        true
    }
}

fn request(reason: &str, display: bool) -> Result<Request, PowerError> {
    Request::new(reason, display)
        .map_err(|err| PowerError::Failed(format!("Windows did not keep the PC awake: {err}")))
}

impl Power for WindowsPower {
    fn supported(&self) -> bool {
        true
    }

    fn can_wake(&self) -> bool {
        false
    }

    fn set_wake(&self, _at: Option<i64>) -> Result<(), PowerError> {
        Err(PowerError::Unsupported)
    }

    fn pending_wake(&self) -> Option<i64> {
        None
    }

    fn keep_awake(&self, reason: &str) -> Result<Awake, PowerError> {
        request(reason, false).map(Awake::new)
    }

    fn keep_display_awake(&self) -> Result<DisplayAwake, PowerError> {
        request("OpenThrottle keeps this PC awake", true)
            .map(|held| DisplayAwake::new(Display(held)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pc_is_kept_awake_but_never_woken() {
        assert!(WindowsPower.supported() && !WindowsPower.can_wake());
        assert!(WindowsPower.keep_awake("test").is_ok());
        assert!(
            WindowsPower
                .keep_display_awake()
                .is_ok_and(|mut hold| hold.is_alive())
        );
        assert_eq!(WindowsPower.set_wake(None), Err(PowerError::Unsupported));
    }
}
