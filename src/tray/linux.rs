//! A StatusNotifierItem, the D-Bus kind of tray icon.

use anyhow::{Error, Result};
use ksni::{Icon, MenuItem, ToolTip, TrayMethods, menu::StandardItem};
use tokio::{runtime::Runtime, sync::mpsc::UnboundedSender};

use super::{
    Unavailable,
    instance::Lock,
    menu::{self, Item, Summary},
};

struct Tray {
    summary: Summary,
    /// While nothing is on the way, and while something is.
    icons: [Vec<Icon>; 2],
    clicks: UnboundedSender<Item>,
}

impl ksni::Tray for Tray {
    /// A left click opens the menu too; there's nothing better for it to do.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "godl".into()
    }
    fn title(&self) -> String {
        "godl".into()
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons[(self.summary.active > 0) as usize].clone()
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: self.summary.tooltip(), ..Default::default() }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut out = vec![StandardItem { label: self.summary.line(), enabled: false, ..Default::default() }.into()];
        for group in menu::GROUPS {
            out.push(MenuItem::Separator);
            out.extend(group.iter().map(|&item| {
                StandardItem {
                    label: item.label().into(),
                    enabled: item.enabled(&self.summary),
                    activate: Box::new(move |t: &mut Self, _| {
                        let _ = t.clicks.send(item);
                    }),
                    ..Default::default()
                }
                .into()
            }));
        }
        out
    }
}

/// Several sizes, for the desktop to pick from.
fn icons(on_the_way: bool) -> Vec<Icon> {
    [
        &include_bytes!("../icons/app16.png")[..],
        include_bytes!("../icons/app22.png"),
        include_bytes!("../icons/app24.png"),
        include_bytes!("../icons/app32.png"),
        include_bytes!("../icons/app48.png"),
        include_bytes!("../icons/app64.png"),
    ]
    .map(|png| {
        let (mut data, w, h) = super::rgba(png);
        if on_the_way {
            super::dot(&mut data, w, (w as f32 * 0.19).round(), super::ORANGE);
        }
        // The protocol wants ARGB.
        data.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px.rotate_right(1));
        Icon { width: w as i32, height: h as i32, data }
    })
    .into()
}

pub fn show(attached: bool, lock: &Lock) -> Result<()> {
    Runtime::new()?.block_on(async {
        let (clicks, clicked) = menu::clicks(lock);
        let tray = Tray { summary: Summary::default(), icons: [false, true].map(icons), clicks };
        // Fails at once where nothing shows icons. Otherwise the daemon
        // would leave an invisible process behind at every start.
        let tray = tray.spawn().await.map_err(|e| {
            Error::from(Unavailable::NoSession).context(match e {
                ksni::Error::NoWatcher | ksni::Error::NoHost => {
                    "nothing here shows tray icons — KDE does by itself, GNOME needs the AppIndicator extension".into()
                }
                e => format!("reaching the desktop's session bus: {e}"),
            })
        })?;
        let show = async |s| {
            tray.update(|t| t.summary = s).await;
        };
        menu::drive(attached, clicked, show).await;
        tray.shutdown().await;
        Ok(())
    })
}
