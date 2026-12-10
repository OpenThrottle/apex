//! Wire types for `files.search`, the `@` file-mention picker's fuzzy search over the files of
//! one or more registered checkouts, and `checkout.listFiles`, one checkout's whole file list.

use ot_domain::CheckoutId;
use serde::{Deserialize, Serialize};

/// What `files.search` takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchParams {
    /// The checkouts to search. An unknown or deregistered id is `NOT_FOUND`. A checkout whose folder is
    /// gone or unreadable is skipped, so the rest are still searched; only if every one is skipped is
    /// the call `NOT_FOUND`.
    pub checkout_ids: Vec<CheckoutId>,
    /// The fuzzy query matched against each relative path; empty lists entries unranked.
    pub query: String,
    /// The most entries to return; more matches set [`FileSearchResult::truncated`].
    pub limit: u32,
}

/// What `files.search` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchResult {
    /// The best matches first, at most `limit`.
    pub entries: Vec<FileMatch>,
    /// There were more matches than `limit`; only the best are listed.
    pub truncated: bool,
    /// A searched checkout's index is still being built, so `entries` may be incomplete.
    pub indexing: bool,
}

/// Whether a matched entry is a file or a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Dir,
}

/// One matched file or folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMatch {
    /// The checkout the entry is in.
    pub checkout_id: CheckoutId,
    /// The path relative to that checkout, with `/` separators.
    pub path: String,
    /// A file or a folder.
    pub kind: FileKind,
    /// The characters of `path` the query matched, as ascending character (not byte) indices,
    /// for highlighting.
    pub match_indices: Vec<u32>,
}

/// The most paths one `checkout.listFiles` call returns; a larger checkout sets
/// [`CheckoutFiles::truncated`].
pub const CHECKOUT_FILES_MAX: usize = 20_000;

/// What `checkout.listFiles` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutFiles {
    /// Tracked files and untracked files git does not ignore, relative to the checkout root with
    /// `/` separators, sorted, at most [`CHECKOUT_FILES_MAX`].
    pub paths: Vec<String>,
    /// The checkout has more than [`CHECKOUT_FILES_MAX`] files; the first ones in sort order are
    /// listed.
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_use_camel_case() {
        let params = FileSearchParams {
            checkout_ids: vec![CheckoutId::new_v7()],
            query: "lib".to_owned(),
            limit: 20,
        };
        let json = serde_json::to_value(&params).unwrap();
        assert!(json.get("checkoutIds").is_some());
        assert_eq!(json["limit"], 20);
        let back: FileSearchParams = serde_json::from_value(json).unwrap();
        assert_eq!(back, params);
    }

    #[test]
    fn a_result_round_trips() {
        let result = FileSearchResult {
            entries: vec![
                FileMatch {
                    checkout_id: CheckoutId::new_v7(),
                    path: "crates/api/src/lib.rs".to_owned(),
                    kind: FileKind::File,
                    match_indices: vec![0, 7, 11],
                },
                FileMatch {
                    checkout_id: CheckoutId::new_v7(),
                    path: "crates".to_owned(),
                    kind: FileKind::Dir,
                    match_indices: vec![],
                },
            ],
            truncated: true,
            indexing: false,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["entries"][0]["kind"], "file");
        assert_eq!(json["entries"][1]["kind"], "dir");
        assert_eq!(
            json["entries"][0]["matchIndices"],
            serde_json::json!([0, 7, 11])
        );
        assert_eq!(json["truncated"], true);
        let back: FileSearchResult = serde_json::from_value(json).unwrap();
        assert_eq!(back, result);
    }
}
