//! Does nothing. Building an example makes cargo turn on the workspace's dev-dependency features, as
//! a test build does, so a build that selects this one shares the test build's units instead of
//! compiling the workspace a second time. See `workspace::SHARED_UNITS` in `xtask`.

fn main() {}
