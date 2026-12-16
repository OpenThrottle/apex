//! `browser.tabs.pick` (plan 01a27bad): the element picker on a thread's streamed tab.
//!
//! Each call runs the picker's script ([`ot_api::domain::PICK_SCRIPT`]) in an isolated world of
//! the tab's main frame, at the viewer's point mapped to the page's: a hover draws the overlay, a
//! pick removes it and describes the element, which otd turns into a stable selector and crops
//! from a screenshot of the page. While the overlay may be on the page, a navigation within the
//! document removes it; a new document never has it.

use ot_api::domain::{BrowserTabId, PickHover, PickedElement, css_selector, pick_expression};
use ot_api::{
    BrowserPickAction, BrowserPickHover, BrowserPicked, BrowserPickedElement, BrowserViewport,
    RpcResult,
};
use ot_browser::tabs::{TabError, TabSession};
use serde_json::Value;

use crate::Service;
use crate::browser_tabs::{tab_error, viewport};
use crate::rpc::store_error;

/// The isolated world the picker's script runs in.
const WORLD: &str = "ot-pick";

/// The largest crop side, in CSS pixels: a bigger element is cropped to its top left.
const MAX_CROP_SIDE: f64 = 2_000.0;

impl Service {
    pub(crate) async fn browser_tabs_pick_now(
        &self,
        id: BrowserTabId,
        shown: BrowserViewport,
        action: BrowserPickAction,
        x: f64,
        y: f64,
    ) -> RpcResult<BrowserPicked> {
        let shown = viewport(shown)?;
        self.store.browser_tab(id).await.map_err(store_error)?;
        let Some((session, target)) = self.open_tab(id).await else {
            // Nothing to clear on a page that is not open.
            if action == BrowserPickAction::Clear {
                return Ok(BrowserPicked::default());
            }
            return Err(tab_error(TabError::NoTab(id.to_string())));
        };
        let (x, y) = session
            .page_point(&target, shown, x, y)
            .map_err(tab_error)?;
        let mode = match action {
            BrowserPickAction::Hover => "hover",
            BrowserPickAction::Pick => "pick",
            BrowserPickAction::Clear => "clear",
        };
        // While the overlay may be up, a navigation within the document takes it down.
        let cleanup = (action == BrowserPickAction::Hover)
            .then(|| (WORLD.to_owned(), pick_expression("clear", 0.0, 0.0)));
        session
            .set_navigation_cleanup(&target, cleanup)
            .map_err(tab_error)?;
        let answer = session
            .evaluate_isolated(&target, WORLD, &pick_expression(mode, x, y))
            .await
            .map_err(tab_error)?;
        Ok(match action {
            BrowserPickAction::Hover => BrowserPicked {
                hover: hover(answer),
                element: None,
            },
            BrowserPickAction::Pick => BrowserPicked {
                hover: None,
                element: match picked(answer) {
                    Some(element) => Some(described(&session, &target, element).await),
                    None => None,
                },
            },
            BrowserPickAction::Clear => BrowserPicked::default(),
        })
    }
}

fn hover(answer: Value) -> Option<BrowserPickHover> {
    let hover: PickHover = serde_json::from_value(answer).ok()?;
    Some(BrowserPickHover {
        tag: hover.tag,
        width: hover.width,
        height: hover.height,
    })
}

fn picked(answer: Value) -> Option<PickedElement> {
    if answer.is_null() {
        return None;
    }
    serde_json::from_value(answer).ok()
}

/// The picked element as the API carries it: its selector built, its rectangle in whole pixels,
/// and its crop when the browser can take one.
async fn described(
    session: &TabSession,
    target: &str,
    element: PickedElement,
) -> BrowserPickedElement {
    let crop = match element.clip {
        Some(clip) => session
            .capture(
                target,
                clip.x,
                clip.y,
                clip.width.min(MAX_CROP_SIDE),
                clip.height.min(MAX_CROP_SIDE),
            )
            .await
            .ok(),
        None => None,
    };
    BrowserPickedElement {
        selector: css_selector(&element.chain),
        url: element.url,
        text: element.text,
        outer_html: element.outer_html,
        x: whole(element.rect.x),
        y: whole(element.rect.y),
        width: side(element.rect.width),
        height: side(element.rect.height),
        crop,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a page coordinate, rounded and clamped to i32"
)]
pub(crate) fn whole(value: f64) -> i32 {
    if value.is_finite() {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    } else {
        0
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a page size, rounded and clamped to u32"
)]
pub(crate) fn side(value: f64) -> u32 {
    if value.is_finite() {
        value.round().clamp(0.0, f64::from(u32::MAX)) as u32
    } else {
        0
    }
}
