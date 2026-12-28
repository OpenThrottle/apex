//! Calling private frameworks: loading them, and sending messages to classes with no headers.
//!
//! Every class, function and method is looked up before it is called, so an Xcode that dropped one gives
//! an error naming it.

#![allow(unsafe_code)] // Nothing here has a safe binding.

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::ptr;

use objc2::exception;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, NSObject, Sel};
use objc2::{ClassType as _, msg_send, sel};
use objc2_foundation::{NSArray, NSError, NSString};

pub(super) type Object = Retained<AnyObject>;

/// Send a message the compiler knows nothing about: the object, the selector, then each argument with
/// its type, and the type of the result. The caller vouches for the types.
macro_rules! send {
    ($object:expr, $selector:expr $(, $argument:expr => $type:ty)* ; $result:ty) => {{
        let call: unsafe extern "C-unwind" fn(
            *const objc2::runtime::AnyObject, objc2::runtime::Sel $(, $type)*
        ) -> $result = unsafe {
            std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C-unwind" fn())
        };
        unsafe { call(std::ptr::from_ref::<objc2::runtime::AnyObject>($object), $selector $(, $argument)*) }
    }};
}
pub(super) use send;

const CORE_SIMULATOR: &str =
    "/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator";

/// Load CoreSimulator, and SimulatorKit from the Xcode at `developer_dir`.
pub(super) fn load(developer_dir: &Path) -> Result<(), String> {
    open(Path::new(CORE_SIMULATOR))?;
    let places = [
        // Xcode 27, then the older ones.
        developer_dir.join("../SharedFrameworks/SimulatorKit.framework/SimulatorKit"),
        developer_dir.join("Library/PrivateFrameworks/SimulatorKit.framework/SimulatorKit"),
    ];
    let kit: Option<&PathBuf> = places.iter().find(|place| place.exists());
    open(kit.ok_or_else(|| missing("SimulatorKit"))?)
}

pub(super) fn open(library: &Path) -> Result<(), String> {
    let path = CString::new(library.display().to_string()).map_err(|err| err.to_string())?;
    // SAFETY: a valid path; loading one of Apple's frameworks runs its initialisers, as intended.
    if unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }.is_null() {
        // SAFETY: `dlerror` returns null or a string that is valid until the next `dl` call.
        let why = unsafe { text(libc::dlerror()) };
        return Err(format!("{} did not load: {why}", library.display()));
    }
    Ok(())
}

/// # Safety
/// `from` is null or a C string.
unsafe fn text(from: *const c_char) -> String {
    if from.is_null() {
        return "no reason given".to_owned();
    }
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(from) }
        .to_string_lossy()
        .into_owned()
}

/// Run a step that calls the frameworks. An Objective-C exception becomes its reason, and what the
/// step left to the autorelease pool is freed.
pub(super) fn guarded<T>(step: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let step = AssertUnwindSafe(step);
    // Not bound to the closure's fields: the whole wrapper has to move in.
    let run = move || autoreleasepool(|_| { step }.0());
    exception::catch(AssertUnwindSafe(run)).unwrap_or_else(|thrown| {
        Err(thrown.map_or_else(
            || "CoreSimulator threw nothing".to_owned(),
            |thrown| format!("CoreSimulator failed: {thrown}"),
        ))
    })
}

/// What to say when Apple's frameworks do not have `what`.
pub(super) fn missing(what: &str) -> String {
    format!("this Xcode's simulator frameworks are not supported: {what} is missing")
}

/// A C function of the frameworks that were loaded.
pub(super) fn function(name: &CStr) -> Result<ptr::NonNull<c_void>, String> {
    // SAFETY: looks a name up in what is loaded.
    ptr::NonNull::new(unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) })
        .ok_or_else(|| missing(&name.to_string_lossy()))
}

pub(super) fn class(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| missing(&name.to_string_lossy()))
}

/// Fail unless `object` answers `selector`. Asks the object, not its class: some stand in for one in
/// another process.
pub(super) fn needs(object: &AnyObject, selector: Sel) -> Result<(), String> {
    // SAFETY: every object here descends from NSObject or NSProxy, which both have this method.
    let answers: bool = unsafe { msg_send![object, respondsToSelector: selector] };
    if answers {
        Ok(())
    } else {
        Err(missing(&selector.name().to_string_lossy()))
    }
}

/// The object a method without arguments returns.
pub(super) fn get(object: &AnyObject, selector: Sel) -> Result<Option<Object>, String> {
    needs(object, selector)?;
    let result = send!(object, selector; *mut AnyObject);
    // SAFETY: a getter returns null or an object that lives at least until the pool drains.
    Ok(unsafe { Retained::retain(result) })
}

/// The simulator with this UDID.
pub(super) fn device(developer_dir: &Path, udid: &str) -> Result<Object, String> {
    let context = class(c"SimServiceContext")?;
    let context: &AnyObject = context.as_ref();
    let shared = sel!(sharedServiceContextForDeveloperDir:error:);
    needs(context, shared)?;
    let folder = NSString::from_str(&developer_dir.display().to_string());
    let context = checked(|error| {
        send!(context, shared,
            &*folder => &NSString, error => *mut *mut NSError; *mut AnyObject)
    })?;
    let set = sel!(defaultDeviceSetWithError:);
    needs(&context, set)?;
    let set = checked(|error| send!(&*context, set, error => *mut *mut NSError; *mut AnyObject))?;
    for device in list(get(&set, sel!(devices))?) {
        let Some(id) = get(&device, sel!(UDID))? else {
            continue;
        };
        // SAFETY: a UDID is an `NSUUID`.
        let id: Retained<NSString> = unsafe { msg_send![&*id, UUIDString] };
        if id.to_string().eq_ignore_ascii_case(udid) {
            return Ok(device);
        }
    }
    Err("there is no such simulator".to_owned())
}

/// The objects of an `NSArray`; none when it is something else.
pub(super) fn list(array: Option<Object>) -> Vec<Object> {
    let Some(array) = array else {
        return Vec::new();
    };
    // SAFETY: asks any object for its class.
    let is_array: bool = unsafe { msg_send![&*array, isKindOfClass: NSArray::<NSObject>::class()] };
    if !is_array {
        return Vec::new();
    }
    // SAFETY: just checked; its members are objects.
    let array: Retained<NSArray<AnyObject>> = unsafe { Retained::cast_unchecked(array) };
    array.to_vec()
}

/// Call something that returns an object or fills in an error.
pub(super) fn checked(
    call: impl FnOnce(*mut *mut NSError) -> *mut AnyObject,
) -> Result<Object, String> {
    let mut error: *mut NSError = ptr::null_mut();
    let result = call(&raw mut error);
    // SAFETY: the method's convention: an object or null, and then an error or null.
    match unsafe { Retained::retain(result) } {
        Some(object) => Ok(object),
        None => Err(unsafe { error.as_ref() }.map_or_else(
            || "CoreSimulator gave no reason".to_owned(),
            |error| error.localizedDescription().to_string(),
        )),
    }
}
