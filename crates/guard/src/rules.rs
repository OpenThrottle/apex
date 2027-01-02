//! The rules themselves (plan 01a28f12, D2): which paths are secrets and which commands are
//! destructive.

use std::path::{Path, PathBuf};

use crate::paths::{expand, resolve};
use crate::shell::{Command, Word, is_assignment, program};
use crate::{Context, Refusal, Rule};

/// One secret location under the home folder: a file, or a folder and everything in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecretPath {
    pub rule: Rule,
    /// Relative to the home folder.
    pub path: &'static str,
    pub folder: bool,
}

const fn folder(rule: Rule, path: &'static str) -> SecretPath {
    SecretPath {
        rule,
        path,
        folder: true,
    }
}

const fn file(rule: Rule, path: &'static str) -> SecretPath {
    SecretPath {
        rule,
        path,
        folder: false,
    }
}

/// Every secret location under the home folder, for a driver whose form is a sandbox profile.
/// `.ssh` is listed whole; the matcher allows `*.pub`, `known_hosts*` and `config` in it. `.env`
/// files are matched by name, anywhere, so they are not here.
pub const SECRET_PATHS: &[SecretPath] = &[
    folder(Rule::Ssh, ".ssh"),
    folder(Rule::Credentials, ".aws"),
    folder(Rule::Credentials, ".config/gcloud"),
    folder(Rule::Credentials, ".azure"),
    folder(Rule::Credentials, ".gnupg"),
    file(Rule::Credentials, ".kube/config"),
    file(Rule::Credentials, ".docker/config.json"),
    file(Rule::Credentials, ".netrc"),
    file(Rule::Credentials, ".git-credentials"),
    file(Rule::Credentials, ".config/gh/hosts.yml"),
    file(Rule::Credentials, ".npmrc"),
    file(Rule::Credentials, ".pypirc"),
    file(Rule::Credentials, ".cargo/credentials"),
    file(Rule::Credentials, ".cargo/credentials.toml"),
    folder(Rule::Keychain, "Library/Keychains"),
    folder(Rule::OpenThrottle, ".openthrottle/apex/tls"),
    file(Rule::OpenThrottle, ".openthrottle/apex/phone-access.json"),
    file(Rule::OpenThrottle, ".openthrottle/signing/password"),
];

/// Where Windows programs keep what others keep in [`SECRET_PATHS`]. Matched on Windows only.
const WINDOWS_SECRET_PATHS: &[SecretPath] = &[
    folder(Rule::Credentials, "AppData/Roaming/gcloud"),
    folder(Rule::Credentials, "AppData/Roaming/gnupg"),
    file(Rule::Credentials, "AppData/Roaming/GitHub CLI/hosts.yml"),
    file(Rule::Credentials, "_netrc"),
    folder(Rule::Keychain, "AppData/Roaming/Microsoft/Protect"),
    folder(Rule::Keychain, "AppData/Roaming/Microsoft/Credentials"),
    folder(Rule::Keychain, "AppData/Local/Microsoft/Credentials"),
    folder(Rule::Keychain, "AppData/Roaming/Microsoft/Vault"),
    folder(Rule::Keychain, "AppData/Local/Microsoft/Vault"),
];

/// The endings of a `.env.<x>` file that holds no secrets.
const ENV_EXAMPLES: &[&str] = &[
    "example", "sample", "template", "dist", "default", "defaults",
];

/// The run's folders, resolved once per call.
pub(crate) struct Roots {
    cwd: PathBuf,
    home: PathBuf,
    worktree: PathBuf,
    writable: Vec<PathBuf>,
    temps: Vec<PathBuf>,
    /// Folders a recursive `rm` must not reach: other checkouts and OT's data folder.
    protected: Vec<PathBuf>,
}

impl Roots {
    pub(crate) fn new(context: &Context, call_cwd: Option<&str>) -> Self {
        let root = Path::new("/");
        let home = resolve(&context.home, root);
        let base = resolve(&context.cwd, root);
        let cwd = match call_cwd.and_then(|cwd| expand(cwd, &home)) {
            Some(cwd) => resolve(&cwd, &base),
            None => base,
        };
        let worktree = resolve(&context.worktree, root);
        let temps: Vec<PathBuf> = context
            .temp_dirs
            .iter()
            .map(|dir| resolve(dir, root))
            .collect();
        let mut writable = vec![worktree.clone()];
        writable.extend(
            context
                .extra_folders
                .iter()
                .chain(context.screenshot_dir.iter())
                .map(|dir| resolve(dir, root)),
        );
        writable.extend(temps.iter().cloned());
        let mut protected: Vec<PathBuf> = context
            .checkouts
            .iter()
            .map(|dir| resolve(dir, root))
            .collect();
        protected.push(resolve(&context.openthrottle_data(), root));
        Self {
            cwd,
            home,
            worktree,
            writable,
            temps,
            protected,
        }
    }

    fn in_temp(&self, path: &Path) -> bool {
        self.temps.iter().any(|temp| path.starts_with(temp))
    }

    /// `path` for a message: `~/…` under the home folder.
    fn show(&self, path: &Path) -> String {
        let shown = match path.strip_prefix(&self.home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        if cfg!(windows) {
            shown.replace('\\', "/")
        } else {
            shown
        }
    }

    /// A path a tool names, expanded and resolved; None when it is only known at run time.
    fn path(&self, text: &str) -> Option<PathBuf> {
        let path = expand(text, &self.home)?;
        Some(resolve(&path, &self.cwd))
    }
}

fn refuse(rule: Rule, reason: String) -> Option<Refusal> {
    Some(Refusal { rule, reason })
}

fn is_env_file(name: &str) -> bool {
    if name == ".env" {
        return true;
    }
    name.strip_prefix(".env.").is_some_and(|rest| {
        let last = rest.rsplit('.').next().unwrap_or(rest).to_ascii_lowercase();
        !rest.is_empty() && !ENV_EXAMPLES.contains(&last.as_str())
    })
}

/// The secret rule `path` (resolved) falls under, if any.
fn secret(path: &Path, roots: &Roots) -> Option<Refusal> {
    if roots.in_temp(path) {
        return None;
    }
    let shown = roots.show(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if is_env_file(name) {
        return refuse(
            Rule::EnvFile,
            format!(
                "`{shown}` is an environment file, which holds secrets; read its `.example` \
                 instead, or name the variables you need"
            ),
        );
    }
    let Ok(rel) = path.strip_prefix(&roots.home) else {
        return None;
    };
    if rel.starts_with(".ssh") && rel != Path::new(".ssh") {
        let public = name.ends_with(".pub")
            || name.starts_with("known_hosts")
            || rel == Path::new(".ssh/config");
        if !public {
            return refuse(
                Rule::Ssh,
                format!(
                    "`{shown}` is a private SSH file; only `*.pub`, `known_hosts` and `config` may be read"
                ),
            );
        }
        return None;
    }
    let of_system: &[SecretPath] = if cfg!(windows) {
        WINDOWS_SECRET_PATHS
    } else {
        &[]
    };
    // A resolved path is in lower case where the system does not tell the cases apart.
    let is = |place: &str, matches: &dyn Fn(&Path) -> bool| {
        if cfg!(windows) {
            matches(Path::new(&place.to_lowercase()))
        } else {
            matches(Path::new(place))
        }
    };
    SECRET_PATHS
        .iter()
        .chain(of_system)
        .filter(|secret| secret.rule != Rule::Ssh)
        .find(|secret| {
            is(secret.path, &|place| {
                rel == place || (secret.folder && rel.starts_with(place))
            })
        })
        .and_then(|secret| {
            let what = match secret.rule {
                Rule::Keychain => "is a keychain file",
                Rule::OpenThrottle => "is one of OpenThrottle's own secret files",
                _ => "holds credentials",
            };
            refuse(secret.rule, format!("`{shown}` {what}"))
        })
}

/// The words of `command` that may name a file: every argument and redirection target, a
/// flag's `=value`, an assignment's value. Not a word known only at run time, and not quoted
/// text that looks like no path (a pattern or a message).
fn path_words(command: &Command) -> impl Iterator<Item = &str> {
    command
        .words
        .iter()
        .chain(&command.redirects)
        .filter(|word| !word.dynamic)
        .filter_map(|word| {
            let text = word.text.as_str();
            let text = if text.starts_with('-') || is_assignment(text) {
                text.split_once('=')?.1
            } else {
                text
            };
            let pathlike = text.contains('/')
                || (cfg!(windows) && text.contains('\\'))
                || text.starts_with('~')
                || text.starts_with('$');
            (!text.is_empty() && !text.contains("://") && (pathlike || !word.quoted))
                .then_some(text)
        })
}

/// The operands of a command: its words that are not options, all of them after `--`.
fn operands(args: &[Word]) -> impl Iterator<Item = &Word> {
    let mut past_options = false;
    args.iter().filter(move |word| {
        if past_options {
            return true;
        }
        if word.text == "--" {
            past_options = true;
            return false;
        }
        !word.text.starts_with('-') || word.text == "-"
    })
}

/// Whether a short-option cluster such as `-rf` holds one of `letters`.
fn short_cluster_has(text: &str, letters: &[char]) -> bool {
    text.strip_prefix('-')
        .is_some_and(|rest| !rest.starts_with('-') && rest.chars().any(|c| letters.contains(&c)))
}

fn keychain(name: &str, args: &[Word]) -> Option<Refusal> {
    if name != "security" {
        return None;
    }
    let sub = args.iter().find(|word| !word.text.starts_with('-'))?;
    let prints = match sub.text.as_str() {
        "find-generic-password" | "find-internet-password" => args
            .iter()
            .any(|word| word.text == "-w" || word.text == "-g"),
        "dump-keychain" | "export" => true,
        _ => false,
    };
    prints
        .then(|| {
            refuse(
                Rule::Keychain,
                format!("`security {}` prints keychain secrets", sub.text),
            )
        })
        .flatten()
}

/// Where a recursive `rm` of `text` lands: the parent folder resolved, the last name kept as
/// written, since `rm` removes a link, not what it points at.
fn rm_target(text: &str, roots: &Roots) -> Option<PathBuf> {
    let path = expand(text, &roots.home)?;
    let path = if path.is_absolute() {
        path
    } else {
        roots.cwd.join(path)
    };
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Some(resolve(parent, Path::new("/")).join(name)),
        _ => Some(resolve(&path, Path::new("/"))),
    }
}

fn rm_root(name: &str, args: &[Word], roots: &Roots) -> Option<Refusal> {
    if name != "rm" {
        return None;
    }
    let recursive = args
        .iter()
        .take_while(|word| word.text != "--")
        .any(|word| word.text == "--recursive" || short_cluster_has(&word.text, &['r', 'R']));
    if !recursive {
        return None;
    }
    operands(args)
        .filter(|word| !word.dynamic)
        .filter_map(|word| rm_target(&word.text, roots))
        .find_map(|target| {
            let glob = target
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(['*', '?', '[']));
            // `rm -rf dir/*` empties `dir`: judge it as `dir`.
            let target = if glob {
                target.parent().map_or(target.clone(), Path::to_path_buf)
            } else {
                target
            };
            // `/` itself or, on Windows, a drive.
            let is_root = |path: &Path| path.parent().is_none();
            let contains_protected = roots
                .protected
                .iter()
                .any(|protected| protected.starts_with(&target))
                || (roots.worktree.starts_with(&target) && roots.worktree != target);
            let top_level = is_root(&target)
                || target.parent().is_some_and(is_root)
                || target == roots.home
                || target.parent() == Some(roots.home.as_path());
            (contains_protected || (top_level && !roots.in_temp(&target)))
                .then(|| {
                    refuse(
                        Rule::RmRoot,
                        format!(
                            "`rm -r {}` would delete {}; remove only what this task made, inside \
                             its worktree",
                            roots.show(&target),
                            if contains_protected {
                                "a checkout of this repository or OpenThrottle's data"
                            } else {
                                "a top-level folder"
                            }
                        ),
                    )
                })
                .flatten()
        })
}

/// `git`'s options before its subcommand that take a value.
const GIT_VALUE_OPTIONS: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace"];

fn git_force_push(name: &str, args: &[Word]) -> Option<Refusal> {
    if name != "git" {
        return None;
    }
    let mut i = 0;
    while let Some(word) = args.get(i) {
        if GIT_VALUE_OPTIONS.contains(&word.text.as_str()) {
            i += 2;
        } else if word.text.starts_with('-') {
            i += 1;
        } else {
            break;
        }
    }
    if args.get(i).is_none_or(|word| word.text != "push") {
        return None;
    }
    let rest = &args[i + 1..];
    let forced = rest.iter().any(|word| {
        let text = word.text.as_str();
        text.starts_with("--force")
            || text == "--mirror"
            || text == "--delete"
            || short_cluster_has(text, &['f', 'd'])
    }) || operands(rest)
        .any(|word| word.text.starts_with('+') || word.text.starts_with(':'));
    forced
        .then(|| {
            refuse(
                Rule::GitForcePush,
                "a forced or deleting `git push` rewrites remote history; push new commits to \
                 the run's own branch instead"
                    .to_owned(),
            )
        })
        .flatten()
}

fn sudo(name: &str) -> Option<Refusal> {
    matches!(name, "sudo" | "doas")
        .then(|| {
            refuse(
                Rule::Sudo,
                format!("`{name}` runs a command as another user; do without it"),
            )
        })
        .flatten()
}

/// Judge one simple command of a shell call.
pub(crate) fn judge_shell(command: &Command, roots: &Roots) -> Option<Refusal> {
    let mut found: Vec<Refusal> = path_words(command)
        .filter_map(|text| roots.path(text))
        .filter_map(|path| secret(&path, roots))
        .collect();
    if let Some((name, args)) = program(command) {
        found.extend(keychain(name, args));
        found.extend(rm_root(name, args, roots));
        found.extend(git_force_push(name, args));
        found.extend(sudo(name));
    }
    found.into_iter().min_by_key(|refusal| refusal.rule)
}

/// Judge one path a file tool names; `write` when the tool changes it.
pub(crate) fn judge_file(text: &str, write: bool, roots: &Roots) -> Option<Refusal> {
    let path = roots.path(text)?;
    if let Some(refusal) = secret(&path, roots) {
        return Some(refusal);
    }
    let inside = roots.writable.iter().any(|root| path.starts_with(root));
    (write && !inside)
        .then(|| {
            refuse(
                Rule::WriteOutside,
                format!(
                    "`{}` is outside this run's worktree; write only inside it, its extra \
                     folders or a temp folder",
                    roots.show(&path)
                ),
            )
        })
        .flatten()
}
