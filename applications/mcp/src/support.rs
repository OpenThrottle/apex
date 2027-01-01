//! Plumbing every tool uses: the tool registry entry, results and errors, and argument helpers.

use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use ot_client::domain::{Plan, PlanId, Requirement, WorkStatus};
use ot_client::{Client, ClientError, Conflict, OtApiClient, PLAN_PAGE_MAX};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use rmcp::schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::state::Shared;

/// A tool's result: readable text for the model plus the structured JSON v1 clients read.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) text: String,
    pub(crate) data: Value,
    /// Images that follow the text: `(base64 data, mime type)`.
    images: Vec<(String, String)>,
}

impl Outcome {
    pub(crate) fn new(text: impl Into<String>, data: Value) -> Self {
        Self {
            text: text.into(),
            data,
            images: Vec::new(),
        }
    }

    /// Text and nothing structured: for a result whose text is the whole answer (a page's text).
    /// Some clients (Claude Code) show a result's structured content in place of its text, so a
    /// summary there would hide the text itself.
    pub(crate) fn text_only(text: impl Into<String>) -> Self {
        Self::new(text, Value::Null)
    }

    /// Attach an image (base64 `data`) after the text.
    pub(crate) fn add_image(&mut self, data: String, mime: &str) {
        self.images.push((data, mime.to_owned()));
    }
}

/// A tool that ran and failed: shown to the model as an error result, not a protocol error.
#[derive(Debug)]
pub(crate) struct ToolError(String);

impl ToolError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<ClientError> for ToolError {
    fn from(err: ClientError) -> Self {
        match err {
            ClientError::Call(call) => Self(
                Conflict::from_error(&call)
                    .map_or_else(|| ot_client::refusal_text(&call), conflict_message),
            ),
            other => Self(format!("the request to otd failed: {other}")),
        }
    }
}

/// What a typed conflict means for an agent: the daemon's sentence, plus the way out.
fn conflict_message(conflict: Conflict) -> String {
    let hint = match &conflict {
        Conflict::RepositoryNotInProject { .. } => {
            "add the repository to the project in the app, or change or clear the plan's repository"
        }
        Conflict::RepositoryInUse { .. } => {
            "move those plans to another repository or project first"
        }
        Conflict::RepositoryHasHistory { .. } => "archive the repository instead",
        Conflict::RunTargetAmbiguous { candidates, .. } => {
            let names: Vec<String> = candidates
                .iter()
                .map(|repository| format!("{} ({})", repository.name, repository.id))
                .collect();
            return format!(
                "{conflict} (set the plan's repository to one of: {})",
                names.join(", ")
            );
        }
        Conflict::NotARepository { .. } => {
            "ask the user whether to git init and commit it, then call again with initialise: true"
        }
        Conflict::RunTargetNone { .. } => "set a repository on the plan or its project",
        Conflict::AvatarTooLarge { .. }
        | Conflict::AvatarType { .. }
        | Conflict::AttachmentTooLarge { .. }
        | Conflict::AttachmentType
        | Conflict::CannotSteer { .. }
        | Conflict::PermissionAlreadyAnswered { .. }
        | Conflict::PermissionTurnSettled { .. }
        | Conflict::AppUnavailable { .. }
        | Conflict::ChildrenRunning { .. }
        | Conflict::ChatBusy { .. }
        | Conflict::TurnRunning { .. }
        | Conflict::ChangedOnDisk { .. }
        | Conflict::ChatArchived { .. }
        | Conflict::ChatActiveSince { .. }
        | Conflict::PublishIncomplete { .. }
        | Conflict::CheckoutUnusable { .. }
        | Conflict::ActionCapReached { .. }
        | Conflict::ActionNameTaken { .. }
        | Conflict::ActionShortcutTaken { .. }
        | Conflict::ActionIsShared
        | Conflict::SharedActionNotApproved { .. }
        | Conflict::ProjectFolderCapReached { .. }
        | Conflict::ProjectRepositoryCapReached { .. }
        | Conflict::FolderCoveredByRoot { .. }
        | Conflict::AllowedCommandsFull { .. }
        | Conflict::ContextRefreshUnsupported { .. }
        | Conflict::ContextRefreshFailed { .. }
        | Conflict::Loop(_)
        | Conflict::Chain(_) => {
            return conflict.to_string();
        }
    };
    format!("{conflict} ({hint})")
}

impl From<serde_json::Error> for ToolError {
    fn from(err: serde_json::Error) -> Self {
        Self(format!("could not encode the result: {err}"))
    }
}

pub(crate) type ToolResult = Result<Outcome, ToolError>;

/// Whether `otd` answered "not found".
pub(crate) fn is_not_found(err: &ClientError) -> bool {
    matches!(err, ClientError::Call(call) if call.code() == ot_client::codes::NOT_FOUND)
}

type BoxFuture = Pin<Box<dyn Future<Output = ToolResult> + Send>>;
type Handler = Box<dyn Fn(Arc<Shared>, JsonObject) -> BoxFuture + Send + Sync>;

/// One registered tool: its name, description, input schema and handler.
pub(crate) struct ToolDef {
    pub(crate) name: &'static str,
    pub(crate) description: String,
    schema: Arc<JsonObject>,
    run: Handler,
}

impl ToolDef {
    /// The same tool with `after` applied to every result it gives, a success or an error.
    pub(crate) fn map_result(self, after: fn(&Shared, ToolResult) -> ToolResult) -> Self {
        let run = self.run;
        Self {
            name: self.name,
            description: self.description,
            schema: self.schema,
            run: Box::new(move |shared, args| {
                let result = run(Arc::clone(&shared), args);
                Box::pin(async move { after(&shared, result.await) })
            }),
        }
    }
}

impl fmt::Debug for ToolDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolDef")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl ToolDef {
    pub(crate) fn to_tool(&self) -> Tool {
        Tool::new(
            Cow::Borrowed(self.name),
            Cow::Owned(self.description.clone()),
            Arc::clone(&self.schema),
        )
    }

    pub(crate) async fn call(&self, shared: Arc<Shared>, args: JsonObject) -> CallToolResult {
        match (self.run)(shared, args).await {
            Ok(outcome) => {
                let mut result = if outcome.data.is_null() {
                    CallToolResult::success(Vec::new())
                } else {
                    CallToolResult::structured(outcome.data)
                };
                result.content = vec![ContentBlock::text(outcome.text)];
                result.content.extend(
                    outcome
                        .images
                        .into_iter()
                        .map(|(data, mime)| ContentBlock::image(data, mime)),
                );
                result
            }
            Err(err) => CallToolResult::error(vec![ContentBlock::text(err.0)]),
        }
    }
}

/// Register a tool: `P` is its argument shape (and, through `JsonSchema`, its input schema).
pub(crate) fn tool<P, F, Fut>(
    name: &'static str,
    description: impl Into<String>,
    handler: F,
) -> ToolDef
where
    P: DeserializeOwned + JsonSchema + Any + Send + 'static,
    F: Fn(Arc<Shared>, P) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ToolResult> + Send + 'static,
{
    let schema = match rmcp::handler::server::common::schema_for_input::<P>() {
        Ok(schema) => schema,
        // A schema that cannot be built is a bug in the argument type, caught by the tool-list
        // test; fall back to an open object so the server still starts.
        Err(_) => Arc::new(JsonObject::new()),
    };
    let run: Handler =
        Box::new(
            move |shared, args| match serde_json::from_value::<P>(Value::Object(args)) {
                Ok(params) => Box::pin(handler(shared, params)),
                Err(err) => {
                    Box::pin(
                        async move { Err(ToolError::new(format!("Invalid arguments: {err}"))) },
                    )
                }
            },
        );
    ToolDef {
        name,
        description: description.into(),
        schema,
        run,
    }
}

/// Serialize a value for a result.
pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<Value, ToolError> {
    Ok(serde_json::to_value(value)?)
}

/// `{ key: value }`.
pub(crate) fn wrap<T: Serialize>(key: &str, value: &T) -> Result<Value, ToolError> {
    let mut map = serde_json::Map::new();
    map.insert(key.to_owned(), to_json(value)?);
    Ok(Value::Object(map))
}

/// Pretty JSON for the text half of a result.
pub(crate) fn pretty<T: Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Parse a UUID-typed id argument, naming it in the error.
pub(crate) fn id<T: FromStr>(name: &str, value: &str) -> Result<T, ToolError> {
    value
        .trim()
        .parse()
        .map_err(|_| ToolError::new(format!("{name} must be a UUID, got {value:?}")))
}

/// The fewest characters of a plan id that name a plan: what branch names and people use.
const SHORT_PLAN_ID: usize = 8;

/// Parse a plan id argument, whole or shortened to its first characters (`01a2bf50`, as branch
/// names carry it). A shortened one must match exactly one plan.
pub(crate) async fn plan_id(client: &Client, name: &str, value: &str) -> Result<PlanId, ToolError> {
    let wanted = value.trim().to_ascii_lowercase();
    let short = wanted.len() >= SHORT_PLAN_ID
        && wanted.len() < 36
        && wanted.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !short {
        return id(name, value);
    }
    let mut found: Vec<Plan> = Vec::new();
    let mut after = None;
    loop {
        let page = client
            .plan_page(
                after,
                Some(PLAN_PAGE_MAX),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await?
            .page;
        found.extend(
            page.items
                .into_iter()
                .map(|item| item.plan)
                .filter(|plan| plan.id.to_string().starts_with(&wanted)),
        );
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    match found.as_slice() {
        [plan] => Ok(plan.id),
        [] => Err(ToolError::new(format!(
            "no plan's id starts with {wanted:?}; find it with semantic_search or \
             list_plans_by_status (titleSubstring)"
        ))),
        several => {
            let named: Vec<String> = several
                .iter()
                .map(|plan| format!("{} ({})", plan.id, plan.title))
                .collect();
            Err(ToolError::new(format!(
                "{wanted:?} matches {} plans, pass one whole id: {}",
                several.len(),
                named.join(", ")
            )))
        }
    }
}

pub(crate) fn opt_id<T: FromStr>(name: &str, value: Option<&str>) -> Result<Option<T>, ToolError> {
    value.map(|value| id(name, value)).transpose()
}

/// Parse a plan or task status, case-insensitively, listing the valid ones when it is not one.
pub(crate) fn status(value: &str) -> Result<WorkStatus, ToolError> {
    let normal = value.trim().to_ascii_uppercase();
    normal.parse().map_err(|_| {
        let valid: Vec<&str> = WorkStatus::ALL.iter().map(|s| s.as_str()).collect();
        ToolError::new(format!(
            "unknown status {value:?}; valid statuses (uppercase): {}",
            valid.join(", ")
        ))
    })
}

/// The statuses a tool description lists.
pub(crate) fn status_list() -> String {
    WorkStatus::ALL
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// An optional field that tells absent, `null` and a value apart: absent leaves a stored value
/// alone, `null` clears it, a value sets it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Null, Self::Value))
    }
}

impl<T: JsonSchema> JsonSchema for Field<T> {
    fn inline_schema() -> bool {
        Option::<T>::inline_schema()
    }

    fn schema_name() -> Cow<'static, str> {
        Option::<T>::schema_name()
    }

    fn schema_id() -> Cow<'static, str> {
        Option::<T>::schema_id()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        Option::<T>::json_schema(generator)
    }
}

impl<T> Field<T> {
    pub(crate) fn into_patch(self) -> ot_client::domain::Patch<T> {
        match self {
            Self::Absent => ot_client::domain::Patch::Keep,
            Self::Null => ot_client::domain::Patch::Clear,
            Self::Value(value) => ot_client::domain::Patch::Set(value),
        }
    }
}

/// A list that may arrive as one string.
#[derive(Clone, Debug, Default)]
pub(crate) struct StringList(pub(crate) Vec<String>);

impl<'de> Deserialize<'de> for StringList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            One(String),
            Many(Vec<Option<String>>),
        }
        Ok(Self(match Wire::deserialize(deserializer)? {
            Wire::One(one) => vec![one],
            Wire::Many(many) => many.into_iter().flatten().collect(),
        }))
    }
}

impl JsonSchema for StringList {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("StringList")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        Vec::<String>::json_schema(generator)
    }

    fn inline_schema() -> bool {
        true
    }
}

/// A task's requirements: a list (of strings, or any JSON values, which are kept as given), or a
/// JSON string holding one (v1 took the string).
#[derive(Clone, Debug, Default)]
pub(crate) struct Requirements(pub(crate) Vec<Requirement>);

impl<'de> Deserialize<'de> for Requirements {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(Self(match value {
            Value::Null => Vec::new(),
            Value::Array(items) => items,
            Value::String(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Array(items)) => items,
                _ if raw.trim().is_empty() => Vec::new(),
                _ => vec![Value::String(raw)],
            },
            other => vec![other],
        }))
    }
}

impl JsonSchema for Requirements {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Requirements")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        Value::json_schema(generator)
    }

    fn inline_schema() -> bool {
        true
    }
}

/// Parse a JSON-text argument (`runConfigJson`, `jobRunHooksJson`).
pub(crate) fn json_text(name: &str, text: &str) -> Result<Value, ToolError> {
    serde_json::from_str(text)
        .map_err(|err| ToolError::new(format!("{name} is not valid JSON: {err}")))
}

/// A blank string counts as absent.
pub(crate) fn non_blank(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

/// A v1 argument apex accepts and ignores (projects are out of scope), of any JSON type.
#[derive(Debug)]
pub(crate) struct Ignored;

impl<'de> Deserialize<'de> for Ignored {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer).map(|_| Self)
    }
}

impl JsonSchema for Ignored {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Ignored")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        Value::json_schema(generator)
    }

    fn inline_schema() -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_client::domain::ChatId;

    #[test]
    fn the_project_cap_and_a_busy_chat_say_what_the_daemon_says() {
        let busy = Conflict::ChatBusy {
            chat_id: ChatId::new_v7(),
        };
        assert_eq!(conflict_message(busy.clone()), busy.to_string());
        let cap = Conflict::ProjectFolderCapReached { max: 128 };
        let message = conflict_message(cap.clone());
        assert_eq!(message, cap.to_string());
        assert!(message.contains("128"), "{message}");
        let repositories = Conflict::ProjectRepositoryCapReached { max: 128 };
        assert_eq!(
            conflict_message(repositories.clone()),
            repositories.to_string()
        );
    }

    /// `run.start` and `delegate_plan` refuse a plan with nowhere to run (plan 01a239ed): the
    /// agent hears the reason and the fix, and for several repositories which ones to pick from.
    #[test]
    fn a_refused_run_target_says_how_to_give_the_plan_a_repository() {
        use ot_client::domain::{PlanId, ProjectId, Repository, RepositoryId, UnixMillis};
        let plan_id = PlanId::new_v7();
        let none = conflict_message(Conflict::RunTargetNone {
            plan_id,
            project_id: None,
        });
        assert_eq!(
            none,
            format!(
                "plan {plan_id} has no repository to run in: set one on the plan or its project \
                 (set a repository on the plan or its project)"
            )
        );
        let repository = |name: &str| Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        };
        let (apex, web) = (repository("apex"), repository("web"));
        let ambiguous = conflict_message(Conflict::RunTargetAmbiguous {
            plan_id,
            project_id: ProjectId::new_v7(),
            candidates: vec![apex.clone(), web.clone()],
        });
        assert_eq!(
            ambiguous,
            format!(
                "plan {plan_id} could run in 2 repositories: pick one on the plan \
                 (set the plan's repository to one of: apex ({}), web ({}))",
                apex.id, web.id
            )
        );
    }
}
