//! What the forge adapters share for listing repositories and owners and creating a repository:
//! name checks, query matching, URL pieces and JSON helpers. Each adapter keeps its own CLI or
//! REST calls and parsing; only the pieces that do not depend on a forge live here.

use std::path::PathBuf;

use ot_store::domain::RemoteRepository;
use serde_json::Value;

use super::ForgeError;

/// The most repositories one listing returns, whatever the caller asks for.
pub const MAX_LIMIT: usize = 100;

/// The fallback branch name for a repository that has none yet (an empty one).
pub(super) const FALLBACK_BRANCH: &str = "main";

pub(super) fn failed(why: impl Into<String>) -> ForgeError {
    ForgeError::Failed(why.into())
}

/// Where a CLI that is not asked about a checkout runs.
pub(super) fn scratch_dir() -> PathBuf {
    std::env::temp_dir()
}

/// A name that is safe to hand to a CLI as a positional or an option value.
pub(super) fn check_name(what: &str, name: &str) -> Result<(), ForgeError> {
    if name.trim().is_empty() || name.starts_with('-') || name.chars().any(char::is_control) {
        return Err(failed(format!("{name:?} is not a {what} name")));
    }
    Ok(())
}

/// The limit a listing uses: at least one, at most [`MAX_LIMIT`].
pub(super) fn clamp(limit: usize) -> usize {
    limit.clamp(1, MAX_LIMIT)
}

/// How many repositories to fetch when the forge cannot filter by `query` itself: the caller's
/// limit, or the most there is when the result has to be filtered afterwards.
pub(super) fn fetch_limit(query: &str, limit: usize) -> usize {
    if query.trim().is_empty() {
        clamp(limit)
    } else {
        MAX_LIMIT.max(clamp(limit))
    }
}

/// Whether `repository` matches `query`: every word is in its `owner/name`, ignoring case.
pub(super) fn matches(repository: &RemoteRepository, query: &str) -> bool {
    let full = format!("{}/{}", repository.owner, repository.name).to_lowercase();
    query
        .split_whitespace()
        .all(|word| full.contains(&word.to_lowercase()))
}

/// Keep what matches `query`, at most `limit` of it.
pub(super) fn narrow(
    repositories: Vec<RemoteRepository>,
    query: &str,
    limit: usize,
) -> Vec<RemoteRepository> {
    repositories
        .into_iter()
        .filter(|repository| matches(repository, query))
        .take(clamp(limit))
        .collect()
}

/// Percent-encode one URL path segment or query value (everything but RFC 3986's unreserved).
pub(super) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `url` without a `user@` or `user:password@` before the host, so no login is kept in a stored
/// clone URL.
pub(super) fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if path.is_empty() {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}/{path}")
    }
}

/// The text at JSON pointer `pointer`, when it is a non-empty string.
pub(super) fn str_at(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Parse a CLI's JSON output.
pub(super) fn parse(json: &str, what: &str) -> Result<Value, ForgeError> {
    serde_json::from_str(json.trim())
        .map_err(|err| failed(format!("{what} printed odd JSON: {err}")))
}

/// The elements of a JSON array output, or the array under `key` when it is wrapped in an object.
pub(super) fn array<'a>(
    value: &'a Value,
    key: &str,
    what: &str,
) -> Result<&'a [Value], ForgeError> {
    value
        .as_array()
        .or_else(|| value.get(key).and_then(Value::as_array))
        .map(Vec::as_slice)
        .ok_or_else(|| failed(format!("{what} printed JSON that is not a list")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, name: &str) -> RemoteRepository {
        RemoteRepository {
            owner: owner.to_owned(),
            name: name.to_owned(),
            clone_url_ssh: String::new(),
            clone_url_https: String::new(),
            web_url: String::new(),
            private: false,
            default_branch: "main".to_owned(),
        }
    }

    #[test]
    fn names_are_checked_for_option_lookalikes_and_control_characters() {
        assert!(check_name("owner", "acme").is_ok());
        assert!(check_name("owner", "-acme").is_err());
        assert!(check_name("name", "").is_err());
        assert!(check_name("name", "a\nb").is_err());
    }

    #[test]
    fn a_query_matches_every_word_in_owner_and_name_ignoring_case() {
        let repo = repo("Acme", "Web-App");
        assert!(matches(&repo, ""));
        assert!(matches(&repo, "web"));
        assert!(matches(&repo, "acme app"));
        assert!(!matches(&repo, "acme api"));
    }

    #[test]
    fn narrow_filters_then_limits() {
        let all = vec![repo("a", "one"), repo("a", "two"), repo("a", "one-more")];
        assert_eq!(narrow(all.clone(), "one", 10).len(), 2);
        assert_eq!(narrow(all, "", 1).len(), 1);
    }

    #[test]
    fn encoding_keeps_unreserved_and_escapes_the_rest() {
        assert_eq!(encode("my group/sub"), "my%20group%2Fsub");
        assert_eq!(encode("a-b_c.d~"), "a-b_c.d~");
    }

    #[test]
    fn userinfo_is_dropped_from_a_clone_url() {
        assert_eq!(
            strip_userinfo("https://me@bitbucket.org/acme/app.git"),
            "https://bitbucket.org/acme/app.git"
        );
        assert_eq!(
            strip_userinfo("https://bitbucket.org/acme/app.git"),
            "https://bitbucket.org/acme/app.git"
        );
        assert_eq!(strip_userinfo("git@host:a/b.git"), "git@host:a/b.git");
    }
}
