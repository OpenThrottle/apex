//! The daemon as an environment: the name every device shows for it (OT plan 01a2a1cb, R10).

use serde::{Deserialize, Serialize};

/// The longest an environment's or a device's name may be, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// One otd, as its clients name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
    /// What the user called it, or the host's name until they do.
    pub name: String,
    /// The host's own name, which `name` falls back to.
    pub host_name: String,
}

/// `name` trimmed, or why it cannot be a name.
pub fn clean_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        Err("a name cannot be empty")
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err("a name is at most 80 characters")
    } else if name.chars().any(char::is_control) {
        Err("a name cannot hold control characters")
    } else {
        Ok(name.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name("  Studio "), Ok("Studio".to_owned()));
        assert!(clean_name("   ").is_err());
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"x".repeat(81)).is_err());
    }
}
