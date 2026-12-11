//! Client-only connection settings. The API and Gateway share one proxy mode.
use gpui::prelude::FluentBuilder;
use std::{fs, io, path::PathBuf};
use gpui::{div, px, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Window};
use gpui_component::{button::ButtonVariants, input::{Input, InputEvent, InputState}, Disableable, Theme};
use postline_core::{Api, Config, ProxyMode, ProxySettings};
use crate::{locale::tr, ui::controls::Button};
use super::{modals::ModalContent, Workspace};

fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("Postline").join("proxy.json"))
}

pub(crate) fn load() -> ProxySettings {
    path().and_then(|path| fs::read_to_string(path).ok())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn save(settings: &ProxySettings) -> io::Result<()> {
    let path = path().ok_or_else(|| io::Error::other("Configuration directory unavailable"))?;
    let parent = path.parent().ok_or_else(|| io::Error::other("Configuration directory unavailable"))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let temp = path.with_extension("json.tmp");
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; options.mode(0o600); }
    let json = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    use std::io::Write;
    let mut file = options.open(&temp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(temp, path)
}

pub(super) struct ProxyState {
    saved: ProxySettings,
    mode: ProxyMode,
    host: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<String>,
    status: Option<String>,
}

fn initialized_input(value: &str, placeholder: &'static str, secret: bool, window: &mut Window, cx: &mut Context<Workspace>) -> Entity<InputState> {
    cx.new(|cx| {
        let mut input = InputState::new(window, cx).placeholder(placeholder);
        if secret { input = input.masked(true); }
        input.set_value(value.to_owned(), window, cx);
        input
    })
}

impl ProxyState {
    pub(super) fn new(settings: ProxySettings, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let mode = settings.mode;
        let host = initialized_input(&settings.host, tr("proxy.host_placeholder"), false, window, cx);
        let port = initialized_input(&if settings.port == 0 { "".into() } else { settings.port.to_string() }, "7890", false, window, cx);
        let username = initialized_input(&settings.username, tr("proxy.username_placeholder"), false, window, cx);
        let password = initialized_input(&settings.password, tr("proxy.password_placeholder"), true, window, cx);
        for field in [&host, &port, &username, &password] {
            cx.subscribe(field, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.proxy.error = None;
                    view.proxy.status = None;
                    cx.notify();
                }
            }).detach();
        }
        Self { saved: settings, mode, host, port, username, password, error: None, status: None }
    }

    fn read(&self, cx: &Context<Workspace>) -> Result<ProxySettings, String> {
        let port_text = self.port.read(cx).value().trim().to_owned();
        let port = if port_text.is_empty() { 0 } else {
            port_text.parse().map_err(|_| tr("proxy.invalid_port").to_owned())?
        };
        Ok(ProxySettings {
            mode: self.mode,
            host: self.host.read(cx).value().trim().to_owned(),
            port,
            username: self.username.read(cx).value().to_string(),
            password: self.password.read(cx).value().to_string(),
        })
    }
}

impl Workspace {
    pub(super) fn open_proxy_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending { return; }
        self.proxy.error = None;
        self.proxy.status = None;
        self.open_modal(ModalContent::Proxy, window, cx);
    }

    fn set_proxy_mode(&mut self, mode: ProxyMode, cx: &mut Context<Self>) {
        self.proxy.mode = mode;
        self.proxy.error = None;
        self.proxy.status = None;
        cx.notify();
    }

    fn apply_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = match self.proxy.read(cx) {
            Ok(settings) => settings,
            Err(error) => { self.proxy.error = Some(error); cx.notify(); return; }
        };
        if let Err(error) = settings.validate() {
            self.proxy.error = Some(error.to_string());
            cx.notify();
            return;
        }
        // Build the new transports before replacing the active ones.
        let new_api = match Config::from_env()
            .map(|config| config.with_proxy(settings.clone()))
            .and_then(Api::new) {
            Ok(api) => api,
            Err(error) => { self.proxy.error = Some(error.to_string()); cx.notify(); return; }
        };
        if let Err(error) = save(&settings) {
            self.proxy.error = Some(error.to_string()); cx.notify(); return;
        }
        let changed = settings != self.proxy.saved;
        self.proxy.saved = settings;
        self.proxy.error = None;
        self.proxy.status = Some(tr("proxy.applied").to_owned());
        self.api = new_api;
        if changed && self.session.is_some() {
            // Existing sockets still reference the previous Api: abort/restart
            // both watchers, then re-fetch the open channel's snapshot.
            self.background.transport_changed();
            self.start_global_presence(window, cx);
            self.restore_inactive_accounts(cx);
            if let Some(channel) = self.channel.clone() {
                self.select_channel(channel, window, cx);
            }
            self.resume_floating_voice_chat(window, cx);
        }
        if self.modal.as_ref().is_some_and(|modal| matches!(&modal.content, ModalContent::Proxy)) {
            self.close_modal(window, cx);
        }
        cx.notify();
    }

    fn reset_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.proxy.saved.clone();
        self.proxy.mode = saved.mode;
        self.proxy.host.update(cx, |i,cx| i.set_value(saved.host, window, cx));
        self.proxy.port.update(cx, |i,cx| i.set_value(if saved.port == 0 { String::new() } else { saved.port.to_string() }, window, cx));
        self.proxy.username.update(cx, |i,cx| i.set_value(saved.username, window, cx));
        self.proxy.password.update(cx, |i,cx| i.set_value(saved.password, window, cx));
        self.proxy.error = None; self.proxy.status = None; cx.notify();
    }

    pub(super) fn proxy_action_dock(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let edited = self.proxy.read(cx).map_or(true, |draft| draft != self.proxy.saved);
        let colors = Theme::global(cx).colors;
        let feedback = self.proxy.error.as_deref().map(|message| (message, colors.danger))
            .or_else(|| self.proxy.status.as_deref().map(|message| (message, colors.success)))
            .or_else(|| edited.then_some((tr("proxy.unsaved_changes"), colors.muted_foreground)));
        super::modals::settings_action_dock(cx)
            .when_some(feedback, |dock, (message, color)| {
                dock.child(div().flex_1().min_w(px(120.)).text_sm().text_color(color).child(message.to_owned()))
            })
            .child(Button::new("proxy-reset").ghost().label(tr("common.reset")).disabled(!edited)
                .on_click(cx.listener(|view, _, window, cx| view.reset_proxy(window, cx))))
            .child(Button::new("proxy-apply").primary().label(tr("proxy.apply")).disabled(!edited)
                .on_click(cx.listener(|view, _, window, cx| view.apply_proxy(window, cx))))
    }

    pub(super) fn proxy_dialog_body(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::prelude::*;
        let width = super::modals::modal_inner_width(window, 560.);
        div().flex().flex_col().gap_2().h_full().min_h(px(0.))
            .child(div().id("proxy-scroll").flex_1().min_h(px(0.)).overflow_y_scroll().overflow_x_hidden()
                .child(div().w(px(width)).child(self.proxy_body(cx))))
            .child(self.proxy_action_dock(cx))
    }

    pub(super) fn proxy_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let custom = matches!(self.proxy.mode, ProxyMode::Http | ProxyMode::Socks5);
        div()
            .flex().flex_col().gap_4().min_w(px(0.))
            .child(super::modals::settings_card(tr("proxy.mode"), None, cx)
                .child(super::controls::segmented_control(
                    "proxy-mode",
                    [
                        (tr("proxy.direct"), self.proxy.mode == ProxyMode::Direct),
                        (tr("proxy.system"), self.proxy.mode == ProxyMode::System),
                        ("HTTP", self.proxy.mode == ProxyMode::Http),
                        ("SOCKS5", self.proxy.mode == ProxyMode::Socks5),
                    ], cx, |index, button| {
                        let mode = [ProxyMode::Direct, ProxyMode::System, ProxyMode::Http, ProxyMode::Socks5][index];
                        button.on_click(cx.listener(move |view, _, _, cx| view.set_proxy_mode(mode, cx)))
                    },
                )))
            .when(custom, |body| body.child(
                super::modals::settings_card(tr("proxy.server"), tr("proxy.server_hint"), cx)
                    .child(div().flex().gap_2()
                        .child(div().flex_1().min_w(px(0.))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("proxy.host")))
                            .child(Input::new(&self.proxy.host)))
                        .child(div().w(px(105.))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("proxy.port")))
                            .child(Input::new(&self.proxy.port))))
                    .child(div().flex().gap_2()
                        .child(div().flex_1().min_w(px(0.))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("proxy.username")))
                            .child(Input::new(&self.proxy.username)))
                        .child(div().flex_1().min_w(px(0.))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("proxy.password")))
                            .child(Input::new(&self.proxy.password))))
            ))
            .when(self.proxy.mode == ProxyMode::System, |body| body.child(div().text_sm()
                .text_color(colors.muted_foreground).child(tr("proxy.system_hint"))))
    }
}
