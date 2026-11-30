//! Note tools: create_note, get_note, list_notes, update_note, delete_note.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{NewNote, NoteId, NotePatch};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{
    Field, Outcome, ToolDef, ToolError, ToolResult, id, is_not_found, non_blank, pretty, to_json,
    tool, wrap,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Create, _, _>(
            "create_note",
            "Create a note in OpenThrottle. Requires content; optional author (e.g. GitHub \
             username) and tags. For quick unstructured thoughts.",
            create_note,
        ),
        tool::<IdArgs, _, _>(
            "delete_note",
            "Delete a note by id. Returns whether a row was deleted.",
            delete_note,
        ),
        tool::<IdArgs, _, _>(
            "get_note",
            "Fetch a note by id (UUID). Returns the note row or not found.",
            get_note,
        ),
        tool::<List, _, _>(
            "list_notes",
            "List notes in OpenThrottle, newest first; with tag, only those carrying it.",
            list_notes,
        ),
        tool::<Update, _, _>(
            "update_note",
            "Update a note by id. Pass id and any of: content, author (null clears it), tags \
             (replaces the whole set).",
            update_note,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    content: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

async fn create_note(shared: Arc<Shared>, args: Create) -> ToolResult {
    let note = shared
        .client()
        .await?
        .note_create(NewNote {
            id: None,
            content: args.content,
            author: non_blank(args.author),
            tags: args.tags,
        })
        .await?;
    Ok(Outcome::new(
        format!("Created note: {}\n{}", note.id, pretty(&note)),
        wrap("note", &note)?,
    ))
}

async fn get_note(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let note_id: NoteId = id("id", &args.id)?;
    let note = shared
        .client()
        .await?
        .note_get(note_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("note not found: {note_id}")))?;
    Ok(Outcome::new(
        format!("Note: {}\n{}", note.id, pretty(&note)),
        wrap("note", &note)?,
    ))
}

async fn delete_note(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let note_id: NoteId = id("id", &args.id)?;
    let deleted = match shared.client().await?.note_delete(note_id).await {
        Ok(()) => true,
        Err(err) if is_not_found(&err) => false,
        Err(err) => return Err(err.into()),
    };
    let text = if deleted {
        format!("Deleted note: {note_id}")
    } else {
        format!("Note not found or already deleted: {note_id}")
    };
    Ok(Outcome::new(text, json!({ "deleted": deleted })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    tag: Option<String>,
}

async fn list_notes(shared: Arc<Shared>, args: List) -> ToolResult {
    let notes = shared
        .client()
        .await?
        .note_list(non_blank(args.tag))
        .await?;
    let text = if notes.is_empty() {
        "No notes.".to_owned()
    } else {
        format!("Notes ({}):\n{}", notes.len(), pretty(&notes))
    };
    Ok(Outcome::new(text, json!({ "notes": to_json(&notes)? })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Update {
    id: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    author: Field<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

async fn update_note(shared: Arc<Shared>, args: Update) -> ToolResult {
    let note_id: NoteId = id("id", &args.id)?;
    let note = shared
        .client()
        .await?
        .note_update(
            note_id,
            NotePatch {
                content: non_blank(args.content),
                author: args.author.into_patch(),
                tags: args.tags,
            },
        )
        .await?;
    Ok(Outcome::new(
        format!("Updated note: {}\n{}", note.id, pretty(&note)),
        wrap("note", &note)?,
    ))
}
