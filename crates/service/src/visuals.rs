//! `visual.record` and `visual.get` (plan 01a2344c): the HTML of visual replies whose local images
//! ot-mcp inlined, kept under its SHA-256 so the chat draws it after the files are gone.

use ot_api::domain::{
    UnixMillis, VISUAL_HTML_MAX_BYTES, Visual, is_visual_record_id, is_visual_tool,
    visual_record_ref,
};
use ot_api::{ApiError, RecordedVisual, RpcResult};

use crate::Service;
use crate::pairing::sha256_hex;
use crate::rpc::store_error;

impl Service {
    pub(crate) async fn visual_record_now(&self, html: &str) -> RpcResult<RecordedVisual> {
        if html.trim().is_empty() {
            return Err(ApiError::Invalid("html is required".to_owned()).into());
        }
        if html.len() > VISUAL_HTML_MAX_BYTES {
            return Err(ApiError::Invalid(format!(
                "html is {} bytes; the most a visual may be is {VISUAL_HTML_MAX_BYTES}",
                html.len()
            ))
            .into());
        }
        let id = sha256_hex(html);
        self.store
            .insert_visual(&id, html, UnixMillis::now())
            .await
            .map_err(store_error)?;
        Ok(RecordedVisual { id })
    }

    pub(crate) async fn visual_get_now(&self, id: &str) -> RpcResult<String> {
        if !is_visual_record_id(id) {
            return Err(ApiError::NotFound("visual".to_owned()).into());
        }
        self.store
            .get_visual(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("visual".to_owned()).into())
    }

    /// The id of the visual that tool call `call_id` of chat `chat_id` showed: the one its result
    /// names, else (a visual shown before every one was kept, and not yet backfilled) the row of
    /// its input's HTML, if kept. `None` when the call is not a visual, failed, or is unknown.
    pub async fn visual_for_tool_call(
        &self,
        chat_id: &str,
        call_id: &str,
    ) -> RpcResult<Option<String>> {
        let Some(call) = self
            .store
            .visual_tool_call(chat_id, call_id)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        if !is_visual_tool(&call.name) || call.is_error {
            return Ok(None);
        }
        if let Some(id) = call.output.as_deref().and_then(visual_record_ref) {
            return Ok(Some(id.to_owned()));
        }
        let Ok(visual) = Visual::from_input(&call.input) else {
            return Ok(None);
        };
        let id = sha256_hex(&visual.html);
        let kept = self
            .store
            .get_visual(&id)
            .await
            .map_err(store_error)?
            .is_some();
        Ok(kept.then_some(id))
    }

    /// Keep the HTML of every finished `show_visual` call whose result names no kept visual (shown
    /// before every visual was kept), validated as the chat draws it. Idempotent: a visual already
    /// kept is left alone. Returns how many rows it added.
    pub async fn backfill_visuals(&self) -> Result<usize, ot_store::StoreError> {
        const PAGE: i64 = 500;
        let mut after = 0;
        let mut added = 0;
        loop {
            let calls = self.store.visual_tool_calls_after(after, PAGE).await?;
            let Some(last) = calls.last() else {
                return Ok(added);
            };
            after = last.event_id;
            for call in &calls {
                if !is_visual_tool(&call.name)
                    || call.is_error
                    || call.output.is_none()
                    || call.output.as_deref().and_then(visual_record_ref).is_some()
                {
                    continue;
                }
                let Ok(visual) = Visual::from_input(&call.input) else {
                    continue;
                };
                if self
                    .store
                    .insert_visual(&sha256_hex(&visual.html), &visual.html, UnixMillis::now())
                    .await?
                {
                    added += 1;
                }
            }
        }
    }
}
