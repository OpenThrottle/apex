//! Builders for tests.

use ot_client::domain::{
    AgentAccountId, AgentAccountRecord, CredentialKind, Plan, PlanId, PlanRun, RunId, RunStatus,
    Task, TaskId, UnixMillis, WorkStatus,
};

pub(crate) fn plan(title: &str, status: WorkStatus, created: i64) -> Plan {
    Plan {
        id: PlanId::new_v7(),
        title: title.to_owned(),
        description: None,
        status,
        author: "matt".to_owned(),
        category: "feature".to_owned(),
        summary: None,
        created_at: UnixMillis(created),
        updated_at: UnixMillis(created),
        completed_at: None,
        assignee: None,
        run_config: None,
        job_run_hooks: None,
        repository_id: None,
        project_id: None,
    }
}

pub(crate) fn task(plan_id: PlanId, n: i64, status: WorkStatus) -> Task {
    Task {
        id: TaskId::new_v7(),
        plan_id,
        title: format!("task {n}"),
        description: None,
        category: None,
        status,
        summary: None,
        sort_order: n * 1000,
        created_at: UnixMillis(n),
        updated_at: UnixMillis(n),
        completed_at: None,
        assignee: None,
        requirements: Vec::new(),
        wave: None,
        parent_task_id: None,
        skill_slug: None,
    }
}

pub(crate) fn run(plan_id: PlanId, status: RunStatus) -> PlanRun {
    PlanRun {
        id: RunId::new_v7(),
        plan_id,
        driver: "claude".to_owned(),
        model: Some("opus".to_owned()),
        branch: Some("ot/spikes".to_owned()),
        checkout: None,
        checkout_id: None,
        status,
        attempts: 1,
        cancel_requested_at: None,
        last_heartbeat_at: None,
        created_at: UnixMillis(10),
        updated_at: UnixMillis(10),
        settled_at: status.is_settled().then_some(UnixMillis(20)),
        head_sha: None,
        pr_number: None,
        settled_reason: None,
        job_id: None,
        agent_account: None,
        session_models: Vec::new(),
    }
}

pub(crate) fn account(
    provider: &str,
    kind: CredentialKind,
    email: Option<&str>,
    plan: Option<&str>,
) -> AgentAccountRecord {
    AgentAccountRecord {
        id: AgentAccountId::new_v7(),
        provider: provider.to_owned(),
        external_account_id: format!("{provider}-account"),
        credential_kind: kind,
        email: email.map(str::to_owned),
        org_id: None,
        org_name: None,
        plan: plan.map(str::to_owned),
        first_seen_at: UnixMillis(1),
        last_seen_at: UnixMillis(2),
    }
}
