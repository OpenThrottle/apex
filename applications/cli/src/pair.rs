//! `ot pair` and `ot devices`: pair a phone and manage paired devices (ADR-10).
//!
//! These talk to the daemon over its Unix socket, as the local user; a paired phone cannot start a
//! pairing or revoke another phone.

use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::OtApiClient;
use ot_client::domain::{Device, UnixMillis};
use qrcode::QrCode;
use qrcode::render::unicode;

use crate::daemon::{Where, connect};

#[derive(Debug, ClapArgs)]
pub(crate) struct PairArgs {
    #[command(flatten)]
    at: Where,
    /// Print only the pairing payload, for scripts and for pasting into the phone.
    #[arg(long)]
    payload_only: bool,
    /// Do not draw the QR code in the terminal.
    #[arg(long)]
    no_qr: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum DevicesAction {
    /// List paired devices.
    List {
        #[command(flatten)]
        at: Where,
    },
    /// Revoke a device by id (or a unique prefix of it). Its token stops working at once.
    Revoke {
        #[command(flatten)]
        at: Where,
        /// The device id, as `ot devices list` prints it.
        id: String,
    },
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

pub(crate) fn pair(args: &PairArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let invite = runtime()?.block_on(async {
        let client = connect(&socket).await?;
        client
            .pairing_begin()
            .await
            .context("the daemon would not start a pairing")
    })?;
    if args.payload_only {
        println!("{}", invite.payload);
        return Ok(());
    }
    let minutes = (invite.expires_at.0 - UnixMillis::now().0).max(0) / 60_000;
    println!("Pair a phone: scan this with the OpenThrottle app, or paste the code below.");
    println!("The code works once and expires in about {minutes} minutes.\n");
    if !args.no_qr {
        match QrCode::new(invite.payload.as_bytes()) {
            Ok(code) => println!(
                "{}\n",
                code.render::<unicode::Dense1x2>().quiet_zone(true).build()
            ),
            Err(err) => eprintln!("(could not draw a QR code: {err})"),
        }
    }
    println!("{}\n", invite.payload);
    println!("certificate fingerprint: {}", invite.fingerprint);
    println!("reachable at:            {}", invite.addresses.join(", "));
    Ok(())
}

pub(crate) fn devices(action: DevicesAction) -> anyhow::Result<()> {
    match action {
        DevicesAction::List { at } => {
            let socket = at.socket()?;
            let devices = runtime()?.block_on(async {
                connect(&socket)
                    .await?
                    .device_list()
                    .await
                    .context("listing devices")
            })?;
            print!("{}", table(&devices, UnixMillis::now()));
            Ok(())
        }
        DevicesAction::Revoke { at, id } => {
            let socket = at.socket()?;
            let revoked = runtime()?.block_on(async {
                let client = connect(&socket).await?;
                let devices = client.device_list().await.context("listing devices")?;
                let device = find(&devices, &id)?;
                client
                    .device_revoke(device.id)
                    .await
                    .context("revoking the device")?;
                anyhow::Ok(device.clone())
            })?;
            println!("revoked {} ({})", revoked.name, revoked.id);
            Ok(())
        }
    }
}

/// The one device whose id starts with `prefix`.
fn find<'a>(devices: &'a [Device], prefix: &str) -> anyhow::Result<&'a Device> {
    let prefix = prefix.trim().to_ascii_lowercase();
    if prefix.is_empty() {
        bail!("give a device id");
    }
    let mut matches = devices
        .iter()
        .filter(|device| device.id.to_string().starts_with(&prefix));
    match (matches.next(), matches.next()) {
        (Some(device), None) => Ok(device),
        (None, _) => bail!("no paired device has an id starting with {prefix}"),
        (Some(_), Some(_)) => {
            bail!("more than one device id starts with {prefix}; give more of it")
        }
    }
}

fn table(devices: &[Device], now: UnixMillis) -> String {
    if devices.is_empty() {
        return "no paired devices; run `ot pair` to pair a phone\n".to_owned();
    }
    let mut out = String::new();
    for device in devices {
        let seen = device.last_seen_at.map_or_else(
            || "never connected".to_owned(),
            |at| format!("last seen {} ago", ago(now.0 - at.0)),
        );
        out.push_str(&format!("{}  {}  ({seen})\n", device.id, device.name));
    }
    out
}

fn ago(millis: i64) -> String {
    let secs = u64::try_from(millis.max(0)).unwrap_or(0) / 1_000;
    let elapsed = Duration::from_secs(secs);
    match elapsed.as_secs() {
        0..=59 => format!("{}s", elapsed.as_secs()),
        60..=3_599 => format!("{}m", elapsed.as_secs() / 60),
        3_600..=86_399 => format!("{}h", elapsed.as_secs() / 3_600),
        _ => format!("{}d", elapsed.as_secs() / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::DeviceId;

    use super::*;

    fn device(name: &str, seen: Option<i64>) -> Device {
        Device {
            id: DeviceId::new_v7(),
            name: name.to_owned(),
            created_at: UnixMillis(0),
            last_seen_at: seen.map(UnixMillis),
        }
    }

    #[test]
    fn a_prefix_finds_one_device() -> anyhow::Result<()> {
        let devices = [device("a", None), device("b", None)];
        let id = devices[1].id.to_string();
        assert_eq!(find(&devices, &id)?.name, "b");
        assert!(find(&devices, "").is_err());
        assert!(find(&devices, "zzzz").is_err());
        // Time-ordered v7 ids made together share a long prefix: one character is ambiguous.
        assert!(find(&devices, &id[..2]).is_err());
        Ok(())
    }

    #[test]
    fn the_table_says_when_each_device_was_seen() {
        let now = UnixMillis(10 * 60_000);
        let out = table(&[device("iPhone", Some(60_000)), device("iPad", None)], now);
        assert!(out.contains("iPhone  (last seen 9m ago)"), "{out}");
        assert!(out.contains("iPad  (never connected)"), "{out}");
        assert!(table(&[], now).contains("ot pair"));
    }
}
