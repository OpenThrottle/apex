//! Settings › Dictation: where the speech model stands, the button that downloads it, and how
//! dictation has been used.
//!
//! The section is built from the app's [`DictationModel`](crate::dictation_model::DictationModel)
//! view and the usage summary; it holds no state of its own. It is a section of `SettingsView` (its
//! `dictation` field), shaped so later dictation settings (the language, the shortcut, another
//! engine) become more rows of it rather than a new screen.

use crate::common::Tone;
use crate::dictation_model::{DictationModelStatus, DictationModelView};

/// The id of the section, for the UIs' scroll targets: `SettingsView::reveal` names it when the
/// composer's mic sends the user here.
pub const ANCHOR: &str = "settings-dictation";

/// What a UI says when there is no dictation engine.
pub const UNAVAILABLE_NOTE: &str = "On-device dictation needs macOS 26 or iOS 26.";

/// Settings › Dictation, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationSettingsView {
    /// The section's id, a scroll target: [`ANCHOR`].
    pub anchor: String,
    /// The section's heading.
    pub title: String,
    /// A dictation engine is configured. Without one only `unavailable_note` is shown.
    pub available: bool,
    /// Why dictation is not offered here, when it is not.
    pub unavailable_note: Option<String>,
    /// The speech model, for UIs that draw more than the label (a progress bar).
    pub model: DictationModelView,
    /// The model row's title.
    pub model_title: String,
    /// Where the model stands, in a word or two: "Installed", "Downloading 40%".
    pub status_label: String,
    /// The status label's colour.
    pub status_tone: Tone,
    /// One sentence under the status: what it means or what to do.
    pub detail: Option<String>,
    /// The button's label, when there is something to do: "Download" or "Try again".
    pub action_label: Option<String>,
    /// The language the model is for.
    pub language: Option<String>,
    /// How dictation has been used, one line; none before any engine or session.
    pub usage: Option<String>,
}

/// The section for `model`, with an engine (`available`) or without, and its usage line.
#[must_use]
pub fn view(
    available: bool,
    model: DictationModelView,
    usage: Option<String>,
) -> DictationSettingsView {
    let title = "Dictation".to_owned();
    let model_title = "Speech model".to_owned();
    if !available {
        return DictationSettingsView {
            anchor: ANCHOR.to_owned(),
            title,
            available,
            unavailable_note: Some(UNAVAILABLE_NOTE.to_owned()),
            model,
            model_title,
            status_label: "Unavailable".to_owned(),
            status_tone: Tone::Neutral,
            detail: None,
            action_label: None,
            language: None,
            usage,
        };
    }
    let language = model.language.clone();
    let (status_label, status_tone, detail, action_label) = match model.status {
        DictationModelStatus::Unknown => ("Checking…".to_owned(), Tone::Neutral, None, None),
        DictationModelStatus::NotInstalled => (
            "Not installed".to_owned(),
            Tone::Warning,
            Some(
                "Dictation needs a one-time download of Apple's speech model. It runs on this \
                 device: what you say never leaves it."
                    .to_owned(),
            ),
            Some("Download".to_owned()),
        ),
        DictationModelStatus::Downloading => (
            model.percent.map_or_else(
                || "Downloading…".to_owned(),
                |p| format!("Downloading {p}%"),
            ),
            Tone::Active,
            Some("You can keep working while it downloads.".to_owned()),
            None,
        ),
        DictationModelStatus::Installed => (
            "Installed".to_owned(),
            Tone::Success,
            Some("Use the microphone in the chat composer to dictate.".to_owned()),
            None,
        ),
        DictationModelStatus::Unsupported => (
            "Not available".to_owned(),
            Tone::Neutral,
            Some(language.as_ref().map_or_else(
                || "There is no on-device speech model for this device's language yet.".to_owned(),
                |l| format!("There is no on-device speech model for {l} yet."),
            )),
            None,
        ),
        DictationModelStatus::Failed => (
            "Download failed".to_owned(),
            Tone::Danger,
            model.error.clone(),
            Some("Try again".to_owned()),
        ),
    };
    DictationSettingsView {
        anchor: ANCHOR.to_owned(),
        title,
        available,
        unavailable_note: None,
        model_title,
        status_label,
        status_tone,
        detail,
        action_label: action_label.filter(|_| model.can_install),
        language,
        usage,
        model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(status: DictationModelStatus) -> DictationModelView {
        DictationModelView {
            status,
            language: Some("English (United States)".to_owned()),
            can_install: matches!(
                status,
                DictationModelStatus::NotInstalled | DictationModelStatus::Failed
            ),
            ..DictationModelView::default()
        }
    }

    #[test]
    fn without_an_engine_the_section_says_why() {
        let v = view(false, DictationModelView::default(), None);
        assert_eq!(v.unavailable_note.as_deref(), Some(UNAVAILABLE_NOTE));
        assert_eq!(v.action_label, None);
    }

    #[test]
    fn a_missing_model_offers_the_download() {
        let v = view(true, model(DictationModelStatus::NotInstalled), None);
        assert_eq!(v.status_label, "Not installed");
        assert_eq!(v.status_tone, Tone::Warning);
        assert_eq!(v.action_label.as_deref(), Some("Download"));
        assert_eq!(v.language.as_deref(), Some("English (United States)"));
    }

    #[test]
    fn a_download_shows_its_progress_or_a_spinner() {
        let mut m = model(DictationModelStatus::Downloading);
        assert_eq!(view(true, m.clone(), None).status_label, "Downloading…");
        m.percent = Some(40);
        let v = view(true, m, None);
        assert_eq!(v.status_label, "Downloading 40%");
        assert_eq!(v.action_label, None);
    }

    #[test]
    fn a_failure_shows_the_reason_and_a_retry() {
        let mut m = model(DictationModelStatus::Failed);
        m.error = Some("The network connection was lost.".to_owned());
        let v = view(true, m, None);
        assert_eq!(v.status_tone, Tone::Danger);
        assert_eq!(
            v.detail.as_deref(),
            Some("The network connection was lost.")
        );
        assert_eq!(v.action_label.as_deref(), Some("Try again"));
    }

    #[test]
    fn installed_and_unsupported_offer_nothing_to_do() {
        let v = view(
            true,
            model(DictationModelStatus::Installed),
            Some("2 sessions".to_owned()),
        );
        assert_eq!(v.status_tone, Tone::Success);
        assert_eq!(v.action_label, None);
        assert_eq!(v.usage.as_deref(), Some("2 sessions"));
        let v = view(true, model(DictationModelStatus::Unsupported), None);
        assert_eq!(
            v.detail.as_deref(),
            Some("There is no on-device speech model for English (United States) yet.")
        );
    }
}
