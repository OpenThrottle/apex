//! The element picker (plan 01a27bad): pick an element of the selected tab's page and attach it to
//! the composer as a page element chip.
//!
//! The toolbar's button or ⇧⌘C turns it on ([`BrowserPaneInput::TogglePicker`]). On a streamed
//! tab the pane's own pointer input drives it: a move asks otd to draw the overlay over the
//! element there (`browser.tabs.pick` `hover`, one at a time: moves made while one is out wait,
//! and only the newest is sent), a left press picks the element, other presses are swallowed, the
//! wheel still scrolls, and Esc cancels. On a native tab the webview runs the picker itself
//! ([`BrowserNativeAction::Pick`]) and reports the element, or that Esc cancelled it
//! ([`BrowserPaneInput::NativePicked`]).
//!
//! Picking ends when an element is picked, on Esc or the button again, and when the selected tab
//! changes, navigates, stops streaming or the pane hides; ending it removes the overlay from the
//! page.

use base64::Engine as _;
use ot_client::domain::{BrowserTabId, PickedElement, css_selector};
use ot_client::{
    BrowserInput, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind, BrowserPickAction,
    BrowserPickHover, BrowserPicked, BrowserPickedElement,
};

use super::{BrowserEngine, BrowserNativeAction, BrowserPaneCommand, BrowserPaneModel, on_page};
use crate::FileInput;
use crate::context_chips::{PageChipInput, PageContext};

/// The open picker.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Picking {
    pub(super) tab_id: BrowserTabId,
    /// The tab's webview runs the picker; otd does for a streamed one.
    native: bool,
    /// The page's address when it started: a navigation ends it.
    url: String,
    /// What the overlay labels now.
    hover: Option<BrowserPickHover>,
    /// A hover is out to otd.
    hovering: bool,
    /// The newest move made while one was out, in the page's points.
    next: Option<(f64, f64)>,
    /// A pick is out to otd: the picker stays until it answers.
    picking: bool,
}

/// The picker as the pane draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserPickerView {
    /// "Click an element to attach it to your message".
    pub hint: String,
    /// The hovered element: "button · 120 × 32".
    pub hover_label: Option<String>,
    /// "Cancel (Esc)".
    pub cancel_label: String,
}

/// The picker's toolbar button.
pub const PICKER_LABEL: &str = "Pick an element (\u{21e7}\u{2318}C)";

impl BrowserPaneModel {
    /// The button, ⇧⌘C: start picking on the selected tab, or stop.
    pub(super) fn toggle_picker(&mut self) -> Vec<BrowserPaneCommand> {
        if self.picking.is_some() {
            return self.end_picking();
        }
        if !self.can_pick() {
            return Vec::new();
        }
        let Some(tab) = self.selected() else {
            return Vec::new();
        };
        let (tab_id, url) = (tab.id, tab.url.clone());
        let native = self.native_selected() == Some(tab_id);
        let commands = self.end_find();
        self.picking = Some(Picking {
            tab_id,
            native,
            url,
            hover: None,
            hovering: false,
            next: None,
            picking: false,
        });
        if native {
            self.request_native(tab_id, BrowserNativeAction::Pick { on: true });
        }
        commands
    }

    /// The selected tab can be picked from: drawn natively, or streamed and attached.
    pub(super) fn can_pick(&self) -> bool {
        let Some(tab) = self.selected() else {
            return false;
        };
        match self.engine(tab) {
            BrowserEngine::Native => true,
            BrowserEngine::Streamed => self
                .stream
                .is_some_and(|stream| stream.tab_id == tab.id && stream.viewer.is_some()),
        }
    }

    /// Stop picking: the overlay comes off the page.
    pub(super) fn end_picking(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(picking) = self.picking.take() else {
            return Vec::new();
        };
        if picking.native {
            self.request_native(picking.tab_id, BrowserNativeAction::Pick { on: false });
            return Vec::new();
        }
        let viewport = self.page_viewport().or(self.stream.map(|s| s.viewport));
        viewport
            .map(|viewport| BrowserPaneCommand::Pick {
                tab_id: picking.tab_id,
                viewport,
                action: BrowserPickAction::Clear,
                x: 0.0,
                y: 0.0,
            })
            .into_iter()
            .collect()
    }

    /// End picking when what it was on is gone: another tab, another page, no stream, no pane.
    pub(super) fn check_picking(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(picking) = &self.picking else {
            return Vec::new();
        };
        let still = self.visible()
            && self.selected().is_some_and(|tab| {
                tab.id == picking.tab_id
                    && tab.url == picking.url
                    && (self.engine(tab) == BrowserEngine::Native) == picking.native
            })
            && (picking.native
                || self
                    .stream
                    .is_some_and(|stream| stream.tab_id == picking.tab_id));
        if still {
            Vec::new()
        } else {
            self.end_picking()
        }
    }

    /// Pointer and key input on a streamed page while picking: `None` when it is the page's.
    pub(super) fn pick_input(&mut self, input: &BrowserInput) -> Option<Vec<BrowserPaneCommand>> {
        let picking = self.picking.as_ref().filter(|picking| !picking.native)?;
        let tab_id = picking.tab_id;
        match input {
            BrowserInput::Mouse {
                event,
                x,
                y,
                button,
                ..
            } => {
                let point = match on_page(input.clone(), self.device_place(), self.zoom_factor()) {
                    BrowserInput::Mouse { x, y, .. } => (x, y),
                    _ => (*x, *y),
                };
                Some(match (event, button) {
                    (BrowserMouseKind::Move, _) => self.hover_at(point),
                    (BrowserMouseKind::Press, BrowserMouseButton::Left) => {
                        self.pick_at(tab_id, point)
                    }
                    _ => Vec::new(),
                })
            }
            BrowserInput::Key { event, key, .. } if key == "Escape" => Some(
                if matches!(event, BrowserKeyKind::Down | BrowserKeyKind::RawDown) {
                    self.end_picking()
                } else {
                    Vec::new()
                },
            ),
            BrowserInput::Wheel { .. } | BrowserInput::Key { .. } | BrowserInput::Text { .. } => {
                None
            }
        }
    }

    /// Ask otd to draw the overlay at `point`, unless a hover is out: then it waits.
    fn hover_at(&mut self, point: (f64, f64)) -> Vec<BrowserPaneCommand> {
        let viewport = self.page_viewport();
        let Some(picking) = self.picking.as_mut() else {
            return Vec::new();
        };
        if picking.picking {
            return Vec::new();
        }
        if picking.hovering {
            picking.next = Some(point);
            return Vec::new();
        }
        let Some(viewport) = viewport else {
            return Vec::new();
        };
        picking.hovering = true;
        vec![BrowserPaneCommand::Pick {
            tab_id: picking.tab_id,
            viewport,
            action: BrowserPickAction::Hover,
            x: point.0,
            y: point.1,
        }]
    }

    fn pick_at(&mut self, tab_id: BrowserTabId, point: (f64, f64)) -> Vec<BrowserPaneCommand> {
        let viewport = self.page_viewport();
        let (Some(picking), Some(viewport)) = (self.picking.as_mut(), viewport) else {
            return Vec::new();
        };
        if picking.picking {
            return Vec::new();
        }
        picking.picking = true;
        picking.next = None;
        vec![BrowserPaneCommand::Pick {
            tab_id,
            viewport,
            action: BrowserPickAction::Pick,
            x: point.0,
            y: point.1,
        }]
    }

    /// otd answered a pick call on `tab_id`; `Err` with why it failed.
    pub(super) fn pick_answered(
        &mut self,
        tab_id: BrowserTabId,
        action: BrowserPickAction,
        answer: Result<BrowserPicked, String>,
    ) -> Vec<BrowserPaneCommand> {
        let Some(picking) = self
            .picking
            .as_mut()
            .filter(|picking| picking.tab_id == tab_id && !picking.native)
        else {
            return Vec::new();
        };
        match action {
            BrowserPickAction::Hover => {
                picking.hovering = false;
                if let Ok(picked) = answer {
                    picking.hover = picked.hover;
                }
                match picking.next.take() {
                    Some(point) => self.hover_at(point),
                    None => Vec::new(),
                }
            }
            BrowserPickAction::Pick => match answer {
                Ok(BrowserPicked {
                    element: Some(element),
                    ..
                }) => {
                    let mut commands = self.end_picking();
                    commands.push(BrowserPaneCommand::AttachPageChip(streamed_chip(element)));
                    commands
                }
                // Nothing there: keep picking.
                Ok(_) => {
                    picking.picking = false;
                    Vec::new()
                }
                Err(message) => {
                    self.error = Some(format!("The element could not be picked: {message}"));
                    self.end_picking()
                }
            },
            BrowserPickAction::Clear => Vec::new(),
        }
    }

    /// A native tab's webview picked an element (`answer`, the picker script's JSON) or was
    /// cancelled (`null`).
    pub(super) fn native_picked(&mut self, tab_id: &str, answer: &str) -> Vec<BrowserPaneCommand> {
        let Ok(tab_id) = tab_id.parse::<BrowserTabId>() else {
            return Vec::new();
        };
        if !self
            .picking
            .as_ref()
            .is_some_and(|picking| picking.native && picking.tab_id == tab_id)
        {
            return Vec::new();
        }
        // The page's picker removed itself; the request only makes sure.
        let mut commands = self.end_picking();
        match serde_json::from_str::<Option<PickedElement>>(answer) {
            Ok(Some(element)) => commands.push(BrowserPaneCommand::AttachPageChip(native_chip(
                element,
                self.native_host_url(tab_id),
            ))),
            Ok(None) => {}
            Err(err) => {
                self.error = Some(format!("The element could not be picked: {err}"));
            }
        }
        commands
    }

    /// The host's address of native tab `tab_id`'s page (not a tunnel's stand-in).
    fn native_host_url(&self, tab_id: BrowserTabId) -> Option<String> {
        self.tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.url.clone())
    }

    pub(super) fn picker_view(&self) -> Option<BrowserPickerView> {
        let picking = self.picking.as_ref()?;
        Some(BrowserPickerView {
            hint: "Click an element to attach it to your message".to_owned(),
            hover_label: picking.hover.as_ref().map(|hover| {
                format!(
                    "{} \u{b7} {} \u{d7} {}",
                    hover.tag, hover.width, hover.height
                )
            }),
            cancel_label: "Cancel (Esc)".to_owned(),
        })
    }
}

/// The chip of an element otd picked, with its crop.
fn streamed_chip(element: BrowserPickedElement) -> PageChipInput {
    let crop = element
        .crop
        .as_deref()
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .map(|bytes| FileInput {
            file_name: String::new(),
            mime: "image/png".to_owned(),
            bytes,
        });
    PageChipInput {
        context: PageContext::Element {
            url: element.url,
            selector: element.selector,
            text: element.text,
            outer_html: element.outer_html,
        },
        crop,
    }
}

/// The chip of an element a native tab's webview picked: no crop, as a webview cannot take one
/// of its page. Through a tunnel the page's address is the host's.
fn native_chip(element: PickedElement, host_url: Option<String>) -> PageChipInput {
    let url = match host_url {
        Some(host) if super::origin_of(&element.url) != super::origin_of(&host) => {
            super::origin_of(&host).map_or(element.url.clone(), |origin| {
                super::with_origin(&element.url, origin)
            })
        }
        _ => element.url.clone(),
    };
    PageChipInput {
        context: PageContext::Element {
            url,
            selector: css_selector(&element.chain),
            text: element.text,
            outer_html: element.outer_html,
        },
        crop: None,
    }
}
