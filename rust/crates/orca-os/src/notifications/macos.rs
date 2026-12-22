use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Message, Target};
use crate::desktop::DesktopPermit;

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "OrcaNotificationDelegate"]
    #[ivars = UnboundedSender<Target>]
    struct Delegate;

    // SAFETY: NSObjectProtocol adds no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signatures match the protocol.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let identifier = response.notification().request().identifier().to_string();
            if let Some(target) = Target::decode(&identifier) {
                let _ = self.ivars().send(target);
            }
            done.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);

pub struct Notifier {
    /// The center holds its delegate weakly.
    _delegate: Retained<Delegate>,
}

impl Notifier {
    /// `None` without an app bundle: the notification center raises an exception there.
    #[must_use]
    pub fn new(_: DesktopPermit) -> Option<(Self, UnboundedReceiver<Target>)> {
        NSBundle::mainBundle().bundleIdentifier()?;
        let (clicks, receiver) = unbounded_channel();
        let this = Delegate::alloc().set_ivars(clicks);
        // SAFETY: NSObject's init has this signature.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };
        UNUserNotificationCenter::currentNotificationCenter()
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some((
            Self {
                _delegate: delegate,
            },
            receiver,
        ))
    }

    /// Returns at once. The first call may show the system's permission prompt.
    pub fn deliver(&self, target: &Target, message: &Message) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&message.title));
        content.setBody(&NSString::from_str(&message.body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&target.encode()),
            &content,
            None,
        );
        // Adding before the user answers the prompt would lose the alert.
        let add = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            if granted.as_bool() {
                UNUserNotificationCenter::currentNotificationCenter()
                    .addNotificationRequest_withCompletionHandler(&request, None);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &add,
            );
    }

    /// Removes the alert for a target the user has since looked at.
    pub fn dismiss(&self, target: &Target) {
        let ids = NSArray::from_retained_slice(&[NSString::from_str(&target.encode())]);
        UNUserNotificationCenter::currentNotificationCenter()
            .removeDeliveredNotificationsWithIdentifiers(&ids);
    }
}
