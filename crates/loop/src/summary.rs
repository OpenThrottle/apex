//! Task summaries outlive the run's worktree, so the worktree-absolute links agents write in them
//! (codex: plain `/Users/.../worktrees/...` paths; agy: `file:///...` URLs) are rewritten to
//! repo-relative ones before a summary is stored.

use std::path::Path;

/// The first line of [`unshipped_note`].
const UNSHIPPED: &str = "Unshipped work: committed, but no pull request was opened (OT Loop).";
/// What each further line of the note starts with.
const UNSHIPPED_FIELDS: [&str; 4] = ["- Branch: ", "- Commit: ", "- Worktree: ", "- Reason: "];
/// The longest refusal the note quotes; the run's own reason has all of it.
const UNSHIPPED_REASON: usize = 600;

/// What a plan's summary says of a run whose pull request could not be opened.
pub(crate) fn unshipped_note(branch: &str, head: &str, worktree: &Path, reason: &str) -> String {
    let values = [
        branch.to_owned(),
        head.to_owned(),
        worktree.display().to_string(),
        // One line each, so [`without_unshipped_note`] can find where the note ends.
        reason
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(UNSHIPPED_REASON)
            .collect(),
    ];
    let mut note = UNSHIPPED.to_owned();
    for (field, value) in UNSHIPPED_FIELDS.iter().zip(values) {
        note.push('\n');
        note.push_str(field);
        note.push_str(&value);
    }
    note
}

/// A plan's summary without [`unshipped_note`]: what a person (or anyone else) wrote.
pub(crate) fn without_unshipped_note(summary: &str) -> String {
    let mut in_note = false;
    let kept: Vec<&str> = summary
        .lines()
        .filter(|line| {
            let line = line.trim_end();
            in_note = line == UNSHIPPED
                || (in_note
                    && UNSHIPPED_FIELDS
                        .iter()
                        .any(|f| line.starts_with(f.trim_end())));
            !in_note
        })
        .collect();
    kept.join("\n").trim().to_owned()
}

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
    fn the_unshipped_note_comes_off_and_leaves_the_rest() {
        let note = unshipped_note("ot/x", "abc", Path::new("/w"), "refused:\n\nby origin");
        assert!(note.ends_with("- Reason: refused: by origin"), "{note}");
        assert_eq!(without_unshipped_note(&note), "");
        let written = format!("Mine.\n\n{note}\n- A list of mine");
        assert_eq!(
            without_unshipped_note(&written),
            "Mine.\n\n- A list of mine"
        );
    }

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
