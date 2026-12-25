//! `ot service install|uninstall|status`: run `otd` under this system's service manager, for a
//! machine without the app (a server, a script install; OT plan 01a2a1c2).
//!
//! macOS gets a launchd agent in `~/Library/LaunchAgents`, Linux a systemd user unit, Windows a
//! Task Scheduler task at logon. The macOS app registers its own agent with `SMAppService` under
//! the same label, so `install` refuses while that one is there: there are never two.
//!
//! The Windows calls are behind `cfg(windows)`. They do not build yet: the rest of this CLI is
//! Unix only until the Windows port (OT plan 01a291c5-b098) makes it build there. The task's XML
//! is generated and tested on every platform.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use clap::{Args as ClapArgs, Subcommand};

use crate::daemon::{Where, find_otd, probe, stop_quietly};

/// The launchd label, the app's own (`AGENT_LABEL` in `xtask/src/package.rs`).
pub(crate) const LAUNCH_AGENT_LABEL: &str = "ai.openthrottle.otd";
/// The systemd user unit.
const UNIT: &str = "otd.service";
/// How long the service has to answer, and launchd to drop a job.
const WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);
/// `otd`'s own `oom_score_adj`, where the user manager may set it.
const OTD_OOM_SCORE_ADJ: i32 = -100;
const LINGER_HINT: &str = "systemd stops it when you log out; to keep it running without a login \
                           session, run `loginctl enable-linger` (or `ot service install --linger`)";

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Register `otd` with launchd (macOS) or systemd (Linux) so it starts at login and restarts
    /// after a crash, and start it now. Running it again replaces the service.
    Install(InstallArgs),
    /// Stop the service and remove it. Data is kept.
    Uninstall,
    /// Say which service manager runs `otd`. Exits 3 when none does.
    Status {
        #[command(flatten)]
        at: Where,
    },
}

#[derive(Debug, ClapArgs)]
pub(crate) struct InstallArgs {
    #[command(flatten)]
    at: Where,
    /// The `otd` the service runs. Default: the `otd` next to this `ot`.
    #[arg(long, value_name = "PATH")]
    otd: Option<PathBuf>,
    /// Linux: also run `loginctl enable-linger`, so `otd` runs without a login session.
    #[arg(long)]
    linger: bool,
    /// Extra arguments for `otd`, after `--`.
    #[arg(last = true)]
    otd_args: Vec<String>,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let home = crate::home()?;
    runtime.block_on(async {
        match action {
            Action::Install(args) => install(&home, &args).await,
            Action::Uninstall => {
                match remove(&home)? {
                    Some(what) => println!("removed {what}"),
                    None => println!("no service is installed"),
                }
                Ok(())
            }
            Action::Status { at } => status(&home, &at.socket()?).await,
        }
    })
}

/// launchd's label. `OT_SERVICE_LABEL` replaces it so a test install never touches the real one.
fn label() -> String {
    std::env::var("OT_SERVICE_LABEL")
        .ok()
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| LAUNCH_AGENT_LABEL.to_owned())
}

/// The file that defines the service on this system; `None` on Windows, which keeps it itself.
fn definition_path(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(
            home.join("Library/LaunchAgents")
                .join(format!("{}.plist", label())),
        )
    } else if cfg!(target_os = "linux") {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Some(config.join("systemd/user").join(UNIT))
    } else {
        None
    }
}

/// What `otd` is started with: `--resolve-path` (a service manager gives a bare PATH), then where
/// its data is when that was asked for, then the caller's own arguments.
fn service_args(at: &Where, extra: &[String]) -> Vec<String> {
    let absolute = |path: &Path| {
        std::path::absolute(path)
            .unwrap_or_else(|_| path.to_owned())
            .display()
            .to_string()
    };
    let mut args = vec!["--resolve-path".to_owned()];
    if let Some(db) = &at.db {
        args.extend(["--db".to_owned(), absolute(db)]);
    }
    if let Some(socket) = &at.socket {
        args.extend(["--socket".to_owned(), absolute(socket)]);
    }
    args.extend(extra.iter().cloned());
    args
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The launchd agent: the keys of the app's bundled plist (`launch_agent_plist` in
/// `xtask/src/package.rs`), with an absolute program in place of `BundleProgram`.
pub(crate) fn plist_text(label: &str, otd: &Path, args: &[String]) -> String {
    let program: String = std::iter::once(otd.display().to_string())
        .chain(args.iter().cloned())
        .map(|arg| format!("<string>{}</string>", xml(&arg)))
        .collect();
    let label = xml(label);
    let path = ot_client::STATIC_PATH;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{label}</string>
    <key>ProgramArguments</key><array>{program}</array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ThrottleInterval</key><integer>1</integer>
    <key>ProcessType</key><string>Standard</string>
    <key>EnvironmentVariables</key>
    <dict><key>PATH</key><string>{path}</string></dict>
</dict>
</plist>
"#
    )
}

/// One `ExecStart=` word: quoted, with systemd's specifiers and variables escaped.
fn unit_word(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// The systemd user unit. `KillMode=process`: the helper that swaps the files of a self-update is
/// started by `otd` and must outlive it; `otd` ends its own agents when it stops.
///
/// When memory runs out, the agents should die and `otd` should not (they run with a high
/// `oom_score_adj`, see `ot_agents::priority`, and share the unit's cgroup):
/// - `OOMPolicy=continue`: the kernel killing one of them does not make systemd stop the unit,
///   which is its default.
/// - `ManagedOOMPreference=avoid`: asks `systemd-oomd` to pick other cgroups first. It honours
///   this for a user unit only where the monitored slice has the same owner.
/// - `OOMScoreAdjust`, with `lower_score`: `otd` itself is a less likely victim.
pub(crate) fn unit_text(otd: &Path, args: &[String], lower_score: bool) -> String {
    let score = if lower_score {
        format!("OOMScoreAdjust={OTD_OOM_SCORE_ADJ}\n")
    } else {
        String::new()
    };
    let exec = std::iter::once(otd.display().to_string())
        .chain(args.iter().cloned())
        .map(|word| unit_word(&word))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[Unit]
Description=OpenThrottle daemon (otd)

[Service]
Type=simple
ExecStart={exec}
Restart=on-failure
RestartSec=1
KillMode=process
OOMPolicy=continue
ManagedOOMPreference=avoid
{score}Environment=\"PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin\"

[Install]
WantedBy=default.target
"
    )
}

/// The Task Scheduler task: at this user's logon, restarted after a failure, never time-limited.
#[cfg(any(windows, test))]
pub(crate) fn task_xml(otd: &str, args: &[String], user: &str) -> String {
    // Windows command-line quoting: backslashes before a quote are doubled.
    let quote = |arg: &String| {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.clone();
        }
        let mut quoted = String::from('"');
        let mut slashes = 0;
        for c in arg.chars() {
            if c == '"' {
                quoted.extend(std::iter::repeat_n('\\', slashes + 1));
            }
            slashes = if c == '\\' { slashes + 1 } else { 0 };
            quoted.push(c);
        }
        quoted.extend(std::iter::repeat_n('\\', slashes));
        quoted.push('"');
        quoted
    };
    let arguments = xml(&args.iter().map(quote).collect::<Vec<_>>().join(" "));
    let (command, user) = (xml(otd), xml(user));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>OpenThrottle daemon (otd)</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>10</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{command}</Command><Arguments>{arguments}</Arguments></Exec>
  </Actions>
</Task>
"#
    )
}

fn output(program: &str, args: &[&str]) -> std::io::Result<Output> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
}

/// Run `program`, failing with what it printed.
fn check(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let out = output(program, args).with_context(|| format!("running {program}"))?;
    if !out.status.success() {
        bail!(
            "`{program} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// A loaded launchd job, from `launchctl print`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Job {
    /// Registered by the app with `SMAppService`, not loaded from a plist.
    pub(crate) app: bool,
    pub(crate) pid: Option<u32>,
}

pub(crate) fn parse_job(print: &str) -> Job {
    // The job's own keys are indented once; nested blocks are indented further.
    let value = |key: &str| {
        print.lines().find_map(|line| {
            line.strip_prefix('\t')?
                .strip_prefix(key)?
                .strip_prefix(" = ")
        })
    };
    Job {
        app: value("managed_by") == Some("com.apple.xpc.ServiceManagement"),
        pid: value("pid").and_then(|pid| pid.trim().parse().ok()),
    }
}

/// `gui/<uid>`, the user's launchd domain.
fn domain() -> anyhow::Result<String> {
    let out = output("id", &["-u"]).context("running id")?;
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if uid.is_empty() {
        bail!("`id -u` printed no user id");
    }
    Ok(format!("gui/{uid}"))
}

fn job(label: &str) -> Option<Job> {
    let target = format!("{}/{label}", domain().ok()?);
    let out = output("launchctl", &["print", &target]).ok()?;
    out.status
        .success()
        .then(|| parse_job(&String::from_utf8_lossy(&out.stdout)))
}

/// Whether the app's login item is loaded for this user. Never true off macOS.
pub(crate) fn app_login_item_loaded() -> bool {
    cfg!(target_os = "macos") && job(LAUNCH_AGENT_LABEL).is_some_and(|job| job.app)
}

/// Unload our job and wait until launchd has dropped it.
fn bootout(label: &str) -> anyhow::Result<()> {
    let target = format!("{}/{label}", domain()?);
    check("launchctl", &["bootout", &target])?;
    let started = Instant::now();
    while job(label).is_some() {
        if started.elapsed() > WAIT {
            bail!("launchd still has {label} after {}s", WAIT.as_secs());
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

async fn install(home: &Path, args: &InstallArgs) -> anyhow::Result<()> {
    // First, before anything is stopped or written.
    if cfg!(target_os = "macos") && job(&label()).is_some_and(|job| job.app) {
        bail!(
            "the OpenThrottle app's login item already runs otd; turn it off in System Settings > General > Login Items (or uninstall from the app) first"
        );
    }
    let otd = find_otd(
        args.otd
            .clone()
            .map(|otd| std::path::absolute(&otd).unwrap_or(otd)),
    );
    if !otd.is_absolute() || !otd.is_file() {
        bail!("no otd at {}; pass --otd <path>", otd.display());
    }
    let socket = args.at.socket()?;
    let arguments = service_args(&args.at, &args.otd_args);

    if cfg!(target_os = "macos") {
        install_launchd(home, &otd, &arguments, &socket).await?;
    } else if cfg!(target_os = "linux") {
        install_systemd(home, &otd, &arguments, &socket).await?;
    } else {
        install_task(home, &otd, &arguments, &socket).await?;
    }

    let started = Instant::now();
    let info = loop {
        if let Some(info) = probe(&socket).await {
            break info;
        }
        if started.elapsed() > WAIT {
            bail!(
                "the service is installed but otd did not answer on {} within {}s; `ot service status` and its log folder say why",
                socket.display(),
                WAIT.as_secs()
            );
        }
        tokio::time::sleep(POLL).await;
    };
    println!(
        "installed: otd {} pid={} runs under {}",
        info.version,
        info.pid,
        detect(home, Some(info.pid)).summary
    );
    if cfg!(target_os = "linux") {
        if args.linger {
            check("loginctl", &["enable-linger"])?;
            println!("lingering is on: otd runs without a login session");
        } else {
            println!("{LINGER_HINT}");
        }
    }
    Ok(())
}

async fn install_launchd(
    home: &Path,
    otd: &Path,
    args: &[String],
    socket: &Path,
) -> anyhow::Result<()> {
    let label = label();
    let path = definition_path(home).context("no LaunchAgents folder")?;
    if job(&label).is_some() {
        bootout(&label)?;
    }
    // One `ot daemon start` left running holds the lock, so launchd's would fail over and over.
    stop_quietly(socket).await?;
    write(&path, plist_text(&label, otd, args).as_bytes())?;
    let domain = domain()?;
    // A job the user once disabled cannot be bootstrapped until it is enabled again.
    check("launchctl", &["enable", &format!("{domain}/{label}")])?;
    check(
        "launchctl",
        &["bootstrap", &domain, &path.display().to_string()],
    )
}

async fn install_systemd(
    home: &Path,
    otd: &Path,
    args: &[String],
    socket: &Path,
) -> anyhow::Result<()> {
    let path = definition_path(home).context("no systemd user folder")?;
    if systemd_pid().is_some() {
        check("systemctl", &["--user", "stop", UNIT])?;
    }
    stop_quietly(socket).await?;
    write(&path, unit_text(otd, args, may_lower_score()).as_bytes())?;
    check("systemctl", &["--user", "daemon-reload"])?;
    check("systemctl", &["--user", "enable", "--now", UNIT])
}

/// Whether the user manager really applies a negative `OOMScoreAdjust`: an unprivileged one
/// cannot, and depending on its version fails the unit or ignores the key. So run one and read it.
fn may_lower_score() -> bool {
    let property = format!("OOMScoreAdjust={OTD_OOM_SCORE_ADJ}");
    output(
        "systemd-run",
        &[
            "--user",
            "--wait",
            "--pipe",
            "--quiet",
            "--collect",
            "-p",
            &property,
            "cat",
            "/proc/self/oom_score_adj",
        ],
    )
    .is_ok_and(|out| {
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).trim() == OTD_OOM_SCORE_ADJ.to_string()
    })
}

#[cfg(windows)]
const TASK: &str = "OpenThrottle otd";

#[cfg(windows)]
async fn install_task(
    home: &Path,
    otd: &Path,
    args: &[String],
    socket: &Path,
) -> anyhow::Result<()> {
    stop_quietly(socket).await?;
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(domain), Ok(name)) => format!("{domain}\\{name}"),
        _ => bail!("USERDOMAIN and USERNAME are not set"),
    };
    let text = task_xml(&otd.display().to_string(), args, &user);
    // schtasks reads UTF-16 with a byte-order mark.
    let bytes: Vec<u8> = std::iter::once(0xFEFF)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let file = ot_client::domain::data_dir(home).join("otd-task.xml");
    write(&file, &bytes)?;
    let created = check(
        "schtasks",
        &[
            "/Create",
            "/TN",
            TASK,
            "/XML",
            &file.display().to_string(),
            "/F",
        ],
    );
    let _ = std::fs::remove_file(&file);
    created?;
    check("schtasks", &["/Run", "/TN", TASK])
}

#[cfg(not(windows))]
async fn install_task(_: &Path, _: &Path, _: &[String], _: &Path) -> anyhow::Result<()> {
    bail!("`ot service` supports macOS, Linux and Windows")
}

fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
}

/// Whether `ot service install` has set a service up here.
pub(crate) fn installed(home: &Path) -> bool {
    #[cfg(windows)]
    {
        let _ = home;
        output("schtasks", &["/Query", "/TN", TASK]).is_ok_and(|out| out.status.success())
    }
    #[cfg(not(windows))]
    definition_path(home).is_some_and(|path| path.is_file())
}

/// Stop and remove the service `ot service install` made; its name, or `None` when there is none.
/// The app's login item is never touched.
pub(crate) fn remove(home: &Path) -> anyhow::Result<Option<String>> {
    if !installed(home) {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        let _ = check("schtasks", &["/End", "/TN", TASK]);
        check("schtasks", &["/Delete", "/TN", TASK, "/F"])?;
        Ok(Some(format!("the scheduled task {TASK}")))
    }
    #[cfg(not(windows))]
    {
        let path = definition_path(home).context("no service file")?;
        let delete =
            || std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()));
        if cfg!(target_os = "macos") {
            let label = label();
            if job(&label).is_some_and(|job| !job.app) {
                bootout(&label)?;
            }
            delete()?;
        } else {
            check("systemctl", &["--user", "disable", "--now", UNIT])?;
            delete()?;
            check("systemctl", &["--user", "daemon-reload"])?;
        }
        Ok(Some(path.display().to_string()))
    }
}

/// After a self-update swapped `otd`: have the service manager start it again when a service here
/// runs that file, so it stays supervised. `false` when none does, or it would not start.
pub(crate) fn restart_if_managed(home: &Path, otd: &Path) -> bool {
    let Some(path) = definition_path(home) else {
        return false;
    };
    let runs_it =
        std::fs::read_to_string(&path).is_ok_and(|text| text.contains(&otd.display().to_string()));
    if !runs_it {
        return false;
    }
    let done = if cfg!(target_os = "macos") {
        domain().and_then(|domain| {
            let target = format!("{domain}/{}", label());
            check("launchctl", &["kickstart", "-k", &target])
        })
    } else {
        check("systemctl", &["--user", "restart", UNIT])
    };
    done.is_ok()
}

/// The unit's running process, if systemd runs one.
fn systemd_pid() -> Option<u32> {
    let out = output(
        "systemctl",
        &["--user", "show", UNIT, "--property=MainPID", "--value"],
    )
    .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .ok()
        .filter(|pid| *pid != 0)
}

/// What runs `otd`, for `ot service status` and `ot doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Detected {
    /// `app`, `launchd`, `systemd` or `task-scheduler`; `None` when no service manager runs it.
    pub(crate) manager: Option<&'static str>,
    pub(crate) summary: String,
}

/// Judge a manager's job against the daemon that answers. `manager` is what has the job, `its_pid`
/// the process it runs, and `daemon` the pid that answered the socket.
fn judge(
    manager: Option<(&'static str, Option<u32>)>,
    daemon: Option<u32>,
    installed: bool,
) -> Detected {
    let name = |id: &str| match id {
        "app" => "the app's login item (launchd, SMAppService)",
        "launchd" => "launchd (ot service)",
        "systemd" => "systemd (user unit otd.service)",
        _ => "Task Scheduler",
    };
    match (manager, daemon) {
        // Task Scheduler gives no pid, so its task is taken at its word.
        (Some((id, pid)), Some(daemon))
            if pid == Some(daemon) || (pid.is_none() && id == "task-scheduler") =>
        {
            Detected {
                manager: Some(id),
                summary: name(id).to_owned(),
            }
        }
        (_, Some(_)) => Detected {
            manager: None,
            summary: "no service manager (started by hand, e.g. `ot daemon start`)".to_owned(),
        },
        (Some((id, _)), None) => Detected {
            manager: Some(id),
            summary: format!("{}, but otd is not answering", name(id)),
        },
        (None, None) => Detected {
            manager: None,
            summary: if installed {
                "a service is installed but not loaded".to_owned()
            } else {
                "no service installed".to_owned()
            },
        },
    }
}

pub(crate) fn detect(home: &Path, daemon: Option<u32>) -> Detected {
    let installed = installed(home);
    let manager = if cfg!(target_os = "macos") {
        job(&label()).map(|job| (if job.app { "app" } else { "launchd" }, job.pid))
    } else if cfg!(target_os = "linux") {
        let pid = systemd_pid();
        (installed || pid.is_some()).then_some(("systemd", pid))
    } else {
        installed.then_some(("task-scheduler", None))
    };
    judge(manager, daemon, installed)
}

async fn status(home: &Path, socket: &Path) -> anyhow::Result<()> {
    let info = probe(socket).await;
    let found = detect(home, info.as_ref().map(|info| info.pid));
    println!("service: {}", found.summary);
    match &info {
        Some(info) => println!("otd:     {} pid={}", info.version, info.pid),
        None => println!("otd:     not running ({})", socket.display()),
    }
    if found.manager.is_none() || info.is_none() {
        std::process::exit(3);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plist_runs_the_installed_otd_with_the_apps_keys() {
        let args = vec!["--resolve-path".to_owned(), "a<b".to_owned()];
        let text = plist_text(
            LAUNCH_AGENT_LABEL,
            Path::new("/home/me & co/bin/otd"),
            &args,
        );
        assert!(text.contains("<key>Label</key><string>ai.openthrottle.otd</string>"));
        assert!(text.contains(
            "<array><string>/home/me &amp; co/bin/otd</string><string>--resolve-path</string><string>a&lt;b</string></array>"
        ));
        assert!(!text.contains("BundleProgram"));
        // The rest is what the bundled plist says.
        let package = include_str!("../../../xtask/src/package.rs");
        for line in [
            "<key>RunAtLoad</key><true/>",
            "<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>",
            "<key>ProcessType</key><string>Standard</string>",
        ] {
            assert!(text.contains(line) && package.contains(line), "{line}");
        }
        assert!(text.contains(ot_client::STATIC_PATH));
    }

    #[test]
    fn the_unit_restarts_on_failure_and_escapes_its_command() {
        let args = vec![
            "--resolve-path".to_owned(),
            "--db".to_owned(),
            "/d %h/$x \"q\"/otd.db".to_owned(),
        ];
        assert_eq!(
            unit_text(Path::new("/home/me/.local/bin/otd"), &args, false),
            r#"[Unit]
Description=OpenThrottle daemon (otd)

[Service]
Type=simple
ExecStart="/home/me/.local/bin/otd" "--resolve-path" "--db" "/d %%h/$$x \"q\"/otd.db"
Restart=on-failure
RestartSec=1
KillMode=process
OOMPolicy=continue
ManagedOOMPreference=avoid
Environment="PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"

[Install]
WantedBy=default.target
"#
        );
    }

    #[test]
    fn the_unit_lowers_its_score_only_when_allowed() {
        let otd = Path::new("/usr/bin/otd");
        let allowed = unit_text(otd, &[], true);
        assert!(
            allowed.contains(
                "\nOOMPolicy=continue\nManagedOOMPreference=avoid\nOOMScoreAdjust=-100\n"
            )
        );
        assert!(!unit_text(otd, &[], false).contains("OOMScoreAdjust"));
    }

    #[test]
    fn the_task_starts_at_logon_and_restarts_on_failure() {
        let args = vec![
            "--resolve-path".to_owned(),
            "--db".to_owned(),
            r"C:\a b\".to_owned(),
        ];
        let text = task_xml(r"C:\Tools & things\otd.exe", &args, r"PC\me");
        assert!(text.contains(r"<LogonTrigger><Enabled>true</Enabled><UserId>PC\me</UserId>"));
        assert!(text.contains("<RestartOnFailure><Interval>PT1M</Interval>"));
        assert!(text.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(text.contains(r"<Command>C:\Tools &amp; things\otd.exe</Command>"));
        assert!(text.contains(r#"<Arguments>--resolve-path --db "C:\a b\\"</Arguments>"#));
    }

    #[test]
    fn the_apps_job_is_told_from_one_loaded_from_a_plist() {
        let app = "gui/501/ai.openthrottle.otd = {\n\tpath = (submitted by smd.370)\n\tmanaged_by = com.apple.xpc.ServiceManagement\n\tstate = running\n\tpid = 46046\n\tjetsam = {\n\t\tpid = 1\n\t}\n}\n";
        assert_eq!(
            parse_job(app),
            Job {
                app: true,
                pid: Some(46046)
            }
        );
        let ours = "gui/501/ai.openthrottle.otd = {\n\tpath = /Users/me/Library/LaunchAgents/ai.openthrottle.otd.plist\n\tstate = not running\n}\n";
        assert_eq!(
            parse_job(ours),
            Job {
                app: false,
                pid: None
            }
        );
    }

    #[test]
    fn a_manager_counts_only_when_it_runs_the_daemon_that_answers() {
        assert_eq!(
            judge(Some(("launchd", Some(7))), Some(7), true).manager,
            Some("launchd")
        );
        assert_eq!(
            judge(Some(("app", Some(7))), Some(9), false).manager,
            None,
            "a daemon started by hand beside a registered item"
        );
        assert_eq!(judge(None, Some(9), false).manager, None);
        assert_eq!(
            judge(Some(("task-scheduler", None)), Some(9), true).manager,
            Some("task-scheduler")
        );
        assert!(
            judge(Some(("systemd", None)), None, true)
                .summary
                .contains("not answering")
        );
    }
}
