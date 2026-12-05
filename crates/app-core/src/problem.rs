//! What a screen tells a shell when something is really wrong with it.
//!
//! Loading is not a problem. A first load is the screen's own spinner or skeleton, and a refresh
//! over rows already on screen is a small inline "Updating…" (`loading` on the screen's view). A
//! daemon that is unreachable is [`crate::ConnectionView::banner`]. What is left, and the only
//! thing a banner over a screen says besides that, is the last refresh failing: the words, the
//! tone and the Retry live here, once, and both apps draw them.

use crate::common::Tone;

/// The last refresh of the screen on show failed. `Intent::Refresh` is the Retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenProblem {
    /// "Couldn't refresh. <reason>".
    pub text: String,
    /// Always a warning: the data on screen is still good, only not current.
    pub tone: Tone,
    /// Draw a Retry button that sends `Intent::Refresh`.
    pub can_retry: bool,
}

impl ScreenProblem {
    /// The refresh failed with `reason` (the failure's own words).
    pub(crate) fn refresh_failed(reason: &str) -> Self {
        Self {
            text: format!("Couldn't refresh. {}", reason.trim()),
            tone: Tone::Warning,
            can_retry: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_refresh_is_a_warning_with_the_reason_and_a_retry() {
        let problem = ScreenProblem::refresh_failed("The daemon said no. ");
        assert_eq!(problem.text, "Couldn't refresh. The daemon said no.");
        assert_eq!(problem.tone, Tone::Warning);
        assert!(problem.can_retry);
    }
}
