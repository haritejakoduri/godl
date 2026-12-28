//! The notification area on Windows and the menu bar on macOS. Both want
//! their event loop on the main thread, so everything else runs beside it.

use std::{sync::Arc, thread};

use anyhow::Result;
use tao::{
    event::{Event, StartCause},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::run_return::EventLoopExtRunReturn,
};
use tokio::runtime::Runtime;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use super::{
    instance::Lock,
    menu::{self, Item, Summary},
};

enum Message {
    Show(Summary),
    Quit,
}

struct Tray {
    icon: TrayIcon,
    /// While nothing is on the way, and while something is.
    pictures: [Icon; 2],
    on_the_way: bool,
    #[cfg(windows)]
    menu: Menu,
    header: MenuItem,
    items: Vec<(Item, MenuItem)>,
}

impl Tray {
    fn new() -> Result<Self> {
        let menu = Menu::new();
        let header = MenuItem::new("Starting…", false, None);
        menu.append(&header)?;
        let mut items = vec![];
        for group in menu::GROUPS {
            menu.append(&PredefinedMenuItem::separator())?;
            for &item in group {
                let entry = MenuItem::with_id(item.label(), item.label(), item.enabled(&Summary::default()), None);
                menu.append(&entry)?;
                items.push((item, entry));
            }
        }
        let icon = TrayIconBuilder::new().with_menu(Box::new(menu.clone())).with_tooltip("godl").build()?;
        let tray = Self {
            icon,
            pictures: [picture(false)?, picture(true)?],
            on_the_way: false,
            #[cfg(windows)]
            menu,
            header,
            items,
        };
        tray.draw()?;
        Ok(tray)
    }

    fn draw(&self) -> tray_icon::Result<()> {
        let picture = Some(self.pictures[self.on_the_way as usize].clone());
        // macOS recolors a template to suit a light or dark menu bar.
        #[cfg(target_os = "macos")]
        return self.icon.set_icon_templated(picture);
        #[cfg(windows)]
        self.icon.set_icon(picture)
    }

    fn show(&mut self, s: &Summary) {
        if self.on_the_way != (s.active > 0) {
            self.on_the_way = !self.on_the_way;
            let _ = self.draw();
        }
        self.header.set_text(s.line());
        let _ = self.icon.set_tooltip(Some(s.tooltip()));
        for (item, entry) in &self.items {
            let on = item.enabled(s);
            if entry.is_enabled() != on {
                entry.set_enabled(on);
                #[cfg(windows)]
                if !on {
                    self.grey(entry);
                }
            }
        }
    }

    /// To Windows, an entry that can't be clicked and one that looks like it
    /// are two things, and `set_enabled` only does the first.
    #[cfg(windows)]
    fn grey(&self, entry: &MenuItem) {
        use tray_icon::menu::ContextMenu;
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnableMenuItem, MF_BYPOSITION, MF_GRAYED};

        if let Some(at) = self.menu.items().iter().position(|i| i.id() == entry.id()) {
            // SAFETY: the menu lives as long as the icon.
            unsafe { EnableMenuItem(self.menu.hpopupmenu() as _, at as u32, MF_BYPOSITION | MF_GRAYED) };
        }
    }
}

fn picture(on_the_way: bool) -> Result<Icon> {
    let (mut rgba, w, h) = super::rgba(image());
    if on_the_way {
        #[cfg(target_os = "macos")]
        super::dot(&mut rgba, w, 5.0, [0; 3]);
        #[cfg(windows)]
        super::dot(&mut rgba, w, (w as f32 * 0.18).round(), super::ORANGE);
    }
    // 18 points on a Mac, sharp on its finer screens. Windows takes it as is.
    Ok(Icon::from_rgba_with_scale(rgba, w, h, 2.0)?)
}

#[cfg(target_os = "macos")]
fn image() -> &'static [u8] {
    include_bytes!("../icons/godl-template.png")
}

/// The one that's as big as the notification area shows it, or the next
/// bigger one: Windows doesn't shrink them well.
#[cfg(windows)]
fn image() -> &'static [u8] {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};

    let ico = include_bytes!("../icons/godl.ico");
    // SAFETY: only asks for a number.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    // From the smallest on, each has an entry with its width, and at the end
    // how long it is and where.
    let mut entries = ico[6..].chunks(16).take(ico[4] as usize);
    let entry = entries.clone().find(|e| e[0] as i32 >= size).or(entries.next_back()).expect("a picture in godl.ico");
    let number = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
    &ico[number(12)..][..number(8)]
}

pub fn show(attached: bool, lock: &Lock) -> Result<()> {
    let mut events = EventLoopBuilder::<Message>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // An icon in the menu bar, and none in the Dock.
        events.set_activation_policy(ActivationPolicy::Accessory);
    }

    let (clicks, clicked) = menu::clicks(lock);
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        // Each item's id is its label.
        if let Some(item) = menu::GROUPS.concat().into_iter().find(|i| e.id == i.label()) {
            let _ = clicks.send(item);
        }
    })));
    // Of no use here, and unless somebody takes them they pile up.
    TrayIconEvent::set_event_handler(Some(|_| {}));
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
            Event::NewEvents(StartCause::Init) => match Tray::new() {
                Ok(t) => tray = Some(t),
                Err(e) => {
                    result = Err(e);
                    *flow = ControlFlow::Exit;
                }
            },
            Event::UserEvent(Message::Show(s)) => {
                if let Some(t) = &mut tray {
                    t.show(&s);
                }
            }
            Event::UserEvent(Message::Quit) => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    result
}
