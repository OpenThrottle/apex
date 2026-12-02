//! Opt-in toolsets: groups of tools that are off until the launcher asks for them, as v1's
//! `OPENTHROTTLE_MCP_TOOLSETS` did. The core-loop tools are always on.

use std::str::FromStr;

/// The toolsets this server can offer.
const KNOWN: &[&str] = &["scheduling"];

/// Which opt-in toolsets are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Toolsets {
    /// Scheduled runs: `create_scheduled_job` and its siblings. What an agent creates stays
    /// disabled until the user approves it in an app.
    pub(crate) scheduling: bool,
}

impl FromStr for Toolsets {
    type Err = String;

    /// A comma-separated list of names, or `all`. A name this server does not know is an error,
    /// so a typo cannot silently leave a toolset off.
    fn from_str(text: &str) -> Result<Self, String> {
        let mut sets = Self::default();
        for name in text
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            match name.to_ascii_lowercase().as_str() {
                "all" => sets.scheduling = true,
                "scheduling" => sets.scheduling = true,
                _ => {
                    return Err(format!(
                        "unknown toolset {name:?}; known: {}, all",
                        KNOWN.join(", ")
                    ));
                }
            }
        }
        Ok(sets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_all_and_nothing() {
        assert_eq!("".parse(), Ok(Toolsets::default()));
        assert_eq!("scheduling".parse(), Ok(Toolsets { scheduling: true }));
        assert_eq!(" Scheduling , ".parse(), Ok(Toolsets { scheduling: true }));
        assert_eq!("all".parse(), Ok(Toolsets { scheduling: true }));
        assert!("blog".parse::<Toolsets>().is_err());
    }
}
