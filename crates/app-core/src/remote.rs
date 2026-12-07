//! What the lists read out of a repository's normalized remote URL: the owner it is grouped
//! under and the host it lives on. Shared by the Projects and Repositories lists, so a
//! repository sits under the same owner on both.

use ot_client::PlanActivity;

use crate::common::Tone;

/// The owner in a remote URL: `openthrottle` of `https://github.com/openthrottle/apex` and of
/// `git@github.com:openthrottle/apex.git`.
pub(crate) fn owner_of(url: &str) -> Option<String> {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => url.split_once(':')?.1,
    };
    let (owner, rest) = path.trim_start_matches('/').split_once('/')?;
    (!owner.is_empty() && !rest.is_empty()).then(|| owner.to_owned())
}

/// "github.com" from `https://github.com/o/n`, `git@github.com:o/n.git` or `ssh://git@host/o/n`.
pub(crate) fn host_of(remote_url: &str) -> Option<&str> {
    let rest = remote_url.split_once("://").map_or(remote_url, |(_, r)| r);
    let authority = rest.split(['/', ':']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

/// The page on GitHub for a github.com remote (`https://github.com/o/n`, `git@github.com:o/n.git`
/// or `ssh://git@github.com/o/n`): always `https`, never with `.git`. `None` for any other host or
/// a remote with no owner and name.
pub(crate) fn github_url_of(remote_url: &str) -> Option<String> {
    if host_of(remote_url)? != "github.com" {
        return None;
    }
    let owner = owner_of(remote_url)?;
    let path = match remote_url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => remote_url.split_once(':')?.1,
    };
    let name = path.trim_start_matches('/').split_once('/')?.1;
    let name = name.trim_end_matches('/');
    let name = name.strip_suffix(".git").unwrap_or(name);
    (!name.is_empty() && !name.contains('/')).then(|| format!("https://github.com/{owner}/{name}"))
}

/// "2 running · 1 blocked · 3 up next" and its tone: warning when a plan is blocked, active when
/// one runs, neutral otherwise. `None` with nothing open.
pub(crate) fn open_work_of(a: &PlanActivity) -> Option<(String, Tone)> {
    if a.open == 0 {
        return None;
    }
    let up_next = a.open.saturating_sub(a.running + a.blocked);
    let parts: Vec<String> = [
        (a.running, "running"),
        (a.blocked, "blocked"),
        (up_next, "up next"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, word)| format!("{n} {word}"))
    .collect();
    let tone = if a.blocked > 0 {
        Tone::Warning
    } else if a.running > 0 {
        Tone::Active
    } else {
        Tone::Neutral
    };
    Some((parts.join(" \u{b7} "), tone))
}

#[cfg(test)]
mod tests {
    use super::github_url_of;

    #[test]
    fn only_a_github_remote_has_a_page_on_github() {
        for (remote, url) in [
            ("https://github.com/o/n", Some("https://github.com/o/n")),
            ("https://github.com/o/n.git", Some("https://github.com/o/n")),
            ("git@github.com:o/n.git", Some("https://github.com/o/n")),
            ("ssh://git@github.com/o/n", Some("https://github.com/o/n")),
            (
                "https://www.github.com/o/n/",
                Some("https://github.com/o/n"),
            ),
            ("https://gitlab.com/o/n", None),
            ("https://github.com/o", None),
            ("/code/local", None),
        ] {
            assert_eq!(github_url_of(remote).as_deref(), url, "{remote}");
        }
    }
}
