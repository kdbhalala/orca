use super::*;
use orca_os::{desktop::DesktopPermit, macos_permissions};
use orca_rpc::local_client::Client;
use orca_ui::primitives::{Button, ButtonSize, ButtonVariant};

#[derive(Default)]
pub(super) struct State {
    label: String,
    task: Option<Task<()>>,
    result: Option<Vec<(String, String)>>,
}
impl Page {
    pub(super) fn integrations(&self) -> bool {
        if self.search.trim().is_empty() {
            SECTIONS[self.section].title.1 == "Integrations"
        } else {
            // Shorter text would hide other results and start the checks while typing.
            let search = self.search.trim().to_lowercase();
            search.len() >= 5 && "integrations".starts_with(&search)
        }
    }
}
fn terminal_access() -> Option<String> {
    let root = crate::catalog::catalog_root().ok()?;
    let client = Client::discover(&root).ok()?;
    let status = crate::catalog::runtime()
        .ok()?
        .block_on(client.call("fullDiskAccessStatus", json!({})))
        .ok()?;
    status.as_str().map(String::from)
}
fn host_label(target: Option<&crate::data_source::WorkspaceRecord>) -> String {
    use crate::data_source::HostKind;
    match target {
        Some(ws) if ws.host_kind == HostKind::Ssh => orca_core::HostId::parse(&ws.host_id)
            .ok()
            .and_then(|id| id.ssh_target_id())
            .map(|alias| format!("SSH · {alias}"))
            .unwrap_or_else(|| "Unknown SSH host".into()),
        Some(ws) if ws.host_kind == HostKind::Wsl => format!(
            "WSL · {}",
            ws.host_id.strip_prefix("wsl:").unwrap_or(&ws.host_id)
        ),
        _ => if cfg!(target_os = "macos") {
            "This Mac"
        } else {
            "This computer"
        }
        .into(),
    }
}
fn snapshot(
    refresh: bool,
    target: Option<crate::data_source::WorkspaceRecord>,
) -> Result<Value, &'static str> {
    use crate::data_source::HostKind;
    if let Some(ws) = target {
        match ws.host_kind {
            HostKind::Ssh => {
                let alias = orca_core::HostId::parse(&ws.host_id)
                    .ok()
                    .and_then(|id| id.ssh_target_id())
                    .ok_or("Unknown SSH host.")?;
                return crate::catalog::runtime()
                    .map_err(|_| "Cannot start the SSH check.")?
                    .block_on(async {
                        let client = tokio::time::timeout(
                            Duration::from_secs(15),
                            crate::remote::editor_client(&alias),
                        )
                        .await
                        .map_err(|_| "SSH connection timed out.")?
                        .map_err(|e| {
                            if e == "Unknown SSH alias" {
                                "Unknown SSH host."
                            } else {
                                "Cannot connect to the SSH host."
                            }
                        })?;
                        orca_health::remote::ssh(&client).await
                    });
            }
            HostKind::Wsl => {
                return orca_health::remote::wsl(
                    ws.host_id
                        .strip_prefix("wsl:")
                        .ok_or("Unknown WSL distribution.")?,
                )
                .ok_or("Cannot check tools in this WSL distribution.");
            }
            HostKind::Local => {}
        }
    }
    let mut host =
        orca_health::Host::local().map_err(|_| "Cannot create a temporary directory.")?;
    if refresh {
        host.refresh();
    }
    Ok(host.snapshot())
}
fn inspect(
    refresh: bool,
    target: Option<crate::data_source::WorkspaceRecord>,
) -> Vec<(String, String)> {
    let mut rows = vec![];
    match snapshot(refresh, target) {
        Ok(check) => {
            for (label, key) in [
                ("Git", "git"),
                ("GitHub CLI", "gh"),
                ("GitLab CLI", "glab"),
                ("Claude", "claude"),
                ("Codex", "codex"),
            ] {
                if matches!(key, "claude" | "codex") && check[key]["installed"] != true {
                    continue;
                }
                let v = &check[key];
                let state = if v["installed"] != true {
                    "Not installed"
                } else if v["authTimedOut"] == true {
                    "Sign-in check timed out"
                } else {
                    match v["authenticated"].as_bool() {
                        Some(true) => "Signed in",
                        Some(false) => "Signed out",
                        None => "Installed",
                    }
                };
                let text = v["version"]
                    .as_str()
                    .map_or_else(|| state.into(), |version| format!("{version} · {state}"));
                rows.push((label.into(), text));
            }
            let names = orca_health::agents::KNOWN_AGENTS
                .iter()
                .filter(|a| {
                    check["agents"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|id| id == a.id))
                })
                .map(|a| a.display_name)
                .collect::<Vec<_>>()
                .join(", ");
            rows.push((
                "Coding agents".into(),
                if names.is_empty() {
                    "None installed".into()
                } else {
                    names
                },
            ));
        }
        Err(reason) => rows.push(("Tools".into(), reason.into())),
    }
    if cfg!(target_os = "macos") {
        let (app, terminal) = if DesktopPermit::acquire().is_some() {
            (
                macos_permissions::status(),
                terminal_access().unwrap_or_else(|| "unknown".into()),
            )
        } else if cfg!(feature = "gate")
            && std::env::var("GATE_JOURNEY").as_deref() == Ok("golden-preflight")
        {
            ("granted", "denied".into())
        } else {
            ("unknown", "unknown".into())
        };
        for (label, status) in [("Orca", app), ("Terminal host", terminal.as_str())] {
            rows.push((
                label.into(),
                match status {
                    "granted" => "Granted",
                    "denied" => "Denied",
                    _ => "Unknown",
                }
                .into(),
            ))
        }
    }
    rows
}
impl WorkbenchShell {
    pub(super) fn check_integrations(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(page) = self.settings.page.as_mut().filter(|p| p.integrations()) else {
            return;
        };
        if page.health.task.is_some() || (!refresh && page.health.result.is_some()) {
            return;
        }
        let target = self.sidebar_model.read(cx).active_workspace_record(cx);
        page.health.label = host_label(target.as_ref());
        page.health.task = Some(cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { inspect(refresh, target) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(page) = shell.settings.page.as_mut() {
                    page.health.result = Some(rows);
                    page.health.task = None;
                    cx.notify()
                }
            });
        }));
        cx.notify()
    }
    #[cfg(feature = "gate")]
    pub fn gate_integrations(&self) -> String {
        self.settings
            .page
            .as_ref()
            .filter(|p| p.integrations() && p.health.task.is_none())
            .and_then(|p| p.health.result.as_ref())
            .map(|r| format!("{r:?}"))
            .unwrap_or_default()
    }
}
impl State {
    pub(super) fn render(&self, theme: &OrcaTheme, cx: &mut Context<WorkbenchShell>) -> AnyElement {
        let action = |id: &'static str, title: &'static str| {
            div().id(id).relative().cursor_pointer().child(
                Button::new(id, title)
                    .size(ButtonSize::Xs)
                    .variant(ButtonVariant::Outline)
                    .build(theme),
            )
        };
        let refresh = action(
            "health-refresh",
            if self.task.is_some() && self.result.is_some() {
                "Checking…"
            } else {
                "Refresh"
            },
        )
        .on_click(cx.listener(|shell, _, _, cx| shell.check_integrations(true, cx)));
        #[cfg(feature = "gate")]
        let refresh = refresh.child(crate::gate_bounds::probe("health-refresh"));
        let mut tools = SettingsGroup::new()
            .title("Integrations")
            .row(SettingsRow::new(self.label.clone(), refresh));
        if self.result.is_none() {
            tools = tools.row(SettingsRow::new(
                "Command line tools",
                div()
                    .text_size(px(theme.styleguide.body_font_px))
                    .text_color(theme.muted_foreground())
                    .child("Checking…"),
            ));
        }
        let mut permissions = SettingsGroup::new().title("Full Disk Access");
        let mut denied = false;
        for (id, value) in self.result.iter().flatten() {
            let row = SettingsRow::new(
                id.clone(),
                div()
                    .text_size(px(theme.styleguide.body_font_px))
                    .text_color(theme.muted_foreground())
                    .child(value.clone()),
            );
            if matches!(id.as_str(), "Orca" | "Terminal host") {
                denied |= value == "Denied";
                permissions = permissions.row(row)
            } else {
                tools = tools.row(row)
            }
        }
        let mut view = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(tools.build(theme));
        if cfg!(target_os = "macos") && self.result.is_some() {
            let button = action("health-open", "Open System Settings").on_click(cx.listener(
                |_, _, _, cx| {
                    if cfg!(target_os = "macos") && DesktopPermit::acquire().is_some() {
                        cx.open_url(
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
                    )
                    }
                },
            ));
            permissions = permissions.row(SettingsRow::new(
                if denied {
                    "Allow access to protected files"
                } else {
                    "Manage access"
                },
                button,
            ));
            view = view.child(permissions.build(theme));
        }
        view.into_any_element()
    }
}
