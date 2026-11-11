//! System tray; the icon owns the background app's lifecycle, not its window.
//! No KDE-specific processes, minimize hacks, or retained stale WindowHandle.
use std::time::{Duration, Instant};

use gpui::App;
use tokio::sync::mpsc;
use crate::locale::tr;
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
    let open = MenuItem::new(tr("tray.open"), true, None);
    let quit = MenuItem::new(tr("tray.quit"), true, None);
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

/// Notifications from KSNI/Win32 are delivered only when the user actually
/// interacts with the tray. No 125ms timer is needed in a windowless app.
#[derive(Clone, Copy)]
enum TrayCommand {
    Open,
    Quit,
}

/// The tray's GPUI task stays alive after the visible Window is destroyed.
/// Event callbacks are thread-safe and *only* enqueue commands. GPUI operations
/// run on its foreground executor, never on D-Bus/Win32 threads.
pub(crate) fn run(cx: &mut App, session: TraySession, open_window: impl Fn(&mut App) + 'static, before_quit: impl Fn(&mut App) + 'static) {
    let (tx, mut rx) = mpsc::unbounded_channel::<TrayCommand>();
    let menu_tx = tx.clone();
    let open_id = session.open_id.clone();
    let quit_id = session.quit_id.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let command = if event.id == quit_id {
            Some(TrayCommand::Quit)
        } else if event.id == open_id {
            Some(TrayCommand::Open)
        } else {
            None
        };
        if let Some(command) = command {
            let _ = menu_tx.send(command);
        }
    }));

    // KSNI reports activation rather than distinct down/up pairs on some
    // desktops. Accept either form and collapse duplicate events in the UI.
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if matches!(event,
            TrayIconEvent::Click { button: MouseButton::Left, .. }
            | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
        ) {
            let _ = tx.send(TrayCommand::Open);
        }
    }));

    cx.spawn(async move |cx| {
        // The icon must outlive every native window.
        let _icon = session.icon;
        let mut last_open = Instant::now() - Duration::from_secs(1);
        while let Some(command) = rx.recv().await {
            match command {
                TrayCommand::Quit => {
                    let _ = cx.update(|cx| {
                        before_quit(cx);
                        cx.quit();
                    });
                    return;
                }
                TrayCommand::Open if last_open.elapsed() >= Duration::from_millis(300) => {
                    last_open = Instant::now();
                    if std::env::var_os("POSTLINE_TRAY_DEBUG").is_some() {
                        eprintln!("Postline tray: open requested");
                    }
                    let _ = cx.update(|cx| open_window(cx));
                }
                TrayCommand::Open => {}
            }
        }
    }).detach();
}
