//! macOS and Windows, through `tray-icon`. Events arrive on the UI thread's own message loop.

use std::{error::Error, sync::Arc};

use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use super::{OPEN, QUIT, TrayAction};

#[cfg(target_os = "macos")]
const ICON: &[u8] = include_bytes!("../../../../../resources/tray/orca-menu-barTemplate@2x.png");
#[cfg(windows)]
const ICON: &[u8] = include_bytes!("../../../../../resources/icon.png");

pub(super) struct Tray {
    agents: MenuItem,
    _icon: TrayIcon,
}

fn icon() -> Result<Icon, Box<dyn Error>> {
    let image = image::load_from_memory(ICON)?;
    #[cfg(windows)]
    let image = image.resize(32, 32, image::imageops::FilterType::Triangle);
    let image = image.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

impl Tray {
    pub(super) fn new(
        actions: UnboundedSender<TrayAction>,
        agents: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let open = MenuItem::new(OPEN, true, None);
        let agents = MenuItem::new(agents, false, None);
        let quit = MenuItem::new(QUIT, true, None);
        let menu = Menu::with_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &agents,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let menu_actions = actions.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == open_id {
                let _ = menu_actions.send(TrayAction::Open);
            } else if event.id == quit_id {
                let _ = menu_actions.send(TrayAction::Quit);
            }
        })));
        // Windows convention: a left click opens the app and a right click opens the menu.
        #[cfg(windows)]
        tray_icon::TrayIconEvent::set_event_handler(Some(move |event| {
            use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = actions.send(TrayAction::Open);
            }
        }));
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_tooltip("Orca");
        // A template icon follows the menu bar's light or dark appearance.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon()?);
        #[cfg(windows)]
        let builder = builder.with_icon(icon()?);
        Ok(Self {
            agents,
            _icon: builder.build()?,
        })
    }

    pub(super) fn set_agents(&mut self, label: String) {
        self.agents.set_text(label);
    }
}
