//! The agent's blocked reply: a final reply whose first line is `BLOCKED: <reason>` says the task
//! cannot be done. Plain text, so it works on every driver; an exact prefix, so a summary that
//! merely mentions "blocked" is still a summary.

/// The word the reply starts with, before its colon.
const WORD: &str = "BLOCKED";

/// A reply that reported its task blocked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BlockedReply {
    /// Why, in one line.
    pub(crate) reason: String,
    /// The task's summary: the reason, then the rest of the reply.
    pub(crate) summary: String,
}

/// The block `reply` reports, if its first non-blank line starts with `BLOCKED:`, with or without
/// Markdown emphasis around the prefix or the whole line. With no reason on that line, the summary
/// is the whole reply.
pub(crate) fn blocked_reply(reply: &str) -> Option<BlockedReply> {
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

/// What follows `BLOCKED:` on `line`, less the emphasis: `**BLOCKED:** why`, `**BLOCKED**: why`
/// and `**BLOCKED: why**` all give `why`.
fn reason_of(line: &str) -> Option<&str> {
    let text = line.trim_start_matches(['*', '_']);
    let mark = &line[..line.len() - text.len()];
    let after = text.strip_prefix(WORD)?;
    let reason = match after.strip_prefix(':') {
        // The emphasis closes right after the colon, at the end of the line, or never.
        Some(reason) => reason
            .strip_prefix(mark)
            .or_else(|| reason.strip_suffix(mark))
            .unwrap_or(reason),
        None => after.strip_prefix(mark)?.strip_prefix(':')?,
    };
    Some(reason.trim())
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
            "blocked: lower case",
            "UNBLOCKED: it works",
            "- BLOCKED: a list item",
        ] {
            assert_eq!(parsed(reply), None, "{reply:?}");
        }
    }
}
