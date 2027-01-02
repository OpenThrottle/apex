//! What a row of the composer's folder picker ("Works in") says: the name it shows, its second line,
//! and where a text too long for the row is cut. Pure functions; `composer.rs` builds the rows.
//!
//! A text is never measured here. [`CutTextView`] splits it into parts, some of which may give way, and
//! the UI lets those shrink to an ellipsis: whatever the width, the end and a search match stay in view.

use ot_api::domain::{Checkout, CheckoutKind};

use crate::drawer::abbreviate_home;

/// How much of a text's end always shows: a dash and the eight characters of a short id.
const TAIL_CHARS: usize = 9;
/// A text this short is never cut.
const WHOLE_CHARS: usize = 12;
/// A part shorter than this is not worth an ellipsis: `app.css` keeps room for a character and one.
const SHRINK_CHARS: usize = 6;
/// A search match longer than this may be cut itself.
const MATCH_CHARS: usize = 20;
/// The shortest name that counts as shared by a folder and its branch when it only ends one of them,
/// so a folder `my-main` is not named after `main`.
const SHARED_CHARS: usize = 8;

/// A text that is cut in the middle when there is no room for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CutTextView {
    /// The whole text, for a screen reader and a tooltip.
    pub text: String,
    /// The text again, in order.
    pub parts: Vec<CutPartView>,
}

/// One run of a [`CutTextView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutPartView {
    pub text: String,
    /// The search matched it.
    pub matched: bool,
    /// It gives way to an ellipsis at its end. After a match, a part gives way before the ones in
    /// front of the match do.
    pub shrinks: bool,
}

/// `text` in parts, with the first place `query` matches marked.
pub(crate) fn cut_text(text: &str, query: &str) -> CutTextView {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let tail = if len <= WHOLE_CHARS {
        0
    } else {
        len - TAIL_CHARS
    };
    let (start, end) = find(&chars, query).unwrap_or((len, len));
    let mut edges = vec![0, tail, start, end, len];
    edges.sort_unstable();
    edges.dedup();
    // A match that reaches into the end is one part.
    edges.retain(|at| *at <= start || *at >= end);
    let parts = edges
        .windows(2)
        .map(|edge| {
            let (from, to) = (edge[0], edge[1]);
            let matched = from == start && to == end;
            CutPartView {
                text: chars[from..to].iter().collect(),
                matched,
                shrinks: if matched {
                    to - from > MATCH_CHARS
                } else {
                    from < tail && to - from >= SHRINK_CHARS
                },
            }
        })
        .collect();
    CutTextView {
        text: text.to_owned(),
        parts,
    }
}

/// The char range of `query`'s first match in `chars`, whatever the case.
fn find(chars: &[char], query: &str) -> Option<(usize, usize)> {
    let query: Vec<char> = query.trim().to_lowercase().chars().collect();
    if query.is_empty() {
        return None;
    }
    // A character can have a longer lower case, so each keeps the index it came from.
    let lower: Vec<(char, usize)> = chars
        .iter()
        .enumerate()
        .flat_map(|(at, c)| c.to_lowercase().map(move |c| (c, at)))
        .collect();
    lower
        .windows(query.len())
        .find(|run| run.iter().map(|(c, _)| c).eq(query.iter()))
        .map(|run| (run[0].1, run[query.len() - 1].1 + 1))
}

fn contains(text: &str, query: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    find(&chars, query).is_some()
}

/// Whether `folder` is named after `branch`: with `/` read as `-`, they are equal or one ends with
/// the other at a word's start, and what they share is more than a word like `main`.
fn named_after(folder: &str, branch: &str) -> bool {
    let flat_folder = folder.replace('/', "-");
    let flat_branch = branch.replace('/', "-");
    if flat_folder == flat_branch {
        return true;
    }
    let ends_with = |whole: &str, end: &str| {
        whole
            .strip_suffix(end)
            .is_some_and(|rest| rest.ends_with(|c: char| !c.is_alphanumeric()))
    };
    let long = |name: &str| name.chars().count() >= SHARED_CHARS;
    if folder.is_empty() || branch.is_empty() {
        return false;
    }
    // `repo-chat-x` on `chat/x`: a branch of two parts is no accident.
    (ends_with(&flat_folder, &flat_branch) && (branch.contains('/') || long(branch)))
        // `x` on `chat/x`, or the end of a longer branch.
        || branch
            .rsplit_once('/')
            .is_some_and(|(_, last)| last == folder)
        || (ends_with(&flat_branch, &flat_folder) && long(folder))
}

/// The name a checkout goes by: its branch when the folder is named after it, else the folder. A main
/// checkout is not made for a branch, so it is always its folder.
pub(crate) fn shown_name(checkout: &Checkout) -> &str {
    match checkout.branch.as_deref() {
        Some(branch)
            if checkout.kind != CheckoutKind::Primary
                && named_after(&checkout.display_name, branch) =>
        {
            branch
        }
        _ => &checkout.display_name,
    }
}

/// What the second line adds to the name, or none when there is nothing to add.
pub(crate) fn own_line(checkout: &Checkout) -> Option<String> {
    let name = shown_name(checkout);
    let branch = checkout
        .branch
        .as_deref()
        .filter(|branch| !branch.is_empty() && *branch != name);
    match (checkout.kind, branch) {
        (CheckoutKind::Primary, Some(branch)) => Some(format!("Main checkout · {branch}")),
        (CheckoutKind::Primary, None) => Some("Main checkout".to_owned()),
        (_, Some(branch)) => Some(branch.to_owned()),
        (CheckoutKind::Clone, None) => Some("Clone".to_owned()),
        (CheckoutKind::Worktree, None) => None,
    }
}

/// Whether the search matches the checkout by its folder, branch or path.
pub(crate) fn matches(checkout: &Checkout, query: &str) -> bool {
    contains(&checkout.display_name, query)
        || checkout
            .branch
            .as_deref()
            .is_some_and(|branch| contains(branch, query))
        || contains(&checkout.path, query)
        || contains(&abbreviate_home(&checkout.path, None), query)
}

/// [`own_line`], or the text the search matched when neither the name nor that line shows it.
pub(crate) fn searched_line(checkout: &Checkout, query: &str) -> Option<String> {
    let own = own_line(checkout);
    if query.trim().is_empty()
        || contains(shown_name(checkout), query)
        || own.as_deref().is_some_and(|line| contains(line, query))
    {
        return own;
    }
    [
        abbreviate_home(&checkout.path, None),
        // The match is in the home folder itself.
        checkout.path.clone(),
        checkout.display_name.clone(),
    ]
    .into_iter()
    .find(|text| contains(text, query))
    .or(own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::tests::checkout_in;
    use ot_api::domain::RepositoryId;

    fn checkout(kind: CheckoutKind, folder: &str, branch: Option<&str>) -> Checkout {
        let mut checkout = checkout_in(RepositoryId::new_v7(), folder, kind);
        checkout.branch = branch.map(str::to_owned);
        checkout.path = format!("/Users/matt/Development/{folder}");
        checkout
    }

    /// `[…]` may give way, `<…>` is the match.
    fn drawn(text: &str, query: &str) -> String {
        let cut = cut_text(text, query);
        assert_eq!(
            cut.parts
                .iter()
                .map(|p| p.text.as_str())
                .collect::<String>(),
            text,
            "the parts are the text"
        );
        cut.parts
            .iter()
            .map(|p| match (p.matched, p.shrinks) {
                (true, true) => format!("[<{}>]", p.text),
                (true, false) => format!("<{}>", p.text),
                (false, true) => format!("[{}]", p.text),
                (false, false) => format!("({})", p.text),
            })
            .collect()
    }

    #[test]
    fn a_long_text_gives_way_before_its_end() {
        assert_eq!(drawn("", ""), "");
        assert_eq!(drawn("apex", ""), "(apex)");
        assert_eq!(
            drawn("chat/built-in-browser-plans-01a27b97", ""),
            "[chat/built-in-browser-plans](-01a27b97)"
        );
        assert_eq!(
            drawn("zoë-ünïcödé-01a27b97", ""),
            "[zoë-ünïcödé](-01a27b97)"
        );
    }

    #[test]
    fn a_match_is_never_in_the_part_that_gives_way() {
        assert_eq!(
            drawn(
                "ot-fix-the-open-in-browser-button-on-the-re-01a27c72",
                "Browser"
            ),
            "[ot-fix-the-open-in-]<browser>[-button-on-the-re](-01a27c72)"
        );
        // In the end, across its edge, and at the start.
        assert_eq!(
            drawn("chat/built-in-plans-01a27b97", "27b"),
            "[chat/built-in-plans](-01a)<27b>(97)"
        );
        assert_eq!(
            drawn("chat/built-in-plans-01a27b97", "plans-01a"),
            "[chat/built-in-]<plans-01a>(27b97)"
        );
        assert_eq!(
            drawn("chat/built-in-plans-01a27b97", "chat"),
            "<chat>[/built-in-plans](-01a27b97)"
        );
        // A match as long as the row may be cut itself; no match marks nothing.
        assert_eq!(
            drawn(
                "chat/built-in-browser-plans-01a27b97",
                "built-in-browser-plans"
            ),
            "(chat/)[<built-in-browser-plans>](-01a27b97)"
        );
        assert_eq!(drawn("apex", "zzz"), "(apex)");
        // The lower case of İ is two characters.
        assert_eq!(drawn("İstanbul", "stan"), "(İ)<stan>(bul)");
    }

    #[test]
    fn a_folder_named_after_its_branch_goes_by_the_branch() {
        for (folder, branch, named) in [
            ("ot-actions-01a24fee", "ot/actions-01a24fee", true),
            (
                "openthrottle-apex-chat-built-in-browser-plans-01a27b97",
                "chat/built-in-browser-plans-01a27b97",
                true,
            ),
            ("built-in-browser", "chat/built-in-browser", true),
            ("tabs", "ot/tabs", true),
            ("apex-ot-tabs", "ot/tabs", true),
            // Another branch, and short names that match by accident.
            (
                "ot-apex-performance-01a25c16",
                "ot/fix-gate-01a25777",
                false,
            ),
            ("my-main", "main", false),
            ("main", "ot/x-main", false),
            ("domain", "main", false),
            ("unmaintained-folder", "maintained-folder", false),
            ("apex", "", false),
        ] {
            let it = checkout(CheckoutKind::Worktree, folder, Some(branch));
            let want = if named { branch } else { folder };
            assert_eq!(shown_name(&it), want, "{folder} on {branch}");
        }
        let bare = checkout(CheckoutKind::Worktree, "chat-session-drawer", None);
        assert_eq!(shown_name(&bare), "chat-session-drawer");
        let main = checkout(CheckoutKind::Primary, "apex", Some("feature/apex"));
        assert_eq!(shown_name(&main), "apex", "a main checkout is its folder");
    }

    #[test]
    fn the_second_line_is_there_only_when_it_adds_something() {
        use CheckoutKind::{Clone, Primary, Worktree};
        for (kind, folder, branch, line) in [
            (Primary, "apex", Some("main"), Some("Main checkout · main")),
            (Primary, "apex", None, Some("Main checkout")),
            (Primary, "main", Some("main"), Some("Main checkout")),
            (Worktree, "a-folder", Some("ot/other"), Some("ot/other")),
            (Worktree, "ot-tabs", Some("ot/tabs"), None),
            (Worktree, "a-folder", None, None),
            (Worktree, "a-folder", Some(""), None),
            (Clone, "ot-tabs", Some("ot/tabs"), Some("Clone")),
            (Clone, "scratch", None, Some("Clone")),
            (Clone, "scratch", Some("main"), Some("main")),
        ] {
            let it = checkout(kind, folder, branch);
            assert_eq!(own_line(&it).as_deref(), line, "{kind} {folder} {branch:?}");
        }
    }

    #[test]
    fn a_match_the_row_would_not_show_is_its_second_line() {
        let apex = checkout(CheckoutKind::Primary, "apex", Some("main"));
        let line = |it: &Checkout, query: &str| {
            assert!(matches(it, query), "{query}");
            searched_line(it, query)
        };
        assert_eq!(line(&apex, "devel").as_deref(), Some("~/Development/apex"));
        assert_eq!(
            line(&apex, "~/dev").as_deref(),
            Some("~/Development/apex"),
            "the path as it is shown can be searched"
        );
        assert_eq!(
            line(&apex, "/users/matt").as_deref(),
            Some("/Users/matt/Development/apex")
        );
        for query in ["", "apex", "main"] {
            assert_eq!(
                searched_line(&apex, query).as_deref(),
                Some("Main checkout · main")
            );
        }
        // The folder of a row that goes by its branch.
        let mut named = checkout(CheckoutKind::Worktree, "apex-ot-tabs", Some("ot/tabs"));
        assert_eq!(
            line(&named, "apex").as_deref(),
            Some("~/Development/apex-ot-tabs")
        );
        named.path = "/wt/1".to_owned();
        assert_eq!(line(&named, "apex").as_deref(), Some("apex-ot-tabs"));
        assert!(!matches(&named, "zzz"));
    }
}
