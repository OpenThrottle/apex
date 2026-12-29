//! SSH hosts (plan 01a2a1cb, R9): `machines.addSsh` against a host that is another computer.
//!
//! The host here is a stand-in `ssh` that runs the remote command on this machine with a home folder
//! of its own and relays a forward with a small Python script, so the whole path runs for real: the
//! release archive is checked and unpacked, `otd` starts on the "host", `ot pair --local-token` makes
//! the token there, and the linked machine is reached through the forward, pinned and with that
//! token. Skipped when `python3`, `tar` or a release platform is not available, as other
//! host-dependent tests are. (A real `sshd` would need a login for the test user; the stand-in is
//! the same code path up to the `ssh` binary.)

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{self, Daemon, Timing};
use ot_client::{EndpointKind, OtApiClient};
use sha2::{Digest as _, Sha256};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

const RELAY: &str = r#"
import signal, socket, sys, threading
signal.alarm(300)
l, r = int(sys.argv[1]), int(sys.argv[2])
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", l))
s.listen(16)
def pump(a, b):
    try:
        while True:
            d = a.recv(65536)
            if not d:
                break
            b.sendall(d)
    except OSError:
        pass
    finally:
        for x in (a, b):
            try:
                x.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
while True:
    c, _ = s.accept()
    u = socket.create_connection(("127.0.0.1", r))
    threading.Thread(target=pump, args=(c, u), daemon=True).start()
    threading.Thread(target=pump, args=(u, c), daemon=True).start()
"#;

/// A host that is a folder, and the files that make `ssh` reach it.
struct Host {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    ssh: PathBuf,
    control: PathBuf,
    release: PathBuf,
}

impl Host {
    /// `None` when this machine cannot stand in for a host.
    fn new(lie_about_the_sum: bool) -> anyhow::Result<Option<Self>> {
        let have = |bin: &str, arg: &str| {
            Command::new(bin)
                .arg(arg)
                .output()
                .is_ok_and(|out| out.status.success())
        };
        if !have("python3", "--version") || !have("tar", "--version") && !have("tar", "--help") {
            return Ok(None);
        }
        let uname = Command::new("uname").arg("-sm").output()?;
        let platform = ot_ssh::Platform::parse_uname(&String::from_utf8_lossy(&uname.stdout));
        let Ok(platform) = platform else {
            return Ok(None);
        };
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().to_path_buf();
        let home = root.join("host-home");
        std::fs::create_dir_all(&home)?;
        // The release: wrappers that run this build's real binaries (a debug `otd` is 300 MB).
        let stage = root.join("stage");
        std::fs::create_dir_all(&stage)?;
        // `ot-mcp` is in a published archive too; it is not installed, so it need not run.
        for (name, real) in [
            ("otd", common::bins::otd()?),
            ("ot", common::bins::ot()?),
            ("ot-mcp", PathBuf::from("/nonexistent/ot-mcp")),
        ] {
            let path = stage.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display()),
            )?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        let release = root.join("release");
        std::fs::create_dir_all(&release)?;
        let version = ot_api::version::version_str();
        let asset = platform.asset(version);
        let status = Command::new("tar")
            .arg("czf")
            .arg(release.join(&asset))
            .arg("-C")
            .arg(&stage)
            .args(["otd", "ot", "ot-mcp"])
            .status()?;
        anyhow::ensure!(status.success(), "tar failed");
        let sum = if lie_about_the_sum {
            "f".repeat(64)
        } else {
            let bytes = std::fs::read(release.join(&asset))?;
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        std::fs::write(release.join("SHA256SUMS"), format!("{sum}  {asset}\n"))?;
        // The stand-in ssh.
        let relay = root.join("relay.py");
        std::fs::write(&relay, RELAY)?;
        let ssh = root.join("fake-ssh");
        std::fs::write(
            &ssh,
            format!(
                r#"#!/bin/sh
# A real host's shell knows nothing of the machine that dialled it: never this test's daemon,
# and never the developer's own (OTD_SOCKET may be set where tests run).
unset OTD_SOCKET OTD_DB OTD_TCP OTD_ADVERTISE OTD_TLS_DIR OTD_WORKTREES OTD_LOG_DIR OTD_OT_BIN OTD_MODEL_DIR OTD_SIGN_IN
HOME='{home}'; export HOME
OTD_SECRETS=memory; export OTD_SECRETS
OT_CALL_TIMEOUT_MS=60000; export OT_CALL_TIMEOUT_MS
case " $* " in
  *" -O forward "*)
    spec=""
    prev=""
    for a in "$@"; do
      if [ "$prev" = "-L" ]; then spec="$a"; fi
      prev="$a"
    done
    # 127.0.0.1:LOCAL:127.0.0.1:REMOTE
    local_port=$(echo "$spec" | cut -d: -f2)
    remote_port=$(echo "$spec" | cut -d: -f4)
    nohup python3 '{relay}' "$local_port" "$remote_port" >/dev/null 2>&1 &
    echo $! >> '{root}/relay.pids'
    i=0
    while [ $i -lt 50 ]; do
      python3 -c "import socket,sys; socket.create_connection(('127.0.0.1', int(sys.argv[1])), 1)" "$local_port" 2>/dev/null && exit 0
      i=$((i+1)); sleep 0.1
    done
    exit 1;;
  *" -O "*) exit 0;;
esac
for last; do :; done
exec sh -c "$last"
"#,
                home = home.display(),
                relay = relay.display(),
                root = root.display(),
            ),
        )?;
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755))?;
        Ok(Some(Self {
            control: root.join("control"),
            _tmp: tmp,
            root,
            home,
            ssh,
            release,
        }))
    }

    async fn daemon(&self, dir: &Path) -> anyhow::Result<Daemon> {
        Daemon::start_with_env(
            dir,
            FAST,
            &[],
            &[
                ("OT_SSH_BIN", self.ssh.as_path()),
                ("OT_SSH_DIR", self.control.as_path()),
                ("OT_SSH_RELEASE_URL", self.release.as_path()),
            ],
        )
        .await
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // The host's daemon and the relays outlive their parents on purpose.
        if let Ok(ot) = common::bins::ot() {
            let _ = Command::new(ot)
                .args(["daemon", "stop"])
                .env("HOME", &self.home)
                .env_remove("OTD_SOCKET")
                .env_remove("OTD_DB")
                .output();
        }
        if let Ok(pids) = std::fs::read_to_string(self.root.join("relay.pids")) {
            for pid in pids.split_whitespace() {
                let _ = Command::new("kill").arg(pid).output();
            }
        }
    }
}

#[tokio::test]
async fn adding_an_ssh_host_installs_starts_and_links_it() -> anyhow::Result<()> {
    let Some(host) = Host::new(false)? else {
        eprintln!("skipped: no python3, tar or release platform");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let daemon = host.daemon(dir.path()).await?;
    let client = daemon.unix().await?;

    // Testing a host changes nothing on it.
    let test = client.machines_test_ssh("testhost".to_owned()).await?;
    assert!(test.ok && !test.needs_login, "{test:?}");
    assert!(
        test.steps
            .iter()
            .any(|s| s.stage == "OpenThrottle" && s.detail.contains("not installed")),
        "{test:?}"
    );
    assert!(!host.home.join(".openthrottle").exists());

    // No name given: the host's own, learned through the forward (the daemon connected to it
    // pinned and with the minted token before recording it).
    let machine = client.machines_add_ssh("testhost".to_owned(), None).await?;
    assert_eq!(machine.name, client.environment_get().await?.name);
    assert_eq!(machine.route, EndpointKind::Ssh);
    assert!(
        machine.addresses[0].starts_with("ssh://testhost?remote="),
        "{:?}",
        machine.addresses
    );
    assert!(host.home.join(".openthrottle/bin/otd").is_file());
    assert!(!host.home.join(".openthrottle/bin/ot-mcp").exists());
    assert!(
        client
            .machines_list()
            .await?
            .iter()
            .any(|m| m.name == machine.name)
    );

    // The socket folder is private.
    let mode = std::fs::metadata(&host.control)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);

    // Adding it again reuses the otd that is there.
    let again = client.machines_test_ssh("testhost".to_owned()).await?;
    assert!(
        again
            .steps
            .iter()
            .any(|s| s.stage == "OpenThrottle" && s.detail.contains("is installed")),
        "{again:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_host_whose_preferred_port_is_taken_is_linked_on_another() -> anyhow::Result<()> {
    let Some(host) = Host::new(false)? else {
        eprintln!("skipped: no python3, tar or release platform");
        return Ok(());
    };
    // Hold 7422 here (or find it already held): the host's `otd` shares this network namespace.
    let _held = std::net::TcpListener::bind(("127.0.0.1", 7422));
    let dir = tempfile::tempdir()?;
    let daemon = host.daemon(dir.path()).await?;
    let client = daemon.unix().await?;
    let machine = client.machines_add_ssh("testhost".to_owned(), None).await?;
    assert_eq!(machine.route, EndpointKind::Ssh);
    let address = &machine.addresses[0];
    assert!(address.starts_with("ssh://testhost?remote="), "{address}");
    let remote: u16 = address
        .rsplit_once("?remote=")
        .and_then(|(_, port)| port.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("no remote port in {address}"))?;
    assert!(remote != 7422 && remote != 0, "{address}");
    // The daemon connected through the forward to that port before recording the machine.
    assert!(
        client
            .machines_list()
            .await?
            .iter()
            .any(|m| m.name == machine.name),
    );
    Ok(())
}

#[tokio::test]
async fn a_checksum_mismatch_installs_nothing_and_says_why() -> anyhow::Result<()> {
    let Some(host) = Host::new(true)? else {
        eprintln!("skipped: no python3, tar or release platform");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let daemon = host.daemon(dir.path()).await?;
    let client = daemon.unix().await?;
    let err = client
        .machines_add_ssh("testhost".to_owned(), None)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("checksum mismatch"), "{err}");
    assert!(!host.home.join(".openthrottle/bin").exists());
    assert!(client.machines_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_version_without_a_build_for_the_host_says_so_and_installs_nothing() -> anyhow::Result<()>
{
    let Some(host) = Host::new(false)? else {
        eprintln!("skipped: no python3, tar or release platform");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let daemon = host.daemon(dir.path()).await?;
    let client = daemon.unix().await?;
    let version = ot_api::version::version_str();
    let sums = host.release.join("SHA256SUMS");
    let add = async || {
        let added = client.machines_add_ssh("testhost".to_owned(), None).await;
        added.err().map(|e| e.to_string()).unwrap_or_default()
    };

    std::fs::write(&sums, format!("{}  release.json\n", "0".repeat(64)))?;
    let err = add().await;
    let said = format!("OpenThrottle {version} has no build for ");
    assert!(err.contains(&said), "{err}");

    std::fs::remove_file(&sums)?;
    let err = add().await;
    let said = format!("OpenThrottle {version} has no published release");
    assert!(err.contains(&said), "{err}");

    assert!(!host.home.join(".openthrottle/bin").exists());
    assert!(client.machines_list().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_host_that_wants_a_password_asks_for_a_sign_in_instead_of_failing() -> anyhow::Result<()>
{
    let Some(host) = Host::new(false)? else {
        return Ok(());
    };
    // An ssh that refuses a batch connection the way a host that needs a password does.
    let refusing = host.root.join("refusing-ssh");
    std::fs::write(
        &refusing,
        "#!/bin/sh\necho 'me@testhost: Permission denied (publickey,password).' >&2\nexit 255\n",
    )?;
    std::fs::set_permissions(&refusing, std::fs::Permissions::from_mode(0o755))?;
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[
            ("OT_SSH_BIN", refusing.as_path()),
            ("OT_SSH_DIR", host.control.as_path()),
            ("OT_SSH_RELEASE_URL", host.release.as_path()),
        ],
    )
    .await?;
    let client = daemon.unix().await?;
    let test = client.machines_test_ssh("me@testhost".to_owned()).await?;
    assert!(!test.ok && test.needs_login, "{test:?}");
    // The sign-in is a terminal the app shows.
    let terminal = client.machines_ssh_login("me@testhost".to_owned()).await?;
    assert!(
        client
            .terminals_list()
            .await?
            .iter()
            .any(|t| t.id == terminal.id),
        "the sign-in is listed as a terminal"
    );
    let err = client
        .machines_add_ssh("me@testhost".to_owned(), None)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("sign in"), "{err}");
    Ok(())
}
