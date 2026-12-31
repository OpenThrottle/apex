//! Reading a status in a process of its own: `otd` or the app runs itself with
//! [`PROBE_ARG`](crate::PROBE_ARG) (or the one for Accessibility), the child prints the status and
//! exits, and no answer an earlier read left in the running process can be reused.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::Status;

/// How long the child may take. It does nothing but one system call.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How often a running child is looked at.
const POLL: Duration = Duration::from_millis(5);

/// The program that prints the status, and how long it gets.
#[derive(Clone, Debug)]
pub(crate) struct Probe {
    program: PathBuf,
    args: Vec<OsString>,
    timeout: Duration,
}

impl Probe {
    /// The caller's own executable, asked with `arg` for one status only.
    pub(crate) fn new(program: PathBuf, arg: &str) -> Self {
        Self {
            program,
            args: vec![arg.into()],
            timeout: TIMEOUT,
        }
    }

    /// Run the child once. `Err` is why it gave no status.
    fn read(&self) -> Result<Status, String> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", self.program.display()))?;
        let started = Instant::now();
        let exit = loop {
            match child.try_wait() {
                Ok(Some(exit)) => break exit,
                Ok(None) if started.elapsed() < self.timeout => std::thread::sleep(POLL),
                stuck => {
                    // Reaped too, so no zombie is left behind.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(match stuck {
                        Err(e) => format!("could not wait for it: {e}"),
                        Ok(_) => format!("no answer within {:?}", self.timeout),
                    });
                }
            }
        };
        if !exit.success() {
            return Err(format!("it failed: {exit}"));
        }
        // The answer is one word, so it fits the pipe and waiting for the exit first is safe.
        let mut answer = String::new();
        if let Some(mut stdout) = child.stdout.take() {
            stdout
                .read_to_string(&mut answer)
                .map_err(|e| format!("could not read its answer: {e}"))?;
        }
        Status::from_word(answer.trim()).ok_or_else(|| format!("unexpected answer {answer:?}"))
    }

    /// The child's answer, or `in_process`'s when it gave none.
    pub(crate) fn read_or(&self, in_process: impl FnOnce() -> Status) -> Status {
        self.read().unwrap_or_else(|why| {
            tracing::warn!(
                why,
                asked = ?self.args,
                "could not read a permission in a new process; using this process's own answer, \
                 which may predate a new grant"
            );
            in_process()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell script in place of `otd`, so no test reads a real permission.
    fn script(script: &str, timeout: Duration) -> Probe {
        Probe {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            timeout,
        }
    }

    #[test]
    fn the_childs_answer_is_the_status() {
        for status in [Status::Granted, Status::NotGranted, Status::NotApplicable] {
            let probe = script(&format!("echo {}", status.word()), TIMEOUT);
            assert_eq!(probe.read(), Ok(status));
        }
    }

    #[test]
    fn each_read_runs_a_new_child() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-permissions-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let granted = dir.join("granted");
        let probe = script(
            &format!(
                "if [ -e '{}' ]; then echo granted; else echo not-granted; fi",
                granted.display()
            ),
            TIMEOUT,
        );
        let before = probe.read();
        std::fs::write(&granted, "")?;
        let after = probe.read();
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(before, Ok(Status::NotGranted));
        assert_eq!(after, Ok(Status::Granted));
        Ok(())
    }

    #[test]
    fn a_child_that_fails_falls_back_to_the_in_process_answer() {
        let mut missing = script("", TIMEOUT);
        missing.program = "/nonexistent/otd".into();
        for probe in [
            missing,
            script("echo granted; exit 2", TIMEOUT),
            script("echo what", TIMEOUT),
        ] {
            assert!(probe.read().is_err(), "{probe:?}");
            assert_eq!(probe.read_or(|| Status::NotGranted), Status::NotGranted);
        }
    }

    #[test]
    fn a_child_that_hangs_is_stopped_and_falls_back() {
        let probe = script("exec sleep 30", Duration::from_millis(100));
        let started = Instant::now();
        assert_eq!(probe.read_or(|| Status::NotGranted), Status::NotGranted);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
