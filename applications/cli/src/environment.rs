//! `ot environment` (plan 01a2d21b): this computer's name and the machines it is linked to, as
//! Settings › Machines has them.
//!
//! Thin clients over `environment.*` and `machines.*`. Nothing here asks for a linked machine's
//! credentials, and no pairing code is ever printed back.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{ArgGroup, Args as ClapArgs, Subcommand};
use ot_client::domain::UnixMillis;
use ot_client::{
    Client, EndpointKind, Environment, LinkState, LinkedMachine, OtApiClient, PairingPayload,
};
use serde_json::json;

use crate::daemon::{Where, call_timeout_or, connect};
use crate::repo::rpc_error;

/// How long a call that reaches the other machine may take; the daemon's own limits are shorter.
const LINK_TIMEOUT: Duration = Duration::from_secs(45);
/// How often a link waiting for approval is looked at.
const POLL: Duration = Duration::from_millis(500);
const PAIRING_PREFIX: &str = "ot-pair://";

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Show this computer's name, and its host name.
    Show(ReadArgs),
    /// Name this computer, as every device shows it. `--reset` goes back to the host name.
    Name(NameArgs),
    /// List the linked machines.
    List(ReadArgs),
    /// Link a machine, by its pairing code or by asking it to approve this one.
    Link(LinkArgs),
    /// Call a linked machine something else.
    Rename(RenameArgs),
    /// Unlink a machine: revoke this computer's token on it and forget it. Asks first.
    Unlink(UnlinkArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ReadArgs {
    #[command(flatten)]
    at: Where,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
#[command(group(ArgGroup::new("what").required(true).args(["name", "reset"])))]
pub(crate) struct NameArgs {
    #[command(flatten)]
    at: Where,
    /// The new name.
    name: Option<String>,
    /// Use the host name again.
    #[arg(long)]
    reset: bool,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
#[command(group(ArgGroup::new("how").required(true).args(["code", "request"])))]
pub(crate) struct LinkArgs {
    #[command(flatten)]
    at: Where,
    /// The other machine's `host:port`. With `--code` it is optional, and tried along with the
    /// addresses the code carries.
    #[arg(required_unless_present = "code")]
    address: Option<String>,
    /// Its pairing code (`ot-pair://…`): on that machine, Settings › Paired devices, Pair a phone,
    /// or `ot pair --payload-only`.
    #[arg(long)]
    code: Option<String>,
    /// Ask to be let in: shows a short code to approve on that machine, and waits.
    #[arg(long)]
    request: bool,
    /// What to call it here. Default: its own name.
    #[arg(long)]
    name: Option<String>,
    /// The linked machine as JSON, for scripts. The short code of `--request` goes to stderr.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RenameArgs {
    #[command(flatten)]
    at: Where,
    /// The linked machine, as `ot environment list` shows it.
    name: String,
    /// What to call it from now on.
    new_name: String,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct UnlinkArgs {
    #[command(flatten)]
    at: Where,
    /// The linked machine, as `ot environment list` shows it.
    name: String,
    /// Do not ask first (required when stdin is not a terminal).
    #[arg(long)]
    yes: bool,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::Show(args) => show(&args).await,
            Action::Name(args) => name(args).await,
            Action::List(args) => list(&args).await,
            Action::Link(args) => link(args).await,
            Action::Rename(args) => rename(args).await,
            Action::Unlink(args) => unlink(&args).await,
        }
    })
}

/// `call`, given up after `limit` (or `OT_CALL_TIMEOUT_MS`).
async fn within<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, ot_client::ClientError>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(call_timeout_or(limit), call)
        .await
        .context("timed out asking the daemon")?
        .map_err(rpc_error)
}

const QUICK: Duration = Duration::from_secs(5);

async fn client(at: &Where) -> anyhow::Result<Client> {
    connect(&at.socket()?).await
}

fn print_environment(environment: &Environment, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(environment)?);
    } else {
        println!("Name:      {}", environment.name);
        println!("Host name: {}", environment.host_name);
    }
    Ok(())
}

async fn show(args: &ReadArgs) -> anyhow::Result<()> {
    let client = client(&args.at).await?;
    let environment = within(QUICK, client.environment_get()).await?;
    print_environment(&environment, args.json)
}

async fn name(args: NameArgs) -> anyhow::Result<()> {
    let client = client(&args.at).await?;
    // The group makes it one or the other, so `--reset` is no name.
    let environment = within(QUICK, client.environment_rename(args.name)).await?;
    print_environment(&environment, args.json)
}

async fn list(args: &ReadArgs) -> anyhow::Result<()> {
    let client = client(&args.at).await?;
    let machines = within(QUICK, client.machines_list()).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&machines)?);
    } else if machines.is_empty() {
        println!("No machines are linked.");
    } else {
        let now = UnixMillis::now();
        for machine in &machines {
            println!("{}", line(machine, now));
        }
    }
    Ok(())
}

/// One linked machine on two lines, in the words of Settings › Machines.
fn line(machine: &LinkedMachine, now: UnixMillis) -> String {
    let route = match machine.route {
        EndpointKind::Lan => "LAN",
        EndpointKind::Tailscale => "Tailscale",
        EndpointKind::Vpn => "VPN",
        EndpointKind::Public => "Public",
        EndpointKind::Ssh => "SSH",
        EndpointKind::Relay => "Relay",
    };
    let access = machine
        .scopes
        .map_or_else(|| "Not known".to_owned(), |scopes| scopes.label());
    let seen = machine.last_seen_at.map_or_else(
        || "Not used yet".to_owned(),
        |at| {
            let ago = u64::try_from(now.0 - at.0).unwrap_or(0);
            format!("Last used {} ago", crate::doctor::duration(ago))
        },
    );
    format!(
        "{}  {route} · {access} access · {seen}\n    {}",
        machine.name,
        machine.addresses.join(", ")
    )
}

/// The code with `address` put first among the addresses it carries.
fn with_address(code: &str, address: Option<&str>) -> anyhow::Result<String> {
    let mut payload = PairingPayload::parse(code.trim()).context("--code")?;
    let Some(address) = address else {
        return Ok(payload.encode());
    };
    let mut endpoints = payload.endpoints();
    let kind = endpoints
        .iter()
        .find(|endpoint| endpoint.address == address)
        .map_or_else(
            || EndpointKind::of_address(address),
            |endpoint| endpoint.kind,
        );
    endpoints.retain(|endpoint| endpoint.address != address);
    payload.addresses = std::iter::once(address.to_owned())
        .chain(endpoints.iter().map(|endpoint| endpoint.address.clone()))
        .collect();
    payload.kinds = std::iter::once(kind)
        .chain(endpoints.iter().map(|endpoint| endpoint.kind))
        .collect();
    Ok(payload.encode())
}

async fn link(args: LinkArgs) -> anyhow::Result<()> {
    let address = args.address.as_deref().map(str::trim);
    // Before anything could echo it back.
    if address.is_some_and(|address| address.starts_with(PAIRING_PREFIX)) {
        bail!("that is a pairing code, not an address: pass it with --code");
    }
    let machine = match (&args.code, address) {
        (Some(code), _) => {
            let target = with_address(code, address)?;
            let client = client(&args.at).await?;
            within(LINK_TIMEOUT, client.machines_link(target, args.name)).await?
        }
        (None, Some(address)) => {
            let client = client(&args.at).await?;
            request(&client, address, args.name, args.json).await?
        }
        (None, None) => bail!("give the other machine's address as host:port"),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&machine)?);
    } else {
        println!("Linked as {}.", machine.name);
    }
    Ok(())
}

/// Ask `address` to let this computer in, show the code and wait for the answer. Ctrl-C stops
/// waiting.
async fn request(
    client: &Client,
    address: &str,
    name: Option<String>,
    json: bool,
) -> anyhow::Result<LinkedMachine> {
    let pending = within(
        LINK_TIMEOUT,
        client.machines_request_link(address.to_owned(), name),
    )
    .await?;
    let asking = format!(
        "Asking {address}. On that machine, approve the code {} (Settings › Paired devices, or `ot \
         devices approve {}`). Its certificate starts {}.",
        pending.code, pending.code, pending.fingerprint
    );
    if json {
        eprintln!("{asking}");
    } else {
        println!("{asking}");
    }
    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    let machine = loop {
        tokio::select! {
            _ = &mut stop => {
                within(QUICK, client.machines_cancel_link(pending.id.clone())).await?;
                bail!("cancelled: {address} was not linked");
            }
            () = tokio::time::sleep(POLL) => {}
        }
        let all = within(QUICK, client.machines_pending()).await?;
        match all.into_iter().find(|link| link.id == pending.id) {
            Some(link) => match link.state {
                LinkState::Waiting => {}
                LinkState::Linked { machine } => break machine,
                LinkState::Failed { message } => bail!("{message}"),
            },
            None => bail!("the request is gone: was it cancelled, or the daemon restarted?"),
        }
    };
    within(QUICK, client.machines_list())
        .await?
        .into_iter()
        .find(|linked| linked.name == machine)
        .with_context(|| format!("{machine} was linked, and is already gone"))
}

async fn rename(args: RenameArgs) -> anyhow::Result<()> {
    let client = client(&args.at).await?;
    let machine = within(
        QUICK,
        client.machines_rename(args.name.clone(), args.new_name),
    )
    .await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&machine)?);
    } else {
        println!("{} is now {}.", args.name, machine.name);
    }
    Ok(())
}

async fn unlink(args: &UnlinkArgs) -> anyhow::Result<()> {
    let client = client(&args.at).await?;
    let name = &args.name;
    let machines = within(QUICK, client.machines_list()).await?;
    if !machines.iter().any(|machine| &machine.name == name) {
        bail!("no linked machine is named {name:?}; see `ot environment list`");
    }
    if !args.yes {
        confirm_unlink(name)?;
    }
    let revoked = within(LINK_TIMEOUT, client.machines_unlink(name.clone())).await?;
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "name": name, "revoked": revoked }))?
        );
    } else if revoked {
        println!("Unlinked {name}.");
    } else {
        println!(
            "Unlinked {name}, but it could not be reached to revoke this computer's token. Revoke \
             it there: Settings › Paired devices, or `ot devices revoke`."
        );
    }
    Ok(())
}

/// The y/N question before unlinking; refuses when nobody can answer it.
fn confirm_unlink(name: &str) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        bail!("not unlinked: pass --yes to unlink {name} without being asked");
    }
    eprint!("Unlink {name}? This revokes this computer's token on it and forgets it. [y/N] ");
    std::io::stderr().flush().ok();
    let mut answer = String::new();
    stdin
        .lock()
        .read_line(&mut answer)
        .context("reading the answer")?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("not unlinked: {name} left as it was")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_goes_first_in_the_code_once() {
        let code = format!(
            "ot-pair://{}/{}?addr=192.168.1.5:7420&addr=studio.tail1.ts.net:7420",
            "ab".repeat(32),
            "cd".repeat(32)
        );
        let addresses = |address| {
            let text = with_address(&code, address).expect("a code");
            PairingPayload::parse(&text).expect("parses").addresses
        };
        assert_eq!(
            addresses(Some("studio.tail1.ts.net:7420")),
            ["studio.tail1.ts.net:7420", "192.168.1.5:7420"]
        );
        assert_eq!(
            addresses(Some("10.0.0.9:1")),
            ["10.0.0.9:1", "192.168.1.5:7420", "studio.tail1.ts.net:7420"]
        );
        assert_eq!(
            addresses(None),
            ["192.168.1.5:7420", "studio.tail1.ts.net:7420"]
        );
    }
}
