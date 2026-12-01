//! A local log of how dictation is used, as evidence for a later choice between dictation, voice
//! commands and talking to an agent.
//!
//! The composer emits one [`DictationRecord`] per session (`Effect::RecordDictation`); the driver
//! appends it as a JSON line to `dictation-usage.jsonl` beside the offline cache and logs it under
//! the `ot::dictation` target. A record holds the field, timing, a word count and whether the text
//! was edited before it was sent, and never the transcript or the draft. The file is read back at
//! startup and summarised for the Settings debug view. Nothing here is sent to the daemon.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "dictation-usage.jsonl";

/// The `field` of a session spoken into the chat composer.
pub const FIELD_CHAT_COMPOSER: &str = "chat_composer";

/// How a dictation session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationOutcome {
    /// The transcript was inserted into the field.
    Inserted,
    /// The session finished with nothing said.
    Empty,
    /// The user (or a change of conversation) discarded it.
    Cancelled,
    /// The engine reported an error.
    Failed,
}

/// One dictation session. Holds no text: only counts and flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationRecord {
    /// When the session started, in Unix milliseconds.
    pub at_ms: i64,
    /// Which field was dictated into, e.g. [`FIELD_CHAT_COMPOSER`].
    pub field: String,
    /// From the start of the session to its end.
    pub duration_ms: u64,
    /// Words in the final transcript; 0 when there was none.
    pub words: u32,
    pub outcome: DictationOutcome,
    /// Inserted sessions only: the draft was sent (`false` when the user left the conversation
    /// without sending; absent when a later dictation went into the same draft first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<bool>,
    /// Inserted sessions only: the draft differed from what the insert left, when the record was
    /// settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_before_send: Option<bool>,
}

/// The number of words in `text`.
#[must_use]
pub fn count_words(text: &str) -> u32 {
    u32::try_from(text.split_whitespace().count()).unwrap_or(u32::MAX)
}

/// Totals over every record, for the debug view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictationUsage {
    pub sessions: u32,
    pub inserted: u32,
    pub cancelled: u32,
    pub failed: u32,
    pub empty: u32,
    pub words: u64,
    pub duration_ms: u64,
    /// Inserted sessions whose draft was sent.
    pub sent: u32,
    /// Sent sessions whose draft was edited first.
    pub sent_edited: u32,
    /// Sessions of any kind recorded as edited (sent or not).
    pub edited_before_send: u32,
}

impl DictationUsage {
    /// Fold one more record in.
    pub fn add(&mut self, record: &DictationRecord) {
        self.sessions += 1;
        match record.outcome {
            DictationOutcome::Inserted => self.inserted += 1,
            DictationOutcome::Empty => self.empty += 1,
            DictationOutcome::Cancelled => self.cancelled += 1,
            DictationOutcome::Failed => self.failed += 1,
        }
        self.words += u64::from(record.words);
        self.duration_ms += record.duration_ms;
        let edited = record.edited_before_send == Some(true);
        if record.sent == Some(true) {
            self.sent += 1;
            self.sent_edited += u32::from(edited);
        }
        self.edited_before_send += u32::from(edited);
    }

    /// One human line, or `None` when there are no sessions.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        if self.sessions == 0 {
            return None;
        }
        let mut parts = vec![
            format!(
                "{} session{}",
                self.sessions,
                if self.sessions == 1 { "" } else { "s" }
            ),
            format!("{} inserted", self.inserted),
        ];
        for (count, label) in [
            (self.cancelled, "cancelled"),
            (self.failed, "failed"),
            (self.empty, "empty"),
        ] {
            if count > 0 {
                parts.push(format!("{count} {label}"));
            }
        }
        parts.push(format!(
            "{} word{}",
            self.words,
            if self.words == 1 { "" } else { "s" }
        ));
        if self.sent > 0 {
            parts.push(format!(
                "{} of {} sent were edited first",
                self.sent_edited, self.sent
            ));
        }
        Some(parts.join(" · "))
    }
}

/// Totals over `records`.
#[must_use]
pub fn summarise(records: &[DictationRecord]) -> DictationUsage {
    let mut usage = DictationUsage::default();
    for record in records {
        usage.add(record);
    }
    usage
}

/// Append `record` as one line of `dir`'s log, creating it if missing.
///
/// # Errors
///
/// Returns the I/O error when the directory or file cannot be written.
pub fn append(dir: &Path, record: &DictationRecord) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut line = serde_json::to_string(record).map_err(io::Error::other)?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FILE))?;
    file.write_all(line.as_bytes())
}

/// Every record in `dir`'s log, oldest first. A missing file is no records; a line that does not
/// parse is skipped.
#[must_use]
pub fn load(dir: &Path) -> Vec<DictationRecord> {
    let Ok(file) = fs::File::open(dir.join(FILE)) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(outcome: DictationOutcome, words: u32) -> DictationRecord {
        DictationRecord {
            at_ms: 1_000,
            field: FIELD_CHAT_COMPOSER.to_owned(),
            duration_ms: 2_000,
            words,
            outcome,
            sent: None,
            edited_before_send: None,
        }
    }

    fn sent(words: u32, edited: bool) -> DictationRecord {
        DictationRecord {
            sent: Some(true),
            edited_before_send: Some(edited),
            ..record(DictationOutcome::Inserted, words)
        }
    }

    #[test]
    fn it_counts_words() {
        assert_eq!(count_words("  add  a\ntest "), 3);
        assert_eq!(count_words(""), 0);
    }

    #[test]
    fn summarise_counts_outcomes_words_and_edits() {
        let records = [
            sent(10, true),
            sent(5, false),
            sent(7, true),
            record(DictationOutcome::Cancelled, 0),
            record(DictationOutcome::Failed, 0),
            record(DictationOutcome::Empty, 0),
            DictationRecord {
                sent: Some(false),
                edited_before_send: Some(false),
                ..record(DictationOutcome::Inserted, 3)
            },
        ];
        let usage = summarise(&records);
        assert_eq!(
            usage,
            DictationUsage {
                sessions: 7,
                inserted: 4,
                cancelled: 1,
                failed: 1,
                empty: 1,
                words: 25,
                duration_ms: 14_000,
                sent: 3,
                sent_edited: 2,
                edited_before_send: 2,
            }
        );
        assert_eq!(summarise(&[]), DictationUsage::default());
    }

    #[test]
    fn the_line_reads_like_a_sentence_and_hides_zero_parts() {
        assert_eq!(summarise(&[]).line(), None);
        let records = [
            sent(10, true),
            sent(5, false),
            record(DictationOutcome::Cancelled, 0),
        ];
        assert_eq!(
            summarise(&records).line().as_deref(),
            Some(
                "3 sessions · 2 inserted · 1 cancelled · 15 words · 1 of 2 sent were edited first"
            )
        );
        assert_eq!(
            summarise(&[record(DictationOutcome::Failed, 0)])
                .line()
                .as_deref(),
            Some("1 session · 0 inserted · 1 failed · 0 words")
        );
    }

    #[test]
    fn records_append_as_lines_and_load_back_skipping_junk() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(load(dir.path()).is_empty());
        let (a, b) = (sent(4, true), record(DictationOutcome::Cancelled, 0));
        append(dir.path(), &a)?;
        let mut file = OpenOptions::new()
            .append(true)
            .open(dir.path().join(FILE))?;
        file.write_all(b"not json\n")?;
        append(dir.path(), &b)?;
        assert_eq!(load(dir.path()), [a, b]);
        let text = fs::read_to_string(dir.path().join(FILE))?;
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains(r#""outcome":"inserted""#));
        Ok(())
    }
}
