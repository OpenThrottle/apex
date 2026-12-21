//! How long a chat prompt may be, and when a paste becomes a file (plan "Composer: close the open
//! rows of the feature matrix"). The one place these numbers live: the composer and the daemon
//! both check against them.

/// The longest prompt `chat.send` and `chat.queue.edit` accept, in characters (Unicode scalar
/// values), counted as sent: the draft with its page chips' text, without attached files.
pub const MAX_PROMPT_CHARS: usize = 120_000;

/// The composer shows the count from here on.
pub const PROMPT_COUNT_FROM_CHARS: usize = MAX_PROMPT_CHARS / 10 * 9;

/// A pasted text longer than this many characters becomes a text attachment.
pub const PASTE_FILE_CHARS: usize = 10_000;

/// A pasted text of more than this many lines becomes a text attachment.
pub const PASTE_FILE_LINES: usize = 200;

/// Why a prompt of `chars` characters cannot be sent; `None` when it can.
#[must_use]
pub fn prompt_length_refusal(chars: usize) -> Option<String> {
    (chars > MAX_PROMPT_CHARS).then(|| {
        format!(
            "This message is {} characters; the limit is {}. Shorten it, or attach part of it as a file.",
            grouped(chars),
            grouped(MAX_PROMPT_CHARS)
        )
    })
}

/// "118,000 / 120,000 characters", once a prompt of `chars` is near the limit.
#[must_use]
pub fn prompt_length_label(chars: usize) -> Option<String> {
    (chars >= PROMPT_COUNT_FROM_CHARS).then(|| {
        format!(
            "{} / {} characters",
            grouped(chars),
            grouped(MAX_PROMPT_CHARS)
        )
    })
}

/// Whether a paste of `text` is big enough to go as a file.
#[must_use]
pub fn paste_is_long(text: &str) -> bool {
    text.lines().count() > PASTE_FILE_LINES || text.chars().nth(PASTE_FILE_CHARS).is_some()
}

/// `n` with a comma every three digits.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_allowed_and_one_more_is_not() {
        assert_eq!(prompt_length_refusal(MAX_PROMPT_CHARS), None);
        let refusal = prompt_length_refusal(MAX_PROMPT_CHARS + 1).unwrap_or_default();
        assert!(
            refusal.starts_with("This message is 120,001 characters; the limit is 120,000."),
            "{refusal}"
        );
    }

    #[test]
    fn the_count_shows_near_the_limit_only() {
        assert_eq!(prompt_length_label(PROMPT_COUNT_FROM_CHARS - 1), None);
        assert_eq!(
            prompt_length_label(PROMPT_COUNT_FROM_CHARS).as_deref(),
            Some("108,000 / 120,000 characters")
        );
    }

    #[test]
    fn a_paste_is_long_by_characters_or_lines() {
        assert!(!paste_is_long(&"é".repeat(PASTE_FILE_CHARS)));
        assert!(paste_is_long(&"é".repeat(PASTE_FILE_CHARS + 1)));
        assert!(!paste_is_long(&"a\n".repeat(PASTE_FILE_LINES)));
        assert!(paste_is_long(&"a\n".repeat(PASTE_FILE_LINES + 1)));
    }
}
