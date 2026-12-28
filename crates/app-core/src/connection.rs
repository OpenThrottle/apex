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
    /// How each address the last connect tried went, stage by stage (plan 01a2a1cb, R8). It
    /// arrives just before `Connected` or `Lost`.
    Attempts(Vec<ot_client::Attempt>),
    /// The kind of route the connection about to be `Connected` runs over: `None` for a daemon on
    /// this machine (plan 01a2a1cb, R7).
    Route(Option<ot_client::route::RouteKind>),
    Connected,
    Lost {
        reason: String,
    },
    /// A call got no answer in time. One stuck call is not an outage, so the daemon is asked
    /// whether it still answers before this becomes `Lost`.
    TimedOut {
        reason: String,
    },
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
    /// The name of the environment on the other end, for a daemon on another machine.
    pub environment: Option<String>,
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
    /// How the last connect went, address by address.
    attempts: Vec<ot_client::Attempt>,
    /// The first subscription after the last connect: `Some(None)` it came up, `Some(Some(why))`
    /// it failed.
    subscription: Option<Option<String>>,
    /// The kind of route the connection runs over, for a daemon on another machine.
    route: Option<ot_client::route::RouteKind>,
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
            attempts: Vec::new(),
            subscription: None,
            route: None,
        }
    }

    /// The connection now runs over `route`.
    pub(crate) fn set_route(&mut self, route: Option<ot_client::route::RouteKind>) {
        self.route = route;
    }

    /// How the last connect went.
    pub(crate) fn set_attempts(&mut self, attempts: Vec<ot_client::Attempt>) {
        self.attempts = attempts;
        self.subscription = None;
    }

    /// The first subscription came up.
    pub(crate) fn subscribed(&mut self) {
        self.subscription = Some(None);
    }

    /// The first subscription failed.
    pub(crate) fn subscription_failed(&mut self, why: String) {
        self.subscription = Some(Some(why));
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
                let (text, busy, actions, detail) =
                    offline(why, local, self.saved, self.stage_words(local));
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
            label: match (status, self.route) {
                (ConnectionStatus::Online, Some(route)) => {
                    format!("{} · {}", status.label(), route.via())
                }
                _ => status.label().to_owned(),
            },
            tone,
            diagnostics: self.diagnostics(status, detail.as_deref(), socket),
            detail,
            banner,
            environment: None,
        }
    }

    /// The first failing stage of the best attempt, in plain words ([`stage_words`]).
    fn stage_words(&self, local: bool) -> Option<String> {
        stage_words(
            &self.attempts,
            matches!(self.subscription, Some(Some(_))),
            local,
        )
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
        if let Some(route) = self.route {
            lines.push(format!("Route: {}", route.label()));
        }
        if !self.attempts.is_empty() {
            lines.push("Attempts, best route first:".to_owned());
            for (index, attempt) in self.attempts.iter().enumerate() {
                for (n, line) in attempt.lines().into_iter().enumerate() {
                    lines.push(if n == 0 {
                        format!("{}. {line}", index + 1)
                    } else {
                        line
                    });
                }
            }
            match &self.subscription {
                Some(None) => lines.push("First subscription: ok".to_owned()),
                Some(Some(why)) => lines.push(format!("First subscription: failed: {why}")),
                None => {}
            }
        }
        lines.join("\n")
    }
}

/// What a failed relay route adds to another route's failure: the relay down, or the Mac not
/// connected to it. `None` when there is no relay route or it got through.
fn relay_note(attempts: &[ot_client::Attempt]) -> Option<String> {
    attempts.iter().find_map(|attempt| {
        let (record, _) = attempt.failure()?;
        match record.stage {
            ot_client::Stage::Relay => Some("The relay is not reachable either.".to_owned()),
            ot_client::Stage::RelayPeer => {
                Some("The relay is reachable, but your computer is not connected to it.".to_owned())
            }
            _ => None,
        }
    })
}

/// The first failing stage of the best attempt, in plain words: one message per cause. `None`
/// when nothing was recorded or the cause has no words of its own.
pub(crate) fn stage_words(
    attempts: &[ot_client::Attempt],
    subscription_failed: bool,
    local: bool,
) -> Option<String> {
    use ot_client::Cause;
    if let Some((attempt, (record, failure))) = ot_client::best(attempts)
        .and_then(|attempt| attempt.failure().map(|failure| (attempt, failure)))
    {
        if local {
            return (failure.cause == Cause::VersionMismatch).then(|| {
                "OpenThrottle is running, but it is too old or too new for this app. Update \
                 OpenThrottle so the app and its daemon match."
                    .to_owned()
            });
        }
        let tried = attempts.len();
        let address = &attempt.address;
        // A relay route's own stages: the relay down, or the Mac not connected to it.
        match record.stage {
            ot_client::Stage::Relay => {
                return Some(format!(
                    "Can't reach the relay ({}), and no other route to your computer answered.",
                    failure.message
                ));
            }
            ot_client::Stage::RelayPeer => {
                return Some(
                    "The relay is reachable, but your computer is not connected to it. Turn on \
                     Reach this Mac from anywhere on the Mac, and check that it is awake and \
                     online."
                        .to_owned(),
                );
            }
            _ => {}
        }
        let relay_note = relay_note(attempts);
        return Some(match failure.cause {
            Cause::Unreachable if tried == 1 => {
                format!("Can't reach OpenThrottle on your computer: nothing answered at {address}.")
            }
            Cause::Unreachable => format!(
                "Can't reach OpenThrottle on your computer: nothing answered on any of the {tried} addresses tried."
            ),
            Cause::TimedOut if tried == 1 => format!(
                "Can't reach OpenThrottle on your computer: {address} did not answer in time (at {}).",
                record.stage.label()
            ),
            Cause::TimedOut => format!(
                "Can't reach OpenThrottle on your computer: none of the {tried} addresses tried answered in time."
            ),
            Cause::NameNotFound => format!(
                "Can't reach OpenThrottle on your computer: this network does not know the name {address}."
            ),
            Cause::CertificateChanged => "Reached your computer, but its certificate changed, so this device does not trust it. Pair this device again from the desktop app.".to_owned(),
            Cause::TlsFailed => "Reached your computer, but the secure connection to it failed.".to_owned(),
            Cause::Revoked => "Reached your computer, but it no longer knows this device. Pair it again from the desktop app.".to_owned(),
            Cause::Rejected => "Reached your computer, but it refused the connection.".to_owned(),
            Cause::VersionMismatch => "Reached your computer, but its OpenThrottle is too old or too new for this app. Update both to the same version.".to_owned(),
            Cause::Other => return None,
        })
        .map(|text| match relay_note {
            Some(note) => format!("{text} {note}"),
            None => text,
        });
    }
    if !local && subscription_failed {
        return Some("Reached your computer, but it would not send updates.".to_owned());
    }
    None
}

/// The offline banner's text, whether something is still being tried, its actions, and the
/// detail line. `saved`: there is saved data on screen to mention.
fn offline(
    why: &Why,
    local: bool,
    saved: bool,
    words: Option<String>,
) -> (String, bool, Vec<ConnectionAction>, Option<String>) {
    use ConnectionAction::{CopyDiagnostics, OpenLoginItems, TryAgain};
    const REMOTE: &str = "Can't reach OpenThrottle on your computer.";
    // What the best attempt's first failing stage says, in place of the generic sentence.
    let said = |generic: &str| words.clone().unwrap_or_else(|| generic.to_owned());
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
                said(if local {
                    "OpenThrottle stopped answering."
                } else {
                    REMOTE
                })
            ),
            true,
            vec![TryAgain, CopyDiagnostics],
            Some(reason.clone()),
        ),
        Why::SlowStart(reason) => (
            format!(
                "{} {trying}",
                said(if local {
                    "OpenThrottle is taking longer than usual to start."
                } else {
                    REMOTE
                })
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

#[cfg(test)]
mod stage_tests {
    use std::time::Duration;

    use ot_client::{Attempt, Cause, Stage};

    use super::*;

    const MS: Duration = Duration::from_millis(3);

    /// An attempt that passed `passed` stages and then failed `at` with `cause`.
    fn failing(address: &str, passed: &[Stage], at: Stage, cause: Cause, message: &str) -> Attempt {
        let mut attempt = Attempt::new(address);
        for stage in passed {
            attempt.passed(*stage, MS);
        }
        attempt.failed(at, MS, cause, message);
        attempt
    }

    const NETWORK: [Stage; 2] = [Stage::Resolve, Stage::Connect];

    fn offline_text(attempts: Vec<Attempt>, local: bool) -> String {
        let mut connection = Connection::new(Duration::from_secs(30), true);
        connection.connected();
        connection.set_attempts(attempts);
        let _ = connection.lost("gone".to_owned());
        connection
            .view(local, "")
            .banner
            .expect("a banner while offline")
            .text
    }

    #[test]
    fn a_remote_connection_names_its_route_and_a_local_one_does_not() {
        use ot_client::route::RouteKind;
        let mut connection = Connection::new(STARTING_GRACE, false);
        connection.connected();
        assert_eq!(connection.view(false, "").label, "Connected");
        connection.set_route(Some(RouteKind::Tailscale));
        let view = connection.view(false, "");
        assert_eq!(view.label, "Connected · Tailscale");
        assert!(view.diagnostics.contains("Route: Tailscale"));
        connection.set_route(Some(RouteKind::Lan));
        assert_eq!(connection.view(false, "").label, "Connected · LAN");
        connection.set_route(Some(RouteKind::Relay));
        assert_eq!(connection.view(false, "").label, "Connected · via relay");
    }

    #[test]
    fn the_banner_names_the_relay_stage_that_failed() {
        let lan = failing(
            "192.168.1.5:7420",
            &[Stage::Resolve],
            Stage::Connect,
            Cause::TimedOut,
            "timed out",
        );
        let down = failing(
            "wss://relay.example.com/c/ab",
            &[],
            Stage::Relay,
            Cause::Unreachable,
            "could not reach the relay: refused",
        );
        let text = offline_text(vec![lan.clone(), down.clone()], false);
        assert!(
            text.contains("The relay is not reachable either."),
            "{text}"
        );
        let text = offline_text(vec![down], false);
        assert!(text.contains("Can't reach the relay"), "{text}");

        let no_mac = failing(
            "wss://relay.example.com/c/ab",
            &[Stage::Relay],
            Stage::RelayPeer,
            Cause::Unreachable,
            "not connected",
        );
        let text = offline_text(vec![lan, no_mac.clone()], false);
        assert!(
            text.contains("reachable, but your computer is not connected to it"),
            "{text}"
        );
        let text = offline_text(vec![no_mac], false);
        assert!(text.contains("Reach this Mac from anywhere"), "{text}");
    }

    #[test]
    fn every_failing_stage_has_its_own_banner_text() {
        let refused = failing(
            "10.0.0.2:7420",
            &[Stage::Resolve],
            Stage::Connect,
            Cause::Unreachable,
            "Connection refused",
        );
        let changed = failing(
            "10.0.0.2:7420",
            &NETWORK,
            Stage::Tls,
            Cause::CertificateChanged,
            "the daemon's certificate does not match the pinned fingerprint",
        );
        let revoked = failing(
            "10.0.0.2:7420",
            &[Stage::Resolve, Stage::Connect, Stage::Tls],
            Stage::Auth,
            Cause::Revoked,
            "rejected with 401",
        );
        let old = failing(
            "10.0.0.2:7420",
            &[Stage::Resolve, Stage::Connect, Stage::Tls, Stage::Auth],
            Stage::ApiVersion,
            Cause::VersionMismatch,
            "too old",
        );
        let texts: Vec<String> = [refused, changed, revoked, old]
            .into_iter()
            .map(|attempt| offline_text(vec![attempt], false))
            .collect();
        assert!(
            texts[0].starts_with(
                "Can't reach OpenThrottle on your computer: nothing answered at 10.0.0.2:7420."
            ),
            "{}",
            texts[0]
        );
        assert!(texts[1].contains("certificate changed"), "{}", texts[1]);
        assert!(
            texts[2].contains("no longer knows this device"),
            "{}",
            texts[2]
        );
        assert!(texts[3].contains("too old or too new"), "{}", texts[3]);
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                assert_ne!(a, b);
            }
            assert!(
                a.ends_with("Reconnecting…") || a.ends_with("Showing saved data and reconnecting…"),
                "{a}"
            );
        }
    }

    #[test]
    fn the_best_attempt_names_the_failure_not_the_first_address() {
        let refused = failing(
            "a:1",
            &[Stage::Resolve],
            Stage::Connect,
            Cause::Unreachable,
            "refused",
        );
        let revoked = failing(
            "b:1",
            &[Stage::Resolve, Stage::Connect, Stage::Tls],
            Stage::Auth,
            Cause::Revoked,
            "401",
        );
        let text = offline_text(vec![refused.clone(), revoked], false);
        assert!(text.contains("no longer knows this device"), "{text}");
        let text = offline_text(vec![refused.clone(), refused], false);
        assert!(
            text.contains("nothing answered on any of the 2 addresses"),
            "{text}"
        );
    }

    #[test]
    fn a_local_daemon_of_another_version_says_so() {
        let old = failing(
            "/tmp/otd.sock",
            &[Stage::Connect, Stage::Auth],
            Stage::ApiVersion,
            Cause::VersionMismatch,
            "too old",
        );
        let text = offline_text(vec![old], true);
        assert!(text.contains("too old or too new"), "{text}");
        // A refused socket stays the start-up story.
        let refused = failing(
            "/tmp/otd.sock",
            &[],
            Stage::Connect,
            Cause::Unreachable,
            "refused",
        );
        assert!(offline_text(vec![refused], true).starts_with("OpenThrottle stopped answering."));
    }

    #[test]
    fn diagnostics_list_every_address_with_its_stages_and_no_token() {
        let token = "t.supersecret";
        let refused = failing(
            "a:1",
            &[Stage::Resolve],
            Stage::Connect,
            Cause::Unreachable,
            "refused",
        );
        let revoked = failing(
            "b:1",
            &[Stage::Resolve, Stage::Connect, Stage::Tls],
            Stage::Auth,
            Cause::Revoked,
            &format!("rejected the token {token}"),
        )
        .redacted(token);
        let mut connection = Connection::new(Duration::from_secs(30), true);
        connection.set_attempts(vec![refused, revoked]);
        connection.subscription_failed("closed".to_owned());
        let diagnostics = connection.view(false, "a:1").diagnostics;
        assert!(diagnostics.contains("1. a:1"), "{diagnostics}");
        assert!(diagnostics.contains("2. b:1"), "{diagnostics}");
        assert!(diagnostics.contains("Connect: failed"), "{diagnostics}");
        assert!(diagnostics.contains("Auth: failed"), "{diagnostics}");
        assert!(
            diagnostics.contains("First subscription: failed: closed"),
            "{diagnostics}"
        );
        assert!(!diagnostics.contains(token), "{diagnostics}");
    }
}
