//! `loop.*` and `chain.*` through the JSON-RPC module: ordering, the state changes, the plan
//! guard and the refusals' codes.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{
    ChainEntryState, ChainId, ChainRefusal, ChainState, LoopId, LoopRefusal, LoopState, PlanHolder,
    PlanId,
};
use ot_api::{Conflict, codes};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn open() -> anyhow::Result<(tempfile::TempDir, RpcModule<Service>)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    Ok((dir, service.into_rpc()))
}

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn call(module: &RpcModule<Service>, method: &str, value: Value) -> anyhow::Result<Value> {
    Ok(module.call(method, params(value)?).await?)
}

/// The conflict a refused call carries.
async fn refused(module: &RpcModule<Service>, method: &str, value: Value) -> Option<Conflict> {
    let object = params(value).ok()?;
    match module.call::<_, Value>(method, object).await {
        Err(jsonrpsee::MethodsError::JsonRpc(err)) => {
            let conflict = Conflict::from_error(&err)?;
            let code = match conflict {
                Conflict::Loop(_) => codes::LOOP_REFUSED,
                Conflict::Chain(_) => codes::CHAIN_REFUSED,
                _ => return None,
            };
            assert_eq!(err.code(), code, "{method}");
            Some(conflict)
        }
        _ => None,
    }
}

fn id<T: std::str::FromStr>(value: &Value) -> anyhow::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    Ok(value
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no id in {value}"))?
        .parse()?)
}

async fn chain(module: &RpcModule<Service>, name: &str, plans: &[PlanId]) -> anyhow::Result<Value> {
    call(
        module,
        "chain.create",
        json!({ "name": name, "planIds": plans }),
    )
    .await
}

async fn plan(module: &RpcModule<Service>, title: &str) -> anyhow::Result<PlanId> {
    let plan = call(
        module,
        "plan.create",
        json!({ "plan": { "title": title, "author": "visormatt", "category": "feature" } }),
    )
    .await?;
    Ok(serde_json::from_value(plan["id"].clone())?)
}

fn order(queue: &Value) -> Vec<String> {
    queue["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["planId"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn plans_chain_reorder_and_leave_in_order() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let (a, b, c) = (
        plan(&module, "a").await?,
        plan(&module, "b").await?,
        plan(&module, "c").await?,
    );
    let created = chain(&module, "Release", &[a, b, c]).await?;
    let chain_id: ChainId = id(&created["id"])?;
    assert_eq!(created["name"], "Release");
    assert_eq!(created["origin"], "USER");
    assert_eq!(order(&created), [a, b, c].map(|id| id.to_string()));
    assert_eq!(created["state"], "IDLE");
    assert_eq!(created["settings"]["stack"], true);
    assert_eq!(created["settings"]["onFailure"], "STOP");
    let first = &created["entries"][0];
    assert_eq!(first["title"], "a");
    assert_eq!(first["category"], "feature");
    assert_eq!(first["state"], "QUEUED");
    assert_eq!(first["chainId"], chain_id.to_string());
    assert_eq!(first["tasksTotal"], 0);
    assert_eq!(first["stacksOn"], Value::Null);

    let reordered = call(
        &module,
        "chain.reorder",
        json!({ "id": chain_id, "planIds": [c, a, b] }),
    )
    .await?;
    assert_eq!(order(&reordered), [c, a, b].map(|id| id.to_string()));
    let removed = call(
        &module,
        "chain.remove",
        json!({ "id": chain_id, "planId": a }),
    )
    .await?;
    assert_eq!(order(&removed), [c, b].map(|id| id.to_string()));
    let read = call(&module, "chain.get", json!({ "id": chain_id })).await?;
    assert_eq!(read, removed);
    let listed = call(&module, "chain.list", json!({})).await?;
    assert!(
        listed
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item == &removed),
        "chain.list carries the chain whole"
    );

    assert_eq!(
        refused(
            &module,
            "chain.add",
            json!({ "id": chain_id, "planIds": [b] })
        )
        .await,
        Some(Conflict::Chain(ChainRefusal::AlreadyInChain {
            chain_id,
            plan_id: b
        }))
    );
    Ok(())
}

#[tokio::test]
async fn start_pause_and_stop_change_a_chains_persisted_state() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let empty: ChainId = id(&chain(&module, "Empty", &[]).await?["id"])?;
    assert_eq!(
        refused(&module, "chain.start", json!({ "id": empty })).await,
        Some(Conflict::Chain(ChainRefusal::NothingQueued {
            chain_id: empty
        }))
    );
    assert!(matches!(
        refused(&module, "chain.pause", json!({ "id": empty })).await,
        Some(Conflict::Chain(ChainRefusal::IllegalTransition {
            from: ChainState::Idle,
            ..
        }))
    ));
    let a = plan(&module, "a").await?;
    call(&module, "chain.add", json!({ "id": empty, "planIds": [a] })).await?;
    let started = call(&module, "chain.start", json!({ "id": empty })).await?;
    assert_eq!(started["state"], "RUNNING");

    // Queued entries can still be added and removed while it runs.
    let b = plan(&module, "b").await?;
    let added = call(&module, "chain.add", json!({ "id": empty, "planIds": [b] })).await?;
    assert_eq!(added["state"], "RUNNING");
    assert_eq!(order(&added).len(), 2);
    call(&module, "chain.remove", json!({ "id": empty, "planId": b })).await?;

    assert_eq!(
        call(&module, "chain.pause", json!({ "id": empty })).await?["state"],
        "PAUSING"
    );
    assert_eq!(
        call(&module, "chain.start", json!({ "id": empty })).await?["state"],
        "RUNNING"
    );
    let stopped = call(&module, "chain.stop", json!({ "id": empty })).await?;
    assert_eq!(stopped["state"], "STOPPED");
    // Nothing was running, so there is no stop for the runner to carry out.
    assert_eq!(stopped["stopRequestedAt"], Value::Null);

    call(&module, "chain.delete", json!({ "id": empty })).await?;
    assert!(
        module
            .call::<_, Value>("chain.get", params(json!({ "id": empty }))?)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn chain_settings_update_through_the_patch() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let created = call(
        &module,
        "chain.create",
        json!({ "name": "Nightly", "planIds": [], "settings": {
            "stack": false, "onFailure": "STOP", "driver": null, "model": null, "effort": "high"
        } }),
    )
    .await?;
    assert_eq!(created["settings"]["stack"], false);
    assert_eq!(created["settings"]["effort"], "high");
    let chain_id: ChainId = id(&created["id"])?;
    let patched = call(
        &module,
        "chain.updateSettings",
        json!({ "id": chain_id, "patch": { "name": "Weekly", "onFailure": "SKIP", "model": "claude-opus-5-5" } }),
    )
    .await?;
    assert_eq!(patched["name"], "Weekly");
    assert_eq!(patched["settings"]["onFailure"], "SKIP");
    assert_eq!(patched["settings"]["model"], "claude-opus-5-5");
    let cleared = call(
        &module,
        "chain.updateSettings",
        json!({ "id": chain_id, "patch": { "model": null } }),
    )
    .await?;
    assert_eq!(cleared["settings"]["model"], Value::Null);
    assert_eq!(cleared["settings"]["onFailure"], "SKIP");
    Ok(())
}

#[tokio::test]
async fn a_loop_starts_with_an_attempt_and_holds_its_plan() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let a = plan(&module, "a").await?;
    let started = call(
        &module,
        "loop.start",
        json!({ "planId": a, "driver": "stub", "effort": "low" }),
    )
    .await?;
    let looped = &started["loop"];
    let loop_id: LoopId = id(&looped["id"])?;
    assert_eq!(looped["planId"], a.to_string());
    assert_eq!(looped["state"], "RUNNING");
    assert_eq!(looped["origin"], "USER");
    assert_eq!(looped["depth"], 0);
    assert_eq!(looped["settings"]["driver"], "stub");
    assert_eq!(looped["settings"]["effort"], "low");
    assert_eq!(looped["settings"]["autoStartChildren"], true);
    assert_eq!(started["run"]["status"], "QUEUED");
    assert_eq!(started["run"]["driver"], "stub");
    assert_eq!(started["run"]["loopId"], loop_id.to_string());

    let read = call(&module, "loop.get", json!({ "id": loop_id })).await?;
    assert_eq!(&read, looped);
    let active = call(&module, "loop.active", json!({})).await?;
    assert_eq!(active.as_array().map(Vec::len), Some(1));
    assert_eq!(active[0]["id"], loop_id.to_string());

    // The plan guard: neither another loop, run.start, nor a chain may take the plan now.
    let busy = Some(Conflict::Loop(LoopRefusal::PlanBusy {
        plan_id: a,
        holder: PlanHolder::Loop {
            loop_id,
            state: LoopState::Running,
        },
    }));
    assert_eq!(
        refused(&module, "loop.start", json!({ "planId": a })).await,
        busy
    );
    assert_eq!(
        refused(&module, "run.start", json!({ "planId": a })).await,
        busy
    );
    assert_eq!(
        refused(
            &module,
            "chain.create",
            json!({ "name": "c", "planIds": [a] })
        )
        .await,
        busy
    );

    // Stopping it releases the plan; starting the plan again is a new attempt of the same loop.
    let stopped = call(&module, "loop.stop", json!({ "id": loop_id })).await?;
    assert_eq!(stopped["state"], "STOPPED");
    let again = call(
        &module,
        "loop.start",
        json!({ "planId": a, "model": "claude-opus-5-5" }),
    )
    .await?;
    assert_eq!(again["loop"]["id"], loop_id.to_string());
    assert_eq!(again["loop"]["state"], "RUNNING");
    assert_eq!(again["loop"]["settings"]["model"], "claude-opus-5-5");
    assert_eq!(again["loop"]["settings"]["driver"], "stub");
    assert_ne!(again["run"]["id"], started["run"]["id"]);
    let loops = call(&module, "loop.listByPlan", json!({ "planId": a })).await?;
    assert_eq!(loops.as_array().map(Vec::len), Some(1));

    // A running loop cannot be resumed or deleted.
    assert!(matches!(
        refused(&module, "loop.resume", json!({ "id": loop_id })).await,
        Some(Conflict::Loop(LoopRefusal::IllegalTransition {
            from: LoopState::Running,
            to: LoopState::Waiting,
            ..
        }))
    ));
    assert!(
        module
            .call::<_, Value>("loop.delete", params(json!({ "id": loop_id }))?)
            .await
            .is_err()
    );

    // Stopped, it resumes by id, and once stopped again it can be deleted.
    call(&module, "loop.stop", json!({ "id": loop_id })).await?;
    let resumed = call(&module, "loop.resume", json!({ "id": loop_id })).await?;
    assert_eq!(resumed["loop"]["state"], "RUNNING");
    let settings = call(
        &module,
        "loop.updateSettings",
        json!({ "id": loop_id, "patch": { "autoStartChildren": false, "model": null } }),
    )
    .await?;
    assert_eq!(settings["settings"]["autoStartChildren"], false);
    assert_eq!(settings["settings"]["model"], Value::Null);
    call(&module, "loop.stop", json!({ "id": loop_id })).await?;
    call(&module, "loop.delete", json!({ "id": loop_id })).await?;
    assert_eq!(
        call(&module, "loop.get", json!({ "id": loop_id })).await?,
        Value::Null
    );
    Ok(())
}

#[tokio::test]
async fn run_start_starts_a_loop_and_returns_its_attempt() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let a = plan(&module, "a").await?;
    let run = call(
        &module,
        "run.start",
        json!({ "planId": a, "driver": "stub", "branch": "ot/custom" }),
    )
    .await?;
    assert_eq!(run["status"], "QUEUED");
    assert_eq!(run["branch"], "ot/custom");
    let loop_id: LoopId = id(&run["loopId"])?;
    let looped = call(&module, "loop.get", json!({ "id": loop_id })).await?;
    assert_eq!(looped["state"], "RUNNING");
    assert_eq!(looped["settings"]["driver"], "stub");
    Ok(())
}

#[tokio::test]
async fn a_chain_entry_holds_its_plan_from_a_loop() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let a = plan(&module, "a").await?;
    let chain_id: ChainId = id(&chain(&module, "Hold", &[a]).await?["id"])?;
    assert_eq!(
        refused(&module, "loop.start", json!({ "planId": a })).await,
        Some(Conflict::Loop(LoopRefusal::PlanBusy {
            plan_id: a,
            holder: PlanHolder::Chain {
                chain_id,
                name: "Hold".to_owned(),
                state: ChainEntryState::Queued,
            },
        }))
    );
    // Removed from the chain, the plan is free again.
    call(
        &module,
        "chain.remove",
        json!({ "id": chain_id, "planId": a }),
    )
    .await?;
    call(
        &module,
        "loop.start",
        json!({ "planId": a, "driver": "stub" }),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn blank_settings_are_refused() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let a = plan(&module, "a").await?;
    for value in [
        json!({ "planId": a, "driver": " " }),
        json!({ "planId": a, "branch": "" }),
    ] {
        let err = module
            .call::<_, Value>("loop.start", params(value)?)
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("a blank setting was accepted"))?;
        let jsonrpsee::MethodsError::JsonRpc(err) = err else {
            anyhow::bail!("not a JSON-RPC error: {err}");
        };
        assert_eq!(err.code(), codes::INVALID);
    }
    // Nothing was left behind.
    assert_eq!(
        call(&module, "loop.listByPlan", json!({ "planId": a })).await?,
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn a_settled_attempt_frees_its_plan_at_once() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let a = plan(&module, "a").await?;
    let first = call(
        &module,
        "loop.start",
        json!({ "planId": a, "driver": "stub" }),
    )
    .await?;
    let run_id = first["run"]["id"].clone();
    call(
        &module,
        "run.settle",
        json!({ "id": run_id, "status": "FAILED", "reason": "boom" }),
    )
    .await?;
    // No chain runner pass has happened: starting the plan settles its loop first, then retries
    // it as a new attempt of the same loop.
    let again = call(&module, "loop.start", json!({ "planId": a })).await?;
    assert_eq!(again["loop"]["id"], first["loop"]["id"]);
    assert_eq!(again["loop"]["state"], "RUNNING");
    assert_ne!(again["run"]["id"], run_id);
    Ok(())
}

/// A queued attempt that carries a cancel request but was never settled (another pass stamped
/// it and has not settled it yet, or died between the two) is still cancelled before
/// `loop.stop` returns: the stop settles it itself rather than trusting the stamp.
#[tokio::test]
async fn stopping_a_loop_settles_a_queued_attempt_that_is_already_stamped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let store = service.store().clone();
    let module = service.into_rpc();
    let a = plan(&module, "a").await?;
    let started = call(
        &module,
        "loop.start",
        json!({ "planId": a, "driver": "stub" }),
    )
    .await?;
    assert_eq!(started["run"]["status"], "QUEUED");
    let run_id: ot_api::domain::RunId = id(&started["run"]["id"])?;
    sqlx::query("UPDATE plan_runs SET cancel_requested_at = updated_at WHERE id = ?1")
        .bind(run_id.to_string())
        .execute(store.pool())
        .await?;

    call(&module, "loop.stop", json!({ "id": started["loop"]["id"] })).await?;
    let run = store.get_run(run_id).await?.expect("the run exists");
    assert_eq!(run.status, ot_api::domain::RunStatus::Cancelled, "{run:?}");
    assert!(run.settled_at.is_some(), "{run:?}");
    Ok(())
}

/// A plan whose run config names `permission_mode`.
async fn plan_with_permission(
    module: &RpcModule<Service>,
    title: &str,
    permission_mode: &str,
) -> anyhow::Result<PlanId> {
    let plan = call(
        module,
        "plan.create",
        json!({ "plan": {
            "title": title,
            "author": "visormatt",
            "category": "feature",
            "runConfig": { "run": { "permissionMode": permission_mode } },
        } }),
    )
    .await?;
    Ok(serde_json::from_value(plan["id"].clone())?)
}

/// Start a user's loop of a new plan on the stub driver; nothing runs it here, so it stays
/// `RUNNING` with its attempt queued.
async fn parent(module: &RpcModule<Service>, extra: Value) -> anyhow::Result<LoopId> {
    let p = plan_with_permission(module, "parent", "acceptEdits").await?;
    let mut args = json!({ "planId": p, "driver": "stub", "model": "m1", "effort": "low" });
    if let (Value::Object(args), Value::Object(extra)) = (&mut args, extra) {
        args.extend(extra);
    }
    let started = call(module, "loop.start", args).await?;
    id(&started["loop"]["id"])
}

async fn delegate(
    module: &RpcModule<Service>,
    parent: LoopId,
    plan: PlanId,
    extra: Value,
) -> anyhow::Result<Value> {
    let mut args = json!({ "planId": plan, "parentLoopId": parent });
    if let (Value::Object(args), Value::Object(extra)) = (&mut args, extra) {
        args.extend(extra);
    }
    call(module, "loop.delegate", args).await
}

#[tokio::test]
async fn a_delegated_loop_inherits_records_its_lineage_and_starts() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let parent_id = parent(&module, json!({})).await?;
    let c = plan(&module, "child").await?;
    let delegated = delegate(&module, parent_id, c, json!({ "effort": "high" })).await?;
    let child = &delegated["loop"];
    assert_eq!(child["origin"], "AGENT");
    assert_eq!(child["depth"], 1);
    assert_eq!(child["parentLoopId"], parent_id.to_string());
    assert_eq!(child["state"], "RUNNING", "the parent auto-starts children");
    assert_eq!(child["settings"]["driver"], "stub", "inherited");
    assert_eq!(child["settings"]["model"], "m1", "inherited");
    assert_eq!(child["settings"]["effort"], "high", "overridden");
    assert_eq!(child["settings"]["autoStartChildren"], true);
    assert_eq!(
        child["accessCap"], "autoAcceptEdits",
        "capped at the parent's plan's acceptEdits"
    );
    assert_eq!(delegated["run"]["status"], "QUEUED");
    assert_eq!(delegated["run"]["driver"], "stub");
    assert_eq!(delegated["run"]["loopId"], child["id"]);

    // A chain is one child; its loops' defaults come from the parent.
    let (d, e) = (plan(&module, "d").await?, plan(&module, "e").await?);
    let chain = call(
        &module,
        "chain.delegate",
        json!({ "parentLoopId": parent_id, "name": "Follow-ups", "planIds": [d, e] }),
    )
    .await?;
    assert_eq!(chain["origin"], "AGENT");
    assert_eq!(chain["parentLoopId"], parent_id.to_string());
    assert_eq!(chain["state"], "RUNNING");
    assert_eq!(chain["settings"]["driver"], "stub");
    assert_eq!(chain["settings"]["model"], "m1");
    assert_eq!(chain["accessCap"], "autoAcceptEdits");

    let children = call(&module, "loop.children", json!({ "id": parent_id })).await?;
    assert_eq!(children["loops"].as_array().map(Vec::len), Some(1));
    assert_eq!(children["loops"][0]["id"], child["id"]);
    assert_eq!(children["chains"].as_array().map(Vec::len), Some(1));
    assert_eq!(children["chains"][0]["id"], chain["id"]);

    // The plan guard holds for delegation too.
    let child_id: LoopId = id(&child["id"])?;
    assert_eq!(
        refused(
            &module,
            "loop.delegate",
            json!({ "planId": c, "parentLoopId": parent_id })
        )
        .await,
        Some(Conflict::Loop(LoopRefusal::PlanBusy {
            plan_id: c,
            holder: PlanHolder::Loop {
                loop_id: child_id,
                state: LoopState::Running,
            },
        }))
    );
    Ok(())
}

#[tokio::test]
async fn delegation_stops_at_depth_two_and_five_children() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let root = parent(&module, json!({})).await?;
    let child = delegate(&module, root, plan(&module, "child").await?, json!({})).await?;
    let child_id: LoopId = id(&child["loop"]["id"])?;
    let grandchild = delegate(&module, child_id, plan(&module, "gc").await?, json!({})).await?;
    assert_eq!(grandchild["loop"]["depth"], 2);
    let grandchild_id: LoopId = id(&grandchild["loop"]["id"])?;
    let too_deep = Some(Conflict::Loop(LoopRefusal::TooDeep {
        parent_loop_id: grandchild_id,
        depth: 2,
        max: 2,
    }));
    let deep = plan(&module, "deep").await?;
    assert_eq!(
        refused(
            &module,
            "loop.delegate",
            json!({ "planId": deep, "parentLoopId": grandchild_id })
        )
        .await,
        too_deep
    );
    assert_eq!(
        refused(
            &module,
            "chain.delegate",
            json!({ "parentLoopId": grandchild_id, "name": "c", "planIds": [deep] })
        )
        .await,
        too_deep
    );

    // The root has one child; a chain of three plans counts as one more.
    let plans = [
        plan(&module, "x").await?,
        plan(&module, "y").await?,
        plan(&module, "z").await?,
    ];
    call(
        &module,
        "chain.delegate",
        json!({ "parentLoopId": root, "name": "Three", "planIds": plans }),
    )
    .await?;
    for title in ["c3", "c4", "c5"] {
        delegate(&module, root, plan(&module, title).await?, json!({})).await?;
    }
    let sixth = plan(&module, "c6").await?;
    let too_many = Some(Conflict::Loop(LoopRefusal::TooManyChildren {
        parent_loop_id: root,
        max: 5,
    }));
    assert_eq!(
        refused(
            &module,
            "loop.delegate",
            json!({ "planId": sixth, "parentLoopId": root })
        )
        .await,
        too_many
    );
    assert_eq!(
        refused(
            &module,
            "chain.delegate",
            json!({ "parentLoopId": root, "name": "more", "planIds": [sixth] })
        )
        .await,
        too_many
    );
    Ok(())
}

#[tokio::test]
async fn a_parent_without_auto_start_proposes_paused_children() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let root = parent(&module, json!({ "autoStartChildren": false })).await?;
    let c = plan(&module, "child").await?;
    let delegated = delegate(&module, root, c, json!({})).await?;
    assert_eq!(delegated["loop"]["state"], "PAUSED");
    assert_eq!(delegated["loop"]["settings"]["autoStartChildren"], false);
    assert_eq!(delegated["run"], Value::Null, "a proposal has no attempt");
    let chain = call(
        &module,
        "chain.delegate",
        json!({ "parentLoopId": root, "name": "Later", "planIds": [plan(&module, "d").await?] }),
    )
    .await?;
    assert_eq!(chain["state"], "PAUSED");

    // The child's own setting decides for its children, not the root's.
    let started = call(
        &module,
        "loop.resume",
        json!({ "id": delegated["loop"]["id"] }),
    )
    .await?;
    assert_eq!(started["loop"]["state"], "RUNNING");
    assert_eq!(started["run"]["status"], "QUEUED");
    Ok(())
}

#[tokio::test]
async fn stopping_a_parent_stops_its_children_only_when_asked() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let root = parent(&module, json!({})).await?;
    let child = delegate(&module, root, plan(&module, "child").await?, json!({})).await?;
    let child_id: LoopId = id(&child["loop"]["id"])?;
    let grandchild = delegate(&module, child_id, plan(&module, "gc").await?, json!({})).await?;
    let chain = call(
        &module,
        "chain.delegate",
        json!({ "parentLoopId": root, "name": "c", "planIds": [plan(&module, "d").await?] }),
    )
    .await?;

    let stopped = call(&module, "loop.stop", json!({ "id": root })).await?;
    assert_eq!(stopped["state"], "STOPPED");
    let read = call(&module, "loop.get", json!({ "id": child_id })).await?;
    assert_eq!(read["state"], "RUNNING", "children are independent");

    call(
        &module,
        "loop.stop",
        json!({ "id": root, "stopChildren": true }),
    )
    .await?;
    let read = call(&module, "loop.get", json!({ "id": child_id })).await?;
    assert_eq!(read["state"], "STOPPED");
    assert_eq!(
        read["failureReason"],
        format!("stopped with its parent loop {root}")
    );
    let read = call(
        &module,
        "loop.get",
        json!({ "id": grandchild["loop"]["id"] }),
    )
    .await?;
    assert_eq!(read["state"], "STOPPED", "a grandchild stops too");
    let read = call(&module, "chain.get", json!({ "id": chain["id"] })).await?;
    assert_eq!(read["state"], "STOPPED");
    Ok(())
}

#[tokio::test]
async fn deleting_a_parent_unlinks_its_children() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let root = parent(&module, json!({})).await?;
    let child = delegate(&module, root, plan(&module, "child").await?, json!({})).await?;
    let chain = call(
        &module,
        "chain.delegate",
        json!({ "parentLoopId": root, "name": "c", "planIds": [plan(&module, "d").await?] }),
    )
    .await?;
    call(&module, "loop.stop", json!({ "id": root })).await?;
    call(&module, "loop.delete", json!({ "id": root })).await?;
    let read = call(&module, "loop.get", json!({ "id": child["loop"]["id"] })).await?;
    assert_eq!(read["state"], "RUNNING", "a child outlives its parent");
    assert_eq!(read["parentLoopId"], Value::Null);
    assert_eq!(read["depth"], 1);
    let read = call(&module, "chain.get", json!({ "id": chain["id"] })).await?;
    assert_eq!(read["parentLoopId"], Value::Null);
    assert_eq!(
        refused(
            &module,
            "loop.delegate",
            json!({ "planId": plan(&module, "e").await?, "parentLoopId": root })
        )
        .await,
        None
    );
    Ok(())
}

#[tokio::test]
async fn the_overview_lists_slots_active_paused_recent_and_chains() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let empty = call(&module, "loop.overview", json!({})).await?;
    assert_eq!(empty["maxConcurrent"], 3, "the default slot count");
    assert_eq!(empty["active"], json!([]));

    let root = parent(&module, json!({ "autoStartChildren": false })).await?;
    let child = delegate(&module, root, plan(&module, "child").await?, json!({})).await?;
    let gone = plan(&module, "gone").await?;
    let stopped = call(
        &module,
        "loop.start",
        json!({ "planId": gone, "driver": "stub" }),
    )
    .await?;
    call(&module, "loop.stop", json!({ "id": stopped["loop"]["id"] })).await?;
    let queued = chain(&module, "Later", &[plan(&module, "queued").await?]).await?;

    let overview = call(&module, "loop.overview", json!({ "recentLimit": 5 })).await?;
    let active = overview["active"].as_array().cloned().unwrap_or_default();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["loop"]["id"], root.to_string());
    assert_eq!(active[0]["title"], "parent");
    assert_eq!(active[0]["attempts"], 1);
    assert_eq!(active[0]["runStatus"], "QUEUED");
    assert_eq!(active[0]["chainId"], Value::Null);
    let paused = overview["paused"].as_array().cloned().unwrap_or_default();
    assert_eq!(paused.len(), 1);
    assert_eq!(paused[0]["loop"]["id"], child["loop"]["id"]);
    assert_eq!(paused[0]["loop"]["parentLoopId"], root.to_string());
    assert_eq!(paused[0]["attempts"], 0, "a proposal has no attempt");
    let recent = overview["recent"].as_array().cloned().unwrap_or_default();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0]["title"], "gone");
    assert_eq!(recent[0]["loop"]["state"], "STOPPED");
    let names: Vec<&Value> = overview["chains"]
        .as_array()
        .map(|chains| chains.iter().map(|c| &c["id"]).collect())
        .unwrap_or_default();
    assert!(names.contains(&&queued["id"]));

    call(
        &module,
        "settings.set",
        json!({ "scope": { "kind": "global" }, "key": "loops.maxConcurrent", "value": 5 }),
    )
    .await?;
    let overview = call(&module, "loop.overview", json!({ "recentLimit": 0 })).await?;
    assert_eq!(overview["maxConcurrent"], 5);
    assert_eq!(
        overview["recent"].as_array().map(Vec::len),
        Some(1),
        "the limit is at least one"
    );
    Ok(())
}
