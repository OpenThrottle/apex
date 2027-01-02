//! Child processes in a group of their own, and how a process ended.

use std::io;
use std::process::{Child, Command, ExitStatus};

/// Start a command as the leader of its own process group, so a Ctrl-C at the terminal it was
/// started from does not reach it.
///
/// On Unix the group can also be signalled whole. On Windows a group only takes console events: to end
/// a whole tree of processes there, use a [`Tree`].
pub trait OwnGroup {
    fn own_group(&mut self) -> &mut Self;
}

impl OwnGroup for Command {
    #[cfg(unix)]
    fn own_group(&mut self) -> &mut Self {
        std::os::unix::process::CommandExt::process_group(self, 0)
    }

    #[cfg(windows)]
    fn own_group(&mut self) -> &mut Self {
        /// `CREATE_NEW_PROCESS_GROUP`.
        const NEW_GROUP: u32 = 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(self, NEW_GROUP)
    }

    #[cfg(not(any(unix, windows)))]
    fn own_group(&mut self) -> &mut Self {
        self
    }
}

/// Make `command`, which has no input or output of this process, run on when this process and its
/// terminal are gone: on Windows that also takes it out of [`contain`].
pub fn detach(command: &mut Command) {
    #[cfg(windows)]
    windows::prepare_detached(command, windows::is_contained());
    #[cfg(not(windows))]
    command.own_group();
}

/// Start `command` as [`detach`] makes it.
///
/// # Errors
///
/// Returns the I/O error of starting it.
pub fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    detach(command);
    let started = command.spawn();
    #[cfg(windows)]
    if windows::is_contained()
        && started
            .as_ref()
            .is_err_and(|err| err.kind() == io::ErrorKind::PermissionDenied)
    {
        // Something around this process lets nothing out of it (a CI runner's own job).
        windows::prepare_detached(command, false);
        return command.spawn();
    }
    started
}

/// Give `command`, a program with no window of its own, a console that is never shown. Without this a
/// program that has no console itself, such as the app, makes one pop up. Nothing happens elsewhere.
pub fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    windows::hide_console(command);
    command
}

/// End everything this process starts from now on when this process ends, however it ends: a crash
/// or a kill too. What [`detach`] made is left out. Only Windows can do this, with a job object;
/// elsewhere nothing happens.
///
/// # Errors
///
/// Returns the system's error; children then outlive a crash, except those in a [`Tree`].
pub fn contain() -> io::Result<()> {
    #[cfg(windows)]
    return windows::contain();
    #[cfg(not(windows))]
    Ok(())
}

/// A started process and everything it starts, so that all of it can be ended at once: a process
/// group on Unix, a job object on Windows.
///
/// ```no_run
/// # use std::process::Command;
/// # use ot_platform::process::Tree;
/// let mut command = Command::new("agent");
/// Tree::prepare(&mut command);
/// let child = command.spawn()?;
/// let tree = Tree::adopt(Some(child.id()))?;
/// tree.kill();
/// # std::io::Result::Ok(())
/// ```
///
/// The two differ once nobody holds the `Tree` any more. A group simply runs on. A job ends all that
/// is left in it: when the `Tree` is dropped, and when this process ends, even by a crash.
/// [`Tree::let_go`] prevents that.
#[derive(Debug)]
pub struct Tree {
    pid: u32,
    #[cfg(windows)]
    job: windows::Job,
}

impl Tree {
    /// Set `command` up to be [adopted](Self::adopt). On Windows its process then waits to be:
    /// started any other way, it never runs.
    pub fn prepare(command: &mut Command) {
        #[cfg(windows)]
        windows::prepare_tree(command);
        #[cfg(not(windows))]
        command.own_group();
    }

    /// Take the process `pid`, started from a [prepared](Self::prepare) command and not yet waited
    /// for, with all it will start. `None` is a process that has already ended.
    ///
    /// # Errors
    ///
    /// Returns the system's error, having killed the process.
    pub fn adopt(pid: Option<u32>) -> io::Result<Self> {
        let pid = pid.ok_or_else(|| io::Error::other("the process has already ended"))?;
        Ok(Self {
            #[cfg(windows)]
            job: windows::Job::adopt(pid)?,
            pid,
        })
    }

    /// [`Self::adopt`] for a process that runs already, as the leader of its group on Unix: what
    /// it started before this call is not part of the tree on Windows.
    ///
    /// # Errors
    ///
    /// Returns the system's error; the process is left as it is.
    pub fn adopt_running(pid: u32) -> io::Result<Self> {
        Ok(Self {
            #[cfg(windows)]
            job: windows::Job::adopt_running(pid)?,
            pid,
        })
    }

    /// The process it began with.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether anything of it still runs.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        #[cfg(windows)]
        return self.job.is_alive();
        #[cfg(not(windows))]
        group::is_alive(self.pid)
    }

    /// The running processes of it, with the names of their programs where they can be
    /// read (`node`). On Unix the terminal itself knows who is in front.
    #[cfg(windows)]
    #[must_use]
    pub fn members(&self) -> Vec<(u32, Option<String>)> {
        self.job.members()
    }

    /// Ask all of it to end (SIGTERM). Windows has no way to ask a program without a window, so
    /// there this is [`Self::kill`].
    pub fn terminate(&self) {
        #[cfg(windows)]
        self.job.kill();
        #[cfg(not(windows))]
        group::terminate(self.pid);
    }

    /// End all of it now. On Unix, only while its processes cannot have ended and been waited for:
    /// the group's id is another's after that.
    pub fn kill(&self) {
        #[cfg(windows)]
        self.job.kill();
        #[cfg(not(windows))]
        group::kill(self.pid);
    }

    /// The first process ended: end what it left behind on Windows, as dropping this does, where a
    /// program holds on to its folder and files. On Unix that runs on.
    pub fn end_leftovers(self) {
        #[cfg(windows)]
        self.job.kill();
    }

    /// Leave what is still running alone, on Windows too.
    pub fn let_go(self) {
        #[cfg(windows)]
        self.job.let_go();
    }

    /// Kill it when the guard is dropped, unless [`KillOnDrop::ended`] was called.
    #[must_use]
    pub const fn kill_on_drop(self) -> KillOnDrop {
        KillOnDrop(Some(self))
    }
}

/// Kills a [`Tree`] when dropped, on every system.
#[derive(Debug)]
pub struct KillOnDrop(Option<Tree>);

impl KillOnDrop {
    /// Set `command` up to be [adopted](Self::adopt).
    ///
    /// These two are for a command whose [`Child`] is killed when dropped, which is enough on Unix:
    /// there they do nothing. On Windows the program named often only starts the real one (Git's
    /// `cmd\git.exe`, any `.cmd`), which would then run on.
    pub fn prepare(command: &mut Command) {
        #[cfg(windows)]
        Tree::prepare(command);
        #[cfg(not(windows))]
        let _ = command;
    }

    /// Kill all of the process `pid`, started from a [prepared](Self::prepare) command, when this
    /// is dropped.
    ///
    /// # Errors
    ///
    /// Returns the system's error, having killed the process.
    pub fn adopt(pid: Option<u32>) -> io::Result<Self> {
        #[cfg(windows)]
        return Ok(Tree::adopt(pid)?.kill_on_drop());
        #[cfg(not(windows))]
        {
            let _ = pid;
            Ok(Self(None))
        }
    }

    /// End all of it now.
    pub fn kill(&self) {
        if let Some(tree) = &self.0 {
            tree.kill();
        }
    }

    /// The first process ended and was waited for. What it left behind is only killed on Windows,
    /// as for any [`Tree`].
    pub fn ended(&mut self) {
        self.0 = None;
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Process groups by their leader's id, for a group another process may have started. Off Unix
/// there are none, so nothing is ever alive.
pub mod group {
    #[cfg(unix)]
    fn signal(pid: u32, signal: Option<nix::sys::signal::Signal>) -> bool {
        // 0 is this process's own group, and 1 every process there is.
        let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) else {
            return false;
        };
        nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), signal).is_ok()
    }

    /// Whether anything of the group is running.
    #[must_use]
    pub fn is_alive(pid: u32) -> bool {
        #[cfg(unix)]
        return signal(pid, None);
        #[cfg(not(unix))]
        {
            let _ = pid;
            false
        }
    }

    /// SIGTERM to the group. One that is gone is fine.
    pub fn terminate(pid: u32) {
        #[cfg(unix)]
        signal(pid, Some(nix::sys::signal::Signal::SIGTERM));
        #[cfg(not(unix))]
        let _ = pid;
    }

    /// SIGKILL to the group. One that is gone is fine.
    pub fn kill(pid: u32) {
        #[cfg(unix)]
        signal(pid, Some(nix::sys::signal::Signal::SIGKILL));
        #[cfg(not(unix))]
        let _ = pid;
    }
}

/// Whether the process `pid` is running, whoever started it. One that ended and was not waited for
/// yet still is, on Unix.
#[must_use]
pub fn is_running(pid: u32) -> bool {
    #[cfg(unix)]
    return i32::try_from(pid).is_ok_and(|pid| {
        // Zero names this process's own group.
        pid > 0 && nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
    });
    #[cfg(windows)]
    return Watched::new(pid).is_some_and(|process| process.is_running());
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

#[cfg(windows)]
pub use windows::{Watched, close_politely, kill_with_children};

#[cfg(windows)]
mod windows;

/// The signal that ended the process. Always `None` where there are no signals.
#[must_use]
pub fn exit_signal(status: ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::signal(&status)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_killed_process_names_its_signal() -> std::io::Result<()> {
        let killed = Command::new("sh").args(["-c", "kill -9 $$"]).status()?;
        assert_eq!(exit_signal(killed), Some(9));
        assert_eq!(exit_signal(Command::new("true").status()?), None);
        Ok(())
    }

    #[test]
    fn the_child_leads_its_group() -> std::io::Result<()> {
        let out = Command::new("sh")
            .args(["-c", "echo $$; ps -o pgid= -p $$"])
            .own_group()
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let ids: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(ids.len(), 2, "{text}");
        assert_eq!(ids[0], ids[1]);
        Ok(())
    }
}

#[cfg(test)]
mod tree_tests;
