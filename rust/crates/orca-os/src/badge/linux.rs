//! `com.canonical.Unity.LauncherEntry` (Ubuntu Dock, dash-to-dock, Plasma). Docks drop the badge
//! when the emitting connection closes, so one connection lives as long as the app.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use zbus::{
    blocking::{Connection, fdo::DBusProxy},
    zvariant::Value,
};

/// electron-builder's desktop entry name.
const APP_URI: &str = "application://orca-ide.desktop";
const PATH: &str = "/com/canonical/unity/launcherentry/orca_ide";
const DOCK: &str = "com.canonical.Unity";

pub(super) struct Badge {
    connection: Option<Connection>,
    count: Arc<AtomicU32>,
}

impl Badge {
    pub(super) fn new() -> Self {
        let count = Arc::new(AtomicU32::new(0));
        let connection = Connection::session()
            .inspect_err(|error| tracing::warn!("No session bus for the launcher badge: {error}"))
            .ok();
        if let Some(connection) = connection.clone() {
            let count = count.clone();
            // A dock that restarts missed every earlier signal.
            let watch = move || -> zbus::Result<()> {
                let bus = DBusProxy::new(&connection)?;
                for change in bus.receive_name_owner_changed_with_args(&[(0, DOCK)])? {
                    let current = count.load(Ordering::Relaxed);
                    if change.args()?.new_owner().is_some() && current > 0 {
                        publish(&connection, current)?;
                    }
                }
                Ok(())
            };
            let _ = std::thread::Builder::new()
                .name("orca-badge".into())
                .spawn(move || {
                    if let Err(error) = watch() {
                        tracing::warn!("Launcher badge watch ended: {error}");
                    }
                });
        }
        Self { connection, count }
    }

    pub(super) fn apply(&mut self, count: u32, _window: Option<isize>) -> bool {
        self.count.store(count, Ordering::Relaxed);
        if let Some(connection) = &self.connection
            && let Err(error) = publish(connection, count)
        {
            tracing::warn!("Failed to publish the launcher badge: {error}");
            return false;
        }
        true
    }
}

fn publish(connection: &Connection, count: u32) -> zbus::Result<()> {
    let properties = HashMap::from([
        ("count", Value::from(i64::from(count))),
        ("count-visible", Value::from(count > 0)),
    ]);
    connection.emit_signal(
        None::<()>,
        PATH,
        "com.canonical.Unity.LauncherEntry",
        "Update",
        &(APP_URI, properties),
    )
}
