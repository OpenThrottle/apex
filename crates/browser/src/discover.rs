//! Finding an installed Chromium-family browser.

use std::path::{Path, PathBuf};

use crate::host::Finder;

/// An installed browser: a name to show and the executable to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    pub name: String,
    pub path: PathBuf,
}

/// The platform whose install locations are searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
}

impl Os {
    /// The platform this build runs on.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// What the search needs from the machine, passed in so it is testable.
#[derive(Clone, Debug)]
pub struct Environment {
    pub os: Os,
    pub home: Option<PathBuf>,
    /// The folders of `PATH`.
    pub path: Vec<PathBuf>,
    /// Windows: the values of `ProgramFiles`, `ProgramFiles(x86)` and `LocalAppData`.
    pub program_dirs: Vec<PathBuf>,
}

impl Environment {
    /// This machine's.
    #[must_use]
    pub fn current() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Self {
            os: Os::current(),
            home: var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }),
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            program_dirs: ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"]
                .into_iter()
                .filter_map(var)
                .collect(),
        }
    }
}

/// macOS apps, in preference order: the name shown, and the app bundle's name (also its executable).
const MAC_APPS: [(&str, &str); 5] = [
    ("Google Chrome", "Google Chrome"),
    ("Chromium", "Chromium"),
    ("Google Chrome Canary", "Google Chrome Canary"),
    ("Microsoft Edge", "Microsoft Edge"),
    ("Brave", "Brave Browser"),
];

/// Linux executables on `PATH`, in preference order.
const LINUX_BINARIES: [(&str, &str); 6] = [
    ("Google Chrome", "google-chrome"),
    ("Google Chrome", "google-chrome-stable"),
    ("Chromium", "chromium"),
    ("Chromium", "chromium-browser"),
    ("Microsoft Edge", "microsoft-edge"),
    ("Brave", "brave-browser"),
];

/// Windows executables under a Program Files folder, in preference order.
const WINDOWS_EXES: [(&str, &str); 4] = [
    ("Google Chrome", "Google/Chrome/Application/chrome.exe"),
    ("Chromium", "Chromium/Application/chrome.exe"),
    ("Microsoft Edge", "Microsoft/Edge/Application/msedge.exe"),
    ("Brave", "BraveSoftware/Brave-Browser/Application/brave.exe"),
];

/// Where a browser may be, in preference order. Nothing is checked on disk.
#[must_use]
pub fn candidates(env: &Environment) -> Vec<Browser> {
    let mut out = Vec::new();
    let mut push = |name: &str, path: PathBuf| {
        out.push(Browser {
            name: name.to_owned(),
            path,
        });
    };
    match env.os {
        Os::MacOs => {
            let mut roots = vec![PathBuf::from("/Applications")];
            if let Some(home) = &env.home {
                roots.push(home.join("Applications"));
            }
            for (name, app) in MAC_APPS {
                for root in &roots {
                    push(
                        name,
                        root.join(format!("{app}.app/Contents/MacOS")).join(app),
                    );
                }
            }
        }
        Os::Linux => {
            for (name, binary) in LINUX_BINARIES {
                for dir in &env.path {
                    push(name, dir.join(binary));
                }
            }
        }
        Os::Windows => {
            for (name, exe) in WINDOWS_EXES {
                for dir in &env.program_dirs {
                    push(name, dir.join(exe));
                }
            }
        }
    }
    out
}

/// Finds browsers on this machine's disk.
#[derive(Clone, Debug)]
pub struct SystemFinder {
    env: Environment,
}

impl SystemFinder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_environment(Environment::current())
    }

    #[must_use]
    pub const fn with_environment(env: Environment) -> Self {
        Self { env }
    }
}

impl Default for SystemFinder {
    fn default() -> Self {
        Self::new()
    }
}

impl Finder for SystemFinder {
    fn find(&self) -> Option<Browser> {
        candidates(&self.env)
            .into_iter()
            .find(|browser| is_file(&browser.path))
    }
}

fn is_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(os: Os) -> Environment {
        Environment {
            os,
            home: Some(PathBuf::from("/home/u")),
            path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/opt/bin")],
            program_dirs: vec![PathBuf::from("C:/Program Files")],
        }
    }

    #[test]
    fn macos_looks_in_both_applications_folders_chrome_first() {
        let found = candidates(&env(Os::MacOs));
        assert_eq!(found[0].name, "Google Chrome");
        assert_eq!(
            found[0].path,
            Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        );
        assert_eq!(
            found[1].path,
            Path::new("/home/u/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        );
        assert!(found.iter().any(|b| {
            b.name == "Brave"
                && b.path
                    .ends_with("Brave Browser.app/Contents/MacOS/Brave Browser")
        }));
    }

    #[test]
    fn linux_searches_every_path_folder() {
        let found = candidates(&env(Os::Linux));
        assert_eq!(found[0].path, Path::new("/usr/bin/google-chrome"));
        assert_eq!(found[1].path, Path::new("/opt/bin/google-chrome"));
        assert!(
            found
                .iter()
                .any(|b| b.path == Path::new("/opt/bin/brave-browser"))
        );
    }

    #[test]
    fn windows_searches_the_program_folders() {
        let found = candidates(&env(Os::Windows));
        assert_eq!(
            found[0].path,
            Path::new("C:/Program Files/Google/Chrome/Application/chrome.exe")
        );
    }

    #[test]
    fn a_machine_with_no_browser_finds_none() {
        let dir = tempfile::tempdir().expect("temp dir");
        let finder = SystemFinder::with_environment(Environment {
            os: Os::Linux,
            home: None,
            path: vec![dir.path().to_path_buf()],
            program_dirs: Vec::new(),
        });
        assert_eq!(finder.find(), None);
    }

    #[test]
    fn the_first_installed_candidate_is_found() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("chromium"), "").expect("write");
        let finder = SystemFinder::with_environment(Environment {
            os: Os::Linux,
            home: None,
            path: vec![dir.path().to_path_buf()],
            program_dirs: Vec::new(),
        });
        let found = finder.find().expect("a browser");
        assert_eq!(found.name, "Chromium");
        assert_eq!(found.path, dir.path().join("chromium"));
    }
}
