//! The notification area on Windows and the menu bar on macOS. Both want
//! their event loop on the main thread, so everything else runs beside it.

use std::{sync::Arc, thread};

use anyhow::Result;
use tao::{
    event::{Event, StartCause},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::run_return::EventLoopExtRunReturn,
};
use tokio::{runtime::Runtime, sync::mpsc};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use super::menu::{self, Item, Summary};

enum Message {
    Show(Summary),
    Quit,
}

struct Tray {
    icon: TrayIcon,
    header: MenuItem,
    items: Vec<(Item, MenuItem)>,
}

impl Tray {
    fn new(attached: bool) -> Result<Self> {
        let menu = Menu::new();
        let header = MenuItem::new("Connecting…", false, None);
        menu.append(&header)?;
        let mut items = vec![];
        for group in menu::groups(attached) {
            menu.append(&PredefinedMenuItem::separator())?;
            for item in group {
                let entry = MenuItem::with_id(item.label(), item.label(), item.enabled(&Summary::default()), None);
                menu.append(&entry)?;
                items.push((item, entry));
            }
        }
        let builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("godl");
        // macOS recolors a template to suit a light or dark menu bar.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(image(include_bytes!("../icons/godl-template.png"))?);
        #[cfg(windows)]
        let builder = builder.with_icon(image(include_bytes!("../icons/app32.png"))?);
        let icon = builder.build()?;
        Ok(Self { icon, header, items })
    }

    fn show(&self, s: &Summary) {
        self.header.set_text(s.line());
        let _ = self.icon.set_tooltip(Some(s.tooltip()));
        for (item, entry) in &self.items {
            entry.set_enabled(item.enabled(s));
        }
    }
}

fn image(png: &[u8]) -> Result<Icon> {
    let (rgba, w, h) = super::rgba(png);
    Ok(Icon::from_rgba(rgba, w, h)?)
}

pub fn show(attached: bool) -> Result<()> {
    let mut events = EventLoopBuilder::<Message>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // An icon in the menu bar, and none in the Dock.
        events.set_activation_policy(ActivationPolicy::Accessory);
    }

    let (clicks, clicked) = mpsc::unbounded_channel();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        // Each item's id is its label.
        if let Some(item) = menu::groups(false).concat().into_iter().find(|i| e.id == i.label()) {
            let _ = clicks.send(item);
        }
    })));
    let runtime = Runtime::new()?;
    let proxy = events.create_proxy();
    thread::spawn(move || {
        let show = async |s| {
            let _ = proxy.send_event(Message::Show(s));
        };
        runtime.block_on(menu::drive(attached, clicked, show));
        let _ = proxy.send_event(Message::Quit);
    });

    let mut tray = None;
    let mut result = Ok(());
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => match Tray::new(attached) {
                Ok(t) => tray = Some(t),
                Err(e) => {
                    result = Err(e);
                    *flow = ControlFlow::Exit;
                }
            },
            Event::UserEvent(Message::Show(s)) => {
                if let Some(t) = &tray {
                    t.show(&s);
                }
            }
            Event::UserEvent(Message::Quit) => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    result
}
