//! Handle Finder "Open with" / double-click file events on macOS.
//!
//! winit 0.30 only forwards drag-and-drop as `DroppedFile`; it does not
//! implement `application:openFiles:` on its `NSApplicationDelegate`. We add
//! that selector to the existing delegate instead of replacing it, so winit's
//! own event handling stays untouched. Paths are queued and drained by the
//! app on the next frame.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::CStr;
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::OnceLock;

    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{msg_send, sel, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSArray, NSString};

    static OPEN_TX: OnceLock<Sender<PathBuf>> = OnceLock::new();

    /// Signature: `void application:(NSApplication *)app openFiles:(NSArray<NSString *> *)files`
    unsafe extern "C-unwind" fn handle_open_files(
        _this: *mut AnyObject,
        _cmd: Sel,
        app: *mut AnyObject,
        filenames: *mut AnyObject,
    ) {
        if !filenames.is_null() {
            let array: &NSArray<NSString> = &*(filenames as *const NSArray<NSString>);
            for i in 0..array.count() {
                let path = PathBuf::from(array.objectAtIndex(i).to_string());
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
        // NSApplicationDelegateReplySuccess = 0
        let _: () = msg_send![app, replyToOpenOrPrint: 0isize];
    }

    /// Install `application:openFiles:` on the delegate created by winit and
    /// return the receiver that the app drains each frame.
    pub fn install() -> Receiver<PathBuf> {
        let (tx, rx) = mpsc::channel();
        let _ = OPEN_TX.set(tx);

        let Some(mtm) = MainThreadMarker::new() else {
            log::warn!("macOS openFiles hook skipped: not on the main thread");
            return rx;
        };

        unsafe {
            let app = NSApplication::sharedApplication(mtm);
            let delegate: *mut AnyObject = msg_send![&*app, delegate];
            if delegate.is_null() {
                log::warn!("macOS openFiles hook skipped: NSApplication has no delegate yet");
                return rx;
            }
            let cls: &AnyClass = (*delegate).class();
            let selector = sel!(application:openFiles:);
            let types = CStr::from_bytes_with_nul_unchecked(b"v@:@@\0");
            let imp: Imp = std::mem::transmute(
                handle_open_files
                    as unsafe extern "C-unwind" fn(
                        *mut AnyObject,
                        Sel,
                        *mut AnyObject,
                        *mut AnyObject,
                    ),
            );
            let added = class_addMethod(
                cls as *const AnyClass as *mut AnyClass,
                selector,
                imp,
                types.as_ptr(),
            );
            if !added.as_bool() {
                log::debug!("application:openFiles: already implemented by the delegate");
            }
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
