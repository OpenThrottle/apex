//! Reading a `.code-workspace` file (OT plan a2a61f62): JSON with comments and trailing commas
//! (JSONC) whose `folders` array lists the folders of a multi-root workspace. Only the folders
//! matter here; every other key is ignored.

use std::path::{Path, PathBuf};

use ot_api::domain::strip_jsonc;
use serde_json::Value;

/// The largest workspace file read; a real one is a few hundred bytes.
pub(crate) const MAX_WORKSPACE_FILE_BYTES: u64 = 1024 * 1024;

/// One entry of a workspace's `folders`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceEntry {
    /// A local folder, absolute (a relative `path` is resolved against the file's folder).
    Folder(PathBuf),
    /// An entry otd cannot use: what it was, and why.
    Unsupported { entry: String, detail: String },
}

/// The folders of the workspace file `text`, in order. `base` is the file's own folder.
///
/// An error is a whole-file problem: not JSON(C), not an object, or no `folders` array.
pub(crate) fn parse_workspace(text: &str, base: &Path) -> Result<Vec<WorkspaceEntry>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(&strip_jsonc(text))
        .map_err(|err| format!("not a valid workspace file: {err}"))?;
    let folders = value
        .get("folders")
        .and_then(Value::as_array)
        .ok_or_else(|| "the workspace file has no \"folders\" array".to_owned())?;
    Ok(folders.iter().map(|entry| entry_of(entry, base)).collect())
}

fn entry_of(entry: &Value, base: &Path) -> WorkspaceEntry {
    let unsupported = |detail: &str| WorkspaceEntry::Unsupported {
        entry: entry.to_string(),
        detail: detail.to_owned(),
    };
    if let Some(path) = entry.get("path").and_then(Value::as_str) {
        let path = path.trim();
        if path.is_empty() {
            return unsupported("the folder has an empty path");
        }
        return WorkspaceEntry::Folder(resolve(path, base));
    }
    if let Some(uri) = entry.get("uri").and_then(Value::as_str) {
        return match file_uri_path(uri) {
            Some(path) => WorkspaceEntry::Folder(resolve(&path, base)),
            None => WorkspaceEntry::Unsupported {
                entry: uri.to_owned(),
                detail: "only local file:// folders can be imported".to_owned(),
            },
        };
    }
    unsupported("the folder has neither a path nor a uri")
}

/// An absolute path stays as it is; a relative one is relative to the workspace file's folder.
/// `~` is not expanded.
fn resolve(path: &str, base: &Path) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// The path of a `file://` uri, percent-decoded; none for any other scheme or a remote host.
fn file_uri_path(uri: &str) -> Option<String> {
    let scheme = uri.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &uri[7..];
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let path = if rest.starts_with('/') {
        rest
    } else {
        rest.strip_prefix("localhost")
            .filter(|p| p.starts_with('/'))?
    };
    let path = percent_decode(path)?;
    // `/C:/x` is how a uri writes `C:/x`.
    match path.strip_prefix('/') {
        Some(drive) if ot_api::domain::has_drive(drive) => Some(drive.to_owned()),
        _ => Some(path),
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str) -> WorkspaceEntry {
        WorkspaceEntry::Folder(PathBuf::from(path))
    }

    #[test]
    fn paths_resolve_against_the_files_folder() {
        let entries = parse_workspace(
            r#"{"folders": [{"path": "../api"}, {"path": "/abs/web", "name": "Web"},
                {"path": "~/code"}, {"uri": "file:///srv/my%20repo"},
                {"uri": "file://localhost/srv/x"}], "extra": true}"#,
            Path::new("/ws/dir"),
        )
        .expect("parses");
        assert_eq!(
            entries,
            vec![
                folder("/ws/dir/../api"),
                folder("/abs/web"),
                folder("/ws/dir/~/code"),
                folder("/srv/my repo"),
                folder("/srv/x"),
            ]
        );
    }

    #[test]
    fn remote_and_empty_entries_are_unsupported() {
        let entries = parse_workspace(
            r#"{"folders": [{"uri": "vscode-remote://ssh-remote+h/home/x"},
                {"uri": "file://otherhost/x"}, {"name": "n"}, {"path": " "}, 3]}"#,
            Path::new("/ws"),
        )
        .expect("parses");
        assert_eq!(entries.len(), 5);
        assert!(
            entries
                .iter()
                .all(|e| matches!(e, WorkspaceEntry::Unsupported { .. }))
        );
    }

    #[test]
    fn a_file_without_folders_is_an_error() {
        assert!(parse_workspace("{}", Path::new("/ws")).is_err());
        assert!(parse_workspace(r#"{"folders": {}}"#, Path::new("/ws")).is_err());
        assert!(parse_workspace("[1]", Path::new("/ws")).is_err());
        assert!(parse_workspace("not json", Path::new("/ws")).is_err());
        assert!(parse_workspace("\u{feff}{\"folders\": []}", Path::new("/ws")).is_ok());
    }
}
