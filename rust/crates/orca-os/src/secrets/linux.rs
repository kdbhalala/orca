use super::{Error, Secret, SecretSession, SecretStore, random_password};
use secret_service::{EncryptionType, blocking::SecretService};
use std::{collections::HashMap, sync::Arc};

impl SecretSession {
    pub async fn linux(&self, development: bool, selected: Option<String>) -> Arc<SecretStore> {
        self.get(move || {
            let app = if development { "Orca Dev" } else { "Orca" };
            let env = |name| {
                std::env::var(name)
                    .unwrap_or_default()
                    .trim()
                    .to_lowercase()
            };
            if matches!(
                env("DBUS_SESSION_BUS_ADDRESS").as_str(),
                "" | "disabled:" | "none:" | "autolaunch:"
            ) {
                return Err(Error::Unavailable);
            }
            let desktop = env("XDG_CURRENT_DESKTOP");
            let session = env("DESKTOP_SESSION");
            let tokens = desktop.split(':').chain([session.as_str()]);
            let version = env("KDE_SESSION_VERSION");
            let kde = !version.is_empty()
                || !env("KDE_FULL_SESSION").is_empty()
                || tokens.clone().any(|s| {
                    matches!(
                        s.trim(),
                        "kde" | "kde4" | "kde5" | "kde6" | "plasma" | "kde-plasma"
                    )
                });
            let known = !env("GNOME_DESKTOP_SESSION_ID").is_empty()
                || tokens.clone().any(|s| {
                    matches!(
                        s.trim(),
                        "cinnamon"
                            | "deepin"
                            | "gnome"
                            | "lxqt"
                            | "mate"
                            | "pantheon"
                            | "ukui"
                            | "unity"
                            | "x-cinnamon"
                            | "xfce"
                            | "xubuntu"
                    )
                });
            let password = match selected.as_deref() {
                Some("basic") => return Ok(SecretStore::linux_basic()),
                Some("kwallet6") => wallet(app, "6"),
                Some("kwallet5") => wallet(app, "5"),
                Some("kwallet") => wallet(app, ""),
                Some("gnome-libsecret") => service(app, true),
                None if kde => wallet(
                    app,
                    if version == "6" || tokens.clone().any(|s| s == "kde6") {
                        "6"
                    } else if version == "4" {
                        ""
                    } else {
                        "5"
                    },
                ),
                None => service(app, known),
                _ => None,
            }
            .ok_or(Error::Unavailable)?;
            SecretStore::linux(&password)
        })
        .await
    }
}

fn service(app: &str, allow_unlock: bool) -> Option<Secret> {
    let service = SecretService::connect(EncryptionType::Dh).ok()?;
    let collection = service.get_default_collection().ok()?;
    if !allow_unlock && collection.is_locked().ok()? {
        return None;
    }
    let attrs = HashMap::from([
        ("application", app),
        ("xdg:schema", "chrome_libsecret_os_crypt_password_v2"),
    ]);
    let found = service
        .search_items(HashMap::from([("application", app)]))
        .ok()?;
    if let Some(item) = found.unlocked.first() {
        return Some(Secret::new(item.get_secret().ok()?));
    }
    if let Some(item) = found.locked.first() {
        if !allow_unlock {
            return None;
        }
        item.unlock().ok()?;
        return Some(Secret::new(item.get_secret().ok()?));
    }
    if collection.is_locked().ok()? {
        if !allow_unlock {
            return None;
        }
        collection.unlock().ok()?;
    }
    let password = random_password().ok()?;
    collection
        .create_item(
            "Chromium Safe Storage",
            attrs,
            password.expose(),
            false,
            "text/plain",
        )
        .ok()?;
    Some(password)
}

fn wallet(app: &str, version: &str) -> Option<Secret> {
    use zbus::blocking::{Connection, Proxy};
    let bus = Connection::session().ok()?;
    let proxy = Proxy::new(
        &bus,
        format!("org.kde.kwalletd{version}"),
        format!("/modules/kwalletd{version}"),
        "org.kde.KWallet",
    )
    .ok()?;
    let name: String = proxy.call("networkWallet", &()).ok()?;
    let handle: i32 = proxy.call("open", &(name, 0i64, app)).ok()?;
    if handle < 0 {
        return None;
    }
    let folder = "Chromium Keys";
    let entry = "Chromium Safe Storage";
    let result = (|| {
        if !proxy
            .call::<_, _, bool>("hasFolder", &(handle, folder, app))
            .ok()?
            && !proxy
                .call::<_, _, bool>("createFolder", &(handle, folder, app))
                .ok()?
        {
            return None;
        }
        if proxy
            .call::<_, _, bool>("hasEntry", &(handle, folder, entry, app))
            .ok()?
        {
            let password: String = proxy
                .call("readPassword", &(handle, folder, entry, app))
                .ok()?;
            return Some(Secret::new(password.into_bytes()));
        }
        let password = random_password().ok()?;
        let value = std::str::from_utf8(password.expose()).ok()?;
        let status: i32 = proxy
            .call("writePassword", &(handle, folder, entry, value, app))
            .ok()?;
        (status == 0).then_some(password)
    })();
    let _ = proxy.call::<_, _, i32>("close", &(handle, false, app));
    result
}
