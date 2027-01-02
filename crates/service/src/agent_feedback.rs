//! `agentFeedback.*` (plan 01a2d21b): reports an agent writes about OpenThrottle itself.
//!
//! A report is scrubbed as it arrives ([`scrub_public`]) and only the scrubbed text is kept, with
//! the issue's title and body already made. It waits, pending, for the user: approving files exactly
//! that title and body on the feedback repository, and nothing else ever files one, whatever
//! `feedback.agents` says. The store lets one approval take a report, so it is filed once.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::public_scrub::{PrivateTerms, scrub_public};
use ot_api::domain::{
    AGENT_FEEDBACK_PER_TURN, AGENT_FEEDBACK_SUBJECT_MAX, AGENT_FEEDBACK_TEXT_MAX, AgentFeedback,
    AgentFeedbackId, AgentFeedbackKind, AgentFeedbackMode, AgentFeedbackState, ChatId, ChatTurnId,
    NewAgentFeedback, NewIssue, RunId, SettingKey, TurnStatus, UnixMillis,
};
use ot_git::Git;
use tokio_util::sync::CancellationToken;

use crate::rpc::store_error;
use crate::{Caller, Service};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Reports that name neither a turn nor a run share the turn's limit over this long.
const UNNAMED_MS: i64 = 60 * 60 * 1000;

/// Hosts whose name says nothing about the user.
const PUBLIC_HOSTS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "dev.azure.com",
];

/// Who a report comes from, as far as it can be told.
#[derive(Default)]
struct Origin {
    chat_id: Option<ChatId>,
    turn_id: Option<ChatTurnId>,
    run_id: Option<RunId>,
    driver: Option<String>,
}

fn invalid(why: impl Into<String>) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(why.into()).into()
}

/// `text` trimmed, refused when it is over `max` characters, or empty and `needed`.
fn bounded<'a>(field: &str, text: &'a str, max: usize, needed: bool) -> RpcResult<&'a str> {
    let text = text.trim();
    if needed && text.is_empty() {
        return Err(invalid(format!("a report needs `{field}`")));
    }
    if text.chars().count() > max {
        return Err(invalid(format!(
            "`{field}` is over {max} characters: say it shorter"
        )));
    }
    Ok(text)
}

fn title(kind: AgentFeedbackKind, subject: &str) -> String {
    format!("Agent report ({}): {subject}", kind.as_str())
}

/// The issue's body: the driver and version are added, no ids.
fn body(report: &AgentFeedback) -> String {
    let mut body = format!(
        "_Written by an agent and approved by the user in OpenThrottle._\n\n\
         **Subject:** {}\n\n### Expected\n\n{}\n\n### Actual\n\n{}",
        report.subject, report.expected, report.actual
    );
    if !report.workaround.is_empty() {
        body.push_str(&format!("\n\n### Workaround\n\n{}", report.workaround));
    }
    body.push_str(&format!(
        "\n\n---\nAgent: {}\nOpenThrottle: {}",
        report.driver.as_deref().unwrap_or("unknown"),
        report.version
    ));
    body
}

/// A name, and each word of it: a person's first and last name are theirs alone too.
fn add_name(names: &mut BTreeSet<String>, name: &str) {
    names.insert(name.trim().to_owned());
    names.extend(name.split_whitespace().map(str::to_owned));
}

/// A folder's path, and what it is called.
fn add_folder(terms: &mut PrivateTerms, names: &mut BTreeSet<String>, path: &str) {
    terms.places.push(path.to_owned());
    if let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) {
        names.insert(name.to_owned());
    }
}

/// A normalized remote: the whole of it, its path, and the owner and repository in it.
fn add_remote(terms: &mut PrivateTerms, names: &mut BTreeSet<String>, remote: &str) {
    let bare = remote.split_once("://").map_or(remote, |(_, rest)| rest);
    terms.places.push(remote.to_owned());
    terms.places.push(bare.to_owned());
    let Some((host, path)) = bare.split_once('/') else {
        return;
    };
    if !host.is_empty() && !PUBLIC_HOSTS.contains(&host) {
        terms.places.push(host.to_owned());
    }
    // `org/repo` of OpenThrottle itself is where the report goes.
    let (owner, name) = ot_api::domain::FEEDBACK_REPO;
    if !path.eq_ignore_ascii_case(&format!("{owner}/{name}")) {
        terms.places.push(path.to_owned());
    }
    names.extend(
        path.split('/')
            .filter(|part| !matches!(*part, "" | "_git"))
            .map(str::to_owned),
    );
}

impl Service {
    pub(crate) async fn submit_agent_feedback(
        &self,
        new: NewAgentFeedback,
    ) -> RpcResult<AgentFeedback> {
        if matches!(self.caller, Caller::Device(_) | Caller::Anonymous) {
            return Err(ApiError::Forbidden(
                "only an agent or a local client writes a report".to_owned(),
            )
            .into());
        }
        match self.agent_feedback_mode().await? {
            AgentFeedbackMode::Off => {
                return Err(invalid(
                    "agent feedback is turned off in OpenThrottle's settings. Nothing was kept; do \
                     not send it another way.",
                ));
            }
            AgentFeedbackMode::WhenAsked if self.caller.is_agent() && !new.user_asked => {
                return Err(invalid(
                    "the user only wants reports they ask for. Nothing was kept.",
                ));
            }
            AgentFeedbackMode::WhenAsked | AgentFeedbackMode::OnProblems => {}
        }
        let subject = new.subject.split_whitespace().collect::<Vec<_>>().join(" ");
        let subject = bounded("subject", &subject, AGENT_FEEDBACK_SUBJECT_MAX, true)?;
        let max = AGENT_FEEDBACK_TEXT_MAX;
        let expected = bounded("expected", &new.expected, max, true)?;
        let actual = bounded("actual", &new.actual, max, true)?;
        let workaround = bounded("workaround", &new.workaround, max, false)?;

        let origin = self.feedback_origin(&new).await?;
        let private = self.private_terms().await?;
        let mut report = AgentFeedback {
            id: AgentFeedbackId::new_v7(),
            kind: new.kind,
            subject: scrub_public(subject, &private),
            expected: scrub_public(expected, &private),
            actual: scrub_public(actual, &private),
            workaround: scrub_public(workaround, &private),
            user_asked: new.user_asked,
            chat_id: origin.chat_id,
            turn_id: origin.turn_id,
            run_id: origin.run_id,
            driver: origin.driver,
            version: ot_api::version::version_str().to_owned(),
            title: String::new(),
            body: String::new(),
            created_at: UnixMillis::now(),
            state: AgentFeedbackState::Pending,
        };
        report.title = title(report.kind, &report.subject);
        report.body = body(&report);

        // Counted and written under one lock, so reports sent at once cannot pass the limits.
        let _adding = self.agent_feedback_adding.lock().await;
        let kept = self.store.agent_feedback().await.map_err(store_error)?;
        let now = report.created_at.0;
        if kept.iter().any(|other| {
            other.created_at.0 > now - DAY_MS
                && other.subject.to_lowercase() == report.subject.to_lowercase()
        }) {
            return Err(invalid(format!(
                "there is already a report about {:?} from the last 24 hours. Nothing was kept; do \
                 not send it again.",
                report.subject
            )));
        }
        let same_origin = kept.iter().filter(|other| {
            if report.turn_id.is_some() {
                other.turn_id == report.turn_id
            } else if report.run_id.is_some() {
                other.run_id == report.run_id
            } else {
                other.turn_id.is_none()
                    && other.run_id.is_none()
                    && other.created_at.0 > now - UNNAMED_MS
            }
        });
        if same_origin.count() >= AGENT_FEEDBACK_PER_TURN {
            return Err(invalid(format!(
                "no more than {AGENT_FEEDBACK_PER_TURN} reports a turn. Nothing was kept; do not \
                 send it another way."
            )));
        }
        self.store
            .add_agent_feedback(&report)
            .await
            .map_err(store_error)?;
        Ok(report)
    }

    pub(crate) async fn list_agent_feedback(&self) -> RpcResult<Vec<AgentFeedback>> {
        if self.caller.is_agent() {
            return Err(
                ApiError::Forbidden("agents' reports are the user's to read".to_owned()).into(),
            );
        }
        self.store.agent_feedback().await.map_err(store_error)
    }

    pub(crate) async fn approve_agent_feedback(
        &self,
        id: AgentFeedbackId,
    ) -> RpcResult<AgentFeedback> {
        self.local_only("approve a report")?;
        if !self
            .store
            .claim_agent_feedback(id)
            .await
            .map_err(store_error)?
        {
            return Err(self.answered_already(id).await?);
        }
        let report = self.agent_feedback_by_id(id).await?;
        let issue = NewIssue {
            title: report.title,
            body: report.body,
            labels: report.kind.label().map(str::to_owned).into_iter().collect(),
            assignees: Vec::new(),
        };
        // Its own task: a client that goes away must not leave the report filed and not marked.
        let service = self.clone();
        let filing = tokio::spawn(async move {
            let filed = service.file_on_feedback_repo(&issue).await;
            let failure = filed.as_ref().err().map(ToString::to_string);
            let outcome = match &filed {
                Ok(filed) => Ok((filed.number, filed.url.as_str())),
                Err(_) => Err(failure.as_deref().unwrap_or_default()),
            };
            service.store.settle_agent_feedback(id, outcome).await
        });
        filing
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(store_error)?;
        self.agent_feedback_by_id(id).await
    }

    pub(crate) async fn decline_agent_feedback(
        &self,
        id: AgentFeedbackId,
    ) -> RpcResult<AgentFeedback> {
        self.local_only("decline a report")?;
        if !self
            .store
            .decline_agent_feedback(id)
            .await
            .map_err(store_error)?
        {
            return Err(self.answered_already(id).await?);
        }
        self.agent_feedback_by_id(id).await
    }

    async fn agent_feedback_by_id(&self, id: AgentFeedbackId) -> RpcResult<AgentFeedback> {
        let reports = self.store.agent_feedback().await.map_err(store_error)?;
        reports
            .into_iter()
            .find(|report| report.id == id)
            .ok_or_else(|| ApiError::NotFound("report".to_owned()).into())
    }

    /// Why a report could not be taken.
    async fn answered_already(
        &self,
        id: AgentFeedbackId,
    ) -> RpcResult<jsonrpsee::types::ErrorObjectOwned> {
        let how = match self.agent_feedback_by_id(id).await?.state {
            AgentFeedbackState::Filed { url, .. } => format!("was filed: {url}"),
            AgentFeedbackState::Declined => "was declined".to_owned(),
            _ => "is being filed".to_owned(),
        };
        Ok(invalid(format!("that report {how}")))
    }

    async fn agent_feedback_mode(&self) -> RpcResult<AgentFeedbackMode> {
        let setting = self
            .store
            .resolve_setting(SettingKey::FeedbackAgents, None)
            .await
            .map_err(store_error)?;
        Ok(setting
            .value
            .as_str()
            .and_then(AgentFeedbackMode::parse)
            .unwrap_or_default())
    }

    /// The turn or run a report names, and its driver. A grant outranks the ids sent with it.
    async fn feedback_origin(&self, new: &NewAgentFeedback) -> RpcResult<Origin> {
        let mut origin = Origin::default();
        let granted = new
            .grant
            .as_deref()
            .and_then(|grant| self.mcp.turn_grants.lookup(grant));
        if let Some(granted) = granted {
            origin.chat_id = Some(granted.chat);
            origin.turn_id = Some(granted.turn);
        } else if let Some(chat) = new.chat_id
            && self
                .store
                .get_chat(chat)
                .await
                .map_err(store_error)?
                .is_some()
        {
            origin.chat_id = Some(chat);
            // The running turn, whatever was sent, so the limit cannot be passed by naming others.
            let running = self
                .store
                .active_chat_turn(chat)
                .await
                .map_err(store_error)?
                .filter(|turn| turn.status == TurnStatus::Running);
            origin.turn_id = match (running, new.turn_id) {
                (Some(turn), _) => Some(turn.id),
                (None, Some(turn)) => self
                    .store
                    .get_chat_turn(turn)
                    .await
                    .map_err(store_error)?
                    .filter(|turn| turn.chat_id == chat)
                    .map(|turn| turn.id),
                (None, None) => None,
            };
        }
        if let Some(chat) = origin.chat_id {
            let chat = self.store.get_chat(chat).await.map_err(store_error)?;
            origin.driver = chat.map(|chat| chat.driver);
        }
        if let Some(run) = new.run_id
            && let Some(run) = self.store.get_run(run).await.map_err(store_error)?
        {
            origin.run_id = Some(run.id);
            origin.driver.get_or_insert(run.driver);
        }
        // Text from the caller goes into the issue only when it names a driver.
        if origin.driver.is_none() {
            origin.driver = new
                .driver
                .clone()
                .filter(|driver| self.drivers.get(driver).is_some());
        }
        Ok(origin)
    }

    /// The user's names and the names, folders and remotes of their registered work.
    async fn private_terms(&self) -> RpcResult<PrivateTerms> {
        let home = std::env::var("HOME").unwrap_or_default();
        let mut terms = PrivateTerms {
            home: home.clone(),
            ..PrivateTerms::default()
        };
        let mut names = BTreeSet::new();
        if let Ok(user) = std::env::var("USER") {
            add_name(&mut names, &user);
        }
        if let Some(folder) = Path::new(&home).file_name().and_then(|name| name.to_str()) {
            add_name(&mut names, folder);
        }
        // Where to ask git who the user is: at home, and in each checkout that overrides it.
        let mut folders = vec![PathBuf::from(&home)];
        for repository in self
            .store
            .list_repositories(true)
            .await
            .map_err(store_error)?
        {
            names.insert(repository.name);
            if let Some(remote) = &repository.remote_url {
                add_remote(&mut terms, &mut names, remote);
            }
        }
        for checkout in self.store.list_checkouts(None).await.map_err(store_error)? {
            add_folder(&mut terms, &mut names, &checkout.path);
            names.insert(checkout.display_name);
            if checkout.kind == ot_api::domain::CheckoutKind::Primary {
                folders.push(checkout.path.into());
            }
        }
        let projects = self.store.list_projects(true).await;
        for summary in projects.map_err(store_error)? {
            names.insert(summary.project.name);
        }
        let project_folders = self.store.list_all_project_folders().await;
        for folder in project_folders.map_err(store_error)? {
            add_folder(&mut terms, &mut names, &folder.path);
        }
        let git = Git::new("git");
        for folder in folders {
            let asked = git
                .output(
                    &folder,
                    &["config", "--get", "user.name"],
                    &CancellationToken::new(),
                )
                .await;
            // A folder that is gone, or no name set: there is nothing to mask from it.
            if let Ok(said) = asked
                && said.success
            {
                add_name(&mut names, &said.stdout);
            }
        }
        terms.names = names.into_iter().collect();
        Ok(terms)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ot_api::domain::{
        CheckoutKind, DeviceId, DevicePreset, IssueTrackerKind, NewCheckout, NewProject,
        NewRepository, SettingsScope,
    };
    use ot_issues::{FakeTracker, FakeTrackerCall};
    use serde_json::{Value, json};

    use super::*;
    use crate::Config;

    const TOKEN: &str = "ghp_a1B2c3D4e5F6g7H8i9J0k1L2m3N4";

    struct Fixture {
        dir: tempfile::TempDir,
        service: Service,
        tracker: Arc<FakeTracker>,
    }

    async fn fixture() -> anyhow::Result<Fixture> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let tracker = Arc::new(FakeTracker::new(IssueTrackerKind::GitHub));
        let service = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .with_fake_tracker(Arc::clone(&tracker));
        Ok(Fixture {
            dir,
            service,
            tracker,
        })
    }

    async fn call(
        service: &Service,
        caller: Caller,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let methods = service.methods_for(caller)?;
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (reply, _) = methods.raw_json_request(&request.to_string(), 1).await?;
        Ok(serde_json::from_str(reply.get())?)
    }

    fn report(subject: &str) -> Value {
        json!({"report": {
            "kind": "confusing", "subject": subject, "userAsked": true,
            "expected": "one thing", "actual": "another",
        }})
    }

    async fn submit(service: &Service, params: Value) -> anyhow::Result<Value> {
        call(
            service,
            Caller::LEGACY_AGENT,
            "agentFeedback.submit",
            params,
        )
        .await
    }

    async fn local(service: &Service, method: &str, params: Value) -> anyhow::Result<Value> {
        call(service, Caller::Local, method, params).await
    }

    fn refusal(reply: &Value) -> &str {
        reply["error"]["message"].as_str().unwrap_or_default()
    }

    fn filed(tracker: &FakeTracker) -> Vec<NewIssue> {
        tracker
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                FakeTrackerCall::Create(issue) => Some(issue),
                _ => None,
            })
            .collect()
    }

    async fn set_mode(service: &Service, mode: &str) -> anyhow::Result<()> {
        service
            .store
            .set_setting(
                SettingsScope::Global,
                SettingKey::FeedbackAgents,
                &json!(mode),
            )
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn what_is_listed_is_scrubbed_and_is_exactly_what_is_filed() -> anyhow::Result<()> {
        let fx = fixture().await?;
        let folder = fx.dir.path().join("zeppelin-checkout");
        std::fs::create_dir(&folder)?;
        let repository = fx
            .service
            .store
            .register_repository(NewRepository {
                name: "zeppelin".to_owned(),
                remote_url: Some("git@git.acme.example:hindenburg/zeppelin.git".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        fx.service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: folder.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        fx.service
            .store
            .create_project(NewProject {
                id: None,
                name: "Moonraker".to_owned(),
                description: None,
                abbreviation: None,
                color: None,
            })
            .await?;
        let home = std::env::var("HOME")?;
        let reply = submit(
            &fx.service,
            json!({"report": {
                "kind": "bug", "subject": "ot plan", "userAsked": true, "driver": "claude",
                "expected": format!("zeppelin and Moonraker at {home}/code/x"),
                "actual": "hindenburg@zeppelin.example saw git.acme.example/hindenburg/zeppelin",
                "workaround": format!("use {TOKEN} in {}", folder.display()),
            }}),
        )
        .await?;
        assert_eq!(reply["result"]["state"]["kind"], "pending", "{reply}");
        assert!(filed(&fx.tracker).is_empty());

        let listed = local(&fx.service, "agentFeedback.list", json!({})).await?;
        let listed = &listed["result"][0];
        let kept = listed.to_string().to_lowercase();
        for secret in [
            "zeppelin",
            "moonraker",
            "hindenburg",
            "acme",
            &home.to_lowercase(),
            &TOKEN.to_lowercase(),
        ] {
            assert!(!kept.contains(secret), "{secret} in {kept}");
        }

        let approved = local(
            &fx.service,
            "agentFeedback.approve",
            json!({"id": listed["id"]}),
        )
        .await?;
        assert_eq!(approved["result"]["state"]["kind"], "filed", "{approved}");
        let issues = filed(&fx.tracker);
        assert_eq!(issues.len(), 1);
        assert_eq!(json!(issues[0].title), listed["title"]);
        assert_eq!(json!(issues[0].body), listed["body"]);
        assert_eq!(issues[0].labels, ["bug"]);
        assert!(issues[0].body.contains("Agent: claude"));
        assert!(
            !issues[0]
                .body
                .contains(listed["id"].as_str().unwrap_or_default())
        );
        Ok(())
    }

    #[tokio::test]
    async fn two_approvals_at_once_file_one_issue() -> anyhow::Result<()> {
        let fx = fixture().await?;
        let id = submit(&fx.service, report("general")).await?["result"]["id"].clone();
        let (one, other) = tokio::join!(
            local(&fx.service, "agentFeedback.approve", json!({"id": id})),
            local(&fx.service, "agentFeedback.approve", json!({"id": id})),
        );
        let (one, other) = (one?, other?);
        assert_eq!(
            [&one, &other]
                .iter()
                .filter(|reply| reply.get("error").is_some())
                .count(),
            1,
            "{one} {other}"
        );
        assert_eq!(filed(&fx.tracker).len(), 1);
        let declined = local(&fx.service, "agentFeedback.decline", json!({"id": id})).await?;
        assert!(refusal(&declined).contains("was filed"), "{declined}");
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_filing_can_be_retried() -> anyhow::Result<()> {
        let fx = fixture().await?;
        let id = submit(&fx.service, report("general")).await?["result"]["id"].clone();
        let away = fx
            .service
            .clone()
            .with_fake_tracker(Arc::new(FakeTracker::unreachable(IssueTrackerKind::GitHub)));
        let failed = local(&away, "agentFeedback.approve", json!({"id": id})).await?;
        assert_eq!(failed["result"]["state"]["kind"], "failed", "{failed}");
        let retried = local(&fx.service, "agentFeedback.approve", json!({"id": id})).await?;
        assert_eq!(retried["result"]["state"]["kind"], "filed", "{retried}");
        Ok(())
    }

    #[tokio::test]
    async fn only_the_user_answers_and_the_setting_is_kept() -> anyhow::Result<()> {
        let fx = fixture().await?;
        let id = submit(&fx.service, report("general")).await?["result"]["id"].clone();
        let device = Caller::Device(DeviceId::new_v7());
        for caller in [Caller::LEGACY_AGENT, device] {
            for method in ["agentFeedback.approve", "agentFeedback.decline"] {
                let reply = call(&fx.service, caller, method, json!({"id": id})).await?;
                assert!(reply.get("error").is_some(), "{method}: {reply}");
            }
        }
        let full = fx
            .service
            .methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes());
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "agentFeedback.submit", "params": report("a"),
        });
        let (reply, _) = full.raw_json_request(&request.to_string(), 1).await?;
        assert!(
            reply.get().contains("only an agent or a local client"),
            "{reply}"
        );

        let mut unasked = report("unasked");
        unasked["report"]["userAsked"] = json!(false);
        let reply = submit(&fx.service, unasked.clone()).await?;
        assert!(refusal(&reply).contains("they ask for"), "{reply}");
        set_mode(&fx.service, "onProblems").await?;
        let reply = submit(&fx.service, unasked).await?;
        assert_eq!(reply["result"]["state"]["kind"], "pending", "{reply}");

        set_mode(&fx.service, "off").await?;
        let reply = submit(&fx.service, report("off")).await?;
        assert!(refusal(&reply).contains("turned off"), "{reply}");
        assert!(filed(&fx.tracker).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_turn_gets_three_reports_and_a_subject_one_a_day() -> anyhow::Result<()> {
        let fx = fixture().await?;
        let grant = fx
            .service
            .mcp
            .turn_grants
            .issue(ChatId::new_v7(), ChatTurnId::new_v7())
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        let granted = |subject: &str| {
            let mut params = report(subject);
            params["report"]["grant"] = json!(grant.token().expose());
            params
        };
        for subject in ["one", "two", "three"] {
            let reply = submit(&fx.service, granted(subject)).await?;
            assert!(reply.get("result").is_some(), "{reply}");
        }
        let fourth = submit(&fx.service, granted("four")).await?;
        assert!(refusal(&fourth).contains("3 reports a turn"), "{fourth}");
        let again = submit(&fx.service, report("ONE")).await?;
        assert!(refusal(&again).contains("last 24 hours"), "{again}");
        let long = submit(&fx.service, report(&"x".repeat(81))).await?;
        assert!(refusal(&long).contains("over 80"), "{long}");
        Ok(())
    }
}
