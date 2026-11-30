//! Settings: the daemon connection, what the API says about search, and the paired-devices
//! placeholder. Only what the daemon exposes is shown: it has no model-cache status call, so the
//! only hint of the embedding model is how the last search was answered.

use ot_client::domain::SearchMode;

use crate::common::Tone;
use crate::effect::Effect;

/// What can happen to the settings screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Opened,
    Refresh,
    /// A ping round trip took this long.
    Pinged {
        millis: u64,
    },
    PingFailed,
}

/// A paired device. Pairing arrives with phone support (ADR-15), so none exist yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRowView {
    pub id: String,
    pub name: String,
    pub last_seen_ms: Option<i64>,
}

/// The settings screen, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsView {
    /// Where the app connects: the daemon's socket path (or "Demo data").
    pub socket_path: String,
    /// "Connected", "Connecting…" or "Offline".
    pub connection_label: String,
    pub connection_tone: Tone,
    pub online: bool,
    /// Why the daemon is unreachable, when it is.
    pub connection_detail: Option<String>,
    /// The last ping's round trip, when it succeeded.
    pub latency_ms: Option<u64>,
    /// How the last search was answered: "Hybrid (semantic and keyword)" or "Keyword only". None
    /// until a search has run: the daemon has no model-cache status call.
    pub search_mode: Option<String>,
    /// Why search was keyword-only, when it was.
    pub search_note: Option<String>,
    /// Where the offline cache lives; none when the app runs without one.
    pub cache_path: Option<String>,
    /// When the offline cache was last written.
    pub cache_saved_at_ms: Option<i64>,
    /// Always empty until pairing exists.
    pub devices: Vec<DeviceRowView>,
    /// Shown instead of the (empty) device list.
    pub devices_empty_message: String,
}

#[derive(Debug)]
pub struct SettingsScreen {
    socket_path: String,
    cache_path: Option<String>,
    cache_saved_at: Option<i64>,
    latency: Option<u64>,
    search: Option<(SearchMode, Option<String>)>,
    online: bool,
}

impl SettingsScreen {
    #[must_use]
    pub fn new(socket_path: String, cache_path: Option<String>) -> Self {
        Self {
            socket_path,
            cache_path,
            cache_saved_at: None,
            latency: None,
            search: None,
            online: false,
        }
    }

    pub(crate) fn set_cache_saved_at(&mut self, at: Option<i64>) {
        self.cache_saved_at = at;
    }

    pub(crate) fn set_search_mode(&mut self, mode: Option<(SearchMode, Option<String>)>) {
        self.search = mode;
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.latency = None;
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => {
                if self.online {
                    vec![Effect::Ping]
                } else {
                    Vec::new()
                }
            }
            Event::Pinged { millis } => {
                self.latency = Some(millis);
                Vec::new()
            }
            Event::PingFailed => {
                self.latency = None;
                Vec::new()
            }
        }
    }

    /// `connection` is the app's connection label, tone and detail.
    #[must_use]
    pub fn view(&self, connection: (&str, Tone, Option<&str>)) -> SettingsView {
        let (search_mode, search_note) = match &self.search {
            None => (None, None),
            Some((SearchMode::Hybrid, _)) => {
                (Some("Hybrid (semantic and keyword)".to_owned()), None)
            }
            Some((SearchMode::Lexical, reason)) => {
                (Some("Keyword only".to_owned()), reason.clone())
            }
        };
        SettingsView {
            socket_path: self.socket_path.clone(),
            connection_label: connection.0.to_owned(),
            connection_tone: connection.1,
            online: self.online,
            connection_detail: connection.2.map(str::to_owned),
            latency_ms: self.latency,
            search_mode,
            search_note,
            cache_path: self.cache_path.clone(),
            cache_saved_at_ms: self.cache_saved_at,
            devices: Vec::new(),
            devices_empty_message: "No paired devices. Pairing a phone comes in a later release."
                .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_pings_only_when_online() {
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        assert_eq!(screen.update(Event::Opened), []);
        screen.set_online(true);
        assert_eq!(screen.update(Event::Opened), [Effect::Ping]);
    }

    #[test]
    fn the_view_shows_only_what_exists() {
        let mut screen =
            SettingsScreen::new("/tmp/otd.sock".to_owned(), Some("/tmp/cache".to_owned()));
        screen.set_online(true);
        let view = screen.view(("Connected", Tone::Success, None));
        assert_eq!(view.socket_path, "/tmp/otd.sock");
        assert_eq!((view.latency_ms, view.search_mode.clone()), (None, None));
        assert!(view.devices.is_empty());
        assert!(view.devices_empty_message.contains("later release"));

        screen.update(Event::Pinged { millis: 3 });
        screen.set_search_mode(Some((
            SearchMode::Lexical,
            Some("model missing".to_owned()),
        )));
        let view = screen.view(("Connected", Tone::Success, None));
        assert_eq!(view.latency_ms, Some(3));
        assert_eq!(view.search_mode.as_deref(), Some("Keyword only"));
        assert_eq!(view.search_note.as_deref(), Some("model missing"));

        screen.set_online(false);
        let view = screen.view(("Offline", Tone::Warning, Some("gone")));
        assert_eq!(view.latency_ms, None);
        assert_eq!(view.connection_detail.as_deref(), Some("gone"));
    }
}
