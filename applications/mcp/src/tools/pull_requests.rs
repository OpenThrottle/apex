//! The `pullrequests` toolset (plan 01a2a1b0): list and read pull requests across the user's
//! repositories, read a diff and its review threads, open a thread's pull request, comment,
//! review with line comments, and merge. Every call goes through `otd`, which holds the user's
//! forge sign-in; no token is ever handed to the agent. A merge below full access puts a
//! permission card in the agent's thread (`pullRequests.agentWrite`) and does nothing when the
//! user declines.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{
    ChatId, CheckoutId, MergeMethod, MergeRequest, MissingPullRequestPart, PullRequestFilter,
    PullRequestPart, PullRequestStateFilter, PullRequestWrite, RepositoryId, ReviewLineComment,
    ReviewLineSide, ReviewSubmission, ReviewVerdict,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, non_blank, opt_id, to_json, tool,
};

/// The variable a chat turn's agent gets with its chat's id.
const CHAT_ID_ENV: &str = "OT_CHAT_ID";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<List, _, _>(
            "list_pull_requests",
            "List pull requests (merge requests) across the user's repositories, newest activity \
             first, a page at a time: `limit` rows (50 by default, 100 at most), and when the \
             result has a `next`, pass it as `cursor` with the same filters for the page after (a \
             page may be short, or empty, and still have one). Filter by `state` (open by default, merged, closed \
             or all), `author`, `reviewRequested` (a login), `repositoryIds`, `labels` and `text` \
             (words in the title, or a number). Each has number, title, state, author, branch, \
             base, url, review and checks state and its `repositoryId`; `total` counts them all \
             when the forges say; `failures` names a repository whose forge could not be read, \
             with its `kind` (temporary, signedOut, notFound or other) and what to do. Read one \
             with get_pull_request.",
            list_pull_requests,
        ),
        tool::<Target, _, _>(
            "get_pull_request",
            "Read one pull request: branches and head sha, description, mergeability and allowed \
             merge methods, reviewers and their verdicts, labels, checks, commits and the list of \
             changed files (path and line counts; no patches, see get_pull_request_diff) and what \
             the forge can do to it. `missing` names each part the forge did not give, with the \
             reason: that part is unknown, not empty and not passed. `filesLeftOut` says why `files` \
             is not every file (1000 are read at most; `changedFiles` is how many there are). Number \
             is the forge's number; repositoryId comes from list_pull_requests.",
            get_pull_request,
        ),
        tool::<Diff, _, _>(
            "get_pull_request_diff",
            "Read a pull request's diff: each changed file with its unified patch (a forge that \
             gives none, such as Azure DevOps, leaves `patch` out). When the diff could not be \
             read, `diffMissing` says why: the change is not empty. A file with `patchOmitted` \
             changed, and the forge gives no patch for it (binary, too large). `filesLeftOut` says \
             why `files` is not every file (1000 are read at most). Pass `path` for one file. Line \
             numbers for review comments are those of the patch's hunk headers: `right` is the new \
             file, `left` the old.",
            get_pull_request_diff,
        ),
        tool::<Target, _, _>(
            "get_pull_request_threads",
            "Read a pull request's review threads (each with its file, line, resolved flag and \
             comments, and the `id` comment_on_pull_request takes as threadId) and its conversation \
             comments. `reviewThreads` is null when the forge cannot list them; `missing` says \
             which of the two could not be read this time, and why.",
            get_pull_request_threads,
        ),
        tool::<Open, _, _>(
            "open_pull_request",
            "Open the pull request for this thread's work in one of its repositories, pushing the \
             branch first. A thread has one per repository: when one exists it is returned and \
             nothing is opened. It opens as a draft unless `draft` is false. Title and body are \
             written for you when left out. Below full access, a push that would run Git hooks is \
             not made and the result says which hooks, so tell the user. The thread is this \
             agent's chat (OT_CHAT_ID) unless `chatId` names one. `checkoutId` is needed only when \
             the thread has several checkouts.",
            open_pull_request,
        ),
        tool::<Comment, _, _>(
            "comment_on_pull_request",
            "Post a comment on a pull request's conversation, or with `threadId` (from \
             get_pull_request_threads) reply in that review thread, or with `resolve` true or \
             false also resolve or reopen the thread. Posted as the user's forge account.",
            comment_on_pull_request,
        ),
        tool::<Review, _, _>(
            "review_pull_request",
            "Submit one review: `verdict` (comment, approve or requestChanges), an overall `body` \
             and line `comments` (path, line, side right or left, body) sent together. Pass \
             `headSha` (from get_pull_request) so a push since you read the diff is noticed. A \
             forge that cannot take a verdict (GitLab has no request-changes) says so. Posted as \
             the user's forge account.",
            review_pull_request,
        ),
        tool::<Merge, _, _>(
            "merge_pull_request",
            "Merge a pull request with `method` (merge, squash or rebase) and the commit \
             `title` and `body` you chose (a rebase makes no commit, so a title is still \
             required but unused). Below full access the user is asked first, in the thread's \
             permission card, and nothing is merged on a decline: the result says `merged: false` \
             and why, and you must not retry or work around it. Needs this agent's chat \
             (OT_CHAT_ID) unless `chatId` names one. Pass `headSha` to refuse when the branch \
             moved on.",
            merge_pull_request,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct List {
    /// open (default), merged, closed or all.
    #[serde(default)]
    state: Option<String>,
    /// The author's login.
    #[serde(default)]
    author: Option<String>,
    /// A login whose review was asked for.
    #[serde(default)]
    review_requested: Option<String>,
    /// Only these repositories (ids from list_repositories); every one when absent.
    #[serde(default)]
    repository_ids: Option<Vec<String>>,
    /// Labels it must all carry.
    #[serde(default)]
    labels: Option<Vec<String>>,
    /// Words in the title, or a number.
    #[serde(default)]
    text: Option<String>,
    /// At most this many, 1 to 100 (default 50).
    #[serde(default)]
    limit: Option<u32>,
    /// The `next` of the page before, asked with the same filters.
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Target {
    /// The repository's id, from list_pull_requests or list_repositories.
    repository_id: String,
    /// The pull request's number on its forge.
    number: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Diff {
    repository_id: String,
    number: u64,
    /// One file's path; every file when absent.
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Open {
    /// The thread; this agent's chat by default.
    #[serde(default)]
    chat_id: Option<String>,
    /// The checkout to open it for; the thread's only one by default.
    #[serde(default)]
    checkout_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    /// Open as a draft (default true).
    #[serde(default)]
    draft: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Comment {
    repository_id: String,
    number: u64,
    /// The comment's text (Markdown).
    body: String,
    /// A review thread's id, from get_pull_request_threads: reply in it.
    #[serde(default)]
    thread_id: Option<String>,
    /// With threadId: true resolves the thread, false reopens it.
    #[serde(default)]
    resolve: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LineComment {
    path: String,
    /// The line in the file (new file for `right`, old for `left`).
    line: u32,
    /// right (default) or left.
    #[serde(default)]
    side: Option<String>,
    body: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Review {
    repository_id: String,
    number: u64,
    /// comment, approve or requestChanges.
    verdict: String,
    /// The overall comment.
    #[serde(default)]
    body: Option<String>,
    /// Line comments sent with the review.
    #[serde(default)]
    comments: Option<Vec<LineComment>>,
    /// The head sha the comments were written against.
    #[serde(default)]
    head_sha: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Merge {
    repository_id: String,
    number: u64,
    /// merge, squash or rebase.
    method: String,
    /// The commit title.
    title: String,
    /// The commit message body.
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    head_sha: Option<String>,
    /// The thread to ask in; this agent's chat by default.
    #[serde(default)]
    chat_id: Option<String>,
}

fn repository(value: &str) -> Result<RepositoryId, ToolError> {
    id("repositoryId", value)
}

/// A camelCase word as one of the domain's enums reads it.
fn word<T: serde::de::DeserializeOwned>(
    name: &str,
    value: &str,
    known: &str,
) -> Result<T, ToolError> {
    serde_json::from_value(Value::String(value.trim().to_owned()))
        .map_err(|_| ToolError::new(format!("Invalid arguments: {name} must be one of {known}")))
}

/// The agent's chat: the argument, else the environment's.
fn chat(arg: Option<&str>) -> Result<Option<ChatId>, ToolError> {
    match arg {
        Some(arg) => opt_id("chatId", Some(arg)),
        None => match std::env::var(CHAT_ID_ENV) {
            Ok(env) if !env.trim().is_empty() => opt_id(CHAT_ID_ENV, Some(env.trim())),
            _ => Ok(None),
        },
    }
}

async fn list_pull_requests(shared: Arc<Shared>, args: List) -> ToolResult {
    let state: PullRequestStateFilter = match args.state.as_deref() {
        Some(state) => word("state", state, "open, merged, closed, all")?,
        None => PullRequestStateFilter::Open,
    };
    let repository_ids = args
        .repository_ids
        .unwrap_or_default()
        .iter()
        .map(|value| repository(value))
        .collect::<Result<Vec<_>, _>>()?;
    let filter = PullRequestFilter {
        state,
        author: non_blank(args.author),
        review_requested: non_blank(args.review_requested),
        repository_ids,
        labels: args.labels.unwrap_or_default(),
        text: non_blank(args.text),
        checks: None,
    };
    let found = shared
        .client()
        .await?
        .pull_requests_search(
            Some(filter),
            None,
            None,
            args.limit,
            non_blank(args.cursor),
            None,
        )
        .await?;
    let mut lines: Vec<String> = found
        .pull_requests
        .iter()
        .map(|pull| {
            format!(
                "- #{} {} [{:?}] {} ({})",
                pull.number,
                pull.title,
                pull.state,
                pull.author.as_deref().unwrap_or("unknown"),
                pull.url
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(if found.next.is_some() {
            "No pull requests on this page.".to_owned()
        } else {
            "No pull requests.".to_owned()
        });
    }
    if let Some(next) = &found.next {
        lines.push(format!("More: pass cursor {next}"));
    }
    for failure in &found.failures {
        lines.push(format!("! {}", to_json(failure)?));
    }
    Ok(Outcome::new(lines.join("\n"), to_json(&found)?))
}

async fn get_pull_request(shared: Arc<Shared>, args: Target) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    let client = shared.client().await?;
    let detail = client
        .pull_requests_get(repository_id, args.number, None)
        .await?;
    let capabilities = client.pull_requests_capabilities(repository_id).await?;
    let mut data = to_json(&detail)?;
    if let Some(object) = data.as_object_mut() {
        // The diff and the threads have their own tools; this one stays small.
        object.remove("reviewThreads");
        object.remove("comments");
        if let Some(Value::Array(files)) = object.get_mut("files") {
            for file in files {
                if let Some(file) = file.as_object_mut() {
                    file.remove("patch");
                }
            }
        }
        object.insert("capabilities".to_owned(), to_json(&capabilities)?);
        object.insert("repositoryId".to_owned(), json!(repository_id));
    }
    let mut text = format!(
        "#{} {} [{:?}]{}\n{}",
        detail.number,
        detail.title,
        detail.state,
        detail
            .head
            .as_ref()
            .map(|head| format!(" head {}", head.name))
            .unwrap_or_default(),
        detail.url
    );
    for missing in &detail.missing {
        text.push_str(&format!("\n{}", unread(missing)));
    }
    if let Some(why) = &detail.files_left_out {
        text.push_str(&format!("\n! not every file is listed: {why}"));
    }
    Ok(Outcome::new(text, data))
}

/// "! the checks could not be read: GitHub did not send the checks".
fn unread(missing: &MissingPullRequestPart) -> String {
    format!(
        "! {} could not be read: {}",
        missing.part.label(),
        missing.reason
    )
}

async fn get_pull_request_diff(shared: Arc<Shared>, args: Diff) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    let detail = shared
        .client()
        .await?
        .pull_requests_get(repository_id, args.number, None)
        .await?;
    let files: Vec<_> = detail
        .files
        .iter()
        .filter(|file| args.path.as_deref().is_none_or(|path| file.path == path))
        .collect();
    if let Some(path) = &args.path
        && files.is_empty()
    {
        if let Some(why) = detail.missing_reason(PullRequestPart::Files) {
            return Err(ToolError::new(format!(
                "which files #{} changes could not be read: {why}",
                args.number
            )));
        }
        return Err(ToolError::new(match &detail.files_left_out {
            Some(why) => format!(
                "{path} is not among the files read of #{}, and not every file was read: {why}",
                args.number
            ),
            None => format!("#{} changes no file {path}", args.number),
        }));
    }
    let diff_missing = detail.diff_missing();
    let text = files
        .iter()
        .map(|file| match &file.patch {
            Some(patch) => format!("--- {}\n{patch}", file.path),
            None if diff_missing.is_some() => format!("--- {} (patch not read)", file.path),
            None => match &file.patch_omitted {
                Some(why) => format!("--- {} (no patch: {why})", file.path),
                None => format!("--- {} (no patch from this forge)", file.path),
            },
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = match diff_missing {
        Some(why) => format!("The diff could not be read: {why}. It is not empty.\n{text}"),
        None if text.is_empty() => "No changed files.".to_owned(),
        None => text,
    };
    // One file asked for and found is all there is to say of it.
    let left_out = detail
        .files_left_out
        .as_ref()
        .filter(|_| args.path.is_none());
    let text = match left_out {
        Some(why) => format!("Not every file is here: {why}.\n{text}"),
        None => text,
    };
    let mut data = json!({
        "number": args.number,
        "head": detail.head,
        "files": to_json(&files)?,
    });
    if let Some(why) = diff_missing {
        data["diffMissing"] = json!(why);
    }
    if let Some(why) = left_out {
        data["filesLeftOut"] = json!(why);
    }
    Ok(Outcome::new(text, data))
}

async fn get_pull_request_threads(shared: Arc<Shared>, args: Target) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    let detail = shared
        .client()
        .await?
        .pull_requests_get(repository_id, args.number, Some(false))
        .await?;
    let open = detail.review_threads.as_ref().map_or(0, |threads| {
        threads
            .iter()
            .filter(|thread| thread.resolved != Some(true))
            .count()
    });
    let missing: Vec<&MissingPullRequestPart> = detail
        .missing
        .iter()
        .filter(|missing| {
            matches!(
                missing.part,
                PullRequestPart::ReviewThreads | PullRequestPart::Comments
            )
        })
        .collect();
    let is_missing = |part| missing.iter().any(|missing| missing.part == part);
    let mut lines = Vec::new();
    match &detail.review_threads {
        Some(threads) => lines.push(format!(
            "{} review threads ({open} unresolved).",
            threads.len()
        )),
        None if is_missing(PullRequestPart::ReviewThreads) => {}
        None => lines.push("This forge cannot list review threads.".to_owned()),
    }
    if !is_missing(PullRequestPart::Comments) {
        lines.push(format!("{} conversation comments.", detail.comments.len()));
    }
    lines.extend(missing.iter().map(|missing| unread(missing)));
    let mut data = json!({
        "number": args.number,
        "reviewThreads": to_json(&detail.review_threads)?,
        "comments": to_json(&detail.comments)?,
    });
    if !missing.is_empty() {
        data["missing"] = to_json(&missing)?;
    }
    Ok(Outcome::new(lines.join("\n"), data))
}

async fn open_pull_request(shared: Arc<Shared>, args: Open) -> ToolResult {
    let Some(chat_id) = chat(args.chat_id.as_deref())? else {
        return Err(ToolError::new(
            "no thread: this agent is not running in an OpenThrottle chat, so pass `chatId`",
        ));
    };
    let client = shared.client().await?;
    let checkout_id: CheckoutId = match opt_id("checkoutId", args.checkout_id.as_deref())? {
        Some(checkout) => checkout,
        None => {
            let item = client
                .chat_get(chat_id)
                .await?
                .ok_or_else(|| ToolError::new(format!("no chat {chat_id}")))?;
            match item.chat.targets.as_slice() {
                [only] => *only,
                [] => return Err(ToolError::new("the thread has no checkout")),
                many => {
                    return Err(ToolError::new(format!(
                        "the thread has {} checkouts; pass `checkoutId` ({})",
                        many.len(),
                        many.iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
    };
    let result = client
        .chat_open_pull_request(
            chat_id,
            checkout_id,
            non_blank(args.title),
            non_blank(args.body),
            args.draft,
            None,
        )
        .await?;
    let text = if let Some(pull) = &result.pull_request {
        format!("Pull request: {}", pull.url)
    } else if let Some(confirm) = &result.needs_confirmation {
        format!(
            "Not opened: the push would run Git hooks and needs the user's yes first ({}). \
             Tell the user.",
            to_json(confirm)?
        )
    } else if let Some(error) = &result.error {
        format!("Not opened: {}", to_json(error)?)
    } else {
        "Nothing was opened.".to_owned()
    };
    Ok(Outcome::new(text, to_json(&result)?))
}

async fn write(
    shared: &Shared,
    chat_id: Option<ChatId>,
    repository_id: RepositoryId,
    number: u64,
    write: PullRequestWrite,
) -> Result<ot_client::AgentPullRequestWrite, ToolError> {
    Ok(shared
        .client()
        .await?
        .pull_requests_agent_write(chat_id, repository_id, number, write)
        .await?)
}

async fn comment_on_pull_request(shared: Arc<Shared>, args: Comment) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    if args.body.trim().is_empty() {
        return Err(ToolError::new("Invalid arguments: body must not be empty"));
    }
    let thread = non_blank(args.thread_id);
    if thread.is_none() && args.resolve.is_some() {
        return Err(ToolError::new(
            "Invalid arguments: `resolve` needs the `threadId` it applies to",
        ));
    }
    let chat_id = chat(None)?;
    let mut said = String::new();
    match &thread {
        Some(thread_id) => {
            write(
                &shared,
                chat_id,
                repository_id,
                args.number,
                PullRequestWrite::ReplyToThread {
                    thread_id: thread_id.clone(),
                    body: args.body,
                },
            )
            .await?;
            said.push_str(&format!(
                "Replied in thread {thread_id} of #{}.",
                args.number
            ));
            if let Some(resolve) = args.resolve {
                let next = if resolve {
                    PullRequestWrite::ResolveThread {
                        thread_id: thread_id.clone(),
                    }
                } else {
                    PullRequestWrite::UnresolveThread {
                        thread_id: thread_id.clone(),
                    }
                };
                write(&shared, chat_id, repository_id, args.number, next).await?;
                said.push_str(if resolve {
                    " Resolved it."
                } else {
                    " Reopened it."
                });
            }
        }
        None => {
            write(
                &shared,
                chat_id,
                repository_id,
                args.number,
                PullRequestWrite::Comment { body: args.body },
            )
            .await?;
            said.push_str(&format!("Commented on #{}.", args.number));
        }
    }
    Ok(Outcome::new(said, json!({ "done": true })))
}

async fn review_pull_request(shared: Arc<Shared>, args: Review) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    let verdict: ReviewVerdict =
        word("verdict", &args.verdict, "comment, approve, requestChanges")?;
    let comments = args
        .comments
        .unwrap_or_default()
        .into_iter()
        .map(|comment| {
            let side: ReviewLineSide = match comment.side.as_deref() {
                Some(side) => word("side", side, "right, left")?,
                None => ReviewLineSide::Right,
            };
            if comment.body.trim().is_empty() {
                return Err(ToolError::new(format!(
                    "Invalid arguments: the comment on {}:{} has no body",
                    comment.path, comment.line
                )));
            }
            Ok(ReviewLineComment {
                path: comment.path,
                line: comment.line,
                side,
                body: comment.body,
            })
        })
        .collect::<Result<Vec<_>, ToolError>>()?;
    let body = args.body.unwrap_or_default();
    if comments.is_empty() && body.trim().is_empty() && verdict == ReviewVerdict::Comment {
        return Err(ToolError::new(
            "Invalid arguments: a comment review needs a body or line comments",
        ));
    }
    let count = comments.len();
    write(
        &shared,
        chat(None)?,
        repository_id,
        args.number,
        PullRequestWrite::Review(ReviewSubmission {
            verdict,
            body,
            comments,
            head_sha: non_blank(args.head_sha),
        }),
    )
    .await?;
    Ok(Outcome::new(
        format!(
            "Submitted a {} review of #{} with {count} line comments.",
            args.verdict.trim(),
            args.number
        ),
        json!({ "done": true, "lineComments": count }),
    ))
}

async fn merge_pull_request(shared: Arc<Shared>, args: Merge) -> ToolResult {
    let repository_id = repository(&args.repository_id)?;
    let method: MergeMethod = word("method", &args.method, "merge, squash, rebase")?;
    if args.title.trim().is_empty() {
        return Err(ToolError::new("Invalid arguments: title must not be empty"));
    }
    let done = write(
        &shared,
        chat(args.chat_id.as_deref())?,
        repository_id,
        args.number,
        PullRequestWrite::Merge(MergeRequest {
            method,
            title: args.title,
            body: args.body.unwrap_or_default(),
            head_sha: non_blank(args.head_sha),
        }),
    )
    .await?;
    if done.done {
        Ok(Outcome::new(
            format!("Merged #{}.", args.number),
            json!({ "merged": true }),
        ))
    } else {
        let why = done
            .declined
            .unwrap_or_else(|| "Nothing was merged.".to_owned());
        Ok(Outcome::new(
            format!("Not merged: {why}"),
            json!({ "merged": false, "reason": why }),
        ))
    }
}
