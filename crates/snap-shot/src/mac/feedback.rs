//! The sound from the system's own sounds, and the flash and the flight as Core Animation layers in
//! panels that take neither the keyboard nor a click.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSScreenSaverWindowLevel,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CFURL, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNumber, NSString, NSValue};
use objc2_quartz_core::{
    CABasicAnimation, CALayer, CAMediaTiming as _, CAMediaTimingFunction,
    CAMediaTimingFunctionName, CATransaction, kCAMediaTimingFunctionEaseIn,
    kCAMediaTimingFunctionEaseInEaseOut, kCAMediaTimingFunctionEaseOut,
};

use super::Image;
use crate::feedback::{Feedback, landing};
use crate::window::Window;
use crate::{Landing, Place};

/// The sound of the system's own screenshots, else one every Mac has.
const SOUNDS: [&str; 2] = [
    "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif",
    "/System/Library/Sounds/Tink.aiff",
];

/// How long the flash fades, and how strong it starts.
const FLASH: Duration = Duration::from_millis(350);
const FLASH_ALPHA: f64 = 0.25;
/// About that of a window. A little more than some have, so that nothing shows outside one.
const CORNER: f64 = 16.0;

/// How long the picture flies.
const FLIGHT: Duration = Duration::from_millis(350);
/// A flight that could not start by then is left out: the chip is there.
const LATE: Duration = Duration::from_millis(400);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioServicesCreateSystemSoundID(file: &CFURL, sound: *mut u32) -> i32;
    fn AudioServicesPlaySystemSound(sound: u32);
}

pub(crate) struct MacFeedback {
    landing: Option<Arc<dyn Landing>>,
}

impl MacFeedback {
    pub(crate) const fn new(landing: Option<Arc<dyn Landing>>) -> Self {
        Self { landing }
    }
}

impl Feedback<Image> for MacFeedback {
    fn sound(&self) {
        // Not here: the first sound waits for the audio system to start.
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        queue.exec_async(|| {
            static SOUND: OnceLock<Option<u32>> = OnceLock::new();
            if let Some(sound) = SOUND.get_or_init(|| SOUNDS.into_iter().find_map(load)) {
                // As a user interface sound: at the alert volume, on the device for sound effects,
                // and silent when the user turned those sounds off.
                // SAFETY: a sound made above and never disposed of.
                unsafe { AudioServicesPlaySystemSound(*sound) };
            }
        });
    }

    fn flash(&self, window: &Window) {
        let place = Place::of(window);
        DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                flash(&place, mtm);
            }
        });
    }

    fn fly(&self, window: &Window, image: Image) {
        let Some(landing) = self.landing.clone() else {
            return;
        };
        let place = Place::of(window);
        let asked = Instant::now();
        DispatchQueue::main().exec_async(move || {
            if reduce_motion() {
                return;
            }
            landing.composer(Box::new(move |composer| {
                if let Some(mtm) = MainThreadMarker::new()
                    && asked.elapsed() < LATE
                {
                    fly(&place, &composer, &image, mtm);
                }
            }));
        });
    }
}

fn load(file: &str) -> Option<u32> {
    if !std::path::Path::new(file).exists() {
        return None;
    }
    let url = CFURL::from_file_path(file)?;
    let mut sound = 0;
    // SAFETY: `url` is a file's, and `sound` is written before this returns.
    let status = unsafe { AudioServicesCreateSystemSoundID(&url, &raw mut sound) };
    (status == 0).then_some(sound)
}

/// Reduce Motion, in System Settings › Accessibility, as it is now.
fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The displays, the main one first, counted from its top left corner, and its height.
fn displays(mtm: MainThreadMarker) -> (Vec<Place>, f64) {
    let frames: Vec<_> = NSScreen::screens(mtm)
        .iter()
        .map(|screen| screen.frame())
        .collect();
    let height = frames.first().map_or(0.0, |main| main.size.height);
    let places = frames.iter().map(|frame| {
        Place {
            x: frame.origin.x,
            y: frame.origin.y,
            width: frame.size.width,
            height: frame.size.height,
        }
        .flipped(height)
    });
    (places.collect(), height)
}

fn rect(place: &Place) -> CGRect {
    CGRect::new(
        CGPoint::new(place.x, place.y),
        CGSize::new(place.width, place.height),
    )
}

/// `place`, on the screen, within a panel that is at `panel`.
fn within(place: &Place, panel: &Place, height: f64) -> CGRect {
    let (place, panel) = (place.flipped(height), panel.flipped(height));
    rect(&Place {
        x: place.x - panel.x,
        y: place.y - panel.y,
        ..place
    })
}

/// A clear panel at `place`, over every window and in every Space, a full-screen app's too, and
/// its layer.
fn panel(
    place: &Place,
    height: f64,
    mtm: MainThreadMarker,
) -> Option<(Retained<NSPanel>, Retained<CALayer>)> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        rect(&place.flipped(height)),
        // Borderless, so it can never be the key window; and showing it leaves the app in front there.
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: it is never closed, only ordered out, and `Retained` lets go of it.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setIgnoresMouseEvents(true);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    // A panel hides while its app is not in front, which is when these show.
    panel.setHidesOnDeactivate(false);
    panel.setLevel(NSScreenSaverWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    let view = panel.contentView()?;
    view.setWantsLayer(true);
    let layer = view.layer()?;
    Some((panel, layer))
}

/// Show `panel` while `animate` plays, which adds its animations in one transaction.
fn play(panel: Retained<NSPanel>, animate: impl FnOnce()) {
    panel.orderFrontRegardless();
    CATransaction::begin();
    // The values set below are where it ends; only the animations added move.
    CATransaction::setDisableActions(true);
    let done = RcBlock::new(move || panel.orderOut(None));
    // SAFETY: Core Animation copies the block and calls it on this, the main thread.
    unsafe { CATransaction::setCompletionBlock(Some(&done)) };
    animate();
    CATransaction::commit();
}

/// Animate `key` of `layer` from `from` to `to`, whatever its value.
fn animate(
    layer: &CALayer,
    key: &str,
    (from, to): (&AnyObject, &AnyObject),
    length: Duration,
    curve: &CAMediaTimingFunctionName,
) {
    let key = NSString::from_str(key);
    let animation = CABasicAnimation::animationWithKeyPath(Some(&key));
    // SAFETY: every caller passes values of the kind `key` has.
    unsafe {
        animation.setFromValue(Some(from));
        animation.setToValue(Some(to));
    }
    animation.setDuration(length.as_secs_f64());
    animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(curve)));
    layer.addAnimation_forKey(&animation, Some(&key));
}

fn fade(layer: &CALayer, length: Duration, curve: &CAMediaTimingFunctionName) {
    // Gone at the end, even if the panel stayed.
    layer.setOpacity(0.0);
    let (full, none) = (NSNumber::new_f64(1.0), NSNumber::new_f64(0.0));
    animate(layer, "opacity", (&full, &none), length, curve);
}

/// Tint `place` for a moment. In the accent colour: white would not show on a white window.
fn flash(place: &Place, mtm: MainThreadMarker) {
    let (displays, height) = displays(mtm);
    let Some((panel, root)) = panel(place, height, mtm) else {
        return;
    };
    let layer = CALayer::new();
    layer.setFrame(within(place, place, height));
    // One that fills its display has no round corners.
    if !displays.contains(place) {
        layer.setCornerRadius(CORNER);
    }
    let tint = NSColor::controlAccentColor().colorWithAlphaComponent(FLASH_ALPHA);
    layer.setBackgroundColor(Some(&tint.CGColor()));
    root.addSublayer(&layer);
    play(panel, || {
        // SAFETY: a constant string of the framework.
        fade(&layer, FLASH, unsafe { kCAMediaTimingFunctionEaseOut });
    });
}

/// Shrink `image` from `window` into `composer`, when both are on one display.
fn fly(window: &Place, composer: &Place, image: &Image, mtm: MainThreadMarker) {
    let (displays, height) = displays(mtm);
    let Some(end) = landing(window, composer, &displays) else {
        return;
    };
    let area = window.around(&end);
    let Some((panel, root)) = panel(&area, height, mtm) else {
        return;
    };
    let (from, to) = (within(window, &area, height), within(&end, &area, height));
    let layer = CALayer::new();
    layer.setFrame(to);
    layer.setMasksToBounds(true);
    layer.setCornerRadius(CORNER / 2.0);
    let contents: &AnyObject = (*image.0).as_ref();
    // SAFETY: a `CGImage` is what a layer's contents are.
    unsafe { layer.setContents(Some(contents)) };
    root.addSublayer(&layer);
    let middle = |rect: CGRect| {
        NSValue::new(CGPoint::new(
            rect.origin.x + rect.size.width / 2.0,
            rect.origin.y + rect.size.height / 2.0,
        ))
    };
    let bounds = |rect: CGRect| NSValue::new(CGRect::new(CGPoint::new(0.0, 0.0), rect.size));
    play(panel, || {
        // SAFETY: constant strings of the framework.
        let (move_curve, fade_curve) = unsafe {
            (
                kCAMediaTimingFunctionEaseInEaseOut,
                kCAMediaTimingFunctionEaseIn,
            )
        };
        let (start, end) = (middle(from), middle(to));
        animate(&layer, "position", (&start, &end), FLIGHT, move_curve);
        let (start, end) = (bounds(from), bounds(to));
        animate(&layer, "bounds", (&start, &end), FLIGHT, move_curve);
        fade(&layer, FLIGHT, fade_curve);
    });
}
