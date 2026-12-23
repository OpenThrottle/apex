//! Property rows: the label / value pairs of a detail screen's inspector (a task's Status,
//! Category, Wave, a key hint). Generic on purpose: the task screen maps a task into them, and
//! the Issues UI can map an issue the same way. The UI draws a list of [`PropertyRowView`]s with
//! one component and decides nothing.

use crate::Intent;
use crate::common::Tone;

/// The picker a property row opens: the row's value is a button that sends `intent`. A picker
/// that cannot open now says why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyPickerView {
    /// What opening the picker sends.
    pub intent: Intent,
    pub can_open: bool,
    /// Why it cannot open now (offline, another change in flight); `None` when it can.
    pub disabled_reason: Option<String>,
}

impl PropertyPickerView {
    #[must_use]
    pub fn new(intent: Intent, disabled_reason: Option<String>) -> Self {
        Self {
            intent,
            can_open: disabled_reason.is_none(),
            disabled_reason,
        }
    }
}

/// One row of an inspector's properties list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyRowView {
    pub label: String,
    /// The value as text. Empty for a row that only carries a [`key`](Self::key), or a time (see
    /// `at_ms`).
    pub value: String,
    /// The colour of the value when not neutral ("Running, stalled" in warning).
    pub tone: Tone,
    /// A keyboard shortcut for the row's action, drawn as a key cap: "K", "Esc".
    pub key: Option<String>,
    /// Drawn muted: a value that is not there ("None").
    pub muted: bool,
    /// A moment the UI formats in the user's locale, in place of `value`.
    pub at_ms: Option<i64>,
    /// Makes the value a link: clicking it sends this.
    pub link: Option<Intent>,
    /// A small "Unlink" button after the value: clicking it sends this.
    pub unlink: Option<Intent>,
    /// Makes the value a button that opens a picker.
    pub picker: Option<PropertyPickerView>,
}

impl PropertyRowView {
    #[must_use]
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: Tone::Neutral,
            key: None,
            muted: false,
            at_ms: None,
            link: None,
            unlink: None,
            picker: None,
        }
    }

    /// Adds an Unlink button after the value that sends `intent`.
    #[must_use]
    pub fn with_unlink(mut self, intent: Intent) -> Self {
        self.unlink = Some(intent);
        self
    }

    /// A row whose value is missing: "None" in muted text.
    #[must_use]
    pub fn none(label: impl Into<String>) -> Self {
        let mut row = Self::new(label, "None");
        row.muted = true;
        row
    }

    /// `value`, or the muted "None" row when there is no value (or only blanks).
    #[must_use]
    pub fn or_none(label: impl Into<String>, value: Option<&str>) -> Self {
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            Some(value) => Self::new(label, value),
            None => Self::none(label),
        }
    }

    /// A moment, drawn by the UI.
    #[must_use]
    pub fn at(label: impl Into<String>, at_ms: i64) -> Self {
        let mut row = Self::new(label, "");
        row.at_ms = Some(at_ms);
        row
    }

    /// A row that only names a shortcut: `label` and the key cap.
    #[must_use]
    pub fn shortcut(label: impl Into<String>, key: impl Into<String>) -> Self {
        let mut row = Self::new(label, "");
        row.key = Some(key.into());
        row
    }

    #[must_use]
    pub const fn with_tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Draw the value muted: a stand-in rather than a value ("Loading…", "None while it is off").
    #[must_use]
    pub const fn muted(mut self) -> Self {
        self.muted = true;
        self
    }

    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    #[must_use]
    pub fn with_link(mut self, intent: Intent) -> Self {
        self.link = Some(intent);
        self
    }

    #[must_use]
    pub fn with_picker(mut self, picker: Option<PropertyPickerView>) -> Self {
        self.picker = picker;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_value_reads_as_a_muted_none() {
        assert!(PropertyRowView::or_none("Skill", None).muted);
        assert!(PropertyRowView::or_none("Skill", Some("  ")).muted);
        let row = PropertyRowView::or_none("Skill", Some("ot-loop"));
        assert_eq!((row.value.as_str(), row.muted), ("ot-loop", false));
    }

    #[test]
    fn builders_set_one_field_each() {
        let row = PropertyRowView::new("Status", "Done").with_tone(Tone::Success);
        assert_eq!(row.tone, Tone::Success);
        assert_eq!(PropertyRowView::at("Created", 5).at_ms, Some(5));
        let keyed = PropertyRowView::shortcut("Next task", "J");
        assert_eq!(
            (keyed.value.as_str(), keyed.key.as_deref()),
            ("", Some("J"))
        );
        assert!(row.with_link(Intent::Refresh).link.is_some());
    }
}
