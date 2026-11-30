//! Pure mapping rules from v1 values to v2 values. No I/O, so each rule is unit-tested.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::v1;

/// Statuses a v2 plan or task may have.
const STATUSES: &[&str] = &[
    "BACKLOG",
    "BLOCKED",
    "CANCELED",
    "COMPLETED",
    "IN_PROGRESS",
    "PENDING",
    "PROMOTED",
    "QUEUED",
    "SKIPPED",
];

/// v2's plan or task status for a v1 one. v1's `SCHEDULED` (a plan waiting for a scheduled time)
/// has no v2 counterpart and becomes `PENDING`; a status v2 does not know is not guessed at.
pub(crate) fn status(v1: &str) -> Option<&'static str> {
    if v1 == "SCHEDULED" {
        return Some("PENDING");
    }
    STATUSES.iter().copied().find(|known| *known == v1)
}

/// A plan run's v2 status, whether it is settled, and the reason v2 records when the import
/// changed it. A run v1 still shows unsettled is imported as `STALE`: the OT Loop in v2 does not
/// adopt a v1 run, and an open run would look like live work to the daemon. The next import
/// corrects it once v1 settles the run.
pub(crate) fn run_status(v1: &str, reason: Option<&str>) -> (&'static str, Option<String>) {
    match v1 {
        "COMPLETED" => ("COMPLETED", reason.map(str::to_owned)),
        "FAILED" => ("FAILED", reason.map(str::to_owned)),
        "CANCELLED" | "CANCELED" => ("CANCELLED", reason.map(str::to_owned)),
        "STALE" => ("STALE", reason.map(str::to_owned)),
        open => (
            "STALE",
            Some(format!(
                "v1 run was {open} when imported; v2 does not adopt v1 runs"
            )),
        ),
    }
}

/// A task's requirements as JSON array text, its items kept as v1 stored them (strings, or
/// structured values); anything but an array is an empty one.
pub(crate) fn requirements(text: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) if value.is_array() => value.to_string(),
        _ => "[]".to_owned(),
    }
}

/// `text` if it is valid JSON, else None.
pub(crate) fn json_text(text: Option<&str>) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text?).ok()?;
    Some(value.to_string())
}

/// A v1 `owner/name` as a lookup key.
pub(crate) fn repo_key(name: &str) -> String {
    name.trim().trim_matches('/').to_lowercase()
}

/// The `owner/name` of a normalized remote URL (`https://github.com/owner/name`).
pub(crate) fn repo_key_of_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let (_, path) = rest.split_once('/')?;
    Some(repo_key(path.trim_end_matches(".git")))
}

/// What a v1 ledger artifact is in v2: a commit or pull request that shipped.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Shipped {
    /// `git_commit` or `pull_request`.
    pub kind: &'static str,
    /// The repository as `owner/name`, lower-cased.
    pub repo: String,
    /// The sha, or the pull request number as text.
    pub key: String,
    pub sha: Option<String>,
    pub pr_number: Option<i64>,
}

/// Classify a v1 artifact. v2's ledger is what shipped (a commit that landed on the default branch,
/// a merged pull request), so work commits (`created`), open and closed pull requests, and v1's
/// own bookkeeping artifacts (`status_change`, `plan_promotion`) are not carried over.
pub(crate) fn shipped(artifact: &v1::Artifact) -> Result<Shipped, String> {
    let payload: serde_json::Value =
        serde_json::from_str(&artifact.payload).map_err(|_| "payload is not JSON".to_owned())?;
    let text = |field: &str| {
        payload
            .get(field)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let lifecycle = artifact.lifecycle.as_deref().unwrap_or("none");
    match (artifact.kind.as_str(), lifecycle) {
        ("git_commit", "landed") => {
            let repo = text("repo").ok_or("commit names no repository")?;
            // `landedSha` is the commit on the default branch (the squash); `sha` is the work
            // commit it came from. Footers are read from the landed one.
            let sha = text("landedSha")
                .or_else(|| text("sha"))
                .ok_or("commit has no sha")?
                .to_lowercase();
            Ok(Shipped {
                kind: "git_commit",
                repo: repo_key(&repo),
                key: sha.clone(),
                sha: Some(sha),
                pr_number: None,
            })
        }
        ("pull_request", "merged") => {
            let repo = text("repo").ok_or("pull request names no repository")?;
            let number = payload
                .get("number")
                .and_then(serde_json::Value::as_i64)
                .filter(|number| *number > 0)
                .ok_or("pull request has no number")?;
            Ok(Shipped {
                kind: "pull_request",
                repo: repo_key(&repo),
                key: number.to_string(),
                sha: None,
                pr_number: Some(number),
            })
        }
        ("git_commit", other) => Err(format!(
            "commit not landed (lifecycle {other}): a work commit"
        )),
        ("pull_request", other) => Err(format!("pull request not merged (lifecycle {other})")),
        (other, _) => Err(format!("not a commit or pull request ({other})")),
    }
}

/// A v1 work session turned into v2 work sessions: v2 records the span in which an agent works on
/// one task, so a v1 session becomes one row per task among its subjects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionRow {
    /// The session's id for its first task; the subject's own id for any further one, so every
    /// row keeps a v1 UUID and a re-run finds the same row.
    pub id: String,
    pub plan_id: String,
    pub task_id: String,
}

/// The v2 rows of one v1 session, or why it has none. `tasks` maps each importable task to its
/// plan. Subjects are taken in attach order (then id), one row per distinct task.
pub(crate) fn session_rows(
    session_id: &str,
    subjects: &[&v1::Subject],
    tasks: &HashMap<String, String>,
) -> Result<Vec<SessionRow>, &'static str> {
    let mut ordered: Vec<&&v1::Subject> = subjects.iter().collect();
    ordered.sort_by(|a, b| (a.attached_at, &a.id).cmp(&(b.attached_at, &b.id)));
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut had_task = false;
    let mut mismatch = false;
    for subject in ordered {
        let Some(task_id) = &subject.task_id else {
            continue;
        };
        had_task = true;
        match tasks.get(task_id) {
            Some(plan) if *plan == subject.plan_id => {}
            Some(_) => {
                mismatch = true;
                continue;
            }
            None => continue,
        }
        if !seen.insert(task_id.clone()) {
            continue;
        }
        rows.push(SessionRow {
            id: if rows.is_empty() {
                session_id.to_owned()
            } else {
                subject.id.clone()
            },
            plan_id: subject.plan_id.clone(),
            task_id: task_id.clone(),
        });
    }
    if !rows.is_empty() {
        Ok(rows)
    } else if !had_task {
        Err("no task subject (v2 sessions are per task)")
    } else if mismatch {
        Err("subject names a plan other than its task's")
    } else {
        Err("its tasks were not imported")
    }
}

/// Index a slice by a key, keeping the first of equal keys.
pub(crate) fn group_by<T, K: Ord + Clone>(
    items: &[T],
    key: impl Fn(&T) -> K,
) -> BTreeMap<K, Vec<&T>> {
    let mut groups: BTreeMap<K, Vec<&T>> = BTreeMap::new();
    for item in items {
        groups.entry(key(item)).or_default().push(item);
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(kind: &str, lifecycle: Option<&str>, payload: &str) -> v1::Artifact {
        v1::Artifact {
            id: "a".repeat(36),
            session_id: "s".repeat(36),
            kind: kind.to_owned(),
            lifecycle: lifecycle.map(str::to_owned),
            payload: payload.to_owned(),
            produced_at: 0,
        }
    }

    #[test]
    fn statuses_map_and_unknown_ones_are_refused() {
        assert_eq!(status("COMPLETED"), Some("COMPLETED"));
        assert_eq!(status("SCHEDULED"), Some("PENDING"));
        assert_eq!(status("WEIRD"), None);
    }

    #[test]
    fn an_unsettled_v1_run_is_imported_stale() {
        assert_eq!(run_status("COMPLETED", None), ("COMPLETED", None));
        assert_eq!(run_status("CANCELLED", None).0, "CANCELLED");
        let (status, reason) = run_status("IN_PROGRESS", None);
        assert_eq!(status, "STALE");
        assert!(reason.is_some_and(|reason| reason.contains("IN_PROGRESS")));
    }

    #[test]
    fn requirements_are_always_an_array() {
        assert_eq!(requirements(r#"["a","b"]"#), r#"["a","b"]"#);
        assert_eq!(
            requirements(r#"[{"kind":"post"},"b"]"#),
            r#"[{"kind":"post"},"b"]"#
        );
        assert_eq!(requirements(r#"{"a":1}"#), "[]");
        assert_eq!(requirements("not json"), "[]");
    }

    #[test]
    fn a_landed_commit_is_keyed_by_its_landed_sha() -> Result<(), String> {
        let landed = shipped(&artifact(
            "git_commit",
            Some("landed"),
            r#"{"repo":"OpenThrottle/Monorepo","sha":"AAA","landedSha":"BBB"}"#,
        ))?;
        assert_eq!(landed.repo, "openthrottle/monorepo");
        assert_eq!(landed.key, "bbb");
        assert_eq!(landed.sha.as_deref(), Some("bbb"));
        let plain = shipped(&artifact(
            "git_commit",
            Some("landed"),
            r#"{"repo":"o/r","sha":"abc"}"#,
        ))?;
        assert_eq!(plain.key, "abc");
        Ok(())
    }

    #[test]
    fn a_merged_pull_request_is_keyed_by_number() -> Result<(), String> {
        let pr = shipped(&artifact(
            "pull_request",
            Some("merged"),
            r#"{"repo":"o/r","number":12}"#,
        ))?;
        assert_eq!(
            (pr.key.as_str(), pr.pr_number, pr.sha),
            ("12", Some(12), None)
        );
        Ok(())
    }

    #[test]
    fn what_did_not_ship_is_refused_with_a_reason() {
        for (kind, lifecycle, payload) in [
            ("git_commit", Some("created"), r#"{"repo":"o/r","sha":"a"}"#),
            ("pull_request", Some("open"), r#"{"repo":"o/r","number":1}"#),
            ("status_change", None, r#"{"to":"COMPLETED"}"#),
            ("pull_request", Some("merged"), r#"{"repo":"o/r"}"#),
        ] {
            assert!(
                shipped(&artifact(kind, lifecycle, payload)).is_err(),
                "{kind}"
            );
        }
    }

    #[test]
    fn repo_keys_agree_between_names_and_urls() {
        assert_eq!(
            repo_key_of_url("https://github.com/OpenThrottle/apex"),
            Some("openthrottle/apex".into())
        );
        assert_eq!(
            repo_key_of_url("https://github.com/o/r.git"),
            Some("o/r".into())
        );
        assert_eq!(repo_key_of_url("git@github.com:o/r"), None);
    }

    fn subject(id: &str, plan: &str, task: Option<&str>, at: i64) -> v1::Subject {
        v1::Subject {
            id: id.to_owned(),
            session_id: "s".to_owned(),
            plan_id: plan.to_owned(),
            task_id: task.map(str::to_owned),
            attached_at: at,
        }
    }

    #[test]
    fn a_session_becomes_one_row_per_task_and_keeps_its_id_on_the_first() -> Result<(), &'static str>
    {
        let tasks: HashMap<String, String> = [("t1", "p"), ("t2", "p")]
            .into_iter()
            .map(|(t, p)| (t.to_owned(), p.to_owned()))
            .collect();
        let late = subject("sub2", "p", Some("t2"), 20);
        let early = subject("sub1", "p", Some("t1"), 10);
        let dup = subject("sub3", "p", Some("t1"), 30);
        let planned = subject("sub4", "p", None, 5);
        let missing = subject("sub5", "p", Some("gone"), 6);
        let rows = session_rows("sess", &[&late, &early, &dup, &planned, &missing], &tasks)?;
        let ids: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.task_id.as_str()))
            .collect();
        assert_eq!(ids, [("sess", "t1"), ("sub2", "t2")]);
        assert!(session_rows("s", &[&planned], &tasks).is_err());
        Ok(())
    }
}
