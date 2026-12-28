//! The app in front and its accessibility tree, through the Mac's AccessibilityPlatformTranslation
//! framework: its translator asks for each attribute with a request, which the simulator answers.

#![allow(unsafe_code)] // Calls to classes with no headers.

use std::ffi::CStr;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use block2::{Block, ManualBlockEncoding, RcBlock};
use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{AnyThread as _, DefinedClass as _, define_class, msg_send, sel};
use objc2_foundation::NSString;

use super::frames::Device;
use super::objc::{self, Object, class, get, guarded, list, missing, needs, send};
use super::serve::Out;
use crate::controls::ios::{Node, Tree};
use crate::wire;

const FRAMEWORK: &str = "/System/Library/PrivateFrameworks/AccessibilityPlatformTranslation.framework/AccessibilityPlatformTranslation";
/// How long the reading of one tree may take. An app that hangs answers nothing.
const LIMIT: Duration = Duration::from_secs(12);
/// How long one of its answers may.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// Far more than anyone looks through, or than is sent on.
const MOST_NODES: usize = 1500;
const DEEPEST: usize = 200;

/// `CGRect`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

// SAFETY: laid out as `CGRect`, four doubles, and named as clang encodes it.
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct(
        "CGRect",
        &[
            Encoding::Struct("CGPoint", &[Encoding::Double, Encoding::Double]),
            Encoding::Struct("CGSize", &[Encoding::Double, Encoding::Double]),
        ],
    );
}

type Answer = dyn Fn(*mut AnyObject) -> *mut AnyObject;

/// The signature of a block that takes an object and returns one.
struct Ask;
// SAFETY: what clang writes for `id (^)(id)`.
unsafe impl ManualBlockEncoding for Ask {
    type Arguments = (*mut AnyObject,);
    type Return = *mut AnyObject;
    const ENCODING_CSTR: &'static CStr = c"@16@?0@8";
}
/// The signature of a block that takes an object.
struct Take;
// SAFETY: what clang writes for `void (^)(id)`.
unsafe impl ManualBlockEncoding for Take {
    type Arguments = (*mut AnyObject,);
    type Return = ();
    const ENCODING_CSTR: &'static CStr = c"v16@?0@8";
}

struct Bridge {
    /// Passes one of the translator's requests to the simulator.
    ask: RcBlock<Answer>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "OTSimulatorAccessibilityBridge"]
    #[ivars = Bridge]
    struct Delegate;

    /// `AXPTranslationTokenDelegateHelper`. The token says which device; there is one here.
    impl Delegate {
        #[unsafe(method(accessibilityTranslationDelegateBridgeCallbackWithToken:))]
        fn callback(&self, _token: *mut AnyObject) -> *mut Block<Answer> {
            // Lives as long as the delegate, which is for ever.
            RcBlock::as_ptr(&self.ivars().ask)
        }

        #[unsafe(method(accessibilityTranslationConvertPlatformFrameToSystem:withToken:))]
        fn convert(&self, frame: Rect, _token: *mut AnyObject) -> Rect {
            frame
        }

        #[unsafe(method(accessibilityTranslationRootParentWithToken:))]
        fn root_parent(&self, _token: *mut AnyObject) -> *mut AnyObject {
            std::ptr::null_mut()
        }
    }
);

/// Answer `app` and `tree` until the helper ends. On a thread of its own: an app may take seconds,
/// and input does not wait for it.
pub(super) fn run(device: &Device, asked: &Receiver<(String, String)>, out: &Out) {
    let mut reader = None;
    for (number, command) in asked {
        let said = guarded(|| {
            if reader.is_none() {
                reader = Some(Reader::new(&device.0)?);
            }
            let reader = reader.as_ref().ok_or("there is no reader")?;
            if command == "app" {
                return Ok(reader.front()?.1.to_string());
            }
            serde_json::to_string(&reader.tree()?).map_err(|err| err.to_string())
        });
        match said {
            Ok(said) => out.send(wire::DATA, &[number.as_bytes(), b" ", said.as_bytes()]),
            Err(why) => out.send(wire::ANSWER, &[number.as_bytes(), b" ", why.as_bytes()]),
        }
    }
}

struct Reader {
    translator: Object,
    token: Retained<NSString>,
    /// The translator does not keep it alive.
    _delegate: Retained<Delegate>,
}

impl Reader {
    fn new(device: &Object) -> Result<Self, String> {
        objc::open(Path::new(FRAMEWORK))?;
        let request = sel!(sendAccessibilityRequestAsync:completionQueue:completionHandler:);
        needs(device, request)?;
        let empty = class(c"AXPTranslatorResponse")?;
        needs(empty.as_ref(), sel!(emptyResponse))?;
        let device = device.clone();
        let ask = move |request_object: *mut AnyObject| -> *mut AnyObject {
            let (answer, answered) = mpsc::channel::<Option<Object>>();
            let done = RcBlock::with_encoding::<_, _, _, Take>(move |response: *mut AnyObject| {
                // SAFETY: null or an object, kept past the block.
                let _ = answer.send(unsafe { Retained::retain(response) });
            });
            send!(&*device, request,
                request_object => *mut AnyObject,
                super::frames::background_queue() => *mut AnyObject,
                &*done => &Block<dyn Fn(*mut AnyObject)>; ());
            let response = answered.recv_timeout(ANSWER_LIMIT).ok().flatten();
            match response {
                Some(response) => Retained::autorelease_return(response),
                None => send!(empty.as_ref(), sel!(emptyResponse); *mut AnyObject),
            }
        };
        let delegate = Delegate::alloc().set_ivars(Bridge {
            ask: RcBlock::with_encoding::<_, _, _, Ask>(ask),
        });
        // SAFETY: `init` of NSObject.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };

        let translator = class(c"AXPTranslator")?;
        let translator = get(translator.as_ref(), sel!(sharedInstance))?
            .ok_or_else(|| missing("AXPTranslator"))?;
        for selector in [
            sel!(setBridgeTokenDelegate:),
            sel!(setSupportsDelegateTokens:),
            sel!(frontmostApplicationWithDisplayId:bridgeDelegateToken:),
            sel!(macPlatformElementFromTranslation:),
        ] {
            needs(&translator, selector)?;
        }
        send!(&*translator, sel!(setBridgeTokenDelegate:), &*delegate => &Delegate; ());
        send!(&*translator, sel!(setSupportsDelegateTokens:), true => bool; ());
        Ok(Self {
            translator,
            token: NSString::from_str("openthrottle"),
            _delegate: delegate,
        })
    }

    /// The app in front, and its process.
    fn front(&self) -> Result<(Object, i32), String> {
        let front = send!(&*self.translator, sel!(frontmostApplicationWithDisplayId:bridgeDelegateToken:),
            0 => u32, &*self.token => &NSString; *mut AnyObject);
        // SAFETY: null or an object.
        let front = unsafe { Retained::retain(front) }
            .ok_or("the simulator did not say which app is in front")?;
        needs(&front, sel!(pid))?;
        let pid = send!(&*front, sel!(pid); i32);
        Ok((front, pid))
    }

    fn tree(&self) -> Result<Tree, String> {
        let until = Instant::now() + LIMIT;
        let (front, pid) = self.front()?;
        self.mark(&front)?;
        let root = send!(&*self.translator, sel!(macPlatformElementFromTranslation:),
            &*front => &AnyObject; *mut AnyObject);
        // SAFETY: null or an object.
        let root = unsafe { Retained::retain(root) }.ok_or("the app in front has no elements")?;
        for selector in [
            sel!(accessibilityFrame),
            sel!(accessibilityRole),
            sel!(accessibilityLabel),
            sel!(accessibilityValue),
            sel!(accessibilityChildren),
        ] {
            needs(&root, selector)?;
        }
        let mut nodes = Vec::new();
        self.walk(&root, 0, until, &mut nodes)?;
        let screen = nodes.first().map_or([0.0; 4], |node: &Node| node.frame);
        if screen[2] <= 0.0 || screen[3] <= 0.0 {
            return Err("the app in front has no size".to_owned());
        }
        Ok(Tree {
            pid,
            width: screen[2],
            height: screen[3],
            elements: nodes,
        })
    }

    /// An element is asked about under the token its translation carries.
    fn mark(&self, translation: &AnyObject) -> Result<(), String> {
        needs(translation, sel!(setBridgeDelegateToken:))?;
        send!(translation, sel!(setBridgeDelegateToken:), &*self.token => &NSString; ());
        Ok(())
    }

    fn walk(
        &self,
        element: &AnyObject,
        depth: usize,
        until: Instant,
        nodes: &mut Vec<Node>,
    ) -> Result<(), String> {
        if nodes.len() >= MOST_NODES || depth > DEEPEST {
            return Ok(());
        }
        if Instant::now() > until {
            return Err("the app in front takes too long to answer".to_owned());
        }
        if let Some(translation) = get(element, sel!(translation))? {
            self.mark(&translation)?;
        }
        // SAFETY: `NSAccessibilityElement`'s getter, whose result is a `CGRect`.
        let frame: Rect = unsafe { msg_send![element, accessibilityFrame] };
        let words = |selector| -> Result<String, String> {
            Ok(get(element, selector)?.map_or_else(String::new, |object| text(&object)))
        };
        let label = words(sel!(accessibilityLabel))?;
        nodes.push(Node {
            depth,
            role: words(sel!(accessibilityRole))?,
            label: if label.trim().is_empty() {
                words(sel!(accessibilityValue))?
            } else {
                label
            },
            frame: [frame.x, frame.y, frame.width, frame.height],
        });
        for child in list(get(element, sel!(accessibilityChildren))?) {
            self.walk(&child, depth + 1, until, nodes)?;
        }
        Ok(())
    }
}

/// An object in words: a string as it is, an attributed one without its attributes.
fn text(object: &AnyObject) -> String {
    // SAFETY: both ask any object.
    let object: Retained<NSString> = unsafe {
        let attributed: bool = msg_send![object, respondsToSelector: sel!(string)];
        if attributed {
            msg_send![object, string]
        } else {
            msg_send![object, description]
        }
    };
    object.to_string()
}
