//! How much of a turn's work the thread shows: one choice for every thread, kept with the other
//! view preferences (`ChatPrefs::activity_visibility`).
//!
//! What the user has to act on or know went wrong shows in every mode: permission cards,
//! questions, refused tools, warnings, errors, usage limits, and the whole of a turn that failed or
//! was cancelled. A turn that hid something says so in one line, which opens that turn without
//! changing the choice.

use serde::{Deserialize, Serialize};

use super::Item;

/// What the thread shows of a turn's work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityVisibility {
    /// Every activity line, whole.
    #[default]
    ShowAll,
    /// Activity lines list only the steps that failed or are still running.
    HideSuccessful,
    /// No activity lines.
    HideAll,
    /// The prompt and the final reply of each finished turn.
    Zen,
}

impl ActivityVisibility {
    pub const ALL: [Self; 4] = [
        Self::ShowAll,
        Self::HideSuccessful,
        Self::HideAll,
        Self::Zen,
    ];

    /// What the view menu calls it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ShowAll => "Show all",
            Self::HideSuccessful => "Hide successful",
            Self::HideAll => "Hide all",
            Self::Zen => "Zen",
        }
    }

    /// The stable name in a command id or a script step.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::ShowAll => "show-all",
            Self::HideSuccessful => "hide-successful",
            Self::HideAll => "hide-all",
            Self::Zen => "zen",
        }
    }
}

/// The quiet line of a turn that hid something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenView {
    /// "12 steps hidden", or "Hide 12 steps" once opened.
    pub label: String,
    /// The turn is showing everything: the line hides it again.
    pub open: bool,
    /// Draw the line before the turn's item at this index (`items.len()` is after the last).
    pub at: u32,
}

/// What a turn left out.
#[derive(Debug, Default)]
pub(super) struct Hidden {
    /// The mode that decided it.
    pub mode: ActivityVisibility,
    pub steps: usize,
    pub messages: usize,
    /// Visuals, apps and delegated-agent cards.
    pub cards: usize,
    /// Where the first of them would be, as an index into the turn's items.
    pub at: Option<usize>,
}

impl Hidden {
    pub(super) fn mark(&mut self, at: usize) {
        self.at = Some(self.at.map_or(at, |first| first.min(at)));
    }

    /// "12 steps and 2 messages"; none when nothing is hidden.
    fn what(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.steps, "step"),
            (self.messages, "message"),
            (self.cards, "card"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}{}", if n == 1 { "" } else { "s" }))
        .collect();
        let (last, rest) = parts.split_last()?;
        Some(if rest.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", rest.join(", "))
        })
    }

    pub(super) fn view(&self, open: bool, items: usize) -> Option<HiddenView> {
        let what = self.what()?;
        Some(HiddenView {
            label: if open {
                format!("Hide {what}")
            } else {
                format!("{what} hidden")
            },
            open,
            at: u32::try_from(self.at.unwrap_or(0).min(items)).unwrap_or(u32::MAX),
        })
    }
}

/// Where the final reply starts in a finished turn's items: the last stretch of text with no
/// thought or tool call inside it. `items.len()` when the turn has no text.
pub(super) fn reply_start(items: &[Item]) -> usize {
    let mut start = items.len();
    for (index, item) in items.iter().enumerate().rev() {
        match item {
            Item::Text { .. } => start = index,
            Item::Thinking { .. } | Item::Tool { .. } if start < items.len() => break,
            _ => {}
        }
    }
    start
}
