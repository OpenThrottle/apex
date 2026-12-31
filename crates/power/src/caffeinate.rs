//! macOS's own `caffeinate`, run as a child that watches this process.

use std::process::{Child, Command, Stdio};

use crate::{DisplayHold, PowerError};

/// By absolute path, so `PATH` cannot put another program in its place.
pub(crate) const CAFFEINATE: &str = "/usr/bin/caffeinate";

/// A running `caffeinate -di -w <this process>`; killed and reaped on drop.
pub(crate) struct Caffeinate(Child);

impl Caffeinate {
    /// Start `program` (always [`CAFFEINATE`] outside tests).
    pub(crate) fn start(program: &str) -> Result<Self, PowerError> {
        Command::new(program)
            .arg("-di")
            .arg("-w")
            .arg(std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
            .map_err(|err| PowerError::Failed(format!("could not start {program}: {err}")))
    }
}

impl DisplayHold for Caffeinate {
    fn is_alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Caffeinate {
    fn drop(&mut self) {
        // Both are harmless when it already ended: `Child` remembers a status it has collected.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{MacPower, Power as _};

    /// What `ps` shows for `pid`: empty once it is gone, while a zombie still has a line.
    fn ps(pid: u32) -> String {
        let output = Command::new("/bin/ps")
            .args(["-o", "stat=,command=", "-p", &pid.to_string()])
            .output()
            .expect("run ps");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn it_watches_this_process_and_is_reaped_on_drop() {
        let mut hold = Caffeinate::start(CAFFEINATE).expect("start caffeinate");
        let pid = hold.0.id();
        assert!(hold.is_alive());
        let shown = ps(pid);
        let expected = format!("/usr/bin/caffeinate -di -w {}", std::process::id());
        assert!(shown.ends_with(&expected), "{shown}");
        drop(hold);
        assert_eq!(ps(pid), "", "neither running nor a zombie");
    }

    #[test]
    fn it_reports_a_child_that_ended_on_its_own() {
        let mut hold = Caffeinate::start(CAFFEINATE).expect("start caffeinate");
        let pid = hold.0.id();
        let killed = Command::new("/bin/kill")
            .arg(pid.to_string())
            .status()
            .expect("run kill");
        assert!(killed.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        while hold.is_alive() {
            assert!(Instant::now() < deadline, "still alive after the kill");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!hold.is_alive(), "and it stays ended");
    }

    #[test]
    fn a_failed_start_says_why() {
        let Err(PowerError::Failed(message)) = Caffeinate::start("/nonexistent/caffeinate") else {
            panic!("a missing program must fail");
        };
        assert!(message.contains("/nonexistent/caffeinate"), "{message}");
        assert!(message.contains("No such file"), "{message}");
    }

    #[test]
    fn the_macs_power_holds_the_display() {
        let mut hold = MacPower.keep_display_awake().expect("start caffeinate");
        assert!(hold.is_alive());
    }
}
