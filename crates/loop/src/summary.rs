//! Task summaries outlive the run's worktree, so the worktree-absolute links agents write in them
//! (codex: plain `/Users/.../worktrees/...` paths; agy: `file:///...` URLs) are rewritten to
//! repo-relative ones before a summary is stored.

use std::path::Path;

/// `text` with every link into `root` made relative to it: `{root}/src/x.rs` and
/// `file://{root}/src/x.rs` become `src/x.rs`, and `root` alone becomes `.`. A longer name that
/// merely starts with `root` (`{root}-old/x`) is left alone.
pub(crate) fn relativize(text: &str, root: &Path) -> String {
    let root = root.to_string_lossy();
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return text.to_owned();
    }
    let encoded = root.replace(' ', "%20");
    let mut forms = vec![format!("file://{root}"), root.to_owned()];
    if encoded != root {
        forms.insert(1, format!("file://{encoded}"));
    }
    forms
        .iter()
        .fold(text.to_owned(), |text, form| strip(&text, form))
}

/// `text` with each `prefix` that ends a path segment removed: one followed by `/` loses the
/// slash too; one followed by anything that ends a path becomes `.`.
fn strip(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        out.push_str(&rest[..at]);
        let after = &rest[at + prefix.len()..];
        match after.chars().next() {
            Some('/') => rest = &after[1..],
            Some(next) if is_name_char(next) => {
                out.push_str(prefix);
                rest = after;
            }
            _ => {
                out.push('.');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `c` can continue a file or folder name.
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '%' | '+' | '@')
}

/// What a summary or a run's reason quotes of a failure `text`, in at most `max` chars. When
/// `text` is nextest output, its `PASS`, `SLOW` and `START` lines go: they would fill the excerpt
/// ahead of the failure, which nextest prints last. What still does not fit is cut from the
/// middle: the first line (which says what failed) stays, then as much of the end as fits.
pub(crate) fn excerpt(text: &str, max: usize) -> String {
    let text = text.trim();
    let kept: String = if is_nextest(text) {
        text.lines()
            .filter(|line| !is_progress(line))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.to_owned()
    };
    if kept.chars().count() <= max {
        return kept;
    }
    const GAP: &str = "\n…\n";
    let head = kept.lines().next().unwrap_or_default();
    let head_len = head.chars().count() + GAP.chars().count();
    let (head, room) = if head_len < max / 2 {
        (format!("{head}{GAP}"), max - head_len)
    } else {
        (String::new(), max)
    };
    let end = last_chars(&kept, room);
    // Start the end at a line, unless that would drop all of it.
    let end = match end.split_once('\n') {
        Some((_, rest)) if !rest.trim().is_empty() => rest,
        _ => end,
    };
    format!("{head}{end}")
}

/// The tests nextest reports failed or timed out in `text`, each named once, in order.
pub(crate) fn failing_tests(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let Some(rest) = ["FAIL [", "TIMEOUT ["]
            .iter()
            .find_map(|status| line.strip_prefix(status))
        else {
            continue;
        };
        // `[ 0.1s] ( 1/9) crate::bin test` or `[ 0.1s] crate::bin test`
        let Some((_, rest)) = rest.split_once(']') else {
            continue;
        };
        let rest = rest.trim_start();
        let rest = match rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
            Some((_, after)) => after.trim(),
            None => rest.trim(),
        };
        if !rest.is_empty() && !names.contains(&rest) {
            names.push(rest);
        }
    }
    names
}

/// Whether `text` looks like nextest's output: it has one of its status lines.
fn is_nextest(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        ["PASS [", "FAIL [", "TIMEOUT [", "SLOW [", "Summary ["]
            .iter()
            .any(|status| line.starts_with(status))
    })
}

/// A nextest line about a test that is running or passed, which says nothing about a failure.
fn is_progress(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("PASS [") || line.starts_with("SLOW [") || line.starts_with("START ")
}

/// The last `n` chars of `text`.
fn last_chars(text: &str, n: usize) -> &str {
    let skip = text.chars().count().saturating_sub(n);
    text.char_indices()
        .nth(skip)
        .map_or("", |(at, _)| &text[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/Users/me/.openthrottle/worktrees/acme/apex/plan-x";

    #[test]
    fn plain_paths_become_repo_relative() {
        let text = format!(
            "Changed [output.rs]({ROOT}/crates/loop/src/output.rs:56) and {ROOT}/README.md."
        );
        assert_eq!(
            relativize(&text, Path::new(ROOT)),
            "Changed [output.rs](crates/loop/src/output.rs:56) and README.md."
        );
    }

    #[test]
    fn file_urls_become_repo_relative() {
        let text = format!("See file://{ROOT}/src/lib.rs#L3 and <file://{ROOT}>.");
        assert_eq!(
            relativize(&text, Path::new(ROOT)),
            "See src/lib.rs#L3 and <.>."
        );
    }

    #[test]
    fn a_trailing_slash_on_the_root_changes_nothing() {
        let text = format!("{ROOT}/a.rs");
        assert_eq!(relativize(&text, Path::new(&format!("{ROOT}/"))), "a.rs");
    }

    #[test]
    fn a_longer_name_sharing_the_prefix_is_left_alone() {
        let text = format!("{ROOT}-old/a.rs and /elsewhere/b.rs");
        assert_eq!(relativize(&text, Path::new(ROOT)), text);
    }

    #[test]
    fn spaces_in_the_root_match_their_url_encoding() {
        let root = "/Users/me/My Work/plan-x";
        let text = "file:///Users/me/My%20Work/plan-x/a.rs and /Users/me/My Work/plan-x/b.rs";
        assert_eq!(relativize(text, Path::new(root)), "a.rs and b.rs");
    }
}
