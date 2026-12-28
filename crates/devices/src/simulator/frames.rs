//! Frames: the simulator's framebuffer, scaled and encoded with CoreImage each time it changes.

#![allow(unsafe_code)] // Calls to classes with no headers, and CoreImage's.

use std::ffi::{CStr, c_void};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use block2::{Block, ManualBlockEncoding, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSString, NSUUID};

use super::objc::{Object, class, get, guarded, list, missing, needs, send};
use super::serve::Out;
use super::turn::Turn;
use crate::wire;

/// How often it is checked that the simulator still runs, while nothing changes.
const CHECK: Duration = Duration::from_secs(1);
/// CoreSimulator's state of a simulator that runs.
const BOOTED: u64 = 3;

/// `CGAffineTransform`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Transform([f64; 6]);

#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {
    static kCIContextCacheIntermediates: &'static NSString;
}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageDestinationLossyCompressionQuality: &'static NSString;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
}
#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceGetWidth(surface: *const AnyObject) -> usize;
    fn IOSurfaceGetHeight(surface: *const AnyObject) -> usize;
}
unsafe extern "C" {
    fn dispatch_get_global_queue(priority: isize, flags: usize) -> *mut AnyObject;
}

/// The queue callbacks come on.
pub(super) fn background_queue() -> *mut AnyObject {
    // SAFETY: the default queue, which lives as long as the process.
    unsafe { dispatch_get_global_queue(0, 0) }
}

/// What to show: the largest width and height, and the JPEG quality in percent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Show {
    pub width: u32,
    pub height: u32,
    pub quality: u32,
}

#[derive(Default)]
struct Wanted {
    show: Option<Show>,
    /// The picture changed since the last frame, or is wanted anew.
    changed: bool,
}

/// What the thread that makes the frames waits on.
#[derive(Default)]
pub(super) struct Signal {
    wanted: Mutex<Wanted>,
    wake: Condvar,
}

impl Signal {
    fn lock(&self) -> MutexGuard<'_, Wanted> {
        self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn show(&self, show: Option<Show>) {
        let mut wanted = self.lock();
        wanted.show = show;
        wanted.changed = true;
        self.wake.notify_one();
    }

    fn changed(&self) {
        self.lock().changed = true;
        self.wake.notify_one();
    }

    /// Wait for something to do. Returns what to show, and whether the picture changed.
    fn wait(&self) -> (Option<Show>, bool) {
        let (mut wanted, _) = self
            .wake
            .wait_timeout_while(self.lock(), CHECK, |wanted| !wanted.changed)
            .unwrap_or_else(PoisonError::into_inner);
        (wanted.show, std::mem::take(&mut wanted.changed))
    }
}

/// The device, handed to the frames thread.
pub(super) struct Device(pub Object);
// SAFETY: a `SimDevice` may be used from any thread; CoreSimulator locks inside.
unsafe impl Send for Device {}

/// Make frames until the simulator stops, and return why.
pub(super) fn run(device: &Device, signal: &Arc<Signal>, out: &Out) -> String {
    let encoder = match Encoder::new() {
        Ok(encoder) => encoder,
        Err(why) => return why,
    };
    let mut display: Option<Display> = None;
    loop {
        let (show, changed) = signal.wait();
        let step = guarded(|| {
            needs(&device.0, sel!(state))?;
            if send!(&*device.0, sel!(state); u64) != BOOTED {
                return Err("the simulator was shut down".to_owned());
            }
            let Some(show) = show else {
                display = None;
                return Ok(());
            };
            // The surface goes away when another screen takes over, as when an iPhone Duo is folded.
            let mut surface = display.as_ref().and_then(Display::surface);
            if surface.is_none() {
                display = Display::find(&device.0, signal)?;
                surface = display.as_ref().and_then(Display::surface);
            }
            if let (Some(surface), Some(display)) = (surface.filter(|_| changed), &display) {
                encoder.send(&surface, Turn::of(&display.descriptor), show, out)?;
            }
            Ok(())
        });
        if let Err(why) = step {
            return why;
        }
    }
}

// CoreSimulator passes the callbacks to another process by their signature, so each block carries one.
struct NoArguments;
struct OneObject;
struct TwoObjects;
// SAFETY: what clang writes for `void (^)(void)`.
unsafe impl ManualBlockEncoding for NoArguments {
    type Arguments = ();
    type Return = ();
    const ENCODING_CSTR: &'static CStr = c"v8@?0";
}
// SAFETY: what clang writes for `void (^)(id)`.
unsafe impl ManualBlockEncoding for OneObject {
    type Arguments = (*mut AnyObject,);
    type Return = ();
    const ENCODING_CSTR: &'static CStr = c"v16@?0@8";
}
// SAFETY: what clang writes for `void (^)(id, id)`.
unsafe impl ManualBlockEncoding for TwoObjects {
    type Arguments = (*mut AnyObject, *mut AnyObject);
    type Return = ();
    const ENCODING_CSTR: &'static CStr = c"v24@?0@8@16";
}

/// The descriptor of the screen that is lit.
fn lit(device: &AnyObject) -> Result<Option<Object>, String> {
    let io = get(device, sel!(io))?.ok_or_else(|| missing("SimDevice.io"))?;
    // Most ports are no screen.
    Ok(list(get(&io, sel!(ioPorts))?)
        .iter()
        .filter_map(|port| get(port, sel!(descriptor)).ok().flatten())
        .find(|descriptor| surface(descriptor).is_some()))
}

fn surface(descriptor: &AnyObject) -> Option<Object> {
    get(descriptor, sel!(framebufferSurface)).ok().flatten()
}

/// Which way up what `device` shows is.
pub(super) fn turn(device: &AnyObject) -> Result<Turn, String> {
    Ok(lit(device)?.map_or(Turn::Upright, |screen| Turn::of(&screen)))
}

/// The screen that is lit, telling the [`Signal`] when it changes.
struct Display {
    descriptor: Object,
    id: Retained<NSUUID>,
    registered: bool,
}

impl Display {
    fn find(device: &AnyObject, signal: &Arc<Signal>) -> Result<Option<Self>, String> {
        let Some(descriptor) = lit(device)? else {
            return Ok(None);
        };
        let mut display = Self {
            descriptor,
            id: NSUUID::new(),
            registered: false,
        };
        display.register(signal)?;
        Ok(Some(display))
    }

    fn surface(&self) -> Option<Object> {
        surface(&self.descriptor)
    }

    fn register(&mut self, signal: &Arc<Signal>) -> Result<(), String> {
        let register = sel!(registerScreenCallbacksWithUUID:callbackQueue:frameCallback:surfacesChangedCallback:propertiesChangedCallback:);
        needs(&self.descriptor, register)?;
        needs(&self.descriptor, sel!(unregisterScreenCallbacksWithUUID:))?;
        let queue = background_queue();
        let changed = {
            let signal = Arc::clone(signal);
            RcBlock::with_encoding::<_, _, _, NoArguments>(move || signal.changed())
        };
        let surfaces = {
            let signal = Arc::clone(signal);
            RcBlock::with_encoding::<_, _, _, TwoObjects>(
                move |_: *mut AnyObject, _: *mut AnyObject| signal.changed(),
            )
        };
        // Such as which way up its app is.
        let properties = {
            let signal = Arc::clone(signal);
            RcBlock::with_encoding::<_, _, _, OneObject>(move |_: *mut AnyObject| signal.changed())
        };
        send!(&*self.descriptor, register,
            &*self.id => &NSUUID,
            queue => *mut AnyObject,
            &*changed => &Block<dyn Fn()>,
            &*surfaces => &Block<dyn Fn(*mut AnyObject, *mut AnyObject)>,
            &*properties => &Block<dyn Fn(*mut AnyObject)>; ());
        self.registered = true;
        Ok(())
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if self.registered {
            send!(&*self.descriptor, sel!(unregisterScreenCallbacksWithUUID:),
                &*self.id => &NSUUID; ());
        }
    }
}

struct Encoder {
    context: Object,
    color_space: *mut c_void,
}

impl Encoder {
    fn new() -> Result<Self, String> {
        let context = class(c"CIContext")?;
        // SAFETY: CoreImage's and CoreGraphics' documented calls and constants.
        unsafe {
            // Every frame is new, so there is nothing to keep.
            let options = NSDictionary::from_slices(
                &[kCIContextCacheIntermediates],
                &[&*NSNumber::new_bool(false)],
            );
            let context: Option<Object> = msg_send![context, contextWithOptions: &*options];
            Ok(Self {
                context: context.ok_or("CoreImage made no context")?,
                color_space: CGColorSpaceCreateWithName(kCGColorSpaceSRGB),
            })
        }
    }

    /// Send the picture on `surface`, upright and made to fit.
    fn send(&self, surface: &AnyObject, turn: Turn, show: Show, out: &Out) -> Result<(), String> {
        // SAFETY: `framebufferSurface` is an `IOSurface`.
        let (from_width, from_height) =
            unsafe { (IOSurfaceGetWidth(surface), IOSurfaceGetHeight(surface)) };
        let most = if turn.is_sideways() {
            (show.height, show.width)
        } else {
            (show.width, show.height)
        };
        let Some((width, height)) = fit((from_width, from_height), most) else {
            return Ok(());
        };
        let image = class(c"CIImage")?.as_ref();
        let image = send!(image, sel!(imageWithIOSurface:), surface => &AnyObject; *mut AnyObject);
        // SAFETY: CoreImage returns an image or null.
        let image = unsafe { image.as_ref() }.ok_or("CoreImage could not read the screen")?;
        #[allow(clippy::cast_precision_loss)] // A screen's sides are small numbers.
        let scale = Transform([
            f64::from(width) / from_width as f64,
            0.0,
            0.0,
            f64::from(height) / from_height as f64,
            0.0,
            0.0,
        ]);
        let image = send!(image, sel!(imageByApplyingTransform:highQualityDownsample:),
            scale => Transform, true => bool; *mut AnyObject);
        // SAFETY: as above.
        let image = unsafe { image.as_ref() }.ok_or("CoreImage could not scale the screen")?;
        let image = send!(image, sel!(imageByApplyingOrientation:),
            turn.exif() => i32; *mut AnyObject);
        let (width, height) = if turn.is_sideways() {
            (height, width)
        } else {
            (width, height)
        };
        let options = NSDictionary::from_slices(
            // SAFETY: a constant string of ImageIO.
            &[unsafe { kCGImageDestinationLossyCompressionQuality }],
            &[&*NSNumber::new_f64(f64::from(show.quality) / 100.0)],
        );
        let jpeg = send!(&*self.context, sel!(JPEGRepresentationOfImage:colorSpace:options:),
            image => *mut AnyObject,
            self.color_space => *mut c_void,
            &*options => &NSDictionary<NSString, NSNumber>; *mut NSData);
        // SAFETY: CoreImage returns data or null.
        let jpeg = unsafe { Retained::retain(jpeg) };
        let jpeg = jpeg.ok_or("CoreImage made no JPEG of the screen")?;
        out.send(
            wire::FRAME,
            &[&width.to_be_bytes(), &height.to_be_bytes(), &jpeg.to_vec()],
        );
        Ok(())
    }
}

/// `from` made to fit within `most`, never larger; none for an empty screen.
fn fit(from: (usize, usize), most: (u32, u32)) -> Option<(u32, u32)> {
    let side = |side: usize| u32::try_from(side).ok().filter(|&side| side > 0);
    let (width, height) = (side(from.0)?, side(from.1)?);
    let scale = (f64::from(most.0) / f64::from(width))
        .min(f64::from(most.1) / f64::from(height))
        .min(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Between 1 and `side`.
    let scaled = |side: u32| (f64::from(side) * scale).round().max(1.0) as u32;
    Some((scaled(width), scaled(height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_keeps_the_screens_shape_and_is_never_larger() {
        assert_eq!(fit((1206, 2622), (1000, 1000)), Some((460, 1000)));
        assert_eq!(fit((1206, 2622), (300, 1000)), Some((300, 652)));
        assert_eq!(fit((1206, 2622), (4096, 4096)), Some((1206, 2622)));
        assert_eq!(fit((1206, 2622), (1, 1)), Some((1, 1)));
        assert_eq!(fit((0, 0), (100, 100)), None);
    }
}
