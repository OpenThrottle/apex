//! A path as the file system will see it: `..` and symbolic links resolved.

use std::path::{Component, Path, PathBuf};

/// How many symbolic links one path may pass through before it is left as it is, as a loop.
const MAX_LINKS: usize = 40;

/// `path` made absolute against `cwd`, with `.` and `..` taken away and every symbolic link on it
/// followed, one component at a time, so `link/..` means the link target's parent as it does to
/// the kernel. Components that do not exist yet are kept as written; nothing is created.
pub(crate) fn resolve(path: &Path, cwd: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut links = 0;
    walk(&joined, PathBuf::from("/"), &mut links)
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
