//! The Browser pane's viewport (plan 01a27bad): what size a tab's page is laid out to.
//!
//! **Fill** (the default) lays the page out to the pane. **Freeform** lays it out to a size the
//! user drags with the handles around it, and a **preset** to a common phone's or tablet's, in
//! portrait or, rotated, in landscape. Rotating swaps the width and the height.
//!
//! A sized viewport is centred in the page area ([`place`]) and shrunk to fit when the area is
//! smaller, never enlarged: input on it is mapped back to the page's own points. Both engines
//! use it. A streamed tab's page is laid out to the size by the daemon
//! (`Emulation.setDeviceMetricsOverride`), at a preset's device scale and as a mobile page; a
//! native tab's webview is sized and centred, zoomed out by the same fit.

/// A phone or a tablet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Phone,
    Tablet,
}

/// A common device's screen, in portrait, in CSS pixels, and its device scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportPreset {
    /// Stable: what the menu sends and a tab remembers.
    pub id: &'static str,
    pub name: &'static str,
    pub kind: DeviceKind,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

/// The presets the menu offers, phones first, each group from small to large.
pub const PRESETS: &[ViewportPreset] = &[
    ViewportPreset {
        id: "iphone-se",
        name: "iPhone SE",
        kind: DeviceKind::Phone,
        width: 375,
        height: 667,
        scale: 2.0,
    },
    ViewportPreset {
        id: "iphone-16",
        name: "iPhone 16",
        kind: DeviceKind::Phone,
        width: 393,
        height: 852,
        scale: 3.0,
    },
    ViewportPreset {
        id: "iphone-16-pro-max",
        name: "iPhone 16 Pro Max",
        kind: DeviceKind::Phone,
        width: 440,
        height: 956,
        scale: 3.0,
    },
    ViewportPreset {
        id: "pixel-9",
        name: "Pixel 9",
        kind: DeviceKind::Phone,
        width: 412,
        height: 923,
        scale: 2.625,
    },
    ViewportPreset {
        id: "galaxy-s24",
        name: "Galaxy S24",
        kind: DeviceKind::Phone,
        width: 360,
        height: 780,
        scale: 3.0,
    },
    ViewportPreset {
        id: "ipad-mini",
        name: "iPad mini",
        kind: DeviceKind::Tablet,
        width: 744,
        height: 1133,
        scale: 2.0,
    },
    ViewportPreset {
        id: "ipad-air",
        name: "iPad Air 11\u{2033}",
        kind: DeviceKind::Tablet,
        width: 820,
        height: 1180,
        scale: 2.0,
    },
    ViewportPreset {
        id: "ipad-pro",
        name: "iPad Pro 13\u{2033}",
        kind: DeviceKind::Tablet,
        width: 1032,
        height: 1376,
        scale: 2.0,
    },
    ViewportPreset {
        id: "galaxy-tab-s9",
        name: "Galaxy Tab S9",
        kind: DeviceKind::Tablet,
        width: 800,
        height: 1280,
        scale: 2.0,
    },
];

/// The preset `id`.
#[must_use]
pub fn preset(id: &str) -> Option<&'static ViewportPreset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

/// The smallest and largest freeform side, in CSS pixels.
pub const FREEFORM_MIN: u32 = 120;
pub const FREEFORM_MAX: u32 = 4096;

/// The room kept around a sized viewport in the page area, in points: the freeform handles sit
/// in it.
pub const MARGIN: f64 = 16.0;

/// What the viewport menu offers: what [`crate::browser_pane::BrowserPaneInput::SetViewport`]
/// sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserViewportChoice {
    Fill,
    Freeform,
    Preset { id: String },
}

/// A tab's viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewportMode {
    /// The page area's own size.
    #[default]
    Fill,
    /// A size the user dragged to, in CSS pixels.
    Freeform { width: u32, height: u32 },
    /// A preset, in landscape when `rotated`.
    Preset { id: &'static str, rotated: bool },
}

/// The size a sized viewport lays the page out to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceSize {
    pub width: u32,
    pub height: u32,
    /// A preset's device scale; `None` keeps the screen's.
    pub scale: Option<f64>,
    /// Laid out as a phone or a tablet.
    pub mobile: bool,
}

impl ViewportMode {
    /// The size it lays the page out to; `None` for Fill (the page area's).
    #[must_use]
    pub fn size(self) -> Option<DeviceSize> {
        match self {
            Self::Fill => None,
            Self::Freeform { width, height } => Some(DeviceSize {
                width,
                height,
                scale: None,
                mobile: false,
            }),
            Self::Preset { id, rotated } => {
                let preset = preset(id)?;
                let (width, height) = if rotated {
                    (preset.height, preset.width)
                } else {
                    (preset.width, preset.height)
                };
                Some(DeviceSize {
                    width,
                    height,
                    scale: Some(preset.scale),
                    mobile: true,
                })
            }
        }
    }

    /// Turned a quarter: a preset between portrait and landscape, a freeform size with its width
    /// and height swapped. Fill has no orientation.
    #[must_use]
    pub const fn rotated(self) -> Self {
        match self {
            Self::Fill => Self::Fill,
            Self::Freeform { width, height } => Self::Freeform {
                width: height,
                height: width,
            },
            Self::Preset { id, rotated } => Self::Preset {
                id,
                rotated: !rotated,
            },
        }
    }

    /// A freeform size, kept within [`FREEFORM_MIN`] and [`FREEFORM_MAX`].
    #[must_use]
    pub fn freeform(width: f64, height: f64) -> Self {
        let side = |points: f64| {
            let points = if points.is_finite() { points } else { 0.0 };
            // Clamped first, so the cast cannot overflow.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let side = points
                .round()
                .clamp(f64::from(FREEFORM_MIN), f64::from(FREEFORM_MAX))
                as u32;
            side
        };
        Self::Freeform {
            width: side(width),
            height: side(height),
        }
    }

    /// What the menu's button says: "Fill", "Freeform" or the preset's name.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Fill => "Fill".to_owned(),
            Self::Freeform { .. } => "Freeform".to_owned(),
            Self::Preset { id, .. } => preset(id).map_or("Fill", |preset| preset.name).to_owned(),
        }
    }
}

/// Where a sized viewport is drawn in the page area, in the area's points from its top-left
/// corner, and how much it is shrunk to fit (`zoom`, at most 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DevicePlace {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub zoom: f64,
}

impl DevicePlace {
    /// A point in the area's points as a point on the page.
    #[must_use]
    pub fn to_page(self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.x) / self.zoom, (y - self.y) / self.zoom)
    }
}

/// Where a `width` × `height` page goes in an `area_width` × `area_height` area: centred, with
/// [`MARGIN`] around it, shrunk to fit when the area is smaller.
#[must_use]
pub fn place(width: u32, height: u32, area_width: f64, area_height: f64) -> DevicePlace {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let room = |side: f64| (side - 2.0 * MARGIN).max(1.0);
    let zoom = (room(area_width) / width)
        .min(room(area_height) / height)
        .min(1.0);
    let (shown_width, shown_height) = (width * zoom, height * zoom);
    DevicePlace {
        x: ((area_width - shown_width) / 2.0).max(0.0),
        y: ((area_height - shown_height) / 2.0).max(0.0),
        width: shown_width,
        height: shown_height,
        zoom,
    }
}

#[cfg(test)]
mod tests;
