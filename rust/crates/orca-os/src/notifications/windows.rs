use std::sync::mpsc::{Receiver, Sender, channel};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::{HSTRING, IInspectable};

use super::{MAX_RECENT_KEYS, Message, Target, toast_xml};
use crate::desktop::DesktopPermit;

/// The id the installer registers on the Start menu shortcut.
const APP_ID: &str = "com.stablyai.orca";

enum Command {
    Show(Target, Message),
    Dismiss(Target),
}

pub struct Notifier {
    commands: Sender<Command>,
}

impl Notifier {
    #[must_use]
    pub fn new(_: DesktopPermit) -> Option<(Self, UnboundedReceiver<Target>)> {
        let (commands, inbox) = channel();
        let (clicks, receiver) = unbounded_channel();
        std::thread::Builder::new()
            .name("orca-notify".into())
            .spawn(move || serve(&inbox, &clicks))
            .ok()?;
        Some((Self { commands }, receiver))
    }

    /// Returns at once.
    pub fn deliver(&self, target: &Target, message: &Message) {
        let _ = self
            .commands
            .send(Command::Show(target.clone(), message.clone()));
    }

    pub fn dismiss(&self, target: &Target) {
        let _ = self.commands.send(Command::Dismiss(target.clone()));
    }
}

fn show(
    target: &Target,
    message: &Message,
    clicks: UnboundedSender<Target>,
) -> windows::core::Result<ToastNotification> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(toast_xml(message)))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    let clicked = target.clone();
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            let _ = clicks.send(clicked.clone());
            Ok(())
        },
    ))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)?;
    Ok(toast)
}

fn serve(inbox: &Receiver<Command>, clicks: &UnboundedSender<Target>) {
    // Held so their click handlers stay alive, oldest first.
    let mut shown: Vec<(Target, ToastNotification)> = Vec::new();
    for command in inbox {
        let (Command::Show(target, _) | Command::Dismiss(target)) = &command;
        let replaced = shown.iter().position(|(seen, _)| seen == target);
        if let Some((_, toast)) = replaced.map(|at| shown.remove(at))
            && let Ok(notifier) =
                ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
        {
            let _ = notifier.Hide(&toast);
        }
        if let Command::Show(target, message) = command {
            match show(&target, &message, clicks.clone()) {
                Ok(toast) => {
                    if shown.len() == MAX_RECENT_KEYS {
                        shown.remove(0);
                    }
                    shown.push((target, toast));
                }
                Err(error) => tracing::warn!(%error, "notification was not shown"),
            }
        }
    }
}
