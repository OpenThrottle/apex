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
