//! The run screen's output (plan on the plans UX round): the agent's lines grouped by task, the
//! All tasks / one task switch, find-in-output, and the text Copy output puts on the clipboard.
//! Pure functions over the lines the screen keeps, so the screen only gathers the inputs and both
//! UIs draw the result.
//!
//! Grouping: a run's output is a stream of lines in time order, each owned by the task that wrote
//! it (`OutputChunk::task_id`). Under "All tasks" the lines sit in one block per task, in plan
//! order, each block in time order. Lines with no task (or one the plan no longer has) go in a
//! "Run output" block at the top, also in time order, so nothing is dropped. Under one task only
//! that task's block shows.

use std::collections::VecDeque;

use ot_client::domain::{TaskId, WorkStatus};
use serde::{Deserialize, Serialize};

use crate::common::Tone;
use crate::route_toolbar::ToolbarActionView;

/// One line of output and the task that wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputLine {
    pub task: Option<TaskId>,
    pub text: String,
}

/// What a block needs to know of a task, in plan order.
#[derive(Clone, Debug)]
pub struct BlockTask {
    pub id: TaskId,
    /// 1-based position in the plan's run order.
    pub number: usize,
    pub title: String,
    pub status: WorkStatus,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    /// The task a stale run lost contact during.
    pub stalled: bool,
}

/// A piece of a line: `hit` marks the part that matched the find text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineSegmentView {
    pub text: String,
    pub hit: bool,
}

/// One line, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputLineView {
    pub segments: Vec<LineSegmentView>,
}

/// A callout in a task's block: the stalled task's reason and the way to resume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub action: Option<ToolbarActionView>,
}

/// One task's output under a header with the task's status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputBlockView {
    /// The task's id; `None` for the "Run output" block of lines no task owns.
    pub task_id: Option<String>,
    /// "Task 3 · Nav + footer", or "Run output".
    pub heading: String,
    /// "Done", "Stalled"; `None` for the run output block.
    pub status_label: Option<String>,
    pub tone: Tone,
    pub is_active: bool,
    pub lines: Vec<OutputLineView>,
    /// "No output recorded": drawn in the header instead of an empty body.
    pub empty_label: Option<String>,
    pub notice: Option<BlockNoticeView>,
}

/// What [`select`] picked, before it becomes views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// `None` is the run output block; `Some(i)` is `tasks[i]`.
    pub blocks: Vec<(Option<usize>, Vec<String>)>,
    /// Lines that matched the scope and find text, before the window cut.
    pub matching: usize,
    /// Matching lines left out of `blocks` because the window holds the newest only.
    pub hidden: usize,
}

/// Whether `text` contains `query`, ignoring case. An empty query matches everything.
#[must_use]
pub fn matches_find(text: &str, query: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(&query.to_lowercase())
}

/// Splits `text` around its case-insensitive matches of `query`. A query that matches nowhere (or
/// one whose lower-casing changes the text's length, where offsets would not line up) is one
/// plain segment.
#[must_use]
pub fn highlight(text: &str, query: &str) -> Vec<LineSegmentView> {
    let plain = || {
        vec![LineSegmentView {
            text: text.to_owned(),
            hit: false,
        }]
    };
    if query.is_empty() {
        return plain();
    }
    let (lower, needle) = (text.to_lowercase(), query.to_lowercase());
    if lower.len() != text.len() {
        return plain();
    }
    let mut segments = Vec::new();
    let mut at = 0;
    for (start, found) in lower.match_indices(&needle) {
        let end = start + found.len();
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return plain();
        }
        if start > at {
            segments.push(LineSegmentView {
                text: text[at..start].to_owned(),
                hit: false,
            });
        }
        segments.push(LineSegmentView {
            text: text[start..end].to_owned(),
            hit: true,
        });
        at = end;
    }
    if at < text.len() {
        segments.push(LineSegmentView {
            text: text[at..].to_owned(),
            hit: false,
        });
    }
    if segments.is_empty() {
        plain()
    } else {
        segments
    }
}

/// The lines to show: those of `scope` (one task, or every task and the run's own) containing
/// `find`, the newest `window` of them, grouped into blocks. With no find text every task has a
/// block (an empty one says "No output recorded"); with find text only blocks with a match stay.
#[must_use]
pub fn select(
    lines: &VecDeque<OutputLine>,
    tasks: &[BlockTask],
    scope: Option<TaskId>,
    find: &str,
    window: usize,
) -> Selection {
    // A line's owner as an index into `tasks`; a task the plan lacks falls back to the run.
    let owner = |line: &OutputLine| {
        line.task
            .and_then(|id| tasks.iter().position(|t| t.id == id))
    };
    let scope_index = scope.and_then(|id| tasks.iter().position(|t| t.id == id));
    let wanted: Vec<(usize, Option<usize>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let owner = owner(line);
            let in_scope = match (scope, scope_index) {
                (None, _) => true,
                (Some(_), Some(only)) => owner == Some(only),
                (Some(_), None) => false,
            };
            (in_scope && matches_find(&line.text, find)).then_some((at, owner))
        })
        .collect();
    let matching = wanted.len();
    let skip = matching.saturating_sub(window);
    let kept = &wanted[skip..];

    let mut blocks: Vec<(Option<usize>, Vec<String>)> = Vec::new();
    let mut push_block = |who: Option<usize>| {
        let texts: Vec<String> = kept
            .iter()
            .filter(|(_, o)| *o == who)
            .map(|(at, _)| lines[*at].text.clone())
            .collect();
        let shown = if scope.is_some() {
            who.is_some() && who == scope_index
        } else {
            who.is_some() || !texts.is_empty()
        };
        if shown && (find.is_empty() || !texts.is_empty()) {
            blocks.push((who, texts));
        }
    };
    push_block(None);
    for i in 0..tasks.len() {
        push_block(Some(i));
    }
    Selection {
        blocks,
        matching,
        hidden: skip,
    }
}

/// The text Copy output puts on the clipboard for the current switch and find text: the retained
/// lines in each block, a block's heading above its lines when more than one block has lines.
#[must_use]
pub fn copy_text(
    lines: &VecDeque<OutputLine>,
    tasks: &[BlockTask],
    scope: Option<TaskId>,
    find: &str,
) -> String {
    let selection = select(lines, tasks, scope, find, usize::MAX);
    let filled: Vec<&(Option<usize>, Vec<String>)> = selection
        .blocks
        .iter()
        .filter(|(_, texts)| !texts.is_empty())
        .collect();
    let with_headings = filled.len() > 1;
    filled
        .iter()
        .map(|(who, texts)| {
            let body = texts.join("\n");
            if with_headings {
                format!("{}\n{body}", heading(*who, tasks))
            } else {
                body
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// "Task 3 · Nav + footer", or "Run output".
#[must_use]
pub fn heading(who: Option<usize>, tasks: &[BlockTask]) -> String {
    who.and_then(|i| tasks.get(i)).map_or_else(
        || "Run output".to_owned(),
        |t| format!("Task {} · {}", t.number, t.title),
    )
}

/// The lines of a selection as drawn, with `find` highlighted.
#[must_use]
pub fn line_views(texts: &[String], find: &str) -> Vec<OutputLineView> {
    texts
        .iter()
        .map(|text| OutputLineView {
            segments: highlight(text, find),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(number: usize, title: &str) -> BlockTask {
        BlockTask {
            id: TaskId::new_v7(),
            number,
            title: title.to_owned(),
            status: WorkStatus::Pending,
            status_label: "Pending".to_owned(),
            tone: Tone::Neutral,
            is_active: false,
            stalled: false,
        }
    }

    fn line(task: Option<&BlockTask>, text: &str) -> OutputLine {
        OutputLine {
            task: task.map(|t| t.id),
            text: text.to_owned(),
        }
    }

    fn lines(items: Vec<OutputLine>) -> VecDeque<OutputLine> {
        items.into()
    }

    #[test]
    fn lines_group_under_their_task_in_plan_order_and_time_order() {
        let (a, b) = (task(1, "one"), task(2, "two"));
        // Time order interleaves the tasks and a line with no task.
        let all = lines(vec![
            line(Some(&b), "b1"),
            line(None, "run1"),
            line(Some(&a), "a1"),
            line(Some(&b), "b2"),
            line(None, "run2"),
        ]);
        let picked = select(&all, &[a, b], None, "", 100);
        assert_eq!(
            picked.blocks,
            [
                (None, vec!["run1".to_owned(), "run2".to_owned()]),
                (Some(0), vec!["a1".to_owned()]),
                (Some(1), vec!["b1".to_owned(), "b2".to_owned()]),
            ]
        );
    }

    #[test]
    fn a_task_with_no_lines_keeps_an_empty_block_and_the_run_block_is_left_out_when_empty() {
        let (a, b) = (task(1, "one"), task(2, "two"));
        let all = lines(vec![line(Some(&b), "b1")]);
        let picked = select(&all, &[a, b], None, "", 100);
        assert_eq!(
            picked.blocks,
            [(Some(0), Vec::new()), (Some(1), vec!["b1".to_owned()])]
        );
    }

    #[test]
    fn a_line_of_an_unknown_task_still_appears_under_the_run_block() {
        let a = task(1, "one");
        let ghost = task(9, "gone");
        let all = lines(vec![line(Some(&ghost), "orphan"), line(Some(&a), "a1")]);
        let picked = select(&all, &[a], None, "", 100);
        assert_eq!(picked.blocks[0], (None, vec!["orphan".to_owned()]));
    }

    #[test]
    fn one_task_shows_only_its_block_even_when_it_has_no_output() {
        let (a, b) = (task(1, "one"), task(2, "two"));
        let all = lines(vec![line(Some(&b), "b1"), line(None, "run")]);
        let only_b = select(&all, &[a.clone(), b.clone()], Some(b.id), "", 100);
        assert_eq!(only_b.blocks, [(Some(1), vec!["b1".to_owned()])]);
        let only_a = select(&all, &[a.clone(), b], Some(a.id), "", 100);
        assert_eq!(only_a.blocks, [(Some(0), Vec::new())]);
    }

    #[test]
    fn find_keeps_matching_lines_and_blocks_ignoring_case() {
        let (a, b) = (task(1, "one"), task(2, "two"));
        let all = lines(vec![
            line(Some(&a), "Compiling foo"),
            line(Some(&a), "done"),
            line(Some(&b), "FOO failed"),
            line(Some(&b), "bye"),
        ]);
        let picked = select(&all, &[a, b], None, "foo", 100);
        assert_eq!(picked.matching, 2);
        assert_eq!(
            picked.blocks,
            [
                (Some(0), vec!["Compiling foo".to_owned()]),
                (Some(1), vec!["FOO failed".to_owned()])
            ]
        );
        let none = select(&all, &[task(1, "x")], None, "zzz", 100);
        assert!(none.blocks.is_empty());
    }

    #[test]
    fn the_window_keeps_the_newest_matching_lines() {
        let a = task(1, "one");
        let all = lines((1..=10).map(|n| line(Some(&a), &format!("l{n}"))).collect());
        let picked = select(&all, &[a], None, "", 3);
        assert_eq!(picked.hidden, 7);
        assert_eq!(
            picked.blocks[0].1,
            ["l8".to_owned(), "l9".to_owned(), "l10".to_owned()]
        );
    }

    #[test]
    fn highlight_splits_around_each_match() {
        let segs = highlight("Foo bar foo", "foo");
        let shown: Vec<(&str, bool)> = segs.iter().map(|s| (s.text.as_str(), s.hit)).collect();
        assert_eq!(shown, [("Foo", true), (" bar ", false), ("foo", true)]);
        assert_eq!(highlight("plain", ""), highlight("plain", "zz"));
        assert_eq!(highlight("plain", "zz").len(), 1);
    }

    #[test]
    fn copy_follows_the_switch_and_adds_headings_only_across_blocks() {
        let (a, b) = (task(1, "one"), task(2, "two"));
        let all = lines(vec![
            line(Some(&a), "a1"),
            line(None, "run"),
            line(Some(&b), "b1"),
            line(Some(&a), "a2"),
        ]);
        let tasks = [a.clone(), b.clone()];
        assert_eq!(
            copy_text(&all, &tasks, None, ""),
            "Run output\nrun\n\nTask 1 · one\na1\na2\n\nTask 2 · two\nb1"
        );
        assert_eq!(copy_text(&all, &tasks, Some(a.id), ""), "a1\na2");
        assert_eq!(copy_text(&all, &tasks, Some(b.id), "zzz"), "");
        assert_eq!(copy_text(&all, &tasks, None, "a2"), "a2");
    }
}
