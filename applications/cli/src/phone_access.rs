//! `ot phone-access on|off|status`: let phones reach the daemon, or not (ADR-10, ADR-15).
//!
//! The setting is saved in the data folder and applies at once, without restarting the daemon.
//! It talks to the daemon over its Unix socket, as the local user.

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::{DEFAULT_PHONE_BIND, OtApiClient, PhoneAccess, PhoneAccessUpdate};

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Turn phone access on: serve phones over TCP+TLS, on a private network.
    On {
        #[command(flatten)]
        at: Where,
        #[command(flatten)]
        addresses: Addresses,
    },
    /// Turn phone access off: stop listening and close every open phone connection. Paired
    /// devices stay paired.
    Off {
        #[command(flatten)]
        at: Where,
    },
    /// Show whether phone access is on, where it listens and what a pairing code carries.
    Status {
        #[command(flatten)]
        at: Where,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Addresses {
    /// The address to listen on, saved for next time. Default: `0.0.0.0:7420` (every interface).
    /// Bind a private-network address or `0.0.0.0`; never expose it to the internet.
    #[arg(long, value_name = "HOST:PORT")]
    bind: Option<String>,
    /// The `host:port` a phone should use, put in the pairing code; repeat or comma-separate for
    /// several (a LAN address and a Tailscale one). Saved; replaces the saved list.
    #[arg(
        long,
        value_name = "HOST:PORT",
        value_delimiter = ',',
        conflicts_with = "clear_advertise"
    )]
    advertise: Vec<String>,
    /// Forget the saved advertised addresses: use the bind address, or this Mac's LAN address.
    #[arg(long)]
    clear_advertise: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match action {
        Action::On { at, addresses } => {
            let socket = at.socket()?;
            let update = PhoneAccessUpdate {
                enabled: Some(true),
                bind: addresses.bind,
                advertise: if addresses.clear_advertise {
                    Some(Vec::new())
                } else if addresses.advertise.is_empty() {
                    None
                } else {
                    Some(addresses.advertise)
                },
            };
            let state = runtime.block_on(set(&socket, update))?;
            print!("{}", report(&state));
            println!("Next: `ot pair` shows a code for the phone.");
            Ok(())
        }
        Action::Off { at } => {
            let socket = at.socket()?;
            let update = PhoneAccessUpdate {
                enabled: Some(false),
                ..PhoneAccessUpdate::default()
            };
            let state = runtime.block_on(set(&socket, update))?;
            print!("{}", report(&state));
            Ok(())
        }
        Action::Status { at, json } => {
            let socket = at.socket()?;
            let state = runtime.block_on(async {
                connect(&socket)
                    .await?
                    .phone_access_get()
                    .await
                    .context("reading phone access")
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&state)?);
            } else {
                print!("{}", report(&state));
            }
            if state.enabled && state.listening.is_none() {
                bail!("phone access is on but not listening");
            }
            Ok(())
        }
    }
}

async fn set(socket: &std::path::Path, update: PhoneAccessUpdate) -> anyhow::Result<PhoneAccess> {
    connect(socket)
        .await?
        .phone_access_set(update)
        .await
        .context("changing phone access")
}

/// What `status`, `on` and `off` print.
fn report(state: &PhoneAccess) -> String {
    let mut out = String::new();
    let line = |out: &mut String, label: &str, value: &str| {
        out.push_str(&format!("  {label:<13}{value}\n"));
    };
    out.push_str(&format!(
        "phone access: {}\n",
        match (&state.listening, state.enabled) {
            (Some(_), _) => "on",
            (None, true) => "on, but not listening",
            (None, false) => "off",
        }
    ));
    match &state.listening {
        Some(listening) => {
            line(&mut out, "listening:", listening);
            line(&mut out, "pairing code:", &state.addresses.join(", "));
            if let Some(fingerprint) = &state.fingerprint {
                line(&mut out, "tls pin:", &format!("sha256:{fingerprint}"));
            }
        }
        None => {
            let default = if state.bind == DEFAULT_PHONE_BIND {
                " (default)"
            } else {
                ""
            };
            line(&mut out, "bind:", &format!("{}{default}", state.bind));
        }
    }
    if !state.advertise.is_empty() {
        line(&mut out, "advertise:", &state.advertise.join(", "));
    }
    if let Some(by) = &state.fixed_by {
        line(
            &mut out,
            "fixed by:",
            &format!("{by} (restart otd without it to change this setting)"),
        );
    }
    if let Some(error) = &state.error {
        line(&mut out, "problem:", error);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_says_where_phones_connect() {
        let on = PhoneAccess {
            enabled: true,
            listening: Some("0.0.0.0:7420".to_owned()),
            addresses: vec!["192.168.1.20:7420".to_owned()],
            fingerprint: Some("ab".repeat(32)),
            ..PhoneAccess::default()
        };
        let text = report(&on);
        assert!(text.starts_with("phone access: on\n"), "{text}");
        assert!(text.contains("192.168.1.20:7420") && text.contains("sha256:abab"));
        assert!(report(&PhoneAccess::default()).contains("phone access: off"));
        let broken = PhoneAccess {
            enabled: true,
            error: Some("address in use".to_owned()),
            ..PhoneAccess::default()
        };
        let text = report(&broken);
        assert!(
            text.contains("not listening") && text.contains("address in use"),
            "{text}"
        );
    }
}
