//! Optional toolsets: groups of tools the launcher can turn on or off, as v1's
//! `OPENTHROTTLE_MCP_TOOLSETS` did. The core-loop tools are always on. `scheduling` is on by
//! default: its guardrails live in otd (an agent's schedule stays disabled and pending until the
//! user approves it in the app), so hiding the tools protected nothing.

use std::str::FromStr;

/// The toolsets this server can offer.
const KNOWN: &[&str] = &["scheduling"];

/// Which toolsets are on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Toolsets {
    /// Scheduled runs: `create_scheduled_job` and its siblings. What an agent creates stays
    /// disabled until the user approves it in an app.
    pub(crate) scheduling: bool,
}

impl Default for Toolsets {
    fn default() -> Self {
        Self { scheduling: true }
    }
}

impl FromStr for Toolsets {
    type Err = String;

    /// A comma-separated list applied to the defaults, left to right: a name or `all` turns a
    /// toolset on, `-name` turns it off, and `none` turns every one off. A name this server does
    /// not know is an error, so a typo cannot silently change what is on.
    fn from_str(text: &str) -> Result<Self, String> {
        let mut sets = Self::default();
        for name in text
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let lower = name.to_ascii_lowercase();
            match lower.as_str() {
                "all" | "scheduling" => sets.scheduling = true,
                "none" | "-scheduling" => sets.scheduling = false,
                _ => {
                    return Err(format!(
                        "unknown toolset {name:?}; known: {}, all, none (prefix a name with - to turn it off)",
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
    fn scheduling_is_on_by_default() {
        assert!(Toolsets::default().scheduling);
        assert_eq!("".parse(), Ok(Toolsets::default()));
        assert_eq!("scheduling".parse(), Ok(Toolsets { scheduling: true }));
        assert_eq!(" Scheduling , ".parse(), Ok(Toolsets { scheduling: true }));
        assert_eq!("all".parse(), Ok(Toolsets { scheduling: true }));
    }

    #[test]
    fn scheduling_can_be_turned_off() {
        assert_eq!("none".parse(), Ok(Toolsets { scheduling: false }));
        assert_eq!(" NONE ".parse(), Ok(Toolsets { scheduling: false }));
        assert_eq!("-scheduling".parse(), Ok(Toolsets { scheduling: false }));
        assert_eq!("none,scheduling".parse(), Ok(Toolsets { scheduling: true }));
    }

    #[test]
    fn an_unknown_name_is_an_error() {
        assert!("blog".parse::<Toolsets>().is_err());
        assert!("-blog".parse::<Toolsets>().is_err());
        assert!("none,blog".parse::<Toolsets>().is_err());
    }
}
