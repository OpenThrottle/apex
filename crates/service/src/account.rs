//! What the system's account record says of the user `otd` runs as.

use std::path::PathBuf;

/// The user's home folder and login shell.
#[derive(Debug)]
pub(crate) struct Account {
    pub(crate) home: PathBuf,
    pub(crate) shell: PathBuf,
}

/// The passwd entry of the current user.
#[cfg(unix)]
pub(crate) fn current() -> Option<Account> {
    let user = nix::unistd::User::from_uid(nix::unistd::Uid::current()).ok()??;
    Some(Account {
        home: user.dir,
        shell: user.shell,
    })
}

/// No passwd entry, and so no login shell. The home folder is `ot_platform::home_dir`'s to find.
#[cfg(not(unix))]
pub(crate) fn current() -> Option<Account> {
    None
}

/// This computer's own name.
#[cfg(unix)]
pub(crate) fn host_name() -> Option<String> {
    nix::unistd::gethostname().ok()?.into_string().ok()
}

#[cfg(not(unix))]
pub(crate) fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}
