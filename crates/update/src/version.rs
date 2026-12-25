use std::cmp::Ordering;
use std::fmt;

/// A release's semantic version. A leading `v` (a tag's) is accepted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Version(semver::Version);

#[derive(Debug, thiserror::Error)]
#[error("`{0}` is not a semantic version")]
pub struct VersionError(String);

impl Version {
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let trimmed = text.trim();
        let trimmed = trimmed.strip_prefix('v').unwrap_or(trimmed);
        semver::Version::parse(trimmed)
            .map(Self)
            .map_err(|_| VersionError(text.to_owned()))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_and_a_bare_version_are_equal() {
        assert_eq!(Version::parse("v1.2.3").ok(), Version::parse("1.2.3").ok());
    }

    #[test]
    fn versions_order_numerically_not_by_text() {
        let (a, b) = (Version::parse("0.9.0"), Version::parse("0.10.0"));
        assert!(a.ok() < b.ok());
    }

    #[test]
    fn a_dev_build_is_older_than_its_release() {
        let (dev, rel) = (Version::parse("0.0.0-dev"), Version::parse("0.0.0"));
        assert!(dev.ok() < rel.ok());
    }

    #[test]
    fn text_that_is_not_a_version_is_refused() {
        assert!(Version::parse("latest").is_err());
    }
}
