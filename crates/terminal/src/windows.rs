//! What a Windows console (ConPTY) does differently.

use std::borrow::Cow;
use std::io;

use crate::Foreground;

/// "Where is the cursor?", which a console asks once, before it prints anything.
const ASKED: &[u8] = b"\x1b[6n";

/// The answer: at the top left, as on any new screen.
pub(crate) const CURSOR_AT_HOME: &[u8] = b"\x1b[1;1R";

/// Bytes in which the question is looked for. A program that asks later is answered by the widget a
/// client draws with, as on every system.
const LOOKED_AT: usize = 256;

/// Answers the console's own question. It prints nothing until it is, and a terminal may have no
/// client that would.
#[derive(Debug, Default)]
pub(crate) struct CursorQuestion {
    seen: usize,
    done: bool,
}

impl CursorQuestion {
    /// `printed` without the question, having called `reply` if it was in there.
    pub(crate) fn answer<'a>(
        &mut self,
        printed: &'a [u8],
        reply: impl FnOnce() -> io::Result<()>,
    ) -> Cow<'a, [u8]> {
        if self.done {
            return Cow::Borrowed(printed);
        }
        self.seen += printed.len();
        self.done = self.seen > LOOKED_AT;
        let Some(at) = printed.windows(ASKED.len()).position(|w| w == ASKED) else {
            return Cow::Borrowed(printed);
        };
        self.done = true;
        if let Err(err) = reply() {
            tracing::warn!(%err, "could not tell the console where its cursor is");
        }
        let (before, after) = printed.split_at(at);
        Cow::Owned([before, &after[ASKED.len()..]].concat())
    }
}

/// Who is in front, going by the processes of a terminal (`pid`, name): the first program that is
/// not the shell, which may run as two processes of one name (Git's `bash`), nor the console.
pub(crate) fn foreground(shell: u32, members: Vec<(u32, Option<String>)>) -> Foreground {
    let own = members
        .iter()
        .find(|(pid, _)| *pid == shell)
        .and_then(|(_, name)| name.clone());
    let is = |name: &Option<String>, other: &str| {
        name.as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(other))
    };
    members
        .into_iter()
        .find(|(pid, name)| {
            *pid != shell
                && !own.as_deref().is_some_and(|own| is(name, own))
                && !is(name, "conhost")
                && !is(name, "OpenConsole")
        })
        .map_or(Foreground::Shell, |(pid, name)| Foreground::Job {
            pid,
            name,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_consoles_question_is_answered_once() {
        let mut question = CursorQuestion::default();
        let mut replies = 0;
        let mut take = |printed: &[u8]| {
            question
                .answer(printed, || {
                    replies += 1;
                    Ok(())
                })
                .into_owned()
        };
        assert_eq!(take(b"\x1b[?9001h\x1b[6nhi"), b"\x1b[?9001hhi");
        assert_eq!(take(b"\x1b[6n"), b"\x1b[6n", "a program's own");
        assert_eq!(replies, 1);
    }

    #[test]
    fn a_job_is_what_is_not_the_shell() {
        let name = |name: &str| Some(name.to_owned());
        let shell = vec![(7, name("bash")), (8, name("bash")), (9, name("conhost"))];
        assert_eq!(foreground(7, shell.clone()), Foreground::Shell);
        let busy = [shell, vec![(12, name("vim"))]].concat();
        assert_eq!(
            foreground(7, busy),
            Foreground::Job {
                pid: 12,
                name: name("vim")
            }
        );
    }
}
