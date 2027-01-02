//! Pull request sharing across machines (plan 01a2a1b0): two real `otd`s on the fake forge. This
//! one has no forge sign-in; `studio`, paired to it the way a phone is, has one. A read and a
//! review action go through `studio`, a merge does not, and with no machine holding a sign-in the
//! page gets a sign-in hint.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_app_core::pull_request_route::{
    connect, is_review_action, limit_to_reviews, read_through, sign_in_hint, write_through,
};
use ot_client::domain::{
    Capability, MergeMethod, MergeRequest, NewRepository, PullRequestWrite, RepositoryId,
};
use ot_client::{Client, OtApiClient};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

struct Daemon {
    _child: Child,
    socket: PathBuf,
    tcp: String,
    fingerprint: String,
}

impl Daemon {
    async fn start(dir: &Path, signed_out: bool) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        let mut command = Command::new(bins::otd()?);
        command
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .args(["--tcp", "127.0.0.1:0"])
            .arg("--model-dir")
            .arg(dir.join("no-model"))
            .args(["--secrets", "memory", "--forge", "fake"])
            .env("OT_MACHINES_DIR", dir.join("machines"))
            .env("RUST_LOG", "warn");
        if signed_out {
            command.env("OT_FAKE_ISSUES_UNREACHABLE", "1");
        } else {
            command.env_remove("OT_FAKE_ISSUES_UNREACHABLE");
        }
        let mut child = command
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(
            Duration::from_secs(30),
            BufReader::new(stdout).lines().next_line(),
        )
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
        let field = |name: &str| {
            ready
                .split_whitespace()
                .find_map(|kv| kv.strip_prefix(name))
                .map(str::to_owned)
        };
        let (Some(tcp), Some(fingerprint)) = (field("tcp="), field("fp=")) else {
            bail!("unexpected ready line: {ready}");
        };
        Ok(Self {
            _child: child,
            socket,
            tcp,
            fingerprint,
        })
    }

    async fn unix(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_unix(&self.socket).await?)
    }

    async fn link_as(&self, dir: &Path, name: &str) -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let invite = self.unix().await?.pairing_begin(None).await?;
        let payload = ot_client::PairingPayload::parse(&invite.payload)?;
        let pairing = ot_client::connect_pairing(&self.tcp, &payload.fingerprint).await?;
        let paired = pairing
            .pairing_complete(payload.secret, "laptop".to_owned())
            .await?;
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{name}.json"));
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "token": paired.token,
                "deviceId": paired.device.id.to_string(),
                "deviceName": "laptop",
                "fingerprint": self.fingerprint,
                "addresses": [self.tcp],
            }))?,
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
}

async fn register(client: &Client) -> anyhow::Result<(RepositoryId, String)> {
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/acme/app".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let remote = repository.remote_url.context("a normalized remote")?;
    Ok((repository.id, remote))
}

#[tokio::test]
async fn a_review_goes_through_a_linked_machine_that_is_signed_in() -> anyhow::Result<()> {
    let here_dir = tempfile::tempdir()?;
    let there_dir = tempfile::tempdir()?;
    let here = Daemon::start(here_dir.path(), true).await?;
    let there = Daemon::start(there_dir.path(), false).await?;
    let machines_dir = here_dir.path().join("machines");
    there.link_as(&machines_dir, "studio").await?;

    let local = here.unix().await?;
    let (local_id, remote) = register(&local).await?;
    let remote_client = there.unix().await?;
    let (remote_id, _) = register(&remote_client).await?;

    // This machine has no sign-in, and says why; studio has one.
    let access = ot_app_core::client::AppClient::pull_request_access(&local, local_id).await?;
    ensure!(!access.signed_in, "{access:?}");
    ensure!(
        access
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("gh auth login")),
        "{access:?}"
    );
    ensure!(
        ot_app_core::client::AppClient::pull_request_access(&remote_client, remote_id)
            .await?
            .signed_in
    );
    ensure!(
        ot_app_core::client::AppClient::pull_request_detail(&local, local_id, 15)
            .await
            .is_err(),
        "the read fails here"
    );

    // The read goes through studio, and names it.
    let linked = connect(&local, None).await;
    ensure!(linked.len() == 1, "studio answers");
    let read = read_through(&remote, 15, &linked)
        .await?
        .context("studio holds a sign-in")?;
    assert_eq!(read.machine, "studio");
    assert_eq!(read.detail.number, 15);

    // A review action succeeds there: the comment is on the pull request, on studio's forge.
    let comment = PullRequestWrite::Comment {
        body: "Through studio".to_owned(),
    };
    assert!(is_review_action(&comment));
    write_through(&remote, 15, comment, &linked[0]).await?;
    let after = remote_client.pull_requests_get(remote_id, 15, None).await?;
    ensure!(
        after.comments.iter().any(|c| c.body == "Through studio"),
        "{:?}",
        after.comments
    );

    // A merge is not a review action: the page disables it and a device may not do it anyway.
    let merge = PullRequestWrite::Merge(MergeRequest {
        method: MergeMethod::Squash,
        title: "Merge".to_owned(),
        body: String::new(),
        head_sha: None,
    });
    assert!(!is_review_action(&merge));
    ensure!(
        write_through(&remote, 15, merge, &linked[0]).await.is_err(),
        "a linked machine never merges"
    );
    let limited = limit_to_reviews(
        ot_app_core::client::AppClient::pull_request_capabilities(&remote_client, remote_id)
            .await?,
        "studio",
    );
    assert!(matches!(&limited.merge, Capability::Unsupported(why) if why.contains("studio")));
    assert_eq!(limited.comment, Capability::Supported);

    // No machine holding a sign-in: nothing to route through, and the hint says how to sign in.
    assert_eq!(read_through::<Client>(&remote, 15, &[]).await?, None);
    let hint = sign_in_hint(access.hint.as_deref());
    ensure!(
        hint.contains("gh auth login") && hint.contains("link a machine"),
        "{hint}"
    );
    Ok(())
}
