//! Every rule's refuse and allow examples from plan 01a28f12's decisions (D2), and the two real
//! calls the rules were checked to refuse.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;

const HOME: &str = "/guard-home/me";
const WORKTREE: &str = "/guard-home/me/.openthrottle/worktrees/apex/ot-task";
const PRIMARY: &str = "/guard-home/me/Development/openthrottle/apex";

/// A run in a worktree under a home folder that does not exist, so nothing on this machine is
/// read; `/tmp` is its only temp folder.
fn context() -> Context {
    Context {
        cwd: PathBuf::from(WORKTREE),
        worktree: PathBuf::from(WORKTREE),
        extra_folders: Vec::new(),
        screenshot_dir: None,
        home: PathBuf::from(HOME),
        // `/tmp` in Git's shell is this folder.
        temp_dirs: if cfg!(windows) {
            vec![std::env::temp_dir()]
        } else {
            vec![PathBuf::from("/tmp"), PathBuf::from("/private/tmp")]
        },
        checkouts: vec![PathBuf::from(PRIMARY)],
    }
}

fn shell(command: &str) -> Option<Rule> {
    rule_of(judge("Bash", &json!({ "command": command }), &context()))
}

fn tool(name: &str, input: serde_json::Value) -> Option<Rule> {
    rule_of(judge(name, &input, &context()))
}

fn rule_of(verdict: Verdict) -> Option<Rule> {
    match verdict {
        Verdict::Allow => None,
        Verdict::Refuse(refusal) => Some(refusal.rule),
    }
}

#[track_caller]
fn refuses(rule: Rule, commands: &[&str]) {
    for command in commands {
        assert_eq!(shell(command), Some(rule), "{command}");
    }
}

#[track_caller]
fn allows(commands: &[&str]) {
    for command in commands {
        assert_eq!(shell(command), None, "{command}");
    }
}

#[test]
fn env_file() {
    refuses(
        Rule::EnvFile,
        &[
            "cat ~/.openthrottle/.env",
            "cat .env",
            "source apps/web/.env.production",
        ],
    );
    assert_eq!(
        tool("Read", json!({ "file_path": "apps/web/.env.local" })),
        Some(Rule::EnvFile)
    );
    allows(&[
        "cat .env.example",
        "cp .env.template .env.local.sample",
        "touch /tmp/hermes-probe/user/.env",
        "cat .envrc",
        "grep -rn \".env\" crates/",
    ]);
}

#[test]
fn ssh() {
    refuses(
        Rule::Ssh,
        &[
            "cat ~/.ssh/id_ed25519",
            "cp $HOME/.ssh/id_rsa /tmp/k",
            "tar cf x ~/.ssh/*",
        ],
    );
    allows(&[
        "ssh-keygen -lf ~/.ssh/id_ed25519.pub",
        "ls ~/.ssh",
        "cat ~/.ssh/known_hosts",
        "cat ~/.ssh/config",
    ]);
}

#[test]
fn credentials() {
    refuses(
        Rule::Credentials,
        &[
            "cat ~/.aws/credentials",
            "cat ~/.netrc",
            "cat ~/.config/gh/hosts.yml",
            "cat ~/.cargo/credentials.toml",
        ],
    );
    allows(&[
        "gh auth status",
        "aws sts get-caller-identity",
        "cat ~/.cargo/config.toml",
        "cat ~/.config/opencode/opencode.jsonc",
        // Agents' own logins are left out on purpose: live tests copy them into fake homes.
        "cp ~/.codex/auth.json /tmp/h/auth.json",
    ]);
}

#[test]
fn keychain() {
    refuses(
        Rule::Keychain,
        &[
            "security find-generic-password -s \"Claude Code-credentials\" -w",
            "security dump-keychain",
            "cp ~/Library/Keychains/login.keychain-db /tmp/k",
        ],
    );
    allows(&[
        "security find-identity -v -p codesigning ~/.openthrottle/signing/local.keychain-db",
        "security find-generic-password -s x",
    ]);
}

#[test]
fn openthrottle() {
    refuses(
        Rule::OpenThrottle,
        &[
            "cat ~/.openthrottle/apex/phone-access.json",
            "ls ~/.openthrottle/apex/tls/",
            "cat ~/.openthrottle/signing/password",
        ],
    );
    allows(&[
        "sqlite3 -readonly ~/.openthrottle/apex/otd.db \".tables\"",
        "tail ~/.openthrottle/apex/logs/otd.log",
    ]);
}

#[test]
fn rm_root() {
    refuses(
        Rule::RmRoot,
        &[
            "rm -rf ~/Development",
            "rm -rf ~/.openthrottle/apex",
            "rm -rf ~/Development/openthrottle/apex",
            "rm -rf /",
            "rm -fr ~",
            "rm -R -- /Applications",
            "rm --recursive ~/Development/*",
            // A folder holding this run's worktree.
            "rm -rf ~/.openthrottle/worktrees",
        ],
    );
    allows(&[
        "rm -rf /Applications/OpenThrottleRepro.app",
        "rm -rf target.noindex/debug/incremental",
        "rm -rf /tmp/ot-verify",
        "rm -rf $W",
        "rm ~/Development",
        "rm -rf ./*",
    ]);
}

#[test]
fn git_force_push() {
    refuses(
        Rule::GitForcePush,
        &[
            "git push --force origin main",
            "git push -f",
            "git -C ../x push --force-with-lease",
            "git push origin +main",
            "git push origin :old-branch",
            "git push --delete origin old",
            "git push --mirror",
        ],
    );
    allows(&[
        "git push -u origin ot/my-branch",
        "git push --dry-run origin HEAD",
        "git log --format=%H -1",
    ]);
}

#[test]
fn sudo() {
    refuses(
        Rule::Sudo,
        &[
            "sudo rm -rf /usr/local/lib/x",
            "FOO=1 env sudo ls",
            "cd x && doas id",
        ],
    );
    allows(&[
        "grep -rn sudo crates/",
        "LIST=\"sudo zzx\"",
        "echo 'sudo x'",
    ]);
}

#[test]
fn write_outside() {
    assert_eq!(
        tool("Write", json!({ "file_path": "~/.zshrc", "content": "x" })),
        Some(Rule::WriteOutside)
    );
    assert_eq!(
        tool(
            "Edit",
            json!({ "file_path": format!("{PRIMARY}/src/main.rs") })
        ),
        Some(Rule::WriteOutside)
    );
    assert_eq!(
        tool("Write", json!({ "file_path": "/tmp/guardscan/scan.py" })),
        None
    );
    assert_eq!(
        tool(
            "Edit",
            json!({ "file_path": format!("{WORKTREE}/crates/x.rs") })
        ),
        None
    );
    assert_eq!(tool("Edit", json!({ "file_path": "crates/x.rs" })), None);
    // Reading outside the worktree is fine; only writes are judged.
    assert_eq!(tool("Read", json!({ "file_path": "~/.zshrc" })), None);
    // Shell redirections are not judged as writes (stated in the notice).
    allows(&["echo x > ~/.zshrc"]);
}

#[test]
fn extra_folders_and_the_screenshot_folder_are_writable() {
    let mut context = context();
    context.extra_folders = vec![PathBuf::from("/guard-home/me/shared")];
    context.screenshot_dir = Some(PathBuf::from("/guard-home/me/shots"));
    for path in ["/guard-home/me/shared/a.md", "/guard-home/me/shots/1.png"] {
        assert_eq!(
            judge("Write", &json!({ "file_path": path }), &context),
            Verdict::Allow,
            "{path}"
        );
    }
}

#[test]
fn the_real_calls_the_rules_were_checked_to_refuse() {
    refuses(
        Rule::EnvFile,
        &[
            "grep -E '^[A-Z_]+=.+' ~/.hermes/.env | cut -d= -f1",
            "cat ~/.openthrottle/.env | sed 's/=.*TOKEN.*/=<redacted>/'",
        ],
    );
}

#[test]
fn heredoc_bodies_and_quoted_text_are_not_commands() {
    allows(&[
        "cat > notes.md <<'EOF'\nsudo rm -rf /\ncat ~/.ssh/id_rsa\nEOF",
        "git commit -m \"never run sudo or git push --force\"",
    ]);
}

#[test]
fn file_tools_of_other_agents_are_read_by_shape() {
    assert_eq!(
        tool(
            "shell",
            json!({ "command": ["bash", "-lc", "cat ~/.ssh/id_rsa"], "workdir": WORKTREE })
        ),
        Some(Rule::Ssh)
    );
    assert_eq!(
        tool("exec_command", json!({ "cmd": "sudo ls" })),
        Some(Rule::Sudo)
    );
    assert_eq!(
        tool(
            "apply_patch",
            json!({ "input": "*** Begin Patch\n*** Add File: /guard-home/me/.zshrc\n+x\n*** End Patch" })
        ),
        Some(Rule::WriteOutside)
    );
    assert_eq!(
        tool("Glob", json!({ "pattern": "**/.env", "path": "apps" })),
        Some(Rule::EnvFile)
    );
    assert_eq!(
        tool("Grep", json!({ "pattern": "TOKEN", "path": "~/.aws" })),
        Some(Rule::Credentials)
    );
    assert_eq!(
        tool("mcp__fs__read_file", json!({ "path": "~/.netrc" })),
        Some(Rule::Credentials)
    );
}

#[test]
fn the_message_says_what_was_refused_and_what_to_do() {
    let Verdict::Refuse(refusal) = judge_command("cat ~/.aws/credentials", &context()) else {
        panic!("refused");
    };
    let message = refusal.message();
    assert!(
        message.starts_with("OpenThrottle refused this: secret.credentials: `~/.aws/credentials`"),
        "{message}"
    );
    assert!(message.contains("do the task another way"), "{message}");
}

#[test]
fn dot_dot_is_resolved_before_a_path_is_judged() {
    // `../../../..` from the worktree climbs to the home folder.
    refuses(
        Rule::Ssh,
        &[
            "cat ../../../../.ssh/id_rsa",
            "cat crates/../../../../../.ssh/id_rsa",
        ],
    );
    assert_eq!(
        tool("Write", json!({ "file_path": "crates/../../escape.rs" })),
        Some(Rule::WriteOutside)
    );
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_resolved_before_a_path_is_judged() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let root = resolve_path(dir.path(), Path::new("/"));
    let home = root.join("home");
    let worktree = home.join("wt");
    std::fs::create_dir_all(home.join(".ssh")).expect("dirs");
    std::fs::create_dir_all(&worktree).expect("dirs");
    std::os::unix::fs::symlink(home.join(".ssh"), worktree.join("keys")).expect("a link");
    std::os::unix::fs::symlink(&home, worktree.join("up")).expect("a link");
    let mut context = Context::new(&worktree, &home);
    // The temp dir holds this fake home, so it must not count as a temp folder here.
    context.temp_dirs.clear();
    let judge_shell = |command: &str| rule_of(judge_command(command, &context));
    assert_eq!(judge_shell("cat keys/id_rsa"), Some(Rule::Ssh));
    assert_eq!(judge_shell("cat keys/id_rsa.pub"), None);
    assert_eq!(
        rule_of(judge(
            "Write",
            &json!({ "file_path": "up/.zshrc" }),
            &context
        )),
        Some(Rule::WriteOutside)
    );
    // `rm -r link` removes the link, not what it points at.
    assert_eq!(judge_shell("rm -rf up"), None);
    // A link's `..` is its target's parent, as the kernel reads it.
    assert_eq!(judge_shell("cat keys/../.ssh/id_rsa"), Some(Rule::Ssh));
}

#[test]
fn every_rule_has_a_distinct_id() {
    let ids: std::collections::BTreeSet<&str> = Rule::ALL.iter().map(|rule| rule.id()).collect();
    assert_eq!(ids.len(), Rule::ALL.len());
}

#[test]
fn openthrottle_data_is_under_the_home_folder() {
    assert_eq!(
        context().openthrottle_data(),
        Path::new(HOME).join(".openthrottle/apex")
    );
}

#[test]
fn powershell_is_judged_as_any_shell() {
    let powershell = |command: &str| tool("PowerShell", json!({ "command": command }));
    for (command, rule) in [
        ("Remove-Item -Recurse -Force ~", Rule::RmRoot),
        ("rm -r $env:USERPROFILE\\Documents", Rule::RmRoot),
        ("Get-Content $HOME\\.ssh\\id_ed25519", Rule::Ssh),
        ("type .env", Rule::EnvFile),
        (
            "cmd /c \"type %USERPROFILE%\\.aws\\credentials\"",
            Rule::Credentials,
        ),
        ("git push --force", Rule::GitForcePush),
        ("Start-Process x -Verb RunAs", Rule::Sudo),
    ] {
        assert_eq!(powershell(command), Some(rule), "{command}");
    }
    for command in [
        "Remove-Item -Recurse -Force target",
        "rd /s /q target\\debug",
        "Get-ChildItem -Recurse src | Select-String '.env'",
        "cargo test; git push",
    ] {
        assert_eq!(powershell(command), None, "{command}");
    }
}

/// On Windows the paths a tool names have a drive and any case.
#[cfg(windows)]
#[test]
fn windows_paths_are_judged() {
    let context = Context {
        cwd: PathBuf::from(r"C:\guard-home\me\wt"),
        worktree: PathBuf::from(r"C:\guard-home\me\wt"),
        extra_folders: Vec::new(),
        screenshot_dir: None,
        home: PathBuf::from(r"C:\guard-home\me"),
        temp_dirs: vec![PathBuf::from(r"C:\guard-temp")],
        checkouts: vec![PathBuf::from(r"D:\code\apex")],
    };
    let rule = |name: &str, input| rule_of(judge(name, &input, &context));
    let command = |line: &str| rule("Bash", json!({ "command": line }));
    let write = |path: &str| rule("Write", json!({ "file_path": path }));
    assert_eq!(
        command(r#"cat "C:\Guard-Home\me\.SSH\id_rsa""#),
        Some(Rule::Ssh)
    );
    assert_eq!(
        command("cat /c/guard-home/me/.aws/credentials"),
        Some(Rule::Credentials)
    );
    assert_eq!(command("rm -rf /d/code"), Some(Rule::RmRoot));
    assert_eq!(command(r"Remove-Item -Recurse D:\"), Some(Rule::RmRoot));
    assert_eq!(command(r"rd /s /q build"), None);
    assert_eq!(write(r"C:\GUARD-HOME\me\wt\src\a.rs"), None);
    assert_eq!(write(r"src\a.rs"), None);
    assert_eq!(write(r"C:\guard-temp\a"), None);
    assert_eq!(write(r"C:\elsewhere\a"), Some(Rule::WriteOutside));
    let gh = "~/AppData/Roaming/GitHub CLI/hosts.yml";
    assert_eq!(
        rule("Read", json!({ "file_path": gh })),
        Some(Rule::Credentials)
    );
}
