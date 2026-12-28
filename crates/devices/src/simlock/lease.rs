//! The platform tools on the machine of a leased device, through the gateway. The commands are those for a
//! device of this machine (`simctl.rs`, `android.rs`): `simctl` and `adb` run in the lease's own folder
//! there, so a file for them is named by its name alone.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::gateway::{Fault, Gateway, Lease};
use super::screen;
use crate::run::{BoxFuture, Connection, Invocation, Output, Runner, Started, ToolFile};

pub(super) struct LeaseRunner {
    gateway: Gateway,
    lease: Lease,
    files: AtomicU64,
}

/// A file in the lease's folder, removed when it is dropped.
struct Uploaded {
    gateway: Gateway,
    lease: String,
    name: String,
}

impl Drop for Uploaded {
    fn drop(&mut self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (gateway, lease) = (self.gateway.clone(), std::mem::take(&mut self.lease));
        let name = std::mem::take(&mut self.name);
        // The folder goes with the lease, so one that stays behind is no harm.
        runtime.spawn(async move { gateway.delete(&lease, &name).await });
    }
}

impl LeaseRunner {
    pub(super) fn new(gateway: Gateway, lease: Lease) -> Self {
        Self {
            gateway,
            lease,
            files: AtomicU64::default(),
        }
    }

    /// A name of its own for a file, as Simlock allows them: the end of `name` in plain letters.
    fn name(&self, name: &str) -> String {
        let number = self.files.fetch_add(1, Ordering::Relaxed);
        let plain = name.chars().map(|c| match c {
            '.' | '-' | '_' => c,
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        });
        let plain: String = plain.collect();
        format!("ot{number}-{}", &plain[plain.len().saturating_sub(100)..])
    }

    fn uploaded(&self, name: String) -> ToolFile {
        ToolFile {
            path: name.clone(),
            _keep: Some(Box::new(Uploaded {
                gateway: self.gateway.clone(),
                lease: self.lease.id.clone(),
                name,
            })),
        }
    }
}

/// The tool Simlock knows and what it is told: it names the device itself.
fn tool(invocation: &Invocation) -> Option<(&'static str, &[String])> {
    let program = invocation.program.file_name()?.to_str()?;
    match (program, invocation.args.as_slice()) {
        ("xcrun", [simctl, rest @ ..]) if simctl == "simctl" => Some(("simctl", rest)),
        ("adb", [flag, _, rest @ ..]) if flag == "-s" => Some(("adb", rest)),
        _ => None,
    }
}

impl Runner for LeaseRunner {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        Box::pin(async move {
            let (tool, args) = tool(invocation)
                .ok_or_else(|| std::io::Error::other("a pool runs simctl and adb only"))?;
            let ran = self.gateway.exec(&self.lease.id, tool, args, None, limit);
            Ok(ran.await?)
        })
    }

    fn start(&self, _: &Invocation) -> std::io::Result<Box<dyn Started>> {
        Err(std::io::Error::other("a pool starts its devices itself"))
    }

    /// The device's screen and input, whatever is asked for: nothing else is connected to.
    fn connect(&self, _: &Invocation) -> std::io::Result<Connection> {
        Ok(screen::connect(self.gateway.clone(), self.lease.clone()))
    }

    fn file<'a>(
        &'a self,
        name: &'a str,
        contents: &'a [u8],
    ) -> BoxFuture<'a, std::io::Result<ToolFile>> {
        Box::pin(async move {
            let name = self.name(name);
            // One that is empty is for a tool to write.
            if !contents.is_empty() {
                let put = self.gateway.put(&self.lease.id, &name, contents.to_vec());
                put.await?;
            }
            Ok(self.uploaded(name))
        })
    }

    fn read<'a>(&'a self, file: &'a ToolFile) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async move { Ok(self.gateway.fetch(&self.lease.id, &file.path).await?) })
    }

    fn share<'a>(&'a self, path: &'a str) -> BoxFuture<'a, std::io::Result<ToolFile>> {
        Box::pin(async move {
            let path = Path::new(path);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = self.name(&name);
            let folder = path.is_dir();
            let from = path.to_path_buf();
            let read = move || {
                if folder {
                    tar_of(&from)
                } else {
                    std::fs::read(from)
                }
            };
            let bytes = tokio::task::spawn_blocking(read).await;
            let bytes = bytes.map_err(std::io::Error::other)??;
            let (gateway, lease) = (&self.gateway, &self.lease.id);
            let put: Result<(), Fault> = if folder {
                gateway.put_folder(lease, &name, bytes).await
            } else {
                gateway.put(lease, &name, bytes).await
            };
            put?;
            Ok(self.uploaded(name))
        })
    }
}

/// What is in `folder`, with links as they are.
fn tar_of(folder: &Path) -> std::io::Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    tar.append_dir_all("", folder)?;
    tar.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_goes_without_the_machine_it_was_made_for() {
        let args = |args: &[&str]| args.iter().map(ToString::to_string).collect::<Vec<_>>();
        let simctl = Invocation::new(Path::new("/usr/bin/xcrun"), &["simctl", "ui", "U", "x"]);
        assert_eq!(tool(&simctl), Some(("simctl", &*args(&["ui", "U", "x"]))));
        let adb = Invocation::new(Path::new("adb"), &["-s", "emulator-5554", "shell", "ls"]);
        assert_eq!(tool(&adb), Some(("adb", &*args(&["shell", "ls"]))));
        assert_eq!(tool(&Invocation::new(Path::new("/bin/sh"), &["-c"])), None);
    }

    #[test]
    fn an_app_is_packed_without_its_own_folder() {
        let folder = tempfile::tempdir().expect("a folder");
        let app = folder.path().join("My.app");
        std::fs::create_dir_all(app.join("Assets")).expect("a bundle");
        std::fs::write(app.join("Info.plist"), "plist").expect("is written");
        std::fs::write(app.join("Assets/a.png"), "png").expect("is written");
        let tar = tar_of(&app).expect("packs");
        let mut tar = tar::Archive::new(&*tar);
        let mut paths: Vec<String> = tar
            .entries()
            .expect("entries")
            .map(|entry| {
                let entry = entry.expect("an entry");
                entry.path().expect("a path").display().to_string()
            })
            .collect();
        paths.sort();
        assert!(
            paths.iter().all(|path| !path.contains("My.app")),
            "{paths:?}"
        );
        assert!(paths.contains(&"Assets/a.png".to_owned()), "{paths:?}");
        assert!(paths.contains(&"Info.plist".to_owned()), "{paths:?}");
    }
}
