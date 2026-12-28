//! Port forwards from a remote desktop client (plan 01a2a1cb, R14): a port on the host's machine
//! made reachable on this one, for a browser or `curl` outside the app.
//!
//! A forward is a loopback listener here (the same port number when free, else the next free one)
//! that pipes each connection through otd's preview tunnel (`ot_client::open_port_forward`). It
//! stays up until stopped or the app quits. The daemon decides what may be forwarded: a dev server
//! the thread's terminals printed needs the `operate` access, any other port `terminal`.
//!
//! This module holds what the screens show: the active forwards and the port a person typed.

use ot_client::domain::ChatId;

/// One active forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forward {
    /// The port on the host's machine.
    pub remote: u16,
    /// The port on this machine that reaches it.
    pub local: u16,
}

impl Forward {
    /// The address a browser or `curl` outside the app opens.
    #[must_use]
    pub fn url(self) -> String {
        format!("http://localhost:{}", self.local)
    }
}

/// One row of the Ports list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardRowView {
    pub remote_port: u16,
    pub local_port: u16,
    /// `http://localhost:5173`: what Copy copies.
    pub url: String,
    /// "Host port 5173" and, when the number was taken here, why it differs.
    pub detail: String,
}

/// The Ports list in Settings › Paired devices, for a remote source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardsView {
    pub rows: Vec<ForwardRowView>,
    /// A forward is being opened.
    pub busy: bool,
    /// Why the last one failed, in the daemon's words.
    pub error: Option<String>,
    /// What to tell the person about how long forwards live on this device.
    pub lifetime_note: String,
    /// What each kind of port needs.
    pub access_note: String,
}

/// The forwards held and the last failure.
#[derive(Clone, Debug, Default)]
pub struct PortForwards {
    forwards: Vec<Forward>,
    busy: bool,
    error: Option<String>,
}

impl PortForwards {
    #[must_use]
    pub fn forwards(&self) -> &[Forward] {
        &self.forwards
    }

    /// The forward to `remote`, if there is one.
    #[must_use]
    pub fn for_remote(&self, remote: u16) -> Option<Forward> {
        self.forwards.iter().copied().find(|f| f.remote == remote)
    }

    /// Start opening one; `false` when that is not possible now (already open, or one is opening).
    pub fn begin(&mut self, remote: u16) -> bool {
        if self.busy || self.for_remote(remote).is_some() {
            return false;
        }
        self.busy = true;
        self.error = None;
        true
    }

    pub fn opened(&mut self, forward: Forward) {
        self.busy = false;
        self.forwards.retain(|f| f.local != forward.local);
        self.forwards.push(forward);
    }

    pub fn failed(&mut self, message: String) {
        self.busy = false;
        self.error = Some(message);
    }

    /// Drop the forward on `local`; whether there was one.
    pub fn stopped(&mut self, local: u16) -> bool {
        let before = self.forwards.len();
        self.forwards.retain(|f| f.local != local);
        self.forwards.len() != before
    }

    #[must_use]
    pub fn view(&self) -> ForwardsView {
        ForwardsView {
            rows: self
                .forwards
                .iter()
                .map(|f| ForwardRowView {
                    remote_port: f.remote,
                    local_port: f.local,
                    url: f.url(),
                    detail: if f.remote == f.local {
                        format!("Host port {}", f.remote)
                    } else {
                        format!(
                            "Host port {}; {} was taken on this device",
                            f.remote, f.remote
                        )
                    },
                })
                .collect(),
            busy: self.busy,
            error: self.error.clone(),
            lifetime_note: if cfg!(target_os = "ios") {
                "A forward works only while this app is open: iOS ends it when the app goes to \
                 the background."
                    .to_owned()
            } else {
                "A forward stays up until you stop it or quit the app.".to_owned()
            },
            access_note: "A dev server a thread's terminal printed needs Standard access; any \
                          other port needs Full or Terminal access."
                .to_owned(),
        }
    }
}

/// A port typed in the field: 1 to 65535, spaces and a leading colon allowed.
pub fn parse_port(text: &str) -> Result<u16, String> {
    let text = text.trim().trim_start_matches(':');
    text.parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| "Type a port from 1 to 65535.".to_owned())
}

/// The thread a forward is for: `None` when the text is empty or no id.
#[must_use]
pub fn parse_chat(text: Option<&str>) -> Option<ChatId> {
    text.and_then(|id| id.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_one_to_65535() {
        assert_eq!(parse_port(" :5173 "), Ok(5173));
        assert!(parse_port("0").is_err());
        assert!(parse_port("70000").is_err());
        assert!(parse_port("web").is_err());
    }

    #[test]
    fn a_forward_is_listed_with_its_url_until_stopped() {
        let mut forwards = PortForwards::default();
        assert!(forwards.begin(5173));
        assert!(!forwards.begin(5174), "one at a time");
        forwards.opened(Forward {
            remote: 5173,
            local: 5174,
        });
        let view = forwards.view();
        assert_eq!(view.rows[0].url, "http://localhost:5174");
        assert!(view.rows[0].detail.contains("was taken"));
        assert!(!forwards.begin(5173), "already forwarded");
        assert!(forwards.stopped(5174));
        assert!(forwards.view().rows.is_empty());
    }
}
