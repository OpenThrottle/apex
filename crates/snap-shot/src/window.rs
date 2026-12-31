//! Which window a capture takes, and how large its picture is.

use std::fmt;

/// The largest picture, in pixels.
const MAX_WIDTH: f64 = 2560.0;
const MAX_HEIGHT: f64 = 1600.0;

/// The smallest window taken, in points. Apps keep smaller ones for tooltips, drag handles and
/// bookkeeping.
const MIN_WIDTH: f64 = 100.0;
const MIN_HEIGHT: f64 = 60.0;

/// The layer of normal windows. Panels, menus, the Dock and the menu bar are above it, the desktop
/// below.
const NORMAL_LAYER: i64 = 0;

/// A window in the system's list.
#[derive(Clone, PartialEq)]
pub(crate) struct Window {
    pub(crate) id: u32,
    /// The process that owns it.
    pub(crate) pid: i32,
    pub(crate) app_name: String,
    /// Empty when the window has none.
    pub(crate) title: String,
    pub(crate) layer: i64,
    /// False for a minimised window, and for one in another Space.
    pub(crate) on_screen: bool,
    /// 0 is invisible.
    pub(crate) alpha: f64,
    /// Its top left corner, in points from that of the main display.
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// In points.
    pub(crate) width: f64,
    pub(crate) height: f64,
}

// Not derived: the title is what was on the user's screen.
impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Window")
            .field("id", &self.id)
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

/// Whose window is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// The app in front, by its process.
    Of(i32),
    /// Any app but this process: the one in front of all others.
    Behind(i32),
}

/// How far apart, in points, edges may be that are one.
const NEAR: f64 = 1.0;

impl Window {
    /// Whether this is a toolbar of `below`, a full-screen window: there the bars are windows of
    /// their own, without a title, in front of the other and as wide, above it or over its top.
    /// `ScreenCaptureKit` draws them with all of `below`, squeezed into the bar's size.
    fn is_toolbar_of(&self, below: &Self) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() <= NEAR;
        self.pid == below.pid
            && self.title.is_empty()
            && near(self.x, below.x)
            && near(self.width, below.width)
            && self.height < below.height / 2.0
            && self.y < below.y + below.height / 2.0
    }
}

/// The frontmost normal window that is `wanted`, or the full-screen one it is the toolbar of.
/// `windows` is in front-to-back order.
pub(crate) fn choose(windows: &[Window], wanted: Wanted) -> Option<&Window> {
    let mut usable = windows.iter().filter(|window| {
        let owner = match wanted {
            Wanted::Of(pid) => window.pid == pid,
            Wanted::Behind(own) => window.pid != own,
        };
        owner
            && window.layer == NORMAL_LAYER
            && window.on_screen
            && window.alpha > 0.0
            && window.width >= MIN_WIDTH
            && window.height >= MIN_HEIGHT
    });
    let front = usable.next()?;
    Some(
        usable
            .filter(|below| front.is_toolbar_of(below))
            // Not another of its bars.
            .max_by(|a, b| a.height.total_cmp(&b.height))
            .unwrap_or(front),
    )
}

/// The pixels to capture `width` × `height` points at, with `scale` pixels to a point: all of them,
/// or as many as fit the largest picture in the same proportions.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // From 1 to the limits above.
pub(crate) fn picture_size(width: f64, height: f64, scale: f64) -> (usize, usize) {
    let (width, height) = ((width * scale).max(1.0), (height * scale).max(1.0));
    let fit = (MAX_WIDTH / width).min(MAX_HEIGHT / height).min(1.0);
    let pixels = |side: f64| (side * fit).round().max(1.0) as usize;
    (pixels(width), pixels(height))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn window(id: u32, pid: i32) -> Window {
        Window {
            id,
            pid,
            app_name: format!("App {pid}"),
            title: format!("Window {id}"),
            layer: 0,
            on_screen: true,
            alpha: 1.0,
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        }
    }

    fn chosen(windows: &[Window], wanted: Wanted) -> Option<u32> {
        choose(windows, wanted).map(|window| window.id)
    }

    #[test]
    fn the_frontmost_window_of_the_front_app_is_taken() {
        let windows = [window(1, 20), window(2, 10), window(3, 10)];
        assert_eq!(chosen(&windows, Wanted::Of(10)), Some(2));
    }

    #[test]
    fn a_panel_above_the_window_is_passed_over() {
        let panel = Window {
            layer: 3,
            ..window(1, 10)
        };
        assert_eq!(chosen(&[panel, window(2, 10)], Wanted::Of(10)), Some(2));
    }

    #[test]
    fn a_minimised_window_is_passed_over() {
        let minimised = Window {
            on_screen: false,
            ..window(1, 10)
        };
        let windows = [minimised.clone(), window(2, 10)];
        assert_eq!(chosen(&windows, Wanted::Of(10)), Some(2));
        assert_eq!(chosen(&[minimised], Wanted::Of(10)), None);
    }

    #[test]
    fn tiny_and_invisible_windows_are_passed_over() {
        let windows = [
            Window {
                width: 40.0,
                ..window(1, 10)
            },
            Window {
                height: 1.0,
                ..window(2, 10)
            },
            Window {
                alpha: 0.0,
                ..window(3, 10)
            },
            window(4, 10),
        ];
        assert_eq!(chosen(&windows, Wanted::Of(10)), Some(4));
    }

    #[test]
    fn with_no_window_of_the_front_app_nothing_is_taken() {
        assert_eq!(chosen(&[], Wanted::Of(10)), None);
        // Never another app's window in its place.
        assert_eq!(chosen(&[window(1, 20)], Wanted::Of(10)), None);
    }

    #[test]
    fn behind_the_app_the_first_window_of_another_is_taken() {
        let windows = [window(1, 10), window(2, 10), window(3, 30), window(4, 20)];
        assert_eq!(chosen(&windows, Wanted::Behind(10)), Some(3));
        assert_eq!(chosen(&windows[..2], Wanted::Behind(10)), None);
    }

    #[test]
    fn a_full_screen_windows_toolbar_gives_way_to_the_window() {
        // As Chrome 159 has them on macOS 27.3, front to back.
        let bar = |id, y, height| Window {
            title: String::new(),
            y,
            width: 1512.0,
            height,
            ..window(id, 10)
        };
        let page = Window {
            title: "Sign in".to_owned(),
            ..bar(4, 121.0, 861.0)
        };
        let windows = [
            bar(1, 33.0, 41.0),
            bar(2, 74.0, 47.0),
            bar(3, 33.0, 124.0),
            page.clone(),
        ];
        for front in 0..windows.len() {
            assert_eq!(chosen(&windows[front..], Wanted::Of(10)), Some(4));
        }
        assert_eq!(chosen(&windows, Wanted::Behind(5)), Some(4));

        // A window with a name, or narrower, such as a dialog, is one of its own.
        let named = Window {
            title: "Notes".to_owned(),
            ..bar(1, 121.0, 124.0)
        };
        assert_eq!(chosen(&[named, page.clone()], Wanted::Of(10)), Some(1));
        let dialog = Window {
            width: 400.0,
            ..bar(1, 121.0, 124.0)
        };
        assert_eq!(chosen(&[dialog, page.clone()], Wanted::Of(10)), Some(1));
        // Never another app's.
        let other = Window { pid: 20, ..page };
        assert_eq!(
            chosen(&[bar(1, 33.0, 124.0), other], Wanted::Of(10)),
            Some(1)
        );
    }

    #[test]
    fn a_picture_fits_the_limit_in_the_windows_proportions() {
        assert_eq!(picture_size(800.0, 600.0, 2.0), (1600, 1200));
        assert_eq!(picture_size(2560.0, 1600.0, 2.0), (2560, 1600));
        assert_eq!(picture_size(3000.0, 1000.0, 2.0), (2560, 853));
        assert_eq!(picture_size(1000.0, 2000.0, 2.0), (800, 1600));
        assert_eq!(picture_size(0.0, 0.0, 2.0), (1, 1));
    }

    #[test]
    fn a_title_is_not_printed() {
        assert!(!format!("{:?}", window(7, 10)).contains("Window 7"));
    }
}
