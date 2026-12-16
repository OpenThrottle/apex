//! `browser.tabs.capture` (plan 01a27bad): a region the user marked on a thread's streamed tab,
//! for region annotations.
//!
//! The viewer's rectangle is mapped to the page's CSS pixels, its place in the document found
//! from the page's scroll position (read in an isolated world the page's scripts never see), and
//! a PNG cropped from `Page.captureScreenshot` with a clip.

use ot_api::domain::BrowserTabId;
use ot_api::{BrowserCaptured, BrowserViewport, RpcResult};
use ot_browser::tabs::TabError;
use serde::Deserialize;

use crate::Service;
use crate::browser_pick::{side, whole};
use crate::browser_tabs::{tab_error, viewport};
use crate::rpc::store_error;

/// The isolated world the scroll position is read in.
const WORLD: &str = "ot-capture";

/// The largest crop side, in CSS pixels: a bigger region is cropped to its top left.
const MAX_CROP_SIDE: f64 = 2_000.0;

/// What the page says of itself: its address and scroll position.
#[derive(Deserialize)]
struct Scrolled {
    url: String,
    x: f64,
    y: f64,
}

impl Service {
    pub(crate) async fn browser_tabs_capture_now(
        &self,
        id: BrowserTabId,
        shown: BrowserViewport,
        rect: (f64, f64, f64, f64),
    ) -> RpcResult<BrowserCaptured> {
        let shown = viewport(shown)?;
        self.store.browser_tab(id).await.map_err(store_error)?;
        let Some((session, target)) = self.open_tab(id).await else {
            return Err(tab_error(TabError::NoTab(id.to_string())));
        };
        let (x, y, width, height) = rect;
        let (left, top) = session
            .page_point(&target, shown, x, y)
            .map_err(tab_error)?;
        let (right, bottom) = session
            .page_point(&target, shown, x + width.max(0.0), y + height.max(0.0))
            .map_err(tab_error)?;
        let page = session
            .evaluate_isolated(
                &target,
                WORLD,
                "({ url: location.href, x: scrollX, y: scrollY })",
            )
            .await
            .map_err(tab_error)?;
        let page: Scrolled = serde_json::from_value(page).map_err(|err| {
            tab_error(TabError::Script(format!(
                "the page's scroll position: {err}"
            )))
        })?;
        let (left, top) = (left.min(right), top.min(bottom));
        let (width, height) = ((right - left).abs(), (bottom - top).abs());
        let (doc_x, doc_y) = (left + page.x, top + page.y);
        let crop = if width >= 1.0 && height >= 1.0 {
            session
                .capture(
                    &target,
                    doc_x,
                    doc_y,
                    width.min(MAX_CROP_SIDE),
                    height.min(MAX_CROP_SIDE),
                )
                .await
                .ok()
        } else {
            None
        };
        Ok(BrowserCaptured {
            url: page.url,
            x: whole(doc_x),
            y: whole(doc_y),
            width: side(width),
            height: side(height),
            crop,
        })
    }
}
