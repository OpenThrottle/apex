//! Where repositories go on disk (the repositories-location setting, `repositories.location`).
//!
//! Pure path logic, no I/O: the caller passes the home folder. A clone lands at
//! `<root>/<owner lowercased>/<name>`, a new project with no remote at `<root>/<name>`, and an
//! explicit destination the user chose always wins.

use std::path::{Path, PathBuf};

use crate::DEFAULT_REPOSITORIES_ROOT;

/// A destination that cannot be computed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("{what} {name:?} cannot be used as a folder name")]
    BadSegment { what: &'static str, name: String },
}

/// `~` and `~/...` expanded against `home`; anything else, or `~` with no home, as it is.
#[must_use]
pub fn expand_home(location: &str, home: Option<&Path>) -> PathBuf {
    let location = location.trim();
    match (location, home) {
        ("~", Some(home)) => home.to_path_buf(),
        (rest, Some(home)) if rest.starts_with("~/") => home.join(&rest[2..]),
        _ => PathBuf::from(location),
    }
}

/// The folder repositories go under, and the destinations computed from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoriesLayout {
    root: PathBuf,
}

impl RepositoriesLayout {
    /// A layout rooted at `root`, already expanded.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// A layout from the setting's value (`~` unexpanded) and the home folder.
    #[must_use]
    pub fn from_setting(location: &str, home: Option<&Path>) -> Self {
        Self::new(expand_home(location, home))
    }

    /// The built-in default root under `home`.
    #[must_use]
    pub fn default_under(home: Option<&Path>) -> Self {
        Self::from_setting(DEFAULT_REPOSITORIES_ROOT, home)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a clone of `owner/name` goes: `<root>/<owner lowercased>/<name>`, or `explicit`.
    pub fn clone_destination(
        &self,
        owner: &str,
        name: &str,
        explicit: Option<&Path>,
    ) -> Result<PathBuf, LayoutError> {
        if let Some(path) = explicit {
            return Ok(path.to_path_buf());
        }
        let owner = segment("owner", owner)?.to_lowercase();
        let name = segment("name", name)?;
        Ok(self.root.join(owner).join(name))
    }

    /// Where a new project with no remote goes: `<root>/<name>`, or `explicit`.
    pub fn new_project_destination(
        &self,
        name: &str,
        explicit: Option<&Path>,
    ) -> Result<PathBuf, LayoutError> {
        if let Some(path) = explicit {
            return Ok(path.to_path_buf());
        }
        Ok(self.root.join(segment("name", name)?))
    }
}

/// `text` trimmed, as one folder name: not empty, not `.` or `..`, no path separator.
fn segment(what: &'static str, text: &str) -> Result<String, LayoutError> {
    let text = text.trim();
    if text.is_empty() || text == "." || text == ".." || text.contains(['/', '\\', '\0']) {
        return Err(LayoutError::BadSegment {
            what,
            name: text.to_owned(),
        });
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> RepositoriesLayout {
        RepositoriesLayout::from_setting("~/.openthrottle/repositories", Some(Path::new("/home/m")))
    }

    #[test]
    fn home_is_expanded_only_as_a_leading_tilde() {
        let home = Some(Path::new("/home/m"));
        assert_eq!(expand_home("~", home), Path::new("/home/m"));
        assert_eq!(expand_home("~/r", home), Path::new("/home/m/r"));
        assert_eq!(expand_home("/srv/r", home), Path::new("/srv/r"));
        assert_eq!(expand_home("~x/r", home), Path::new("~x/r"));
        assert_eq!(expand_home("~/r", None), Path::new("~/r"));
    }

    #[test]
    fn the_default_root_is_under_home() {
        assert_eq!(
            RepositoriesLayout::default_under(Some(Path::new("/home/m"))).root(),
            Path::new("/home/m/.openthrottle/repositories")
        );
    }

    #[test]
    fn a_clone_goes_under_the_lowercased_owner() -> Result<(), LayoutError> {
        assert_eq!(
            layout().clone_destination("OpenThrottle", "Apex", None)?,
            Path::new("/home/m/.openthrottle/repositories/openthrottle/Apex")
        );
        Ok(())
    }

    #[test]
    fn a_new_project_goes_directly_under_the_root() -> Result<(), LayoutError> {
        assert_eq!(
            layout().new_project_destination("my-app", None)?,
            Path::new("/home/m/.openthrottle/repositories/my-app")
        );
        Ok(())
    }

    #[test]
    fn an_explicit_destination_wins() -> Result<(), LayoutError> {
        let explicit = Path::new("/elsewhere/x");
        assert_eq!(
            layout().clone_destination("o", "n", Some(explicit))?,
            explicit
        );
        assert_eq!(
            layout().new_project_destination("", Some(explicit))?,
            explicit
        );
        Ok(())
    }

    #[test]
    fn names_that_escape_the_root_are_refused() {
        let layout = layout();
        for bad in ["", " ", ".", "..", "a/b", "..\\x"] {
            assert!(layout.clone_destination("o", bad, None).is_err(), "{bad:?}");
            assert!(layout.clone_destination(bad, "n", None).is_err(), "{bad:?}");
            assert!(
                layout.new_project_destination(bad, None).is_err(),
                "{bad:?}"
            );
        }
    }
}
