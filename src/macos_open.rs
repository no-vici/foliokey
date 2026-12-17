//! Handle Finder "Open with" / double-click file events on macOS.
//!
//! winit 0.30 only forwards drag-and-drop as `DroppedFile`; it does not
//! implement `application:openFiles:` on its `NSApplicationDelegate`. Moreover,
//! `eframe::run_native` only invokes `app_creator` after `applicationDidFinishLaunching:`,
//! which is too late for cold-start double-clicks from Finder.
//!
//! Registering a `kAEOpenDocuments` (`'odoc'`) handler on `NSAppleEventManager`
//! before `eframe::run_native` ensures macOS delivers both cold-start and
//! warm-start Finder open events.

#[cfg(target_os = "macos")]
mod imp {
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::OnceLock;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, NSObject};
    use objc2::{define_class, msg_send, sel, ClassType, MainThreadMarker};
    use objc2_foundation::NSString;

    static OPEN_TX: OnceLock<Sender<PathBuf>> = OnceLock::new();

    const K_CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
    const K_AE_OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
    const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "FoliokeyAppleEventHandler"]
        struct AppleEventHandler;

        impl AppleEventHandler {
            #[unsafe(method(handleOpenDocumentsEvent:withReplyEvent:))]
            unsafe fn handle_open_documents(
                &self,
                event: *mut AnyObject,
                _reply: *mut AnyObject,
            ) {
                if event.is_null() {
                    return;
                }
                let list: *mut AnyObject =
                    msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT];
                if list.is_null() {
                    return;
                }
                let count: isize = msg_send![list, numberOfItems];
                for i in 1..=count {
                    let item: *mut AnyObject = msg_send![list, descriptorAtIndex: i];
                    if item.is_null() {
                        continue;
                    }
                    let file_url: *mut AnyObject = msg_send![item, fileURLValue];
                    if file_url.is_null() {
                        continue;
                    }
                    let path_ns: *mut NSString = msg_send![file_url, path];
                    if path_ns.is_null() {
                        continue;
                    }
                    let path = PathBuf::from((*path_ns).to_string());
                    if path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
                    {
                        if let Some(tx) = OPEN_TX.get() {
                            let _ = tx.send(path);
                        }
                    }
                }
            }
        }
    );

    /// Install the `kAEOpenDocuments` handler on `NSAppleEventManager` and
    /// return the receiver that the app drains each frame.
    pub fn install() -> Receiver<PathBuf> {
        let (tx, rx) = mpsc::channel();
        let _ = OPEN_TX.set(tx);

        if MainThreadMarker::new().is_none() {
            log::warn!("macOS AppleEvent hook skipped: not on the main thread");
            return rx;
        }

        unsafe {
            let Some(mgr_cls) = AnyClass::get(c"NSAppleEventManager") else {
                log::warn!("NSAppleEventManager class not found");
                return rx;
            };
            let mgr: *mut AnyObject = msg_send![mgr_cls, sharedAppleEventManager];
            if mgr.is_null() {
                return rx;
            }
            let handler: Retained<AppleEventHandler> =
                msg_send![AppleEventHandler::class(), new];
            let handler_ptr = Retained::into_raw(handler);
            let _: () = msg_send![
                mgr,
                setEventHandler: handler_ptr,
                andSelector: sel!(handleOpenDocumentsEvent:withReplyEvent:),
                forEventClass: K_CORE_EVENT_CLASS,
                andEventID: K_AE_OPEN_DOCUMENTS
            ];
        }
        rx
    }
}

#[cfg(target_os = "macos")]
pub use imp::install;

#[cfg(not(target_os = "macos"))]
pub fn install() -> std::sync::mpsc::Receiver<std::path::PathBuf> {
    let (_tx, rx) = std::sync::mpsc::channel();
    rx
}
