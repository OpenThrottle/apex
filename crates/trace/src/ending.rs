//! How a span's work ended, for work that can be dropped mid-way.

use tracing::Span;

use crate::{ERROR_CODE, OUTCOME, Outcome};

/// A span whose work says how it ended. Dropped without saying, the work was dropped with it: the
/// span records [`Outcome::Cancelled`].
///
/// The span must be declared with `outcome = Empty, error_code = Empty`.
#[derive(Debug)]
#[must_use = "dropping it at once records the work as cancelled"]
pub struct Ending {
    span: Span,
    ended: bool,
}

impl Ending {
    pub fn new(span: Span) -> Self {
        Self { span, ended: false }
    }

    /// The span, to run the work in.
    pub fn span(&self) -> &Span {
        &self.span
    }

    /// It worked. An error code already recorded on the span still makes it an error.
    pub fn ok(mut self) {
        self.ended = true;
    }

    /// It failed, as `code` says: a short token, never a message.
    pub fn error(mut self, code: &str) {
        self.ended = true;
        self.span.record(OUTCOME, Outcome::Error.as_str());
        self.span.record(ERROR_CODE, code);
    }

    /// It was stopped before it was done.
    pub fn cancelled(self) {}
}

impl Drop for Ending {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        if std::thread::panicking() {
            self.span.record(OUTCOME, Outcome::Error.as_str());
            self.span.record(ERROR_CODE, "panic");
        } else {
            self.span.record(OUTCOME, Outcome::Cancelled.as_str());
        }
    }
}
