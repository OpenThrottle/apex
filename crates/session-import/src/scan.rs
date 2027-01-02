//! The picker's rows: every reader's sessions grouped by repository. Pure given a [`FolderProbe`]
//! (what is on disk) and the registered checkouts; nothing is written.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ot_git::{Git, main_checkout, toplevel};
use ot_store::Store;
use ot_store::domain::{CheckoutKind, RepositoryId};
use tokio_util::sync::CancellationToken;

use crate::source::SessionMeta;

/// A row is preselected with this many sessions active in the window.
pub const PRESELECT_MIN_SESSIONS: usize = 3;
/// The window, in milliseconds: 30 days.
pub const PRESELECT_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// What a session's folder is on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    /// No such folder.
    Gone,
    /// A folder inside no Git working tree.
    NotGit,
    /// Inside a Git working tree whose top is `root`; `main` is the main checkout's top when
    /// `root` is a linked worktree.
    Git {
        root: PathBuf,
        main: Option<PathBuf>,
    },
}

/// Asks the machine about a folder. Kept small so tests use a fake.
pub trait FolderProbe {
    fn probe(&self, folder: &Path) -> impl Future<Output = anyhow::Result<Probe>>;
}

/// The real probe: the file system and `git`.
#[derive(Clone, Debug)]
pub struct GitProbe {
    pub git: Git,
}

impl FolderProbe for GitProbe {
    async fn probe(&self, folder: &Path) -> anyhow::Result<Probe> {
        let Ok(dir) = tokio::fs::canonicalize(folder).await else {
            return Ok(Probe::Gone);
        };
        if !dir.is_dir() {
            return Ok(Probe::Gone);
        }
        let cancel = CancellationToken::new();
        let Some(top) = toplevel(&self.git, &dir, &cancel).await? else {
            return Ok(Probe::NotGit);
        };
        let root = tokio::fs::canonicalize(&top).await.unwrap_or(top);
        let main = main_checkout(&self.git, &root, &cancel)
            .await?
            .map(|m| m.canonicalize().unwrap_or(m));
        Ok(Probe::Git { root, main })
    }
}

/// A checkout apex already knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownCheckout {
    pub path: PathBuf,
    pub repository: RepositoryId,
    pub repository_name: String,
    /// Whether it is the repository's main (primary) checkout.
    pub primary: bool,
}

/// What a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Repository,
    /// An existing folder that is not a Git repository.
    NotGit,
    /// The folder is gone ("Folders no longer on this Mac").
    Missing,
}

/// One picker row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRow {
    pub kind: RowKind,
    pub path: PathBuf,
    /// The repository's name when it is registered.
    pub repository_name: Option<String>,
    pub registered: bool,
    /// Sessions per source, by source id.
    pub sources: Vec<(String, usize)>,
    pub sessions: usize,
    /// Sessions an import would add: not imported yet.
    pub new: usize,
    /// Sessions that resume in place once imported.
    pub resumable: usize,
    /// Sessions kept as history only (subfolder, not Git, folder gone).
    pub history_only: usize,
    /// Of those, how many ran in a subfolder.
    pub subfolder: usize,
    /// Sessions active within the preselect window.
    pub recent: usize,
    pub last_active: Option<i64>,
    pub preselected: bool,
}

/// What a scan finds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// Existing folders, newest activity first.
    pub rows: Vec<PickerRow>,
    /// Folders no longer on this Mac, newest activity first; never preselected.
    pub missing: Vec<PickerRow>,
    /// Sessions that name no folder.
    pub no_folder: usize,
    /// Which row each session belongs to: (the row's path, source id, native session id). What an
    /// import of chosen rows reads. A plan run's own session is here, so the import reports it
    /// as skipped, but no row counts it.
    pub members: Vec<(PathBuf, String, String)>,
}

/// The registered checkouts, by path.
pub async fn known_checkouts(store: &Store) -> anyhow::Result<Vec<KnownCheckout>> {
    let names: HashMap<_, _> = store
        .list_repositories(true)
        .await?
        .into_iter()
        .map(|r| (r.id, r.name))
        .collect();
    Ok(store
        .list_checkouts(None)
        .await?
        .into_iter()
        .map(|c| KnownCheckout {
            path: PathBuf::from(&c.path),
            repository_name: names.get(&c.repository_id).cloned().unwrap_or_default(),
            repository: c.repository_id,
            primary: c.kind != CheckoutKind::Worktree,
        })
        .collect())
}

/// The (driver, native id) of every session already imported.
pub async fn imported_pairs(store: &Store) -> anyhow::Result<HashSet<(String, String)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT imported_driver, imported_session_id FROM chats
         WHERE imported_driver IS NOT NULL AND imported_session_id IS NOT NULL",
    )
    .fetch_all(store.pool())
    .await?;
    Ok(rows.into_iter().collect())
}

#[derive(PartialEq, Eq, Hash, Clone)]
enum Key {
    Repository(RepositoryId),
    Path(PathBuf),
}

struct Acc {
    row: PickerRow,
    by_source: BTreeMap<String, usize>,
}

/// Build the picker's rows from every source's `sessions` (source id, meta).
pub async fn scan<P: FolderProbe>(
    probe: &P,
    known: &[KnownCheckout],
    imported: &HashSet<(String, String)>,
    sessions: &[(String, SessionMeta)],
    now: i64,
) -> anyhow::Result<Scan> {
    let mut probed: HashMap<PathBuf, Probe> = HashMap::new();
    let mut rows: HashMap<Key, Acc> = HashMap::new();
    let mut no_folder = 0;
    let mut members = Vec::new();
    for (source, meta) in sessions {
        let Some(folder) = &meta.folder else {
            no_folder += usize::from(!meta.plan_run);
            continue;
        };
        if !probed.contains_key(folder) {
            probed.insert(folder.clone(), probe.probe(folder).await?);
        }
        let found = &probed[folder];
        let (key, kind, path, name, registered, resumable, subfolder) = match found {
            Probe::Gone => (
                Key::Path(folder.clone()),
                RowKind::Missing,
                folder.clone(),
                None,
                false,
                false,
                false,
            ),
            Probe::NotGit => (
                Key::Path(folder.clone()),
                RowKind::NotGit,
                folder.clone(),
                None,
                false,
                false,
                false,
            ),
            Probe::Git { root, main } => {
                let base = main.as_ref().unwrap_or(root);
                let hit = known
                    .iter()
                    .find(|k| k.path == *base)
                    .or_else(|| known.iter().find(|k| k.path == *root));
                let subfolder = folder != root;
                match hit {
                    Some(k) => {
                        let path = known
                            .iter()
                            .find(|c| c.repository == k.repository && c.primary)
                            .map_or_else(|| k.path.clone(), |c| c.path.clone());
                        (
                            Key::Repository(k.repository),
                            RowKind::Repository,
                            path,
                            Some(k.repository_name.clone()),
                            true,
                            !subfolder,
                            subfolder,
                        )
                    }
                    None => (
                        Key::Path(base.clone()),
                        RowKind::Repository,
                        base.clone(),
                        None,
                        false,
                        !subfolder,
                        subfolder,
                    ),
                }
            }
        };
        members.push((path.clone(), source.clone(), meta.native_id.clone()));
        if meta.plan_run {
            continue;
        }
        let acc = rows.entry(key).or_insert_with(|| Acc {
            row: PickerRow {
                kind,
                path,
                repository_name: name,
                registered,
                sources: Vec::new(),
                sessions: 0,
                new: 0,
                resumable: 0,
                history_only: 0,
                subfolder: 0,
                recent: 0,
                last_active: None,
                preselected: false,
            },
            by_source: BTreeMap::new(),
        });
        let row = &mut acc.row;
        *acc.by_source.entry(source.clone()).or_default() += 1;
        row.sessions += 1;
        if !imported.contains(&(source.clone(), meta.native_id.clone())) {
            row.new += 1;
        }
        if resumable {
            row.resumable += 1;
        } else {
            row.history_only += 1;
        }
        if subfolder {
            row.subfolder += 1;
        }
        if let Some(at) = meta.last_active {
            row.last_active = Some(row.last_active.map_or(at, |old| old.max(at)));
            if at >= now - PRESELECT_WINDOW_MS && at <= now {
                row.recent += 1;
            }
        }
    }
    let mut out = Scan {
        no_folder,
        members,
        ..Scan::default()
    };
    for (_, mut acc) in rows {
        acc.row.sources = acc.by_source.into_iter().collect();
        acc.row.preselected =
            acc.row.kind != RowKind::Missing && acc.row.recent >= PRESELECT_MIN_SESSIONS;
        if acc.row.kind == RowKind::Missing {
            out.missing.push(acc.row);
        } else {
            out.rows.push(acc.row);
        }
    }
    let order = |a: &PickerRow, b: &PickerRow| {
        b.last_active
            .cmp(&a.last_active)
            .then_with(|| a.path.cmp(&b.path))
    };
    out.rows.sort_by(order);
    out.missing.sort_by(order);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const NOW: i64 = 100 * DAY;

    struct Fake(HashMap<PathBuf, Probe>);

    impl FolderProbe for Fake {
        async fn probe(&self, folder: &Path) -> anyhow::Result<Probe> {
            Ok(self.0.get(folder).cloned().unwrap_or(Probe::Gone))
        }
    }

    fn git(root: &str, main: Option<&str>) -> Probe {
        Probe::Git {
            root: root.into(),
            main: main.map(Into::into),
        }
    }

    fn meta(id: &str, folder: &str, age_days: i64) -> SessionMeta {
        SessionMeta {
            native_id: id.into(),
            folder: Some(folder.into()),
            last_active: Some(NOW - age_days * DAY),
            title: None,
            plan_run: false,
            path: format!("/x/{id}.jsonl").into(),
        }
    }

    fn fake(entries: &[(&str, Probe)]) -> Fake {
        Fake(
            entries
                .iter()
                .map(|(p, v)| ((*p).into(), v.clone()))
                .collect(),
        )
    }

    async fn run(fake: &Fake, known: &[KnownCheckout], sessions: Vec<(&str, SessionMeta)>) -> Scan {
        let sessions: Vec<_> = sessions
            .into_iter()
            .map(|(s, m)| (s.to_owned(), m))
            .collect();
        scan(fake, known, &HashSet::new(), &sessions, NOW)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn two_sources_share_a_row() {
        let f = fake(&[("/r/apex", git("/r/apex", None))]);
        let s = run(
            &f,
            &[],
            vec![
                ("claude", meta("a", "/r/apex", 1)),
                ("claude", meta("b", "/r/apex", 2)),
                ("codex", meta("c", "/r/apex", 3)),
            ],
        )
        .await;
        assert_eq!(s.rows.len(), 1);
        let row = &s.rows[0];
        assert_eq!(row.sources, vec![("claude".into(), 2), ("codex".into(), 1)]);
        assert_eq!((row.sessions, row.resumable, row.registered), (3, 3, false));
        assert!(row.preselected);
    }

    #[tokio::test]
    async fn linked_worktree_folds_into_main() {
        let f = fake(&[
            ("/r/apex", git("/r/apex", None)),
            ("/w/apex-1", git("/w/apex-1", Some("/r/apex"))),
        ]);
        let s = run(
            &f,
            &[],
            vec![
                ("claude", meta("a", "/r/apex", 1)),
                ("pi", meta("b", "/w/apex-1", 2)),
            ],
        )
        .await;
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].path, PathBuf::from("/r/apex"));
        assert_eq!(s.rows[0].sessions, 2);
        assert_eq!(s.rows[0].resumable, 2);
    }

    #[tokio::test]
    async fn registered_worktree_folds_into_repository_row() {
        let repo = RepositoryId::new_v7();
        let known = [
            KnownCheckout {
                path: "/r/apex".into(),
                repository: repo,
                repository_name: "apex".into(),
                primary: true,
            },
            KnownCheckout {
                path: "/w/apex-1".into(),
                repository: repo,
                repository_name: "apex".into(),
                primary: false,
            },
        ];
        let f = fake(&[("/w/apex-1", git("/w/apex-1", Some("/r/apex")))]);
        let s = run(&f, &known, vec![("claude", meta("a", "/w/apex-1", 1))]).await;
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].path, PathBuf::from("/r/apex"));
        assert_eq!(s.rows[0].repository_name.as_deref(), Some("apex"));
        assert!(s.rows[0].registered);
    }

    #[tokio::test]
    async fn subfolder_counts_under_its_checkout_as_history() {
        let repo = RepositoryId::new_v7();
        let known = [KnownCheckout {
            path: "/r/apex".into(),
            repository: repo,
            repository_name: "apex".into(),
            primary: true,
        }];
        let f = fake(&[
            ("/r/apex", git("/r/apex", None)),
            ("/r/apex/crates/ui", git("/r/apex", None)),
        ]);
        let s = run(
            &f,
            &known,
            vec![
                ("claude", meta("a", "/r/apex", 1)),
                ("claude", meta("b", "/r/apex/crates/ui", 1)),
            ],
        )
        .await;
        assert_eq!(s.rows.len(), 1);
        let row = &s.rows[0];
        assert_eq!(
            (row.sessions, row.resumable, row.history_only, row.subfolder),
            (2, 1, 1, 1)
        );
    }

    #[tokio::test]
    async fn not_git_and_missing_folders() {
        let f = fake(&[("/notes", Probe::NotGit)]);
        let s = run(
            &f,
            &[],
            vec![
                ("claude", meta("a", "/notes", 1)),
                ("claude", meta("b", "/notes", 1)),
                ("claude", meta("c", "/notes", 1)),
                ("codex", meta("d", "/gone", 1)),
                ("codex", meta("e", "/gone", 1)),
                ("codex", meta("f", "/gone", 1)),
            ],
        )
        .await;
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].kind, RowKind::NotGit);
        assert_eq!(s.rows[0].history_only, 3);
        assert_eq!(s.missing.len(), 1);
        assert_eq!(s.missing[0].kind, RowKind::Missing);
        assert!(
            !s.missing[0].preselected,
            "a missing folder is never preselected"
        );
    }

    #[tokio::test]
    async fn preselect_boundary() {
        let f = fake(&[
            ("/r/three", git("/r/three", None)),
            ("/r/two", git("/r/two", None)),
            ("/r/old", git("/r/old", None)),
        ]);
        let s = run(
            &f,
            &[],
            vec![
                ("claude", meta("a", "/r/three", 1)),
                ("claude", meta("b", "/r/three", 5)),
                ("codex", meta("c", "/r/three", 30)),
                ("claude", meta("d", "/r/two", 1)),
                ("claude", meta("e", "/r/two", 2)),
                ("claude", meta("f", "/r/old", 1)),
                ("claude", meta("g", "/r/old", 2)),
                ("claude", meta("h", "/r/old", 31)),
            ],
        )
        .await;
        let by = |p: &str| s.rows.iter().find(|r| r.path == Path::new(p)).unwrap();
        assert!(by("/r/three").preselected, "3 in 30 days");
        assert!(!by("/r/two").preselected, "2 is not enough");
        assert!(!by("/r/old").preselected, "the 31-day-old one is outside");
    }

    #[tokio::test]
    async fn rows_sort_newest_first_and_count_new() {
        let f = fake(&[("/r/a", git("/r/a", None)), ("/r/b", git("/r/b", None))]);
        let sessions = vec![
            ("claude".to_owned(), meta("a", "/r/a", 10)),
            ("claude".to_owned(), meta("b", "/r/b", 1)),
            ("claude".to_owned(), meta("c", "/r/b", 2)),
        ];
        let imported: HashSet<_> = [("claude".to_owned(), "b".to_owned())].into();
        let s = scan(&f, &[], &imported, &sessions, NOW).await.unwrap();
        assert_eq!(s.rows[0].path, PathBuf::from("/r/b"));
        assert_eq!(s.rows[1].path, PathBuf::from("/r/a"));
        assert_eq!((s.rows[0].sessions, s.rows[0].new), (2, 1));
    }

    #[tokio::test]
    async fn a_plan_runs_session_is_a_member_but_counts_in_no_row() {
        let f = fake(&[
            ("/r/apex", git("/r/apex", None)),
            ("/w/run", git("/w/run", None)),
        ]);
        let run_of = |id: &str, folder: &str| SessionMeta {
            plan_run: true,
            ..meta(id, folder, 1)
        };
        let s = run(
            &f,
            &[],
            vec![
                ("claude", meta("a", "/r/apex", 1)),
                ("claude", run_of("b", "/r/apex")),
                ("claude", run_of("c", "/r/apex")),
                ("claude", run_of("d", "/w/run")),
            ],
        )
        .await;
        assert_eq!(s.rows.len(), 1, "a folder with only plan runs is no row");
        let row = &s.rows[0];
        assert_eq!((row.sessions, row.new, row.recent), (1, 1, 1));
        assert!(!row.preselected);
        assert_eq!(s.members.len(), 4);
    }
}
