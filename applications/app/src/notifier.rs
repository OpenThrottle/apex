//! Desktop notifications (plan 01a2a1c2): what `Effect::Notify` shows.
//!
//! `app-core` decides what notifies (settled automation runs today; update and host-health
//! notices later) and hands a [`Notification`] to the [`Notifier`] this module makes. macOS posts
//! through `UNUserNotificationCenter` (permission is asked on first use), Linux through the
//! freedesktop notification spec and Windows through toasts (`tauri-winrt-notification`).
//!
//! Clicking a notification brings the window forward and opens its target through the same router
//! as an `openthrottle://chat/<id>` link ([`ot_ui::open_opened_links`]).
#![allow(unsafe_code)] // objc2: the delegate's `init` and its `Send`/`Sync` claim.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ot_ui::Notifier;

/// The notifier for this platform, or `None` where there is none (the driver then logs).
pub(crate) fn notifier() -> Option<Arc<dyn Notifier>> {
    platform::notifier()
}

/// The id prefix of an update notification; a click opens Settings › Updates.
const UPDATE_PREFIX: &str = "update-";

/// The id prefix of a low-disk notice; a click opens Settings › Storage.
const DISK_PREFIX: &str = "host-disk-";
/// The id prefix of every host notice; a click brings the window, with its toast, forward.
const HOST_PREFIX: &str = "host-";

/// How many windows have the focus, kept by each window's events.
static FOCUSED: AtomicUsize = AtomicUsize::new(0);

/// A window gained (`true`) or lost the focus.
pub(crate) fn window_focused(focused: bool) {
    let _ = FOCUSED.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        Some(if focused {
            count + 1
        } else {
            count.saturating_sub(1)
        })
    });
}

fn any_focused() -> bool {
    FOCUSED.load(Ordering::Relaxed) > 0
}

/// Bring the window forward for a click on a host notice.
fn open_host_notice(id: &str) {
    ot_ui::come_forward();
    if id.starts_with(DISK_PREFIX) {
        ot_ui::send_intent(ot_ui::Intent::OpenSettingsPage {
            page: ot_ui::SettingsPage::Storage,
        });
    }
}

/// Bring the window forward on Settings › Updates.
fn open_updates() {
    ot_ui::come_forward();
    ot_ui::send_intent(ot_ui::Intent::OpenSettingsPage {
        page: ot_ui::SettingsPage::Updates,
    });
}

/// The link a click on a notification for `chat_id` opens.
fn chat_link(chat_id: &str) -> String {
    format!("openthrottle://chat/{chat_id}")
}

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::{Arc, OnceLock};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, define_class, msg_send};
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use ot_ui::{Notification, Notifier};

    /// Separates the run's id from its chat id in a request identifier, so a click knows its
    /// thread without a side table (a notification outlives the process that posted it).
    const SEPARATOR: char = '#';

    define_class!(
        /// Shows banners while the app is in front and routes a click.
        #[unsafe(super(NSObject))]
        #[name = "OTNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                completion.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                completion: &block2::DynBlock<dyn Fn()>,
            ) {
                let identifier = response.notification().request().identifier().to_string();
                if identifier.starts_with(super::UPDATE_PREFIX) {
                    super::open_updates();
                } else if identifier.starts_with(super::HOST_PREFIX) {
                    super::open_host_notice(&identifier);
                } else if let Some((_, chat_id)) = identifier.split_once(SEPARATOR) {
                    crate::windows::show_last_used();
                    ot_ui::open_opened_links([super::chat_link(chat_id)]);
                }
                completion.call(());
            }
        }
    );

    /// A `Retained` Objective-C object the delegate lives in; `UNUserNotificationCenter` holds
    /// its delegate weakly.
    struct Holder(#[allow(dead_code)] Retained<Delegate>);
    // SAFETY: the delegate has no state and its methods only read their arguments.
    unsafe impl Send for Holder {}
    unsafe impl Sync for Holder {}

    static DELEGATE: OnceLock<Holder> = OnceLock::new();

    struct Center;

    pub(super) fn notifier() -> Option<Arc<dyn Notifier>> {
        // `UNUserNotificationCenter` aborts without a bundle (a bare `cargo run`): the driver logs there.
        NSBundle::mainBundle().bundleIdentifier()?;
        Some(Arc::new(Center))
    }

    /// The center, with this app's delegate installed first (once): a click that launched the app
    /// is delivered when the delegate is set.
    fn center() -> Retained<UNUserNotificationCenter> {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        DELEGATE.get_or_init(|| {
            let delegate = Delegate::new();
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            Holder(delegate)
        });
        center
    }

    impl Notifier for Center {
        fn notify(&self, notification: Notification) {
            let center = center();
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&notification.title));
            content.setBody(&NSString::from_str(&notification.body));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let identifier = match &notification.chat_id {
                Some(chat_id) => format!("{}{SEPARATOR}{chat_id}", notification.id),
                None => notification.id.clone(),
            };
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                &NSString::from_str(&identifier),
                &content,
                None,
            );
            // Asks the first time (and returns at once after); a refusal drops the post.
            ask(&center);
            let done = RcBlock::new(|error: *mut NSError| {
                if !error.is_null() {
                    eprintln!("ot-app: a notification was not posted");
                }
            });
            center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
        }

        fn prepare(&self) {
            ask(&center());
        }

        fn app_is_focused(&self) -> bool {
            super::any_focused()
        }
    }

    fn ask(center: &UNUserNotificationCenter) {
        let done = RcBlock::new(|granted: objc2::runtime::Bool, _error: *mut NSError| {
            if !granted.as_bool() {
                eprintln!("ot-app: notifications are not allowed for this app");
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
    }

    impl Delegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: `init` of an `NSObject` subclass with no ivars.
            unsafe { msg_send![super(this), init] }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::sync::Arc;

    use ot_ui::{Notification, Notifier};

    struct Desktop;

    pub(super) fn notifier() -> Option<Arc<dyn Notifier>> {
        Some(Arc::new(Desktop))
    }

    impl Notifier for Desktop {
        fn notify(&self, notification: Notification) {
            // A notification can block on the session bus: never on the driver's thread.
            std::thread::spawn(move || show(&notification));
        }

        fn prepare(&self) {}

        fn app_is_focused(&self) -> bool {
            super::any_focused()
        }
    }

    fn show(notification: &Notification) {
        let mut toast = notify_rust::Notification::new();
        toast
            .appname("OpenThrottle")
            .summary(&notification.title)
            .body(&notification.body);
        {
            toast.action("default", "Open");
            match toast.show() {
                Ok(handle) => {
                    let Some(chat_id) = notification.chat_id.clone() else {
                        if notification.id.starts_with(super::HOST_PREFIX) {
                            handle.wait_for_action(|action| {
                                if action == "default" {
                                    super::open_host_notice(&notification.id);
                                }
                            });
                        }
                        if notification.id.starts_with(super::UPDATE_PREFIX) {
                            handle.wait_for_action(|action| {
                                if action == "default" {
                                    super::open_updates();
                                }
                            });
                        }
                        return;
                    };
                    // Blocks until the notification is clicked or closed.
                    handle.wait_for_action(|action| {
                        if action == "default" {
                            ot_ui::come_forward();
                            ot_ui::open_opened_links([super::chat_link(&chat_id)]);
                        }
                    });
                }
                Err(error) => eprintln!("ot-app: notification failed: {error}"),
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::sync::Arc;

    use ot_platform::windows::app::{TOAST_ID, is_registered};
    use ot_ui::{Notification, Notifier};
    use tauri_winrt_notification::Toast;

    struct Toasts;

    pub(super) fn notifier() -> Option<Arc<dyn Notifier>> {
        Some(Arc::new(Toasts))
    }

    impl Notifier for Toasts {
        fn notify(&self, notification: Notification) {
            // Showing one waits for the system: never on the driver's thread.
            std::thread::spawn(move || show(notification));
        }

        fn prepare(&self) {}

        fn app_is_focused(&self) -> bool {
            super::any_focused()
        }
    }

    fn show(notification: Notification) {
        // Windows shows only a sender it knows. A build run from a checkout is not one (`links`), and
        // its notifications are then PowerShell's.
        let sender = if is_registered() {
            TOAST_ID
        } else {
            Toast::POWERSHELL_APP_ID
        };
        let shown = Toast::new(sender)
            .title(&notification.title)
            .text1(&notification.body)
            .on_activated(move |_| {
                clicked(&notification.id, notification.chat_id.as_deref());
                Ok(())
            })
            .show();
        if let Err(error) = shown {
            eprintln!("ot-app: notification failed: {error}");
        }
    }

    fn clicked(id: &str, chat_id: Option<&str>) {
        if let Some(chat_id) = chat_id {
            ot_ui::come_forward();
            ot_ui::open_opened_links([super::chat_link(chat_id)]);
        } else if id.starts_with(super::UPDATE_PREFIX) {
            super::open_updates();
        } else if id.starts_with(super::HOST_PREFIX) {
            super::open_host_notice(id);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod platform {
    use std::sync::Arc;

    use ot_ui::Notifier;

    pub(super) fn notifier() -> Option<Arc<dyn Notifier>> {
        None
    }
}
