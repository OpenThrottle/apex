//! Turning a plan's effective context items (plan 3ec070a7) into the text its task prompts carry.

use std::path::Path;

use ot_store::domain::{ContextItem, ContextKind, ContextSource, RepositoryId};

use crate::context_file::{ContextFile, read_context_file};

/// A context item as a prompt carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptContext {
    pub kind: ContextKind,
    pub title: String,
    /// The item's text or, when it has none, what stands in for it: "(missing: docs/a.md)".
    pub content: String,
    /// A thread whose chat went on after its summary was written.
    pub stale: bool,
}

/// Resolve `items` for a run of `repository` in `worktree`: a repository file is read from the
/// worktree, and everything else is what the item has stored. Blocking, as it reads files.
pub(crate) fn resolve_context(
    items: Vec<ContextItem>,
    repository: RepositoryId,
    worktree: &Path,
) -> Vec<PromptContext> {
    items
        .into_iter()
        .map(|item| {
            let mut out_of_date = false;
            let content = match item.source {
                ContextSource::Authored { body, has_image } => {
                    if has_image && body.trim().is_empty() {
                        "(an image, which is not shown here)".to_owned()
                    } else {
                        body
                    }
                }
                ContextSource::RepoFile {
                    repository_id: Some(id),
                    path,
                } if id == repository => match read_context_file(worktree, &path) {
                    ContextFile::Text(text) => text,
                    other => other.placeholder(&path).unwrap_or_default(),
                },
                ContextSource::RepoFile {
                    repository_id: Some(_),
                    path,
                } => format!("(in another repository of the project: {path})"),
                // Its repository was deleted.
                ContextSource::RepoFile {
                    repository_id: None,
                    path,
                } => format!("(missing: {path})"),
                ContextSource::Url { url, snapshot, .. } => {
                    snapshot.unwrap_or_else(|| format!("(not fetched yet: {url})"))
                }
                ContextSource::Thread { summary, stale, .. } => {
                    out_of_date = stale && summary.is_some();
                    summary.unwrap_or_else(|| "(not summarized yet)".to_owned())
                }
            };
            PromptContext {
                kind: item.kind,
                title: item.title,
                content,
                stale: out_of_date,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{ChatId, ContextCreator, ContextItemId, ProjectId, UnixMillis};

    use super::*;

    #[test]
    fn each_source_resolves_to_its_text_or_a_placeholder() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("here.md"), "From the worktree.")?;
        let repository = RepositoryId::new_v7();
        let file = |repository_id, path: &str| ContextSource::RepoFile {
            repository_id,
            path: path.to_owned(),
        };
        let authored = |body: &str, has_image| ContextSource::Authored {
            body: body.to_owned(),
            has_image,
        };
        let url = |snapshot: Option<&str>| ContextSource::Url {
            url: "https://a.b".to_owned(),
            snapshot: snapshot.map(str::to_owned),
            fetched_at: None,
            fetch_error: None,
        };
        // Its chat is gone, which changes nothing: the summary is still used.
        let thread = |summary: Option<&str>| ContextSource::Thread {
            chat_id: ChatId::new_v7(),
            summary: summary.map(str::to_owned),
            summarized_at: None,
            stale: true,
            source_deleted: true,
            summarizing: false,
            summary_error: None,
        };
        let cases = [
            (authored("Body.", false), "Body.", false),
            (authored("Caption.", true), "Caption.", false),
            (
                authored(" ", true),
                "(an image, which is not shown here)",
                false,
            ),
            (
                file(Some(repository), "here.md"),
                "From the worktree.",
                false,
            ),
            (
                file(Some(repository), "gone.md"),
                "(missing: gone.md)",
                false,
            ),
            (file(None, "here.md"), "(missing: here.md)", false),
            (
                file(Some(RepositoryId::new_v7()), "here.md"),
                "(in another repository of the project: here.md)",
                false,
            ),
            (url(Some("Page.")), "Page.", false),
            (url(None), "(not fetched yet: https://a.b)", false),
            (thread(Some("We agreed.")), "We agreed.", true),
            (thread(None), "(not summarized yet)", false),
        ];
        for (source, content, stale) in cases {
            let kind = if matches!(source, ContextSource::Thread { .. }) {
                ContextKind::Thread
            } else {
                ContextKind::Design
            };
            let item = ContextItem {
                id: ContextItemId::new_v7(),
                project_id: ProjectId::new_v7(),
                kind,
                title: "Title".to_owned(),
                source,
                feeds_plans: true,
                created_by: ContextCreator::User,
                sort_order: 0,
                created_at: UnixMillis(0),
                updated_at: UnixMillis(0),
            };
            assert_eq!(
                resolve_context(vec![item], repository, dir.path()),
                [PromptContext {
                    kind,
                    title: "Title".to_owned(),
                    content: content.to_owned(),
                    stale,
                }]
            );
        }
        Ok(())
    }
}
