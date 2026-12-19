//! The agent's blocked reply: a final reply whose first line is `BLOCKED: <reason>` says the task
//! cannot be done. Plain text, so it works on every driver; an exact prefix, so a summary that
//! merely mentions "blocked" is still a summary. The rule texts that ask for it live here too, so
//! the loop and chat delegation brief an agent in the same words.

/// How a turn reports a task that cannot be done; read back with [`blocked_reply`].
pub const BLOCKED_RULE: &str = "If the task cannot be done, make the first line of your final reply \
    `BLOCKED: <reason>`, with the reason on that one line and any detail below it. The runner then \
    blocks the task instead of completing it. Use it when the task itself says to block, or when \
    something you cannot change stops you (a missing precondition, a decision only the user can \
    make). Do not use it for a hard task or a failing test you can fix.";

/// How a turn reports what it left unchecked and what it settled on its own. Asked of every final
/// reply, a blocked one too.
pub const CAVEATS_RULE: &str = "End every final reply, a `BLOCKED` one too, with three headings, each \
    on its own line and followed by `-` bullets, or by `None` when there is nothing: \
    `Not verified:` lists what you did not check (a live run, a screenshot, a platform you could \
    not build), and `Decided without the user:` lists what you settled that the user might have \
    wanted to. Start a decision with `[trust]` when it is about network hosts, where data goes, \
    sandboxing, credentials or permissions. `Obstacles:` lists what you had to work around, so the \
    next task does not hit it again: setup or environment problems, workarounds you found, \
    commands that needed a particular flag or configuration, and dependencies or imports that \
    caused trouble.";

/// The word the reply starts with, before its colon.
const WORD: &str = "BLOCKED";

/// A reply that reported its task blocked.
#[derive(Debug, PartialEq, Eq)]
pub struct BlockedReply {
    /// Why, in one line.
    pub reason: String,
    /// The task's summary: the reason, then the rest of the reply.
    pub summary: String,
}

impl BlockedReply {
    /// What the blocked task keeps as its summary: [`Self::summary`] under the `BLOCKED:` marker,
    /// so a later read (a resumed attempt, see `ReportedBlock::interrupted` in the runner) can
    /// tell the agent reported the block from the runner deciding it.
    pub fn marked_summary(&self) -> String {
        if blocked_reply(&self.summary).is_some() {
            self.summary.clone()
        } else {
            format!("{WORD}: {}", self.summary)
        }
    }
}

/// The block `reply` reports, if its first non-blank line starts with `BLOCKED:` in any case, with
/// or without Markdown around it (see [`reason_of`]). With no reason on that line, the summary
/// is the whole reply.
pub fn blocked_reply(reply: &str) -> Option<BlockedReply> {
    let reply = reply.trim();
    let (first, rest) = reply.split_once('\n').unwrap_or((reply, ""));
    let rest = rest.trim();
    let reason = reason_of(first.trim_end())?;
    if reason.is_empty() {
        return Some(BlockedReply {
            reason: rest
                .lines()
                .next()
                .unwrap_or("the agent gave no reason")
                .trim_end()
                .to_owned(),
            summary: reply.to_owned(),
        });
    }
    Some(BlockedReply {
        reason: reason.to_owned(),
        summary: format!("{reason}\n\n{rest}").trim_end().to_owned(),
    })
}

/// What follows `BLOCKED:` on `line`, less its Markdown: a leading heading, blockquote or list
/// mark, and emphasis or code backticks around the prefix or the whole line, in any case.
/// `**BLOCKED:** why`, `` `BLOCKED: why` ``, `## Blocked: why` and `- blocked: why` all give `why`.
fn reason_of(line: &str) -> Option<&str> {
    let (line, heading) = strip_block_mark(line);
    let line = if heading {
        line.trim_end_matches('#').trim_end()
    } else {
        line
    };
    let text = line.trim_start_matches(['*', '_', '`']);
    let open = &line[..line.len() - text.len()];
    // The closing mark mirrors the opening one: `**` then a backtick opens, a backtick then `**`
    // closes.
    let close: String = open.chars().rev().collect();
    let after = strip_word(text)?;
    let reason = match after.strip_prefix(':') {
        // The mark closes right after the colon, at the end of the line, or never.
        Some(reason) => reason
            .strip_prefix(close.as_str())
            .or_else(|| reason.strip_suffix(close.as_str()))
            .unwrap_or(reason),
        None => after.strip_prefix(close.as_str())?.strip_prefix(':')?,
    };
    Some(reason.trim())
}

/// `text` past [`WORD`] in any case, if it starts with it.
fn strip_word(text: &str) -> Option<&str> {
    let head = text.get(..WORD.len())?;
    head.eq_ignore_ascii_case(WORD).then(|| &text[WORD.len()..])
}

/// `line` less any leading heading (`#`), blockquote (`>`) and list marks (`-`, `*`, `+`, `1.`,
/// `1)`), each followed by a space, and whether one of them was a heading.
fn strip_block_mark(line: &str) -> (&str, bool) {
    let mut line = line.trim_start();
    let mut heading = false;
    loop {
        let rest = if let Some(rest) = line.strip_prefix('>') {
            rest
        } else if line.starts_with('#') {
            let rest = line.trim_start_matches('#');
            if !rest.starts_with(char::is_whitespace) {
                break;
            }
            heading = true;
            rest
        } else if let Some(rest) = line
            .strip_prefix(['-', '*', '+'])
            .filter(|rest| rest.starts_with(char::is_whitespace))
        {
            rest
        } else {
            let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
            match digits.strip_prefix(['.', ')']) {
                Some(rest)
                    if digits.len() < line.len() && rest.starts_with(char::is_whitespace) =>
                {
                    rest
                }
                _ => break,
            }
        };
        line = rest.trim_start();
    }
    (line, heading)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(reply: &str) -> Option<(String, String)> {
        blocked_reply(reply).map(|b| (b.reason, b.summary))
    }

    fn block(reason: &str, summary: &str) -> Option<(String, String)> {
        Some((reason.to_owned(), summary.to_owned()))
    }

    #[test]
    fn the_marked_summary_reads_back_as_the_same_block() {
        for reply in [
            "BLOCKED: no access\n\nAsk for it.",
            "`BLOCKED: no access`",
            "**BLOCKED:**\n\nno access",
        ] {
            let Some(first) = blocked_reply(reply) else {
                panic!("{reply}: not a block");
            };
            let marked = first.marked_summary();
            let again = blocked_reply(&marked);
            assert_eq!(again.map(|b| b.reason), Some(first.reason), "{marked}");
        }
        let plain = blocked_reply("BLOCKED: no access\n\nAsk for it.").map(|b| b.marked_summary());
        assert_eq!(plain.as_deref(), Some("BLOCKED: no access\n\nAsk for it."));
    }

    #[test]
    fn a_plain_block_is_its_reason_then_the_rest_of_the_reply() {
        assert_eq!(
            parsed("BLOCKED: not merged yet"),
            block("not merged yet", "not merged yet")
        );
        assert_eq!(
            parsed("BLOCKED: not merged yet\n\nPR 12 is open.\nMerge it first."),
            block(
                "not merged yet",
                "not merged yet\n\nPR 12 is open.\nMerge it first."
            )
        );
    }

    #[test]
    fn emphasis_around_the_prefix_is_dropped_and_kept_in_the_reason() {
        for reply in [
            "**BLOCKED:** why",
            "**BLOCKED**: why",
            "**BLOCKED: why**",
            "*BLOCKED:* why",
            "__BLOCKED:__ why",
            "***BLOCKED:*** why",
        ] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
        for reply in [
            "BLOCKED: **PR 12** is open",
            "**BLOCKED:** **PR 12** is open",
        ] {
            let reason = "**PR 12** is open";
            assert_eq!(parsed(reply), block(reason, reason), "{reply}");
        }
    }

    #[test]
    fn backticks_around_the_prefix_or_the_line_are_dropped() {
        for reply in [
            "`BLOCKED: why`",
            "`BLOCKED:` why",
            "`BLOCKED`: why",
            "**`BLOCKED:`** why",
            "**`BLOCKED: why`**",
        ] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
    }

    #[test]
    fn a_leading_heading_is_dropped() {
        for reply in [
            "# BLOCKED: why",
            "### BLOCKED: why",
            "## BLOCKED: why ##",
            "## **BLOCKED:** why",
        ] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
    }

    #[test]
    fn a_leading_list_mark_is_dropped() {
        for reply in [
            "- BLOCKED: why",
            "* BLOCKED: why",
            "+ BLOCKED: why",
            "1. BLOCKED: why",
            "1) BLOCKED: why",
            "- **BLOCKED:** why",
        ] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
    }

    #[test]
    fn a_leading_blockquote_mark_is_dropped() {
        for reply in ["> BLOCKED: why", ">BLOCKED: why", "> > `BLOCKED: why`"] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
    }

    #[test]
    fn the_word_matches_in_any_case() {
        for reply in [
            "blocked: why",
            "Blocked: why",
            "**Blocked:** why",
            "# Blocked: why",
        ] {
            assert_eq!(parsed(reply), block("why", "why"), "{reply}");
        }
    }

    #[test]
    fn leading_blank_lines_are_skipped() {
        assert_eq!(parsed("\n  \r\n\n  BLOCKED: why\r\n"), block("why", "why"));
    }

    #[test]
    fn an_empty_reason_keeps_the_whole_reply() {
        let none = "the agent gave no reason";
        assert_eq!(parsed("BLOCKED:"), block(none, "BLOCKED:"));
        assert_eq!(parsed("**BLOCKED:**"), block(none, "**BLOCKED:**"));
        assert_eq!(
            parsed("BLOCKED:\n\nPR 12 is open.\nMerge it."),
            block("PR 12 is open.", "BLOCKED:\n\nPR 12 is open.\nMerge it.")
        );
    }

    #[test]
    fn anything_else_is_not_a_block() {
        for reply in [
            "",
            "Done. BLOCKED: is now parsed.",
            "Added the reply.\nBLOCKED: not this",
            "BLOCKED, not done: set this task to BLOCKED",
            "BLOCKED tasks: now handled",
            "UNBLOCKED: it works",
            "#BLOCKED: not a heading",
            "-BLOCKED: not a list item",
            "1.BLOCKED: not a list item",
            "`BLOCKED` tasks: now handled",
            "> Done. BLOCKED: is now parsed.",
        ] {
            assert_eq!(parsed(reply), None, "{reply:?}");
        }
    }
}
