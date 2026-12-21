//! Whether this window is the one in front, for what only the front one does: a thread's screen
//! reader announcements. The app that opens several windows provides an [`InFront`] as context in
//! each; without one the window is in front.

use std::fmt;
use std::rc::Rc;

/// Asks the app whether this window is the one used last.
#[derive(Clone)]
pub struct InFront(Rc<dyn Fn() -> bool>);

impl fmt::Debug for InFront {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InFront")
    }
}

impl InFront {
    #[must_use]
    pub fn new(ask: impl Fn() -> bool + 'static) -> Self {
        Self(Rc::new(ask))
    }

    #[must_use]
    pub(crate) fn get(&self) -> bool {
        (self.0)()
    }
}
