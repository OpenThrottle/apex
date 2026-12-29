//! Builders for tests.

use ot_client::ProjectSummary;
use ot_client::domain::{
    AgentAccountId, AgentAccountRecord, Chat, Checkout, CheckoutId, CheckoutKind, CredentialKind,
    Plan, PlanId, PlanRun, Project, ProjectId, Repository, RepositoryId, RunId, RunStatus, Task,
    TaskId, UnixMillis, WorkStatus,
};

use crate::catalog::{self, Catalog};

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
        review: None,
        caveats: None,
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
        pr_url: None,
        pr_merged_at: None,
        settled_reason: None,
        base_branch: None,
        base_sha: None,
        recovered_at: None,
        loop_id: None,
        job_id: None,
        agent_account: None,
        session_models: Vec::new(),
        gate: None,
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

/// A chat with nothing set.
pub(crate) fn chat() -> Chat {
    crate::chat_list::tests::chat("Thread", 1, false)
}

/// A checkout of `repository`, at `/work/<id>`.
pub(crate) fn checkout(repository_id: RepositoryId, kind: CheckoutKind) -> Checkout {
    let id = CheckoutId::new_v7();
    Checkout {
        id,
        repository_id,
        kind,
        path: format!("/work/{id}"),
        branch: Some("main".to_owned()),
        display_name: "main".to_owned(),
        foreign_skill_injection_enabled: false,
        managed: false,
        busy: false,
        missing_since: None,
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
    }
}

/// A catalog with repositories named `names` and one project linking the first `linked` of them.
/// Returns the repositories' ids in order.
pub(crate) fn catalog_with_project(names: &[&str], linked: usize) -> (Catalog, Vec<RepositoryId>) {
    let repositories: Vec<Repository> = names
        .iter()
        .map(|name| Repository {
            id: RepositoryId::new_v7(),
            name: (*name).to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        })
        .collect();
    let ids: Vec<RepositoryId> = repositories.iter().map(|r| r.id).collect();
    let mut catalog = Catalog::default();
    catalog.update(catalog::Event::Loaded {
        projects: vec![ProjectSummary {
            project: Project {
                id: ProjectId::new_v7(),
                name: "Project".to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for("Project"),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: ids[..linked].to_vec(),
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        }],
        repositories,
    });
    (catalog, ids)
}
