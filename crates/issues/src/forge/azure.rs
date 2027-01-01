//! Azure Boards work items through the `az` CLI (the `azure-devops` extension).
//!
//! Every call is a typed argv with `--org` and `--output json`. Text a person wrote (a comment or
//! a description) never rides in argv: it is written to a private temp file and handed over with
//! `az devops invoke --in-file`, which the file's guard deletes afterwards.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use ot_loop::AzureRepo;
use ot_store::domain::{
    Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueCycle, IssueEstimate, IssueFilter, IssueLabel, IssueParent, IssuePriority,
    IssuePriorityRank, IssueState, IssueStateCategory, IssueStateFilter, IssueSummary,
    IssueTrackerKind, IssueTransition, IssueUser, LinkedPullRequest, LinkedPullRequestState,
    NewIssue,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cli::{Call, issue_number, parse_json, run};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, checked_new_issue, comment_body, rfc3339,
    timestamp_ms,
};

/// The states a work item counts as closed in, when a listing wants open or closed issues. WIQL
/// cannot filter on a state's category, so this names the states the built-in Basic, Agile, Scrum
/// and CMMI processes use; a custom process's closed states are removed again after the listing
/// by their real category.
const CLOSED_STATES: &str = "'Closed','Done','Removed','Resolved'";

/// The comments API is still a preview on Azure DevOps Services.
const COMMENTS_API: &str = "7.1-preview";

/// The work item fields a listing reads. `az boards query` fetches only the columns the WIQL
/// selects. Fields are defined per organization, so selecting `StoryPoints` (Agile), `Effort`
/// (Scrum) and `Size` (CMMI) works whichever process a project uses; a type without one simply
/// leaves it out. `az` stops adding columns once their names pass 800 characters in all (these are
/// under 400).
const LIST_COLUMNS: &str = "[System.Id], [System.Title], [System.State], [System.AssignedTo], \
     [System.Tags], [System.ChangedDate], [System.CreatedDate], [System.CreatedBy], \
     [System.TeamProject], [System.WorkItemType], \
     [System.AreaPath], [System.IterationPath], [System.Parent], \
     [Microsoft.VSTS.Common.Priority], [Microsoft.VSTS.Scheduling.StoryPoints], \
     [Microsoft.VSTS.Scheduling.Effort], [Microsoft.VSTS.Scheduling.Size]";

/// The most work items one `az boards query` returns; it drops the rest without saying so.
const QUERY_CAP: usize = 1_000;

/// Azure DevOps itself, as `az rest --resource` names it to get a token.
const AZURE_DEVOPS_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";

/// The priority field: 1 (most urgent) to 4.
const PRIORITY_FIELD: &str = "Microsoft.VSTS.Common.Priority";

/// The estimate fields, in the order they are tried, with the unit each counts in.
const ESTIMATE_FIELDS: [(&str, Option<&str>); 3] = [
    ("Microsoft.VSTS.Scheduling.StoryPoints", Some("points")),
    ("Microsoft.VSTS.Scheduling.Effort", None),
    ("Microsoft.VSTS.Scheduling.Size", None),
];

/// The relation pointing at a work item's parent.
const PARENT_RELATION: &str = "System.LinkTypes.Hierarchy-Reverse";

/// An artifact link's URL prefix for a pull request: `…/<project id>%2F<repo id>%2F<number>`.
const PULL_REQUEST_ARTIFACT: &str = "vstfs:///Git/PullRequestId/";

/// Linked pull requests read with a work item, one `az repos pr show` each.
const LINKED_PULL_REQUEST_CAP: usize = 20;

/// WIQL has no count, so a tab is counted by asking for up to this many ids, and one more to
/// know whether there are more.
const COUNT_CAP: usize = 1_000;

/// Work items in one Azure DevOps project, through `az boards`.
#[derive(Debug)]
pub struct AzureTracker {
    /// The `az` program.
    pub az: OsString,
    /// The `PATH` `az` runs with; `None` keeps the daemon's.
    pub path: Option<OsString>,
    /// The checkout the calls run in.
    pub dir: PathBuf,
    /// The organization URL passed as `--org` (`https://dev.azure.com/acme`).
    pub org_url: String,
    /// The project work items live in.
    pub project: String,
    /// The repository's name, whose pull requests are listed.
    pub(super) repository: String,
    /// The repository's web page, which its pull requests' pages are under.
    pub(super) web_url: String,
    /// The type listed and created. `Issue` fits the Basic process; Agile, Scrum and CMMI projects
    /// use `User Story`, `Product Backlog Item`, `Requirement` or `Bug`, so callers may set it.
    pub work_item_type: String,
    /// States per work item type, asked of Azure once.
    states: Mutex<HashMap<String, Vec<IssueState>>>,
}

impl AzureTracker {
    /// The tracker for the repository `remote_url` points at; `None` when it is not an Azure
    /// DevOps remote.
    #[must_use]
    pub fn for_remote(dir: PathBuf, remote_url: &str) -> Option<Self> {
        let repo = AzureRepo::parse(remote_url)?;
        Some(Self {
            az: OsString::from("az"),
            path: None,
            dir,
            org_url: repo.org_url,
            repository: repo.repo,
            web_url: repo.web_url,
            project: repo.project,
            work_item_type: "Issue".to_owned(),
            states: Mutex::new(HashMap::new()),
        })
    }

    /// Run `az <args> --org <org> --output json`; `--project` is up to the caller.
    pub(super) async fn az(
        &self,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        self.az_with_stdin(args, None, cancel).await
    }

    /// [`Self::az`] with `stdin` piped, for a request body (`--in-file /dev/stdin`).
    pub(super) async fn az_with_stdin(
        &self,
        args: &[&str],
        stdin: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let mut full: Vec<&str> = args.to_vec();
        full.extend(["--org", &self.org_url, "--output", "json"]);
        let call = Call {
            program: &self.az,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &full,
            env: &[],
            stdin,
        };
        run(&call, cancel).await
    }

    fn issue_url(&self, project: &str, id: u64) -> String {
        format!(
            "{}/{}/_workitems/edit/{id}",
            self.org_url.trim_end_matches('/'),
            percent_encode(project)
        )
    }

    /// The states of work item type `work_item_type`, with their categories.
    async fn states_for(
        &self,
        work_item_type: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueState>, IssueError> {
        if let Some(known) = self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(work_item_type)
        {
            return Ok(known.clone());
        }
        let project = format!("project={}", self.project);
        let kind = format!("type={work_item_type}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "workItemTypeStates",
                    "--route-parameters",
                    &project,
                    &kind,
                    "--api-version",
                    "7.1-preview",
                ],
                cancel,
            )
            .await?;
        let states = parse_states(&parse_json("az", &out)?);
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(work_item_type.to_owned(), states.clone());
        Ok(states)
    }

    /// Like [`Self::states_for`], but a listing is still worth showing when Azure will not name the
    /// states: only cancellation fails it.
    async fn states_or_empty(
        &self,
        work_item_type: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueState>, IssueError> {
        match self.states_for(work_item_type, cancel).await {
            Ok(states) => Ok(states),
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(_) => Ok(Vec::new()),
        }
    }

    async fn show(&self, id: u64, cancel: &CancellationToken) -> Result<Value, IssueError> {
        let id = id.to_string();
        let out = self
            .az(&["boards", "work-item", "show", "--id", &id], cancel)
            .await?;
        parse_json("az", &out)
    }

    fn summary_of(&self, item: &Value, states: &[IssueState]) -> Result<IssueSummary, IssueError> {
        summary_from_item(item, states, &self.org_url, &self.project)
    }

    /// The work items `wiql` finds, at most [`QUERY_CAP`].
    async fn query(
        &self,
        wiql: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, IssueError> {
        let project = &self.project;
        let out = self
            .az(
                &["boards", "query", "--wiql", wiql, "--project", project],
                cancel,
            )
            .await?;
        // `az` prints nothing at all when nothing matches.
        if out.trim().is_empty() {
            return Ok(Vec::new());
        }
        Ok(parse_json::<Option<Vec<Value>>>("az", &out)?.unwrap_or_default())
    }

    /// Read in order of id, each page starting after the last id of the one before.
    async fn do_changed_since(
        &self,
        since: i64,
        cancel: &CancellationToken,
    ) -> Result<ChangedIssues, IssueError> {
        // `az boards query` compares whole days, in a time zone it does not say: ask from the day
        // before and compare the time here.
        let day = rfc3339(since.saturating_sub(24 * 60 * 60 * 1000))?;
        let day = day.split('T').next().unwrap_or_default();
        let states = self.states_or_empty(&self.work_item_type, cancel).await?;
        let mut issues = Vec::new();
        let mut after = 0;
        loop {
            let items = self
                .query(&changed_wiql(&self.work_item_type, day, after), cancel)
                .await?;
            for item in &items {
                after = after.max(item_id(item)?);
                let summary = self.summary_of(item, &states)?;
                let changed = summary.updated_at.as_deref().and_then(timestamp_ms);
                if changed.is_none_or(|at| at >= since) {
                    issues.push(summary);
                }
            }
            if items.len() < QUERY_CAP {
                return Ok(ChangedIssues::new(issues));
            }
        }
    }

    /// The signed-in account, read from a work item it opened: `az boards` has no command for it, and
    /// `az devops invoke` does not reach the service that has. For an account that opened none,
    /// that service is asked with `az rest`, which needs `az login` and not only a saved token.
    async fn do_signed_in_user(&self, cancel: &CancellationToken) -> Result<IssueUser, IssueError> {
        let wiql = "SELECT [System.Id], [System.CreatedBy] FROM WorkItems \
                    WHERE [System.TeamProject] = @project AND [System.CreatedBy] = @Me \
                    ORDER BY [System.Id] DESC";
        let own = self.query(wiql, cancel).await?;
        if let Some(me) = own.iter().find_map(opened_by) {
            return Ok(me);
        }
        let url = format!(
            "{}/_apis/connectionData?api-version=7.1-preview",
            self.org_url.trim_end_matches('/')
        );
        let call = Call {
            program: &self.az,
            path: self.path.as_ref(),
            dir: &self.dir,
            args: &[
                "rest",
                "--method",
                "get",
                "--resource",
                AZURE_DEVOPS_RESOURCE,
                "--url",
                &url,
                "--output",
                "json",
            ],
            env: &[],
            stdin: None,
        };
        let me = match run(&call, cancel).await {
            Ok(out) => connected_user(&parse_json("az", &out)?),
            Err(IssueError::Cancelled) => return Err(IssueError::Cancelled),
            Err(_) => None,
        };
        me.ok_or_else(|| {
            IssueError::Unavailable(
                "Azure DevOps did not say who is signed in: run `az login`, or open a work item \
                 in this project"
                    .to_owned(),
            )
        })
    }

    async fn list_items(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<Vec<IssueSummary>, IssueError> {
        let items = self
            .query(&build_wiql(&self.work_item_type, filter), cancel)
            .await?;
        let states = self.states_or_empty(&self.work_item_type, cancel).await?;
        let mut issues = Vec::new();
        for item in &items {
            let summary = self.summary_of(item, &states)?;
            let rank = summary
                .priority
                .as_ref()
                .map_or(IssuePriorityRank::None, |priority| priority.rank);
            if filter.state.admits(summary.state.category)
                && filter.priority.is_none_or(|wanted| wanted == rank)
            {
                issues.push(summary);
            }
        }
        issues.truncate(filter.capped_limit());
        self.fill_parent_titles(&mut issues, cancel).await?;
        Ok(issues)
    }

    /// Fill in the titles of `issues`' parents, which a work item names only by id, with one
    /// query. A parent that cannot be read keeps an empty title; only cancellation fails.
    async fn fill_parent_titles(
        &self,
        issues: &mut [IssueSummary],
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let mut ids: Vec<&str> = issues
            .iter()
            .filter_map(|issue| issue.parent.as_ref().map(|parent| parent.key.as_str()))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        let wiql = format!(
            "SELECT [System.Id], [System.Title] FROM WorkItems WHERE [System.Id] IN ({})",
            ids.join(", ")
        );
        let answer = self
            .az(
                &[
                    "boards",
                    "query",
                    "--wiql",
                    &wiql,
                    "--project",
                    &self.project,
                ],
                cancel,
            )
            .await;
        let items: Vec<Value> = match answer {
            Ok(out) => parse_json("az", &out).unwrap_or_default(),
            Err(IssueError::Cancelled) => return Err(IssueError::Cancelled),
            Err(_) => return Ok(()),
        };
        let titles: HashMap<String, String> = items
            .iter()
            .filter_map(|item| {
                let id = item_id(item).ok()?;
                let title = item.pointer("/fields/System.Title")?.as_str()?;
                Some((id.to_string(), title.to_owned()))
            })
            .collect();
        for parent in issues.iter_mut().filter_map(|issue| issue.parent.as_mut()) {
            if let Some(title) = titles.get(&parent.key) {
                title.clone_into(&mut parent.title);
            }
        }
        Ok(())
    }

    /// `az devops invoke --area wit …` with `args` after the area; `None` when it failed for any
    /// reason but cancellation, for the parts of an issue that are worth showing without.
    async fn invoke_soft(
        &self,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, IssueError> {
        let mut full = vec!["devops", "invoke", "--area", "wit"];
        full.extend_from_slice(args);
        match self.az(&full, cancel).await {
            Ok(out) => Ok(parse_json("az", &out).ok()),
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(_) => Ok(None),
        }
    }

    /// When the iteration with id `iteration_id` ends, from its classification node.
    async fn iteration_end(
        &self,
        iteration_id: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, IssueError> {
        let Some(iteration_id) = iteration_id else {
            return Ok(None);
        };
        let route = format!("project={}", self.project);
        let ids = format!("ids={iteration_id}");
        let answer = self
            .invoke_soft(
                &[
                    "--resource",
                    "classificationNodes",
                    "--route-parameters",
                    &route,
                    "--query-parameters",
                    &ids,
                    "--api-version",
                    "7.1",
                ],
                cancel,
            )
            .await?;
        Ok(answer.and_then(|answer| {
            answer
                .pointer("/value/0/attributes/finishDate")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }))
    }

    /// Work item `id`'s updates, oldest first.
    async fn updates(&self, id: u64, cancel: &CancellationToken) -> Result<Value, IssueError> {
        let route = format!("project={}", self.project);
        let route_id = format!("id={id}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "updates",
                    "--route-parameters",
                    &route,
                    &route_id,
                    "--api-version",
                    "7.1",
                ],
                cancel,
            )
            .await?;
        parse_json("az", &out)
    }

    /// The pull requests `links` names, each read with `az repos pr show`, all at once. One that
    /// cannot be read is left out; only cancellation fails.
    async fn pull_requests(
        &self,
        links: Vec<PullRequestLink>,
        cancel: &CancellationToken,
    ) -> Result<Vec<LinkedPullRequest>, IssueError> {
        let mut reads = tokio::task::JoinSet::new();
        for (index, link) in links.into_iter().enumerate() {
            let az = self.az.clone();
            let path = self.path.clone();
            let dir = self.dir.clone();
            let org_url = self.org_url.clone();
            let cancel = cancel.clone();
            reads.spawn(async move {
                let number = link.number.to_string();
                let args = [
                    "repos", "pr", "show", "--id", &number, "--org", &org_url, "--output", "json",
                ];
                let call = Call {
                    program: &az,
                    path: path.as_ref(),
                    dir: &dir,
                    args: &args,
                    env: &[],
                    stdin: None,
                };
                let answer = run(&call, &cancel).await;
                (index, link, answer)
            });
        }
        let mut linked = Vec::new();
        while let Some(joined) = reads.join_next().await {
            let Ok((index, link, answer)) = joined else {
                continue;
            };
            match answer {
                Ok(out) => {
                    if let Ok(answer) = parse_json::<Value>("az", &out) {
                        linked.push((index, linked_pull_request(&answer, &link, &self.org_url)));
                    }
                }
                Err(IssueError::Cancelled) => return Err(IssueError::Cancelled),
                Err(_) => {}
            }
        }
        linked.sort_by_key(|(index, _)| *index);
        Ok(linked.into_iter().map(|(_, request)| request).collect())
    }

    /// Set work item `id`'s fields with a JSON patch, read from a temp file.
    async fn patch_item(
        &self,
        id: u64,
        patch: &Value,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let file = TempJson::write(&patch.to_string())?;
        let route = format!("project={}", self.project);
        let route_id = format!("id={id}");
        self.az(
            &[
                "devops",
                "invoke",
                "--area",
                "wit",
                "--resource",
                "workItems",
                "--route-parameters",
                &route,
                &route_id,
                "--http-method",
                "PATCH",
                "--media-type",
                "application/json-patch+json",
                "--api-version",
                "7.1",
                "--in-file",
                &file.path_text(),
            ],
            cancel,
        )
        .await
    }

    /// How many work items `filter` matches, up to [`COUNT_CAP`]: WIQL's ids with `$top`.
    async fn count(
        &self,
        filter: &IssueFilter,
        cancel: &CancellationToken,
    ) -> Result<IssueCount, IssueError> {
        let body = serde_json::json!({ "query": build_wiql(&self.work_item_type, filter) });
        let file = TempJson::write(&body.to_string())?;
        let route = format!("project={}", self.project);
        let top = format!("$top={}", COUNT_CAP + 1);
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "wiql",
                    "--route-parameters",
                    &route,
                    "--query-parameters",
                    &top,
                    "--http-method",
                    "POST",
                    "--api-version",
                    "7.1",
                    "--in-file",
                    &file.path_text(),
                ],
                cancel,
            )
            .await?;
        let answer: Value = parse_json("az", &out)?;
        let found = answer
            .get("workItems")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        Ok(IssueCount {
            count: found.min(COUNT_CAP) as u64,
            at_least: found > COUNT_CAP,
        })
    }

    async fn get_issue(&self, key: &str, cancel: &CancellationToken) -> Result<Issue, IssueError> {
        let id = issue_number(key)?;
        let item = self.show(id, cancel).await?;
        let states = self
            .states_or_empty(&item_type(&item, &self.work_item_type), cancel)
            .await?;
        let mut summary = self.summary_of(&item, &states)?;
        let fields = item.get("fields");
        let text = |name: &str| {
            fields
                .and_then(|f| f.get(name))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let route = format!("project={}", self.project);
        let route_id = format!("workItemId={id}");
        let comments = async {
            let out = self
                .az(
                    &[
                        "devops",
                        "invoke",
                        "--area",
                        "wit",
                        "--resource",
                        "comments",
                        "--route-parameters",
                        &route,
                        &route_id,
                        "--api-version",
                        COMMENTS_API,
                    ],
                    cancel,
                )
                .await?;
            parse_json::<Value>("az", &out)
        };
        // A work item on the project's root iteration is in no cycle, so it is not looked up.
        let iteration_id = summary
            .cycle
            .is_some()
            .then(|| {
                fields
                    .and_then(|f| f.get("System.IterationId"))
                    .and_then(Value::as_u64)
            })
            .flatten();
        let links: Vec<PullRequestLink> = pull_request_links(&item)
            .into_iter()
            .take(LINKED_PULL_REQUEST_CAP)
            .collect();
        let (comments, updates, ends_at, linked, ()) = tokio::try_join!(
            comments,
            self.updates(id, cancel),
            self.iteration_end(iteration_id, cancel),
            self.pull_requests(links, cancel),
            self.fill_parent_titles(std::slice::from_mut(&mut summary), cancel),
        )?;
        if let Some(cycle) = summary.cycle.as_mut() {
            cycle.ends_at = ends_at;
        }
        let author = fields
            .and_then(|f| f.get("System.CreatedBy"))
            .and_then(identity);
        Ok(Issue {
            body: text("System.Description").unwrap_or_default(),
            reporter: author.clone(),
            activity: activity_from_updates(author.clone(), summary.created_at.clone(), &updates),
            author,
            comments: parse_comments(&comments),
            linked_pull_requests: linked,
            capabilities: CAPABILITIES,
            ..Issue::new(summary)
        })
    }

    async fn add_comment(
        &self,
        key: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueComment, IssueError> {
        let body = comment_body(body)?;
        let id = issue_number(key)?;
        let payload = serde_json::json!({ "text": body }).to_string();
        let file = TempJson::write(&payload)?;
        let route = format!("project={}", self.project);
        let route_id = format!("workItemId={id}");
        let out = self
            .az(
                &[
                    "devops",
                    "invoke",
                    "--area",
                    "wit",
                    "--resource",
                    "comments",
                    "--route-parameters",
                    &route,
                    &route_id,
                    "--http-method",
                    "POST",
                    "--api-version",
                    COMMENTS_API,
                    "--in-file",
                    &file.path_text(),
                ],
                cancel,
            )
            .await?;
        let recorded: Value = parse_json("az", &out)?;
        let mut comment = comment_from(&recorded).unwrap_or_default();
        if comment.body.is_empty() {
            body.clone_into(&mut comment.body);
        }
        Ok(comment)
    }

    /// The work item as a summary, its type's states, and the moves it can make.
    async fn load_transitions(
        &self,
        id: u64,
        cancel: &CancellationToken,
    ) -> Result<(IssueSummary, Vec<IssueState>, Vec<IssueTransition>), IssueError> {
        let item = self.show(id, cancel).await?;
        let states = self
            .states_for(&item_type(&item, &self.work_item_type), cancel)
            .await?;
        let summary = self.summary_of(&item, &states)?;
        let moves = transitions_from(&states, &summary.state.name);
        Ok((summary, states, moves))
    }

    async fn make_transition(
        &self,
        key: &str,
        transition: &str,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let id = issue_number(key)?;
        let (_, states, moves) = self.load_transitions(id, cancel).await?;
        let chosen = moves
            .iter()
            .find(|candidate| candidate.id == transition)
            .ok_or_else(|| {
                IssueError::Invalid(format!(
                    "{transition:?} is not a state work item {id} can move to"
                ))
            })?;
        let id_text = id.to_string();
        let out = self
            .az(
                &[
                    "boards",
                    "work-item",
                    "update",
                    "--id",
                    &id_text,
                    "--state",
                    &chosen.id,
                ],
                cancel,
            )
            .await?;
        self.summary_of(&parse_json("az", &out)?, &states)
    }

    async fn create_issue(
        &self,
        issue: &NewIssue,
        cancel: &CancellationToken,
    ) -> Result<IssueSummary, IssueError> {
        let issue = checked_new_issue(issue)?;
        let tags = format!("System.Tags={}", issue.labels.join("; "));
        let mut args = vec![
            "boards",
            "work-item",
            "create",
            "--type",
            self.work_item_type.as_str(),
            "--title",
            issue.title.as_str(),
            "--project",
            self.project.as_str(),
        ];
        if !issue.labels.is_empty() {
            args.extend(["--fields", tags.as_str()]);
        }
        if let Some(assignee) = issue.assignees.first() {
            args.extend(["--assigned-to", assignee.as_str()]);
        }
        let out = self.az(&args, cancel).await?;
        let created: Value = parse_json("az", &out)?;
        let id = item_id(&created)?;
        if !issue.body.is_empty() {
            // The body is set after creation, through a JSON patch read from a file.
            let patch = serde_json::json!([
                { "op": "add", "path": "/fields/System.Description", "value": issue.body }
            ]);
            self.patch_item(id, &patch, cancel)
                .await
                .map_err(|err| match err {
                    IssueError::Cancelled => IssueError::Cancelled,
                    other => IssueError::Failed(format!(
                        "created work item {id} but could not set its description: {other}"
                    )),
                })?;
        }
        let states = self
            .states_or_empty(&item_type(&created, &self.work_item_type), cancel)
            .await?;
        self.summary_of(&created, &states)
    }
}

impl IssueTracker for AzureTracker {
    fn kind(&self) -> IssueTrackerKind {
        IssueTrackerKind::AzureDevOps
    }

    fn capabilities(&self) -> IssueCapabilities {
        CAPABILITIES
    }

    fn priorities<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssuePriority>, IssueError>> {
        Box::pin(async move { Ok((1..=4).filter_map(priority_from_number).collect()) })
    }

    /// A JSON patch on the priority field: `add` sets it, `remove` clears it (a process that
    /// requires a priority refuses that).
    fn set_priority<'a>(
        &'a self,
        key: &'a str,
        priority_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            let id = issue_number(key)?;
            let path = format!("/fields/{PRIORITY_FIELD}");
            let patch = match priority_id.map(str::trim) {
                None | Some("") => serde_json::json!([{ "op": "remove", "path": path }]),
                Some(wanted) => {
                    let number = wanted
                        .parse::<u64>()
                        .ok()
                        .filter(|number| priority_from_number(*number).is_some())
                        .ok_or_else(|| {
                            IssueError::Invalid(format!("Azure DevOps has no priority {wanted:?}"))
                        })?;
                    serde_json::json!([{ "op": "add", "path": path, "value": number }])
                }
            };
            self.patch_item(id, &patch, cancel).await?;
            self.get_issue(key, cancel).await
        })
    }

    /// Open and assigned to me, counted by asking WIQL for up to [`COUNT_CAP`] ids each. Closed
    /// and all could be huge, so they stay unanswered.
    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move {
            let open = IssueFilter::default();
            let assigned = IssueFilter {
                assignee: Some("@me".to_owned()),
                ..IssueFilter::default()
            };
            let (open, assigned) =
                tokio::try_join!(self.count(&open, cancel), self.count(&assigned, cancel),)?;
            Ok(IssueCounts {
                open: Some(open),
                assigned: Some(assigned),
                ..IssueCounts::default()
            })
        })
    }

    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(self.do_changed_since(since, cancel))
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(self.do_signed_in_user(cancel))
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(self.list_items(filter, cancel))
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(self.get_issue(key, cancel))
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(self.add_comment(key, body, cancel))
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move {
            let id = issue_number(key)?;
            let (_, _, moves) = self.load_transitions(id, cancel).await?;
            Ok(moves)
        })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.make_transition(key, transition, cancel))
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(self.create_issue(issue, cancel))
    }
}

/// What Azure Boards adds to the basics: priority (settable), area path as the project,
/// iteration path as the cycle, story points, effort or size as the estimate, the parent work
/// item, updates as activity, and capped counts.
const CAPABILITIES: IssueCapabilities = IssueCapabilities {
    edit_issue: false,
    edit_comment: false,
    delete_issue: false,
    delete_comment: false,
    pin: false,
    hide_comment: false,
    set_assignees: false,
    multiple_assignees: false,
    set_labels: false,
    close_reasons: false,
    issue_types: false,
    milestones: false,
    priority: true,
    set_priority: true,
    project: true,
    cycle: true,
    estimate: true,
    parent: true,
    activity: true,
    counts: true,
};

/// A private temp file holding a JSON request body, deleted when dropped.
struct TempJson(PathBuf);

impl TempJson {
    fn write(json: &str) -> Result<Self, IssueError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "ot-azure-{}-{nanos}-{}.json",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|err| IssueError::Failed(format!("could not write a temp file: {err}")))?;
        let guard = Self(path);
        file.write_all(json.as_bytes())
            .map_err(|err| IssueError::Failed(format!("could not write a temp file: {err}")))?;
        Ok(guard)
    }

    fn path_text(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempJson {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `text` with everything outside the unreserved set as `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `text` as a WIQL string literal's contents: a quote is doubled.
fn wiql_escape(text: &str) -> String {
    text.replace('\'', "''")
}

/// The WIQL a listing asks `az boards query` for.
fn build_wiql(work_item_type: &str, filter: &IssueFilter) -> String {
    let mut clauses = vec![
        "[System.TeamProject] = @project".to_owned(),
        format!("[System.WorkItemType] = '{}'", wiql_escape(work_item_type)),
    ];
    match filter.state {
        IssueStateFilter::Open => {
            clauses.push(format!("[System.State] NOT IN ({CLOSED_STATES})"));
        }
        IssueStateFilter::Closed => clauses.push(format!("[System.State] IN ({CLOSED_STATES})")),
        IssueStateFilter::All => {}
    }
    if let Some(assignee) = filter.assignee() {
        if assignee == "@me" {
            clauses.push("[System.AssignedTo] = @Me".to_owned());
        } else {
            clauses.push(format!(
                "[System.AssignedTo] CONTAINS '{}'",
                wiql_escape(assignee)
            ));
        }
    }
    for label in &filter.labels {
        let label = label.trim();
        if !label.is_empty() {
            clauses.push(format!("[System.Tags] CONTAINS '{}'", wiql_escape(label)));
        }
    }
    if let Some(number) = filter.priority.and_then(priority_number) {
        clauses.push(format!("[{PRIORITY_FIELD}] = {number}"));
    }
    let query = filter.query.trim();
    if !query.is_empty() {
        clauses.push(format!("[System.Title] CONTAINS '{}'", wiql_escape(query)));
    }
    format!(
        "SELECT {LIST_COLUMNS} FROM WorkItems WHERE {} ORDER BY [System.ChangedDate] DESC",
        clauses.join(" AND ")
    )
}

/// The query for the open work items changed on or after `day` (`2026-01-31`) with an id above `after`.
fn changed_wiql(work_item_type: &str, day: &str, after: u64) -> String {
    format!(
        "SELECT {LIST_COLUMNS} FROM WorkItems WHERE [System.TeamProject] = @project \
         AND [System.WorkItemType] = '{}' AND [System.State] NOT IN ({CLOSED_STATES}) \
         AND [System.ChangedDate] >= '{day}' AND [System.Id] > {after} ORDER BY [System.Id] ASC",
        wiql_escape(work_item_type)
    )
}

/// What an Azure state category means here: Proposed is not started, InProgress is, Resolved and
/// Completed are done, Removed is dropped.
fn category_of(azure: &str) -> IssueStateCategory {
    match azure.to_ascii_lowercase().as_str() {
        "inprogress" => IssueStateCategory::Started,
        "resolved" | "completed" => IssueStateCategory::Done,
        "removed" => IssueStateCategory::Cancelled,
        _ => IssueStateCategory::Open,
    }
}

/// A guess at a state's category from its name, for when Azure did not list the type's states.
fn category_from_name(name: &str) -> IssueStateCategory {
    match name.to_ascii_lowercase().as_str() {
        "closed" | "done" | "resolved" | "completed" => IssueStateCategory::Done,
        "removed" | "cancelled" | "canceled" => IssueStateCategory::Cancelled,
        "active" | "doing" | "committed" | "in progress" | "in development" => {
            IssueStateCategory::Started
        }
        _ => IssueStateCategory::Open,
    }
}

/// The states in a `workItemTypeStates` answer.
fn parse_states(answer: &Value) -> Vec<IssueState> {
    answer
        .get("value")
        .and_then(Value::as_array)
        .map(|states| {
            states
                .iter()
                .filter_map(|state| {
                    let name = state.get("name")?.as_str()?;
                    let category = state.get("category").and_then(Value::as_str).unwrap_or("");
                    Some(IssueState {
                        name: name.to_owned(),
                        category: category_of(category),
                        reason: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every state but the current one, as a move.
fn transitions_from(states: &[IssueState], current: &str) -> Vec<IssueTransition> {
    states
        .iter()
        .filter(|state| !state.name.eq_ignore_ascii_case(current))
        .map(|state| IssueTransition {
            id: state.name.clone(),
            name: state.name.clone(),
            to: state.clone(),
        })
        .collect()
}

/// A person from an identity (`{displayName, uniqueName}`) or a plain string.
fn identity(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Object(_) => value
            .get("displayName")
            .and_then(Value::as_str)
            .or_else(|| value.get("uniqueName").and_then(Value::as_str))?,
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The account that opened a work item: its id, its sign-in name and its display name. An identity
/// without an id is none, since a display name alone could be anyone's.
fn opened_by(item: &Value) -> Option<IssueUser> {
    let who = item.pointer("/fields/System.CreatedBy")?;
    account(who.get("id"), who.get("uniqueName"), who.get("displayName"))
}

/// The account a `connectionData` answer says is signed in, in the form of [`opened_by`].
fn connected_user(answer: &Value) -> Option<IssueUser> {
    let who = answer.get("authenticatedUser")?;
    account(
        who.get("id"),
        who.pointer("/properties/Account/$value"),
        who.get("customDisplayName")
            .or_else(|| who.get("providerDisplayName")),
    )
}

fn account(id: Option<&Value>, login: Option<&Value>, name: Option<&Value>) -> Option<IssueUser> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let id = text(id)?;
    let name = text(name);
    Some(IssueUser {
        login: text(login)
            .or_else(|| name.clone())
            .unwrap_or_else(|| id.clone()),
        id,
        name,
        avatar_url: None,
    })
}

/// The comments in a `comments` answer, oldest first.
fn parse_comments(answer: &Value) -> Vec<IssueComment> {
    let mut comments: Vec<IssueComment> = answer
        .get("comments")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(comment_from).collect())
        .unwrap_or_default();
    comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    comments
}

fn comment_from(value: &Value) -> Option<IssueComment> {
    let body = value.get("text")?.as_str()?;
    Some(IssueComment {
        author: value.get("createdBy").and_then(identity),
        body: body.to_owned(),
        created_at: value
            .get("createdDate")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..IssueComment::default()
    })
}

fn item_id(item: &Value) -> Result<u64, IssueError> {
    item.get("id")
        .or_else(|| item.get("fields").and_then(|f| f.get("System.Id")))
        .and_then(Value::as_u64)
        .ok_or_else(|| IssueError::Failed("az printed a work item without an id".to_owned()))
}

fn item_type(item: &Value, default: &str) -> String {
    item.get("fields")
        .and_then(|f| f.get("System.WorkItemType"))
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

/// A work item as a listing entry. `states` names the work item type's states; a state it does not
/// know is read by its name.
fn summary_from_item(
    item: &Value,
    states: &[IssueState],
    org_url: &str,
    project: &str,
) -> Result<IssueSummary, IssueError> {
    let id = item_id(item)?;
    let fields = item.get("fields").unwrap_or(&Value::Null);
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    let state_name = text("System.State").unwrap_or("").to_owned();
    let category = states
        .iter()
        .find(|state| state.name.eq_ignore_ascii_case(&state_name))
        .map_or_else(|| category_from_name(&state_name), |state| state.category);
    let item_project = text("System.TeamProject").unwrap_or(project);
    Ok(IssueSummary {
        tracker: IssueTrackerKind::AzureDevOps,
        key: id.to_string(),
        title: text("System.Title").unwrap_or("").to_owned(),
        state: IssueState {
            name: state_name,
            category,
            reason: None,
        },
        assignees: fields
            .get("System.AssignedTo")
            .and_then(identity)
            .into_iter()
            .map(IssueUser::named)
            .collect(),
        labels: text("System.Tags")
            .map(|tags| {
                tags.split(';')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(IssueLabel::named)
                    .collect()
            })
            .unwrap_or_default(),
        url: format!(
            "{}/{}/_workitems/edit/{id}",
            org_url.trim_end_matches('/'),
            percent_encode(item_project)
        ),
        updated_at: text("System.ChangedDate").map(str::to_owned),
        created_at: text("System.CreatedDate").map(str::to_owned),
        opened_by: opened_by(item),
        priority: fields
            .get(PRIORITY_FIELD)
            .and_then(Value::as_u64)
            .and_then(priority_from_number),
        project: text("System.AreaPath").and_then(below_root),
        cycle: text("System.IterationPath")
            .and_then(below_root)
            .map(|name| IssueCycle {
                name,
                ends_at: None,
            }),
        estimate: ESTIMATE_FIELDS.iter().find_map(|(field, unit)| {
            Some(IssueEstimate {
                value: fields.get(*field)?.as_f64()?,
                unit: unit.map(str::to_owned),
            })
        }),
        parent: parent_id(item).map(|parent| IssueParent {
            key: parent.to_string(),
            title: String::new(),
            url: format!(
                "{}/{}/_workitems/edit/{parent}",
                org_url.trim_end_matches('/'),
                percent_encode(item_project)
            ),
        }),
    })
}

/// The priority Azure's number stands for: 1 Urgent, 2 High, 3 Medium, 4 Low.
fn priority_from_number(number: u64) -> Option<IssuePriority> {
    let (name, rank) = match number {
        1 => ("Urgent", IssuePriorityRank::Urgent),
        2 => ("High", IssuePriorityRank::High),
        3 => ("Medium", IssuePriorityRank::Medium),
        4 => ("Low", IssuePriorityRank::Low),
        _ => return None,
    };
    Some(IssuePriority {
        id: number.to_string(),
        name: name.to_owned(),
        rank,
    })
}

/// Azure's number for a rank; none for [`IssuePriorityRank::None`].
const fn priority_number(rank: IssuePriorityRank) -> Option<u8> {
    match rank {
        IssuePriorityRank::Urgent => Some(1),
        IssuePriorityRank::High => Some(2),
        IssuePriorityRank::Medium => Some(3),
        IssuePriorityRank::Low => Some(4),
        IssuePriorityRank::None => None,
    }
}

/// The last node of an area or iteration path (`Proj\Web\Checkout` is `Checkout`); none for
/// the project's root node, which every work item sits under until someone picks another.
fn below_root(path: &str) -> Option<String> {
    let (_, leaf) = path.rsplit_once('\\')?;
    let leaf = leaf.trim();
    (!leaf.is_empty()).then(|| leaf.to_owned())
}

/// A work item's relations.
fn relations(item: &Value) -> &[Value] {
    item.get("relations")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The parent's id: `System.Parent`, or the hierarchy relation pointing up.
fn parent_id(item: &Value) -> Option<u64> {
    item.pointer("/fields/System.Parent")
        .and_then(Value::as_u64)
        .or_else(|| {
            relations(item)
                .iter()
                .find(|relation| {
                    relation.get("rel").and_then(Value::as_str) == Some(PARENT_RELATION)
                })
                .and_then(|relation| relation.get("url")?.as_str())
                .and_then(|url| url.rsplit('/').next()?.parse().ok())
        })
}

/// A pull request a work item links to, from its artifact link.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PullRequestLink {
    /// The project's id.
    project: String,
    /// The repository's id.
    repository: String,
    number: u64,
}

/// The pull requests in a work item's artifact links, each once, in link order.
fn pull_request_links(item: &Value) -> Vec<PullRequestLink> {
    let mut links: Vec<PullRequestLink> = Vec::new();
    for relation in relations(item) {
        if relation.get("rel").and_then(Value::as_str) != Some("ArtifactLink") {
            continue;
        }
        let Some(url) = relation.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Some(rest) = url
            .get(..PULL_REQUEST_ARTIFACT.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(PULL_REQUEST_ARTIFACT))
            .map(|_| &url[PULL_REQUEST_ARTIFACT.len()..])
        else {
            continue;
        };
        let decoded = rest.replace("%2F", "/").replace("%2f", "/");
        let mut parts = decoded.split('/');
        let (Some(project), Some(repository), Some(number), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(number) = number.parse() else {
            continue;
        };
        let link = PullRequestLink {
            project: project.to_owned(),
            repository: repository.to_owned(),
            number,
        };
        if !links.contains(&link) {
            links.push(link);
        }
    }
    links
}

/// A linked pull request from `az repos pr show`'s answer. `status` is `active`, `completed`
/// (merged) or `abandoned`.
fn linked_pull_request(answer: &Value, link: &PullRequestLink, org_url: &str) -> LinkedPullRequest {
    let text = |pointer: &str| {
        answer
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let state = match text("/status") {
        Some("completed") => LinkedPullRequestState::Merged,
        Some("abandoned") => LinkedPullRequestState::Closed,
        _ => LinkedPullRequestState::Open,
    };
    let number = link.number;
    let url = match (text("/repository/project/name"), text("/repository/name")) {
        (Some(project), Some(repository)) => format!(
            "{}/{}/_git/{}/pullrequest/{number}",
            org_url.trim_end_matches('/'),
            percent_encode(project),
            percent_encode(repository)
        ),
        // Azure's pages take the ids in place of the names.
        _ => format!(
            "{}/{}/_git/{}/pullrequest/{number}",
            org_url.trim_end_matches('/'),
            link.project,
            link.repository
        ),
    };
    LinkedPullRequest {
        number: number.to_string(),
        title: text("/title").unwrap_or_default().to_owned(),
        url,
        state,
    }
}

/// The tags in a `System.Tags` value (`bug; ui`).
fn tags(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_str)
        .map(|tags| {
            tags.split(';')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// A work item's history, oldest first: its creation, then the state, tag and assignee changes
/// in its `updates`. The first update is the creation itself, so its values are not changes.
fn activity_from_updates(
    author: Option<String>,
    created_at: Option<String>,
    updates: &Value,
) -> Vec<IssueActivity> {
    let mut activity = vec![IssueActivity {
        actor: author,
        at: created_at,
        change: IssueChange::Opened,
    }];
    let mut updates: Vec<&Value> = updates
        .get("value")
        .and_then(Value::as_array)
        .map(|list| list.iter().collect())
        .unwrap_or_default();
    updates.sort_by_key(|update| update.get("rev").and_then(Value::as_u64).unwrap_or(0));
    for update in updates {
        if update.get("rev").and_then(Value::as_u64).unwrap_or(0) <= 1 {
            continue;
        }
        let Some(fields) = update.get("fields") else {
            continue;
        };
        let change = |name: &str, side: &str| fields.get(name).and_then(|field| field.get(side));
        let actor = update.get("revisedBy").and_then(identity);
        // `revisedDate` is when the revision was replaced (9999-01-01 for the latest), so the
        // time of the change is its `System.ChangedDate`.
        let at = change("System.ChangedDate", "newValue")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut changes = Vec::new();
        if let Some(to) = change("System.State", "newValue").and_then(Value::as_str) {
            changes.push(IssueChange::StateChanged {
                from: change("System.State", "oldValue")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                to: to.to_owned(),
            });
        }
        if fields.get("System.Tags").is_some() {
            let old = tags(change("System.Tags", "oldValue"));
            let new = tags(change("System.Tags", "newValue"));
            for label in new.iter().filter(|tag| !old.contains(tag)) {
                changes.push(IssueChange::LabelAdded {
                    label: label.clone(),
                });
            }
            for label in old.iter().filter(|tag| !new.contains(tag)) {
                changes.push(IssueChange::LabelRemoved {
                    label: label.clone(),
                });
            }
        }
        if fields.get("System.AssignedTo").is_some() {
            if let Some(assignee) = change("System.AssignedTo", "oldValue").and_then(identity) {
                changes.push(IssueChange::AssigneeRemoved { assignee });
            }
            if let Some(assignee) = change("System.AssignedTo", "newValue").and_then(identity) {
                changes.push(IssueChange::AssigneeAdded { assignee });
            }
        }
        activity.extend(changes.into_iter().map(|change| IssueActivity {
            actor: actor.clone(),
            at: at.clone(),
            change,
        }));
    }
    activity
}

impl AzureTracker {
    /// The folder the calls run in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The page of work item `id`.
    #[must_use]
    pub fn url_of(&self, id: u64) -> String {
        self.issue_url(&self.project, id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const STATES: &str = r#"{"count":4,"value":[
        {"name":"New","category":"Proposed","color":"b2b2b2"},
        {"name":"Active","category":"InProgress","color":"007acc"},
        {"name":"Resolved","category":"Resolved","color":"ff9d00"},
        {"name":"Closed","category":"Completed","color":"339933"},
        {"name":"Removed","category":"Removed","color":"ffffff"}]}"#;

    const ITEM: &str = r#"{"id":7,"rev":3,"fields":{
        "System.TeamProject":"My Proj","System.WorkItemType":"Issue",
        "System.Title":"Crash on launch","System.State":"Active",
        "System.AssignedTo":{"displayName":"Alice","uniqueName":"alice@example.com"},
        "System.Tags":"bug; ui","System.ChangedDate":"2026-01-02T03:04:05Z",
        "System.CreatedDate":"2026-01-01T00:00:00Z",
        "System.CreatedBy":{"displayName":"Bob"},
        "System.Description":"<div>It crashes.</div>"}}"#;

    fn has_pair(call: &[String], flag: &str, value: &str) -> bool {
        call.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    fn tracker(bin: &Bin, script: &str) -> Result<AzureTracker, Box<dyn std::error::Error>> {
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/My%20Proj/_git/app",
        )
        .ok_or("not an Azure remote")?;
        tracker.az = bin.stub("az", script)?.into_os_string();
        Ok(tracker)
    }

    fn answers(extra: &str) -> String {
        format!(
            r#"case "$*" in
*workItemTypeStates*) cat <<'EOF'
{STATES}
EOF
;;
{extra}
*) echo '{{}}' ;;
esac"#
        )
    }

    #[test]
    fn wiql_escapes_and_filters() {
        let filter = IssueFilter {
            state: IssueStateFilter::Open,
            assignee: Some("O'Brien".to_owned()),
            labels: vec!["bug".to_owned(), "it's".to_owned()],
            query: "can't".to_owned(),
            limit: 10,
            ..IssueFilter::default()
        };
        let wiql = build_wiql("Issue", &filter);
        assert!(wiql.contains("FROM WorkItems WHERE [System.TeamProject] = @project"));
        assert!(wiql.contains("[System.WorkItemType] = 'Issue'"));
        assert!(wiql.contains("[System.State] NOT IN ('Closed','Done','Removed','Resolved')"));
        assert!(wiql.contains("[System.AssignedTo] CONTAINS 'O''Brien'"));
        assert!(wiql.contains("[System.Tags] CONTAINS 'bug' AND [System.Tags] CONTAINS 'it''s'"));
        assert!(wiql.contains("[System.Title] CONTAINS 'can''t'"));
        assert!(wiql.ends_with("ORDER BY [System.ChangedDate] DESC"));

        let closed = build_wiql(
            "User Story",
            &IssueFilter {
                state: IssueStateFilter::Closed,
                assignee: Some("@me".to_owned()),
                ..IssueFilter::default()
            },
        );
        assert!(closed.contains("[System.State] IN ('Closed'"));
        assert!(closed.contains("[System.AssignedTo] = @Me"));
        let all = build_wiql(
            "Issue",
            &IssueFilter {
                state: IssueStateFilter::All,
                ..IssueFilter::default()
            },
        );
        assert!(!all.contains("[System.State] "), "no state clause");
    }

    #[test]
    fn categories_map_from_azure() -> TestResult {
        let states = parse_states(&serde_json::from_str(STATES)?);
        let by = |name: &str| states.iter().find(|s| s.name == name).map(|s| s.category);
        assert_eq!(by("New"), Some(IssueStateCategory::Open));
        assert_eq!(by("Active"), Some(IssueStateCategory::Started));
        assert_eq!(by("Resolved"), Some(IssueStateCategory::Done));
        assert_eq!(by("Closed"), Some(IssueStateCategory::Done));
        assert_eq!(by("Removed"), Some(IssueStateCategory::Cancelled));
        assert_eq!(category_of("Mystery"), IssueStateCategory::Open);
        let moves = transitions_from(&states, "active");
        assert_eq!(moves.len(), 4);
        assert!(moves.iter().all(|m| m.id != "Active" && m.id == m.name));
        Ok(())
    }

    #[test]
    fn items_and_comments_parse() -> TestResult {
        let item: Value = serde_json::from_str(ITEM)?;
        let states = parse_states(&serde_json::from_str(STATES)?);
        let summary = summary_from_item(&item, &states, "https://dev.azure.com/acme", "x")?;
        assert_eq!(summary.key, "7");
        assert_eq!(summary.title, "Crash on launch");
        assert_eq!(summary.state.category, IssueStateCategory::Started);
        assert_eq!(summary.assignees, vec![IssueUser::named("Alice")]);
        assert_eq!(
            summary.labels,
            vec![IssueLabel::named("bug"), IssueLabel::named("ui")]
        );
        assert_eq!(
            summary.url,
            "https://dev.azure.com/acme/My%20Proj/_workitems/edit/7"
        );
        assert_eq!(summary.updated_at.as_deref(), Some("2026-01-02T03:04:05Z"));

        let comments = parse_comments(&serde_json::from_str(
            r#"{"comments":[
                {"text":"second","createdBy":{"displayName":"Bob"},"createdDate":"2026-01-02T00:00:00Z"},
                {"text":"first","createdBy":{"uniqueName":"a@x"},"createdDate":"2026-01-01T00:00:00Z"}]}"#,
        )?);
        assert_eq!(comments[0].body, "first");
        assert_eq!(comments[0].author.as_deref(), Some("a@x"));
        assert_eq!(comments[1].author.as_deref(), Some("Bob"));
        assert!(summary_from_item(&Value::Null, &[], "o", "p").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn list_runs_a_query_and_caches_states() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"boards query\"*) cat <<'EOF'\n[{ITEM},{{\"id\":8,\"fields\":{{\"System.Title\":\"Old\",\"System.State\":\"Closed\"}}}}]\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let cancel = CancellationToken::new();
        let filter = IssueFilter::default();
        let issues = tracker.list(&filter, &cancel).await?;
        assert_eq!(issues.len(), 1, "the closed item is filtered out");
        assert_eq!(issues[0].key, "7");
        tracker.list(&filter, &cancel).await?;
        let calls = bin.calls("az");
        let state_calls = calls
            .iter()
            .filter(|c| c.iter().any(|a| a == "workItemTypeStates"))
            .count();
        assert_eq!(state_calls, 1);
        let query = calls
            .iter()
            .find(|c| c.starts_with(&["boards".to_owned(), "query".to_owned()]))
            .ok_or("no query")?;
        assert!(has_pair(query, "--project", "My Proj"));
        assert!(has_pair(query, "--org", "https://dev.azure.com/acme"));
        assert!(has_pair(query, "--output", "json"));
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_the_item_and_its_comments() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;\n*comments*) cat <<'EOF'\n{{\"comments\":[{{\"text\":\"Me too\",\"createdBy\":{{\"displayName\":\"Carol\"}},\"createdDate\":\"2026-01-03T00:00:00Z\"}}]}}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let issue = tracker.get("#7", &CancellationToken::new()).await?;
        assert_eq!(issue.summary.key, "7");
        assert_eq!(issue.body, "<div>It crashes.</div>");
        assert_eq!(issue.author.as_deref(), Some("Bob"));
        assert_eq!(issue.comments.len(), 1);
        assert_eq!(issue.comments[0].author.as_deref(), Some("Carol"));
        assert!(matches!(
            tracker.get("ENG-1", &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn comment_text_stays_out_of_argv() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("captured.json");
        let script = answers(&format!(
            "*comments*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then cat \"$a\" > '{}'; fi; prev=\"$a\"; done\necho '{{\"text\":\"secret words\",\"createdBy\":{{\"displayName\":\"Me\"}},\"createdDate\":\"2026-01-04T00:00:00Z\"}}'\n;;",
            capture.display()
        ));
        let tracker = tracker(&bin, &script)?;
        let comment = tracker
            .comment("7", " secret words ", &CancellationToken::new())
            .await?;
        assert_eq!(comment.body, "secret words");
        assert_eq!(comment.author.as_deref(), Some("Me"));
        let calls = bin.calls("az");
        assert!(
            calls
                .iter()
                .flatten()
                .all(|arg| !arg.contains("secret words"))
        );
        let call = calls.last().ok_or("no call")?;
        assert!(has_pair(call, "--http-method", "POST"));
        let sent: Value = serde_json::from_str(&std::fs::read_to_string(&capture)?)?;
        assert_eq!(sent["text"], "secret words");
        let file = call
            .windows(2)
            .find(|w| w[0] == "--in-file")
            .map(|w| w[1].clone())
            .ok_or("no in-file")?;
        assert!(!Path::new(&file).exists(), "the temp file is deleted");
        assert!(matches!(
            tracker.comment("7", "  ", &CancellationToken::new()).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn transitions_are_the_other_states() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let moves = tracker.transitions("7", &CancellationToken::new()).await?;
        let names: Vec<&str> = moves.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["New", "Resolved", "Closed", "Removed"]);
        assert_eq!(moves[2].to.category, IssueStateCategory::Done);
        Ok(())
    }

    #[tokio::test]
    async fn transition_updates_the_state() -> TestResult {
        let bin = Bin::new()?;
        let closed = ITEM.replace("\"Active\"", "\"Closed\"");
        let script = answers(&format!(
            "*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;\n*\"work-item update\"*) cat <<'EOF'\n{closed}\nEOF\n;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let cancel = CancellationToken::new();
        let summary = tracker.transition("7", "Closed", &cancel).await?;
        assert_eq!(summary.state.name, "Closed");
        assert_eq!(summary.state.category, IssueStateCategory::Done);
        let update = bin
            .calls("az")
            .into_iter()
            .find(|c| c.get(2).map(String::as_str) == Some("update"))
            .ok_or("no update")?;
        assert!(has_pair(&update, "--state", "Closed"));
        assert!(has_pair(&update, "--id", "7"));
        assert!(matches!(
            tracker.transition("7", "Nonsense", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(matches!(
            tracker.transition("7", "Active", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn create_files_the_item_and_sets_the_body_from_a_file() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("patch.json");
        let created = ITEM.replace("\"id\":7", "\"id\":9");
        let script = answers(&format!(
            "*\"work-item create\"*) cat <<'EOF'\n{created}\nEOF\n;;\n*PATCH*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then cat \"$a\" > '{}'; fi; prev=\"$a\"; done\necho '{{}}'\n;;",
            capture.display()
        ));
        let tracker = tracker(&bin, &script)?;
        let summary = tracker
            .create(
                &NewIssue {
                    title: " Crash on launch ".to_owned(),
                    body: "Hidden body text".to_owned(),
                    labels: vec!["bug".to_owned(), "ui".to_owned()],
                    assignees: vec!["alice@example.com".to_owned()],
                },
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(summary.key, "9");
        let calls = bin.calls("az");
        let create = calls
            .iter()
            .find(|c| c.get(2).map(String::as_str) == Some("create"))
            .ok_or("no create")?;
        assert!(has_pair(create, "--type", "Issue"));
        assert!(has_pair(create, "--title", "Crash on launch"));
        assert!(has_pair(create, "--project", "My Proj"));
        assert!(has_pair(create, "--fields", "System.Tags=bug; ui"));
        assert!(has_pair(create, "--assigned-to", "alice@example.com"));
        assert!(
            calls
                .iter()
                .flatten()
                .all(|arg| !arg.contains("Hidden body text"))
        );
        let patch: Value = serde_json::from_str(&std::fs::read_to_string(&capture)?)?;
        assert_eq!(patch[0]["path"], "/fields/System.Description");
        assert_eq!(patch[0]["value"], "Hidden body text");
        assert!(matches!(
            tracker
                .create(&NewIssue::default(), &CancellationToken::new())
                .await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    const PLANNED: &str = r#"{"id":7,"fields":{
        "System.TeamProject":"My Proj","System.Title":"Sync","System.State":"Active",
        "System.AreaPath":"My Proj\\Web\\Checkout","System.IterationPath":"My Proj\\Release 1\\Sprint 4",
        "System.IterationId":31,"System.Parent":3,
        "Microsoft.VSTS.Common.Priority":2,"Microsoft.VSTS.Scheduling.Effort":5.0,
        "System.CreatedDate":"2026-01-01T00:00:00Z","System.CreatedBy":{"displayName":"Bob"}},
        "relations":[
        {"rel":"System.LinkTypes.Hierarchy-Reverse","url":"https://dev.azure.com/acme/_apis/wit/workItems/3","attributes":{"name":"Parent"}},
        {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/p-guid%2Fr-guid%2F45","attributes":{"name":"Pull Request"}},
        {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/p-guid%2Fr-guid%2F46","attributes":{"name":"Pull Request"}},
        {"rel":"ArtifactLink","url":"vstfs:///Git/Commit/p-guid%2Fr-guid%2Fabc","attributes":{"name":"Fixed in Commit"}},
        {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/p-guid%2Fr-guid%2F45","attributes":{"name":"Pull Request"}}]}"#;

    const UPDATES: &str = r#"{"count":4,"value":[
        {"id":3,"rev":3,"revisedBy":{"displayName":"Carol"},"revisedDate":"9999-01-01T00:00:00Z",
         "fields":{"System.State":{"oldValue":"New","newValue":"Active"},
                   "System.AssignedTo":{"oldValue":{"displayName":"Alice"},"newValue":{"displayName":"Dan"}},
                   "System.ChangedDate":{"oldValue":"2026-01-02T00:00:00Z","newValue":"2026-01-03T00:00:00Z"}}},
        {"id":1,"rev":1,"revisedBy":{"displayName":"Bob"},"revisedDate":"2026-01-02T00:00:00Z",
         "fields":{"System.State":{"newValue":"New"},"System.Tags":{"newValue":"bug"}}},
        {"id":2,"rev":2,"revisedBy":{"displayName":"Bob"},"revisedDate":"2026-01-03T00:00:00Z",
         "fields":{"System.Tags":{"oldValue":"bug","newValue":"ui; urgent"},
                   "System.ChangedDate":{"oldValue":"2026-01-01T00:00:00Z","newValue":"2026-01-02T00:00:00Z"}}},
        {"id":4,"rev":4,"revisedBy":{"displayName":"Carol"},"relations":{"added":[]}}]}"#;

    #[test]
    fn planning_fields_are_read_from_the_work_item() -> TestResult {
        let item: Value = serde_json::from_str(PLANNED)?;
        let summary = summary_from_item(&item, &[], "https://dev.azure.com/acme/", "x")?;
        assert_eq!(
            summary.priority,
            Some(IssuePriority {
                id: "2".to_owned(),
                name: "High".to_owned(),
                rank: IssuePriorityRank::High
            })
        );
        assert_eq!(summary.project.as_deref(), Some("Checkout"));
        assert_eq!(
            summary.cycle,
            Some(IssueCycle {
                name: "Sprint 4".to_owned(),
                ends_at: None
            })
        );
        assert_eq!(
            summary.estimate,
            Some(IssueEstimate {
                value: 5.0,
                unit: None
            })
        );
        assert_eq!(
            summary.parent,
            Some(IssueParent {
                key: "3".to_owned(),
                title: String::new(),
                url: "https://dev.azure.com/acme/My%20Proj/_workitems/edit/3".to_owned()
            })
        );

        // Story points win over effort and carry their unit; the root area and iteration are
        // no project or cycle; the parent can come from the relation alone.
        let mut item = item;
        item["fields"]["Microsoft.VSTS.Scheduling.StoryPoints"] = 8.into();
        item["fields"]["System.AreaPath"] = "My Proj".into();
        item["fields"]["System.IterationPath"] = "My Proj".into();
        item["fields"]["System.Parent"] = Value::Null;
        item["fields"]["Microsoft.VSTS.Common.Priority"] = 9.into();
        let summary = summary_from_item(&item, &[], "https://dev.azure.com/acme", "x")?;
        assert_eq!(
            summary.estimate.map(|e| (e.value, e.unit)),
            Some((8.0, Some("points".to_owned())))
        );
        assert!(summary.project.is_none() && summary.cycle.is_none());
        assert!(summary.priority.is_none());
        assert_eq!(summary.parent.map(|p| p.key).as_deref(), Some("3"));

        // A plain item has none of them.
        let summary = summary_from_item(&serde_json::from_str(ITEM)?, &[], "o", "p")?;
        assert!(summary.priority.is_none() && summary.estimate.is_none());
        assert!(summary.parent.is_none());
        Ok(())
    }

    #[test]
    fn wiql_selects_the_listed_fields_and_filters_on_priority() {
        let wiql = build_wiql(
            "Issue",
            &IssueFilter {
                priority: Some(IssuePriorityRank::Urgent),
                ..IssueFilter::default()
            },
        );
        assert!(wiql.starts_with("SELECT [System.Id], [System.Title], [System.State], "));
        assert!(wiql.contains("[System.AreaPath], [System.IterationPath], [System.Parent]"));
        assert!(wiql.contains("[Microsoft.VSTS.Scheduling.StoryPoints]"));
        assert!(wiql.contains("[Microsoft.VSTS.Common.Priority] = 1"));
        let unprioritised = build_wiql(
            "Issue",
            &IssueFilter {
                priority: Some(IssuePriorityRank::None),
                ..IssueFilter::default()
            },
        );
        assert!(!unprioritised.contains("Priority] ="));
    }

    #[test]
    fn links_name_each_pull_request_once() -> TestResult {
        let links = pull_request_links(&serde_json::from_str(PLANNED)?);
        let numbers: Vec<u64> = links.iter().map(|link| link.number).collect();
        assert_eq!(numbers, [45, 46]);
        assert_eq!(links[0].project, "p-guid");
        assert_eq!(links[0].repository, "r-guid");

        let answer = serde_json::json!({"title":"Fix sync","status":"completed",
            "repository":{"name":"app","project":{"name":"My Proj"}}});
        let linked = linked_pull_request(&answer, &links[0], "https://dev.azure.com/acme");
        assert_eq!(linked.state, LinkedPullRequestState::Merged);
        assert_eq!(linked.title, "Fix sync");
        assert_eq!(
            linked.url,
            "https://dev.azure.com/acme/My%20Proj/_git/app/pullrequest/45"
        );
        let bare = linked_pull_request(
            &serde_json::json!({"status":"abandoned"}),
            &links[1],
            "https://dev.azure.com/acme",
        );
        assert_eq!(bare.state, LinkedPullRequestState::Closed);
        assert_eq!(
            bare.url,
            "https://dev.azure.com/acme/p-guid/_git/r-guid/pullrequest/46"
        );
        Ok(())
    }

    #[test]
    fn updates_become_activity() -> TestResult {
        let activity = activity_from_updates(
            Some("Bob".to_owned()),
            Some("2026-01-01T00:00:00Z".to_owned()),
            &serde_json::from_str(UPDATES)?,
        );
        let entry = |actor: &str, at: &str, change: IssueChange| IssueActivity {
            actor: Some(actor.to_owned()),
            at: Some(at.to_owned()),
            change,
        };
        let label = |name: &str| name.to_owned();
        let day2 = "2026-01-02T00:00:00Z";
        let day3 = "2026-01-03T00:00:00Z";
        assert_eq!(
            activity,
            vec![
                entry("Bob", "2026-01-01T00:00:00Z", IssueChange::Opened),
                entry("Bob", day2, IssueChange::LabelAdded { label: label("ui") }),
                entry(
                    "Bob",
                    day2,
                    IssueChange::LabelAdded {
                        label: label("urgent")
                    }
                ),
                entry(
                    "Bob",
                    day2,
                    IssueChange::LabelRemoved {
                        label: label("bug")
                    }
                ),
                entry(
                    "Carol",
                    day3,
                    IssueChange::StateChanged {
                        from: Some("New".to_owned()),
                        to: "Active".to_owned()
                    }
                ),
                entry(
                    "Carol",
                    day3,
                    IssueChange::AssigneeRemoved {
                        assignee: "Alice".to_owned()
                    }
                ),
                entry(
                    "Carol",
                    day3,
                    IssueChange::AssigneeAdded {
                        assignee: "Dan".to_owned()
                    }
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn get_reads_cycle_end_parent_activity_and_pull_requests() -> TestResult {
        let bin = Bin::new()?;
        let script = answers(&format!(
            r#"*"work-item show"*) cat <<'EOF'
{PLANNED}
EOF
;;
*updates*) cat <<'EOF'
{UPDATES}
EOF
;;
*classificationNodes*) echo '{{"count":1,"value":[{{"id":31,"name":"Sprint 4","attributes":{{"startDate":"2026-03-02T00:00:00Z","finishDate":"2026-03-13T00:00:00Z"}}}}]}}' ;;
*"boards query"*) echo '[{{"id":3,"fields":{{"System.Id":3,"System.Title":"Offline mode"}}}}]' ;;
*"pr show --id 45 "*) echo '{{"title":"Fix sync","status":"active","repository":{{"name":"app","project":{{"name":"My Proj"}}}}}}' ;;
*"pr show --id 46 "*) echo 'TF401180: gone' >&2; exit 1 ;;"#
        ));
        let tracker = tracker(&bin, &script)?;
        let issue = tracker.get("7", &CancellationToken::new()).await?;
        assert_eq!(issue.capabilities, tracker.capabilities());
        assert!(issue.capabilities.priority && issue.capabilities.counts);
        assert_eq!(issue.reporter.as_deref(), Some("Bob"));
        assert_eq!(
            issue
                .summary
                .cycle
                .and_then(|cycle| cycle.ends_at)
                .as_deref(),
            Some("2026-03-13T00:00:00Z")
        );
        assert_eq!(
            issue.summary.parent.map(|parent| parent.title).as_deref(),
            Some("Offline mode")
        );
        assert_eq!(issue.activity.len(), 7);
        assert_eq!(
            issue.linked_pull_requests.len(),
            1,
            "the unreadable one is left out"
        );
        assert_eq!(issue.linked_pull_requests[0].number, "45");
        assert_eq!(
            issue.linked_pull_requests[0].state,
            LinkedPullRequestState::Open
        );

        let calls = bin.calls("az");
        let find = |word: &str| calls.iter().find(|call| call.iter().any(|arg| arg == word));
        let nodes = find("classificationNodes").ok_or("no node read")?;
        assert!(has_pair(nodes, "--query-parameters", "ids=31"));
        let updates = find("updates").ok_or("no updates read")?;
        assert!(has_pair(updates, "--route-parameters", "project=My Proj"));
        assert!(updates.iter().any(|arg| arg == "id=7"));
        let parents = find("query").ok_or("no parent query")?;
        assert!(
            parents
                .iter()
                .any(|arg| arg.ends_with("WHERE [System.Id] IN (3)"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_priority_patches_the_field() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("patch.json");
        let script = answers(&format!(
            "*PATCH*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then cat \"$a\" >> '{0}'; echo >> '{0}'; fi; prev=\"$a\"; done\necho '{{}}'\n;;\n*\"work-item show\"*) cat <<'EOF'\n{ITEM}\nEOF\n;;",
            capture.display(),
        ));
        let tracker = tracker(&bin, &script)?;
        let cancel = CancellationToken::new();
        let priorities = tracker.priorities(&cancel).await?;
        let ids: Vec<&str> = priorities.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3", "4"]);
        let issue = tracker.set_priority("7", Some("1"), &cancel).await?;
        assert_eq!(issue.summary.key, "7");
        tracker.set_priority("7", None, &cancel).await?;
        let sent: Vec<Value> = std::fs::read_to_string(&capture)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(
            sent,
            vec![
                serde_json::json!([{"op":"add","path":"/fields/Microsoft.VSTS.Common.Priority","value":1}]),
                serde_json::json!([{"op":"remove","path":"/fields/Microsoft.VSTS.Common.Priority"}]),
            ]
        );
        assert!(matches!(
            tracker.set_priority("7", Some("5"), &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn counts_ask_wiql_for_capped_ids() -> TestResult {
        let bin = Bin::new()?;
        let capture = bin.path().join("wiql.txt");
        let many: Vec<String> = (1..=1001).map(|id| format!("{{\"id\":{id}}}")).collect();
        let script = answers(&format!(
            "*wiql*) for a in \"$@\"; do if [ \"$prev\" = \"--in-file\" ]; then f=\"$a\"; cat \"$a\" >> '{0}'; echo >> '{0}'; fi; prev=\"$a\"; done\nif grep -q '@Me' \"$f\"; then echo '{{\"workItems\":[{1}]}}'; else echo '{{\"workItems\":[{{\"id\":1}},{{\"id\":2}}]}}'; fi\n;;",
            capture.display(),
            many.join(",")
        ));
        let tracker = tracker(&bin, &script)?;
        let counts = tracker.counts(&CancellationToken::new()).await?;
        assert_eq!(counts.open, Some(IssueCount::exact(2)));
        assert_eq!(
            counts.assigned,
            Some(IssueCount {
                count: 1000,
                at_least: true
            })
        );
        assert!(counts.closed.is_none() && counts.all.is_none());
        let call = bin
            .calls("az")
            .into_iter()
            .find(|call| call.iter().any(|arg| arg == "wiql"))
            .ok_or("no wiql call")?;
        assert!(has_pair(&call, "--query-parameters", "$top=1001"));
        assert!(has_pair(&call, "--http-method", "POST"));
        let bodies = std::fs::read_to_string(&capture)?;
        assert_eq!(bodies.lines().count(), 2);
        assert!(
            bodies
                .lines()
                .all(|body| body.contains("[System.State] NOT IN"))
        );
        Ok(())
    }

    /// A work item as `az boards query` prints it, the identity in full.
    fn queried(id: u64, state: &str, changed: &str) -> Value {
        serde_json::json!({ "id": id, "fields": {
            "System.Id": id, "System.Title": "Crash", "System.State": state,
            "System.WorkItemType": "Issue", "System.Tags": "bug; ui",
            "System.ChangedDate": changed,
            "System.CreatedDate": format!("2026-01-01T{:02}:{:02}:00.123Z", id / 60, id % 60),
            "System.CreatedBy": { "displayName": "Bob", "uniqueName": "bob@example.com",
                "id": "0b1c2d3e-0000-4000-8000-000000000001", "descriptor": "aad.x" }
        } })
    }

    fn bob() -> IssueUser {
        IssueUser {
            id: "0b1c2d3e-0000-4000-8000-000000000001".to_owned(),
            login: "bob@example.com".to_owned(),
            name: Some("Bob".to_owned()),
            avatar_url: None,
        }
    }

    #[tokio::test]
    async fn changed_work_items_are_read_past_the_query_cap() -> TestResult {
        let bin = Bin::new()?;
        let recent = "2026-01-02T12:00:00.5Z";
        let full: Vec<Value> = (1..=1000)
            .map(|id| match id {
                // Changed that day, but before the moment asked about.
                3 => queried(id, "Active", "2026-01-02T11:59:59.999Z"),
                4 => queried(id, "Resolved", recent),
                _ => queried(id, "Active", recent),
            })
            .collect();
        let rest: Vec<Value> = (1001..=1005).map(|id| queried(id, "New", recent)).collect();
        std::fs::write(bin.path().join("full.json"), serde_json::to_vec(&full)?)?;
        std::fs::write(bin.path().join("rest.json"), serde_json::to_vec(&rest)?)?;
        let folder = bin.path().display().to_string();
        let script = answers(&format!(
            "*'[System.Id] > 0 '*) cat '{folder}/full.json' ;;\n\
             *'[System.Id] > 1000 '*) cat '{folder}/rest.json' ;;"
        ));
        let tracker = tracker(&bin, &script)?;
        let noon = timestamp_ms("2026-01-02T12:00:00Z").ok_or("a time")?;
        let changed = tracker
            .changed_since(noon, &CancellationToken::new())
            .await?;
        assert!(changed.sees_label_changes);
        let keys: Vec<String> = changed.issues.iter().map(|i| i.key.clone()).collect();
        let want: Vec<String> = (1..=1005)
            .filter(|n| ![3, 4].contains(n))
            .map(|n| n.to_string())
            .collect();
        assert_eq!(keys, want);
        let oldest = &changed.issues[0];
        assert_eq!(oldest.opened_by, Some(bob()));
        assert_eq!(
            oldest.created_at.as_deref(),
            Some("2026-01-01T00:01:00.123Z")
        );
        assert_eq!(
            oldest.labels,
            vec![IssueLabel::named("bug"), IssueLabel::named("ui")]
        );
        let queries: Vec<String> = bin
            .calls("az")
            .into_iter()
            .filter(|call| call[0] == "boards")
            .map(|call| call[3].clone())
            .collect();
        assert_eq!(queries.len(), 2);
        // The day before: the query knows days only, and not in UTC.
        assert!(queries[0].contains("[System.ChangedDate] >= '2026-01-01'"));
        Ok(())
    }

    #[tokio::test]
    async fn az_printing_nothing_is_no_work_items() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin, &answers("*\"boards query\"*) ;;"))?;
        let cancel = CancellationToken::new();
        assert!(tracker.changed_since(0, &cancel).await?.issues.is_empty());
        assert!(
            tracker
                .list(&IssueFilter::default(), &cancel)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn az_reads_every_column_the_listing_names() {
        // `az` stops adding columns past 800 characters, three of them for each comma.
        let names: Vec<&str> = LIST_COLUMNS
            .split(", ")
            .map(|name| name.trim_matches(['[', ']']))
            .collect();
        assert!(names.iter().map(|name| name.len() + 3).sum::<usize>() < 800);
    }

    #[tokio::test]
    async fn the_signed_in_account_reads_as_an_author_does() -> TestResult {
        let cancel = CancellationToken::new();
        let own = serde_json::json!([queried(7, "Active", "2026-01-02T12:00:00Z")]);
        let connection = serde_json::json!({ "authenticatedUser": {
            "id": bob().id, "providerDisplayName": "Bob",
            "properties": { "Account": { "$type": "System.String", "$value": "bob@example.com" } }
        } });
        // From a work item the account opened, else from the service itself.
        for script in [
            format!("echo '{own}'"),
            format!("case \"$1\" in boards) ;; *) echo '{connection}' ;; esac"),
        ] {
            let bin = Bin::new()?;
            let me = tracker(&bin, &script)?.signed_in_user(&cancel).await?;
            assert_eq!(me, bob());
        }
        let bin = Bin::new()?;
        let signed_out = tracker(&bin, "case \"$1\" in boards) ;; *) exit 1 ;; esac")?;
        assert!(matches!(
            signed_out.signed_in_user(&cancel).await,
            Err(IssueError::Unavailable(why)) if why.contains("az login")
        ));
        Ok(())
    }
}
