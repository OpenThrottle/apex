//! Naming a host.

/// What a host's address starts with in a linked machine's address list.
pub const SCHEME: &str = "ssh://";

/// Why a host could not be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TargetError(String);

/// A host: an alias from `~/.ssh/config`, or `user@host`, with an optional `:port`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
}

impl Target {
    /// Read `text`: `alias`, `host`, `user@host`, `host:port`, `user@host:port` or `[::1]:port`.
    /// Anything that could be taken for an option (a leading `-`), or holds a space, a quote, a
    /// shell character or a control character, is refused.
    pub fn parse(text: &str) -> Result<Self, TargetError> {
        let text = text.trim();
        let text = text.strip_prefix(SCHEME).unwrap_or(text);
        let bad = |why: &str| TargetError(format!("{text:?} is not a host: {why}"));
        if text.is_empty() {
            return Err(TargetError("give a host alias or user@host".to_owned()));
        }
        if text.starts_with('-') {
            return Err(bad("it starts with `-`"));
        }
        if !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-@:[]%".contains(c))
        {
            return Err(bad(
                "use letters, digits and . _ - only, as in user@host:22",
            ));
        }
        let (user, rest) = match text.split_once('@') {
            Some((user, rest)) => {
                if user.is_empty() || rest.contains('@') || user.starts_with('-') {
                    return Err(bad("the user is empty or repeated"));
                }
                (Some(user.to_owned()), rest)
            }
            None => (None, text),
        };
        let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
            let (host, tail) = inner
                .split_once(']')
                .ok_or_else(|| bad("a bracketed address needs a closing ]"))?;
            let port = match tail {
                "" => None,
                tail => Some(
                    tail.strip_prefix(':')
                        .ok_or_else(|| bad("after ] comes :port"))?,
                ),
            };
            (host, port)
        } else if rest.matches(':').count() == 1 {
            let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
            (host, Some(port))
        } else {
            (rest, None)
        };
        if host.is_empty() || host.starts_with('-') {
            return Err(bad("the host is empty"));
        }
        let port = match port {
            None => None,
            Some(port) => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or_else(|| bad("the port is not a number from 1 to 65535"))?,
            ),
        };
        Ok(Self {
            user,
            host: host.to_owned(),
            port,
        })
    }

    /// The destination argument for `ssh`: `host` or `user@host`.
    #[must_use]
    pub fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }

    /// The text a person reads and `parse` reads back: `user@host:port`.
    #[must_use]
    pub fn display(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let mut out = self
            .user
            .as_ref()
            .map_or_else(String::new, |u| format!("{u}@"));
        out.push_str(&host);
        if let Some(port) = self.port {
            out.push_str(&format!(":{port}"));
        }
        out
    }
}

/// How a host and the port its `otd` listens on (on the host's loopback) are written in a linked
/// machine's address list: `ssh://user@host:22?remote=7422`.
#[must_use]
pub fn address(target: &Target, remote_port: u16) -> String {
    format!("{SCHEME}{}?remote={remote_port}", target.display())
}

/// The host and remote port of an address made by [`address`].
#[must_use]
pub fn parse_address(text: &str) -> Option<(Target, u16)> {
    let rest = text.strip_prefix(SCHEME)?;
    let (target, query) = rest.split_once("?remote=")?;
    Some((Target::parse(target).ok()?, query.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_read_in_every_form() {
        let t = Target::parse("studio").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.user, t.host, t.port), (None, "studio".into(), None));
        let t = Target::parse("me@build.example.com:2222").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(t.user.as_deref(), Some("me"));
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.destination(), "me@build.example.com");
        let t = Target::parse("me@[::1]:22").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.host.as_str(), t.port), ("::1", Some(22)));
        assert_eq!(t.display(), "me@[::1]:22");
    }

    #[test]
    fn nothing_that_reads_as_an_option_or_a_shell_word_gets_through() {
        for bad in [
            "",
            "-oProxyCommand=x",
            "me@-oFoo",
            "a b",
            "a;b",
            "$(x)",
            "host:0",
            "host:99999",
            "@host",
            "a@b@c",
            "'x'",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn an_address_round_trips() {
        let t = Target::parse("me@host:2222").unwrap_or_else(|e| panic!("{e}"));
        let a = address(&t, 7422);
        assert_eq!(a, "ssh://me@host:2222?remote=7422");
        assert_eq!(parse_address(&a), Some((t, 7422)));
        assert_eq!(parse_address("192.168.1.5:7420"), None);
    }
}
