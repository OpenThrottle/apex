//! A secret the user adds without being asked (plan 01a2c5bb): `/secret NAME`, Add a secret in the +
//! menu and in the palette open a sheet for its name and its value, and adding it makes the chip a
//! pasted key gets ([`super::pasted_keys`]), already confirmed.
//!
//! `/secret` is the app's on every agent, and never reaches one. Nothing typed after the name is taken
//! as the value: it leaves the draft as soon as it is there, and no draft is saved with a `/secret`
//! line in it. The value typed in the sheet is the UI's alone until [`PastedKeysInput::Add`].

use std::borrow::Cow;

use ot_client::domain::secret_reference::{check_reference, is_reference};
use ot_client::domain::secret_shape::{known_key, looks_like_token};
use ot_client::domain::{MIN_SCRUBBED_CHARS, corrected_secret_name};
use ot_client::{ComposerDraftTarget, SecretText};

use super::{ComposerScreen, OFFLINE_REASON};
use crate::composer_editor::{PastedKey, utf16_len};
use crate::effect::Effect;
use crate::secrets_settings::CredentialCheckView;

/// The command, without its slash.
pub(super) const NAME: &str = "secret";

/// What the reference's chip calls it.
const REFERENCE_LABEL: &str = "1Password reference";

/// The open sheet, ready to draw. What is typed in it is not here: [`secret_sheet_fields`] says how
/// that looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretSheetView {
    /// Another one is another sheet, with empty fields.
    pub id: String,
    /// What the name field starts with.
    pub name: String,
    /// Why something the user typed is gone from the message.
    pub notice: Option<String>,
    /// Why nothing can be added here now.
    pub problem: Option<String>,
    /// Who can read it, and how long it is kept.
    pub limit: String,
    /// How the 1Password references typed so far were checked.
    pub checks: Vec<CredentialCheckView>,
    /// This device may have a reference checked.
    pub can_check: bool,
}

/// How the sheet looks with what is typed in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretSheetFieldsView {
    /// The name it gets when the one typed cannot be one, or what is wrong with it.
    pub name_note: Option<String>,
    pub value_note: Option<String>,
    /// Both are there. The reference's own state (`credential_field`) comes on top.
    pub ready: bool,
}

/// How the sheet looks with `name` and `value` in it.
#[must_use]
pub fn secret_sheet_fields(name: &str, value: &str) -> SecretSheetFieldsView {
    let given = name.trim();
    let corrected = name_of(given);
    let name_note = if given.is_empty() {
        None
    } else if looks_like_token(given) {
        Some("This looks like a key. Its place is the field below.".to_owned())
    } else {
        match &corrected {
            None => Some("Use letters, digits and underscores.".to_owned()),
            Some(name) if name != given => Some(format!("It will be added as {name}.")),
            Some(_) => None,
        }
    };
    let short = !value.trim().is_empty()
        && !is_reference(value)
        && value.chars().count() < MIN_SCRUBBED_CHARS;
    SecretSheetFieldsView {
        name_note,
        value_note: short.then(|| {
            format!(
                "Shorter than {MIN_SCRUBBED_CHARS} characters: OpenThrottle will not hide it if the agent prints it."
            )
        }),
        ready: corrected.is_some() && !value.trim().is_empty(),
    }
}

/// The name a secret called `text` gets. A key is not a name: names are in the chat.
fn name_of(text: &str) -> Option<String> {
    corrected_secret_name(text).filter(|_| !looks_like_token(text.trim()))
}

/// The sheet while it is open.
#[derive(Clone, Debug)]
pub(super) struct SecretSheet {
    id: u64,
    target: ComposerDraftTarget,
    name: String,
    /// More than a name was typed.
    cleared: bool,
}

/// A `/secret` in a text. Offsets are bytes.
struct Command<'a> {
    start: usize,
    /// Of its line.
    line_end: usize,
    name: &'a str,
    name_end: usize,
}

/// The first `/secret` of `text`: one that starts a line, or one inside a line before a name
/// written as a variable's (or a key), so that a sentence about `/secret` stays one.
fn find(text: &str) -> Option<Command<'_>> {
    text.match_indices('/').find_map(|(start, _)| {
        let before = &text[..start];
        if !before.is_empty() && !before.ends_with(char::is_whitespace) {
            return None;
        }
        let word = text.get(start + 1..start + 1 + NAME.len())?;
        let args = &text[start + 1 + NAME.len()..];
        if !word.eq_ignore_ascii_case(NAME)
            || !(args.is_empty() || args.starts_with(char::is_whitespace))
        {
            return None;
        }
        let line = args.split('\n').next().unwrap_or_default();
        let given = line.trim_start();
        let name = given
            .split(|c: char| c.is_whitespace() || matches!(c, '=' | ':'))
            .next()
            .unwrap_or_default();
        let leads = before
            .rsplit('\n')
            .next()
            .is_none_or(|line| line.trim().is_empty());
        if !leads && !is_variable(name) && !looks_like_token(name) {
            return None;
        }
        let line_end = text.len() - args.len() + line.len();
        Some(Command {
            start,
            line_end,
            name,
            name_end: line_end - given.len() + name.len(),
        })
    })
}

fn is_variable(name: &str) -> bool {
    name.len() >= 3
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// `text` without its `/secret` lines: what may be saved of a draft.
pub(super) fn without_commands(text: &str) -> Cow<'_, str> {
    let mut text = Cow::Borrowed(text);
    while let Some(command) = find(&text) {
        let rest = format!("{}{}", &text[..command.start], &text[command.line_end..]);
        text = Cow::Owned(rest);
    }
    text
}

/// A `/secret` taken out of a draft.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Taken {
    draft: String,
    /// Where it was, in UTF-16 units.
    caret: u32,
    /// Empty when there was none, or a key in its place.
    name: String,
    /// There was more than a name.
    cleared: bool,
}

/// Take the `/secret` out of `text`, the draft that was `previous`, once its name is followed by
/// anything: a space will do, so that the value is typed in the sheet. Everything that came after
/// it goes too, more lines of a pasted value among it, but not the lines `previous` ended with.
pub(super) fn take_typed(text: &str, previous: &str) -> Option<Taken> {
    let command = find(text)?;
    let mut kept = text.len();
    for (new, old) in text.rsplit('\n').zip(previous.rsplit('\n')) {
        // The line break before the line is kept with it.
        let Some(from) = kept.checked_sub(new.len() + 1) else {
            break;
        };
        if new != old || from < command.line_end {
            break;
        }
        kept = from;
    }
    let over = command.name_end < kept || looks_like_token(command.name);
    (over && !command.name.is_empty()).then(|| take(text, &command, kept))
}

/// Take the `/secret` out of `text`, finished or not: what sending it does.
pub(super) fn take_sent(text: &str) -> Option<Taken> {
    let command = find(text)?;
    Some(take(text, &command, command.line_end))
}

/// `text` without what is between the command's start and `kept`.
fn take(text: &str, command: &Command<'_>, kept: usize) -> Taken {
    let key = looks_like_token(command.name);
    let after = text[command.name_end..kept]
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '=' | ':'));
    let before = text[..command.start].trim_end();
    let rest = &text[kept..];
    let rest = if before.is_empty() {
        rest.trim_start_matches('\n')
    } else {
        rest
    };
    Taken {
        draft: format!("{before}{rest}"),
        caret: utf16_len(before),
        name: if key {
            String::new()
        } else {
            command.name.to_owned()
        },
        cleared: key || !after.is_empty(),
    }
}

impl ComposerScreen {
    /// Open the sheet, with `name` in it. An open one stays as it is.
    pub(super) fn open_secret_sheet(&mut self, name: String, cleared: bool) {
        let target = self.draft_target();
        if let Some(sheet) = &mut self.keys.sheet {
            sheet.cleared |= cleared;
            return;
        }
        self.attachment_seq += 1;
        self.keys.sheet = Some(SecretSheet {
            id: self.attachment_seq,
            target,
            name,
            cleared,
        });
    }

    /// The draft had a `/secret`: it goes on without it, and the sheet opens.
    pub(super) fn secret_taken(&mut self, taken: Taken) {
        self.slash.take();
        self.error = None;
        self.set_draft_from_app(taken.draft, taken.caret);
        self.open_secret_sheet(taken.name, taken.cleared);
    }

    /// Whether the draft has a `/secret`, which a send runs in the app.
    pub(super) fn has_secret_command(&self) -> bool {
        find(&self.draft).is_some()
    }

    /// Run the draft's `/secret` in place of sending it. Whether there was one.
    pub(crate) fn run_secret_command(&mut self) -> bool {
        let Some(taken) = take_sent(&self.draft) else {
            return false;
        };
        self.secret_taken(taken);
        true
    }

    /// Another draft may be on screen: the sheet was for the one it was opened on.
    pub(super) fn keep_secret_sheet(&mut self) {
        let target = self.draft_target();
        self.keys.sheet.take_if(|sheet| sheet.target != target);
    }

    /// How the references typed in credential fields were checked, for the sheet. The app calls this
    /// after every event.
    pub(crate) fn set_credential_checks(
        &mut self,
        checks: Vec<CredentialCheckView>,
        can_check: bool,
    ) {
        self.keys.checks = checks;
        self.keys.can_check = can_check;
    }

    pub(super) fn secret_sheet_view(&self) -> Option<SecretSheetView> {
        let sheet = self.keys.sheet.as_ref()?;
        let problem = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.read_only() {
            Some(self.read_only_reason())
        } else if self.sending.is_some() {
            Some("Wait until the message is sent".to_owned())
        } else if !self.can_secure_keys() {
            Some("The OpenThrottle there is too old to keep a secret in a file".to_owned())
        } else {
            None
        };
        Some(SecretSheetView {
            id: sheet.id.to_string(),
            name: sheet.name.clone(),
            notice: sheet.cleared.then(|| {
                "A value is never taken from the message: what you typed after /secret was cleared, and was not saved or sent. Enter it here.".to_owned()
            }),
            problem,
            limit: "It goes in a private file, kept for 24 hours, and stays out of the chat. The agent can read the file, and what it reads goes to its model provider.".to_owned(),
            checks: self.keys.checks.clone(),
            can_check: self.keys.can_check,
        })
    }

    /// Make the secret a chip and secure it, as its user has confirmed it by adding it.
    pub(super) fn add_secret(&mut self, name: &str, value: &SecretText) -> Vec<Effect> {
        if self.keys.sheet.is_none() || !self.can_secure_now() {
            return Vec::new();
        }
        let text = value.expose();
        let Some(name) = name_of(name).filter(|_| !text.trim().is_empty()) else {
            return Vec::new();
        };
        let (label, value) = if is_reference(text) {
            match check_reference(text) {
                Ok(reference) => (REFERENCE_LABEL, reference.to_owned()),
                Err(_) => return Vec::new(),
            }
        } else {
            let label = known_key(text.trim()).map_or("Secret", |kind| kind.label());
            (label, text.to_owned())
        };
        self.keys.sheet = None;
        let local = self.add_key(
            PastedKey {
                name,
                label: label.to_owned(),
                value: SecretText::new(value),
                line: SecretText::new(String::new()),
            },
            false,
        );
        self.secure_keys(Some(local))
    }
}

#[cfg(test)]
mod tests;
