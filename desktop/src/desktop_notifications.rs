//! Custom message notifications, with a system fallback for Wayland in the tray.
use crate::locale::tr;
use std::{rc::Rc, time::{Duration, Instant}};
use gpui::{div, point, px, size, App, AppContext, Bounds, Context, Global, IntoElement, Render, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions};
use gpui::prelude::*;
use gpui_component::{button::ButtonVariants, Theme};
use postline_core::MessageNotification;
use tokio::sync::mpsc;

pub(crate) const LIFETIME: Duration = Duration::from_secs(6);
const WIDTH: f32 = 360.;
const HEIGHT: f32 = 120.;

#[derive(Clone)]
pub(crate) struct Alert {
    pub account_id: String,
    pub message_id: u64,
    pub channel_id: String,
    pub server_id: Option<String>,
    title: String,
    body: String,
    created: Instant,
}

impl Alert {
    pub(crate) fn new(event: &MessageNotification, preview: bool, account_id: &str) -> Self {
        let (title, body) = message_text(event, preview);
        Self {
            account_id: account_id.to_owned(),
            message_id: event.message.id,
            channel_id: event.message.channel_id.clone(),
            server_id: if event.is_dm { None } else { event.server_id.clone() },
            title,
            body,
            created: Instant::now(),
        }
    }

    pub(crate) fn system_fallback(&self) -> std::io::Result<()> {
        desktop_alert(&self.title, &self.body)
    }
}

pub(crate) struct Delivery(pub mpsc::Sender<Alert>);
impl Global for Delivery {}

pub(crate) fn uses_in_app_card(cx: &App) -> bool {
    cx.compositor_name() == "Wayland"
}

pub(crate) fn card(alert: &Alert, cx: &App) -> gpui::Div {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    div()
        .relative().w_full().h(px(HEIGHT)).min_w(px(0.))
        .flex().flex_col().justify_center().gap_1()
        .pl_4().pr_10().py_2().rounded(theme.radius)
        .border_1().border_color(colors.border).overflow_hidden()
        .bg(colors.sidebar).text_color(colors.foreground)
        .child(div().text_xs().text_color(colors.muted_foreground).child("Postline"))
        .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).truncate().child(alert.title.clone()))
        .child(div().text_sm().line_clamp(2).child(alert.body.clone()))
}

pub(crate) fn dismiss_button() -> crate::ui::controls::Button {
    crate::ui::controls::Button::new("dismiss-alert").ghost().icon_only()
        .child(crate::server_icons::action_icon(crate::server_icons::CLOSE).size(px(16.)))
        .tooltip(tr("common.close"))
}

struct Popup {
    alert: Alert,
    open: Rc<dyn Fn(Alert, &mut App)>,
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let alert = self.alert.clone();
        let open = Rc::clone(&self.open);
        div().relative().size_full()
            .child(div().id("open-alert").size_full().cursor_pointer()
                .child(card(&self.alert, cx))
                .on_click(move |_, window, cx| {
                    window.remove_window();
                    let alert = alert.clone();
                    let open = Rc::clone(&open);
                    cx.defer(move |cx| open(alert, cx));
                }))
            .child(div().absolute().top_2().right_2()
                .child(dismiss_button().on_click(|_, window, cx| {
                    cx.stop_propagation();
                    window.remove_window();
                })))
    }
}

pub(crate) fn start(mut alerts: mpsc::Receiver<Alert>, open: impl Fn(Alert, &mut App) + 'static, runtime: tokio::runtime::Handle, cx: &mut App) {
    let open: Rc<dyn Fn(Alert, &mut App)> = Rc::new(open);
    let system_fallback = uses_in_app_card(cx);
    cx.spawn(async move |cx| {
        let mut current: Option<WindowHandle<Popup>> = None;
        while let Some(alert) = alerts.recv().await {
            if alert.created.elapsed() >= LIFETIME { continue; }
            if system_fallback {
                runtime.spawn_blocking(move || {
                    if let Err(error) = alert.system_fallback() {
                        eprintln!("Postline notification: {error}");
                    }
                });
                continue;
            }
            let result = cx.update(|cx| {
                let display = cx.primary_display().ok_or_else(|| anyhow::anyhow!("No display for notification"))?;
                let screen = display.bounds();
                let bounds = Bounds::new(
                    point(screen.origin.x + screen.size.width - px(WIDTH + 16.),
                          screen.origin.y + screen.size.height - px(HEIGHT + 48.)),
                    size(px(WIDTH), px(HEIGHT)),
                );
                if let Some(window) = current.take() {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
                cx.open_window(WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id: Some(display.id()),
                    kind: WindowKind::PopUp,
                    titlebar: None,
                    focus: false,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    ..Default::default()
                }, |_, cx| cx.new(|_| Popup { alert, open: Rc::clone(&open) }))
            });
            match result {
                Ok(Ok(handle)) => {
                    current = Some(handle);
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(LIFETIME).await;
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }).detach();
                }
                Ok(Err(error)) => eprintln!("Postline custom notification: {error:#}"),
                Err(_) => break,
            }
        }
    }).detach();
}

fn message_text(event: &MessageNotification, preview: bool) -> (String, String) {
    let title = if event.is_dm {
        event.author_name.clone()
    } else {
        format!(
            "{} · #{}",
            event.server_name.as_deref().unwrap_or("Postline"),
            event.channel_name
        )
    };
    let body = if preview {
        let text = if event.message.content.trim().is_empty() {
            event.message.embeds.first()
                .and_then(|embed| embed.title.as_deref())
                .unwrap_or(tr("notifications.new_attachment"))
                .to_owned()
        } else {
            event.message.content.chars().take(240).collect()
        };
        if event.is_dm { text } else { format!("{}: {text}", event.author_name) }
    } else {
        tr("notifications.new_message").into()
    };
    (title, body)
}

fn desktop_alert(title: &str, body: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        // notify-send's body accepts markup; display messages as plain text.
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let mut child = Command::new("notify-send")
            .args([
                "--app-name=Postline",
                "--expire-time=5000",
                "--",
                title,
                &body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other(tr("notifications.service_failed")))
                };
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    tr("notifications.service_timed_out"),
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, body);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            tr("notifications.linux_required"),
        ))
    }
}
