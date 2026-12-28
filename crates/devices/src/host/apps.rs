//! Installing an app on a device and opening one, for the agents that build it (docs/devices.md).

use std::path::Path;
use std::time::Duration;

use super::controls::Reach;
use super::{CHANGE_LIMIT, DeviceHost, Error};
use crate::controls::id as app_id;
use crate::device::{DeviceKind, HostDeviceId};
use crate::run::Invocation;

/// Copying a large app to a phone over Wi-Fi takes a while.
const INSTALL_LIMIT: Duration = Duration::from_secs(300);

/// The path as the platform's tool takes it, or why it is no app for this kind of device.
fn package(path: &Path, kind: DeviceKind) -> Result<String, String> {
    let ends = |with: &str| {
        path.extension()
            .is_some_and(|found| found.eq_ignore_ascii_case(with))
    };
    let shown = path.display();
    if !path.is_absolute() {
        return Err(format!("{shown} is not an absolute path"));
    }
    let (wanted, there) = if kind == DeviceKind::IosSimulator {
        ("a simulator takes an .app folder", path.is_dir())
    } else {
        ("an Android device takes an .apk file", path.is_file())
    };
    if !ends(if kind == DeviceKind::IosSimulator {
        "app"
    } else {
        "apk"
    }) {
        return Err(format!("{shown} cannot be installed: {wanted}"));
    }
    if !there {
        return Err(format!("there is no app at {shown}: {wanted}"));
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{shown} is not a path in UTF-8"))
}

/// Opens an app as its icon does. The activity behind the icon is asked for first: `monkey`, which does
/// both, also changes how the screen turns.
fn launch_script(app: &str) -> String {
    format!(
        "a=$(cmd package resolve-activity --brief -a android.intent.action.MAIN \
         -c android.intent.category.LAUNCHER {app} | tail -n 1); \
         case \"$a\" in */*) am start -n \"$a\" 2>&1;; \
         *) echo \"{app} is not installed, or has nothing to open\"; exit 1;; esac"
    )
}

impl DeviceHost {
    /// Install the app at `path`, over the version that is there: a simulator takes an `.app` folder,
    /// an Android device an `.apk`. Its data is kept.
    pub async fn install(&self, id: &HostDeviceId, path: &Path) -> Result<(), Error> {
        let (device, reach) = self.reach(id).await?;
        let path = package(path, device.kind).map_err(Error::Refused)?;
        let app = self.runner.share(&path).await;
        let app = app.map_err(|err| Error::Install(device.name.clone(), err.to_string()))?;
        let path = &app.path;
        let done = match reach {
            Reach::Simulator { tools, udid } => {
                self.simctl(&tools, &["install", &udid, path], INSTALL_LIMIT)
                    .await?
            }
            Reach::Android { adb, serial } => {
                let install = Invocation::new(&adb, &["-s", &serial, "install", "-r", path]);
                self.checked(&install, INSTALL_LIMIT).await.map(|_| ())
            }
        };
        done.map_err(|said| Error::Install(device.name, said))
    }

    /// Open an installed app by its bundle id or package name, or bring it to the front.
    pub async fn launch(&self, id: &HostDeviceId, app: &str) -> Result<(), Error> {
        let app = app_id(app)?;
        let (device, reach) = self.reach(id).await?;
        let done = match reach {
            Reach::Simulator { tools, udid } => {
                self.simctl(&tools, &["launch", &udid, app], CHANGE_LIMIT)
                    .await?
            }
            Reach::Android { adb, serial } => {
                let launch = Reach::shell(&adb, &serial, &launch_script(app));
                match self.checked(&launch, CHANGE_LIMIT).await {
                    // `am` reports some failures with a success status.
                    Ok(said) if said.contains("Error") => Err(said.trim().to_owned()),
                    other => other.map(|_| ()),
                }
            }
        };
        done.map_err(|said| Error::Launch(app.to_owned(), device.name, said))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::tests::{IPHONE_17, SIMULATORS, avd, emulator_connects, machine, simulator};

    const APP: &str = "com.example.app";

    #[tokio::test]
    async fn an_app_is_installed_with_the_platforms_tool() {
        let folder = tempfile::tempdir().expect("a folder");
        let (app, apk) = (folder.path().join("My.app"), folder.path().join("my.apk"));
        std::fs::create_dir(&app).expect("a bundle");
        std::fs::write(&apk, b"PK").expect("a package");
        let (runner, host) = machine();
        runner.answer("xcrun simctl", true, "");
        runner.answer("xcrun simctl list -j devices", true, SIMULATORS);
        emulator_connects(&runner, true);
        runner.answer("adb -s emulator-5554 install", true, "Success\n");

        let iphone = simulator(IPHONE_17);
        host.install(&iphone, &app).await.expect("installs");
        host.install(&avd(), &apk).await.expect("installs");
        let ran = runner.changes();
        assert_eq!(
            ran,
            [
                format!("xcrun simctl install {IPHONE_17} {}", app.display()),
                format!("adb -s emulator-5554 install -r {}", apk.display()),
            ]
        );

        for (id, path) in [
            (&iphone, apk.as_path()),
            (&avd(), app.as_path()),
            (&iphone, Path::new("My.app")),
            (&iphone, Path::new("/nowhere/My.app")),
        ] {
            let err = host.install(id, path).await;
            assert!(matches!(err, Err(Error::Refused(_))), "{path:?}: {err:?}");
        }
        assert_eq!(runner.changes().len(), ran.len(), "nothing more was run");
    }

    #[tokio::test]
    async fn an_app_is_opened_by_its_id() {
        let (runner, host) = machine();
        runner.answer("xcrun simctl", true, "com.example.app: 41\n");
        runner.answer("xcrun simctl list -j devices", true, SIMULATORS);
        emulator_connects(&runner, true);
        let iphone = simulator(IPHONE_17);
        host.launch(&iphone, APP).await.expect("opens");
        assert_eq!(
            runner.changes(),
            [format!("xcrun simctl launch {IPHONE_17} {APP}")]
        );

        let start = "adb -s emulator-5554 shell a=$(cmd package resolve-activity";
        runner.answer(
            start,
            true,
            "Starting: Intent { cmp=com.example.app/.Main }\n",
        );
        host.launch(&avd(), APP).await.expect("opens");
        runner.answer(start, true, "Error: Activity class does not exist.\n");
        let err = host.launch(&avd(), APP).await.expect_err("is not there");
        assert!(err.to_string().contains("does not exist"), "{err}");

        let ran = runner.changes().len();
        for app in ["", "-x", "a;reboot", "a b", "$(reboot)"] {
            let err = host.launch(&avd(), app).await;
            assert!(matches!(err, Err(Error::Refused(_))), "{app:?}: {err:?}");
        }
        assert_eq!(runner.changes().len(), ran, "nothing more was run");
    }
}
