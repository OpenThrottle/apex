//! Trees of real processes: this test program, run again as each of them ([`role`]).

use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::Tree;

const ROLE: &str = "OT_TEST_ROLE";
const FOLDER: &str = "OT_TEST_FOLDER";
const PATIENCE: Duration = Duration::from_secs(60);

fn as_role(role: &str, folder: &Path) -> io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "process::tree_tests::role", "--nocapture"])
        .env(ROLE, role)
        .env(FOLDER, folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn sleep() {
    std::thread::sleep(PATIENCE);
}

/// Does nothing as a test. As a process of the tests below: `leaf` writes its id down and sleeps,
/// `middle` starts a leaf (as an agent does a tool), `quitter` starts one and ends, and `owner`
/// starts a middle as `otd` does an agent.
#[test]
fn role() -> io::Result<()> {
    let (Ok(role), Some(folder)) = (std::env::var(ROLE), std::env::var_os(FOLDER)) else {
        return Ok(());
    };
    let folder = Path::new(&folder);
    match role.as_str() {
        "leaf" => {
            let partial = folder.join("partial");
            std::fs::write(&partial, std::process::id().to_string())?;
            std::fs::rename(partial, folder.join("leaf"))?;
            sleep();
        }
        "middle" => {
            as_role("leaf", folder)?.spawn()?;
            sleep();
        }
        "quitter" => {
            as_role("leaf", folder)?.spawn()?;
        }
        "owner" => {
            let _tree = start("middle", folder)?;
            sleep();
        }
        // Its child is in no tree of its own: a plain `git`, or one started a moment ago.
        "contained" => {
            super::contain()?;
            as_role("leaf", folder)?.spawn()?;
            sleep();
        }
        "launcher" => {
            super::contain()?;
            super::spawn_detached(&mut as_role("leaf", folder)?)?;
            sleep();
        }
        other => return Err(io::Error::other(other.to_owned())),
    }
    Ok(())
}

fn start(role: &str, folder: &Path) -> io::Result<(Child, Tree)> {
    let mut command = as_role(role, folder)?;
    Tree::prepare(&mut command);
    let child = command.spawn()?;
    let tree = Tree::adopt(Some(child.id()))?;
    Ok((child, tree))
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) -> io::Result<()> {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        if Instant::now() > deadline {
            return Err(io::Error::other(format!("still not: {what}")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The last process of the chain, watched from when it runs.
struct Leaf {
    #[cfg(windows)]
    process: super::Watched,
    #[cfg(unix)]
    pid: i32,
}

impl Leaf {
    fn started(folder: &Path) -> io::Result<Self> {
        let file = folder.join("leaf");
        wait_until("the leaf runs", || file.exists())?;
        let pid = std::fs::read_to_string(&file)?;
        #[cfg(windows)]
        {
            let pid = pid.parse().map_err(io::Error::other)?;
            let process = super::Watched::new(pid);
            let process = process.ok_or_else(|| io::Error::other("the leaf is gone"))?;
            Ok(Self { process })
        }
        #[cfg(unix)]
        {
            let pid = pid.parse().map_err(io::Error::other)?;
            Ok(Self { pid })
        }
    }

    fn is_running(&self) -> bool {
        #[cfg(windows)]
        return self.process.is_running();
        #[cfg(unix)]
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(self.pid), None).is_ok()
    }

    fn ends(&self) -> io::Result<()> {
        wait_until("the leaf ended", || !self.is_running())
    }
}

#[test]
fn a_tree_is_killed_whole() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (mut child, tree) = start("middle", folder.path())?;
    let leaf = Leaf::started(folder.path())?;
    assert!(tree.is_alive() && leaf.is_running());
    tree.kill();
    child.wait()?;
    leaf.ends()?;
    wait_until("nothing is left", || !tree.is_alive())
}

#[test]
fn what_a_process_left_behind_is_still_of_its_tree() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (mut child, tree) = start("quitter", folder.path())?;
    let leaf = Leaf::started(folder.path())?;
    child.wait()?;
    assert!(tree.is_alive() && leaf.is_running());
    tree.kill();
    leaf.ends()
}

#[test]
fn a_guard_kills_the_tree_unless_it_ended() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (mut child, tree) = start("middle", folder.path())?;
    let leaf = Leaf::started(folder.path())?;
    drop(tree.kill_on_drop());
    child.wait()?;
    leaf.ends()
}

#[test]
fn a_tree_let_go_runs_on() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (mut child, tree) = start("middle", folder.path())?;
    let leaf = Leaf::started(folder.path())?;
    tree.let_go();
    std::thread::sleep(Duration::from_millis(300));
    assert!(child.try_wait()?.is_none() && leaf.is_running());
    #[cfg(windows)]
    super::kill_with_children(child.id());
    #[cfg(unix)]
    super::group::kill(child.id());
    child.wait()?;
    leaf.ends()
}

/// A crash of `otd`, or Task Manager's End task: nothing gets to clean up.
#[cfg(windows)]
#[test]
fn killing_the_owner_ends_the_tree() -> io::Result<()> {
    for role in ["owner", "contained"] {
        let folder = tempfile::tempdir()?;
        let mut owner = as_role(role, folder.path())?.spawn()?;
        let leaf = Leaf::started(folder.path())?;
        owner.kill()?;
        owner.wait()?;
        leaf.ends()?;
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn what_was_detached_outlives_its_owner() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let mut owner = as_role("launcher", folder.path())?.spawn()?;
    let leaf = Leaf::started(folder.path())?;
    owner.kill()?;
    owner.wait()?;
    std::thread::sleep(Duration::from_millis(500));
    let outlived = leaf.is_running();
    let pid = std::fs::read_to_string(folder.path().join("leaf"))?;
    super::kill_with_children(pid.parse().map_err(io::Error::other)?);
    assert!(outlived);
    Ok(())
}
