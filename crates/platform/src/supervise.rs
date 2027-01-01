//! Keeping a program running: when one that ended is started again, and after how long. What starts
//! `otd` at login on macOS and Linux does this itself; on Windows `otdw` does it with this.

use std::time::Duration;

/// How long a program must have run for its end to count as a new trouble, not the same one again.
const SETTLED: Duration = Duration::from_secs(60);
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);

/// What to do about a program that ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// It ended as it was meant to (exit code 0): leave it.
    Done,
    /// It failed: start it again after this long.
    Restart(Duration),
}

/// Judges each end of one program. A program that fails at once is started less and less often, up to
/// once a minute, and never given up on.
#[derive(Clone, Copy, Debug)]
pub struct Restarts {
    wait: Duration,
}

impl Default for Restarts {
    fn default() -> Self {
        Self { wait: FIRST }
    }
}

impl Restarts {
    /// The program ended after `ran`, well when `clean`.
    pub fn ended(&mut self, clean: bool, ran: Duration) -> Next {
        if clean {
            return Next::Done;
        }
        if ran >= SETTLED {
            self.wait = FIRST;
        }
        let wait = self.wait;
        self.wait = (wait * 2).min(LONGEST);
        Next::Restart(wait)
    }
}

/// `args` as one Windows command line, each one quoted so that the program reads it back as it is.
#[must_use]
pub fn windows_command_line<'a>(args: impl IntoIterator<Item = &'a str>) -> String {
    args.into_iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// Backslashes are doubled where a quote follows them, and only there.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(50);

    fn seconds(next: Next) -> Option<u64> {
        match next {
            Next::Done => None,
            Next::Restart(after) => Some(after.as_secs()),
        }
    }

    #[test]
    fn a_clean_exit_is_left_alone() {
        assert_eq!(Restarts::default().ended(true, SOON), Next::Done);
    }

    #[test]
    fn a_program_that_keeps_failing_is_started_less_often_but_never_given_up_on() {
        let mut restarts = Restarts::default();
        let waits: Vec<_> = (0..8)
            .filter_map(|_| seconds(restarts.ended(false, SOON)))
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        // One that ran for a while is a new trouble.
        assert_eq!(seconds(restarts.ended(false, SETTLED)), Some(1));
        assert_eq!(seconds(restarts.ended(false, SOON)), Some(2));
    }

    #[test]
    fn a_command_line_keeps_each_argument_whole() {
        assert_eq!(
            windows_command_line([
                r"C:\Program Files\OpenThrottle\otdw.exe",
                "--db",
                r"C:\a b\",
                r#"say "hi""#,
                "",
                r"C:\plain\",
            ]),
            r#""C:\Program Files\OpenThrottle\otdw.exe" --db "C:\a b\\" "say \"hi\"" "" C:\plain\"#
        );
    }
}
