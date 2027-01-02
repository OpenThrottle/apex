//! A path as the file system will see it: `..` and symbolic links resolved.

#[cfg(not(windows))]
use std::path::Component;
use std::path::{Path, PathBuf};

/// How many symbolic links one path may pass through before it is left as it is, as a loop.
#[cfg(not(windows))]
const MAX_LINKS: usize = 40;

/// `path` made absolute against `cwd`, with `.` and `..` taken away and every symbolic link on it
/// followed, one component at a time, so `link/..` means the link target's parent as it does to
/// the kernel. Components that do not exist yet are kept as written; nothing is created.
///
/// Windows compares names without regard to case and takes `..` away before it follows a link, so
/// there the result is in lower case and as the system itself names the deepest folder that exists.
pub(crate) fn resolve(path: &Path, cwd: &Path) -> PathBuf {
    #[cfg(windows)]
    return windows::resolve(path, cwd);
    #[cfg(not(windows))]
    unix_resolve(path, cwd)
}

#[cfg(windows)]
mod windows {
    use std::path::{Component, Path, PathBuf, Prefix};

    pub(super) fn resolve(path: &Path, cwd: &Path) -> PathBuf {
        let joined = plain(&cwd.join(path));
        let whole = joined
            .ancestors()
            .find_map(|dir| {
                let real = plain(&std::fs::canonicalize(dir).ok()?);
                Some(match joined.strip_prefix(dir) {
                    Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                    _ => real,
                })
            })
            .unwrap_or(joined);
        PathBuf::from(whole.to_string_lossy().to_lowercase())
    }

    /// `path` without `.`, `..` and the `\\?\` the system puts in front of a drive or share.
    fn plain(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::VerbatimDisk(disk) | Prefix::Disk(disk) => {
                        out.push(format!("{}:", char::from(disk)));
                    }
                    Prefix::VerbatimUNC(server, share) => {
                        let (server, share) = (server.to_string_lossy(), share.to_string_lossy());
                        out.push(format!(r"\\{server}\{share}"));
                    }
                    _ => out.push(component),
                },
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                Component::RootDir | Component::Normal(_) => out.push(component),
            }
        }
        out
    }
}

#[cfg(not(windows))]
fn unix_resolve(path: &Path, cwd: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut links = 0;
    walk(&joined, PathBuf::from("/"), &mut links)
}

#[cfg(not(windows))]
fn walk(path: &Path, mut out: PathBuf, links: &mut usize) -> PathBuf {
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out = PathBuf::from(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                let is_link =
                    std::fs::symlink_metadata(&out).is_ok_and(|meta| meta.file_type().is_symlink());
                if is_link && *links < MAX_LINKS {
                    *links += 1;
                    if let Ok(target) = std::fs::read_link(&out) {
                        out.pop();
                        let target = if target.is_absolute() {
                            target
                        } else {
                            out.join(target)
                        };
                        out = walk(&target, PathBuf::from("/"), links);
                    }
                }
            }
        }
    }
    out
}

/// `text` with a leading `~`, `$HOME` or `${HOME}` replaced by `home`; None when it still holds
/// a `$` (another variable, only known at run time).
pub(crate) fn expand(text: &str, home: &Path) -> Option<PathBuf> {
    if cfg!(windows)
        && let Some(path) = msys(text)
    {
        return Some(path);
    }
    let rest = if text == "~" {
        Some("")
    } else if let Some(rest) = text.strip_prefix("~/") {
        Some(rest)
    } else if let Some(rest) = text.strip_prefix("${HOME}") {
        rest.strip_prefix('/').or((rest.is_empty()).then_some(""))
    } else if let Some(rest) = text.strip_prefix("$HOME") {
        rest.strip_prefix('/').or((rest.is_empty()).then_some(""))
    } else {
        None
    };
    match rest {
        Some(rest) if !rest.contains('$') => Some(if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        }),
        Some(_) => None,
        None if text.contains('$') => None,
        None => Some(PathBuf::from(text)),
    }
}

/// The Windows path of one as Git's shell writes it: `C:/x` for `/c/x`, the temp folder for `/tmp`.
fn msys(text: &str) -> Option<PathBuf> {
    let rest = text.strip_prefix('/')?;
    let (first, rest) = rest.split_once('/').unwrap_or((rest, ""));
    if first == "tmp" {
        return Some(std::env::temp_dir().join(rest));
    }
    let drive = first.chars().next().filter(char::is_ascii_alphabetic)?;
    (first.len() == 1).then(|| PathBuf::from(format!("{drive}:/{rest}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_gits_shell_is_a_windows_one() {
        assert_eq!(msys("/c/Users/me"), Some(PathBuf::from("c:/Users/me")));
        assert_eq!(msys("/d"), Some(PathBuf::from("d:/")));
        assert_eq!(msys("/usr/bin"), None);
        assert_eq!(msys("c/x"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_path_is_compared_as_windows_does() {
        assert_eq!(
            resolve(Path::new(r"..\B\.ENV"), Path::new(r"C:\Nowhere-guard\a")),
            PathBuf::from(r"c:\nowhere-guard\b\.env")
        );
        assert_eq!(
            resolve(Path::new("/x/y"), Path::new(r"C:\Nowhere-guard")),
            PathBuf::from(r"c:\x\y")
        );
    }

    #[cfg(unix)]
    #[test]
    fn dot_dot_is_taken_away() {
        assert_eq!(
            resolve(Path::new("a/../../b/./c"), Path::new("/nowhere-guard/x/y")),
            PathBuf::from("/nowhere-guard/x/b/c")
        );
        assert_eq!(
            resolve(Path::new("/../../.."), Path::new("/")),
            PathBuf::from("/")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_followed_before_dot_dot() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = resolve(dir.path(), Path::new("/"));
        std::fs::create_dir_all(root.join("real/inner")).expect("dirs");
        std::os::unix::fs::symlink(root.join("real/inner"), root.join("link")).expect("a link");
        // `link/..` is `real`, not the folder holding the link.
        assert_eq!(
            resolve(Path::new("link/../file"), &root),
            root.join("real/file")
        );
        std::os::unix::fs::symlink("real", root.join("relative")).expect("a link");
        assert_eq!(
            resolve(Path::new("relative/inner/x"), &root),
            root.join("real/inner/x")
        );
    }

    #[test]
    fn home_is_expanded_and_other_variables_are_not() {
        let home = Path::new("/home-guard/me");
        assert_eq!(expand("~", home), Some(home.to_path_buf()));
        assert_eq!(expand("~/.ssh", home), Some(home.join(".ssh")));
        assert_eq!(expand("$HOME/.aws", home), Some(home.join(".aws")));
        assert_eq!(expand("${HOME}/.aws", home), Some(home.join(".aws")));
        assert_eq!(expand("$HOMEX/a", home), None);
        assert_eq!(expand("$W/a", home), None);
        assert_eq!(expand("rel/a", home), Some(PathBuf::from("rel/a")));
    }
}
