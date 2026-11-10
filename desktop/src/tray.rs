//! System tray; the icon owns the background app's lifecycle, not its window.
//! No KDE-specific processes, minimize hacks, or retained stale WindowHandle.
use std::time::{Duration, Instant};

use gpui::App;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, TrayIconBuilder, TrayIconEvent,
};

pub(crate) struct TraySession {
    icon: tray_icon::TrayIcon,
    open_id: tray_icon::menu::MenuId,
    quit_id: tray_icon::menu::MenuId,
}

pub(crate) fn create() -> Option<TraySession> {
    match try_create() {
        Ok(tray) => Some(tray),
        Err(error) => {
            eprintln!("Postline tray unavailable: {error:#}; normal close will quit");
            None
        }
    }
}

fn try_create() -> anyhow::Result<TraySession> {
    let image = image::load_from_memory(include_bytes!("../assets/tray.png"))?.to_rgba8();
    let (width, height) = image.dimensions();
    let icon = Icon::from_rgba(image.into_raw(), width, height)?;
    let menu = Menu::new();
    let open = MenuItem::new("Открыть Postline", true, None);
    let quit = MenuItem::new("Выйти из Postline", true, None);
    menu.append(&open)?;
    menu.append(&quit)?;
    let icon = TrayIconBuilder::new()
        .with_tooltip("Postline")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()?;
    Ok(TraySession {
        icon,
        open_id: open.id().clone(),
        quit_id: quit.id().clone(),
    })
}

/// The tray's GPUI task stays alive after the visible Window is destroyed.
/// All UI operations run on GPUI's foreground executor, never on D-Bus/Win32.
pub(crate) fn run(cx: &mut App, session: TraySession, open_window: impl Fn(&mut App) + 'static) {
    cx.spawn(async move |cx| {
        let _icon = session.icon;
        let mut last_open = Instant::now() - Duration::from_secs(1);
        loop {
            gpui::Timer::after(Duration::from_millis(125)).await;
            let mut reopen = false;
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == session.open_id {
                    reopen = true;
                } else if event.id == session.quit_id {
                    let _ = cx.update(|cx| cx.quit());
                    return;
                }
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if matches!(event,
                    TrayIconEvent::Click { button: MouseButton::Left, .. }
                    | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
                ) {
                    reopen = true;
                }
            }
            // KDE can emit both a tray activation event and a menu event for
            // one gesture. Debounce duplicates without delaying the first click.
            if reopen && last_open.elapsed() >= Duration::from_millis(300) {
                last_open = Instant::now();
                if std::env::var_os("POSTLINE_TRAY_DEBUG").is_some() {
                    eprintln!("Postline tray: open requested");
                }
                let _ = cx.update(|cx| open_window(cx));
            }
        }
    }).detach();
}
