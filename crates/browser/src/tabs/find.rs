//! Find on page (plan 01a27bad). DevTools has no find method, so `find.js` runs in an
//! isolated world of each of the page's frames (`Page.createIsolatedWorld`, as the agents'
//! `read_text` does): the page's own scripts never see it, and a frame in the page's process
//! (same-origin) is searched like the page. Matches are numbered through the frames in their tree
//! order, the page first, and the one asked for is marked and scrolled into view.

use serde_json::{Value, json};

use super::TabError;
use crate::cdp::Cdp;

/// The script each frame runs: `(query, current) => { count, current }`.
const SCRIPT: &str = include_str!("find.js");

/// The world the script runs in, in each frame.
const WORLD: &str = "ot-find";

/// What a search found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Matches in the page and its frames.
    pub count: u32,
    /// The marked match, counted from 0 through the frames; `None` when there are none.
    pub current: Option<u32>,
}

/// Highlight `query` in every frame of the page in `session` and mark match `index`, wrapping to
/// the first when the page has fewer matches than that now. An empty query clears.
pub(super) async fn find(
    cdp: &Cdp,
    session: &str,
    query: &str,
    index: u32,
) -> Result<Found, TabError> {
    let found = search(cdp, session, query, i64::from(index)).await?;
    if found.count > 0 && found.current.is_none() {
        // The page changed under the search and has fewer matches now.
        return search(cdp, session, query, 0).await;
    }
    Ok(found)
}

async fn search(cdp: &Cdp, session: &str, query: &str, index: i64) -> Result<Found, TabError> {
    let tree = cdp
        .send(Some(session), "Page.getFrameTree", json!({}))
        .await?;
    let frames = frame_ids(tree.get("frameTree"));
    let query = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_owned());
    let mut found = Found::default();
    for (n, frame) in frames.iter().enumerate() {
        let local = index - i64::from(found.count);
        let expression = format!("({})({query}, {local})", SCRIPT.trim_end());
        match run_in(cdp, session, frame, WORLD, &expression).await {
            Ok(reply) => {
                let number = |key: &str| reply.get(key).and_then(Value::as_i64);
                let count = number("count")
                    .and_then(|count| u32::try_from(count).ok())
                    .unwrap_or(0);
                if let Some(current) = number("current").filter(|current| *current >= 0)
                    && let Ok(current) = u32::try_from(current)
                {
                    found.current = Some(found.count.saturating_add(current));
                }
                found.count = found.count.saturating_add(count);
            }
            // The page itself must answer; a frame that went away, or one drawn in another process
            // (a cross-origin frame), is left out.
            Err(err) if n == 0 => return Err(err),
            Err(_) => {}
        }
    }
    Ok(found)
}

/// Evaluate `expression` in a fresh isolated world named `world` of frame `frame`; its value, a
/// promise's once it settles.
pub(super) async fn run_in(
    cdp: &Cdp,
    session: &str,
    frame: &str,
    world: &str,
    expression: &str,
) -> Result<Value, TabError> {
    let world = cdp
        .send(
            Some(session),
            "Page.createIsolatedWorld",
            json!({ "frameId": frame, "worldName": world }),
        )
        .await?;
    let context = world
        .get("executionContextId")
        .and_then(Value::as_i64)
        .ok_or(TabError::Reply(
            "Page.createIsolatedWorld",
            "executionContextId",
        ))?;
    let reply = cdp
        .send(
            Some(session),
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "contextId": context,
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )
        .await?;
    if let Some(thrown) = reply.get("exceptionDetails") {
        let why = thrown
            .pointer("/exception/description")
            .or_else(|| thrown.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(TabError::Script(why.to_owned()));
    }
    Ok(reply
        .pointer("/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

/// Every frame id in a `Page.getFrameTree` reply's `frameTree`, the root first and then depth first.
fn frame_ids(tree: Option<&Value>) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack: Vec<&Value> = tree.into_iter().collect();
    while let Some(node) = stack.pop() {
        if let Some(id) = node.pointer("/frame/id").and_then(Value::as_str) {
            ids.push(id.to_owned());
        }
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            stack.extend(children.iter().rev());
        }
    }
    ids
}
