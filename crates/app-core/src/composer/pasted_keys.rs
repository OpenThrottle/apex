//! API keys pasted into the composer (plan 01a2c5bb). Each is a chip instead of text, and its value
//! is here and nowhere else: `otd` saves drafts, so it never goes in one, and it is lost when the app
//! quits. Nothing is sent until the user secures the chips.
//!
//! In a thread, securing writes the files at once (`chat.secrets.add`) and puts a line for each, with
//! its name and path, at the end of the draft. A new thread has no id for the files to belong to, so
//! its chips are only marked, and go with the first message (`chat.startWithSecrets`).

use ot_client::domain::secret_reference::is_reference;
use ot_client::domain::secret_shape::{key_hint, known_key};
use ot_client::domain::{ChatSecretFile, is_secret_name, secret_file_reference};
use ot_client::{ComposerDraftTarget, NewChatSecret, SecretText};

use super::ComposerScreen;
use super::drafts::NewSlot;
use super::secret_sheet::SecretSheet;
use crate::client::{ClientFailure, FailureKind};
use crate::composer_editor::{self, PastedKey};
use crate::effect::Effect;
use crate::secrets_settings::CredentialCheckView;

/// What the user does with the pasted keys. `key_id` is a [`PastedKeyView::id`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PastedKeysInput {
    /// `composer_editor::paste_action` found these.
    Pasted {
        keys: Vec<PastedKey>,
    },
    /// Show the value, or hide it.
    Reveal {
        key_id: String,
        shown: bool,
    },
    Rename {
        key_id: String,
        name: String,
    },
    /// The chip wins over whatever else has its name: another chip, or a file of the thread.
    Replace {
        key_id: String,
    },
    Remove {
        key_id: String,
    },
    /// Put the line in the draft after all. The UI asks first.
    PasteAsIs {
        key_id: String,
    },
    Secure {
        key_id: String,
    },
    SecureAll,
    /// Add a secret by hand: open the sheet ([`super::SecretSheetView`]).
    OpenSheet,
    CloseSheet,
    /// The sheet's Add: the value, or an `op://` reference, which `otd` resolves when it makes the file.
    Add {
        name: String,
        value: SecretText,
    },
}

/// A pasted key's chip, ready to draw. The value is in it only while the user has it shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedKeyView {
    pub id: String,
    pub name: String,
    /// "Stripe secret key".
    pub label: String,
    /// The value masked: `sk_live_…a1b2`. A 1Password reference is shown whole.
    pub hint: String,
    /// It is a 1Password reference, so there is nothing to show or hide.
    pub reference: bool,
    /// It was pasted, so it can be pasted as it is after all.
    pub pasted: bool,
    /// The value, while it is shown.
    pub shown: Option<SecretText>,
    /// "Not secured", "Securing…", or that it goes with the message.
    pub status: String,
    pub secured: bool,
    /// Why it cannot be secured under its name.
    pub problem: Option<String>,
    /// The name is taken: `PastedKeysInput::Replace` gives it to this one.
    pub can_replace: bool,
    pub can_secure: bool,
    /// It can be renamed and removed, and pasted as it is.
    pub can_change: bool,
}

/// The pasted keys on the draft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PastedKeysView {
    pub keys: Vec<PastedKeyView>,
    /// Why the message cannot go, or what will happen to the keys when it does.
    pub note: String,
    /// "Secure all", or "Secure key" for one; none when all are.
    pub secure_label: Option<String>,
    pub can_secure: bool,
    /// Why the last try failed.
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Open,
    /// `chat.secrets.add` is on its way.
    Securing,
    /// A new thread's: it goes with the first message.
    Marked,
}

/// One key. `Debug` shows neither its value nor its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeyChip {
    local: u64,
    /// The draft it is on.
    target: ComposerDraftTarget,
    key: PastedKey,
    state: State,
    /// Take the place of the thread's file of this name.
    replace: bool,
    shown: bool,
    /// Or added in the sheet.
    pasted: bool,
}

/// Every draft's pasted keys, and the sheet that adds one.
#[derive(Debug, Default)]
pub(super) struct PastedKeys {
    chips: Vec<KeyChip>,
    error: Option<String>,
    /// This app's own daemon can take secrets.
    daemon: bool,
    /// The daemon of the thread on screen can, once its session says so.
    thread: Option<bool>,
    /// The names of the thread's live secret files.
    live: Vec<String>,
    pub(super) sheet: Option<SecretSheet>,
    pub(super) checks: Vec<CredentialCheckView>,
    pub(super) can_check: bool,
}

impl PastedKeys {
    /// Another draft is on screen: nothing stays shown.
    pub(super) fn left(&mut self) {
        self.error = None;
        self.thread = None;
        self.live.clear();
        for chip in &mut self.chips {
            chip.shown = false;
        }
    }

    pub(super) const fn set_daemon(&mut self, takes: bool) {
        self.daemon = takes;
    }

    /// Take the chips of `target` out.
    pub(super) fn take(&mut self, target: ComposerDraftTarget) -> Vec<KeyChip> {
        self.error = None;
        let taken = |chip: &mut KeyChip| chip.target == target;
        self.chips.extract_if(.., taken).collect()
    }

    /// Put discarded chips back, unless the draft has others now.
    pub(super) fn restore(&mut self, chips: Vec<KeyChip>) -> bool {
        let Some(target) = chips.first().map(|chip| chip.target) else {
            return false;
        };
        if self.chips.iter().any(|chip| chip.target == target) {
            return false;
        }
        self.chips.extend(chips);
        true
    }
}

fn too_old(failure: &ClientFailure) -> String {
    if failure.kind == FailureKind::MethodNotFound {
        "The OpenThrottle there is too old to keep a key in a file. Nothing was sent.".to_owned()
    } else {
        failure.message.clone()
    }
}

impl ComposerScreen {
    /// The thread on screen: whether its daemon takes secrets, and its live files. The app calls
    /// this after every event; `None` while its session is not loaded.
    pub(crate) fn set_thread_secrets(&mut self, session: Option<(bool, &[ChatSecretFile])>) {
        let (takes, files) = session.unzip();
        self.keys.thread = takes;
        let files = files.unwrap_or_default();
        self.keys.live = files.iter().map(|file| file.name.clone()).collect();
    }

    fn shown_keys(&self) -> impl Iterator<Item = &KeyChip> {
        let target = self.draft_target();
        self.keys.chips.iter().filter(move |c| c.target == target)
    }

    pub(super) fn has_keys(&self) -> bool {
        self.shown_keys().next().is_some()
    }

    /// Whether a pasted key becomes a chip here. Also while a message is being sent, so that none gets
    /// into the draft then.
    pub(super) fn can_secure_keys(&self) -> bool {
        let daemon = self.keys.daemon;
        let takes = match self.chat_id {
            Some(_) => self.keys.thread.unwrap_or(daemon),
            None => daemon,
        };
        self.online && takes && !self.read_only()
    }

    /// Why `chip` cannot be secured under its name, and whether replacing helps.
    fn key_problem(&self, chip: &KeyChip) -> Option<(String, bool)> {
        let name = &chip.key.name;
        if !is_secret_name(name) {
            let why = "A name is 1 to 64 letters, digits and underscores.";
            return Some((why.to_owned(), false));
        }
        // The later one asks: the earlier is the existing one.
        let twice = self
            .shown_keys()
            .take_while(|other| other.local != chip.local)
            .any(|other| other.key.name == *name);
        if twice {
            let why = format!("Another key here is called {name}. Rename this one, or replace it.");
            return Some((why, true));
        }
        (!chip.replace && self.chat_id.is_some() && self.keys.live.contains(name)).then(|| {
            let why = format!(
                "This thread already has a secret called {name}. Rename this one, or replace it."
            );
            (why, true)
        })
    }

    /// Why the draft's keys hold its message back.
    pub(super) fn keys_block(&self) -> Option<String> {
        let open = self
            .shown_keys()
            .filter(|chip| chip.state != State::Marked || self.key_problem(chip).is_some())
            .count();
        match open {
            0 => None,
            1 => Some("Secure the key before you send".to_owned()),
            _ => Some("Secure the keys before you send".to_owned()),
        }
    }

    pub(super) fn pasted_keys_view(&self) -> PastedKeysView {
        let keys: Vec<PastedKeyView> = self
            .shown_keys()
            .map(|chip| {
                let problem = self.key_problem(chip);
                let open = chip.state == State::Open;
                let value = chip.key.value.expose();
                let reference = is_reference(value);
                PastedKeyView {
                    id: chip.local.to_string(),
                    name: chip.key.name.clone(),
                    label: chip.key.label.clone(),
                    hint: if reference {
                        value.to_owned()
                    } else if known_key(value).is_some() {
                        key_hint(value)
                    } else {
                        // A password: nothing of it.
                        "\u{2022}".repeat(8)
                    },
                    reference,
                    pasted: chip.pasted,
                    shown: chip.shown.then(|| chip.key.value.clone()),
                    status: match chip.state {
                        _ if problem.is_some() => "Needs another name",
                        State::Open => "Not secured",
                        State::Securing => "Securing\u{2026}",
                        State::Marked => "Secured when you send",
                    }
                    .to_owned(),
                    secured: chip.state == State::Marked && problem.is_none(),
                    can_replace: problem.as_ref().is_some_and(|(_, replace)| *replace),
                    can_secure: open && problem.is_none() && self.can_secure_now(),
                    can_change: chip.state != State::Securing && self.sending.is_none(),
                    problem: problem.map(|(why, _)| why),
                }
            })
            .collect();
        if keys.is_empty() {
            return PastedKeysView::default();
        }
        let open = self.shown_keys().filter(|c| c.state == State::Open).count();
        PastedKeysView {
            note: self.keys_note(&keys),
            secure_label: (open > 0).then(|| {
                let label = if keys.len() == 1 {
                    "Secure key"
                } else {
                    "Secure all"
                };
                label.to_owned()
            }),
            can_secure: open > 0
                && self.can_secure_now()
                && keys.iter().all(|key| key.problem.is_none()),
            error: self.keys.error.clone(),
            keys,
        }
    }

    /// Why the message waits, or what sending does; and always who can read the keys.
    fn keys_note(&self, keys: &[PastedKeyView]) -> String {
        if let Some(key) = keys.iter().find(|key| key.problem.is_some()) {
            return format!("{} needs another name before you can send.", key.name);
        }
        let (stay, files) = if keys.len() == 1 {
            ("It stays", "the file")
        } else {
            ("They stay", "the files")
        };
        let first = self
            .keys_block()
            .unwrap_or_else(|| "Goes in a private file when you send".to_owned());
        format!(
            "{first}. {stay} out of the chat, but the agent can read {files}, and what it reads goes to its model provider."
        )
    }

    pub(super) fn can_secure_now(&self) -> bool {
        self.can_secure_keys() && self.sending.is_none()
    }

    pub(super) fn keys_input(&mut self, input: PastedKeysInput) -> Vec<Effect> {
        let (key_id, input) = match input {
            PastedKeysInput::Pasted { keys } => {
                self.keys_pasted(keys);
                return Vec::new();
            }
            PastedKeysInput::SecureAll => return self.secure_keys(None),
            PastedKeysInput::OpenSheet => {
                self.open_secret_sheet(String::new(), false);
                return Vec::new();
            }
            PastedKeysInput::CloseSheet => {
                self.keys.sheet = None;
                return Vec::new();
            }
            PastedKeysInput::Add { name, value } => return self.add_secret(&name, &value),
            PastedKeysInput::Secure { ref key_id }
            | PastedKeysInput::Reveal { ref key_id, .. }
            | PastedKeysInput::Rename { ref key_id, .. }
            | PastedKeysInput::Replace { ref key_id }
            | PastedKeysInput::Remove { ref key_id }
            | PastedKeysInput::PasteAsIs { ref key_id } => (key_id.parse::<u64>(), input),
        };
        let Ok(local) = key_id else {
            return Vec::new();
        };
        if matches!(input, PastedKeysInput::Secure { .. }) {
            return self.secure_keys(Some(local));
        }
        let target = self.draft_target();
        let sending = self.sending.is_some();
        let Some(at) = self
            .keys
            .chips
            .iter()
            .position(|chip| chip.local == local && chip.target == target)
        else {
            return Vec::new();
        };
        let chip = &mut self.keys.chips[at];
        if let PastedKeysInput::Reveal { shown, .. } = input {
            chip.shown = shown;
            return Vec::new();
        }
        if sending || chip.state == State::Securing {
            return Vec::new();
        }
        self.keys.error = None;
        match input {
            PastedKeysInput::Rename { name, .. } => {
                name.trim().clone_into(&mut chip.key.name);
                chip.replace = false;
            }
            PastedKeysInput::Replace { .. } => {
                chip.replace = true;
                let name = chip.key.name.clone();
                self.keys.chips.retain(|other| {
                    other.local == local
                        || other.target != target
                        || other.key.name != name
                        || other.state == State::Securing
                });
            }
            PastedKeysInput::Remove { .. } => {
                self.keys.chips.remove(at);
            }
            PastedKeysInput::PasteAsIs { .. } if self.keys.chips[at].pasted => {
                let line = self.keys.chips.remove(at).key.line;
                self.insert_token(line.expose());
            }
            _ => {}
        }
        Vec::new()
    }

    fn keys_pasted(&mut self, keys: Vec<PastedKey>) {
        for key in keys {
            self.add_key(key, true);
        }
    }

    /// Put `key` on the draft, and its chip's id. The same key again is the chip there is.
    pub(super) fn add_key(&mut self, key: PastedKey, pasted: bool) -> u64 {
        self.keys.error = None;
        let known = self
            .shown_keys()
            .find(|chip| chip.key.name == key.name && chip.key.value == key.value);
        if let Some(chip) = known {
            return chip.local;
        }
        self.attachment_seq += 1;
        self.keys.chips.push(KeyChip {
            local: self.attachment_seq,
            target: self.draft_target(),
            key,
            state: State::Open,
            replace: false,
            shown: false,
            pasted,
        });
        self.attachment_seq
    }

    /// Secure the key `only`, or every one.
    pub(super) fn secure_keys(&mut self, only: Option<u64>) -> Vec<Effect> {
        if !self.can_secure_now() {
            return Vec::new();
        }
        let wanted: Vec<KeyChip> = self
            .shown_keys()
            .filter(|chip| chip.state == State::Open && only.is_none_or(|id| chip.local == id))
            .cloned()
            .collect();
        if wanted.is_empty() || wanted.iter().any(|chip| self.key_problem(chip).is_some()) {
            return Vec::new();
        }
        self.keys.error = None;
        let chat = self.chat_id;
        let locals: Vec<u64> = wanted.iter().map(|chip| chip.local).collect();
        let to = if chat.is_some() {
            State::Securing
        } else {
            State::Marked
        };
        self.set_key_state(&locals, to);
        chat.map_or_else(Vec::new, |chat_id| {
            vec![Effect::SecureKeys {
                chat_id,
                locals,
                secrets: wanted.into_iter().map(given).collect(),
            }]
        })
    }

    fn set_key_state(&mut self, locals: &[u64], state: State) {
        for chip in &mut self.keys.chips {
            if locals.contains(&chip.local) {
                chip.state = state;
                chip.shown = false;
            }
        }
    }

    /// `chat.secrets.add` answered for the chips `locals`: each becomes a line of the draft they were
    /// on, which may no longer be the one on screen.
    pub(super) fn keys_secured(
        &mut self,
        locals: &[u64],
        result: Result<Vec<ChatSecretFile>, ClientFailure>,
    ) {
        let files = match result {
            Ok(files) => files,
            Err(failure) => {
                self.set_key_state(locals, State::Open);
                self.keys.error = Some(too_old(&failure));
                return;
            }
        };
        let Some(target) = self
            .keys
            .chips
            .iter()
            .find(|chip| locals.contains(&chip.local))
            .map(|chip| chip.target)
        else {
            return;
        };
        self.keys.chips.retain(|chip| !locals.contains(&chip.local));
        let lines: Vec<String> = files
            .iter()
            .map(|file| secret_file_reference(&file.name, &file.path))
            .collect();
        let lines = lines.join("\n");
        let with_lines = |draft: &str| match draft.trim_end() {
            "" => format!("{lines}\n"),
            draft => format!("{draft}\n\n{lines}\n"),
        };
        if target == self.draft_target() {
            let draft = with_lines(&self.draft);
            // Typing goes on where it was.
            let end = composer_editor::utf16_len(self.draft.trim_end());
            let caret = self.caret.unwrap_or(end).min(end);
            self.set_draft_from_app(draft, caret);
            return;
        }
        match target {
            ComposerDraftTarget::Chat { chat_id } => {
                let draft = self.drafts.entry(chat_id).or_default();
                *draft = with_lines(draft);
            }
            ComposerDraftTarget::New { .. } | ComposerDraftTarget::Link { .. } => {
                let draft = self.new_drafts.entry(NewSlot::of(target)).or_default();
                *draft = with_lines(draft);
            }
        }
        self.note_target(target);
    }

    /// The secrets that go with a new thread's first message.
    pub(super) fn keys_to_send(&self) -> Vec<NewChatSecret> {
        if self.chat_id.is_some() {
            return Vec::new();
        }
        self.shown_keys().cloned().map(given).collect()
    }

    /// Why a send that had keys failed.
    pub(super) fn send_failure(&self, failure: &ClientFailure) -> String {
        if self.keys_to_send().is_empty() {
            failure.message.clone()
        } else {
            too_old(failure)
        }
    }
}

fn given(chip: KeyChip) -> NewChatSecret {
    NewChatSecret {
        name: chip.key.name,
        value: chip.key.value,
        replace: chip.replace,
    }
}

#[cfg(test)]
mod tests;
