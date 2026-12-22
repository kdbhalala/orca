use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::blocking::{Connection, Proxy, connection::Builder};
use zbus::zvariant::Value;

use super::{MAX_RECENT_KEYS, Message, Target, escape_markup};
use crate::desktop::DesktopPermit;

/// Server ids of the alerts on screen, oldest first.
type Shown = Arc<Mutex<Vec<(u32, Target)>>>;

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
            .spawn(move || {
                if let Err(error) = serve(&inbox, clicks) {
                    tracing::warn!(%error, "desktop notifications are unavailable");
                }
            })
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

fn server(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
}

fn serve(inbox: &Receiver<Command>, clicks: UnboundedSender<Target>) -> zbus::Result<()> {
    let connection = Builder::session()?
        .method_timeout(Duration::from_secs(2))
        .build()?;
    let proxy = server(&connection)?;
    let shown = Shown::default();
    listen(&proxy, clicks, Arc::clone(&shown))?;
    // Escape unless the server says it has no markup: a failed query must not pass markup through.
    let markup = !proxy
        .call::<_, _, Vec<String>>("GetCapabilities", &())
        .is_ok_and(|all| all.iter().all(|one| one != "body-markup"));
    for command in inbox {
        let lock = || shown.lock().unwrap_or_else(PoisonError::into_inner);
        let id_of = |target: &Target| {
            lock()
                .iter()
                .find_map(|(id, seen)| (seen == target).then_some(*id))
        };
        match command {
            Command::Show(target, message) => {
                let body = if markup {
                    escape_markup(&message.body)
                } else {
                    message.body
                };
                let sent = proxy.call::<_, _, u32>(
                    "Notify",
                    &(
                        "Orca",
                        id_of(&target).unwrap_or(0),
                        "",
                        message.title.as_str(),
                        body.as_str(),
                        ["default", "Open"].as_slice(),
                        HashMap::<&str, Value>::new(),
                        -1_i32,
                    ),
                );
                match sent {
                    Ok(id) => {
                        let mut shown = lock();
                        shown.retain(|(_, seen)| *seen != target);
                        if shown.len() == MAX_RECENT_KEYS {
                            shown.remove(0);
                        }
                        shown.push((id, target));
                    }
                    Err(error) => tracing::warn!(%error, "notification was not shown"),
                }
            }
            Command::Dismiss(target) => {
                if let Some(id) = id_of(&target) {
                    let _ = proxy.call_method("CloseNotification", &(id));
                }
            }
        }
    }
    Ok(())
}

fn listen(proxy: &Proxy<'_>, clicks: UnboundedSender<Target>, shown: Shown) -> zbus::Result<()> {
    let signals = proxy.receive_signal("ActionInvoked")?;
    let spawned = std::thread::Builder::new()
        .name("orca-notify-click".into())
        .spawn(move || {
            for signal in signals {
                let Ok((id, _action)) = signal.body().deserialize::<(u32, String)>() else {
                    continue;
                };
                let shown = shown.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((_, target)) = shown.iter().find(|(seen, _)| *seen == id) {
                    let _ = clicks.send(target.clone());
                }
            }
        });
    spawned.map(drop).map_err(zbus::Error::from)
}
