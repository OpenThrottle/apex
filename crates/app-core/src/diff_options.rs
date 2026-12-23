//! How a diff is drawn, per device (OT plan 01a29eaa, "Diff display options"): unified or
//! split, the standard or the colourblind palette, whether whitespace-only changes are hidden
//! (the daemon's `git diff -w`, so changing it refetches) and whether files start folded. They
//! apply to a thread's Changes view and to a task's review alike, and live in
//! [`ChatPrefs`](crate::chat_prefs::ChatPrefs).

use serde::{Deserialize, Serialize};

use crate::chat_changes::DiffLineKindView;

/// Hunks drawn in one column, or old and new side by side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLayout {
    #[default]
    Unified,
    Split,
}

/// The colours of added and removed lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffPalette {
    /// Green and red.
    #[default]
    Standard,
    /// Blue and orange, which stay apart for the common kinds of colour blindness.
    Colourblind,
}

/// Every display option of a diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffOptions {
    pub layout: DiffLayout,
    pub palette: DiffPalette,
    /// Leave out whitespace-only changes (`git diff -w`).
    pub hide_whitespace: bool,
    /// Files start folded: a file's diff opens on a click, or all of them on Expand all.
    pub collapsed: bool,
}

/// One row of a split hunk: the hunk line drawn on the left (old) and on the right (new).
/// Both are indices into the hunk's lines. A context line is on both sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
}

/// Pair a hunk's lines into side-by-side rows: context on both sides, and each run of removed
/// lines beside the added lines that follow it, in order; whichever run is longer leaves the other
/// side empty.
#[must_use]
pub fn split_rows(kinds: &[DiffLineKindView]) -> Vec<SplitRow> {
    let mut rows = Vec::with_capacity(kinds.len());
    let mut at = 0;
    while at < kinds.len() {
        if kinds[at] == DiffLineKindView::Context {
            rows.push(SplitRow {
                left: Some(at),
                right: Some(at),
            });
            at += 1;
            continue;
        }
        let run = |from: usize, kind: DiffLineKindView| {
            kinds[from..].iter().take_while(|k| **k == kind).count()
        };
        let removed = run(at, DiffLineKindView::Removed);
        let added = run(at + removed, DiffLineKindView::Added);
        for n in 0..removed.max(added) {
            rows.push(SplitRow {
                left: (n < removed).then_some(at + n),
                right: (n < added).then_some(at + removed + n),
            });
        }
        at += removed + added;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use DiffLineKindView::{Added as A, Context as C, Removed as R};

    fn row(left: Option<usize>, right: Option<usize>) -> SplitRow {
        SplitRow { left, right }
    }

    #[test]
    fn removed_and_added_runs_pair_and_context_spans_both_sides() {
        // 0 ctx, 1-2 removed, 3-5 added, 6 ctx, 7 added only, 8 ctx, 9 removed only.
        let kinds = [C, R, R, A, A, A, C, A, C, R];
        assert_eq!(
            split_rows(&kinds),
            vec![
                row(Some(0), Some(0)),
                row(Some(1), Some(3)),
                row(Some(2), Some(4)),
                row(None, Some(5)),
                row(Some(6), Some(6)),
                row(None, Some(7)),
                row(Some(8), Some(8)),
                row(Some(9), None),
            ]
        );
    }

    #[test]
    fn an_empty_hunk_has_no_rows_and_every_line_is_drawn_once() {
        assert!(split_rows(&[]).is_empty());
        let kinds = [R, A, R, R, A, C, A, A, R];
        let rows = split_rows(&kinds);
        let mut seen: Vec<usize> = rows
            .iter()
            .flat_map(|r| [r.left, r.right])
            .flatten()
            .collect();
        seen.sort_unstable();
        seen.dedup();
        // Each index appears; a context line twice (both sides) but once after the dedup.
        assert_eq!(seen, (0..kinds.len()).collect::<Vec<_>>());
    }
}
