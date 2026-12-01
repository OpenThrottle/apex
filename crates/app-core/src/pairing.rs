//! Pairing this phone with a daemon (ADR-10): paste or scan the code the desktop shows, and
//! exchange its one-time secret for a device token.
//!
//! The model is a plain state machine like the others: `update(event)` returns the [`Effect`]s to
//! perform, `view()` flattens the state. [`complete`] performs the one effect (the network
//! exchange) and says how it went as the next event. Once it has succeeded, the app keeps the
//! [`Credentials`] (the token goes in the iOS Keychain) and connects with
//! [`crate::driver::Source::Remote`].

use ot_client::{OtApiClient, PairingPayload};

use crate::client::{ClientFailure, FailureKind};

/// What a successful pairing leaves the phone with. Keep all of it: the token is shown once.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    /// The bearer token, `<device id>.<secret>`. A secret: store it in the Keychain.
    pub token: String,
    pub device_id: String,
    pub device_name: String,
    /// The certificate fingerprint to pin, 64 lower-case hex characters.
    pub fingerprint: String,
    /// `host:port` addresses to try, in order.
    pub addresses: Vec<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("token", &"<redacted>")
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("fingerprint", &self.fingerprint)
            .field("addresses", &self.addresses)
            .finish()
    }
}

/// What can happen to the pairing screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The code text changed (typed, pasted, or scanned).
    PayloadChanged(String),
    NameChanged(String),
    Submit,
    Succeeded(Credentials),
    Failed(String),
    /// Back to the form, keeping what was typed.
    StartOver,
}

/// What the screen asks the app to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Run [`complete`] and report the result.
    Complete {
        payload: PairingPayload,
        device_name: String,
    },
}

#[derive(Debug)]
enum Phase {
    Editing,
    Pairing,
    Failed(String),
    Paired(Credentials),
}

/// The pairing screen's state.
#[derive(Debug)]
pub struct PairScreen {
    payload_text: String,
    device_name: String,
    phase: Phase,
}

/// The pairing screen, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairView {
    pub payload_text: String,
    pub device_name: String,
    /// Why the text is not a pairing code; `None` while it is empty or valid.
    pub payload_error: Option<String>,
    /// What a valid code points at, for the user to check: the first address and the start of the
    /// certificate fingerprint.
    pub daemon_summary: Option<String>,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    /// The exchange is under way.
    pub busy: bool,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// Pairing worked: the app now holds credentials.
    pub paired: bool,
}

impl PairScreen {
    /// A new screen; `device_name` is what the phone is called by default.
    #[must_use]
    pub fn new(device_name: impl Into<String>) -> Self {
        Self {
            payload_text: String::new(),
            device_name: device_name.into(),
            phase: Phase::Editing,
        }
    }

    /// The credentials, once pairing has worked.
    #[must_use]
    pub fn credentials(&self) -> Option<&Credentials> {
        match &self.phase {
            Phase::Paired(credentials) => Some(credentials),
            _ => None,
        }
    }

    fn payload(&self) -> Option<PairingPayload> {
        PairingPayload::parse(&self.payload_text).ok()
    }

    fn name(&self) -> &str {
        self.device_name.trim()
    }

    fn disabled_reason(&self) -> Option<String> {
        if self.payload_text.trim().is_empty() {
            return Some("Paste or scan the code the desktop app shows".to_owned());
        }
        if self.payload().is_none() {
            return Some("That is not a pairing code".to_owned());
        }
        if self.name().is_empty() {
            return Some("Give this phone a name".to_owned());
        }
        None
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::PayloadChanged(text) => {
                if matches!(self.phase, Phase::Editing | Phase::Failed(_)) {
                    self.payload_text = text;
                    self.phase = Phase::Editing;
                }
                Vec::new()
            }
            Event::NameChanged(name) => {
                if matches!(self.phase, Phase::Editing | Phase::Failed(_)) {
                    self.device_name = name;
                }
                Vec::new()
            }
            Event::Submit => {
                if !matches!(self.phase, Phase::Editing | Phase::Failed(_))
                    || self.disabled_reason().is_some()
                {
                    return Vec::new();
                }
                let Some(payload) = self.payload() else {
                    return Vec::new();
                };
                self.phase = Phase::Pairing;
                vec![Effect::Complete {
                    payload,
                    device_name: self.name().to_owned(),
                }]
            }
            Event::Succeeded(credentials) => {
                if matches!(self.phase, Phase::Pairing) {
                    // The secret is spent; do not keep it around.
                    self.payload_text.clear();
                    self.phase = Phase::Paired(credentials);
                }
                Vec::new()
            }
            Event::Failed(message) => {
                if matches!(self.phase, Phase::Pairing) {
                    self.phase = Phase::Failed(message);
                }
                Vec::new()
            }
            Event::StartOver => {
                if matches!(self.phase, Phase::Failed(_)) {
                    self.phase = Phase::Editing;
                }
                Vec::new()
            }
        }
    }

    #[must_use]
    pub fn view(&self) -> PairView {
        let text = self.payload_text.trim();
        let parsed = PairingPayload::parse(text);
        let reason = self.disabled_reason();
        let busy = matches!(self.phase, Phase::Pairing);
        let editing = matches!(self.phase, Phase::Editing | Phase::Failed(_));
        PairView {
            payload_text: self.payload_text.clone(),
            device_name: self.device_name.clone(),
            payload_error: match &parsed {
                Err(err) if !text.is_empty() => Some(err.to_string()),
                _ => None,
            },
            daemon_summary: parsed.as_ref().ok().map(|payload| {
                format!(
                    "{} · certificate {}",
                    payload.addresses.join(", "),
                    short_fingerprint(&payload.fingerprint)
                )
            }),
            can_submit: editing && reason.is_none(),
            submit_disabled_reason: if editing { reason } else { None },
            busy,
            error: match &self.phase {
                Phase::Failed(message) => Some(message.clone()),
                _ => None,
            },
            paired: matches!(self.phase, Phase::Paired(_)),
        }
    }
}

/// `ab12 cd34 ef56 7890`: the first 16 hex digits, grouped, enough to compare by eye.
fn short_fingerprint(fingerprint: &str) -> String {
    fingerprint
        .as_bytes()
        .chunks(4)
        .take(4)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Exchange the code's secret for a device token: connect to each address in turn, pinned to the
/// code's fingerprint, and call `pairing.complete`. Always returns the event to feed back:
/// [`Event::Succeeded`] or [`Event::Failed`].
pub async fn complete(effect: Effect) -> Event {
    let Effect::Complete {
        payload,
        device_name,
    } = effect;
    let mut last = String::new();
    for address in &payload.addresses {
        let client = match ot_client::connect_pairing(address, &payload.fingerprint).await {
            Ok(client) => client,
            Err(err) => {
                last = err.to_string();
                continue;
            }
        };
        return match client
            .pairing_complete(payload.secret.clone(), device_name.clone())
            .await
        {
            Ok(paired) => Event::Succeeded(Credentials {
                token: paired.token,
                device_id: paired.device.id.to_string(),
                device_name: paired.device.name,
                fingerprint: payload.fingerprint.clone(),
                addresses: payload.addresses.clone(),
            }),
            // The daemon answered: another address will not change what it said.
            Err(err) => Event::Failed(refusal(&err)),
        };
    }
    Event::Failed(format!(
        "Could not reach the daemon ({last}). Is this phone on the same network, or on Tailscale?"
    ))
}

fn refusal(err: &ot_client::ClientError) -> String {
    match crate::client::failure_of(err) {
        ClientFailure {
            kind: FailureKind::Unreachable,
            message,
            ..
        } => format!("The connection broke while pairing ({message})."),
        ClientFailure { message, .. } => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> String {
        format!(
            "ot-pair://{}/{}?addr=192.168.1.5:7420&addr=100.64.0.7:7420",
            "ab".repeat(32),
            "cd".repeat(32)
        )
    }

    fn credentials() -> Credentials {
        Credentials {
            token: "id.secret".to_owned(),
            device_id: "id".to_owned(),
            device_name: "iPhone".to_owned(),
            fingerprint: "cd".repeat(32),
            addresses: vec!["192.168.1.5:7420".to_owned()],
        }
    }

    #[test]
    fn it_guides_the_user_to_a_valid_code() {
        let mut screen = PairScreen::new("Matt's iPhone");
        let empty = screen.view();
        assert!(!empty.can_submit && empty.payload_error.is_none());
        assert!(empty.submit_disabled_reason.is_some());

        screen.update(Event::PayloadChanged("https://example.com".to_owned()));
        let wrong = screen.view();
        assert!(wrong.payload_error.is_some() && !wrong.can_submit);
        assert_eq!(screen.update(Event::Submit), []);

        screen.update(Event::PayloadChanged(format!("  {}\n", code())));
        let good = screen.view();
        assert!(good.can_submit && good.payload_error.is_none(), "{good:?}");
        let summary = good.daemon_summary.expect("a summary of the daemon");
        assert!(
            summary.contains("192.168.1.5:7420, 100.64.0.7:7420"),
            "{summary}"
        );
        assert!(summary.contains("cdcd cdcd cdcd cdcd"), "{summary}");
    }

    #[test]
    fn a_blank_name_blocks_submitting() {
        let mut screen = PairScreen::new("   ");
        screen.update(Event::PayloadChanged(code()));
        assert!(!screen.view().can_submit);
        screen.update(Event::NameChanged("iPad".to_owned()));
        assert!(screen.view().can_submit);
    }

    #[test]
    fn submitting_asks_for_the_exchange_once() {
        let mut screen = PairScreen::new(" iPhone ");
        screen.update(Event::PayloadChanged(code()));
        let effects = screen.update(Event::Submit);
        assert_eq!(effects.len(), 1);
        let Effect::Complete {
            payload,
            device_name,
        } = &effects[0];
        assert_eq!(payload.secret, "ab".repeat(32));
        assert_eq!(device_name, "iPhone");
        assert!(screen.view().busy && !screen.view().can_submit);
        // A second tap while it is under way does nothing, and neither does editing.
        assert_eq!(screen.update(Event::Submit), []);
        screen.update(Event::PayloadChanged("changed".to_owned()));
        assert_eq!(screen.view().payload_text, code());
    }

    #[test]
    fn success_keeps_the_credentials_and_forgets_the_secret() {
        let mut screen = PairScreen::new("iPhone");
        screen.update(Event::PayloadChanged(code()));
        screen.update(Event::Submit);
        screen.update(Event::Succeeded(credentials()));
        let view = screen.view();
        assert!(view.paired && !view.busy && view.payload_text.is_empty());
        assert_eq!(screen.credentials(), Some(&credentials()));
        assert!(!format!("{:?}", screen.credentials()).contains("id.secret"));
    }

    #[test]
    fn failure_shows_why_and_allows_another_try() {
        let mut screen = PairScreen::new("iPhone");
        screen.update(Event::PayloadChanged(code()));
        screen.update(Event::Submit);
        screen.update(Event::Failed(
            "the pairing code is invalid or has expired".to_owned(),
        ));
        let failed = screen.view();
        assert_eq!(
            failed.error.as_deref(),
            Some("the pairing code is invalid or has expired")
        );
        // The text is kept, so a retry (or a fresh paste) is one tap.
        assert!(failed.can_submit);
        assert_eq!(screen.update(Event::Submit).len(), 1);
        screen.update(Event::Failed("again".to_owned()));
        screen.update(Event::PayloadChanged("new".to_owned()));
        assert!(screen.view().error.is_none());
    }

    #[test]
    fn a_result_nobody_asked_for_is_ignored() {
        let mut screen = PairScreen::new("iPhone");
        screen.update(Event::Succeeded(credentials()));
        assert!(!screen.view().paired && screen.credentials().is_none());
    }
}
