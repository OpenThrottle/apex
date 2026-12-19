//! The caveats at the end of a task's final reply: three fixed headings, `Not verified:`,
//! `Decided without the user:` and `Obstacles:`, each followed by bullets or `None` (OT plan 01a26736). Plain text,
//! like the blocked reply (see [`crate::blocked`]), so it works on every driver. A decision whose
//! text starts `[trust]` is a trust call.

use ot_store::domain::{ArtifactKind, Decision, Reported, Task, TaskCaveats, WorkArtifact};

/// What a task that needs a screenshot and has none is listed as not verifying.
pub(crate) const NO_SCREENSHOT: &str = "no screenshot was recorded";

/// The `Not verified:` heading's label.
const NOT_VERIFIED: &str = "Not verified";
/// The `Decided without the user:` heading's label.
const DECIDED: &str = "Decided without the user";
/// The `Obstacles:` heading's label.
const OBSTACLES: &str = "Obstacles";
/// The prefix that marks a decision as a trust call.
const TRUST: &str = "[trust]";

/// Which heading a line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heading {
    NotVerified,
    Decided,
    Obstacles,
}

/// The caveats `reply` reports. A heading that is missing is [`Reported::NotReported`]; when one
/// appears more than once, the last wins, as the headings end the reply.
pub(crate) fn caveats(reply: &str) -> TaskCaveats {
    let mut not_verified = Reported::NotReported;
    let mut decided = Reported::NotReported;
    let mut obstacles = Reported::NotReported;
    let lines: Vec<&str> = reply.lines().collect();
    let mut at = 0;
    while at < lines.len() {
        let Some((heading, inline)) = heading_of(lines[at]) else {
            at += 1;
            continue;
        };
        let (items, next) = section(inline, &lines[at + 1..]);
        at += 1 + next;
        match heading {
            Heading::NotVerified => not_verified = items,
            Heading::Obstacles => obstacles = items,
            Heading::Decided => {
                decided = match items {
                    Reported::Items(items) => {
                        Reported::Items(items.iter().map(|item| decision(item)).collect())
                    }
                    Reported::Nothing => Reported::Nothing,
                    Reported::NotReported => Reported::NotReported,
                }
            }
        }
    }
    TaskCaveats {
        not_verified,
        decided,
        obstacles,
    }
}

/// `latest`, with what `earlier` reported under a heading `latest` is missing: a fix turn's short
/// reply does not lose what the task's own reply said.
pub(crate) fn merged(latest: TaskCaveats, earlier: Option<TaskCaveats>) -> TaskCaveats {
    let Some(earlier) = earlier else {
        return latest;
    };
    TaskCaveats {
        not_verified: or(latest.not_verified, earlier.not_verified),
        decided: or(latest.decided, earlier.decided),
        obstacles: or(latest.obstacles, earlier.obstacles),
    }
}

/// The caveats of a task at its end, with [`NO_SCREENSHOT`] added to what it did not verify when
/// its `requirements` ask for a screenshot ([`Task::needs_screenshot`]) and `artifacts` (the
/// task's) hold none. `None` when nothing changes: the task does not need one, has one, or already
/// lists the item. The task does not fail for it; the pull request lists it.
pub(crate) fn screenshot_caveat(
    task: &Task,
    artifacts: &[WorkArtifact],
    reported: Option<&TaskCaveats>,
) -> Option<TaskCaveats> {
    if !task.needs_screenshot()
        || artifacts
            .iter()
            .any(|artifact| artifact.kind == ArtifactKind::Screenshot)
    {
        return None;
    }
    let mut caveats = reported.cloned().unwrap_or(TaskCaveats {
        not_verified: Reported::NotReported,
        decided: Reported::NotReported,
        obstacles: Reported::NotReported,
    });
    let mut items = caveats.not_verified.items().to_vec();
    if items.iter().any(|item| item == NO_SCREENSHOT) {
        return None;
    }
    items.push(NO_SCREENSHOT.to_owned());
    caveats.not_verified = Reported::Items(items);
    Some(caveats)
}

fn or<T>(latest: Reported<T>, earlier: Reported<T>) -> Reported<T> {
    if latest.is_reported() {
        latest
    } else {
        earlier
    }
}

/// The heading `line` is and what follows its colon on the same line, tolerating a Markdown
/// heading mark, emphasis around the label or the whole line, and any letter case:
/// `**Not verified:**`, `**Not verified**:`, `## Not verified:` and `**Not verified: None**`.
fn heading_of(line: &str) -> Option<(Heading, &str)> {
    let line = line.trim().trim_start_matches('#').trim_start();
    let text = line.trim_start_matches(['*', '_']);
    let mark = &line[..line.len() - text.len()];
    let (heading, after) = [
        (Heading::NotVerified, NOT_VERIFIED),
        (Heading::Decided, DECIDED),
        (Heading::Obstacles, OBSTACLES),
    ]
    .into_iter()
    .find_map(|(heading, label)| {
        let head = text.get(..label.len())?;
        head.eq_ignore_ascii_case(label)
            .then(|| (heading, &text[label.len()..]))
    })?;
    let rest = match after.strip_prefix(':') {
        Some(rest) => rest
            .strip_prefix(mark)
            .or_else(|| rest.strip_suffix(mark))
            .unwrap_or(rest),
        None => after.strip_prefix(mark)?.strip_prefix(':')?,
    };
    Some((heading, rest.trim()))
}

/// The items of the section whose heading had `inline` after its colon, read from `lines` (the
/// lines after the heading), and how many of them it took. It ends at the next heading or at the
/// first line after its items that is neither a bullet nor indented under one.
fn section(inline: &str, lines: &[&str]) -> (Reported<String>, usize) {
    if !inline.is_empty() {
        let items = if is_none(inline) {
            Reported::Nothing
        } else {
            Reported::Items(vec![inline.to_owned()])
        };
        return (items, 0);
    }
    let mut items: Vec<String> = Vec::new();
    let mut none = false;
    let mut taken = 0;
    for line in lines {
        if heading_of(line).is_some() {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            taken += 1;
            continue;
        }
        if let Some(item) = bullet(trimmed) {
            if is_none(item) && items.is_empty() {
                none = true;
            } else if !item.is_empty() {
                items.push(item.to_owned());
            }
        } else if items.is_empty() && !none && is_none(trimmed) {
            none = true;
        } else if line.starts_with([' ', '\t'])
            && let Some(last) = items.last_mut()
        {
            // A wrapped item: its next line, indented under it.
            last.push(' ');
            last.push_str(trimmed);
        } else {
            break;
        }
        taken += 1;
    }
    let items = if items.is_empty() {
        Reported::Nothing
    } else {
        Reported::Items(items)
    };
    (items, taken)
}

/// The text of a bullet line (`- `, `* `, `+ `, `1. `, `1) `), trimmed.
fn bullet(line: &str) -> Option<&str> {
    if let Some(rest) = line
        .strip_prefix(['-', '*', '+'])
        .filter(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    {
        return Some(rest.trim());
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    line[digits..]
        .strip_prefix(['.', ')'])
        .filter(|rest| rest.starts_with([' ', '\t']))
        .map(str::trim)
}

/// Whether `text` says there is nothing: `None`, `none.`, `**None**`, `_None._`.
fn is_none(text: &str) -> bool {
    text.trim_matches(['*', '_', '.', ' '])
        .eq_ignore_ascii_case("none")
}

/// A decision item, its `[trust]` prefix (in any case, with or without emphasis) taken off.
fn decision(item: &str) -> Decision {
    let text = item.trim_start_matches(['*', '_']);
    let mark = &item[..item.len() - text.len()];
    let trusted = text
        .get(..TRUST.len())
        .filter(|head| head.eq_ignore_ascii_case(TRUST))
        .map(|_| {
            let rest = &text[TRUST.len()..];
            // `**[trust]** text` closes the emphasis after the prefix; `**[trust] text**` keeps it.
            rest.strip_prefix(mark).unwrap_or(rest).trim_start()
        });
    match trusted {
        Some(rest) => Decision {
            text: if mark.is_empty() || !rest.ends_with(mark) {
                rest.to_owned()
            } else {
                format!("{mark}{rest}")
            },
            trust: true,
        },
        None => Decision {
            text: item.to_owned(),
            trust: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(list: &[&str]) -> Reported<String> {
        Reported::Items(list.iter().map(|s| (*s).to_owned()).collect())
    }

    fn decided(list: &[(&str, bool)]) -> Reported<Decision> {
        Reported::Items(
            list.iter()
                .map(|(text, trust)| Decision {
                    text: (*text).to_owned(),
                    trust: *trust,
                })
                .collect(),
        )
    }

    fn task_with(requirements: &[&str], description: &str) -> Task {
        use ot_store::domain::{PlanId, TaskId, UnixMillis, WorkStatus};
        Task {
            id: TaskId::new_v7(),
            plan_id: PlanId::new_v7(),
            title: "Draw the task screen".to_owned(),
            description: Some(description.to_owned()),
            category: None,
            status: WorkStatus::InProgress,
            summary: None,
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            completed_at: None,
            assignee: None,
            requirements: requirements.iter().map(|r| (*r).into()).collect(),
            wave: None,
            parent_task_id: None,
            skill_slug: None,
            review: None,
            caveats: None,
        }
    }

    fn artifact(task: &Task, kind: ArtifactKind) -> WorkArtifact {
        use ot_store::domain::{ArtifactId, RepositoryId, UnixMillis};
        WorkArtifact {
            id: ArtifactId::new_v7(),
            kind,
            repository_id: RepositoryId::new_v7(),
            external_key: "/data/runs/r/shot.png".to_owned(),
            sha: None,
            pr_number: None,
            path: Some("/data/runs/r/shot.png".to_owned()),
            plan_id: task.plan_id,
            task_id: Some(task.id),
            run_id: None,
            created_at: UnixMillis(0),
        }
    }

    #[test]
    fn a_task_that_needs_a_screenshot_and_has_none_is_not_verified() {
        let task = task_with(&["the rail shows", " Screenshot "], "Check it.");
        let reported = caveats("Done.\n\nNot verified:\n- iOS\n\nDecided without the user:\nNone");
        let commit = artifact(&task, ArtifactKind::GitCommit);
        let added = screenshot_caveat(&task, std::slice::from_ref(&commit), Some(&reported));
        let expected = TaskCaveats {
            not_verified: items(&["iOS", NO_SCREENSHOT]),
            decided: Reported::Nothing,
            obstacles: Reported::NotReported,
        };
        assert_eq!(added.as_ref(), Some(&expected));
        // Once listed it is not listed again.
        assert_eq!(screenshot_caveat(&task, &[commit], added.as_ref()), None);
        // A reply that said `None`, or no reply at all, gets the one item.
        let nothing = caveats("Not verified:\nNone");
        assert_eq!(
            screenshot_caveat(&task, &[], Some(&nothing)).map(|c| c.not_verified),
            Some(items(&[NO_SCREENSHOT]))
        );
        let unparsed = screenshot_caveat(&task, &[], None).expect("an item");
        assert_eq!(unparsed.not_verified, items(&[NO_SCREENSHOT]));
        assert_eq!(unparsed.decided, Reported::NotReported);
    }

    #[test]
    fn a_task_with_a_recorded_screenshot_is_left_alone() {
        let task = task_with(&["screenshot"], "Check it.");
        let shot = artifact(&task, ArtifactKind::Screenshot);
        assert_eq!(screenshot_caveat(&task, &[shot], None), None);
    }

    #[test]
    fn a_screenshot_is_needed_only_when_the_requirements_say_so() {
        // The task's text asking for one does not count, nor a requirement that only mentions it.
        let task = task_with(
            &["take a screenshot of the rail"],
            "Check it in the running app with a screenshot.",
        );
        assert!(!task.needs_screenshot());
        assert_eq!(screenshot_caveat(&task, &[], None), None);
        let structured = Task {
            requirements: vec![serde_json::json!({ "kind": "screenshot" })],
            ..task
        };
        assert!(!structured.needs_screenshot());
    }

    #[test]
    fn bullets_under_each_heading_are_its_items() {
        let reply = "Added the parser and its tests.\n\n\
                     Not verified:\n- the live run\n- a screenshot on iOS\n\n\
                     Decided without the user:\n- named the column `caveats`\n";
        assert_eq!(
            caveats(reply),
            TaskCaveats {
                not_verified: items(&["the live run", "a screenshot on iOS"]),
                decided: decided(&[("named the column `caveats`", false)]),
                obstacles: Reported::NotReported,
            }
        );
    }

    #[test]
    fn none_is_told_apart_from_a_missing_heading() {
        let both = caveats("Done.\n\nNot verified:\nNone\n\nDecided without the user:\n- None");
        assert_eq!(both.not_verified, Reported::Nothing);
        assert_eq!(both.decided, Reported::Nothing);
        let one = caveats("Done.\n\nNot verified: None.");
        assert_eq!(one.not_verified, Reported::Nothing);
        assert_eq!(one.decided, Reported::NotReported);
        let neither = caveats("Done. Nothing was left unverified.");
        assert_eq!(neither.not_verified, Reported::NotReported);
        assert_eq!(neither.decided, Reported::NotReported);
    }

    #[test]
    fn emphasis_case_and_heading_marks_are_tolerated() {
        for heading in [
            "Not verified:",
            "**Not verified:**",
            "**Not verified**:",
            "*Not verified:*",
            "__Not verified__:",
            "## Not verified:",
            "### **Not Verified:**",
            "not verified:",
        ] {
            let reply = format!("Done.\n\n{heading}\n- the live run");
            assert_eq!(
                caveats(&reply).not_verified,
                items(&["the live run"]),
                "{heading}"
            );
        }
        for line in [
            "**Not verified: None**",
            "**Not verified:** None",
            "Not verified: **None**",
            "Not verified: _none._",
        ] {
            assert_eq!(caveats(line).not_verified, Reported::Nothing, "{line}");
        }
        assert_eq!(
            caveats("**Decided without the user:** chose port 0").decided,
            decided(&[("chose port 0", false)])
        );
    }

    #[test]
    fn trust_items_are_flagged_and_lose_their_prefix() {
        let reply = "Decided without the user:\n\
                     - [trust] otd may fetch from api.github.com\n\
                     - **[trust]** summaries go to the forge\n\
                     - **[TRUST] the CLI runs unsandboxed**\n\
                     - kept the old name\n\
                     - trust the cache [trust] here";
        let parsed = caveats(reply);
        assert_eq!(
            parsed.decided,
            decided(&[
                ("otd may fetch from api.github.com", true),
                ("summaries go to the forge", true),
                ("**the CLI runs unsandboxed**", true),
                ("kept the old name", false),
                ("trust the cache [trust] here", false),
            ])
        );
        assert!(parsed.has_trust());
        assert!(!caveats("Decided without the user:\n- kept the name").has_trust());
    }

    #[test]
    fn a_section_ends_at_the_next_heading_or_text_and_wraps_indented_lines() {
        let reply = "Not verified:\n\
                     1. the live run, which needs\n   a signed-in GitHub\n\
                     2) the iOS build\n\
                     Decided without the user:\n\
                     * one\n\n\
                     + two\n\
                     Thanks for reading.\n- not an item";
        let parsed = caveats(reply);
        assert_eq!(
            parsed.not_verified,
            items(&[
                "the live run, which needs a signed-in GitHub",
                "the iOS build"
            ])
        );
        assert_eq!(parsed.decided, decided(&[("one", false), ("two", false)]));
    }

    #[test]
    fn the_last_heading_wins_and_a_bare_heading_is_nothing() {
        let reply = "The prompt now asks for `Not verified:` lines.\n\n\
                     Not verified:\n- old\n\nNot verified:\n- new\n\nDecided without the user:";
        let parsed = caveats(reply);
        assert_eq!(parsed.not_verified, items(&["new"]));
        assert_eq!(parsed.decided, Reported::Nothing);
    }

    #[test]
    fn a_blocked_reply_carries_its_headings() {
        let reply = "**BLOCKED:** PR 12 is not merged\n\nMerge it first.\n\n\
                     **Not verified:**\n- anything: nothing was built\n\n\
                     **Decided without the user:**\nNone";
        assert!(ot_store::domain::blocked_reply(reply).is_some());
        let parsed = caveats(reply);
        assert_eq!(parsed.not_verified, items(&["anything: nothing was built"]));
        assert_eq!(parsed.decided, Reported::Nothing);
    }

    #[test]
    fn a_fix_turn_keeps_what_the_task_turn_reported() {
        let first = caveats("Not verified:\n- the live run\n\nDecided without the user:\nNone");
        let fix = caveats("Fixed the test.\n\nDecided without the user:\n- [trust] allowed a host");
        let both = merged(fix, Some(first));
        assert_eq!(both.not_verified, items(&["the live run"]));
        assert_eq!(both.decided, decided(&[("allowed a host", true)]));
        let alone = merged(caveats("Fixed."), None);
        assert_eq!(alone.not_verified, Reported::NotReported);
    }

    #[test]
    fn obstacles_are_items_none_or_missing() {
        let with = caveats(
            "Done.\n\nObstacles:\n- `cargo test` needs `--workspace`\n- mold is missing\n\nNot verified:\nNone",
        );
        assert_eq!(
            with.obstacles,
            items(&["`cargo test` needs `--workspace`", "mold is missing"])
        );
        assert_eq!(with.not_verified, Reported::Nothing);
        assert_eq!(caveats("**Obstacles:** None").obstacles, Reported::Nothing);
        assert_eq!(caveats("Obstacles:\n- None").obstacles, Reported::Nothing);
        assert_eq!(
            caveats("Not verified:\nNone").obstacles,
            Reported::NotReported
        );
    }

    #[test]
    fn a_fix_turn_keeps_the_obstacles_the_task_turn_reported() {
        let first = caveats("Obstacles:\n- needs a flag");
        let fix = caveats("Fixed.\n\nNot verified:\nNone");
        assert_eq!(
            merged(fix, Some(first.clone())).obstacles,
            items(&["needs a flag"])
        );
        let fix = caveats("Fixed.\n\nObstacles:\nNone");
        assert_eq!(merged(fix, Some(first)).obstacles, Reported::Nothing);
    }

    #[test]
    fn a_task_row_stored_before_obstacles_still_loads() {
        let old = r#"{"notVerified":{"state":"nothing"},"decided":{"state":"notReported"}}"#;
        let loaded: TaskCaveats = serde_json::from_str(old).expect("an old row loads");
        assert_eq!(loaded.obstacles, Reported::NotReported);
    }

    /// The `result` of a recorded Claude stream: the final reply the runner reads.
    fn recorded_reply(scenario: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../fixtures/replays/claude/{scenario}.ndjson"));
        let text = std::fs::read_to_string(&path).expect("the recording");
        text.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|frame| frame["type"] == "inbound" && frame["channel"] == "stdout")
            .filter_map(|frame| {
                serde_json::from_str::<serde_json::Value>(frame["data"].as_str()?).ok()
            })
            .find(|event| event["type"] == "result")
            .and_then(|event| event["result"].as_str().map(str::to_owned))
            .expect("a result event")
    }

    #[test]
    fn a_recorded_task_reply_round_trips() {
        let parsed = caveats(&recorded_reply("task-end"));
        assert_eq!(
            parsed,
            TaskCaveats {
                not_verified: items(&["the greeting in the running app"]),
                decided: decided(&[
                    ("the greeting is fetched from example.com", true),
                    ("named the file `hello.txt`", false),
                ]),
                obstacles: Reported::NotReported,
            }
        );
        let json = serde_json::to_string(&parsed).expect("serializes");
        let back: TaskCaveats = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, parsed);
        // A reply from before the headings: neither is reported.
        let old = caveats(&recorded_reply("simple-turn"));
        assert_eq!(old.not_verified, Reported::NotReported);
        assert_eq!(old.decided, Reported::NotReported);
    }

    #[test]
    fn the_caveats_round_trip_through_json() {
        let parsed =
            caveats("Not verified:\nNone\n\nDecided without the user:\n- [trust] a host\n- a name");
        let json = serde_json::to_value(&parsed).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "notVerified": {"state": "nothing"},
                "decided": {"state": "items", "items": [
                    {"text": "a host", "trust": true},
                    {"text": "a name"},
                ]},
                "obstacles": {"state": "notReported"},
            })
        );
        let missing = serde_json::to_value(caveats("Done.")).expect("serializes");
        assert_eq!(
            missing["notVerified"],
            serde_json::json!({"state": "notReported"})
        );
        let back: TaskCaveats = serde_json::from_value(json).expect("deserializes");
        assert_eq!(back, parsed);
    }
}
