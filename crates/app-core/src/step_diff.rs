//! The files an edit step wrote, and where each one is in a thread's repositories: what "Open diff"
//! on a step of the activity line works from.
//!
//! Every driver names its edit tools and their input differently. Claude sends one `file_path`,
//! Codex a `changes` list that can name several files, `apply_patch` a patch with a header per
//! file, and ACP agents (mapped by `ot_agents::acp::tools`) one absolute `file_path`. The rest use
//! `path`, `filePath`, `Path` or `TargetFile`.

use serde_json::Value;

/// The input fields that hold the one path an edit writes.
const PATH_FIELDS: &[&str] = &[
    "file_path",
    "filePath",
    "path",
    "notebook_path",
    "Path",
    "TargetFile",
];

/// The patch headers that name a file.
const PATCH_HEADERS: &[&str] = &["*** Add File: ", "*** Update File: ", "*** Delete File: "];

/// The paths an edit call's input names, as the agent wrote them, each once.
pub(crate) fn edited_paths(input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    let mut add = |path: &str| {
        let path = path.trim();
        if !path.is_empty() && !paths.iter().any(|p| p == path) {
            paths.push(path.to_owned());
        }
    };
    // A text editor's `view` reads the file.
    if input.get("command").and_then(Value::as_str) == Some("view") {
        return paths;
    }
    let patch = input
        .as_str()
        .or_else(|| {
            ["patchText", "patch", "input"]
                .iter()
                .find_map(|key| input.get(*key).and_then(Value::as_str))
        })
        .filter(|text| text.contains("*** "));
    if let Some(changes) = input.get("changes").and_then(Value::as_array) {
        for path in changes
            .iter()
            .filter_map(|c| c.get("path").and_then(Value::as_str))
        {
            add(path);
        }
    } else if let Some(patch) = patch {
        let mut last: Option<&str> = None;
        for line in patch.lines() {
            if let Some(path) = PATCH_HEADERS.iter().find_map(|h| line.strip_prefix(h)) {
                if let Some(last) = last.replace(path) {
                    add(last);
                }
            } else if let Some(to) = line.strip_prefix("*** Move to: ") {
                // The diff lists a moved file where it went.
                last = Some(to);
            }
        }
        if let Some(last) = last {
            add(last);
        }
    } else if let Some(path) = PATH_FIELDS
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
    {
        add(path);
    }
    paths
}

/// `path` as an absolute path with `.` and `..` resolved lexically; a relative one is taken from
/// `cwd`. `None` for a relative path with no `cwd`, or one that climbs above the root.
pub(crate) fn absolute(path: &str, cwd: Option<&str>) -> Option<String> {
    let path = ot_api::domain::slashed(path);
    let joined = if ot_api::domain::is_absolute_path(&path) {
        path.into_owned()
    } else {
        let cwd = ot_api::domain::slashed(cwd?);
        let cwd = Some(cwd).filter(|cwd| ot_api::domain::is_absolute_path(cwd))?;
        // `\` parts a path only in a Windows one.
        let path = if cwd.starts_with('/') {
            path
        } else {
            path.replace('\\', "/").into()
        };
        format!("{cwd}/{path}")
    };
    // A drive is the root of its path, so nothing climbs above it.
    let (drive, joined) = match joined.get(..2) {
        Some(drive) if ot_api::domain::has_drive(drive) => joined.split_at(2),
        _ => ("", joined.as_str()),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(format!("{drive}/{}", parts.join("/")))
}

/// macOS's `/tmp` and `/var` are links into `/private`: an agent may write either.
fn unlinked(path: &str) -> &str {
    path.strip_prefix("/private")
        .filter(|rest| rest.starts_with("/tmp/") || rest.starts_with("/var/"))
        .unwrap_or(path)
}

/// Which of `roots` holds the absolute `path`, the innermost when one is inside another, and the
/// path relative to it.
pub(crate) fn locate<'a>(
    path: &str,
    roots: impl IntoIterator<Item = &'a str>,
) -> Option<(usize, String)> {
    let path = unlinked(path);
    roots
        .into_iter()
        .enumerate()
        .filter_map(|(index, root)| {
            let root = unlinked(root).trim_end_matches('/');
            let rest = path.strip_prefix(root)?.strip_prefix('/')?;
            (!root.is_empty() && !rest.is_empty()).then(|| (index, rest.to_owned()))
        })
        .min_by_key(|(_, rest)| rest.len())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_windows_path_is_made_absolute_and_found() {
        let cwd = Some(r"C:\w\apex");
        for path in [r"src\.\a.rs", r"c:\w\apex\src\a.rs", r"..\apex\src\a.rs"] {
            let full = absolute(path, cwd).expect("absolute");
            assert_eq!(full, "C:/w/apex/src/a.rs");
            assert_eq!(locate(&full, ["C:/w/apex"]), Some((0, "src/a.rs".into())));
        }
        assert_eq!(absolute(r"..\..\..\a", cwd), None);
        assert_eq!(absolute(r"a\b", Some("/w")).as_deref(), Some(r"/w/a\b"));
    }

    #[test]
    fn every_drivers_edit_input_names_its_files() {
        for (input, want) in [
            // Claude, and ACP agents as the daemon maps them.
            (
                json!({"file_path": "/w/a.rs", "new_string": "x"}),
                vec!["/w/a.rs"],
            ),
            (json!({"notebook_path": "n.ipynb"}), vec!["n.ipynb"]),
            // Codex.
            (
                json!({"changes": [{"path": "/w/a.rs", "kind": "update"}, {"path": "/w/b.rs", "kind": "add"}]}),
                vec!["/w/a.rs", "/w/b.rs"],
            ),
            // apply_patch, as a string (Copilot) or a field (OpenCode).
            (
                json!(
                    "*** Begin Patch\n*** Add File: out.txt\n+hello\n*** Update File: old.rs\n*** Move to: new.rs\n*** Delete File: gone.rs\n*** End Patch\n"
                ),
                vec!["out.txt", "new.rs", "gone.rs"],
            ),
            (
                json!({"patchText": "*** Update File: a.rs\n"}),
                vec!["a.rs"],
            ),
            // Cursor and Pi, OpenCode, Antigravity.
            (json!({"path": "a.rs"}), vec!["a.rs"]),
            (json!({"filePath": "a.rs"}), vec!["a.rs"]),
            (json!({"Path": "a.rs"}), vec!["a.rs"]),
            (json!({"TargetFile": "a.rs"}), vec!["a.rs"]),
            (json!({"command": "view", "path": "a.rs"}), vec![]),
            (json!({}), vec![]),
        ] {
            assert_eq!(edited_paths(&input), want, "{input}");
        }
    }

    #[test]
    fn a_path_is_made_absolute_and_matched_to_the_innermost_root() {
        let abs = |p| absolute(p, Some("/w/thread"));
        assert_eq!(
            abs("./api/src/a.rs").as_deref(),
            Some("/w/thread/api/src/a.rs")
        );
        assert_eq!(
            abs("api/../web/a.ts").as_deref(),
            Some("/w/thread/web/a.ts")
        );
        assert_eq!(absolute("a.rs", None), None);
        let roots = ["/w/thread/api", "/w/thread/api/vendor/lib", "/w/thread/web"];
        let find = |p: &str| locate(p, roots);
        assert_eq!(find("/w/thread/web/a.ts"), Some((2, "a.ts".to_owned())));
        assert_eq!(
            find("/w/thread/api/vendor/lib/x.c"),
            Some((1, "x.c".to_owned()))
        );
        assert_eq!(find("/w/thread/api-old/a.rs"), None);
        assert_eq!(find("/etc/hosts"), None);
        assert_eq!(
            locate("/private/tmp/r/a", ["/tmp/r"]),
            Some((0, "a".to_owned()))
        );
    }
}
