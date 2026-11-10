mod appearance;
mod background;
mod desktop_notifications;
mod locale;
mod server_icons;
mod tray;
mod ui;
mod workspace;

use anyhow::Result;
use std::{cell::RefCell, rc::Rc};
use appearance::{
    apply_window_theme, install_paper_a3, AppearancePreferences, ThemeChoice, PRODUCT_NAME,
};
use background::BackgroundGateway;
use gpui::{
    px, size, App, AppContext, Application, Bounds, Entity, WindowBounds, WindowHandle, WindowOptions,
};
use gpui_component::Root;
use postline_core::{Api, Config};
use tokio::runtime::Handle;
use workspace::Workspace;

/// Owns the window handle, but not the user's session. The latter lives in
/// BackgroundGateway so closing/recreating this window cannot disconnect it.
#[derive(Clone)]
struct AppShell {
    window: Rc<RefCell<Option<WindowHandle<Root>>>>,
    workspace: Rc<RefCell<Option<Entity<Workspace>>>>,
    last_bounds: Rc<RefCell<Option<WindowBounds>>>,
    background: BackgroundGateway,
    runtime: Handle,
}

impl AppShell {
    fn new(background: BackgroundGateway, runtime: Handle) -> Self {
        Self {
            window: Rc::new(RefCell::new(None)),
            workspace: Rc::new(RefCell::new(None)),
            last_bounds: Rc::new(RefCell::new(None)),
            background,
            runtime,
        }
    }

    fn open(&self, cx: &mut App) -> Result<()> {
        // If the original window is still open, activate it rather than
        // creating a duplicate login flow or a second workspace.
        let previous = self.window.borrow().clone();
        if let Some(previous) = previous {
            if previous.update(cx, |_, window, _| window.activate_window()).is_ok() {
                cx.activate(true);
                return Ok(());
            }
            *self.window.borrow_mut() = None;
        }

        let proxy = workspace::load_proxy_settings();
        let api = match self.background.api() {
            Some(api) => api,
            None => Api::new(Config::from_env()?.with_proxy(proxy.clone()))?,
        };
        let background = self.background.clone();
        let runtime = self.runtime.clone();
        let saved_workspace = self.workspace.clone();
        let bounds = self.last_bounds.borrow().unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1080.0), px(720.0)),
                cx,
            ))
        });
        let saved_bounds = self.last_bounds.clone();
        let on_close_background = self.background.clone();
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(PRODUCT_NAME);
                window.on_window_should_close(cx, move |window, _| {
                    *saved_bounds.borrow_mut() = Some(window.window_bounds());
                    // Detach before the native window disappears, so a message
                    // arriving during teardown is handled by the background.
                    on_close_background.detach_ui();
                    true
                });
                // The OS closes the old window, but we keep the Workspace entity.
                // The next window attaches to the same session, view and drafts.
                apply_window_theme(window, cx);
                window
                    .observe_window_appearance(|window, cx| {
                        if cx.global::<AppearancePreferences>().choice == ThemeChoice::System {
                            apply_window_theme(window, cx);
                        }
                    })
                    .detach();
                let previous_workspace = saved_workspace.borrow().clone();
                let view = if let Some(previous) = previous_workspace {
                    previous.update(cx, |workspace, cx| {
                        workspace.reattach_window(window, cx);
                    });
                    previous
                } else {
                    let created = cx.new(|cx| {
                        Workspace::new(api, proxy, runtime, background, window, cx)
                    });
                    *saved_workspace.borrow_mut() = Some(created.clone());
                    created
                };
                cx.new(|cx| Root::new(view, window, cx))
            },
        )?;
        *self.window.borrow_mut() = Some(handle);
        cx.activate(true);
        Ok(())
    }
}

fn main() -> Result<()> {
    appearance::activate_saved_language();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let runtime_handle = runtime.handle().clone();
    let background = BackgroundGateway::new(runtime_handle.clone());

    Application::new()
        .with_assets(server_icons::RailAssets)
        .run(move |cx| {
            gpui_component::init(cx);
            ui::menu::init(cx);
            install_paper_a3(cx);
            workspace::modals::init(cx);
            workspace::chat::init(cx);

            // The shell is kept alive by the event-driven tray task; it doesn't
            // retain the Workspace entity or a window-specific task.
            let shell = AppShell::new(background, runtime_handle);
            let tray = tray::create();
            // GPUI 0.2.2 is patched locally to keep its native event loop
            // alive when no windows exist. No fake/invisible windows are used.
            // If the tray cannot be initialized, ordinary close must quit.
            let tray_available = tray.is_some();
            let closed_window = shell.window.clone();
            let detached_background = shell.background.clone();
            cx.on_window_closed(move |cx| {
                // Detach only when the main window has been destroyed; other
                // native windows must not disconnect the live UI subscriber.
                let current = *closed_window.borrow();
                if current.is_some_and(|handle| handle.update(cx, |_, _, _| ()).is_err())
                    || cx.windows().is_empty()
                {
                    *closed_window.borrow_mut() = None;
                    detached_background.detach_ui();
                    if std::env::var_os("POSTLINE_TRAY_DEBUG").is_some() {
                        eprintln!("Postline: native window closed; remaining_windows={}; tray_active={tray_available}", cx.windows().len());
                    }
                    if !tray_available { cx.quit(); }
                }
            })
            .detach();

            if let Err(error) = shell.open(cx) {
                eprintln!("Postline could not open its main window: {error:#}");
                cx.quit();
                return;
            }
            if let Some(tray) = tray {
                let shell = shell.clone();
                tray::run(cx, tray, move |cx| {
                    if let Err(error) = shell.open(cx) {
                        eprintln!("Postline could not restore its window: {error:#}");
                    }
                });
            }
        });
    Ok(())
}
