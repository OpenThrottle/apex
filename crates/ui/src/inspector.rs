//! The inspector: the plan or task's fields in a column beside it, kept out of the way of the
//! description. It is the chat drawer's family (`drawer.rs`): a right column on a wide window, a
//! sheet with a title and a close button on a narrow one. `Intent::ToggleInspector` shows and hides
//! it; the toolbar button is in the shell's header.
//!
//! A wide window can still be too narrow for the column: at 701px with the sidebar open, the main
//! column beside a 300px inspector was 67px wide. The inspector gives way, not the sidebar: it
//! folds into its sheet while the main column would be narrower than [`MAIN_MIN_WIDTH`], and
//! comes back as a column once there is room for both. The sidebar is navigation and Cmd+B hides
//! it by choice; the inspector already has a sheet, as the task rail does below 1100px. Only the
//! screens whose inspector state app-core keeps (plan, task, automation: no `onclose`) fold, and
//! `Intent::SetInspectorFolded` tells app-core, which then keeps the sheet closed until asked for,
//! as on a narrow window.

use dioxus::prelude::*;
use ot_app_core::Intent;

use crate::common::{Icon, InspectorFold, Wide, send};
use crate::panels::use_panel;

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

/// The narrowest the main column gets beside an inspector column, in CSS pixels: below it the
/// inspector folds into its sheet.
pub(crate) const MAIN_MIN_WIDTH: f64 = 360.0;

/// The inspector column's width before it has been measured (`app.css`'s 300px at 100% text).
pub(crate) const INSPECTOR_WIDTH: f64 = 300.0;

/// Whether the inspector is a sheet, given the main column's `column` width and whether the
/// inspector is a column beside it now (`inline`). A column folds once the main column is under
/// [`MAIN_MIN_WIDTH`]; a sheet comes back only with room for both, so the two never flip back and
/// forth.
pub(crate) fn folds(column: f64, inline: bool, inspector: f64) -> bool {
    if inline {
        column < MAIN_MIN_WIDTH
    } else {
        column < MAIN_MIN_WIDTH + inspector
    }
}

/// A detail screen with its inspector: `children` scroll in the main column, `inspector` is the
/// column (wide) or sheet (narrow) while `open`. The `dock` (the plan chat, an issue's message
/// box) sits under the main column, beside the inspector. `onclose` hides the narrow sheet; with
/// none it sends `SetInspectorOpen`, the plan, task and automation screens' own state, and the column
/// folds into the sheet when the main column would be too narrow (see the module's notes).
#[component]
pub fn DetailLayout(
    open: bool,
    dock: Element,
    inspector: Element,
    onclose: Option<EventHandler<()>>,
    /// A column before the main one (the task rail); the layout only places it.
    rail: Option<Element>,
    children: Element,
) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    let fold: InspectorFold = use_context();
    let (mut folded, mut inspector_width) = (fold.folded, fold.width);
    let can_fold = onclose.is_none();
    let column = wide && !(can_fold && folded());
    // Only the screens with a button for it slide: on the others the column comes with the page.
    let phase = use_panel(
        open,
        if column { "column" } else { "sheet" },
        column && can_fold,
    );
    let close = move |()| match onclose {
        Some(handler) => handler.call(()),
        None => send(Intent::SetInspectorOpen { open: false }),
    };
    rsx! {
        div { class: if wide { "detail-layout wide" } else { "detail-layout" },
            if let Some(rail) = rail {
                {rail}
            }
            div {
                class: "detail-column",
                onresize: move |event: Event<ResizeData>| {
                    let Ok(size) = event.get_border_box_size() else { return };
                    let now = folds(size.width, column && phase.drawn(), inspector_width());
                    if can_fold && wide && now != folded() {
                        folded.set(now);
                        send(Intent::SetInspectorFolded { folded: now });
                    }
                },
                div { class: "detail-main", "data-pan": "", "data-text-menu": "true", {children} }
                {dock}
            }
            if phase.drawn() {
                if column {
                    aside {
                        class: "drawer inspector",
                        "data-slot": "details",
                        aria_label: "Details",
                        "data-panel": "right",
                        "data-panel-state": phase.name(),
                        "inert": phase.inert(),
                        onresize: move |event: Event<ResizeData>| {
                            if let Ok(size) = event.get_border_box_size()
                                && size.width > 0.0
                            {
                                inspector_width.set(size.width);
                            }
                        },
                        div { class: "drawer-body inspector-body", {inspector} }
                    }
                } else {
                    div {
                        class: "drawer-backdrop",
                        onclick: move |_| close(()),
                    }
                    aside { class: "drawer inspector sheet", "data-slot": "details", role: "dialog", aria_label: "Details",
                        div { class: "drawer-body inspector-body",
                            div { class: "drawer-head",
                                h2 { class: "h2", "Details" }
                                button {
                                    class: "icon-btn",
                                    aria_label: "Hide details",
                                    "data-tip": "Hide details",
                                    onclick: move |_| close(()),
                                    Icon { d: ICON_CLOSE }
                                }
                            }
                            {inspector}
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{INSPECTOR_WIDTH, MAIN_MIN_WIDTH, folds};

    #[test]
    fn a_cramped_main_column_folds_the_inspector() {
        // Task 6 of plan 77f1b5de: 701px, sidebar and inspector open, a 67px main column.
        assert!(folds(67.0, true, INSPECTOR_WIDTH));
        assert!(!folds(MAIN_MIN_WIDTH, true, INSPECTOR_WIDTH));
    }

    #[test]
    fn a_folded_inspector_comes_back_only_with_room_for_both() {
        // The main column alone is as wide as both: the inspector comes back as a column.
        assert!(!folds(
            MAIN_MIN_WIDTH + INSPECTOR_WIDTH,
            false,
            INSPECTOR_WIDTH
        ));
        // Just short of room for both: unfolding would fold again at once, so it stays a sheet.
        assert!(folds(
            MAIN_MIN_WIDTH + INSPECTOR_WIDTH - 1.0,
            false,
            INSPECTOR_WIDTH
        ));
    }
}
