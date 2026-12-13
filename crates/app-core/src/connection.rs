//! The connection to the daemon, as the app sees it and as every UI draws it (OT plan 1859ca43).
//!
//! A daemon that has not answered yet is not a daemon that is down. At launch, and whenever the
//! host says it is (re)starting the daemon, a failed connect leaves the link [`Starting`]: a calm
//! "Starting OpenThrottle…" with a spinner, retried every [`STARTING_RETRY`]. Only a start that
//! outlasts its grace period, a host that reports it stuck, or a daemon lost after it had
//! answered is [`Offline`], and then the banner says why and what the user can do.
//!
//! The copy, the tone, the spinner and the offered actions are decided here, once
//! ([`ConnectionView::banner`]); no UI builds them from `online` itself.
//!
//! [`Starting`]: ConnectionStatus::Starting
//! [`Offline`]: ConnectionStatus::Offline

use std::time::Duration;

use crate::common::Tone;
use crate::effect::Effect;

/// How long a start may take before the app says the daemon is unreachable. A packaged install
/// answers in about 5 s (the measured times are in the plan); the macOS host reports a stuck
/// start itself, sooner or later than this.
pub const STARTING_GRACE: Duration = Duration::from_secs(30);

/// How often the socket is tried while the daemon is starting.
pub const STARTING_RETRY: Duration = Duration::from_millis(250);

/// What the connection to the daemon is doing; the driver reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionEvent {
    Connected,
    Lost { reason: String },
}

/// What the host is doing about the daemon it manages (the macOS app registers `otd` as a login
/// item and reports each step). A host that manages no daemon (a phone, the Dioxus shell) sends
/// none, and gets the plain grace period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonLifecycle {
    /// First launch: the login item is being registered.
    Registering,
    /// This launch found another build's daemon and is replacing it.
    Updating,
    /// Registered; waiting for it to answer.
    Starting,
    /// The user must allow the login item in System Settings.
    NeedsApproval,
    /// It has not come up; `reason` is for the user. The host keeps trying.
    Failed { reason: String },
    /// The daemon answered the host.
    Running,
}

impl DaemonLifecycle {
    /// Whether the host is on its way to a running daemon.
    const fn is_starting(&self) -> bool {
        matches!(self, Self::Registering | Self::Updating | Self::Starting)
    }

    /// For diagnostics and logs, the same words in every host ("needs approval").
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Registering => "registering",
            Self::Updating => "updating",
            Self::Starting => "starting",
            Self::NeedsApproval => "needs approval",
            Self::Failed { .. } => "failed",
            Self::Running => "running",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// Nothing has been tried yet.
    Connecting,
    /// The daemon has not answered yet and is expected to.
    Starting,
    Online,
    /// The daemon is unreachable; the banner says why.
    Offline,
}

impl ConnectionStatus {
    /// For a status line or the menu bar: [`ConnectionView::label`].
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting…",
            Self::Starting => "Starting…",
            Self::Online => "Connected",
            Self::Offline => "Offline: showing the last known state",
        }
    }
}

/// Something the banner offers. The UI draws a button; what a press does is the host's where it
/// needs the system (`OpenLoginItems`), and an intent otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionAction {
    /// Try now: `Intent::RetryConnection`, and a host that manages the daemon restarts it.
    TryAgain,
    /// Open System Settings › Login Items. Offered only when the host reported
    /// [`DaemonLifecycle::NeedsApproval`].
    OpenLoginItems,
    /// Copy [`ConnectionView::diagnostics`].
    CopyDiagnostics,
}

impl ConnectionAction {
    /// The button's words, the same in every UI.
    fn label(self) -> &'static str {
        match self {
            Self::TryAgain => "Try Again",
            Self::OpenLoginItems => "Open Login Items…",
            Self::CopyDiagnostics => "Copy Diagnostics",
        }
    }
}

/// A button on the banner: what it does and what it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BannerAction {
    pub action: ConnectionAction,
    pub label: String,
}

impl From<ConnectionAction> for BannerAction {
    fn from(action: ConnectionAction) -> Self {
        Self {
            action,
            label: action.label().to_owned(),
        }
    }
}

/// The banner over a screen showing saved data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionBanner {
    pub text: String,
    pub tone: Tone,
    /// Something is still being tried: draw a spinner.
    pub busy: bool,
    /// Starting is news, not a problem: draw it without the warning colour (the tone is neither
    /// warning nor danger).
    pub quiet: bool,
    pub actions: Vec<BannerAction>,
}

impl ConnectionBanner {
    fn new(text: String, tone: Tone, busy: bool, actions: Vec<ConnectionAction>) -> Self {
        Self {
            text,
            quiet: !matches!(tone, Tone::Warning | Tone::Danger),
            tone,
            busy,
            actions: actions.into_iter().map(BannerAction::from).collect(),
        }
    }
}

/// The connection, ready to draw. Every screen's `stale` and disabled write intents follow it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionView {
    pub status: ConnectionStatus,
    pub online: bool,
    /// For a status line: "Connecting…", "Starting…", "Connected" or "Offline: showing the last
    /// known state".
    pub label: String,
    pub tone: Tone,
    /// Why the daemon is unreachable, in the connection's own words.
    pub detail: Option<String>,
    /// What to show over the screen while it is not online; `None` when online, and before the
    /// first try.
    pub banner: Option<ConnectionBanner>,
    /// What "Copy diagnostics" copies.
    pub diagnostics: String,
}

/// Why the link is offline.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    /// It had answered, then stopped.
    Lost(String),
    /// A start outlasted its grace period; the last connect error, if any.
    SlowStart(Option<String>),
    /// The host says the user must allow the login item.
    NeedsApproval,
    /// The host says the start failed.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Link {
    Connecting,
    /// Not answered yet; the last connect error.
    Starting(Option<String>),
    Online,
    Offline(Why),
}

/// The link and what moves it.
#[derive(Clone, Debug)]
pub(crate) struct Connection {
    link: Link,
    /// The last thing the host said about its daemon.
    host: Option<DaemonLifecycle>,
    /// Of the grace period now running; an older deadline is ignored.
    generation: u64,
    grace: Duration,
    /// There is saved data on screen (a cache was restored, or the daemon has answered before):
    /// the banner says so. A first launch has none, and must not claim it.
    saved: bool,
    /// The host replaced a daemon that stopped answering, and the new one has not answered yet:
    /// the starting banner says why.
    replaced: bool,
}

impl Connection {
    pub(crate) const fn new(grace: Duration, saved: bool) -> Self {
        Self {
            link: Link::Connecting,
            host: None,
            generation: 0,
            grace,
            saved,
            replaced: false,
        }
    }

    pub(crate) fn online(&self) -> bool {
        self.link == Link::Online
    }

    pub(crate) fn connected(&mut self) {
        self.link = Link::Online;
        self.saved = true;
        self.replaced = false;
    }

    /// The host replaced a daemon that was running but not answering (`Event::DaemonReplaced`).
    pub(crate) fn replaced(&mut self) {
        self.replaced = true;
    }

    /// A connect failed, or the connection dropped.
    pub(crate) fn lost(&mut self, reason: String) -> Vec<Effect> {
        match &mut self.link {
            Link::Connecting => {
                let mut effects = vec![Effect::Reconnect];
                effects.extend(self.start(Some(reason)));
                effects
            }
            Link::Starting(last) => {
                *last = Some(reason);
                Vec::new()
            }
            // The host said it is restarting the daemon: this is that, not an outage.
            Link::Online if self.host.as_ref().is_some_and(DaemonLifecycle::is_starting) => {
                let mut effects = vec![Effect::Reconnect];
                effects.extend(self.start(Some(reason)));
                effects
            }
            Link::Online => {
                self.link = Link::Offline(Why::Lost(reason));
                vec![Effect::Reconnect, Effect::RetryPace { fast: false }]
            }
            Link::Offline(Why::Lost(last)) => {
                *last = reason;
                Vec::new()
            }
            Link::Offline(Why::SlowStart(last)) => {
                *last = Some(reason);
                Vec::new()
            }
            Link::Offline(Why::NeedsApproval | Why::Failed(_)) => Vec::new(),
        }
    }

    /// The grace period of `generation` ran out.
    pub(crate) fn deadline(&mut self, generation: u64) -> Vec<Effect> {
        match &self.link {
            Link::Starting(last) if generation == self.generation => {
                self.link = Link::Offline(Why::SlowStart(last.clone()));
                vec![Effect::RetryPace { fast: false }]
            }
            _ => Vec::new(),
        }
    }

    /// The host reported what it is doing about the daemon.
    pub(crate) fn host(&mut self, lifecycle: DaemonLifecycle) -> Vec<Effect> {
        self.host = Some(lifecycle.clone());
        if self.online() {
            // Still answering: a restart shows as a lost connection, handled then.
            return Vec::new();
        }
        match lifecycle {
            DaemonLifecycle::Registering
            | DaemonLifecycle::Updating
            | DaemonLifecycle::Starting
            | DaemonLifecycle::Running => {
                let last = match &self.link {
                    Link::Starting(last) | Link::Offline(Why::SlowStart(last)) => last.clone(),
                    _ => None,
                };
                self.start(last)
            }
            DaemonLifecycle::NeedsApproval => {
                self.link = Link::Offline(Why::NeedsApproval);
                vec![Effect::RetryPace { fast: false }]
            }
            DaemonLifecycle::Failed { reason } => {
                self.link = Link::Offline(Why::Failed(reason));
                vec![Effect::RetryPace { fast: false }]
            }
        }
    }

    /// The user asked to try again.
    pub(crate) fn retry(&mut self) -> Vec<Effect> {
        if self.online() {
            return Vec::new();
        }
        self.start(None)
    }

    /// Enter `Starting` with a fresh grace period and the fast retry.
    fn start(&mut self, last: Option<String>) -> Vec<Effect> {
        self.link = Link::Starting(last);
        self.generation += 1;
        vec![
            Effect::StartingDeadline {
                generation: self.generation,
                after: self.grace,
            },
            Effect::RetryPace { fast: true },
        ]
    }

    /// `local`: the daemon runs on this machine (not a phone reaching a computer). `socket` is
    /// where it is expected, for the diagnostics.
    pub(crate) fn view(&self, local: bool, socket: &str) -> ConnectionView {
        let (status, tone, detail, banner) = match &self.link {
            Link::Connecting => (ConnectionStatus::Connecting, Tone::Neutral, None, None),
            Link::Starting(last) => (
                ConnectionStatus::Starting,
                Tone::Active,
                last.clone(),
                Some(ConnectionBanner::new(
                    self.starting_text(local),
                    Tone::Active,
                    true,
                    Vec::new(),
                )),
            ),
            Link::Online => (ConnectionStatus::Online, Tone::Success, None, None),
            Link::Offline(why) => {
                let (text, busy, actions, detail) = offline(why, local, self.saved);
                (
                    ConnectionStatus::Offline,
                    Tone::Warning,
                    detail,
                    Some(ConnectionBanner::new(text, Tone::Warning, busy, actions)),
                )
            }
        };
        ConnectionView {
            status,
            online: self.online(),
            label: status.label().to_owned(),
            tone,
            diagnostics: self.diagnostics(status, detail.as_deref(), socket),
            detail,
            banner,
        }
    }

    fn starting_text(&self, local: bool) -> String {
        let doing = match (&self.host, local) {
            (Some(DaemonLifecycle::Updating), _) => "Finishing the update…",
            (_, true) if self.replaced => "Restarting OpenThrottle, which stopped answering…",
            (_, true) => "Starting OpenThrottle…",
            (_, false) => "Connecting to OpenThrottle on your computer…",
        };
        match (self.saved, local) {
            (false, _) => doing.to_owned(),
            (true, true) => format!("{doing} showing saved data until it is ready"),
            (true, false) => format!("{doing} showing saved data until it answers"),
        }
    }

    fn diagnostics(&self, status: ConnectionStatus, detail: Option<&str>, socket: &str) -> String {
        let status = match (status, &self.link) {
            (ConnectionStatus::Connecting, _) => "connecting",
            (ConnectionStatus::Starting, _) => "starting",
            (ConnectionStatus::Online, _) => "online",
            (_, Link::Offline(Why::Lost(_))) => "offline (the connection was lost)",
            (_, Link::Offline(Why::SlowStart(_))) => "offline (the daemon did not answer in time)",
            (_, Link::Offline(Why::NeedsApproval)) => "offline (the login item needs approval)",
            (_, _) => "offline (the daemon did not start)",
        };
        let mut lines = vec![format!("OpenThrottle connection: {status}")];
        if let Some(detail) = detail {
            lines.push(format!("Reason: {detail}"));
        }
        if let Some(host) = &self.host {
            lines.push(format!("Daemon: {}", host.name()));
        }
        if !socket.is_empty() {
            lines.push(format!("Daemon address: {socket}"));
        }
        lines.join("\n")
    }
}

/// The offline banner's text, whether something is still being tried, its actions, and the
/// detail line. `saved`: there is saved data on screen to mention.
fn offline(
    why: &Why,
    local: bool,
    saved: bool,
) -> (String, bool, Vec<ConnectionAction>, Option<String>) {
    use ConnectionAction::{CopyDiagnostics, OpenLoginItems, TryAgain};
    const REMOTE: &str = "Can't reach OpenThrottle on your computer.";
    let reconnecting = if saved {
        "Showing saved data and reconnecting…"
    } else {
        "Reconnecting…"
    };
    let trying = if saved {
        "Showing saved data and still trying…"
    } else {
        "Still trying…"
    };
    match why {
        Why::Lost(reason) => (
            format!(
                "{} {reconnecting}",
                if local {
                    "OpenThrottle stopped answering."
                } else {
                    REMOTE
                }
            ),
            true,
            vec![TryAgain, CopyDiagnostics],
            Some(reason.clone()),
        ),
        Why::SlowStart(reason) => (
            format!(
                "{} {trying}",
                if local {
                    "OpenThrottle is taking longer than usual to start."
                } else {
                    REMOTE
                }
            ),
            true,
            vec![TryAgain, CopyDiagnostics],
            reason.clone(),
        ),
        Why::NeedsApproval => (
            "OpenThrottle needs your permission to run in the background. Allow it in System \
             Settings, under Login Items."
                .to_owned(),
            false,
            vec![OpenLoginItems, TryAgain],
            None,
        ),
        Why::Failed(reason) => (
            format!("{} {trying}", reason.trim_end()),
            true,
            vec![TryAgain, CopyDiagnostics],
            Some(reason.clone()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRACE: Duration = Duration::from_secs(30);

    fn lost(connection: &mut Connection) -> Vec<Effect> {
        connection.lost("Connection refused".to_owned())
    }

    fn deadline(generation: u64) -> Effect {
        Effect::StartingDeadline {
            generation,
            after: GRACE,
        }
    }

    fn actions(banner: &ConnectionBanner) -> Vec<ConnectionAction> {
        banner.actions.iter().map(|a| a.action).collect()
    }

    const FAST: Effect = Effect::RetryPace { fast: true };
    const SLOW: Effect = Effect::RetryPace { fast: false };

    #[test]
    fn a_launch_with_no_daemon_is_starting_not_offline() {
        let mut connection = Connection::new(GRACE, true);
        assert_eq!(
            connection.view(true, "").status,
            ConnectionStatus::Connecting
        );
        assert_eq!(connection.view(true, "").banner, None);

        assert_eq!(
            lost(&mut connection),
            [Effect::Reconnect, deadline(1), FAST]
        );
        // Every failed retry after that changes nothing and starts nothing.
        assert_eq!(lost(&mut connection), []);
        let view = connection.view(true, "/home/otd.sock");
        assert_eq!(view.status, ConnectionStatus::Starting);
        assert!(!view.online);
        assert_eq!(view.label, "Starting…");
        let banner = view.banner.expect("a banner");
        assert_eq!(
            banner.text,
            "Starting OpenThrottle… showing saved data until it is ready"
        );
        assert_eq!(banner.tone, Tone::Active, "not a warning");
        assert!(banner.busy);
        assert!(banner.quiet, "starting is news, not a problem");
        assert_eq!(banner.actions, [], "nothing for the user to do");

        connection.connected();
        let view = connection.view(true, "");
        assert_eq!(view.status, ConnectionStatus::Online);
        assert_eq!(view.banner, None);
    }

    #[test]
    fn a_start_that_outlasts_the_grace_period_goes_offline_and_says_so() {
        let mut connection = Connection::new(GRACE, true);
        lost(&mut connection);
        assert_eq!(connection.deadline(7), [], "another start's deadline");
        assert_eq!(connection.deadline(1), [SLOW]);
        let view = connection.view(true, "/home/otd.sock");
        assert_eq!(view.status, ConnectionStatus::Offline);
        assert_eq!(view.detail.as_deref(), Some("Connection refused"));
        let banner = view.banner.expect("a banner");
        assert!(
            banner
                .text
                .starts_with("OpenThrottle is taking longer than usual to start.")
        );
        assert_eq!(banner.tone, Tone::Warning);
        assert!(banner.busy, "still trying");
        assert!(!banner.quiet);
        assert_eq!(
            banner.actions,
            [
                BannerAction {
                    action: ConnectionAction::TryAgain,
                    label: "Try Again".to_owned(),
                },
                BannerAction {
                    action: ConnectionAction::CopyDiagnostics,
                    label: "Copy Diagnostics".to_owned(),
                },
            ]
        );
        assert_eq!(
            view.diagnostics,
            "OpenThrottle connection: offline (the daemon did not answer in time)\n\
             Reason: Connection refused\n\
             Daemon address: /home/otd.sock"
        );
        // A deadline that fires again, or after connecting, does nothing.
        assert_eq!(connection.deadline(1), []);

        // Trying again is a new start with its own grace period.
        assert_eq!(connection.retry(), [deadline(2), FAST]);
        assert_eq!(connection.view(true, "").status, ConnectionStatus::Starting);
        connection.connected();
        assert_eq!(connection.deadline(2), []);
        assert_eq!(connection.retry(), [], "online: nothing to retry");
    }

    #[test]
    fn a_connection_lost_after_being_online_is_offline_at_once() {
        let mut connection = Connection::new(GRACE, true);
        connection.connected();
        assert_eq!(lost(&mut connection), [Effect::Reconnect, SLOW]);
        assert_eq!(lost(&mut connection), [], "one reconnect loop is enough");
        let view = connection.view(true, "");
        assert_eq!(view.status, ConnectionStatus::Offline);
        assert_eq!(view.label, "Offline: showing the last known state");
        assert_eq!(view.tone, Tone::Warning);
        let banner = view.banner.expect("a banner");
        assert_eq!(
            banner.text,
            "OpenThrottle stopped answering. Showing saved data and reconnecting…"
        );
        assert!(banner.busy);
    }

    #[test]
    fn each_host_lifecycle_value_moves_the_link() {
        // Registering and starting: the plain starting banner, with a fresh grace period.
        for lifecycle in [DaemonLifecycle::Registering, DaemonLifecycle::Starting] {
            let mut connection = Connection::new(GRACE, true);
            assert_eq!(connection.host(lifecycle), [deadline(1), FAST]);
            let view = connection.view(true, "");
            assert_eq!(view.status, ConnectionStatus::Starting);
            assert_eq!(
                view.banner.expect("a banner").text,
                "Starting OpenThrottle… showing saved data until it is ready"
            );
        }

        // Updating has its own words.
        let mut connection = Connection::new(GRACE, true);
        connection.host(DaemonLifecycle::Updating);
        assert_eq!(
            connection.view(true, "").banner.expect("a banner").text,
            "Finishing the update… showing saved data until it is ready"
        );

        // Needs approval: offline at once, with the way out.
        assert_eq!(connection.host(DaemonLifecycle::NeedsApproval), [SLOW]);
        let view = connection.view(true, "");
        assert_eq!(view.status, ConnectionStatus::Offline);
        let banner = view.banner.expect("a banner");
        assert!(banner.text.contains("Login Items"));
        assert!(!banner.busy, "waiting for the user");
        assert_eq!(
            actions(&banner),
            [ConnectionAction::OpenLoginItems, ConnectionAction::TryAgain]
        );
        assert_eq!(banner.actions[0].label, "Open Login Items…");
        assert!(view.diagnostics.contains("Daemon: needs approval"));
        // The retries that keep failing do not change what it says.
        assert_eq!(lost(&mut connection), []);
        assert_eq!(connection.deadline(1), [], "no longer starting");

        // Failed: the host's reason is the banner.
        assert_eq!(
            connection.host(DaemonLifecycle::Failed {
                reason: "macOS has not started the OpenThrottle daemon.".to_owned()
            }),
            [SLOW]
        );
        let view = connection.view(true, "");
        assert_eq!(view.status, ConnectionStatus::Offline);
        assert_eq!(
            view.banner.expect("a banner").text,
            "macOS has not started the OpenThrottle daemon. Showing saved data and still trying…"
        );

        // Running: the host reached it, so the app is about to.
        assert_eq!(
            connection.host(DaemonLifecycle::Running),
            [deadline(2), FAST]
        );
        assert_eq!(connection.view(true, "").status, ConnectionStatus::Starting);
        connection.connected();
        assert_eq!(connection.host(DaemonLifecycle::Running), []);
    }

    #[test]
    fn open_login_items_is_offered_only_when_the_host_needs_approval() {
        let offers = |connection: &Connection| {
            connection
                .view(true, "")
                .banner
                .is_some_and(|b| actions(&b).contains(&ConnectionAction::OpenLoginItems))
        };
        let lifecycles = [
            DaemonLifecycle::Registering,
            DaemonLifecycle::Updating,
            DaemonLifecycle::Starting,
            DaemonLifecycle::Running,
            DaemonLifecycle::Failed {
                reason: "It did not start.".to_owned(),
            },
        ];
        for lifecycle in lifecycles {
            let mut connection = Connection::new(GRACE, true);
            connection.host(lifecycle.clone());
            assert!(!offers(&connection), "{lifecycle:?}");
            lost(&mut connection);
            connection.deadline(1);
            assert!(!offers(&connection), "{lifecycle:?}, then offline");
        }
        // No host at all: a slow start and a lost connection offer no Login Items either.
        let mut connection = Connection::new(GRACE, true);
        lost(&mut connection);
        connection.deadline(1);
        assert!(!offers(&connection));
        connection.connected();
        lost(&mut connection);
        assert!(!offers(&connection));

        connection.host(DaemonLifecycle::NeedsApproval);
        assert!(offers(&connection));
    }

    #[test]
    fn a_restart_the_host_announced_is_a_start_not_an_outage() {
        let mut connection = Connection::new(GRACE, true);
        connection.connected();
        assert_eq!(connection.host(DaemonLifecycle::Updating), []);
        assert!(connection.online(), "still answering until it is replaced");
        assert_eq!(
            lost(&mut connection),
            [Effect::Reconnect, deadline(1), FAST]
        );
        let view = connection.view(true, "");
        assert_eq!(view.status, ConnectionStatus::Starting);
        assert_eq!(
            view.banner.expect("a banner").text,
            "Finishing the update… showing saved data until it is ready"
        );

        // Once the host has seen it run, a later loss is an outage again.
        connection.connected();
        connection.host(DaemonLifecycle::Running);
        assert_eq!(lost(&mut connection), [Effect::Reconnect, SLOW]);
        assert_eq!(connection.view(true, "").status, ConnectionStatus::Offline);
    }

    #[test]
    fn a_first_launch_has_no_saved_data_to_speak_of() {
        let mut connection = Connection::new(GRACE, false);
        lost(&mut connection);
        let text =
            |connection: &Connection| connection.view(true, "").banner.expect("a banner").text;
        assert_eq!(text(&connection), "Starting OpenThrottle…");
        connection.host(DaemonLifecycle::Updating);
        assert_eq!(text(&connection), "Finishing the update…");
        connection.deadline(2);
        assert_eq!(
            text(&connection),
            "OpenThrottle is taking longer than usual to start. Still trying…"
        );
        // Once it has answered there is something saved, and a later outage says so.
        connection.connected();
        connection.host(DaemonLifecycle::Running);
        lost(&mut connection);
        assert_eq!(
            text(&connection),
            "OpenThrottle stopped answering. Showing saved data and reconnecting…"
        );
    }

    #[test]
    fn a_phone_reaching_a_computer_is_told_so() {
        let mut connection = Connection::new(GRACE, true);
        lost(&mut connection);
        assert_eq!(
            connection.view(false, "").banner.expect("a banner").text,
            "Connecting to OpenThrottle on your computer… showing saved data until it answers"
        );
        connection.deadline(1);
        assert!(
            connection
                .view(false, "")
                .banner
                .expect("a banner")
                .text
                .starts_with("Can't reach OpenThrottle on your computer.")
        );
    }
}
