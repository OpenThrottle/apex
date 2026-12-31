//! `ot ask <name> <title> --choices a,b` (plan 735b50a9, C12): a question to a person from a script
//! an automation runs.
//!
//! In a command run (`OT_COMMAND_RUN_ID`, set by `otd`) `otd` keeps the question and this process
//! asks for its answer until there is one, on a new connection whenever `otd` restarts. Outside a
//! run it asks in the terminal, with no `otd` (C16).

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ot_client::domain::{AnsweredBy, CommandAnswer, UnixMillis};
use ot_client::{ClientError, CommandAsk, CommandAskState, OtApiClient};
use tokio::signal::unix::{SignalKind, signal};

use crate::daemon::Where;
use crate::step::{OWN_FAILURE, RUN_ENV, connect, refusal, run_id};

/// As `timeout` exits when the time is up.
const TIMED_OUT: i32 = 124;
/// As a shell reports a command the user stopped with Ctrl-C.
const CANCELLED: i32 = 130;
/// How long to wait before asking again, when `otd` is away or answered at once.
const PAUSE: Duration = Duration::from_millis(500);
/// The longest `--timeout`.
const TIMEOUT_MAX: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// Printed by `ot ask --help`.
pub(crate) const HELP: &str = "\
In a script an automation runs, the question waits in OpenThrottle until a person answers it in the
app, on a paired device or with `ot automation answer`. Agents cannot answer. The run's own timeout
is paused meanwhile. The choice is printed on stdout and a note, if there is one, on stderr.

A question is known by its name. When the run is resumed, an answered question returns its answer
at once, and an open one goes on waiting with its first deadline. If the name comes back with other
choices, the whole run is stopped and has to be started over.

Outside an automation run it asks in the terminal, and nothing is saved.

EXIT CODES
  0    answered: the choice is on stdout
  2    wrong arguments
  124  nobody answered before --timeout was over
  125  ot ask itself failed: otd did not answer or refused, or there is no terminal to ask in
  130  the run was cancelled or is being stopped, or Ctrl-C in the terminal

EXAMPLE
  answer=$(ot ask ship \"Ship it?\" --choices yes,no --timeout 2d) || exit 1
  [ \"$answer\" = yes ] && ./deploy.sh";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The question's name, unique in the script.
    #[arg(value_parser = filled)]
    name: String,
    /// The question itself.
    #[arg(value_parser = filled)]
    title: String,
    /// The answers to pick from, separated by commas.
    #[arg(long, value_name = "A,B", value_parser = choices)]
    choices: Choices,
    /// How long to wait, from when it is first asked: `30m`, `2h`, `2d` or `1h30m`. Without it, for
    /// as long as it takes.
    #[arg(long, value_name = "TIME", value_parser = timeout)]
    timeout: Option<Duration>,
    /// Print one JSON object instead: `choice`, `note`, `answeredAt` (Unix milliseconds) and
    /// `answeredBy` (`app`, `phone` or `cli`).
    #[arg(long)]
    json: bool,
}

/// One value to clap, not a list of them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choices(Vec<String>);

fn filled(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("it is empty".to_owned());
    }
    Ok(text.to_owned())
}

fn choices(text: &str) -> Result<Choices, String> {
    let choices: Vec<String> = text.split(',').map(|part| part.trim().to_owned()).collect();
    if choices.iter().any(String::is_empty) {
        return Err("a choice is empty".to_owned());
    }
    for (at, choice) in choices.iter().enumerate() {
        if choices[..at].contains(choice) {
            return Err(format!("{choice:?} is there twice"));
        }
    }
    Ok(Choices(choices))
}

fn timeout(text: &str) -> Result<Duration, String> {
    let usage = || "write it as 30s, 30m, 2h, 2d or 1h30m".to_owned();
    let mut rest = text.trim();
    let mut total = Duration::ZERO;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).ok_or_else(usage)?;
        let count: u64 = rest[..digits].parse().map_err(|_| usage())?;
        let mut after = rest[digits..].chars();
        let unit = match after.next() {
            Some('s') => 1,
            Some('m') => 60,
            Some('h') => 60 * 60,
            Some('d') => 24 * 60 * 60,
            _ => return Err(usage()),
        };
        rest = after.as_str();
        total = total.saturating_add(Duration::from_secs(count.saturating_mul(unit)));
    }
    if total.is_zero() {
        return Err(usage());
    }
    if total > TIMEOUT_MAX {
        return Err("at most 365d".to_owned());
    }
    Ok(total)
}

/// `text` on one line, with nothing in it a terminal would act on: a title may hold what a webhook
/// sent.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// How the asking ended.
#[derive(Debug, PartialEq)]
enum End {
    Answered(CommandAnswer),
    TimedOut,
    Cancelled,
}

/// A line of `ot ask`'s own on stderr. A closed stderr is no reason to fail.
fn say(args: &Args, text: &str) {
    let _ = writeln!(io::stderr(), "ot ask {}: {text}", printable(&args.name));
}

/// Ask, print the answer and return the code to exit with.
pub(crate) fn run(args: &Args) -> i32 {
    let end = match std::env::var_os(RUN_ENV).filter(|id| !id.is_empty()) {
        Some(run_id) => in_run(args, &run_id),
        None => by_hand(args),
    };
    match end {
        Ok(End::Answered(answer)) => match print(args, &answer) {
            Ok(()) => 0,
            Err(err) => {
                say(args, &format!("printing the answer: {err}"));
                OWN_FAILURE
            }
        },
        Ok(End::TimedOut) => {
            say(args, "nobody answered in time");
            TIMED_OUT
        }
        Ok(End::Cancelled) => {
            say(args, "the run is being stopped");
            CANCELLED
        }
        Err(err) => {
            say(args, &format!("{err:#}"));
            OWN_FAILURE
        }
    }
}

fn print(args: &Args, answer: &CommandAnswer) -> io::Result<()> {
    let line = if args.json {
        serde_json::to_string(answer)?
    } else {
        if let Some(note) = &answer.note {
            say(args, &format!("note: {}", printable(note)));
        }
        answer.choice.clone()
    };
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")?;
    stdout.flush()
}

fn in_run(args: &Args, run: &OsStr) -> anyhow::Result<End> {
    let run_id = run_id(run)?;
    let ask = CommandAsk {
        run_id,
        name: args.name.clone(),
        title: args.title.clone(),
        choices: args.choices.0.clone(),
        timeout_ms: args
            .timeout
            .map(|limit| u64::try_from(limit.as_millis()).unwrap_or(u64::MAX)),
        pid: std::process::id(),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting")?
        .block_on(async {
            // How a run is stopped, whatever for.
            let mut stopped = signal(SignalKind::terminate())?;
            tokio::select! {
                end = wait_for_answer(&args.at, ask) => end,
                _ = stopped.recv() => Ok(End::Cancelled),
            }
        })
}

async fn wait_for_answer(at: &Where, ask: CommandAsk) -> anyhow::Result<End> {
    // For when `otd` is away. Its own, fixed when the question was first asked, replaces it.
    let mut deadline = ask.timeout_ms.map(|ms| {
        let ms = i64::try_from(ms).unwrap_or(i64::MAX);
        UnixMillis(UnixMillis::now().0.saturating_add(ms))
    });
    // Only the first connection has to work: from then on `otd` may be restarting.
    let mut client = Some(connect(at).await?);
    loop {
        let asked = Instant::now();
        if let Some(connected) = &client {
            match connected.command_runs_ask(ask.clone()).await {
                Ok(CommandAskState::Answered { answer }) => return Ok(End::Answered(answer)),
                Ok(CommandAskState::TimedOut) => return Ok(End::TimedOut),
                Ok(CommandAskState::Stopped) => return Ok(End::Cancelled),
                Ok(CommandAskState::Open { deadline: known }) => deadline = known.or(deadline),
                Err(err @ ClientError::Call(_)) => return Err(refusal(err)),
                Err(_) => client = None,
            }
        }
        if client.is_none() {
            if deadline.is_some_and(|deadline| deadline <= UnixMillis::now()) {
                return Ok(End::TimedOut);
            }
            client = connect(at).await.ok();
        }
        tokio::time::sleep(PAUSE.saturating_sub(asked.elapsed())).await;
    }
}

fn by_hand(args: &Args) -> anyhow::Result<End> {
    // Not stdin and stdout: `$(ot ask …)` takes the one, and a pipe may be the other.
    let terminal = File::options()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("this is not an automation run, and there is no terminal to ask in")?;
    let reader = BufReader::new(terminal.try_clone().context("reading the terminal")?);
    in_terminal(args, reader, terminal)
}

/// The choice `line` picks: itself, or its number.
fn picked<'a>(choices: &'a [String], line: &str) -> Option<&'a String> {
    let line = line.trim();
    choices.iter().find(|choice| *choice == line).or_else(|| {
        let number: usize = line.parse().ok()?;
        choices.get(number.checked_sub(1)?)
    })
}

fn in_terminal(
    args: &Args,
    reader: impl BufRead + Send + 'static,
    mut terminal: impl Write,
) -> anyhow::Result<End> {
    let deadline = args.timeout.map(|limit| Instant::now() + limit);
    let choices = &args.choices.0;
    writeln!(terminal, "{}", printable(&args.title))?;
    for (at, choice) in choices.iter().enumerate() {
        writeln!(terminal, "  {}) {}", at + 1, printable(choice))?;
    }
    // A thread, as a read cannot be given a time limit. It ends with this process.
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in reader.lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        write!(terminal, "Answer: ")?;
        terminal.flush()?;
        let line = match deadline {
            None => lines.recv().ok(),
            Some(deadline) => {
                match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(line) => Some(line),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        writeln!(terminal)?;
                        return Ok(End::TimedOut);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                }
            }
        };
        let line = line
            .context("the terminal was closed without an answer")?
            .context("reading the answer")?;
        if let Some(choice) = picked(choices, &line) {
            return Ok(End::Answered(CommandAnswer {
                choice: choice.clone(),
                note: None,
                answered_at: UnixMillis::now(),
                answered_by: AnsweredBy::Cli,
            }));
        }
        writeln!(terminal, "Pick one of: {}", printable(&choices.join(", ")))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &str, limit: Option<Duration>) -> Args {
        Args {
            at: Where {
                socket: None,
                db: None,
            },
            name: "ship".to_owned(),
            title: "Ship\x1b[2J it?".to_owned(),
            choices: choices(list).expect("choices"),
            timeout: limit,
            json: false,
        }
    }

    #[test]
    fn a_timeout_is_a_number_with_a_unit() {
        let secs = |text| timeout(text).map(|limit| limit.as_secs());
        assert_eq!(secs("45s"), Ok(45));
        assert_eq!(secs("2d"), Ok(172_800));
        assert_eq!(secs("1h30m"), Ok(5_400));
        for bad in [
            "",
            "2",
            "d",
            "0m",
            "2 d",
            "-1h",
            "2w",
            "366d",
            "99999999999999999999d",
        ] {
            assert!(secs(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn choices_are_told_apart() {
        assert_eq!(
            choices("yes, not now"),
            Ok(Choices(vec!["yes".to_owned(), "not now".to_owned()]))
        );
        assert!(choices("yes,").is_err());
        assert!(choices("yes,no,yes").is_err());
    }

    #[test]
    fn the_terminal_is_asked_until_a_choice_is_picked() -> anyhow::Result<()> {
        let pick = |list: &str, typed: &'static str| -> anyhow::Result<(String, String)> {
            let mut shown = Vec::new();
            match in_terminal(&args(list, None), typed.as_bytes(), &mut shown)? {
                End::Answered(answer) => Ok((answer.choice, String::from_utf8(shown)?)),
                other => anyhow::bail!("{other:?}"),
            }
        };
        let (choice, shown) = pick("yes,no", "maybe\n0\nno\n")?;
        assert_eq!(choice, "no");
        assert_eq!(shown.matches("Pick one of: yes, no").count(), 2, "{shown}");
        assert!(!shown.contains('\x1b'), "{shown:?}");
        assert_eq!(pick("yes,no", "2\n")?.0, "no");
        // A choice that is a number is itself, not a place in the list.
        assert_eq!(pick("2,1", "1\n")?.0, "1");
        let closed = pick("yes,no", "").expect_err("no answer");
        assert!(closed.to_string().contains("without an answer"));
        Ok(())
    }

    #[test]
    fn the_terminal_is_asked_for_no_longer_than_the_timeout() -> anyhow::Result<()> {
        let (reader, _open) = io::pipe()?;
        let args = args("yes,no", Some(Duration::from_millis(50)));
        let end = in_terminal(&args, BufReader::new(reader), Vec::new())?;
        assert_eq!(end, End::TimedOut);
        Ok(())
    }
}
