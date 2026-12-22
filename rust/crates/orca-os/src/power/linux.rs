use std::io;
use std::time::Duration;

use zbus::blocking::{Connection, Proxy, connection::Builder};
use zbus::zvariant::OwnedFd;

use super::{Assertion, PowerEvent, publish};

const TIMEOUT: Duration = Duration::from_secs(2);

fn login_manager(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
}

fn system_bus() -> zbus::Result<Connection> {
    Builder::system()?.method_timeout(TIMEOUT).build()
}

/// The screen-saver inhibit ends when its connection closes.
fn inhibit_screen_saver() -> zbus::Result<Connection> {
    let connection = Builder::session()?.method_timeout(TIMEOUT).build()?;
    connection.call_method(
        Some("org.freedesktop.ScreenSaver"),
        "/org/freedesktop/ScreenSaver",
        Some("org.freedesktop.ScreenSaver"),
        "Inhibit",
        &("Orca", "Agents are working"),
    )?;
    Ok(connection)
}

/// logind releases the lock when the descriptor closes.
pub(super) fn acquire(keep_screen_on: bool) -> io::Result<Assertion> {
    let lock: OwnedFd = system_bus()
        .and_then(|bus| {
            login_manager(&bus)?.call(
                "Inhibit",
                &(
                    "sleep:handle-lid-switch",
                    "Orca",
                    "Agents are working",
                    "block",
                ),
            )
        })
        .map_err(io::Error::other)?;
    let screen = keep_screen_on
        .then(inhibit_screen_saver)
        .and_then(|result| {
            result
                .inspect_err(|error| tracing::warn!(%error, "the screen may still turn off"))
                .ok()
        });
    Ok(Box::new((lock, screen)))
}

/// A thread blocked on logind's `PrepareForSleep` signal.
pub(super) fn watch() -> io::Result<()> {
    let bus = system_bus().map_err(io::Error::other)?;
    let signals = login_manager(&bus)
        .and_then(|manager| manager.receive_signal("PrepareForSleep"))
        .map_err(io::Error::other)?;
    std::thread::Builder::new()
        .name("orca-power".into())
        .spawn(move || {
            for message in signals {
                if let Ok(sleeping) = message.body().deserialize::<bool>() {
                    publish(if sleeping {
                        PowerEvent::Suspend
                    } else {
                        PowerEvent::Resume
                    });
                }
            }
        })?;
    Ok(())
}
