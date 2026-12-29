//! Import a Vibe Kanban export (the zip its sunset page offers, `vibe-kanban-export-<date>.zip`,
//! BloopAI/vibe-kanban PR #3344 and #3387) into apex. A user runs it on purpose (`ot import
//! vibe-kanban <export>`); nothing reads a VK export on its own.
//!
//! # The export
//!
//! A zip of CSV files (`crates/remote/src/routes/export.rs` in VK): `projects.csv` (`Name,
//! Created, Updated`), `issues.csv` (`Issue ID, Title, Description, Status, Priority, Project,
//! Assignee(s), Creator, Created, Updated, Start Date, Due Date, Completed, Parent Issue`),
//! `users.csv`, and with attachments an `attachments.csv` plus `attachments/<issue>/<file>`. A
//! status is the project's own status *name* (VK's defaults: Backlog, To do, In progress, In
//! review, Done, Cancelled), not an enum. The export carries **no issue relations**: VK's
//! `blocking` links are not in it, so none can be imported; the parent link is.
//!
//! # Mapping
//!
//! * A VK project becomes an apex project of that name (an existing one of the same name, any
//!   case, is reused) holding one plan titled like it, tagged `vibe-kanban`.
//! * An issue becomes a task. Status: Backlog → `BACKLOG`; To do → `PENDING`; In progress and In
//!   review → `IN_PROGRESS` (apex has no review status); Done → `COMPLETED`; Cancelled →
//!   `CANCELED`. An unknown name is `PENDING` and counted in the report.
//! * `Parent Issue` becomes `parent_task_id`. The rest (Issue ID, priority, assignees, creator,
//!   dates) is kept as a footer on the task's description.
//! * The plan is `COMPLETED` when it has tasks and all are done or cancelled, else `PENDING`.
//! * Re-running skips a project whose plan already exists: it never duplicates or overwrites.
//! * Attachments are not imported.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, bail};
use ot_store::Store;
use ot_store::domain::{
    NewPlan, NewPlanTag, NewProject, NewTask, PlanDraft, PlanId, TaskDraft, TaskId, WorkStatus,
};

/// The tag every imported plan carries.
pub const TAG: &str = "vibe-kanban";

/// What an import did, for the report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub projects: usize,
    pub projects_skipped: usize,
    pub plans: usize,
    pub tasks: usize,
    /// Tasks per apex status.
    pub by_status: Vec<(WorkStatus, usize)>,
    /// Tasks given a parent task.
    pub parented: usize,
    /// Issues left out, by reason.
    pub skipped: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "projects: {} imported, {} skipped (already imported)",
            self.projects, self.projects_skipped
        )?;
        writeln!(f, "plans: {}", self.plans)?;
        writeln!(
            f,
            "tasks: {} ({} with a parent task)",
            self.tasks, self.parented
        )?;
        for (status, n) in &self.by_status {
            writeln!(f, "    {:<12} {n}", status.as_str())?;
        }
        for (reason, n) in &self.skipped {
            writeln!(f, "    skipped {n:>5}  {reason}")?;
        }
        for warning in &self.warnings {
            writeln!(f, "warning: {warning}")?;
        }
        Ok(())
    }
}

/// One `issues.csv` row, the columns the import uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Issue {
    id: String,
    title: String,
    description: String,
    status: String,
    priority: String,
    project: String,
    assignees: String,
    creator: String,
    created: String,
    due: String,
    parent: String,
}

/// The export's files by name (`issues.csv`, `projects.csv`), from a `.zip` or a folder.
fn read_files(path: &Path) -> anyhow::Result<HashMap<String, Vec<u8>>> {
    const WANTED: [&str; 2] = ["issues.csv", "projects.csv"];
    let mut files = HashMap::new();
    if path.is_dir() {
        for name in WANTED {
            let file = path.join(name);
            if file.is_file() {
                files.insert(name.to_owned(), std::fs::read(&file)?);
            }
        }
    } else {
        let bytes =
            std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        for (name, data) in unzip(&bytes, &WANTED)? {
            files.insert(name, data);
        }
    }
    Ok(files)
}

fn le16(b: &[u8], at: usize) -> anyhow::Result<usize> {
    let s = b.get(at..at + 2).context("truncated zip")?;
    Ok(usize::from(u16::from_le_bytes([s[0], s[1]])))
}

fn le32(b: &[u8], at: usize) -> anyhow::Result<usize> {
    let s = b.get(at..at + 4).context("truncated zip")?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

/// The named top-level entries of a zip (stored or deflated), read through its central directory.
fn unzip(zip: &[u8], wanted: &[&str]) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let eocd = zip
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .context("not a zip file (no end-of-directory record)")?;
    let count = le16(zip, eocd + 10)?;
    let mut at = le32(zip, eocd + 16)?;
    let mut out = Vec::new();
    for _ in 0..count {
        if zip.get(at..at + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            bail!("corrupt zip central directory");
        }
        let method = le16(zip, at + 10)?;
        let compressed = le32(zip, at + 20)?;
        let name_len = le16(zip, at + 28)?;
        let extra_len = le16(zip, at + 30)?;
        let comment_len = le16(zip, at + 32)?;
        let local = le32(zip, at + 42)?;
        let name = String::from_utf8_lossy(
            zip.get(at + 46..at + 46 + name_len)
                .context("truncated zip")?,
        )
        .into_owned();
        at += 46 + name_len + extra_len + comment_len;
        if !wanted.contains(&name.as_str()) {
            continue;
        }
        let data_at = local + 30 + le16(zip, local + 26)? + le16(zip, local + 28)?;
        let raw = zip
            .get(data_at..data_at + compressed)
            .context("truncated zip")?;
        let data = match method {
            0 => raw.to_vec(),
            8 => {
                let mut data = Vec::new();
                flate2::read::DeflateDecoder::new(raw)
                    .read_to_end(&mut data)
                    .with_context(|| format!("cannot inflate {name}"))?;
                data
            }
            other => bail!("{name} uses zip compression method {other}, which is not supported"),
        };
        out.push((name, data));
    }
    Ok(out)
}

/// RFC 4180: quoted fields with `""` escapes and embedded newlines, `\n` or `\r\n` rows.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut any) = (false, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        any = true;
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            (false, c) => field.push(c),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Rows as maps by header, so a column VK adds or reorders does not matter.
fn records(text: &str) -> Vec<HashMap<String, String>> {
    let mut rows = parse_csv(text).into_iter();
    let Some(header) = rows.next() else {
        return Vec::new();
    };
    rows.map(|row| header.iter().cloned().zip(row).collect())
        .collect()
}

fn issues_from(text: &str) -> Vec<Issue> {
    records(text)
        .into_iter()
        .map(|mut r| {
            let mut take = |k: &str| r.remove(k).unwrap_or_default();
            Issue {
                id: take("Issue ID"),
                title: take("Title"),
                description: take("Description"),
                status: take("Status"),
                priority: take("Priority"),
                project: take("Project"),
                assignees: take("Assignee(s)"),
                creator: take("Creator"),
                created: take("Created"),
                due: take("Due Date"),
                parent: take("Parent Issue"),
            }
        })
        .collect()
}

/// A VK status name to apex's status; `None` for a name it does not know.
fn map_status(name: &str) -> Option<WorkStatus> {
    let key: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    match key.as_str() {
        "backlog" => Some(WorkStatus::Backlog),
        "todo" => Some(WorkStatus::Pending),
        "inprogress" | "inreview" => Some(WorkStatus::InProgress),
        "done" => Some(WorkStatus::Completed),
        "cancelled" | "canceled" => Some(WorkStatus::Canceled),
        _ => None,
    }
}

fn description(issue: &Issue) -> String {
    let mut text = issue.description.trim().to_owned();
    let mut meta = vec![format!("Imported from Vibe Kanban issue {}", issue.id)];
    for (label, value) in [
        ("Status", &issue.status),
        ("Priority", &issue.priority),
        ("Assignees", &issue.assignees),
        ("Creator", &issue.creator),
        ("Created", &issue.created),
        ("Due", &issue.due),
    ] {
        if !value.trim().is_empty() {
            meta.push(format!("{label}: {}", value.trim()));
        }
    }
    if !text.is_empty() {
        text.push_str("\n\n---\n");
    }
    text.push_str(&meta.join("\n"));
    text
}

/// Open (creating and migrating if needed) the SQLite file at `db` and import the export into it.
pub async fn import_into(db: &Path, path: &Path) -> anyhow::Result<Report> {
    let store = Store::open(db)
        .await
        .with_context(|| format!("cannot open {}", db.display()))?;
    import(&store, path).await
}

/// Import the export at `path` (a `.zip`, or a folder holding its CSV files) into `store`.
pub async fn import(store: &Store, path: &Path) -> anyhow::Result<Report> {
    let files = read_files(path)?;
    let issues_csv = files
        .get("issues.csv")
        .context("no issues.csv: this is not a Vibe Kanban export")?;
    let issues = issues_from(&String::from_utf8_lossy(issues_csv));
    let mut names: Vec<String> = files
        .get("projects.csv")
        .map(|b| records(&String::from_utf8_lossy(b)))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut r| r.remove("Name"))
        .collect();
    for issue in &issues {
        if !names.contains(&issue.project) {
            names.push(issue.project.clone());
        }
    }
    names.retain(|n| !n.trim().is_empty());

    let mut report = Report::default();
    let mut counts: HashMap<WorkStatus, usize> = HashMap::new();
    let mut unknown: HashMap<String, usize> = HashMap::new();
    let mut projects = store.list_projects(true).await?;
    let mut orphans = 0usize;
    for name in &names {
        let name = name.trim();
        let existing = projects
            .iter()
            .find(|p| p.project.name.eq_ignore_ascii_case(name))
            .map(|p| p.project.id);
        if let Some(id) = existing
            && store
                .list_plans_in_project(id)
                .await?
                .iter()
                .any(|p| p.title == name)
        {
            report.projects_skipped += 1;
            continue;
        }
        let project = match existing {
            Some(id) => id,
            None => {
                let created = store
                    .create_project(NewProject {
                        id: None,
                        name: name.to_owned(),
                        description: None,
                        abbreviation: None,
                        color: None,
                    })
                    .await?;
                projects.push(created.clone());
                report.projects += 1;
                created.project.id
            }
        };
        let mine: Vec<&Issue> = issues.iter().filter(|i| i.project.trim() == name).collect();
        let plan_id = PlanId::new_v7();
        let ids: HashMap<&str, TaskId> = mine
            .iter()
            .map(|i| (i.id.as_str(), TaskId::new_v7()))
            .collect();
        let mut drafts = Vec::new();
        let mut parented = 0;
        for issue in &mine {
            if issue.title.trim().is_empty() {
                orphans += 1;
                continue;
            }
            let status = map_status(&issue.status).unwrap_or_else(|| {
                *unknown.entry(issue.status.clone()).or_default() += 1;
                WorkStatus::Pending
            });
            *counts.entry(status).or_default() += 1;
            let parent = ids.get(issue.parent.as_str()).copied();
            parented += usize::from(parent.is_some());
            let mut task = NewTask::new(plan_id, issue.title.trim());
            task.id = ids.get(issue.id.as_str()).copied();
            task.description = Some(description(issue));
            task.parent_task_id = parent;
            drafts.push(TaskDraft {
                task,
                status: Some(status),
                summary: None,
            });
        }
        let all_closed = !drafts.is_empty()
            && drafts
                .iter()
                .all(|d| matches!(d.status, Some(WorkStatus::Completed | WorkStatus::Canceled)));
        store
            .create_plans(vec![PlanDraft {
                plan: NewPlan {
                    id: Some(plan_id),
                    title: name.to_owned(),
                    description: Some(format!(
                        "Imported from a Vibe Kanban export ({} issues).",
                        mine.len()
                    )),
                    author: "vibe-kanban-import".to_owned(),
                    category: "feature".to_owned(),
                    assignee: None,
                    run_config: None,
                    job_run_hooks: None,
                    repository_id: None,
                    project_id: Some(project),
                    tags: vec![NewPlanTag::new(TAG)],
                },
                status: Some(if all_closed {
                    WorkStatus::Completed
                } else {
                    WorkStatus::Pending
                }),
                summary: None,
            }])
            .await?;
        report.plans += 1;
        report.tasks += drafts.len();
        report.parented += parented;
        store.create_tasks(drafts).await?;
    }
    report.by_status = WorkStatus::ALL
        .iter()
        .filter_map(|s| counts.get(s).map(|n| (*s, *n)))
        .collect();
    if orphans > 0 {
        report
            .skipped
            .push(("issue with no title".to_owned(), orphans));
    }
    let issues_without_project = issues
        .iter()
        .filter(|i| i.project.trim().is_empty())
        .count();
    if issues_without_project > 0 {
        report
            .skipped
            .push(("issue with no project".to_owned(), issues_without_project));
    }
    for (name, n) in unknown {
        report.warnings.push(format!(
            "{n} issue(s) with unknown status {name:?} imported as PENDING"
        ));
    }
    report
        .warnings
        .push("the export has no issue relations, so no `blocking` links were imported".to_owned());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUES: &str = "Issue ID,Title,Description,Status,Priority,Project,Assignee(s),Creator,Created,Updated,Start Date,Due Date,Completed,Parent Issue\r\n\
A-1,Set up CI,\"Use \"\"nextest\"\",\nthen deny\",Done,High,Alpha,Ann,Bob,2026-01-01T00:00:00+00:00,,,,,\r\n\
A-2,Write docs,,In review,,Alpha,,,,,,,,A-1\n\
A-3,Old idea,,Cancelled,,Alpha,,,,,,,,\n\
A-4,Odd,,Waiting,,Alpha,,,,,,,,\n\
B-1,Only task,,To do,,Beta,,,,,,,,\n";
    const PROJECTS: &str = "Name,Created,Updated\nAlpha,x,y\nBeta,x,y\nEmpty,x,y\n";

    fn dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("issues.csv"), ISSUES).unwrap();
        std::fs::write(dir.path().join("projects.csv"), PROJECTS).unwrap();
        dir
    }

    #[test]
    fn csv_handles_quotes_and_newlines() {
        let rows = parse_csv(ISSUES);
        assert_eq!(rows[1][2], "Use \"nextest\",\nthen deny");
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[2][13], "A-1");
    }

    #[test]
    fn statuses_map() {
        assert_eq!(map_status("In review"), Some(WorkStatus::InProgress));
        assert_eq!(map_status("To do"), Some(WorkStatus::Pending));
        assert_eq!(map_status("Cancelled"), Some(WorkStatus::Canceled));
        assert_eq!(map_status("Waiting"), None);
    }

    #[test]
    fn stored_zip_entries_are_read() {
        // One stored entry "issues.csv" = "hi", built by hand.
        let le = |n: usize, width: usize| n.to_le_bytes()[..width].to_vec();
        let mut z = b"PK\x03\x04".to_vec();
        // version, flags, method, time, date, crc, compressed, size, name length, extra length
        z.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend(le(2, 4));
        z.extend(le(2, 4));
        z.extend(le(10, 2));
        z.extend(le(0, 2));
        z.extend(b"issues.csvhi");
        let cd = z.len();
        z.extend(b"PK\x01\x02");
        // made by, needed, flags, method, time, date, crc
        z.extend([20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend(le(2, 4));
        z.extend(le(2, 4));
        z.extend(le(10, 2));
        // extra, comment, disk, internal attrs, external attrs, local header offset
        z.extend([0; 2 + 2 + 2 + 2 + 4 + 4]);
        z.extend(b"issues.csv");
        let end = z.len();
        z.extend(b"PK\x05\x06");
        z.extend([0, 0, 0, 0, 1, 0, 1, 0]);
        z.extend(le(end - cd, 4));
        z.extend(le(cd, 4));
        z.extend([0, 0]);
        let got = unzip(&z, &["issues.csv"]).unwrap();
        assert_eq!(got, vec![("issues.csv".to_owned(), b"hi".to_vec())]);
    }

    #[tokio::test]
    async fn imports_projects_as_plans_and_issues_as_tasks_once() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::open(&tmp.path().join("otd.db")).await?;
        let export = dir();
        let report = import(&store, export.path()).await?;
        assert_eq!((report.projects, report.plans, report.tasks), (3, 3, 5));
        assert_eq!(report.parented, 1);
        let plans = store.list_plans().await?;
        let alpha = plans.iter().find(|p| p.title == "Alpha").unwrap();
        let tasks = store.list_tasks(alpha.id).await?;
        assert_eq!(tasks.len(), 4);
        let docs = tasks.iter().find(|t| t.title == "Write docs").unwrap();
        let ci = tasks.iter().find(|t| t.title == "Set up CI").unwrap();
        assert_eq!(docs.parent_task_id, Some(ci.id));
        assert_eq!(docs.status, WorkStatus::InProgress);
        assert_eq!(ci.status, WorkStatus::Completed);
        assert!(
            ci.description
                .as_deref()
                .unwrap()
                .contains("Priority: High")
        );
        let again = import(&store, export.path()).await?;
        assert_eq!(
            (again.projects_skipped, again.plans, again.tasks),
            (3, 0, 0)
        );
        Ok(())
    }
}
