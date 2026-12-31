//! A window's accessibility tree, from the system's accessibility API (`AXUIElement.h`).
//!
//! Every call that asks the app has a time limit of its own, so one that hangs holds up nothing
//! for longer. Since macOS 27.3 the user may allow some apps and not others: one that is not
//! allowed refuses each call, and its window has no text.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFGetTypeID, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize,
};

use crate::text::{Attribute, Content, Frame, Kind, Tree, Unread, WindowText, matching, walk};
use crate::window::Window;

/// How long an app may take over one answer. One that takes longer hangs.
const ANSWER: Duration = Duration::from_secs(1);

// `AXError.h`.
const CANNOT_COMPLETE: i32 = -25204;
const UNSUPPORTED: i32 = -25205;
const NOT_IMPLEMENTED: i32 = -25208;
const API_DISABLED: i32 = -25211;
const NO_VALUE: i32 = -25212;

// `AXValueType`, in `AXValue.h`.
const POINT: u32 = 1;
const SIZE: u32 = 2;
const ERROR: u32 = 5;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateApplication(pid: i32) -> *mut CFType;
    fn AXUIElementSetMessagingTimeout(element: &CFType, seconds: f32) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: &CFType,
        attributes: &CFArray<CFString>,
        options: u32,
        values: *mut *mut CFArray<CFType>,
    ) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: &CFType, kind: u32, out: *mut c_void) -> u8;
}

/// Whether this process may read the windows of other apps, or since macOS 27.3 of some. Never
/// prompts.
pub(super) fn permitted() -> bool {
    // SAFETY: takes nothing.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// The text of `window` as far as it is read by `deadline`; `None` when this app may not read it,
/// or the app does not show which of its windows it is.
pub(super) fn read(window: &Window, deadline: Instant) -> Option<WindowText> {
    if !permitted() {
        return None;
    }
    let tree = MacTree { deadline };
    // SAFETY: takes any process id, and gives an object owned here or null.
    let app = unsafe { AXUIElementCreateApplication(window.pid) };
    // SAFETY: as above.
    let app = unsafe { CFRetained::from_raw(NonNull::new(app)?) };
    let [windows] = tree.values(&app, ["AXWindows"]).ok()?;
    let (windows, frames): (Vec<_>, Vec<_>) = elements(windows)
        .into_iter()
        .filter_map(|window| tree.frame(&window).map(|frame| (window, frame)))
        .unzip();
    let root = windows.into_iter().nth(matching(&frames, window)?)?;
    Some(walk(&tree, root, deadline))
}

/// Reads the elements of any app.
struct MacTree {
    deadline: Instant,
}

impl MacTree {
    /// The values of `names`, each with its own error when the element does not give it.
    fn values<const N: usize>(
        &self,
        element: &CFType,
        names: [&'static str; N],
    ) -> Result<[AxValue; N], Unread> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        // Zero would mean the system's own limit, which is longer.
        if left.is_zero() {
            return Err(Unread::App);
        }
        // SAFETY: a valid element, and a positive time.
        unsafe { AXUIElementSetMessagingTimeout(element, left.min(ANSWER).as_secs_f32()) };
        let names = names.map(CFString::from_static_str);
        let names = CFArray::from_retained_objects(&names);
        let mut values = ptr::null_mut();
        // SAFETY: a valid element and an array of strings; `values` is written with an array the
        // caller owns, or left null.
        let status =
            unsafe { AXUIElementCopyMultipleAttributeValues(element, &names, 0, &raw mut values) };
        // SAFETY: as above.
        let values = NonNull::new(values).map(|values| unsafe { CFRetained::from_raw(values) });
        match (status, values) {
            (0, Some(values)) => Ok(std::array::from_fn(|at| AxValue::of(values.get(at)))),
            (CANNOT_COMPLETE | API_DISABLED | NOT_IMPLEMENTED, _) => Err(Unread::App),
            _ => Err(Unread::Element),
        }
    }

    fn frame(&self, window: &CFType) -> Option<Frame> {
        let [title, position, size] = self
            .values(window, ["AXTitle", "AXPosition", "AXSize"])
            .ok()?;
        let mut at = CGPoint::ZERO;
        let mut sides = CGSize::ZERO;
        // SAFETY: each type is the one its kind stands for.
        let read = unsafe {
            position.structure(POINT, (&raw mut at).cast())
                && size.structure(SIZE, (&raw mut sides).cast())
        };
        read.then(|| Frame {
            title: title.text(),
            x: at.x,
            y: at.y,
            width: sides.width,
            height: sides.height,
        })
    }
}

impl Tree for MacTree {
    type Node = CFRetained<CFType>;

    fn kind(&self, node: &Self::Node) -> Result<Kind, Unread> {
        let [role, subrole] = self.values(node, ["AXRole", "AXSubrole"])?;
        Ok(Kind {
            role: role.attribute(),
            subrole: subrole.attribute(),
        })
    }

    fn content(&self, node: &Self::Node) -> Result<Content<Self::Node>, Unread> {
        let [title, description, value, children] =
            self.values(node, ["AXTitle", "AXDescription", "AXValue", "AXChildren"])?;
        let title = title.text();
        Ok(Content {
            name: if title.trim().is_empty() {
                description.text()
            } else {
                title
            },
            value: value.text(),
            children: elements(children),
        })
    }
}

/// An attribute's value, or the error in its place.
enum AxValue {
    Is(CFRetained<CFType>),
    Missing,
    Unknown,
}

impl AxValue {
    fn of(value: Option<CFRetained<CFType>>) -> Self {
        let Some(value) = value else {
            return Self::Unknown;
        };
        let value = Self::Is(value);
        let mut error = 0_i32;
        // SAFETY: an `AXError` is an `i32`.
        if !unsafe { value.structure(ERROR, (&raw mut error).cast()) } {
            return value;
        }
        match error {
            UNSUPPORTED | NO_VALUE => Self::Missing,
            _ => Self::Unknown,
        }
    }

    /// Write the structure of `kind` that this holds to `out`; false when it holds another.
    ///
    /// # Safety
    ///
    /// `out` is valid for writing the type `kind` stands for.
    unsafe fn structure(&self, kind: u32, out: *mut c_void) -> bool {
        let Self::Is(value) = self else {
            return false;
        };
        // SAFETY: the type is checked first; `out` is the caller's to answer for.
        CFGetTypeID(Some(value)) == unsafe { AXValueGetTypeID() }
            && unsafe { AXValueGetValue(value, kind, out) } != 0
    }

    /// A string as it is, and a number or a switch as digits. Anything else has no text.
    fn text(&self) -> String {
        let Self::Is(value) = self else {
            return String::new();
        };
        if let Some(text) = value.downcast_ref::<CFString>() {
            text.to_string()
        } else if let Some(number) = value.downcast_ref::<CFNumber>() {
            number.as_f64().map(|n| n.to_string()).unwrap_or_default()
        } else if let Some(on) = value.downcast_ref::<CFBoolean>() {
            u8::from(on.as_bool()).to_string()
        } else {
            String::new()
        }
    }

    fn attribute(&self) -> Attribute {
        match self {
            Self::Is(_) => Attribute::Is(self.text()),
            Self::Missing => Attribute::Missing,
            Self::Unknown => Attribute::Unknown,
        }
    }
}

/// The elements in `list`; none when it is anything but an array of them.
fn elements(list: AxValue) -> Vec<CFRetained<CFType>> {
    let AxValue::Is(list) = list else {
        return Vec::new();
    };
    let Ok(list) = list.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: arrays the accessibility API gives hold objects, taken as CFType and checked below.
    let list: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: takes nothing.
    let element = unsafe { AXUIElementGetTypeID() };
    list.iter()
        .filter(|item| CFGetTypeID(Some(item)) == element)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_no_app_has_no_text_and_takes_no_time() {
        let started = Instant::now();
        let window = crate::window::tests::window(1, i32::MAX);
        assert_eq!(read(&window, started + Duration::from_secs(3)), None);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn values_are_told_apart() {
        let text: CFRetained<CFType> = CFString::from_static_str("a").into();
        assert_eq!(AxValue::of(Some(text)).text(), "a");
        let number: CFRetained<CFType> = CFNumber::new_i32(1).into();
        assert_eq!(AxValue::of(Some(number)).text(), "1");
        assert!(AxValue::of(None).attribute() == Attribute::Unknown);
        for (error, is) in [
            (NO_VALUE, Attribute::Missing),
            (UNSUPPORTED, Attribute::Missing),
            (CANNOT_COMPLETE, Attribute::Unknown),
        ] {
            assert!(AxValue::of(Some(error_value(error))).attribute() == is);
        }
    }

    /// What the system puts in the place of a value it could not get.
    fn error_value(error: i32) -> CFRetained<CFType> {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn AXValueCreate(kind: u32, value: *const c_void) -> *mut CFType;
        }
        // SAFETY: an `AXError` is an `i32`; the object is owned here.
        unsafe {
            let value = AXValueCreate(ERROR, (&raw const error).cast());
            CFRetained::from_raw(NonNull::new(value).unwrap())
        }
    }

    /// Prints sizes and times only: the text is the user's screen.
    #[test]
    #[ignore = "reads real windows: needs Accessibility and a window on screen"]
    fn live_the_front_windows_have_text() {
        use crate::engine::Screen as _;

        assert!(permitted(), "Accessibility is not allowed here");
        for window in super::super::MacScreen.windows() {
            if window.layer != 0 || window.width < 100.0 {
                continue;
            }
            let started = Instant::now();
            let text = read(&window, started + Duration::from_secs(3));
            eprintln!("{}: {text:?} in {:?}", window.app_name, started.elapsed());
        }
    }
}
