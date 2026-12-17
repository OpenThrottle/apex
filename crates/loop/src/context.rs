//! Turning a plan's effective context items (plan 3ec070a7) into the text its task prompts carry.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ot_git::slug;
use ot_store::ContextImage;
use ot_store::domain::{
    AvatarMime, ContextItem, ContextItemId, ContextKind, ContextSource, RepositoryId,
};

use crate::context_file::{ContextFile, read_context_file};

/// Where a run's design files go, relative to its worktree. The folder ignores itself, so no
/// repository ever commits it.
pub const CONTEXT_DIR: &str = ".openthrottle/context";

/// What a visual or image design needs from the store to be written out as files.
#[derive(Clone, Debug)]
pub(crate) enum ContextMedia {
    /// A visual's HTML (`None`: it is no longer kept).
    Html(Option<String>),
    /// A design's image.
    Image(ContextImage),
}

/// Draws a visual's HTML to a PNG, the way the chat shows it. Blocking. `None` when there is no
/// renderer here or it failed: the agent then gets the HTML only.
pub trait VisualRenderer: std::fmt::Debug + Send + Sync {
    fn render_png(&self, html: &str) -> Option<Vec<u8>>;
}

/// The renderer `check_visual` uses: `ot-mcp --render-html` (macOS only; it fails elsewhere).
#[derive(Debug)]
pub struct McpVisualRenderer {
    pub command: PathBuf,
}

impl VisualRenderer for McpVisualRenderer {
    fn render_png(&self, html: &str) -> Option<Vec<u8>> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let mut child = std::process::Command::new(&self.command)
            .arg("--render-html")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let input = html.to_owned();
        // Written on its own thread, so a renderer that answers before it has read it all cannot
        // deadlock with the read below.
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output().ok()?;
        let _ = writer.join();
        (output.status.success() && !output.stdout.is_empty()).then_some(output.stdout)
    }
}

/// Remove a run's design files; the folder, and `.openthrottle` if that leaves it empty.
pub(crate) fn clear_context_files(worktree: &Path) {
    let _ = std::fs::remove_dir_all(worktree.join(CONTEXT_DIR));
    // Only an empty one goes: the repository may keep its own files there.
    let _ = std::fs::remove_dir(worktree.join(".openthrottle"));
}

/// Start the folder afresh: gone, then back with the `.gitignore` that ignores everything in it,
/// itself included, before any file is written.
fn fresh_context_dir(worktree: &Path) -> std::io::Result<PathBuf> {
    clear_context_files(worktree);
    let dir = worktree.join(CONTEXT_DIR);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(".gitignore"), "*\n")?;
    Ok(dir)
}

/// The files being written for one call of [`resolve_context`].
struct Files<'a> {
    worktree: &'a Path,
    used: HashSet<String>,
    /// The folder was made fresh and holds its `.gitignore`.
    ready: bool,
    /// How many files were written.
    written: usize,
}

impl Files<'_> {
    /// A file name stem for `title` that no other design of this run has.
    fn stem(&mut self, title: &str) -> String {
        let base = match slug(title, 40) {
            s if s.is_empty() => "design".to_owned(),
            s => s,
        };
        let mut stem = base.clone();
        let mut n = 1;
        while !self.used.insert(stem.clone()) {
            n += 1;
            stem = format!("{base}-{n}");
        }
        stem
    }

    /// Write `<stem>.<ext>`; its path relative to the worktree.
    fn put(&mut self, stem: &str, ext: &str, bytes: &[u8]) -> Option<String> {
        if !self.ready {
            fresh_context_dir(self.worktree).ok()?;
            self.ready = true;
        }
        let name = format!("{stem}.{ext}");
        std::fs::write(self.worktree.join(CONTEXT_DIR).join(&name), bytes).ok()?;
        self.written += 1;
        Some(format!("{CONTEXT_DIR}/{name}"))
    }
}

/// The text a design with files carries in its prompt: where the files are and which to read.
fn pointer(png: Option<&str>, html: Option<&str>, image: Option<&str>) -> String {
    let mut text = String::new();
    let (read, others): (&str, Vec<(&str, &str)>) = match (png, html, image) {
        (Some(png), html, _) => (
            "the PNG",
            [("PNG", Some(png)), ("HTML", html)]
                .into_iter()
                .filter_map(|(label, path)| path.map(|p| (label, p)))
                .collect(),
        ),
        (None, Some(html), _) => ("the HTML", vec![("HTML", html)]),
        (None, None, Some(image)) => ("the image", vec![("Image", image)]),
        (None, None, None) => return text,
    };
    text.push_str("Files (not inlined):\n");
    for (label, path) in others {
        text.push_str(&format!("- {label}: {path}\n"));
    }
    text.push_str(&format!("Read {read} when the task touches this design."));
    text
}

fn join(body: &str, pointer: String) -> String {
    if body.trim().is_empty() {
        pointer
    } else {
        format!("{}\n\n{pointer}", body.trim_end())
    }
}

/// A context item as a prompt carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptContext {
    pub kind: ContextKind,
    pub title: String,
    /// The item's text or, when it has none, what stands in for it: "(missing: docs/a.md)".
    pub content: String,
    /// A thread whose chat went on after its summary was written.
    pub stale: bool,
    /// The item is design files in the worktree (see [`CONTEXT_DIR`]), its content their pointer.
    pub files: bool,
}

/// Resolve `items` for a run of `repository` in `worktree`: a repository file is read from the
/// worktree, and everything else is what the item has stored. Blocking, as it reads files.
///
/// A visual's HTML and an image design are written under [`CONTEXT_DIR`] of `worktree`, and the
/// item's text points at them; the folder is rewritten on every call, so a change is picked up.
pub(crate) fn resolve_context(
    items: Vec<ContextItem>,
    repository: RepositoryId,
    worktree: &Path,
    media: &HashMap<ContextItemId, ContextMedia>,
    renderer: Option<&dyn VisualRenderer>,
) -> Vec<PromptContext> {
    let mut files = Files {
        worktree,
        used: HashSet::new(),
        ready: false,
        written: 0,
    };
    let resolved = items
        .into_iter()
        .map(|item| {
            let mut out_of_date = false;
            let before = files.written;
            let content = match item.source {
                ContextSource::Authored { body, has_image } => {
                    match media.get(&item.id).filter(|_| has_image) {
                        Some(ContextMedia::Image(image)) => {
                            let ext = match image.mime {
                                AvatarMime::Png => "png",
                                AvatarMime::Jpeg => "jpg",
                                AvatarMime::Webp => "webp",
                            };
                            let stem = files.stem(&item.title);
                            match files.put(&stem, ext, &image.bytes) {
                                Some(path) => join(&body, pointer(None, None, Some(&path))),
                                None => join(&body, "(an image that could not be written)".into()),
                            }
                        }
                        _ if has_image && body.trim().is_empty() => {
                            "(an image that could not be read)".to_owned()
                        }
                        _ => body,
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
                ContextSource::Visual { visual_id } => match media.get(&item.id) {
                    Some(ContextMedia::Html(Some(html))) => {
                        // The PNG first: the HTML is written whether or not it renders.
                        let stem = files.stem(&item.title);
                        let png = renderer
                            .and_then(|renderer| renderer.render_png(html))
                            .and_then(|bytes| files.put(&stem, "png", &bytes));
                        match files.put(&stem, "html", html.as_bytes()) {
                            Some(path) => pointer(png.as_deref(), Some(&path), None),
                            None => "(a visual that could not be written)".to_owned(),
                        }
                    }
                    _ => format!("(missing: visual {visual_id})"),
                },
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
                files: files.written > before,
            }
        })
        .collect();
    if !files.ready {
        clear_context_files(worktree);
    }
    resolved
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
                "(an image that could not be read)",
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
                owner: ProjectId::new_v7().into(),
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
                resolve_context(vec![item], repository, dir.path(), &HashMap::new(), None),
                [PromptContext {
                    kind,
                    title: "Title".to_owned(),
                    content: content.to_owned(),
                    stale,
                    files: false,
                }]
            );
        }
        Ok(())
    }

    #[derive(Debug)]
    struct FakePng;

    impl VisualRenderer for FakePng {
        fn render_png(&self, _html: &str) -> Option<Vec<u8>> {
            Some(vec![0x89, b'P', b'N', b'G'])
        }
    }

    fn design(title: &str, source: ContextSource) -> ContextItem {
        ContextItem {
            id: ContextItemId::new_v7(),
            owner: ProjectId::new_v7().into(),
            kind: ContextKind::Design,
            title: title.to_owned(),
            source,
            feeds_plans: true,
            created_by: ContextCreator::User,
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()?;
        anyhow::ensure!(out.status.success(), "git {args:?} failed");
        Ok(String::from_utf8(out.stdout)?)
    }

    #[test]
    fn a_visual_and_an_image_design_become_files_the_prompt_points_at() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        git(dir.path(), &["init", "-q"])?;
        std::fs::write(dir.path().join(".gitignore"), "target\n")?;
        git(dir.path(), &["add", "."])?;
        git(
            dir.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        )?;
        let html = "<h1>Tabs board</h1>";
        let visual = design(
            "Tabs board",
            ContextSource::Visual {
                visual_id: "ot-visual:abc".to_owned(),
            },
        );
        let picture = design(
            "Picture",
            ContextSource::Authored {
                body: String::new(),
                has_image: true,
            },
        );
        let media = HashMap::from([
            (visual.id, ContextMedia::Html(Some(html.to_owned()))),
            (
                picture.id,
                ContextMedia::Image(ContextImage {
                    mime: AvatarMime::Jpeg,
                    bytes: vec![1, 2, 3],
                }),
            ),
        ]);
        let resolved = resolve_context(
            vec![visual, picture],
            RepositoryId::new_v7(),
            dir.path(),
            &media,
            Some(&FakePng),
        );
        let folder = dir.path().join(CONTEXT_DIR);
        assert_eq!(std::fs::read_to_string(folder.join(".gitignore"))?, "*\n");
        assert_eq!(
            std::fs::read_to_string(folder.join("tabs-board.html"))?,
            html
        );
        assert!(folder.join("tabs-board.png").is_file());
        assert_eq!(std::fs::read(folder.join("picture.jpg"))?, [1, 2, 3]);
        assert_eq!(
            resolved[0].content,
            "Files (not inlined):\n- PNG: .openthrottle/context/tabs-board.png\n\
             - HTML: .openthrottle/context/tabs-board.html\n\
             Read the PNG when the task touches this design."
        );
        assert!(!resolved[0].content.contains("<h1>"));
        assert_eq!(
            resolved[1].content,
            "Files (not inlined):\n- Image: .openthrottle/context/picture.jpg\n\
             Read the image when the task touches this design."
        );
        // The repository's own .gitignore says nothing of the folder, and the tree stays clean.
        assert_eq!(git(dir.path(), &["status", "--porcelain"])?, "");
        // Cleared when the run settles.
        clear_context_files(dir.path());
        assert!(!folder.exists());
        Ok(())
    }

    #[test]
    fn without_a_renderer_a_visual_is_html_only_and_two_titles_do_not_collide() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let a = design(
            "Same",
            ContextSource::Visual {
                visual_id: "a".to_owned(),
            },
        );
        let b = design(
            "Same",
            ContextSource::Visual {
                visual_id: "b".to_owned(),
            },
        );
        let media = HashMap::from([
            (a.id, ContextMedia::Html(Some("<p>a</p>".to_owned()))),
            (b.id, ContextMedia::Html(Some("<p>b</p>".to_owned()))),
        ]);
        let resolved =
            resolve_context(vec![a, b], RepositoryId::new_v7(), dir.path(), &media, None);
        assert_eq!(
            resolved[0].content,
            "Files (not inlined):\n- HTML: .openthrottle/context/same.html\n\
             Read the HTML when the task touches this design."
        );
        assert!(resolved[1].content.contains("same-2.html"));
        // No design, no folder: a stale one from an earlier task goes.
        let again = resolve_context(
            Vec::new(),
            RepositoryId::new_v7(),
            dir.path(),
            &HashMap::new(),
            None,
        );
        assert!(again.is_empty());
        assert!(!dir.path().join(CONTEXT_DIR).exists());
        Ok(())
    }
}
