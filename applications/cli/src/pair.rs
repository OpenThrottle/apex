//! `ot pair` and `ot devices`: pair a phone and manage paired devices (ADR-10).
//!
//! These talk to the daemon over its Unix socket, as the local user; a paired phone cannot start a
//! pairing or revoke another phone.

use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::OtApiClient;
use ot_client::domain::{Device, DevicePreset, UnixMillis};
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
    /// What the new device may do: `read-only`, `standard` (also sends messages and answers
    /// approvals) or `full` (also terminals and settings).
    #[arg(long, value_enum, default_value = "full")]
    access: Access,
    /// Instead of showing a code, ask another computer's daemon to let this machine in: prints an
    /// 8-character code, and waits for someone to approve it on a paired device or with
    /// `ot devices approve`. Needs `--host`. The credentials are saved as a linked machine.
    #[arg(long, requires = "host")]
    request: bool,
    /// With `--request`: the other daemon's `host:port`.
    #[arg(long, requires = "request")]
    host: Option<String>,
    /// With `--request`: have this machine's own daemon (`otd`) make the request and keep the
    /// result, so the other machine becomes one of its linked machines (Settings › Machines) and
    /// is offered to every device paired here. Meant for a headless host with no app.
    /// `--save-as` names the linked machine.
    #[arg(long, requires = "request")]
    link: bool,
    /// With `--request` or `--local-token`: what to call this machine (default: its host name).
    #[arg(long)]
    name: Option<String>,
    /// Make a device token on this machine and print it as one JSON object, with no code to read
    /// out: whoever can run this is already this user (it is how OpenThrottle adds an SSH host,
    /// over the SSH connection). Turns on a listener on this machine's loopback only if there is
    /// none; nothing is exposed to the network. Local only.
    #[arg(long, conflicts_with_all = ["request", "link", "payload_only", "no_qr"])]
    local_token: bool,
    /// With `--local-token`: what the token may do, as a comma-separated list of `read`,
    /// `operate`, `terminal` and `admin`. Default: all four.
    #[arg(long, requires = "local_token", value_name = "SCOPES")]
    scopes: Option<String>,
    /// With `--request`: the linked machine's name to save the credentials under (default: the
    /// host's address, made file-safe).
    #[arg(long, requires = "request")]
    save_as: Option<String>,
}

/// A device's preset, as typed on the command line.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum Access {
    ReadOnly,
    Standard,
    Full,
}

impl From<Access> for DevicePreset {
    fn from(access: Access) -> Self {
        match access {
            Access::ReadOnly => Self::ReadOnly,
            Access::Standard => Self::Standard,
            Access::Full => Self::Full,
        }
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum DevicesAction {
    /// List paired devices.
    List {
        #[command(flatten)]
        at: Where,
    },
    /// Change what a device may do, without pairing it again. Its open connections close.
    Access {
        #[command(flatten)]
        at: Where,
        /// The device id, as `ot devices list` prints it.
        id: String,
        /// `read-only`, `standard` or `full`.
        #[arg(value_enum)]
        access: Access,
    },
    /// Approve a device that asked to be let in (`ot pair --request`, or "Request access" in the
    /// app) by the code it shows. A wrong code counts toward a one-minute lockout.
    Approve {
        #[command(flatten)]
        at: Where,
        /// The 8-character code on the new device, with or without the dash.
        code: String,
        /// What the new device may do.
        #[arg(long, value_enum, default_value = "standard")]
        access: Access,
    },
    /// List the devices waiting for approval, with their codes.
    Requests {
        #[command(flatten)]
        at: Where,
    },
    /// Turn a waiting request down, by its code.
    Deny {
        #[command(flatten)]
        at: Where,
        /// The 8-character code on the new device.
        code: String,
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
    if args.local_token {
        return local_token(args);
    }
    if args.request && args.link {
        return request_link(args);
    }
    if args.request {
        return request(args);
    }
    let socket = args.at.socket()?;
    let invite = runtime()?.block_on(async {
        let client = connect(&socket).await?;
        client
            .pairing_begin(Some(DevicePreset::from(args.access).scopes()))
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

/// The preferred loopback port for a host's daemon to listen on for the machine that manages it over
/// SSH (the sign-in server uses 7421; phone access 7420). Not the only one: when it is taken, a free
/// concrete port is saved instead, and `LocalToken.port` reports the port actually bound.
const SSH_HOST_PORT: u16 = 7422;

/// Whether a bind failure, as the daemon words it, is "that address is already in use".
fn is_address_in_use(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("address already in use")
}

/// A loopback port nothing listens on now.
fn free_loopback_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port())
}

/// `ot pair --local-token`: make a device token here and print it with where to reach the daemon.
fn local_token(args: &PairArgs) -> anyhow::Result<()> {
    use ot_client::PhoneAccessUpdate;
    use ot_client::domain::DeviceScopes;

    let scopes = match &args.scopes {
        Some(csv) => DeviceScopes::from_csv(csv)
            .with_context(|| format!("{csv:?} is not a list of read, operate, terminal, admin"))?,
        None => DeviceScopes::FULL,
    };
    let name = args
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .context("--local-token needs --name, what to call the device")?;
    let socket = args.at.socket()?;
    let made = runtime()?.block_on(async {
        let client = connect(&socket).await?;
        let mut state = client
            .phone_access_get()
            .await
            .context("reading phone access")?;
        if state.listening.is_none() {
            // Only the loopback: reachable through SSH and nothing else.
            let listen = |port: u16| {
                client.phone_access_set(PhoneAccessUpdate {
                    enabled: Some(true),
                    bind: Some(format!("127.0.0.1:{port}")),
                    advertise: None,
                })
            };
            state = match listen(SSH_HOST_PORT).await {
                Ok(state) => state,
                // Something else holds the port (`ot-mcp --http` defaults to it too): take a free
                // one. A fixed number, so the address the managing machine records survives a restart.
                Err(taken) if is_address_in_use(&taken.to_string()) => {
                    let port = free_loopback_port().with_context(|| {
                        format!("{SSH_HOST_PORT} is taken ({taken}) and no other port is free")
                    })?;
                    listen(port).await.with_context(|| {
                        format!("{SSH_HOST_PORT} is taken ({taken}), and so is {port}")
                    })?
                }
                // Any other failure is reported as it is.
                Err(other) => {
                    return Err(anyhow::Error::new(other).context("turning on phone access"));
                }
            };
        }
        let listening = state.listening.clone().with_context(|| {
            format!(
                "the daemon is not listening{}",
                state
                    .error
                    .as_deref()
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default()
            )
        })?;
        let port = listening
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse::<u16>().ok())
            .with_context(|| format!("cannot read a port from {listening:?}"))?;
        let fingerprint = state
            .fingerprint
            .clone()
            .context("the daemon has no certificate fingerprint to pin")?;
        let paired = client
            .device_mint(name, scopes)
            .await
            .context("making the device token")?;
        Ok::<_, anyhow::Error>(ot_client::LocalToken {
            paired,
            fingerprint,
            port,
        })
    })?;
    println!("{}", serde_json::to_string(&made)?);
    Ok(())
}

/// `ot pair --request --link`: this machine's `otd` asks the daemon at `--host` to let it in. The
/// code is approved from any device of that machine with `admin` (or there with `ot devices
/// approve`); `otd` then holds the token and lists that machine under Settings › Machines.
fn request_link(args: &PairArgs) -> anyhow::Result<()> {
    use ot_client::LinkState;

    let host = args.host.clone().context("--request needs --host")?;
    let socket = args.at.socket()?;
    runtime()?.block_on(async {
        let client = connect(&socket).await?;
        let pending = client
            .machines_request_link(host.clone(), args.save_as.clone())
            .await
            .with_context(|| format!("asking {host} for access"))?;
        let minutes = (pending.expires_at.0 - UnixMillis::now().0).max(0) / 60_000;
        println!("Waiting to be linked to {host}.\n");
        println!("    code: {}\n", pending.code);
        println!(
            "Approve it from a paired device (Settings › Paired devices), or on that computer: ot devices approve {}",
            pending.code
        );
        println!("It expires in about {minutes} minutes.");
        println!(
            "certificate fingerprint: {}… (the approval card shows the same)",
            pending.fingerprint
        );
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let all = client.machines_pending().await.context("checking the link")?;
            match all.iter().find(|p| p.id == pending.id).map(|p| &p.state) {
                Some(LinkState::Linked { machine }) => {
                    println!("Linked as {machine:?}. This machine now shows it under Settings › Machines.");
                    return Ok(());
                }
                Some(LinkState::Failed { message }) => bail!("{message}"),
                Some(LinkState::Waiting) => {}
                None => bail!("the request is gone"),
            }
        }
    })
}

/// `ot pair --request`: ask a daemon to let this machine in, show the code, wait, save the token.
fn request(args: &PairArgs) -> anyhow::Result<()> {
    use ot_client::access::{POLL_INTERVAL, await_access, request_access};

    let host = args.host.clone().context("--request needs --host")?;
    let name = args
        .name
        .clone()
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| "headless host".to_owned());
    let dir = ot_client::machines::machines_dir().context("HOME is not set")?;
    let save_as = args.save_as.clone().unwrap_or_else(|| {
        host.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    });
    anyhow::ensure!(
        ot_client::machines::plain_name(&save_as),
        "{save_as:?} is not a file-safe name; pass --save-as"
    );
    let paired = runtime()?.block_on(async {
        let requested = request_access(&host, &name)
            .await
            .with_context(|| format!("asking {host} for access"))?;
        let minutes = (requested.ticket.expires_at.0 - UnixMillis::now().0).max(0) / 60_000;
        println!("Waiting to be let in by {host} as {name:?}.\n");
        println!("    code: {}\n", requested.ticket.code);
        println!(
            "Approve it from a paired device (Settings › Paired devices), or on that computer: ot devices approve {}",
            requested.ticket.code
        );
        println!("It expires in about {minutes} minutes.");
        println!(
            "certificate fingerprint: {} (the approval card shows the same)",
            requested.fingerprint
        );
        let paired = await_access(&host, &requested, POLL_INTERVAL)
            .await
            .context("waiting for approval")?;
        Ok::<_, anyhow::Error>((paired, requested.fingerprint))
    })?;
    let (paired, fingerprint) = paired;
    let file = dir.join(format!("{save_as}.json"));
    save_credentials(&file, &paired, &fingerprint, &host)?;
    println!(
        "Approved as {} ({}). Saved {} as the linked machine {save_as:?}.",
        paired.device.name,
        paired.device.scopes.label(),
        file.display()
    );
    Ok(())
}

/// Write a linked machine's credentials, readable by their owner only.
fn save_credentials(
    file: &std::path::Path,
    paired: &ot_client::PairedDevice,
    fingerprint: &str,
    host: &str,
) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};

    if let Some(dir) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    let body = serde_json::to_string_pretty(&serde_json::json!({
        "token": paired.token,
        "fingerprint": fingerprint,
        "addresses": [host],
        "deviceId": paired.device.id.to_string(),
        "deviceName": paired.device.name,
    }))?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)
        .with_context(|| format!("writing {}", file.display()))?;
    out.write_all(body.as_bytes())?;
    Ok(())
}

pub(crate) fn devices(action: DevicesAction) -> anyhow::Result<()> {
    match action {
        DevicesAction::Approve { at, code, access } => {
            let socket = at.socket()?;
            let device = runtime()?.block_on(async {
                connect(&socket)
                    .await?
                    .pairing_approve(code, Some(DevicePreset::from(access).scopes()))
                    .await
                    .context("approving the device")
            })?;
            println!(
                "approved {} ({}) as {}",
                device.name,
                device.id,
                device.scopes.label()
            );
            Ok(())
        }
        DevicesAction::Requests { at } => {
            let socket = at.socket()?;
            let waiting = runtime()?.block_on(async {
                connect(&socket)
                    .await?
                    .pairing_requests()
                    .await
                    .context("listing requests")
            })?;
            if waiting.is_empty() {
                println!("no device is waiting for approval");
            }
            for request in waiting {
                println!("{}  {}", request.code, request.name);
            }
            Ok(())
        }
        DevicesAction::Deny { at, code } => {
            let socket = at.socket()?;
            runtime()?.block_on(async {
                let client = connect(&socket).await?;
                let waiting = client
                    .pairing_requests()
                    .await
                    .context("listing requests")?;
                let wanted = code.replace('-', "").to_ascii_uppercase();
                let request = waiting
                    .iter()
                    .find(|r| r.code.replace('-', "") == wanted)
                    .with_context(|| format!("no device is waiting with the code {code}"))?;
                client
                    .pairing_deny(request.id.clone())
                    .await
                    .context("turning the device down")?;
                println!("turned down {}", request.name);
                Ok::<_, anyhow::Error>(())
            })?;
            Ok(())
        }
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
        DevicesAction::Access { at, id, access } => {
            let socket = at.socket()?;
            let changed = runtime()?.block_on(async {
                let client = connect(&socket).await?;
                let devices = client.device_list().await.context("listing devices")?;
                let device = find(&devices, &id)?;
                client
                    .device_set_scopes(device.id, DevicePreset::from(access).scopes())
                    .await
                    .context("changing the device's access")
            })?;
            println!(
                "{} ({}) is now {}",
                changed.name,
                changed.id,
                changed.scopes.label()
            );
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
        out.push_str(&format!(
            "{}  {}  [{}]  ({seen})\n",
            device.id,
            device.name,
            device.scopes.label()
        ));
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
            scopes: DevicePreset::Standard.scopes(),
        }
    }

    #[test]
    fn only_an_address_in_use_failure_falls_back() {
        assert!(is_address_in_use(
            "invalid input: could not listen on 127.0.0.1:7422: Address already in use (os error 48)"
        ));
        assert!(!is_address_in_use(
            "could not listen on 127.0.0.1:7422: Permission denied (os error 13)"
        ));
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
        assert!(
            out.contains("iPhone  [Standard]  (last seen 9m ago)"),
            "{out}"
        );
        assert!(out.contains("iPad  [Standard]  (never connected)"), "{out}");
        assert!(table(&[], now).contains("ot pair"));
    }
}
