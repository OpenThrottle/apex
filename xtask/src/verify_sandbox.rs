//! The sandbox `cargo xtask verify-app` drives: a daemon of its own on known data, never a copy of
//! the user's database (OT plan 01a26879's first user).
//!
//! `otd` is built from this worktree and started the way `profile-app` starts it
//! ([`profile_app::start_daemon`]), with the `scripted` agent driver added: no agent CLI, no
//! network, no model. A fixture git repository is made inside the sandbox, and `ot verify-seed`
//! (which talks to the daemon over its socket) registers it, creates a project, a plan on the
//! scripted driver and one task, runs the plan, and waits until the task is in review: it then has a
//! commit to comment on, task refs and a worktree. The ids are fixed, so a scenario opens the task
//! by a known id, and seeding a sandbox that is already seeded changes nothing.
//!
//! Everything lives under [`SANDBOX`] (short: a socket path holds about 100 bytes). The real
//! `~/.openthrottle` and the installed daemon are never touched: every folder the daemon writes to
//! is passed explicitly, and its socket is its own. The browser profile, a setting rather than a
//! flag, is set by the seed to a folder in the sandbox.
//!
//! `cargo xtask verify-sandbox` runs just this part, prints the ids and stops the daemon; the
//! sandbox stays, so a second run shows the seed is repeatable (`--fresh` starts over).

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::apple::BuildProfile;
use crate::codegen::target_dir;
use crate::profile_app::start_daemon;
use crate::workspace;

/// Short on purpose: a Unix socket path holds about 100 bytes.
const SANDBOX: &str = "/tmp/ot-verify";
/// The linked machine's sandbox, apart from [`SANDBOX`] (a socket path holds about 100 bytes).
pub(crate) const STUDIO: &str = "/tmp/ot-verify-studio";
/// The file the fake forge reads how its pull request pages behave from.
const PULL_REQUESTS_SCRIPT: &str = "pull-requests.json";
/// Where a commit of the fixture repository is dated, so its sha is the same on every run.
const FIXTURE_DATE: &str = "2026-01-01T00:00:00+00:00";
/// The fixture's remote: a host the forge table knows, never contacted (the forge is fake).
/// `ot verify-seed` pins the repository's id to it.
const FIXTURE_REMOTE: &str = "https://github.com/ot-verify/fixture.git";

/// The ids a scenario opens.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Seeded {
    pub(crate) project: String,
    pub(crate) plan: String,
    pub(crate) task: String,
    pub(crate) repository: String,
    /// The accepted delivery's prompt, when the webhook automation was seeded.
    pub(crate) webhook_prompt: Option<String>,
}

/// A running sandbox daemon, with the seed applied.
pub(crate) struct Sandbox {
    pub(crate) dir: PathBuf,
    pub(crate) socket: PathBuf,
    pub(crate) seeded: Seeded,
    otd: PathBuf,
    /// None while a scenario has it stopped.
    daemon: Option<Child>,
    /// The daemon comes back from a stop with no forge sign-in (the fake forge answers as a
    /// signed-out one), as when a Mac was never logged in to GitHub.
    pub(crate) signed_out_on_restart: bool,
    /// A restarted daemon finds only a stub Cline CLI and no sign-ins: agents both installed and
    /// missing, and no account of the user\'s in a shot (the `welcome` scenario).
    pub(crate) stub_agents_on_restart: bool,
    /// A restarted daemon's machine has no Android SDK (the `devices-settings` scenario).
    pub(crate) no_android_on_restart: bool,
    /// The worktree to start the `real-subagents` scenario's real-agent thread from, once the app
    /// takes its `shot:start` (None for every other scenario).
    pub(crate) real_chat_from: Option<PathBuf>,
    /// What the fake forge's pull request pages do once a shot is taken: the shot's name and the
    /// script [`Sandbox::script_pull_requests`] then writes.
    pub(crate) forge_after: Vec<(&'static str, &'static str)>,
    /// The access every paired device gets once a shot is taken: the shot's name and the preset
    /// (the `remote-terminal` scenario).
    pub(crate) access_after: Vec<(&'static str, &'static str)>,
    /// What happens to the published themes once a shot is taken (the `theme-publish-light` scenario).
    pub(crate) themes_after: &'static [(&'static str, ThemeChange)],
    /// The shot after which the newest worktree is filled and aged (the `slim-worktree` scenario).
    pub(crate) fill_worktree_after: Option<&'static str>,
    /// The shot after which the fixture repository gets a file git does not know (the `auto-pull`
    /// scenario).
    pub(crate) untracked_file_after: Option<&'static str>,
    /// Rename a table Settings › Storage reads away and back after its shots (the `storage-errors`
    /// scenario).
    pub(crate) storage_errors: bool,
    /// SQL run on the sandbox's own database once a shot is taken: the shot's name and the
    /// statements (the `run-status` scenarios).
    pub(crate) sql_after: &'static [(&'static str, &'static str)],
    /// What the fixture repository's `.openthrottle/project.json` says once a shot is taken: the
    /// shot's name and the file (the `shared-actions` scenario).
    pub(crate) project_config_after: Vec<(&'static str, &'static str)>,
    /// What the fixture repository's `assets/icon.png` holds once a shot is taken: the shot's name
    /// and the file's bytes (the `project-icon` scenario).
    pub(crate) icon_after: Vec<(&'static str, &'static [u8])>,
    /// A second daemon linked as the machine `studio`, with a sign-in.
    studio: Option<Child>,
}

/// One JSON-RPC call to the daemon on `socket`, and its raw answer. `otd` takes only WebSockets, and
/// xtask has no client of it, so this is the handshake, one masked text frame and one frame back:
/// enough for a short call that is answered at once.
fn rpc(socket: &Path, request: &str) -> anyhow::Result<String> {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let len = u16::try_from(request.len()).context("a request too long for one short frame")?;
    let mut stream =
        std::os::unix::net::UnixStream::connect(socket).context("connecting to otd")?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(
        b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
          Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
    )?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !line.contains(" 101 ") {
        anyhow::bail!("otd refused the WebSocket: {}", line.trim());
    }
    while line != "\r\n" {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            anyhow::bail!("otd closed the connection in the handshake");
        }
    }
    // A final text frame with a 16-bit length, masked with zeros: a client must mask.
    let mut frame = vec![0x81, 0x80 | 126];
    frame.extend(len.to_be_bytes());
    frame.extend([0; 4]);
    frame.extend(request.as_bytes());
    stream.write_all(&frame)?;
    let mut head = [0; 2];
    reader.read_exact(&mut head)?;
    let len = match head[1] {
        126 => {
            let mut long = [0; 2];
            reader.read_exact(&mut long)?;
            usize::from(u16::from_be_bytes(long))
        }
        127 => anyhow::bail!("an answer longer than this client reads"),
        short => usize::from(short),
    };
    let mut answer = vec![0; len];
    reader.read_exact(&mut answer)?;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// A change to what the sandbox's `otd` publishes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ThemeChange {
    /// `dusk.json` is written in place, as an editor does.
    Write(&'static str),
    /// The machine's default is set (`themes.setDefault`).
    Default(&'static str),
}

impl Sandbox {
    pub(crate) fn change_themes(&self, change: ThemeChange) -> anyhow::Result<()> {
        match change {
            ThemeChange::Write(text) => {
                // `otd` makes the folder and watches it.
                fs::write(self.dir.join("data/themes/dusk.json"), text)
                    .context("writing a published theme")
            }
            ThemeChange::Default(id) => {
                let reply = rpc(
                    &self.socket,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":1,"method":"themes.setDefault","params":{{"id":"{id}"}}}}"#
                    ),
                )?;
                if !reply.contains("\"revision\"") {
                    anyhow::bail!("themes.setDefault failed: {reply}");
                }
                Ok(())
            }
        }
    }

    /// Stop the daemon. The sandbox's files stay.
    pub(crate) fn stop(mut self) {
        self.stop_daemon();
        if let Some(mut studio) = self.studio.take() {
            crate::process_group::kill_group(&mut studio);
        }
    }

    /// Tell the running fake forge how its pull request pages behave from now on: JSON with
    /// `delayMs`, `failures` (by `owner/name`), `outage` and `extra` (`FakePages` in `ot-issues`).
    pub(crate) fn script_pull_requests(&self, script: &str) -> anyhow::Result<()> {
        fs::write(self.dir.join(PULL_REQUESTS_SCRIPT), script)
            .context("scripting the fake forge's pull requests")
    }

    /// Write the fixture repository's `.openthrottle/project.json`, as a pull would.
    pub(crate) fn write_project_config(&self, text: &str) -> anyhow::Result<()> {
        let folder = self.dir.join("fixture/repo/.openthrottle");
        fs::create_dir_all(&folder).context("creating the fixture's .openthrottle")?;
        fs::write(folder.join("project.json"), text).context("writing the fixture's project.json")
    }

    /// Write the fixture repository's `assets/icon.png`, as a pull would.
    pub(crate) fn write_icon(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let folder = self.dir.join("fixture/repo/assets");
        fs::create_dir_all(&folder).context("creating the fixture's assets")?;
        fs::write(folder.join("icon.png"), bytes).context("writing the fixture's icon")
    }

    /// Take the daemon away, as when it crashes: the app goes offline.
    pub(crate) fn stop_daemon(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            crate::process_group::kill_group(&mut daemon);
        }
    }

    /// Start a second daemon in a sandbox of its own, seeded with the same fixture repository
    /// (so the same remote), and link it to the app as the machine `studio`: its credentials go in
    /// `machines/studio.json`. `studio_agents` are the stand-in CLIs it finds, by name and script.
    pub(crate) fn link_studio(
        &mut self,
        binaries: &Binaries,
        studio_agents: &[(&str, &str)],
    ) -> anyhow::Result<()> {
        let dir = PathBuf::from(STUDIO);
        if dir.exists() {
            fs::remove_dir_all(&dir).context("clearing the studio sandbox")?;
        }
        fs::create_dir_all(dir.join("data")).context("creating the studio sandbox")?;
        let socket = dir.join("data/otd.sock");
        // Its own stub folder: `launch` looks for `agent-bin` in the daemon's folder.
        for (name, script) in studio_agents {
            stub_script(&dir.join("agent-bin"), name, script)?;
        }
        let mut daemon = launch(
            &binaries.otd,
            &dir,
            &socket,
            false,
            self.stub_agents_on_restart,
            false,
        )?;
        let linked = (|| -> anyhow::Result<()> {
            {
                let output = Command::new(&binaries.ot)
                    .args(["verify-link", "--name", "studio", "--socket"])
                    .arg(&socket)
                    .arg("--dir")
                    .arg(self.dir.join("machines"))
                    .output()
                    .context("running ot verify-link")?;
                if output.status.success() {
                    Ok(())
                } else {
                    bail!(
                        "ot verify-link failed: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    )
                }
            }
        })();
        if let Err(err) = linked {
            crate::process_group::kill_group(&mut daemon);
            return Err(err.context(format!(
                "linking studio; see {}",
                dir.join("otd.log").display()
            )));
        }
        self.studio = Some(daemon);
        Ok(())
    }

    /// Bring it back reading usage from made-up transcripts, without what its first start may have
    /// read of the user's own. `gone` more calls are stored unpriced, without billing details and in
    /// no transcript, so the daemon's first scan gives them an approximate cost. `allowed` answers
    /// yes to reading Claude Code's history; without it nobody was asked yet.
    pub(crate) fn restart_on_made_up_usage(
        &mut self,
        gone: u32,
        allowed: bool,
    ) -> anyhow::Result<()> {
        self.stub_agents_on_restart = true;
        self.stop_daemon();
        usage_source(&self.dir.join("import-home"))?;
        let consent = if allowed {
            "INSERT INTO usage_consent VALUES ('claude', 'history', 1, 0);"
        } else {
            ""
        };
        crate::workspace::run(
            Command::new("sqlite3")
                .arg(self.dir.join("data/otd.db"))
                .arg(format!(
                    "DELETE FROM usage_entries; DELETE FROM usage_scan_cursors;
                     DELETE FROM usage_pricing; DELETE FROM usage_consent; {consent}
                     WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n)
                     INSERT INTO usage_entries (provider, session_id, message_id, model, at, input,
                         output, cache_read, cache_write)
                     SELECT 'claude', 'gone-' || (i % 10), 'gone_' || i, 'claude-opus-5-6',
                         (unixepoch() - (i % 10) * 86400 - 60) * 1000, 2000, 20000, 1000000, 50000
                     FROM n LIMIT {gone};"
                )),
        )?;
        self.start_daemon()
    }

    /// Bring it back on the same data and socket.
    pub(crate) fn start_daemon(&mut self) -> anyhow::Result<()> {
        if self.daemon.is_none() {
            self.daemon = Some(launch(
                &self.otd,
                &self.dir,
                &self.socket,
                self.signed_out_on_restart,
                self.stub_agents_on_restart,
                self.no_android_on_restart,
            )?);
        }
        Ok(())
    }
}

/// Write the stand-in CLI `name` into `bin`.
pub(crate) fn stub_script(bin: &Path, name: &str, script: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::create_dir_all(bin)?;
    let stub = bin.join(name);
    fs::write(&stub, script)?;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The daemon and the CLI built from this worktree.
pub(crate) struct Binaries {
    pub(crate) otd: PathBuf,
    pub(crate) ot: PathBuf,
}

pub(crate) fn binaries(root: &Path, build: bool) -> anyhow::Result<Binaries> {
    if build {
        workspace::run(
            workspace::cargo()
                .current_dir(root)
                .args(["build", "--workspace", "--bin", "otd", "--bin", "ot"])
                .args(workspace::SHARED_UNITS),
        )?;
    }
    let bin = target_dir(root)?.join(BuildProfile::Dev.target_subdir());
    let binaries = Binaries {
        otd: bin.join("otd"),
        ot: bin.join("ot"),
    };
    for binary in [&binaries.otd, &binaries.ot] {
        if !binary.is_file() {
            bail!("{} is missing; run without --no-build", binary.display());
        }
    }
    Ok(binaries)
}

/// Start the sandbox daemon and seed it. `fresh` clears what an earlier run left; otherwise the
/// daemon opens that run's database and the seed finds its rows in place.
pub(crate) fn start(binaries: &Binaries, fresh: bool, extra: &[&str]) -> anyhow::Result<Sandbox> {
    let dir = PathBuf::from(SANDBOX);
    if fresh && dir.exists() {
        fs::remove_dir_all(&dir).context("clearing the last run's sandbox")?;
    }
    fs::create_dir_all(dir.join("data")).context("creating the sandbox")?;
    let repo = fixture_repo(&dir.join("fixture"))?;
    // A webhook automation would register at the hosted relay: point the sandbox at nothing.
    fs::write(
        dir.join("data/webhook-relay.json"),
        r#"{"url":"http://127.0.0.1:9"}"#,
    )
    .context("setting the sandbox's webhook relay")?;

    let socket = dir.join("data/otd.sock");
    // The browsers Import sign-ins lists: seeded here, never the user's own (plan 01a27bad-f70c).
    import_sources(&dir.join("import-home"))?;
    // The agents' past sessions Settings › Import lists: seeded in the same home, never the user's
    // own (plan 01a29eb2).
    session_sources(&dir.join("import-home"), &dir, &repo)?;
    let mut daemon = launch(&binaries.otd, &dir, &socket, false, false, false)?;
    let seeded =
        seed(&binaries.ot, &socket, &repo, &dir.join("browser"), extra).and_then(|seeded| {
            if let Some(prompt) = &seeded.webhook_prompt {
                webhook_deliveries(&dir.join("data"), prompt)?;
            }
            Ok(seeded)
        });
    match seeded {
        Ok(seeded) => Ok(Sandbox {
            dir,
            socket,
            seeded,
            otd: binaries.otd.clone(),
            daemon: Some(daemon),
            signed_out_on_restart: false,
            stub_agents_on_restart: false,
            no_android_on_restart: false,
            real_chat_from: None,
            forge_after: Vec::new(),
            access_after: Vec::new(),
            themes_after: &[],
            fill_worktree_after: None,
            untracked_file_after: None,
            storage_errors: false,
            sql_after: &[],
            project_config_after: Vec::new(),
            icon_after: Vec::new(),
            studio: None,
        }),
        Err(err) => {
            crate::process_group::kill_group(&mut daemon);
            let log = dir.join("otd.log");
            Err(err.context(format!("seeding the sandbox; see {}", log.display())))
        }
    }
}

/// The sandbox folder with a fake `op`. Once it is there, each start of the daemon finds it first.
pub(crate) const FAKE_OP: &str = "op-bin";

/// Start the sandbox's daemon and wait until its socket answers.
fn launch(
    otd: &Path,
    dir: &Path,
    socket: &Path,
    signed_out: bool,
    stub_agents: bool,
    no_android: bool,
) -> anyhow::Result<Child> {
    let model_dir = dir.join("data/model");
    let model_dir = model_dir.to_string_lossy();
    let import_home = dir.join("import-home");
    let import_home = import_home.to_string_lossy();
    let devices_log = dir.join("devices.log");
    let devices_log = devices_log.to_string_lossy();
    let triage_source = format!("file://{}", dir.join("fixture/repo").display());
    // A scenario's fake `op` comes before any real one, which would ask for the user's own vault.
    let fake_op = dir.join(FAKE_OP);
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        fake_op.display(),
        dir.join("agent-bin").display()
    );
    let op_path = format!(
        "{}:{}",
        fake_op.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let pull_requests = dir.join(PULL_REQUESTS_SCRIPT);
    let pull_requests = pull_requests.to_string_lossy();
    let mut env: Vec<(&str, &str)> = vec![("OT_FAKE_PULL_REQUESTS", &pull_requests)];
    // The fake forge answers every pull request call as "not signed in".
    if signed_out {
        env.push(("OT_FAKE_ISSUES_UNREACHABLE", "1"));
    }
    let no_agent = dir.join("no-agent");
    let no_agent = no_agent.to_string_lossy();
    let stub_or_none = |name: &str| {
        let stub = dir.join("agent-bin").join(name);
        if stub.is_file() {
            stub.to_string_lossy().into_owned()
        } else {
            no_agent.to_string()
        }
    };
    let (claude, codex) = (stub_or_none("claude"), stub_or_none("codex"));
    if fake_op.is_dir() {
        env.push(("PATH", &op_path));
    }
    if stub_agents {
        env.push(("PATH", &path));
        env.push(("HOME", &import_home));
        // A CLI in a Homebrew folder is found past PATH and HOME: name a file that is not there,
        // so no scenario can update one of the user's own. The two whose usage is read are a
        // scenario's own stubs when it wrote them.
        env.push(("OT_CLAUDE_BIN", &claude));
        env.push(("OT_CODEX_BIN", &codex));
        for var in [
            "OT_AGY_BIN",
            "OT_COPILOT_BIN",
            "OT_CURSOR_BIN",
            "OT_GOOSE_BIN",
            "OT_GROK_BIN",
            "OT_HERMES_BIN",
            "OT_OPENCODE_BIN",
            "OT_PI_BIN",
        ] {
            env.push((var, &no_agent));
        }
    }
    // The model folder stays in the sandbox: the default is under `~/.openthrottle`.
    start_daemon(
        otd,
        dir,
        socket,
        &dir.join("otd.log"),
        "fake",
        // Phones on a loopback port only: a `remote` scenario pairs the app as one.
        &[
            "--scripted-driver",
            // Its loop scenarios run on a full machine too.
            "--assume-disk-room",
            "--model-dir",
            &model_dir,
            "--tcp",
            "127.0.0.1:0",
            // Made-up devices, never the ones on this machine.
            "--devices",
            if no_android {
                "fake-no-android"
            } else {
                "fake"
            },
            // What they are told, a line each.
            "--devices-log",
            &devices_log,
            "--cookie-import-home",
            &import_home,
            "--session-import-home",
            &import_home,
            // Slow enough for a screenshot to catch the import running.
            "--session-import-pause-ms",
            "700",
            // A triage's source comes from the fixture repository, never the network.
            "--triage-source",
            &triage_source,
        ],
        &env,
        true,
    )
}

/// A home with browsers to import sign-ins from, for `otd --cookie-import-home`: a Firefox profile
/// whose cookies are made-up `.test` sites, and a Safari cookie file nobody may read, which is
/// how macOS answers without Full Disk Access. Made fresh each time.
fn import_sources(home: &Path) -> anyhow::Result<()> {
    if home.exists() {
        fs::remove_dir_all(home).context("clearing the import sources")?;
    }
    let firefox = home.join("Library/Application Support/Firefox");
    let profile = firefox.join("Profiles/verify.default-release");
    fs::create_dir_all(&profile).context("creating the Firefox profile")?;
    fs::write(
        firefox.join("profiles.ini"),
        "[Profile0]\nName=default-release\nIsRelative=1\nPath=Profiles/verify.default-release\n",
    )?;
    // 2030-01-01, so none has expired.
    let expiry = 1_893_456_000;
    let mut sql = String::from(
        "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '', \
         name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER, lastAccessed INTEGER, \
         creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0, \
         sameSite INTEGER DEFAULT 0, rawSameSite INTEGER DEFAULT 0, schemeMap INTEGER DEFAULT 0);",
    );
    let sites: [(&str, usize); 8] = [
        (".accounts.example.test", 4),
        (".docs.example.test", 2),
        (".example.test", 6),
        (".forum.sample.test", 1),
        (".mail.sample.test", 3),
        (".news.sample.test", 2),
        (".shop.widgets.test", 5),
        (".tracker.ads.test", 9),
    ];
    for (host, count) in sites {
        for n in 0..count {
            sql.push_str(&format!(
                "INSERT INTO moz_cookies (name, value, host, path, expiry, isSecure, isHttpOnly, sameSite) \
                 VALUES ('c{n}', 'verify', '{host}', '/', {expiry}, 1, 1, 1);"
            ));
        }
    }
    let status = Command::new("sqlite3")
        .arg(profile.join("cookies.sqlite"))
        .arg(&sql)
        .status()
        .context("running sqlite3 to seed the Firefox cookies")?;
    if !status.success() {
        bail!("sqlite3 could not seed the Firefox cookies");
    }
    let safari = home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies");
    fs::create_dir_all(&safari).context("creating Safari's folder")?;
    let cookies = safari.join("Cookies.binarycookies");
    fs::write(&cookies, b"cook")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&cookies, fs::Permissions::from_mode(0o000))?;
    }
    Ok(())
}

/// `secs` since the epoch as `YYYY-MM-DDTHH:MM:SS.000Z`.
fn iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Set a file's modified time to `secs` since the epoch: the scan dates a session by its file.
fn age(file: &Path, secs: i64) -> anyhow::Result<()> {
    let stamp = iso(secs);
    // `touch -t [[CC]YY]MMDDhhmm[.SS]`, in the local zone: a few hours off is no matter here.
    let stamp = format!(
        "{}{}{}{}{}.{}",
        &stamp[0..4],
        &stamp[5..7],
        &stamp[8..10],
        &stamp[11..13],
        &stamp[14..16],
        &stamp[17..19]
    );
    workspace::run(Command::new("touch").args(["-t", &stamp]).arg(file))
}

/// A folder that is a Git repository with one commit, for sessions of an unregistered repository.
fn git_folder(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path)?;
    let git = |args: &[&str]| -> anyhow::Result<()> {
        workspace::run(
            Command::new("git")
                .current_dir(path)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_DATE", FIXTURE_DATE)
                .env("GIT_COMMITTER_DATE", FIXTURE_DATE)
                .args(args),
        )
    };
    git(&["init", "--quiet", "--initial-branch", "main"])?;
    git(&[
        "-c",
        "user.name=OT Verify",
        "-c",
        "user.email=verify@example.invalid",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "init",
    ])
}

/// Past agent sessions for Settings › Import, under `home` (`otd --session-import-home`): Claude
/// Code and Codex sessions of the fixture repository (registered) and of a repository that is not,
/// a folder that is no Git repository and a folder that is gone. Recent, so the busy repositories
/// are pre-selected. Made fresh each time.
fn session_sources(home: &Path, dir: &Path, fixture: &Path) -> anyhow::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("reading the clock")?
        .as_secs() as i64;
    let day = 86_400;
    let fixture = fixture.canonicalize().context("the fixture repository")?;
    let fresh = dir.join("fresh-repo");
    let older = dir.join("older-repo");
    let scratch = dir.join("scratch-notes");
    git_folder(&fresh)?;
    git_folder(&older)?;
    fs::create_dir_all(&scratch)?;
    let (fresh, older, scratch) = (
        fresh.canonicalize()?,
        older.canonicalize()?,
        scratch.canonicalize()?,
    );
    let gone = PathBuf::from("/tmp/ot-verify-gone/old-project");
    let projects = home.join(".claude/projects");
    let mut n = 0u32;
    let mut claude = |folder: &Path, days_ago: i64, prompt: &str| -> anyhow::Result<()> {
        n += 1;
        let id = format!("00000000-0000-4000-8000-{n:012}");
        let encoded: String = folder
            .to_string_lossy()
            .chars()
            .map(|c| if c == '/' || c == '.' { '-' } else { c })
            .collect();
        let at = now - days_ago * day;
        let lines = [
            serde_json::json!({"type":"user","sessionId":id,"cwd":folder,"timestamp":iso(at),
                "message":{"role":"user","content":prompt}}),
            serde_json::json!({"type":"assistant","sessionId":id,"cwd":folder,"timestamp":iso(at + 5),
                "message":{"model":"claude-opus-5","content":[{"type":"text","text":"Done."}]}}),
        ];
        let text = lines.map(|line| line.to_string()).join("\n");
        let target = projects.join(encoded);
        fs::create_dir_all(&target)?;
        let file = target.join(format!("{id}.jsonl"));
        fs::write(&file, text)?;
        age(&file, at)?;
        Ok(())
    };
    for (days_ago, prompt) in [
        (1, "Explain the greeting file"),
        (2, "Add a farewell next to the greeting"),
        (4, "Why does the fixture have a README?"),
        (9, "Rename the greeting file"),
    ] {
        claude(&fixture, days_ago, prompt)?;
    }
    for (days_ago, prompt) in [
        (1, "Sketch the settings page"),
        (3, "Fix the flaky login test"),
        (6, "Draft the release notes"),
    ] {
        claude(&fresh, days_ago, prompt)?;
    }
    claude(&older, 40, "Summarise last quarter's changes")?;
    claude(&older, 55, "Tidy the changelog")?;
    claude(&scratch, 12, "Brainstorm names for the project")?;
    claude(&gone, 70, "Port the old parser")?;
    claude(&gone, 80, "Why is the old build red?")?;
    // One Codex rollout in the fixture repository, so a row has two agents.
    let at = now - 2 * day;
    let codex = home.join(".codex/sessions/2026/12/20");
    fs::create_dir_all(&codex)?;
    let id = "019b0000-aaaa-7bbb-8ccc-0123456789ab";
    let line = |secs: i64, kind: &str, payload: serde_json::Value| {
        serde_json::json!({"timestamp": iso(secs), "ordinal": 0, "type": kind, "payload": payload})
            .to_string()
    };
    let rollout = [
        line(at, "session_meta", serde_json::json!({"id": id, "cwd": fixture})),
        line(
            at + 1,
            "response_item",
            serde_json::json!({"type":"message","role":"user","content":[{"type":"input_text","text":"List the files"}]}),
        ),
        line(
            at + 2,
            "response_item",
            serde_json::json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Two files."}]}),
        ),
    ]
    .join("\n");
    let file = codex.join(format!("rollout-2026-12-20T10-00-00-{id}.jsonl"));
    fs::write(&file, rollout)?;
    age(&file, at)?;
    Ok(())
}

/// Claude Code calls for the Usage page, in the sandbox's own home: ten days on a priced model, the
/// last four mostly on made-up models with no price (the `usage-unpriced` scenario).
fn usage_source(home: &Path) -> anyhow::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("reading the clock")?
        .as_secs() as i64;
    let mut text = String::new();
    let mut call = |days_ago: i64, model: &str, output: i64| {
        let n = text.lines().count();
        let line = serde_json::json!({
            "type": "assistant",
            "sessionId": format!("usage-{days_ago}"),
            "requestId": format!("req_{n}"),
            "timestamp": iso(now - days_ago * 86_400 - 60),
            "message": {"id": format!("msg_{n}"), "model": model, "usage": {
                "input_tokens": 2_000, "output_tokens": output,
                "cache_read_input_tokens": 4_000_000,
            }},
        });
        text.push_str(&format!("{line}\n"));
    };
    for days_ago in 0..10 {
        let priced = if days_ago < 4 {
            1
        } else {
            12 + days_ago % 3 * 6
        };
        for _ in 0..priced {
            call(days_ago, "claude-opus-5-5", 40_000);
        }
        if days_ago < 4 {
            for _ in 0..14 {
                call(days_ago, "claude-unpriced-large", 40_000);
            }
            for _ in 0..6 {
                call(days_ago, "claude-unpriced-small", 20_000);
            }
            call(days_ago, "claude-unpriced-tiny", 5_000);
        }
    }
    let project = home.join(".claude/projects/usage");
    fs::create_dir_all(&project)?;
    fs::write(project.join("usage.jsonl"), text).context("writing the usage transcript")
}

/// Seed a daemon through `ot verify-seed` and read the ids it prints.
fn seed(
    ot: &Path,
    socket: &Path,
    repo: &Path,
    browser: &Path,
    extra: &[&str],
) -> anyhow::Result<Seeded> {
    let output = Command::new(ot)
        .arg("verify-seed")
        .args(extra)
        .args(["--socket"])
        .arg(socket)
        .arg("--repo")
        .arg(repo)
        .arg("--browser")
        .arg(browser)
        .output()
        .with_context(|| format!("running {}", ot.display()))?;
    if !output.status.success() {
        bail!(
            "ot verify-seed failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let ids: serde_json::Value = serde_json::from_slice(&output.stdout)
        .context("ot verify-seed did not print the ids as JSON")?;
    let id = |key: &str| -> anyhow::Result<String> {
        ids[key]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("ot verify-seed printed no `{key}`"))
    };
    Ok(Seeded {
        project: id("project")?,
        plan: id("plan")?,
        task: id("task")?,
        repository: id("repository")?,
        webhook_prompt: ids["webhookPrompt"].as_str().map(str::to_owned),
    })
}

/// The webhook automation `ot verify-seed --webhook` makes.
const WEBHOOK_AUTOMATION: &str = "01a2b000-0000-7000-8000-000000000006";

/// Write the webhook automation's deliveries into the sandbox's database: the sandbox reaches no relay,
/// and only a pulled delivery is recorded. One accepted, linked to the seeded run, and five refused,
/// with the reasons the intake gives and headers as it redacts them.
fn webhook_deliveries(data: &Path, prompt: &str) -> anyhow::Result<()> {
    let database = fs::read_dir(data)
        .context("reading the sandbox's data folder")?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| path.extension().is_some_and(|e| e == "db" || e == "sqlite"))
        .context("the sandbox has no database")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("reading the clock")?
        .as_millis() as i64;
    let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let headers = serde_json::json!([
        ["content-type", "application/json"],
        ["user-agent", "GitHub-Hookshot/5f1c2a9"],
        ["x-github-event", "pull_request"],
        ["x-github-delivery", "8c3e6a10-c2d4-11f0-9a51-3b7f0e2d4c19"],
        ["x-hub-signature-256", "[redacted]"],
        ["authorization", "[redacted]"],
    ])
    .to_string();
    let body = |action: &str| {
        serde_json::json!({
            "action": action,
            "number": 42,
            "pull_request": {
                "title": "Stream the lexer's input",
                "head": { "ref": "feat/streaming-lexer" },
            },
            "repository": { "full_name": "ot-verify/fixture" },
        })
        .to_string()
    };
    // (minutes ago, outcome, reason, body)
    let rows: [(i64, &str, Option<&str>, Option<String>); 6] = [
        (3, "accepted", None, Some(body("opened"))),
        (
            9,
            "badSignature",
            Some("the signature is missing or does not match the secret"),
            Some(body("opened")),
        ),
        (
            22,
            "filtered",
            Some("the body action equals condition did not hold"),
            Some(body("closed")),
        ),
        (
            48,
            "duplicate",
            Some("a delivery with the same key or signature already ran in the last 7 days"),
            Some(body("opened")),
        ),
        (
            95,
            "rateLimited",
            Some("over 10 runs a minute"),
            Some(body("opened")),
        ),
        (
            180,
            "tooLarge",
            Some("over the relay's 1 MiB body limit"),
            None,
        ),
    ];
    let mut sql = String::from(".timeout 5000\n");
    for (n, (ago, outcome, reason, body)) in rows.into_iter().enumerate() {
        let at = now - ago * 60_000;
        let accepted = outcome == "accepted";
        let run = if accepted {
            format!("(SELECT id FROM automation_runs WHERE automation_id = '{WEBHOOK_AUTOMATION}')")
        } else {
            "NULL".to_owned()
        };
        sql.push_str(&format!(
            "INSERT INTO webhook_deliveries (id, automation_id, relay_delivery_id, received_at, \
             outcome, reason, headers, body, rendered_prompt, run_id, created_at) VALUES \
             ('01a2b000-0000-7000-8000-0000000002{n:02}', '{WEBHOOK_AUTOMATION}', 'verify:{n}', {at}, \
             '{outcome}', {reason}, {headers}, CAST({body} AS BLOB), {prompt}, {run}, {at});\n",
            reason = reason.map_or("NULL".to_owned(), quote),
            headers = quote(&headers),
            body = body.as_deref().map_or("NULL".to_owned(), quote),
            prompt = if accepted { quote(prompt) } else { "NULL".to_owned() },
        ));
    }
    let mut child = Command::new("sqlite3")
        .arg("-bail")
        .arg(&database)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .context("running sqlite3 to seed the webhook deliveries")?;
    child
        .stdin
        .take()
        .context("sqlite3 has no stdin")?
        .write_all(sql.as_bytes())?;
    if !child.wait()?.success() {
        bail!("sqlite3 could not seed the webhook deliveries");
    }
    Ok(())
}

/// The fixture git repository: two files in one commit on `main`, dated and signed the same way
/// on every run, and an `origin` that is never contacted. Made once; a repository that is there is
/// left alone (the sandbox's runs have added commits to a clone of it, not to it).
fn fixture_repo(dir: &Path) -> anyhow::Result<PathBuf> {
    let repo = dir.join("repo");
    if repo.join(".git").exists() {
        return Ok(repo);
    }
    fs::create_dir_all(repo.join("src")).context("creating the fixture repository")?;
    fs::write(
        repo.join("README.md"),
        "# Fixture\n\nA repository for a scripted app run.\n",
    )?;
    fs::write(
        repo.join("src/greeting.txt"),
        "hello\nfrom\nthe\nfixture\nrepository\n",
    )?;
    let git = |args: &[&str]| -> anyhow::Result<()> {
        workspace::run(
            Command::new("git")
                .current_dir(&repo)
                // Neither the user's nor the system's git config (signing, hooks, templates).
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_DATE", FIXTURE_DATE)
                .env("GIT_COMMITTER_DATE", FIXTURE_DATE)
                .args(args),
        )
    };
    git(&["init", "--quiet", "--initial-branch", "main"])?;
    // In the repository's own config, which its worktrees share: the daemon's commits need one.
    git(&["config", "user.name", "OT Verify"])?;
    git(&["config", "user.email", "verify@example.invalid"])?;
    git(&["config", "commit.gpgsign", "false"])?;
    git(&["add", "."])?;
    git(&[
        "commit",
        "--quiet",
        "--message",
        "chore: the fixture repository",
    ])?;
    git(&["remote", "add", "origin", FIXTURE_REMOTE])?;
    Ok(repo)
}

/// `cargo xtask verify-sandbox`: start the sandbox, print the ids, stop the daemon.
pub(crate) fn run(root: &Path, no_build: bool, fresh: bool) -> anyhow::Result<()> {
    let binaries = binaries(root, !no_build)?;
    let sandbox = start(&binaries, fresh, &[])?;
    println!("sandbox      {}", sandbox.dir.display());
    println!("socket       {}", sandbox.socket.display());
    println!("project      {}", sandbox.seeded.project);
    println!("plan         {}", sandbox.seeded.plan);
    println!("task         {}", sandbox.seeded.task);
    println!("repository   {}", sandbox.seeded.repository);
    sandbox.stop();
    Ok(())
}
