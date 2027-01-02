//! Names in the secret store for what belongs to one data folder.
//!
//! The Keychain is the user's, not the data folder's, so two otds with different `--db` folders read
//! the same items. For a relay key that makes them one account at the relay: each takes the other's
//! webhook deliveries, or replaces the other's remote-access connection. So a folder other than the
//! default one files these secrets under a name of its own. The default folder keeps the plain names,
//! which are the ones its account was made with.

use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

/// How many bytes of the folder's hash name it.
const NAME_BYTES: usize = 8;

/// Which data folder's secrets to name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderSecrets {
    /// `None` is the default data folder.
    folder: Option<String>,
}

impl FolderSecrets {
    /// For the database at `db`, whose folder exists. `default` is the default data folder.
    ///
    /// The folder is known by its real path, not by an id kept inside it: a copy of a data folder
    /// must not be the same account as the original.
    pub(crate) fn new(db: &Path, default: Option<&Path>) -> Self {
        let folder = real(
            db.parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new(".")),
        );
        if default.is_some_and(|default| real(default) == folder) {
            return Self { folder: None };
        }
        let hash = Sha256::digest(folder.as_os_str().as_encoded_bytes());
        Self {
            folder: Some(
                hash.iter()
                    .take(NAME_BYTES)
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            ),
        }
    }

    /// The secret's ref for this folder.
    pub(crate) fn name(&self, secret_ref: &str) -> String {
        match &self.folder {
            None => secret_ref.to_owned(),
            Some(folder) => format!("folder/{folder}/{secret_ref}"),
        }
    }
}

/// `path` with symbolic links resolved, or made absolute when it does not exist.
fn real(path: &Path) -> PathBuf {
    ot_platform::files::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_default_folder_keeps_the_plain_names() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let default = home.path().join("apex");
        let other = home.path().join("other");
        std::fs::create_dir(&default)?;
        std::fs::create_dir(&other)?;
        let name = |dir: &Path| FolderSecrets::new(&dir.join("otd.db"), Some(&default)).name("a/b");

        assert_eq!(name(&default), "a/b");
        // Making a link needs rights on Windows that not every account has.
        #[cfg(unix)]
        {
            let link = home.path().join("link");
            std::os::unix::fs::symlink(&default, &link)?;
            assert_eq!(name(&link), "a/b", "the same folder by another path");
        }
        assert_ne!(name(&other), "a/b");
        assert_eq!(name(&other), name(&other), "the same on every start");
        assert_ne!(name(&other), name(home.path()));
        Ok(())
    }
}
