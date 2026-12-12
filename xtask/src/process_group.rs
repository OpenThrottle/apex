//! Child processes that die with their command: each runs in its own process group, and a signal
//! handler kills every registered group when `cargo xtask` itself gets SIGTERM or SIGINT (a loop's
//! timeout sends the first). Without this the sandbox `otd` outlived `verify-app`.
//!
//! The whole group is killed with SIGKILL, not asked to stop: `otd` answers SIGTERM by finishing
//! its running jobs first, and the sandbox's plan run waits at its review gate for an approval
//! nobody will give, so a graceful stop never ends. The sandbox is thrown away, so nothing is lost.

use std::process::{Child, Command};
use std::sync::atomic::{AtomicI32, Ordering};

use std::os::unix::process::CommandExt;

use nix::sys::signal::{self, SigHandler, Signal};
use nix::unistd::Pid;

const SLOTS: usize = 8;
static GROUPS: [AtomicI32; SLOTS] = [const { AtomicI32::new(0) }; SLOTS];

/// Run the command as the leader of its own process group.
pub(crate) fn own_group(command: &mut Command) -> &mut Command {
    command.process_group(0)
}

/// Kill the group of `pid` (a child made with [`own_group`]) when this process is signalled.
pub(crate) fn register(child: &Child) {
    install_handlers();
    let pid = child.id().cast_signed();
    for slot in &GROUPS {
        if slot
            .compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return;
        }
    }
}

/// Kill the child's whole group, reap the child and forget the registration.
pub(crate) fn kill_group(child: &mut Child) {
    let pid = child.id().cast_signed();
    for slot in &GROUPS {
        let _ = slot.compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
    let _ = signal::killpg(Pid::from_raw(pid), Signal::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

extern "C" fn on_signal(number: i32) {
    for slot in &GROUPS {
        let pid = slot.load(Ordering::SeqCst);
        if pid > 0 {
            // `kill` is async-signal-safe.
            let _ = signal::killpg(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
    // Die of the same signal, as if there were no handler.
    if let Ok(which) = Signal::try_from(number) {
        #[allow(unsafe_code)]
        // SAFETY: restoring the default action is async-signal-safe.
        unsafe {
            let _ = signal::signal(which, SigHandler::SigDfl);
        }
        let _ = signal::raise(which);
    }
}

fn install_handlers() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for which in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
            #[allow(unsafe_code)]
            // SAFETY: the handler only calls `kill`, `signal` and `raise`, and reads atomics.
            unsafe {
                let _ = signal::signal(which, SigHandler::Handler(on_signal));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn killing_the_group_takes_its_grandchildren_too() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 60 & echo $!; wait"]);
        own_group(&mut command).stdout(std::process::Stdio::piped());
        let mut child = command.spawn().expect("spawn");
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().expect("stdout")),
            &mut line,
        )
        .expect("read");
        let grandchild = Pid::from_raw(line.trim().parse().expect("pid"));
        kill_group(&mut child);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(signal::kill(grandchild, None).is_err(), "still running");
    }
}
