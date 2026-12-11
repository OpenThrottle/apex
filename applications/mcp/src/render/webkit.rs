//! The render check's renderer on macOS: `ot-mcp --render-visual` reads a [`Job`] on stdin, draws
//! each page in an off-screen `WKWebView` at the job's width, and writes a [`Shot`] per page on
//! stdout.
//!
//! Each page gets its own borderless window, never shown, in the page's appearance, so native
//! controls follow it as the page's forced `data-scheme` makes the tokens do. The web view has a
//! native `ot` message handler, as the SwiftUI app's has, so the host page's relay works unchanged;
//! [`REPORT_JS`] runs before anything else in every frame and reports what went wrong.

// AppKit and WebKit through objc2: every call is on the main thread, as each block says.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::io::Read;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::Context;
use base64::Engine;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBitmapImageFileType,
    NSBitmapImageRep, NSImage, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol,
    NSRunLoop, NSString,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKSnapshotConfiguration, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration,
};
use ot_app_core::sandbox::MAX_HEIGHT;

use super::{Collected, Job, Page, Shot};

/// Injected into every frame at document start (see the file's own comment).
pub(crate) const REPORT_JS: &str = include_str!("report.js");

/// The longest a page may take to load and settle before it is snapshotted as it is.
const SETTLE: Duration = Duration::from_secs(10);
/// The longest a snapshot may take.
const SNAPSHOT: Duration = Duration::from_secs(5);
/// How long the view gets to lay out again at the content's height before the snapshot.
const RELAYOUT: Duration = Duration::from_millis(250);
/// The view's height while the content loads, before it reports its own.
const START_HEIGHT: f64 = 600.0;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Messages` implements no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OTRenderCheckMessages"]
    #[ivars = RefCell<Vec<String>>]
    /// The native `ot` message handler: keeps every message the host page relays, as JSON text.
    struct Messages;

    unsafe impl NSObjectProtocol for Messages {}

    unsafe impl WKScriptMessageHandler for Messages {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: called on the main thread with a live message.
            let body = unsafe { message.body() };
            if let Some(text) = body.downcast_ref::<NSString>() {
                self.ivars().borrow_mut().push(text.to_string());
            }
        }
    }
);

impl Messages {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(Vec::new()));
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn collected(&self) -> Collected {
        Collected::from_messages(&self.ivars().borrow())
    }
}

/// `ot-mcp --render-visual`: render the job on stdin, answer on stdout.
pub(crate) fn main() -> anyhow::Result<()> {
    let mut input = Vec::new();
    std::io::stdin()
        .read_to_end(&mut input)
        .context("reading the job")?;
    let job: Job = serde_json::from_slice(&input).context("reading the job")?;
    let mtm = MainThreadMarker::new().context("the renderer must run on the main thread")?;
    // No Dock icon, no menu bar, never frontmost.
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let shots = job
        .pages
        .iter()
        .map(|page| render(mtm, job.width, page))
        .collect::<Vec<_>>();
    serde_json::to_writer(std::io::stdout().lock(), &shots).context("writing the answer")?;
    Ok(())
}

fn render(mtm: MainThreadMarker, width: u32, page: &Page) -> Shot {
    let width = f64::from(width.max(1));
    // Far off every screen; it is never ordered in either.
    let content = CGRect::new(
        CGPoint::new(-30_000.0, -30_000.0),
        CGSize::new(width, START_HEIGHT),
    );
    // SAFETY: a plain window on the main thread; it is kept, not released, when closed.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            content,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    // SAFETY: the appearance names are AppKit constants.
    let appearance = NSAppearance::appearanceNamed(unsafe {
        if page.scheme.is_dark() {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        }
    });
    window.setAppearance(appearance.as_deref());

    let messages = Messages::new(mtm);
    // SAFETY: WebKit objects made and used on the main thread; the handler outlives the view.
    let view = unsafe {
        let config = WKWebViewConfiguration::new(mtm);
        let controller = config.userContentController();
        controller.addScriptMessageHandler_name(
            ProtocolObject::from_ref(&*messages),
            &NSString::from_str("ot"),
        );
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(REPORT_JS),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
        );
        controller.addUserScript(&script);
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, START_HEIGHT));
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &config)
    };
    window.setContentView(Some(&view));
    // SAFETY: as above.
    unsafe { view.loadHTMLString_baseURL(&NSString::from_str(&page.html), None) };

    let settled = pump_until(SETTLE, || messages.collected().settled);
    let collected = messages.collected();
    let height = collected.height.unwrap_or(0);
    let mut shot = Shot {
        scheme: page.scheme,
        height: collected.height,
        png: None,
        blank: true,
        console_errors: collected.console_errors,
        blocked: collected.blocked,
        settled,
    };
    if height == 0 {
        window.close();
        return shot;
    }
    let shown = f64::from(height).min(MAX_HEIGHT);
    window.setContentSize(CGSize::new(width, shown));
    pump_until(RELAYOUT, || false);
    let image = snapshot(mtm, &view, width, shown, window.backingScaleFactor());
    if let Some((png, blank)) = image.as_deref().and_then(encode) {
        shot.png = Some(base64::engine::general_purpose::STANDARD.encode(png));
        shot.blank = blank;
    }
    window.close();
    shot
}

/// The view's top `width` × `height` points as an image one pixel per CSS pixel, whatever the
/// screen's scale. `None` when WebKit gave none in time.
fn snapshot(
    mtm: MainThreadMarker,
    view: &WKWebView,
    width: f64,
    height: f64,
    scale: f64,
) -> Option<Retained<NSImage>> {
    let result: Rc<RefCell<Option<Option<Retained<NSImage>>>>> = Rc::default();
    let sink = Rc::clone(&result);
    let done = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        // SAFETY: WebKit hands over a valid image or null.
        *sink.borrow_mut() = Some(unsafe { Retained::retain(image) });
    });
    // SAFETY: main-thread WebKit calls; the block lives until WebKit is done with it.
    unsafe {
        let config = WKSnapshotConfiguration::new(mtm);
        config.setRect(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width, height),
        ));
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        config.setSnapshotWidth(Some(&NSNumber::new_f64(width / scale)));
        config.setAfterScreenUpdates(true);
        view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
    }
    pump_until(SNAPSHOT, || result.borrow().is_some());
    result.borrow_mut().take().flatten()
}

/// `image` as PNG bytes, and whether every pixel is the same colour.
fn encode(image: &NSImage) -> Option<(Vec<u8>, bool)> {
    let tiff = image.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let blank = uniform(&rep);
    // SAFETY: an empty property dictionary is valid for every file type.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some((png.to_vec(), blank))
}

/// Every pixel of `rep` equals the first. `false` for a layout it cannot read.
fn uniform(rep: &NSBitmapImageRep) -> bool {
    let (Ok(wide), Ok(high), Ok(row), Ok(bits)) = (
        usize::try_from(rep.pixelsWide()),
        usize::try_from(rep.pixelsHigh()),
        usize::try_from(rep.bytesPerRow()),
        usize::try_from(rep.bitsPerPixel()),
    ) else {
        return false;
    };
    let pixel = bits / 8;
    let data = rep.bitmapData();
    if rep.isPlanar() || bits % 8 != 0 || pixel == 0 || wide == 0 || high == 0 || data.is_null() {
        return false;
    }
    if row < wide * pixel {
        return false;
    }
    // SAFETY: a meshed bitmap holds `bytesPerRow * pixelsHigh` bytes at `bitmapData`, alive as
    // long as `rep`.
    let bytes = unsafe { std::slice::from_raw_parts(data, row * high) };
    let Some(first) = bytes.get(..pixel) else {
        return false;
    };
    bytes
        .chunks_exact(row)
        .all(|line| line[..wide * pixel].chunks_exact(pixel).all(|p| p == first))
}

/// Runs the main run loop until `done` or `limit` passes; whether `done` came true.
fn pump_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let run_loop = NSRunLoop::currentRunLoop();
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: an AppKit constant.
        let ran = run_loop.runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
        if !ran {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
