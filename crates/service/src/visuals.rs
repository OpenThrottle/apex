//! `visual.record` and `visual.get` (plan 01a2344c): the HTML of visual replies whose local images
//! ot-mcp inlined, kept under its SHA-256 so the chat draws it after the files are gone.

use ot_api::domain::{UnixMillis, VISUAL_HTML_MAX_BYTES, is_visual_record_id};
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
}
