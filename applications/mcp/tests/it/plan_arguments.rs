//! The plan tools' arguments as agents really send them: a short plan id, `id` where a tool says
//! `planId` (and the reverse), and a new plan with no author.

use std::collections::BTreeSet;

use serde_json::json;

use crate::session::{Daemon, Session, connect_unnamed};

const PLAN: &str = "01a2b7d4-93c1-7e52-8f0a-5b1c66e0d2a9";
/// Shares its first nine characters with [`PLAN`].
const TWIN: &str = "01a2b7d4-0000-7e52-8f0a-5b1c66e0d2a9";

#[tokio::test]
async fn plans_are_read_by_short_id_and_created_without_an_author() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;
    let running = connect_unnamed(&daemon.socket, &root).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };

    // Nobody to take the author from yet: the refusal says how to find one.
    let refused = s
        .err("create_plan", json!({ "title": "A", "category": "chore" }))
        .await?;
    assert!(refused.contains("gh api user"), "{refused}");

    s.ok(
        "create_plan",
        json!({ "id": PLAN, "title": "A", "category": "chore", "author": "octocat" }),
    )
    .await?;
    let next = s
        .ok("create_plan", json!({ "title": "B", "category": "chore" }))
        .await?;
    assert_eq!(next["plan"]["author"], json!("octocat"), "{next}");
    let batch = s
        .ok(
            "create_plans",
            json!({ "plans": [
                { "title": "C", "category": "chore" },
                { "title": "D", "category": "chore", "author": "hubot" },
            ] }),
        )
        .await?;
    assert_eq!(batch["plans"][0]["author"], json!("octocat"), "{batch}");
    assert_eq!(batch["plans"][1]["author"], json!("hubot"), "{batch}");

    s.ok(
        "create_task",
        json!({ "planId": PLAN, "title": "Only task" }),
    )
    .await?;
    for args in [
        json!({ "id": "01a2b7d4" }),
        json!({ "planId": "01A2B7D4-93" }),
        json!({ "id": PLAN }),
    ] {
        let plan = s.ok("get_plan", args).await?;
        assert_eq!(plan["plan"]["id"], json!(PLAN), "{plan}");
    }
    for args in [json!({ "id": "01a2b7d4" }), json!({ "planId": "01a2b7d4" })] {
        let tasks = s.ok("get_tasks_by_plan_id", args).await?;
        assert_eq!(tasks["tasks"][0]["title"], json!("Only task"), "{tasks}");
    }

    let unknown = s.err("get_plan", json!({ "id": "ffffffff" })).await?;
    assert!(unknown.contains("no plan's id starts with"), "{unknown}");
    let too_short = s.err("get_plan", json!({ "id": "01a2" })).await?;
    assert!(too_short.contains("must be a UUID"), "{too_short}");
    s.ok(
        "create_plan",
        json!({ "id": TWIN, "title": "Twin", "category": "chore" }),
    )
    .await?;
    let several = s.err("get_plan", json!({ "id": "01a2b7d4" })).await?;
    assert!(
        several.contains(PLAN) && several.contains(TWIN),
        "{several}"
    );
    // A tool that deletes still wants the whole id.
    let kept = s.err("delete_plan", json!({ "id": "01a2b7d4-9" })).await?;
    assert!(kept.contains("must be a UUID"), "{kept}");
    Ok(())
}
