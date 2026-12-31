//! `ot step <name> -- <command…>` (plan 735b50a9): a step of a script an automation runs.
//!
//! In a command run (`OT_COMMAND_RUN_ID`, set by `otd`) a step that has finished is not run again:
//! what it printed is printed again. Otherwise the command runs here, in the script's folder and
//! process group, with stdin and stderr its own and stdout copied through and kept. Outside a run
//! this process becomes the command: no `otd`, nothing saved (C16).

use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::ExitStatus;
use std::time::Duration;

use anyhow::Context as _;
use ot_client::domain::{AutomationRunId, MAX_STEP_OUTPUT_BYTES};
use ot_client::{
    Base64Bytes, Client, ClientError, CommandStepCall, CommandStepEnd, CommandStepStart,
    OtApiClient,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::ChildStdout;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use crate::daemon::Where;

/// Set by `otd` on an automation's command: the run it belongs to.
pub(crate) const RUN_ENV: &str = "OT_COMMAND_RUN_ID";
/// `ot step` or `ot ask` itself failed. Like `env` and `nohup`, out of the way of most commands' own codes.
pub(crate) const OWN_FAILURE: i32 = 125;
/// How long connecting to `otd` may take: a busy machine must not fail a script.
const CONNECT_LIMIT: Duration = Duration::from_secs(30);
/// How long to go on reading once the command has exited and something it left behind still holds
/// its stdout open.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);

/// Printed by `ot step --help`.
pub(crate) const HELP: &str = "\
In a script an automation runs, a step that finished is skipped when the run is resumed: its saved
output is printed instead. Only stdout is saved, up to 1 MB, and only when the command exits 0.
A step is known by its name. If a finished step's name comes back with another command, the whole
run is stopped and has to be started over.

Send the output of anything a step leaves in the background to a file: the step stops reading it
soon after its command exits.

Outside an automation run the command just runs, and nothing is saved.

EXIT CODES
  The command's own (128 + n when signal n ended it).
  125  ot step itself failed: the name is in use by a step still running, or otd did not answer
  126  the command could not be started
  127  there is no such command";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The step's name, unique in the script.
    #[arg(value_parser = name)]
    name: String,
    /// The command and its arguments, after `--`. Not a shell line: use `sh -c '…'` for one.
    #[arg(last = true, required = true)]
    command: Vec<OsString>,
}

fn name(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("a step needs a name".to_owned());
    }
    Ok(text.to_owned())
}

/// Run the step and return the code to exit with.
pub(crate) fn run(args: &Args) -> i32 {
    let Some(run_id) = std::env::var_os(RUN_ENV).filter(|id| !id.is_empty()) else {
        return become_command(&args.command);
    };
    let ran = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting")
        .and_then(|runtime| {
            let ran = runtime.block_on(in_run(args, &run_id));
            // A write to a reader that never reads must not hold up the exit.
            runtime.shutdown_background();
            ran
        });
    ran.unwrap_or_else(|err| {
        say(&args.name, &format!("{err:#}"));
        OWN_FAILURE
    })
}

/// A line of `ot step`'s own on stderr. A closed stderr is no reason to fail.
fn say(name: &str, text: &str) {
    let _ = writeln!(io::stderr(), "ot step {name}: {text}");
}

fn program(command: &[OsString]) -> std::process::Command {
    let (program, args) = command
        .split_first()
        .map_or((OsStr::new(""), &[][..]), |(first, rest)| {
            (first.as_os_str(), rest)
        });
    let mut built = std::process::Command::new(program);
    built.args(args);
    built
}

/// The code a shell gives a command it could not start.
fn not_started(err: &io::Error) -> i32 {
    if err.kind() == io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

fn cannot_run(command: &[OsString], err: &io::Error) -> String {
    let program = command.first().map(|first| first.to_string_lossy());
    format!("cannot run {}: {err}", program.unwrap_or_default())
}

/// Outside a run: replace this process with the command, so everything of it is its own.
fn become_command(command: &[OsString]) -> i32 {
    let err = program(command).exec();
    let _ = writeln!(io::stderr(), "ot step: {}", cannot_run(command, &err));
    not_started(&err)
}

/// `command` as one line a shell would read back as the same words.
fn shell_line(command: &[OsString]) -> String {
    let words: Vec<String> = command.iter().map(|word| shell_word(word)).collect();
    words.join(" ")
}

fn shell_word(word: &OsStr) -> String {
    let Some(text) = word.to_str() else {
        // Not text: every byte that is not plain ASCII, by its number.
        let bytes: String = word
            .as_bytes()
            .iter()
            .map(|byte| match byte {
                b'\'' | b'\\' => format!("\\{}", char::from(*byte)),
                b' '..=b'~' => char::from(*byte).to_string(),
                _ => format!("\\x{byte:02x}"),
            })
            .collect();
        return format!("$'{bytes}'");
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

pub(crate) async fn connect(at: &Where) -> anyhow::Result<Client> {
    let socket = at.socket()?;
    tokio::time::timeout(CONNECT_LIMIT, ot_client::connect_unix(&socket))
        .await
        .context("timed out connecting to otd")?
        .with_context(|| format!("connecting to otd at {}", socket.display()))
}

/// What `otd` said, without the protocol around it.
pub(crate) fn refusal(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::Call(call) => anyhow::anyhow!("{}", ot_client::refusal_text(&call)),
        other => other.into(),
    }
}

/// The run a value of [`RUN_ENV`] names.
pub(crate) fn run_id(value: &OsStr) -> anyhow::Result<AutomationRunId> {
    value
        .to_string_lossy()
        .trim()
        .parse()
        .with_context(|| format!("{RUN_ENV} is not a run id"))
}

/// The command run this process is part of, if any.
pub(crate) fn current_run() -> anyhow::Result<Option<AutomationRunId>> {
    std::env::var_os(RUN_ENV)
        .filter(|id| !id.is_empty())
        .map(|id| run_id(&id))
        .transpose()
}

async fn in_run(args: &Args, run: &OsStr) -> anyhow::Result<i32> {
    let run_id = run_id(run)?;
    let step = CommandStepCall {
        run_id,
        name: args.name.clone(),
        command: shell_line(&args.command),
        pid: std::process::id(),
    };
    let start = connect(&args.at)
        .await?
        .command_runs_start_step(step.clone())
        .await
        .map_err(refusal)?;
    if let CommandStepStart::Finished { output, truncated } = start {
        if truncated {
            say(
                &args.name,
                "already finished; only the start of its output was saved, so what follows is cut",
            );
        }
        let mut stdout = io::stdout().lock();
        return match stdout.write_all(&output.0).and_then(|()| stdout.flush()) {
            Err(err) if err.kind() != io::ErrorKind::BrokenPipe => {
                Err(err).context("printing its saved output")
            }
            _ => Ok(0),
        };
    }

    let ran = match run_command(&args.command).await {
        Ok(ran) => ran,
        Err(err) => {
            say(&args.name, &cannot_run(&args.command, &err));
            Ran {
                code: not_started(&err),
                output: Kept::default(),
                signalled: false,
            }
        }
    };
    let end = if ran.code == 0 {
        CommandStepEnd::Finished {
            output: Base64Bytes(ran.output.bytes),
            truncated: ran.output.cut,
        }
    } else if ran.signalled {
        // Stopped from outside, as a cancelled run's is: not a failure of its own.
        return Ok(ran.code);
    } else {
        CommandStepEnd::Failed {
            exit_code: ran.code,
        }
    };
    let told = async {
        // A new connection: the command may have run for hours.
        let client = connect(&args.at).await?;
        client
            .command_runs_end_step(step, end)
            .await
            .map_err(refusal)
    };
    if let Err(err) = told.await {
        // What the command did is done, so its own code is still the honest one.
        let lost = if ran.code == 0 {
            "it finished, but that could not be saved, so a resumed run runs it again"
        } else {
            "its failure could not be recorded"
        };
        say(&args.name, &format!("{lost}: {err:#}"));
    }
    Ok(ran.code)
}

/// The first [`MAX_STEP_OUTPUT_BYTES`] of an output.
#[derive(Debug, Default)]
struct Kept {
    bytes: Vec<u8>,
    /// There was more, or there may have been.
    cut: bool,
}

impl Kept {
    fn add(&mut self, bytes: &[u8]) {
        let room = MAX_STEP_OUTPUT_BYTES - self.bytes.len();
        self.bytes
            .extend_from_slice(&bytes[..room.min(bytes.len())]);
        self.cut |= bytes.len() > room;
    }
}

#[derive(Debug)]
struct Ran {
    code: i32,
    output: Kept,
    /// This process was asked to stop meanwhile, and so was the command.
    signalled: bool,
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(OWN_FAILURE)
}

/// The signals this process gets from now on. A cancel's reaches the command by itself, since they
/// share a process group; one sent to this process alone has to be passed on.
fn signals() -> io::Result<mpsc::UnboundedReceiver<i32>> {
    let (send, receive) = mpsc::unbounded_channel();
    for kind in [
        SignalKind::terminate(),
        SignalKind::interrupt(),
        SignalKind::hangup(),
        SignalKind::quit(),
    ] {
        let (mut stream, send) = (signal(kind)?, send.clone());
        tokio::spawn(async move {
            while stream.recv().await.is_some() {
                if send.send(kind.as_raw_value()).is_err() {
                    break;
                }
            }
        });
    }
    Ok(receive)
}

fn pass_on(signal: i32, pid: Option<u32>) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok())
        && let Ok(signal) = Signal::try_from(signal)
    {
        let _ = kill(Pid::from_raw(pid), signal);
    }
}

/// Run the command to its end, copying its stdout to ours.
async fn run_command(command: &[OsString]) -> io::Result<Ran> {
    let mut signals = signals()?;
    let mut command = tokio::process::Command::from(program(command));
    let mut child = command.stdout(std::process::Stdio::piped()).spawn()?;
    let mut output = Kept::default();
    let (exited, has_exited) = watch::channel(false);
    let (mut status, mut signalled, mut copied) = (None, false, false);
    {
        let stdout = child.stdout.take();
        let copy = async {
            match stdout {
                Some(stdout) => copy(stdout, &mut output, has_exited).await,
                None => Ok(()),
            }
        };
        tokio::pin!(copy);
        loop {
            match &status {
                Some(_) if copied => break,
                // Asked to stop, and it did: nobody waits for the rest.
                Some(status) if signalled && exit_code(*status) != 0 => break,
                _ => {}
            }
            tokio::select! {
                ended = child.wait(), if status.is_none() => {
                    status = Some(ended?);
                    let _ = exited.send(true);
                }
                done = &mut copy, if !copied => {
                    copied = true;
                    if let Err(err) = done {
                        let _ = writeln!(io::stderr(), "ot step: copying the output: {err}");
                    }
                }
                Some(signal) = signals.recv() => {
                    // Its process is reaped, so its pid may be someone else's by now.
                    if status.is_some() {
                        break;
                    }
                    signalled = true;
                    pass_on(signal, child.id());
                }
            }
        }
    }
    output.cut |= !copied;
    Ok(Ran {
        code: status.map_or(OWN_FAILURE, exit_code),
        output,
        signalled,
    })
}

/// Copy `from` to our stdout as it comes, keeping its start in `kept`, until it ends. When nobody
/// reads our stdout any more, `from` is closed, so the command learns it as it would have by
/// itself; what it printed is then not known whole.
async fn copy(
    mut from: ChildStdout,
    kept: &mut Kept,
    mut has_exited: watch::Receiver<bool>,
) -> io::Result<()> {
    let mut stdout = tokio::io::stdout();
    let mut buf = vec![0_u8; 64 * 1024];
    loop {
        let read = tokio::select! {
            biased;
            read = from.read(&mut buf) => read?,
            () = async {
                let _ = has_exited.wait_for(|exited| *exited).await;
                tokio::time::sleep(DRAIN_LIMIT).await;
            } => return Ok(()),
        };
        if read == 0 {
            return Ok(());
        }
        kept.add(&buf[..read]);
        let written = match stdout.write_all(&buf[..read]).await {
            Ok(()) => stdout.flush().await,
            err => err,
        };
        if let Err(err) = written {
            kept.cut = true;
            return if err.kind() == io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(err)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt as _;

    use super::*;

    fn line(words: &[&str]) -> String {
        shell_line(&words.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_command_line_tells_its_words_apart() {
        assert_eq!(line(&["make", "-j4", "a/b.c"]), "make -j4 a/b.c");
        assert_eq!(
            line(&["echo", "it's $HOME", ""]),
            r"echo 'it'\''s $HOME' ''"
        );
        assert_ne!(line(&["echo", "a b"]), line(&["echo", "a", "b"]));
        let raw = |bytes: &[u8]| shell_word(&OsString::from_vec(bytes.to_vec()));
        assert_eq!(raw(b"a'\xff"), r"$'a\'\xff'");
        assert_ne!(raw(b"\xff"), raw(b"\xfe"));
    }

    #[test]
    fn an_output_is_kept_to_its_limit() {
        let mut kept = Kept::default();
        kept.add(&vec![b'a'; MAX_STEP_OUTPUT_BYTES - 1]);
        kept.add(b"b");
        assert!(!kept.cut, "exactly the limit is whole");
        kept.add(b"c");
        assert!(kept.cut);
        assert_eq!(kept.bytes.len(), MAX_STEP_OUTPUT_BYTES);
        assert_eq!(kept.bytes.last(), Some(&b'b'));
    }
}
