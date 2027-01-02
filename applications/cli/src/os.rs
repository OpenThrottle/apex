//! What `ot` does differently on each system: becoming another program, signals and links.

#[cfg(not(unix))]
mod other;
#[cfg(unix)]
mod unix;

#[cfg(not(unix))]
pub(crate) use other::{
    Watched, become_program, is_link, link, link_name, pass_on, read_link, signals, stop_request,
};
#[cfg(unix)]
pub(crate) use unix::{
    Watched, become_program, is_link, link, link_name, pass_on, read_link, signals, stop_request,
};
