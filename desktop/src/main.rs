mod appearance;
mod locale;
mod server_icons;
mod ui;
mod workspace;

use anyhow::Result;
use appearance::{
    apply_window_theme, install_paper_a3, AppearancePreferences, ThemeChoice, PRODUCT_NAME,
};
use gpui::{px, size, AppContext, Application, Bounds, WindowBounds, WindowOptions};
use gpui_component::Root;
use postline_core::{Api, Config};
use workspace::Workspace;

fn main() -> Result<()> {
    appearance::activate_saved_language();
    let proxy_settings = workspace::load_proxy_settings();
    let api = Api::new(Config::from_env()?.with_proxy(proxy_settings.clone()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();
    Application::new()
        .with_assets(server_icons::RailAssets)
        .run(move |cx| {
            gpui_component::init(cx);
            ui::menu::init(cx);
            install_paper_a3(cx);
            workspace::modals::init(cx);
            workspace::chat::init(cx);
            let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_window_title(PRODUCT_NAME);
                    apply_window_theme(window, cx);
                    window
                        .observe_window_appearance(|window, cx| {
                            if cx.global::<AppearancePreferences>().choice == ThemeChoice::System {
                                apply_window_theme(window, cx);
                            }
                        })
                        .detach();
                    let view = cx.new(|cx| Workspace::new(api, proxy_settings, handle, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            match result {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!(
                        "{}",
                        crate::locale::tf!(
                            "app.open_failed",
                            product = PRODUCT_NAME,
                            error = error
                        )
                    );
                    cx.quit();
                }
            }
        });
    Ok(())
}
