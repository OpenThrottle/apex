//! Finding source browsers and their profiles. Only their own folders are looked in, and only
//! their profile lists are read.

use std::path::{Path, PathBuf};

use crate::{Family, SourceBrowser, SourceProfile};

/// The platform whose folders are searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
    Windows,
}

impl Platform {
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

/// What discovery needs from the machine, passed in so it is testable.
#[derive(Clone, Debug)]
pub struct Environment {
    pub platform: Platform,
    pub home: Option<PathBuf>,
    /// Windows: `%APPDATA%` (Roaming), where Firefox keeps its profiles.
    pub app_data: Option<PathBuf>,
    /// Windows: `%LOCALAPPDATA%`, where the Chromium family keeps theirs.
    pub local_app_data: Option<PathBuf>,
}

impl Environment {
    /// This machine's.
    #[must_use]
    pub fn current() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Self {
            platform: Platform::current(),
            home: var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }),
            app_data: var("APPDATA"),
            local_app_data: var("LOCALAPPDATA"),
        }
    }
}

/// Every source profile `env` has, in [`SourceBrowser::ALL`] order.
pub(crate) fn discover(env: &Environment) -> Vec<SourceProfile> {
    let mut out = Vec::new();
    for browser in SourceBrowser::ALL {
        match browser.family() {
            Family::Chromium => {
                for root in chromium_roots(env, browser) {
                    out.extend(chromium_profiles(browser, &root));
                }
            }
            Family::Firefox => {
                if let Some(root) = firefox_root(env, browser) {
                    out.extend(firefox_profiles(browser, &root));
                }
            }
            Family::Safari => out.extend(safari_profile(env)),
        }
    }
    out
}

/// A Chromium-family browser's user data folders on `env`'s platform.
fn chromium_roots(env: &Environment, browser: SourceBrowser) -> Vec<PathBuf> {
    match env.platform {
        Platform::MacOs => {
            let Some(home) = &env.home else {
                return Vec::new();
            };
            let support = home.join("Library/Application Support");
            let dir = match browser {
                SourceBrowser::Chrome => "Google/Chrome",
                SourceBrowser::Chromium => "Chromium",
                SourceBrowser::Edge => "Microsoft Edge",
                SourceBrowser::Brave => "BraveSoftware/Brave-Browser",
                SourceBrowser::Arc => "Arc/User Data",
                SourceBrowser::Helium => "net.imput.helium",
                _ => return Vec::new(),
            };
            vec![support.join(dir)]
        }
        Platform::Linux => {
            let Some(home) = &env.home else {
                return Vec::new();
            };
            let config = home.join(".config");
            let dir = match browser {
                SourceBrowser::Chrome => "google-chrome",
                SourceBrowser::Chromium => "chromium",
                SourceBrowser::Edge => "microsoft-edge",
                SourceBrowser::Brave => "BraveSoftware/Brave-Browser",
                SourceBrowser::Helium => "net.imput.helium",
                _ => return Vec::new(),
            };
            vec![config.join(dir)]
        }
        Platform::Windows => {
            let Some(local) = &env.local_app_data else {
                return Vec::new();
            };
            let dir = match browser {
                SourceBrowser::Chrome => "Google/Chrome/User Data",
                SourceBrowser::Chromium => "Chromium/User Data",
                SourceBrowser::Edge => "Microsoft/Edge/User Data",
                SourceBrowser::Brave => "BraveSoftware/Brave-Browser/User Data",
                SourceBrowser::Helium => "imput/Helium/User Data",
                // Arc is a packaged app: its folder name carries the publisher's hash.
                SourceBrowser::Arc => {
                    let Ok(entries) = std::fs::read_dir(local.join("Packages")) else {
                        return Vec::new();
                    };
                    return entries
                        .filter_map(Result::ok)
                        .filter(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with("TheBrowserCompany.Arc_")
                        })
                        .map(|entry| entry.path().join("LocalCache/Local/Arc/User Data"))
                        .collect();
                }
                _ => return Vec::new(),
            };
            vec![local.join(dir)]
        }
    }
}

/// A Chromium profile's cookie store: `Network/Cookies` since Chrome 96, `Cookies` before.
fn chromium_store(profile_dir: &Path) -> Option<PathBuf> {
    [
        profile_dir.join("Network/Cookies"),
        profile_dir.join("Cookies"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

/// The profiles under a Chromium user data folder that have a cookie store, named as `Local State`
/// names them, `Default` first.
fn chromium_profiles(browser: SourceBrowser, root: &Path) -> Vec<SourceProfile> {
    let names = std::fs::read(root.join("Local State"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|state| state.pointer("/profile/info_cache").cloned())
        .and_then(|cache| cache.as_object().cloned())
        .map(|cache| {
            cache
                .into_iter()
                .map(|(dir, info)| {
                    let name = info
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map_or_else(|| dir.clone(), str::to_owned);
                    (dir, name)
                })
                .collect::<Vec<_>>()
        });
    // Without a readable `Local State`, the profile folders by their usual names.
    let names = names.unwrap_or_else(|| {
        std::fs::read_dir(root)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|dir| dir == "Default" || dir.starts_with("Profile "))
                    .map(|dir| (dir.clone(), dir))
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut out: Vec<SourceProfile> = names
        .into_iter()
        .filter(|(dir, _)| !dir.contains(['/', '\\']) && dir != ".." && dir != ".")
        .filter_map(|(dir, name)| {
            let store = chromium_store(&root.join(&dir))?;
            Some(SourceProfile {
                browser,
                id: dir,
                name,
                store,
                user_data: root.to_path_buf(),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.id != "Default", natural(&a.id)).cmp(&(b.id != "Default", natural(&b.id)))
    });
    out
}

/// A sort key that puts `Profile 2` before `Profile 10`.
fn natural(id: &str) -> (String, u64) {
    let digits = id.len() - id.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (stem, number) = id.split_at(id.len() - digits);
    (stem.to_owned(), number.parse().unwrap_or(0))
}

/// The folder holding a Firefox-family browser's `profiles.ini`.
fn firefox_root(env: &Environment, browser: SourceBrowser) -> Option<PathBuf> {
    match env.platform {
        Platform::MacOs => {
            let support = env.home.as_ref()?.join("Library/Application Support");
            match browser {
                SourceBrowser::Firefox => Some(support.join("Firefox")),
                SourceBrowser::Zen => Some(support.join("zen")),
                _ => None,
            }
        }
        Platform::Linux => {
            let home = env.home.as_ref()?;
            match browser {
                SourceBrowser::Firefox => Some(home.join(".mozilla/firefox")),
                SourceBrowser::Zen => Some(home.join(".zen")),
                _ => None,
            }
        }
        Platform::Windows => {
            let roaming = env.app_data.as_ref()?;
            match browser {
                SourceBrowser::Firefox => Some(roaming.join("Mozilla/Firefox")),
                SourceBrowser::Zen => Some(roaming.join("zen")),
                _ => None,
            }
        }
    }
}

/// The profiles `profiles.ini` lists that have a `cookies.sqlite`, in its order.
fn firefox_profiles(browser: SourceBrowser, root: &Path) -> Vec<SourceProfile> {
    let Ok(ini) = std::fs::read_to_string(root.join("profiles.ini")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for section in ini_sections(&ini) {
        if !section.name.starts_with("Profile") {
            continue;
        }
        let Some(path) = section.get("Path") else {
            continue;
        };
        let dir = if section.get("IsRelative") == Some("0") {
            PathBuf::from(path)
        } else {
            root.join(path)
        };
        let store = dir.join("cookies.sqlite");
        if !store.is_file() {
            continue;
        }
        let id = dir.file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let name = section.get("Name").unwrap_or(&id).to_owned();
        out.push(SourceProfile {
            browser,
            id,
            name,
            store,
            user_data: dir,
        });
    }
    out
}

struct Section<'a> {
    name: &'a str,
    entries: Vec<(&'a str, &'a str)>,
}

impl<'a> Section<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.entries
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    }
}

fn ini_sections(ini: &str) -> Vec<Section<'_>> {
    let mut out: Vec<Section<'_>> = Vec::new();
    for line in ini.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push(Section {
                name,
                entries: Vec::new(),
            });
        } else if let (Some(section), Some((key, value))) = (out.last_mut(), line.split_once('=')) {
            section.entries.push((key.trim(), value.trim()));
        }
    }
    out
}

/// Safari's one cookie store, macOS only. It is listed even when it cannot be seen (without Full
/// Disk Access its folder hides it), so reading it can say what to grant.
fn safari_profile(env: &Environment) -> Option<SourceProfile> {
    if env.platform != Platform::MacOs {
        return None;
    }
    let home = env.home.as_ref()?;
    let container = home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies");
    let legacy = home.join("Library/Cookies/Cookies.binarycookies");
    let store = if !container.join("Cookies.binarycookies").exists() && legacy.is_file() {
        legacy
    } else {
        container.join("Cookies.binarycookies")
    };
    Some(SourceProfile {
        browser: SourceBrowser::Safari,
        id: "Safari".to_owned(),
        name: "Safari".to_owned(),
        user_data: store.parent().map(Path::to_path_buf).unwrap_or_default(),
        store,
    })
}
