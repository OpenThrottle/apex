//! Filing a bug report or feature request against apex from the app: the sheet's state and the
//! prefilled GitHub URL of its "Open in browser" button (OT plan 01a27b06).
//!
//! The sheet files through `feedback.file`; the daemon picks the repository (`FEEDBACK_REPO`), a
//! client never does. "Have an agent investigate" instead asks the daemon for a triage thread
//! (`triage.prepare`, plan 01a2c5bb), as Triage an issue in ⌘K does without the sheet, and the app
//! opens it. The browser URL names the same repository, built here so both UIs share it.

use ot_client::domain::{ChatId, FEEDBACK_REPO, FeedbackKind, FiledFeedback, NewFeedback};

use ot_toast::ToastDuration;

use crate::client::Fallible;
use crate::effect::Effect;
use crate::toasts::{Toast, ToastAction};

/// The longest browser URL built, in bytes. GitHub refuses a longer request line.
pub const BROWSER_URL_MAX: usize = 8 * 1024;

/// Ends a body that was cut to fit [`BROWSER_URL_MAX`].
pub const SHORTENED_NOTE: &str = "(Shortened to fit a link: please add the rest here.)";

/// What is said while a triage thread is being prepared.
const PREPARING: &str = "Gathering a report and the source…";
/// One toast at a time speaks for a triage.
const TRIAGE_KEY: &str = "triage";

/// What the sheet's controls do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackInput {
    /// Show the sheet for a new report, replacing one already open.
    Open {
        kind: FeedbackKind,
    },
    SetTitle {
        text: String,
    },
    SetBody {
        text: String,
    },
    /// The "Include app details" checkbox.
    ToggleDiagnostics,
    Submit,
    /// "Open in browser": GitHub's new-issue page with the same text.
    OpenInBrowser,
    /// Open a thread for an agent to investigate, with the open sheet's text if there is one. Nothing
    /// runs until the user sends.
    Investigate,
    Close,
}

/// How a `feedback.file` ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackEvent {
    Filed {
        token: u64,
        result: Fallible<FiledFeedback>,
    },
    /// A `triage.prepare` ended.
    Triaged {
        token: u64,
        result: Fallible<Box<ot_client::TriagePrepared>>,
    },
}

/// The sheet while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSheet {
    pub kind: FeedbackKind,
    pub title: String,
    pub body: String,
    /// On by default.
    pub include_diagnostics: bool,
    /// The text "Include app details" adds, shown on the sheet.
    pub diagnostics_preview: String,
    /// The request in flight, by token.
    submitting: Option<u64>,
    /// An agent's thread is being prepared from this sheet.
    investigating: bool,
    /// Why the last submit failed, shown inline next to "Open in browser".
    pub error: Option<String>,
}

impl FeedbackSheet {
    #[must_use]
    pub fn new(kind: FeedbackKind, diagnostics_preview: String) -> Self {
        Self {
            kind,
            title: String::new(),
            body: String::new(),
            include_diagnostics: true,
            diagnostics_preview,
            submitting: None,
            investigating: false,
            error: None,
        }
    }

    /// A request is in flight, so nothing on the sheet can change.
    #[must_use]
    pub const fn submitting(&self) -> bool {
        self.submitting.is_some() || self.investigating
    }

    /// Whether Submit works: a title, and nothing in flight.
    #[must_use]
    pub fn can_submit(&self) -> bool {
        !self.title.trim().is_empty() && !self.submitting()
    }

    fn diagnostics(&self) -> Option<&str> {
        self.include_diagnostics
            .then_some(self.diagnostics_preview.as_str())
    }
}

/// What the UI draws for the open sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSheetView {
    pub kind: FeedbackKind,
    /// "Report a bug" or "Request a feature".
    pub heading: String,
    pub title: String,
    pub title_placeholder: String,
    pub body: String,
    pub body_placeholder: String,
    pub include_diagnostics: bool,
    /// The exact text "Include app details" adds.
    pub diagnostics_preview: String,
    pub submitting: bool,
    pub can_submit: bool,
    /// Offer "Have an agent investigate": on a bug report.
    pub can_investigate: bool,
    /// What is in flight, in words.
    pub status: Option<String>,
    pub error: Option<String>,
}

impl FeedbackSheet {
    #[must_use]
    pub fn view(&self) -> FeedbackSheetView {
        let (heading, title_placeholder, body_placeholder) = match self.kind {
            FeedbackKind::Bug => (
                "Report a bug",
                "A short summary of the problem",
                "What happened? What steps lead to it, and what did you expect instead?",
            ),
            FeedbackKind::Feature => (
                "Request a feature",
                "A short name for the idea",
                "What are you trying to do, and what would make it easier?",
            ),
        };
        FeedbackSheetView {
            kind: self.kind,
            heading: heading.to_owned(),
            title: self.title.clone(),
            title_placeholder: title_placeholder.to_owned(),
            body: self.body.clone(),
            body_placeholder: body_placeholder.to_owned(),
            include_diagnostics: self.include_diagnostics,
            diagnostics_preview: self.diagnostics_preview.clone(),
            submitting: self.submitting(),
            can_submit: self.can_submit(),
            can_investigate: self.kind == FeedbackKind::Bug,
            status: if self.investigating {
                Some(PREPARING.to_owned())
            } else {
                self.submitting.map(|_| "Filing…".to_owned())
            },
            error: self.error.clone(),
        }
    }
}

/// The sheet and the counter its requests' tokens come from.
#[derive(Debug, Default)]
pub struct Feedback {
    sheet: Option<FeedbackSheet>,
    next_token: u64,
    /// The `triage.prepare` in flight.
    triage: Option<u64>,
    /// Those whose sheet was closed before the answer: the thread they make is not wanted.
    cancelled: Vec<u64>,
}

impl Feedback {
    #[must_use]
    pub const fn sheet(&self) -> Option<&FeedbackSheet> {
        self.sheet.as_ref()
    }

    pub fn input(&mut self, input: FeedbackInput) -> Vec<Effect> {
        match input {
            FeedbackInput::Open { kind } => {
                self.leave_sheet();
                self.sheet = Some(FeedbackSheet::new(kind, diagnostics_preview()));
                Vec::new()
            }
            FeedbackInput::Close => {
                self.leave_sheet();
                self.sheet = None;
                Vec::new()
            }
            FeedbackInput::SetTitle { text } => self.edit(|sheet| sheet.title = text),
            FeedbackInput::SetBody { text } => self.edit(|sheet| sheet.body = text),
            FeedbackInput::ToggleDiagnostics => {
                self.edit(|sheet| sheet.include_diagnostics = !sheet.include_diagnostics)
            }
            FeedbackInput::Submit => self.submit(),
            FeedbackInput::Investigate => self.investigate(None),
            FeedbackInput::OpenInBrowser => self
                .sheet
                .as_ref()
                .map(|sheet| Effect::OpenUrl {
                    url: feedback_browser_url(
                        sheet.kind,
                        &sheet.title,
                        &sheet.body,
                        sheet.diagnostics(),
                    ),
                })
                .into_iter()
                .collect(),
        }
    }

    /// The open sheet goes away: a triage it asked for is cancelled.
    fn leave_sheet(&mut self) {
        if self.sheet.as_ref().is_some_and(|sheet| sheet.investigating) {
            self.cancelled.extend(self.triage.take());
        }
    }

    fn edit(&mut self, change: impl FnOnce(&mut FeedbackSheet)) -> Vec<Effect> {
        if let Some(sheet) = self.sheet.as_mut().filter(|sheet| !sheet.submitting()) {
            change(sheet);
        }
        Vec::new()
    }

    fn submit(&mut self) -> Vec<Effect> {
        let token = self.next_token + 1;
        let Some(sheet) = self.sheet.as_mut().filter(|sheet| sheet.can_submit()) else {
            return Vec::new();
        };
        self.next_token = token;
        sheet.submitting = Some(token);
        sheet.error = None;
        vec![Effect::FileFeedback {
            token,
            feedback: NewFeedback {
                kind: sheet.kind,
                title: sheet.title.trim().to_owned(),
                body: sheet.body.trim().to_owned(),
                include_diagnostics: sheet.include_diagnostics,
            },
        }]
    }

    /// [`FeedbackInput::Investigate`], for a thread that starts on `driver`. One at a time.
    pub fn investigate(&mut self, driver: Option<String>) -> Vec<Effect> {
        if self.triage.is_some() || self.sheet.as_ref().is_some_and(FeedbackSheet::submitting) {
            return Vec::new();
        }
        self.next_token += 1;
        self.triage = Some(self.next_token);
        let (title, body) = match &mut self.sheet {
            Some(sheet) => {
                sheet.investigating = true;
                sheet.error = None;
                (sheet.title.trim().to_owned(), sheet.body.trim().to_owned())
            }
            None => Default::default(),
        };
        let mut effects = vec![Effect::PrepareTriage {
            token: self.next_token,
            title,
            body,
            driver,
        }];
        // The sheet says so itself.
        if self.sheet.is_none() {
            effects.push(Effect::Toast(
                Toast::info(PREPARING)
                    .with_key(TRIAGE_KEY)
                    .with_duration(ToastDuration::Sticky),
            ));
        }
        effects
    }

    /// `triage.prepare` ended: the thread to open, if this is the one waited for.
    fn triaged(
        &mut self,
        token: u64,
        result: Fallible<Box<ot_client::TriagePrepared>>,
    ) -> (Option<ChatId>, Vec<Effect>) {
        if let Some(at) = self.cancelled.iter().position(|t| *t == token) {
            self.cancelled.swap_remove(at);
            let unwanted = result.ok().map(|prepared| Effect::DeleteChat {
                chat_id: prepared.chat.id,
            });
            return (None, unwanted.into_iter().collect());
        }
        if self.triage != Some(token) {
            return (None, Vec::new());
        }
        self.triage = None;
        let sheet = self.sheet.as_mut().filter(|sheet| sheet.investigating);
        match result {
            Ok(prepared) => {
                if sheet.is_some() {
                    self.sheet = None;
                }
                let toast = if prepared.has_source {
                    Toast::success("Nothing runs until you send")
                        .with_body("Say what went wrong, and pick the agent to investigate it.")
                } else {
                    Toast::warning("The agent has no source to read").with_body(prepared.source)
                };
                let toast = toast.with_key(TRIAGE_KEY);
                (Some(prepared.chat.id), vec![Effect::Toast(toast)])
            }
            Err(failure) => {
                if let Some(sheet) = sheet {
                    sheet.investigating = false;
                    sheet.error = Some(failure.message);
                    return (None, Vec::new());
                }
                let toast = Toast::error_from("No triage was started", &failure);
                (None, vec![Effect::Toast(toast.with_key(TRIAGE_KEY))])
            }
        }
    }

    /// Apply `event`: the triage thread to open, if one is ready, and the effects.
    pub fn event(&mut self, event: FeedbackEvent) -> (Option<ChatId>, Vec<Effect>) {
        match event {
            FeedbackEvent::Filed { token, result } => (None, self.filed(token, result)),
            FeedbackEvent::Triaged { token, result } => self.triaged(token, result),
        }
    }

    fn filed(&mut self, token: u64, result: Fallible<FiledFeedback>) -> Vec<Effect> {
        // An answer for a sheet that was closed (or reopened) meanwhile is dropped.
        let Some(sheet) = self
            .sheet
            .as_mut()
            .filter(|sheet| sheet.submitting == Some(token))
        else {
            return Vec::new();
        };
        sheet.submitting = None;
        match result {
            Ok(filed) => {
                self.sheet = None;
                let toast = Toast::success(format!("Filed #{}", filed.number))
                    .with_key("feedback-filed")
                    .with_action("Open", ToastAction::OpenUrl { url: filed.url }, true);
                vec![Effect::Toast(toast)]
            }
            Err(failure) => {
                sheet.error = Some(failure.message);
                Vec::new()
            }
        }
    }
}

/// The app details the sheet shows and a browser report carries. The daemon builds the block of a
/// filed report the same way, adding the OS version it can read.
#[must_use]
pub fn diagnostics_preview() -> String {
    format!(
        "```\nOpenThrottle: {}\nOS: {} ({})\n```",
        ot_api::version::version(),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// GitHub's new-issue page for apex with `title`, `body` and the kind's label filled in. With
/// `diagnostics` the block follows the body, which is cut at a line break when the URL would pass
/// [`BROWSER_URL_MAX`], ending with [`SHORTENED_NOTE`].
#[must_use]
pub fn feedback_browser_url(
    kind: FeedbackKind,
    title: &str,
    body: &str,
    diagnostics: Option<&str>,
) -> String {
    let (owner, name) = FEEDBACK_REPO;
    let head = format!(
        "https://github.com/{owner}/{name}/issues/new?title={}&labels={}&body=",
        encode(title.trim()),
        encode(kind.label()),
    );
    let tail = diagnostics.map(|block| format!("\n\n{block}"));
    let tail = tail.as_deref().unwrap_or("");
    let body = body.trim();
    let budget = BROWSER_URL_MAX.saturating_sub(head.len());
    let full = format!("{body}{tail}");
    if encode(&full).len() <= budget {
        return format!("{head}{}", encode(&full));
    }
    let note = format!("\n\n{SHORTENED_NOTE}{tail}");
    let room = budget.saturating_sub(encode(&note).len());
    // The longest run of whole lines of the body that still fits.
    let mut kept = 0;
    let mut used = 0;
    for (start, line) in line_starts(body) {
        used += encode(line).len();
        if used > room {
            break;
        }
        kept = start + line.len();
    }
    let cut = body[..kept].trim_end();
    format!("{head}{}", encode(&format!("{cut}{note}")))
}

/// Each line of `text` with its offset, the line break kept on the line before it.
fn line_starts(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.split_inclusive('\n').map(move |line| {
        let at = start;
        start += line.len();
        (at, line)
    })
}

/// Percent-encode `text`: everything but the unreserved characters, byte by byte.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientFailure;

    fn url(title: &str, body: &str) -> String {
        feedback_browser_url(FeedbackKind::Bug, title, body, None)
    }

    #[test]
    fn encodes_spaces_reserved_characters_newlines_and_emoji() {
        let url = url("a b&c#d", "line 1\nline 2 🚀");
        assert!(url.starts_with("https://github.com/OpenThrottle/apex/issues/new?title="));
        assert!(url.contains("title=a%20b%26c%23d&"));
        assert!(url.ends_with("&body=line%201%0Aline%202%20%F0%9F%9A%80"));
    }

    #[test]
    fn each_kind_has_its_label() {
        let bug = feedback_browser_url(FeedbackKind::Bug, "t", "", None);
        let feature = feedback_browser_url(FeedbackKind::Feature, "t", "", None);
        assert!(bug.contains("&labels=bug&"));
        assert!(feature.contains("&labels=enhancement&"));
    }

    #[test]
    fn diagnostics_follow_the_body() {
        let url = feedback_browser_url(FeedbackKind::Bug, "t", "text", Some("```\nv\n```"));
        assert!(url.ends_with("&body=text%0A%0A%60%60%60%0Av%0A%60%60%60"));
    }

    #[test]
    fn a_long_body_is_cut_at_a_line_break_with_a_note() {
        let body = (0..2000)
            .map(|n| format!("line number {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diagnostics = diagnostics_preview();
        let url = feedback_browser_url(FeedbackKind::Bug, "t", &body, Some(&diagnostics));
        assert!(url.len() <= BROWSER_URL_MAX);
        assert!(
            url.len() > BROWSER_URL_MAX - 200,
            "cut no earlier than needed"
        );
        let text = url.split("&body=").nth(1).unwrap_or_default();
        assert!(text.contains(&encode(SHORTENED_NOTE)));
        // The diagnostics survive the cut.
        assert!(text.ends_with(&encode(&diagnostics)));
        // The cut text ends on a whole line.
        let before_note = text
            .split(&encode(SHORTENED_NOTE))
            .next()
            .unwrap_or_default();
        let kept = before_note.trim_end_matches("%0A");
        assert!(kept.ends_with(|c: char| c.is_ascii_digit()));
        assert!(
            kept.rsplit("%20")
                .next()
                .is_some_and(|n| n.parse::<u32>().is_ok())
        );
    }

    #[test]
    fn a_short_body_is_not_cut() {
        assert!(!url("t", "short").contains("Shortened"));
    }

    fn open() -> Feedback {
        let mut feedback = Feedback::default();
        feedback.input(FeedbackInput::Open {
            kind: FeedbackKind::Feature,
        });
        feedback
    }

    fn type_in(feedback: &mut Feedback, title: &str, body: &str) {
        feedback.input(FeedbackInput::SetTitle { text: title.into() });
        feedback.input(FeedbackInput::SetBody { text: body.into() });
    }

    #[test]
    fn opens_with_diagnostics_on() {
        let feedback = open();
        let sheet = feedback.sheet().expect("open");
        assert!(sheet.include_diagnostics);
        assert!(sheet.diagnostics_preview.contains("OpenThrottle:"));
    }

    #[test]
    fn submit_is_refused_without_a_title() {
        let mut feedback = open();
        type_in(&mut feedback, "   ", "body");
        assert!(feedback.input(FeedbackInput::Submit).is_empty());
        assert!(!feedback.sheet().expect("open").submitting());
    }

    #[test]
    fn submit_sends_once_and_success_closes_with_a_toast() {
        let mut feedback = open();
        type_in(&mut feedback, " Idea ", "body ");
        let effects = feedback.input(FeedbackInput::Submit);
        let [
            Effect::FileFeedback {
                token,
                feedback: sent,
            },
        ] = effects.as_slice()
        else {
            panic!("expected FileFeedback, got {effects:?}");
        };
        assert_eq!(sent.title, "Idea");
        assert_eq!(sent.body, "body");
        assert_eq!(sent.kind, FeedbackKind::Feature);
        assert!(sent.include_diagnostics);
        assert!(feedback.input(FeedbackInput::Submit).is_empty());
        let token = *token;

        let (_, effects) = feedback.event(FeedbackEvent::Filed {
            token,
            result: Ok(FiledFeedback {
                number: 42,
                url: "https://github.com/OpenThrottle/apex/issues/42".into(),
            }),
        });
        assert!(feedback.sheet().is_none());
        let [Effect::Toast(toast)] = effects.as_slice() else {
            panic!("expected a toast, got {effects:?}");
        };
        assert_eq!(toast.0.title, "Filed #42");
    }

    #[test]
    fn failure_keeps_the_text_and_shows_the_error() {
        let mut feedback = open();
        type_in(&mut feedback, "Idea", "body");
        let effects = feedback.input(FeedbackInput::Submit);
        let [Effect::FileFeedback { token, .. }] = effects.as_slice() else {
            panic!("expected FileFeedback");
        };
        let (_, effects) = feedback.event(FeedbackEvent::Filed {
            token: *token,
            result: Err(ClientFailure::unreachable(
                "Not signed in: run `gh auth login`",
            )),
        });
        assert!(effects.is_empty());
        let sheet = feedback.sheet().expect("still open");
        assert_eq!(
            (sheet.title.as_str(), sheet.body.as_str()),
            ("Idea", "body")
        );
        assert_eq!(
            sheet.error.as_deref(),
            Some("Not signed in: run `gh auth login`")
        );
        assert!(sheet.can_submit(), "can retry");
    }

    #[test]
    fn an_answer_after_closing_is_dropped() {
        let mut feedback = open();
        type_in(&mut feedback, "Idea", "");
        let effects = feedback.input(FeedbackInput::Submit);
        let [Effect::FileFeedback { token, .. }] = effects.as_slice() else {
            panic!("expected FileFeedback");
        };
        feedback.input(FeedbackInput::Close);
        let (_, effects) = feedback.event(FeedbackEvent::Filed {
            token: *token,
            result: Ok(FiledFeedback {
                number: 1,
                url: "https://github.com/OpenThrottle/apex/issues/1".into(),
            }),
        });
        assert!(effects.is_empty());
    }

    #[test]
    fn open_in_browser_emits_the_url_without_diagnostics_when_off() {
        let mut feedback = open();
        type_in(&mut feedback, "Idea", "body");
        feedback.input(FeedbackInput::ToggleDiagnostics);
        let effects = feedback.input(FeedbackInput::OpenInBrowser);
        assert_eq!(
            effects,
            vec![Effect::OpenUrl {
                url: feedback_browser_url(FeedbackKind::Feature, "Idea", "body", None)
            }]
        );
    }

    fn prepared(has_source: bool) -> Box<ot_client::TriagePrepared> {
        let daemon = crate::memory::MemoryDaemon::new(crate::driver::Demo::default());
        let mut prepared = daemon.triage_prepare_now("t", "").expect("prepared");
        prepared.has_source = has_source;
        Box::new(prepared)
    }

    #[test]
    fn investigate_carries_the_sheets_text_and_opens_the_thread() {
        let mut feedback = Feedback::default();
        feedback.input(FeedbackInput::Open {
            kind: FeedbackKind::Bug,
        });
        assert!(feedback.sheet().expect("open").view().can_investigate);
        type_in(&mut feedback, " It hangs ", "On resize. ");
        let effects = feedback.investigate(Some("codex".to_owned()));
        let [
            Effect::PrepareTriage {
                token,
                title,
                body,
                driver,
            },
        ] = effects.as_slice()
        else {
            panic!("expected PrepareTriage, got {effects:?}");
        };
        assert_eq!((title.as_str(), body.as_str()), ("It hangs", "On resize."));
        assert_eq!(driver.as_deref(), Some("codex"));
        let view = feedback.sheet().expect("open").view();
        assert!(view.submitting && !view.can_submit && view.status.is_some());
        assert!(feedback.investigate(None).is_empty(), "one at a time");

        // A failure keeps the text and can be tried again.
        let result = Err(ClientFailure::unreachable("gone"));
        let token = *token;
        let (chat, _) = feedback.event(FeedbackEvent::Triaged { token, result });
        assert_eq!(chat, None);
        let sheet = feedback.sheet().expect("still open");
        assert_eq!(
            (sheet.title.as_str(), sheet.error.as_deref()),
            (" It hangs ", Some("gone"))
        );

        assert_eq!(feedback.investigate(None).len(), 1);
        let ready = prepared(true);
        let id = ready.chat.id;
        let (chat, _) = feedback.event(FeedbackEvent::Triaged {
            token: token + 1,
            result: Ok(ready),
        });
        assert_eq!(chat, Some(id));
        assert!(feedback.sheet().is_none());
    }

    #[test]
    fn investigate_without_a_sheet_speaks_through_one_toast() {
        let mut feedback = Feedback::default();
        let effects = feedback.input(FeedbackInput::Investigate);
        let [Effect::PrepareTriage { token, .. }, Effect::Toast(waiting)] = effects.as_slice()
        else {
            panic!("expected PrepareTriage and a toast, got {effects:?}");
        };
        let (_, effects) = feedback.event(FeedbackEvent::Triaged {
            token: *token,
            result: Ok(prepared(false)),
        });
        let [Effect::Toast(done)] = effects.as_slice() else {
            panic!("expected a toast, got {effects:?}");
        };
        assert_eq!(waiting.key(), done.key());
        assert_eq!(done.0.title, "The agent has no source to read");
    }

    #[test]
    fn closing_the_sheet_cancels_the_investigation() {
        let mut feedback = Feedback::default();
        let bug = FeedbackInput::Open {
            kind: FeedbackKind::Bug,
        };
        feedback.input(bug.clone());
        feedback.investigate(None);
        feedback.input(FeedbackInput::Close);
        feedback.input(bug);
        // Another can start before the first one answers.
        assert_eq!(feedback.investigate(None).len(), 1);
        let unwanted = prepared(true);
        let chat_id = unwanted.chat.id;
        let answer = feedback.event(FeedbackEvent::Triaged {
            token: 1,
            result: Ok(unwanted),
        });
        assert_eq!(answer, (None, vec![Effect::DeleteChat { chat_id }]));
        assert!(feedback.sheet().expect("open").submitting());
    }

    #[test]
    fn a_feature_request_offers_no_investigation() {
        assert!(!open().sheet().expect("open").view().can_investigate);
    }
}
