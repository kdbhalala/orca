//! StatusNotifierItem over D-Bus. Spawning fails when the desktop has no tray host.

use ksni::{
    Icon, MenuItem,
    blocking::{Handle, TrayMethods},
    menu::StandardItem,
};
use tokio::sync::mpsc::UnboundedSender;

use super::{OPEN, QUIT, TrayAction};

const ICON: &[u8] = include_bytes!("../../../../../resources/icon.png");

struct Item {
    actions: UnboundedSender<TrayAction>,
    agents: String,
    icon: Vec<Icon>,
}

fn icon() -> Vec<Icon> {
    let Ok(image) = image::load_from_memory(ICON) else {
        return Vec::new();
    };
    let image = image
        .resize(32, 32, image::imageops::FilterType::Triangle)
        .into_rgba8();
    let (width, height) = image.dimensions();
    let mut data = image.into_raw();
    // The protocol wants ARGB.
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    vec![Icon {
        width: width as i32,
        height: height as i32,
        data,
    }]
}

fn action(label: &str, action: TrayAction) -> MenuItem<Item> {
    StandardItem {
        label: label.into(),
        activate: Box::new(move |item: &mut Item| {
            let _ = item.actions.send(action);
        }),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "orca".into()
    }

    fn title(&self) -> String {
        "Orca".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.actions.send(TrayAction::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            action(OPEN, TrayAction::Open),
            MenuItem::Separator,
            StandardItem {
                label: self.agents.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            action(QUIT, TrayAction::Quit),
        ]
    }
}

pub(super) struct Tray(Handle<Item>);

impl Tray {
    pub(super) fn new(
        actions: UnboundedSender<TrayAction>,
        agents: &str,
    ) -> Result<Self, ksni::Error> {
        let item = Item {
            actions,
            agents: agents.into(),
            icon: icon(),
        };
        item.spawn().map(Self)
    }

    pub(super) fn set_agents(&mut self, label: String) {
        self.0.update(|item| item.agents = label);
    }
}
