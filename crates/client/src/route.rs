//! Route racing and failback (plan 01a2a1cb, R7). A daemon has several routes (its LAN address, a
//! Tailscale one, later an SSH forward and the relay). A client starts them in preference order,
//! a [`STAGGER`] apart in the Happy Eyeballs style, and keeps the first that finishes its
//! handshake; a dead address costs the stagger, not a connect timeout. While on a route that is
//! not the best one, [`better_than`] and [`worth_failing_back`] say which routes to probe and
//! when one has earned the connection back.

use std::future::Future;
use std::time::Duration;

use ot_api::EndpointKind;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::trace::Attempt;
use crate::{Client, ConnectError};

/// How long a route has to itself before the next one starts.
pub const STAGGER: Duration = Duration::from_millis(250);

/// How often a client on a non-preferred route probes the better ones.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(60);

/// A better route takes over when it answers within this many times the current route's time.
pub const FAILBACK_FACTOR: f64 = 1.5;

/// Handshake times this close are the same: no failback over a few milliseconds of jitter.
pub const FAILBACK_FLOOR: Duration = Duration::from_millis(50);

/// What kind of way to the daemon a route is, best first. `Ssh` routes are `ssh://` addresses of an
/// SSH host (plan 01a2a1cb, R9); `Relay` routes are `wss://<relay>/c/<account>` addresses (R2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RouteKind {
    Lan,
    Tailscale,
    Vpn,
    Public,
    Ssh,
    Relay,
}

impl RouteKind {
    /// How the status line says it: "Connected · LAN", "Connected · via relay".
    #[must_use]
    pub const fn via(self) -> &'static str {
        match self {
            Self::Relay => "via relay",
            other => other.label(),
        }
    }

    /// The words the app shows: "LAN", "Tailscale", …
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lan => "LAN",
            Self::Tailscale => "Tailscale",
            Self::Vpn => "VPN",
            Self::Public => "Public address",
            Self::Ssh => "SSH",
            Self::Relay => "Relay",
        }
    }
}

impl From<EndpointKind> for RouteKind {
    fn from(kind: EndpointKind) -> Self {
        match kind {
            EndpointKind::Lan => Self::Lan,
            EndpointKind::Tailscale => Self::Tailscale,
            EndpointKind::Vpn => Self::Vpn,
            EndpointKind::Public => Self::Public,
            EndpointKind::Ssh => Self::Ssh,
            EndpointKind::Relay => Self::Relay,
        }
    }
}

/// One way to reach the daemon: an address and what kind of route it is. An SSH or relay route
/// will carry its own address form here and be dialed by its kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub address: String,
    pub kind: RouteKind,
}

/// `addresses` as routes in preference order (the kind from the host; the daemon's own order is
/// kept within a kind), repeats dropped.
#[must_use]
pub fn routes(addresses: &[String]) -> Vec<Route> {
    let mut routes: Vec<Route> = Vec::new();
    for address in addresses {
        if routes.iter().any(|route| &route.address == address) {
            continue;
        }
        routes.push(Route {
            address: address.clone(),
            kind: EndpointKind::of_address(address).into(),
        });
    }
    routes.sort_by_key(|route| route.kind);
    routes
}

/// The routes strictly better than `current`'s kind.
#[must_use]
pub fn better_than(routes: &[Route], current: RouteKind) -> Vec<Route> {
    routes
        .iter()
        .filter(|route| route.kind < current)
        .cloned()
        .collect()
}

/// Whether a better route that took `candidate` to answer should replace the current one, which
/// took `current`: within [`FAILBACK_FACTOR`] times it, or better.
#[must_use]
pub fn worth_failing_back(candidate: Duration, current: Duration) -> bool {
    candidate <= current.mul_f64(FAILBACK_FACTOR).max(FAILBACK_FLOOR)
}

/// A connection made by [`race`].
#[derive(Debug)]
pub struct Won<T> {
    pub value: T,
    pub route: Route,
    /// How long this route took from its own start to a finished handshake.
    pub took: Duration,
}

/// What a race came to: the winner if any, and how every route that finished went, in route order.
#[derive(Debug)]
pub struct Raced<T, E> {
    pub won: Option<Won<T>>,
    pub attempts: Vec<Attempt>,
    /// Why each route that failed did, in route order.
    pub errors: Vec<(Route, E)>,
}

/// Race `routes` (already in preference order): start the first, and the next after `stagger` or
/// as soon as the one before fails, and keep the first `try_route` that succeeds. The others are
/// dropped when it does. `try_route` returns its result and the record of its stages.
pub async fn race<T, E, F, Fut>(routes: &[Route], stagger: Duration, try_route: F) -> Raced<T, E>
where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn(Route) -> Fut,
    Fut: Future<Output = (Result<T, E>, Attempt)> + Send + 'static,
{
    let mut running: JoinSet<(usize, Result<T, E>, Attempt, Duration)> = JoinSet::new();
    let mut next = 0;
    let mut done: Vec<(usize, Attempt)> = Vec::new();
    let mut errors: Vec<(usize, E)> = Vec::new();
    let mut won = None;
    loop {
        if next < routes.len() && running.is_empty() {
            start(&mut running, routes, next, &try_route);
            next += 1;
        }
        if running.is_empty() {
            break;
        }
        let tick = tokio::time::sleep(stagger);
        tokio::pin!(tick);
        let finished = loop {
            tokio::select! {
                joined = running.join_next() => break joined,
                () = &mut tick, if next < routes.len() => {
                    start(&mut running, routes, next, &try_route);
                    next += 1;
                    tick.as_mut().reset(Instant::now() + stagger);
                }
            }
        };
        let Some(Ok((index, result, attempt, took))) = finished else {
            // A task that panicked or was cancelled counts as a route that failed.
            continue;
        };
        done.push((index, attempt));
        match result {
            Ok(value) => {
                won = Some((index, value, took));
                break;
            }
            Err(err) => errors.push((index, err)),
        }
    }
    running.abort_all();
    done.sort_by_key(|(index, _)| *index);
    errors.sort_by_key(|(index, _)| *index);
    Raced {
        won: won.map(|(index, value, took)| Won {
            value,
            route: routes[index].clone(),
            took,
        }),
        attempts: done.into_iter().map(|(_, attempt)| attempt).collect(),
        errors: errors
            .into_iter()
            .map(|(index, err)| (routes[index].clone(), err))
            .collect(),
    }
}

fn start<T, E, F, Fut>(
    running: &mut JoinSet<(usize, Result<T, E>, Attempt, Duration)>,
    routes: &[Route],
    index: usize,
    try_route: &F,
) where
    T: Send + 'static,
    E: Send + 'static,
    F: Fn(Route) -> Fut,
    Fut: Future<Output = (Result<T, E>, Attempt)> + Send + 'static,
{
    let attempt = try_route(routes[index].clone());
    running.spawn(async move {
        let started = Instant::now();
        let (result, attempt) = attempt.await;
        (index, result, attempt, started.elapsed())
    });
}

/// Why a route did not give a connection.
#[derive(Debug)]
pub enum RouteError {
    /// The network, TLS or auth stage failed.
    Connect(ConnectError),
    /// The daemon answered but does not speak this client's API (the message says how).
    Api(String),
}

impl RouteError {
    /// The daemon refused the token: it will refuse it on every route.
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Connect(err) if err.is_unauthorized())
    }
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(err) => err.fmt(f),
            Self::Api(message) => f.write_str(message),
        }
    }
}

/// Race `routes` as the device that holds `token`, pinned to `fingerprint`: each route is TCP,
/// TLS, auth and the API check, recorded stage by stage (R8). This is the one connector the app,
/// linked machines and `ot` use. An SSH or relay route plugs in here, by [`Route::kind`].
pub async fn connect_routes(
    routes: &[Route],
    fingerprint: &str,
    token: &str,
    stagger: Duration,
) -> Raced<Client, RouteError> {
    let fingerprint = fingerprint.to_owned();
    let token = token.to_owned();
    race(routes, stagger, move |route| {
        let fingerprint = fingerprint.clone();
        let token = token.clone();
        async move {
            let (result, mut attempt) = if route.kind == RouteKind::Ssh {
                connect_ssh(&route.address, &fingerprint, &token).await
            } else if route.kind == RouteKind::Relay {
                crate::connect_relay_traced(&route.address, &fingerprint, &token).await
            } else {
                crate::connect_tcp_traced(&route.address, &fingerprint, &token).await
            };
            match result {
                Ok(client) => match crate::check_api(&client, &mut attempt).await {
                    Ok(()) => (Ok(client), attempt.redacted(&token)),
                    Err(message) => (Err(RouteError::Api(message)), attempt.redacted(&token)),
                },
                Err(err) => (Err(RouteError::Connect(err)), attempt),
            }
        }
    })
    .await
}

/// An SSH host's route: open (or reuse) the forward to its `otd` over the host's ControlMaster, then
/// do what any route does through it, pinned and with the token. The record is for the `ssh://`
/// address and leads with the forward itself.
async fn connect_ssh(
    address: &str,
    fingerprint: &str,
    token: &str,
) -> (Result<Client, ConnectError>, Attempt) {
    use crate::trace::{Stage, StageRecord};

    let started = Instant::now();
    let opened = open_ssh_forward(address).await;
    let local = match opened {
        Ok(local) => local,
        Err((cause, message)) => {
            let mut attempt = Attempt::new(address);
            attempt.failed(Stage::Connect, started.elapsed(), cause, message.clone());
            return (
                Err(ConnectError::Io(
                    address.to_owned(),
                    std::io::Error::other(message),
                )),
                attempt,
            );
        }
    };
    let forwarded = started.elapsed();
    let (result, mut attempt) = crate::connect_tcp_traced(&local, fingerprint, token).await;
    attempt.address = address.to_owned();
    attempt.stages.insert(
        0,
        StageRecord {
            stage: Stage::Resolve,
            duration_ms: u64::try_from(forwarded.as_millis()).unwrap_or(u64::MAX),
            failure: None,
            note: Some(format!("SSH forward on {local}")),
        },
    );
    (result, attempt)
}

/// The loopback `host:port` that reaches the host `address` names.
async fn open_ssh_forward(address: &str) -> Result<String, (crate::trace::Cause, String)> {
    use crate::trace::Cause;
    let (target, remote) = ot_ssh::parse_address(address)
        .ok_or_else(|| (Cause::Other, format!("{address} is not an SSH address")))?;
    let ssh = ot_ssh::Ssh::from_env().map_err(|err| (Cause::Other, err.to_string()))?;
    let port = ot_ssh::forward_for(&ssh, &target, remote)
        .await
        .map_err(|err| match err {
            ot_ssh::SshError::NeedsLogin { .. } => (
                Cause::Rejected,
                format!("{err}: sign in again in Settings › Machines"),
            ),
            other => (Cause::Unreachable, other.to_string()),
        })?;
    Ok(format!("127.0.0.1:{port}"))
}

/// Race `routes` for the pairing exchange: a connection pinned to `fingerprint` that can call
/// `pairing.complete`, and nothing is spent until the winner does.
pub async fn connect_pairing_routes(
    routes: &[Route],
    fingerprint: &str,
    stagger: Duration,
) -> Raced<Client, ConnectError> {
    let fingerprint = fingerprint.to_owned();
    race(routes, stagger, move |route| {
        let fingerprint = fingerprint.clone();
        async move {
            let (result, attempt) = if route.kind == RouteKind::Relay {
                crate::connect_relay_pairing_traced(&route.address, &fingerprint).await
            } else {
                crate::connect_pairing_traced(&route.address, &fingerprint).await
            };
            (result, attempt)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn routes_come_in_preference_order() {
        let found = routes(&addresses(&[
            "mac.example.com:7420",
            "100.64.0.7:7420",
            "192.168.1.5:7420",
            "192.168.1.5:7420",
        ]));
        let kinds: Vec<_> = found.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [RouteKind::Lan, RouteKind::Tailscale, RouteKind::Public]
        );
        assert_eq!(
            better_than(&found, RouteKind::Public).len(),
            2,
            "a public route has two better ones"
        );
        assert!(better_than(&found, RouteKind::Lan).is_empty());
    }

    #[test]
    fn failback_needs_a_route_within_one_and_a_half_times() {
        let ms = Duration::from_millis;
        assert!(worth_failing_back(ms(300), ms(200)));
        assert!(!worth_failing_back(ms(400), ms(200)));
        assert!(worth_failing_back(ms(10), ms(200)));
        // A few milliseconds of jitter is no reason to move.
        assert!(worth_failing_back(ms(4), ms(2)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dead_first_route_costs_the_stagger_not_its_timeout() {
        let found = routes(&addresses(&["192.168.1.5:7420", "100.64.0.7:7420"]));
        let started = Instant::now();
        let raced = race(&found, STAGGER, |route| async move {
            let mut attempt = Attempt::new(route.address.clone());
            if route.kind == RouteKind::Lan {
                // Nothing answers: it would sit until the connect timeout.
                tokio::time::sleep(Duration::from_secs(30)).await;
                return (Err("timed out".to_owned()), attempt);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            attempt.passed(crate::trace::Stage::Connect, Duration::from_millis(5));
            (Ok(route.address), attempt)
        })
        .await;
        let won = raced.won.expect("the second route wins");
        assert_eq!(won.route.kind, RouteKind::Tailscale);
        assert_eq!(won.value, "100.64.0.7:7420");
        assert!(started.elapsed() < Duration::from_millis(400));
        assert_eq!(raced.attempts.len(), 1, "the unfinished route is dropped");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_route_starts_the_next_at_once() {
        let found = routes(&addresses(&["192.168.1.5:7420", "100.64.0.7:7420"]));
        let started = Instant::now();
        let raced = race(&found, STAGGER, |route| async move {
            let attempt = Attempt::new(route.address.clone());
            if route.kind == RouteKind::Lan {
                return (Err("refused".to_owned()), attempt);
            }
            (Ok(()), attempt)
        })
        .await;
        assert!(raced.won.is_some());
        assert!(started.elapsed() < Duration::from_millis(10));
        assert_eq!(raced.errors.len(), 1);
        assert_eq!(raced.attempts.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_preferred_route_wins_when_it_answers_inside_the_stagger() {
        let found = routes(&addresses(&["100.64.0.7:7420", "192.168.1.5:7420"]));
        let raced = race(&found, STAGGER, |route| async move {
            let attempt = Attempt::new(route.address.clone());
            tokio::time::sleep(Duration::from_millis(100)).await;
            (Ok::<_, String>(()), attempt)
        })
        .await;
        assert_eq!(raced.won.expect("won").route.kind, RouteKind::Lan);
    }

    #[tokio::test(start_paused = true)]
    async fn every_route_failing_gives_every_error() {
        let found = routes(&addresses(&["192.168.1.5:7420", "100.64.0.7:7420"]));
        let raced: Raced<(), String> = race(&found, STAGGER, |route| async move {
            (Err(route.address.clone()), Attempt::new(route.address))
        })
        .await;
        assert!(raced.won.is_none());
        assert_eq!(raced.errors.len(), 2);
        assert_eq!(raced.attempts.len(), 2);
    }
}
