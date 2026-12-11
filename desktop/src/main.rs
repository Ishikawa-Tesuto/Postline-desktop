#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod accounts;
mod appearance;
mod background;
mod desktop_notifications;
mod instance;
mod locale;
mod navigation;
mod obs_rpc;
mod server_icons;
mod tray;
mod title_bar;
mod ui;
mod workspace;

use anyhow::{ensure, Result};
use std::{cell::RefCell, rc::Rc};
use appearance::{
    apply_window_theme, install_paper_a3, AppearancePreferences, ThemeChoice, PRODUCT_NAME,
};
use background::BackgroundGateway;
use instance::{InstanceCommand, StartResult};
use gpui::{
    px, size, App, AppContext, Application, Bounds, Entity, WindowBounds, WindowHandle, WindowOptions,
};
use gpui_component::Root;
use postline_core::{Api, Config};
use tokio::runtime::Handle;
use workspace::Workspace;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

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

        let previous_workspace = self.workspace.borrow().clone();
        let _perf = gpui::postline_perf::span(if previous_workspace.is_some() {
            "startup.warm_window"
        } else {
            "startup.cold_window"
        });
        let connection = if previous_workspace.is_none() {
            let proxy = workspace::load_proxy_settings();
            let api = match self.background.api() {
                Some(api) => api,
                None => Api::new(Config::from_env()?.with_proxy(proxy.clone()))?,
            };
            Some((api, proxy))
        } else {
            None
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
        let shell_on_close = self.clone();
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                #[cfg(target_os = "linux")]
                window_decorations: Some(gpui::WindowDecorations::Client),
                #[cfg(target_os = "windows")]
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(PRODUCT_NAME.into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(PRODUCT_NAME);
                window.on_window_should_close(cx, move |window, cx| {
                    shell_on_close.before_window_close(window, cx);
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
                let view = if let Some(previous) = previous_workspace {
                    previous.update(cx, |workspace, cx| {
                        workspace.reattach_window(window, cx);
                    });
                    previous
                } else {
                    let (api, proxy) = connection.expect("connection configured for a new workspace");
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

    fn before_window_close(&self, window: &mut gpui::Window, cx: &mut App) {
        *self.last_bounds.borrow_mut() = Some(window.window_bounds());
        if let Some(workspace) = self.workspace.borrow().clone() {
            workspace.update(cx, |workspace, cx| {
                workspace.persist_navigation();
                workspace.close_media_player_now(cx);
                workspace.clear_microphone_test(cx);
                workspace.suspend_media_requests(cx);
            });
        }
        self.background.detach_ui();
    }
    fn show_notification(&self, alert: desktop_notifications::Alert, cx: &mut App) -> Result<()> {
        self.open(cx)?;
        if let (Some(window), Some(workspace)) = (*self.window.borrow(), self.workspace.borrow().clone()) {
            window.update(cx, |_, window, cx| {
                workspace.update(cx, |view, cx| view.open_notification_alert(&alert, window, cx));
            })?;
        }
        Ok(())
    }

    /// Open the existing join preview, even if the window was in the tray.
    fn show_invite(&self, identifier: String, cx: &mut App) -> Result<()> {
        self.open(cx)?;
        let window = self.window.borrow().clone()
            .ok_or_else(|| anyhow::anyhow!("Main window unavailable"))?;
        let workspace = self.workspace.borrow().clone()
            .ok_or_else(|| anyhow::anyhow!("Workspace unavailable"))?;
        window.update(cx, |_root, window, cx| {
            workspace.update(cx, |view, cx| {
                view.open_external_invite(identifier, window, cx);
            });
        }).map_err(|error| anyhow::anyhow!("Could not open invitation: {error:?}"))?;
        Ok(())
    }
}

/// External desktop protocol entrypoint. Never execute any URL as a command;
/// only a canonical Postline invite URI can reach the running session.
fn launch_arguments() -> Result<Launch> {
    let mut args = std::env::args_os().skip(1);
    let Some(argument) = args.next() else { return Ok(Launch::Show) };
    if argument == "--check-media" {
        let path = args.next().ok_or_else(|| anyhow::anyhow!("Expected a local video path"))?;
        ensure!(args.next().is_none(), "--check-media accepts one video path");
        return Ok(Launch::CheckMedia(path.into()));
    }
    ensure!(args.next().is_none(), "Postline accepts one argument");
    if argument == "--version" {
        return Ok(Launch::Version);
    }
    let link = argument.into_string()
        .map_err(|_| anyhow::anyhow!("Invitation must be UTF-8"))?;
    Ok(Launch::Invite(parse_invite_argument(&link)?))
}

enum Launch {
    Show,
    Invite(String),
    Version,
    CheckMedia(std::path::PathBuf),
}

fn parse_invite_argument(link: &str) -> Result<String> {
    ensure!(link.starts_with("postline://"), "Expected postline://invite/<identifier>");
    postline_core::invite_identifier(link)
}

#[cfg(test)]
mod native_invite_03c_tests {
    use super::*;

    #[test]
    fn allows_only_invitation_uri_scheme_and_route() {
        assert_eq!(parse_invite_argument("postline://invite/Community").unwrap(), "Community");
        assert!(parse_invite_argument("https://example.test/invite/Community").is_err());
        assert!(parse_invite_argument("postline://settings/delete").is_err());
        assert!(parse_invite_argument("postline://invite/Community?token=secret").is_err());
        assert!(parse_invite_argument("postline://invite/Community/other").is_err());
    }
}

fn main() -> Result<()> {
    let _perf = gpui::postline_perf::start();
    let launch_invite = match launch_arguments()? {
        Launch::Show => None,
        Launch::Invite(identifier) => Some(identifier),
        Launch::Version => {
            println!("{VERSION}");
            return Ok(());
        }
        Launch::CheckMedia(path) => return workspace::check_media(&path),
    };
    gpui::postline_perf::mark("startup.arguments");
    // Elect one desktop process per OS user before creating any tray or GPUI
    // window. A second launch only asks the existing process to show itself.
    let (runtime, instance_guard, mut instance_commands) =
        match instance::start(launch_invite.as_deref())? {
        StartResult::Primary { runtime, guard, commands } => (runtime, guard, commands),
        StartResult::Existing => return Ok(()),
    };
    gpui::postline_perf::mark("startup.primary_instance");
    appearance::activate_saved_language();
    let runtime_handle = runtime.handle().clone();
    let (alert_tx, alerts) = tokio::sync::mpsc::channel(16);
    let background = BackgroundGateway::new(runtime_handle.clone()).with_notifications(alert_tx.clone());

    Application::new()
        .with_assets(server_icons::RailAssets)
        .run(move |cx| {
            gpui::postline_perf::mark("startup.gpui_enter");
            gpui_component::init(cx);
            ui::menu::init(cx);
            install_paper_a3(cx);
            workspace::modals::init(cx);
            workspace::chat::init(cx);
            gpui::postline_perf::mark("startup.ui_initialized");

            // The shell is kept alive by the event-driven tray task; it doesn't
            // retain the Workspace entity or a window-specific task.
            let shell = AppShell::new(background, runtime_handle.clone());
            let notification_shell = shell.clone();
            cx.set_global(desktop_notifications::Delivery(alert_tx));
            desktop_notifications::start(alerts, move |alert, cx| {
                if let Err(error) = notification_shell.show_notification(alert, cx) {
                    eprintln!("Postline notification could not open the conversation: {error:#}");
                }
            }, runtime_handle, cx);
            let shutdown_shell = shell.clone();
            cx.on_app_quit(move |cx| {
                if let Some(workspace) = shutdown_shell.workspace.borrow().clone() {
                    workspace.update(cx, |workspace, _| workspace.persist_navigation());
                }
                std::future::ready(())
            }).detach();
            let close_shell = shell.clone();
            cx.on_action(move |_: &title_bar::CloseToTray, cx| {
                let shell = close_shell.clone();
                cx.defer(move |cx| {
                    let handle = *shell.window.borrow();
                    let Some(handle) = handle else { return; };
                    let _ = handle.update(cx, |_, window, cx| {
                        shell.before_window_close(window, cx);
                        window.remove_window();
                    });
                });
            });
            // The lock and IPC receiver belong to the application, not to its
            // native window. This task survives closing every GPUI window.
            let ipc_shell = shell.clone();
            cx.spawn(async move |cx| {
                let _single_instance_guard = instance_guard;
                while let Some(command) = instance_commands.recv().await {
                    match command {
                        InstanceCommand::Show => {
                            if let Err(error) = cx.update(|cx| ipc_shell.open(cx)) {
                                eprintln!("Postline IPC activation failed: {error:?}");
                            }
                        }
                        InstanceCommand::OpenInvite(identifier) => {
                            if let Err(error) = cx.update(|cx| ipc_shell.show_invite(identifier, cx)) {
                                eprintln!("Postline IPC invitation failed: {error:?}");
                            }
                        }
                    }
                }
            }).detach();
            let initial_result = match launch_invite.as_ref() {
                Some(identifier) => shell.show_invite(identifier.clone(), cx),
                None => shell.open(cx),
            };
            if let Err(error) = initial_result {
                eprintln!("Postline could not open its main window: {error:#}");
                cx.quit();
                return;
            }
            gpui::postline_perf::mark("startup.window_open_returned");
            let tray = tray::create();
            gpui::postline_perf::mark("startup.tray_initialized");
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

            if let Some(tray) = tray {
                let open_shell = shell.clone();
                tray::run(cx, tray, move |cx| {
                    if let Err(error) = open_shell.open(cx) {
                        eprintln!("Postline could not restore its window: {error:#}");
                    }
                });
            }
        });
    Ok(())
}
