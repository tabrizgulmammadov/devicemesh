use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSString,
};

/// `kInternetEventClass` and `kAEGetURL`: both are the four characters `GURL`.
const GURL: u32 = u32::from_be_bytes(*b"GURL");
/// `keyDirectObject`: the parameter that holds the link.
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

struct Ivars {
    on_link: Box<dyn Fn(String)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `LinkHandler` does not implement
    // `Drop`. Main thread only: AppKit sends both messages on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DeviceMeshLinkHandler"]
    #[ivars = Ivars]
    struct LinkHandler;

    impl LinkHandler {
        // SAFETY: the selector takes one object, the `NSNotification`, and returns nothing.
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn will_finish_launching(&self, _note: &NSNotification) {
            // Apple's place for Apple Event handlers: before the launch event is sent.
            self.register();
        }

        // SAFETY: the Apple Event Manager calls this selector with the event and the reply,
        // both `NSAppleEventDescriptor`, and expects no return value.
        #[unsafe(method(handleGetURLEvent:withReplyEvent:))]
        fn handle_get_url(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: `paramDescriptorForKeyword:` takes an `AEKeyword` (a `UInt32`) and returns
            // a descriptor or nil.
            let param: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
            if let Some(link) = param.and_then(|p| p.stringValue()) {
                (self.ivars().on_link)(link.to_string());
            }
        }
    }
);

impl LinkHandler {
    fn register(&self) {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        // SAFETY: the arguments are an object, a selector and two `FourCharCode`s (`UInt32`),
        // as `setEventHandler:andSelector:forEventClass:andEventID:` declares. The selector is a
        // method of this class with the signature that the manager calls. The manager does not
        // retain the handler; `install` keeps it alive until the process ends.
        unsafe {
            let () = msg_send![
                &*manager,
                setEventHandler: self,
                andSelector: sel!(handleGetURLEvent:withReplyEvent:),
                forEventClass: GURL,
                andEventID: GURL,
            ];
        }
    }
}

/// Send every `devicemesh-view://` link that macOS opens to `on_link`, on the main thread.
///
/// Call it at the start of `main`, on the main thread, before the event loop runs; it does
/// nothing on another thread. The handler is registered at once and again when AppKit posts
/// `NSApplicationWillFinishLaunchingNotification`, so a link that starts the app is not missed.
/// The handler lives until the process ends.
pub fn install(on_link: impl Fn(String) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let this = LinkHandler::alloc(mtm).set_ivars(Ivars {
        on_link: Box::new(on_link),
    });
    // SAFETY: `init` of NSObject on a newly allocated object whose ivars are set.
    let handler: Retained<LinkHandler> = unsafe { msg_send![super(this), init] };
    handler.register();
    let name = NSString::from_str("NSApplicationWillFinishLaunchingNotification");
    // SAFETY: the observer is a `LinkHandler`, and the selector is its method that takes one
    // `NSNotification`. No object: any sender. The center does not retain the observer, and it
    // is never removed, so the handler is kept alive below until the process ends.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &handler,
            sel!(applicationWillFinishLaunching:),
            Some(&name),
            None,
        );
    }
    std::mem::forget(handler);
}
