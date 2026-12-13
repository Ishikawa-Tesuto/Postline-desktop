use crate::locale::tr;
use crate::ui::controls::Button;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    actions, div, img, linear_color_stop, linear_gradient, point, px, rems, rgba, AnyElement, App,
    BoxShadow, ClipboardItem, Context, Entity, FocusHandle, IntoElement, KeyBinding,
    MouseButton, ObjectFit, Render, RenderImage, Window,
};
use gpui_component::{
    button::ButtonVariants, input::{Input, InputState}, Disableable, Icon, IconName, Selectable, Theme,
};
use postline_core::Profile;

use super::{
    channel_layout::LayoutDialog,
    motion::{self, Motion},
    server_settings::ServerSettings,
    Workspace,
};
use crate::{
    appearance::{AppearancePreferences, ThemeChoice},
    server_icons::{action_icon, decode_banner, initial, ADD, BELL, CHAT, IMAGE, JOIN, MONITOR, PEOPLE},
};

const SETTINGS_WIDTH: f32 = 1080.0;

const MODAL_CONTEXT: &str = "PostlineModal";

actions!(
    postline_modal,
    [
        DismissModal,
        ConfirmModal,
        NextModalControl,
        PreviousModalControl
    ]
);

pub(crate) fn init(cx: &mut App) {
    super::profiles::init(cx);
    super::account_popover::init(cx);
    super::home::init(cx);
    super::channel_list::init(cx);
    super::profiles::init_mini(cx);
    super::inbox::init(cx);
    cx.bind_keys([
        KeyBinding::new("escape", DismissModal, Some(MODAL_CONTEXT)),
        KeyBinding::new("enter", ConfirmModal, Some(MODAL_CONTEXT)),
        KeyBinding::new("tab", NextModalControl, Some(MODAL_CONTEXT)),
        KeyBinding::new("shift-tab", PreviousModalControl, Some(MODAL_CONTEXT)),
    ]);
}

pub(super) struct OpenModal {
    pub(super) content: ModalContent,
    pub(super) focus: FocusHandle,
    restore_focus: Option<FocusHandle>,
    // Return to the exact user-settings tab that opened a nested modal.
    // None means the modal was opened directly, outside settings.
    pub(super) return_to_settings: Option<SettingsTab>,
    pub(super) sequence: usize,
    motion: Motion,
    pub(super) settings_nav_open: bool,
}

impl OpenModal {
    pub(super) fn is_closing(&self) -> bool { self.motion.closing() }
}

pub(super) enum ModalContent {
    ServerAction,
    RulesChannel,
    Search,
    EmbedEditor,
    CameraPreview(super::voice::video::CameraPreview),
    ScreenPicker(super::voice::video::ScreenPicker),
    ThemeWorkshop,
    ServerSettings(ServerSettings),
    Layout(LayoutDialog),
    DeleteMessage(u64),
    ServerRemoval(super::server_settings::ServerRemoval),
    Settings(SettingsTab),
    Proxy,
    ReactiveImages {
        group_name: Entity<InputState>,
        user_id: Entity<InputState>,
        set_name: Entity<InputState>,
    },
    ManageAccounts,
    Profile {
        card: Entity<ProfileCard>,
        own: bool,
        user_id: String,
        scope: super::profiles::ProfileScope,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    Appearance,
    Language,
    Chat,
    VoiceVideo,
    RichPresence,
    Plugins,
    Network,
    Notifications,
    Account,
    Security,
    About,
}

impl SettingsTab {
    const PREFERENCES: [Self; 5] = [
        Self::Appearance,
        Self::Language,
        Self::Chat,
        Self::Notifications,
        Self::VoiceVideo,
    ];
    const ACCOUNT: [Self; 2] = [Self::Account, Self::Security];
    const ACTIVITY: [Self; 1] = [Self::RichPresence];
    const ADVANCED: [Self; 3] = [Self::Network, Self::Plugins, Self::About];

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-appearance",
            Self::Language => "settings-language",
            Self::Chat => "settings-chat",
            Self::VoiceVideo => "settings-voice-video",
            Self::RichPresence => "settings-rich-presence",
            Self::Plugins => "settings-plugins",
            Self::Network => "settings-network",
            Self::Notifications => "settings-notifications",
            Self::Account => "settings-account",
            Self::Security => "settings-security",
            Self::About => "settings-about",
        }
    }

    pub(super) fn from_nav_id(id: &str) -> Option<Self> {
        Self::ACCOUNT.into_iter()
            .chain(Self::PREFERENCES)
            .chain(Self::ACTIVITY)
            .chain(Self::ADVANCED)
            .find(|tab| tab.id() == id)
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Appearance => IMAGE,
            Self::Language => crate::server_icons::LANGUAGE,
            Self::Chat => CHAT,
            Self::VoiceVideo => crate::server_icons::VOICE,
            Self::RichPresence => MONITOR,
            Self::Plugins => crate::server_icons::EMBED,
            Self::Network => crate::server_icons::SHIELD,
            Self::Notifications => BELL,
            Self::Account => PEOPLE,
            Self::Security => MONITOR,
            Self::About => crate::server_icons::MAIL,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => tr("common.appearance"),
            Self::Language => tr("common.language"),
            Self::Chat => tr("settings.chat"),
            Self::VoiceVideo => tr("voice.settings_title"),
            Self::RichPresence => tr("activity.title"),
            Self::Plugins => tr("plugins.title"),
            Self::Network => tr("proxy.network"),
            Self::Notifications => tr("common.notifications"),
            Self::Account => tr("settings.account"),
            Self::Security => tr("settings.security"),
            Self::About => tr("settings.about"),
        }
    }
}

pub(super) fn settings_nav_button(label: &'static str) -> crate::ui::controls::Button {
    super::controls::navigation_row(label, label)
        .w_full()
        .justify_start()
}

pub(super) fn settings_icon_nav_button(
    label: &'static str,
    icon: &'static str,
) -> crate::ui::controls::Button {
    super::controls::row_button(label)
        .w_full()
        .justify_start()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .min_w(px(0.))
                .child(action_icon(icon).size(px(17.)))
                .child(div().flex_1().min_w(px(0.)).text_sm().child(label)),
        )
}

fn user_settings_nav_button(
    tab: SettingsTab,
    selected: SettingsTab,
    busy: bool,
    cx: &Context<Workspace>,
) -> crate::ui::controls::Button {
    super::controls::row_button(tab.id())
        .w_full()
        .justify_start()
        .selected(tab == selected)
        .disabled(busy)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .min_w(px(0.))
                .child(action_icon(tab.icon()).size(px(17.)))
                .child(div().min_w(px(0.)).flex_1().text_sm().child(tab.label())),
        )
        .on_click(cx.listener(move |view, _, window, cx| {
            if let Some(OpenModal {
                content: ModalContent::Settings(active),
                settings_nav_open,
                ..
            }) = &mut view.modal
            {
                *settings_nav_open = false;
                if *active == tab {
                    cx.notify();
                    return;
                }
                *active = tab;
                view.clear_microphone_test(cx);
                if view.context_menu.as_ref().is_some_and(|menu| matches!(menu.kind, super::menus::MenuKind::VoiceDevices { .. })) {
                    view.dismiss_context_menu_now(window, cx);
                }
                if tab == SettingsTab::Notifications {
                    view.notifications.selected = None;
                    if !view.notifications.loaded {
                        view.load_notifications(cx);
                    }
                }
                if tab == SettingsTab::Security {
                    view.load_security_sessions(true, window, cx);
                }
                if tab == SettingsTab::VoiceVideo {
                    view.refresh_voice_devices(cx);
                }
                if tab == SettingsTab::Account {
                    view.load_account_settings(window, cx);
                }
                cx.notify();
            }
        }))
}

fn settings_nav_heading(label: &'static str, cx: &App) -> impl IntoElement {
    div()
        .px_2()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(Theme::global(cx).colors.muted_foreground)
        .child(label)
}

pub(super) fn settings_page_intro(
    title: impl Into<gpui::SharedString>,
    description: impl Into<Option<&'static str>>,
    cx: &App,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(px(0.))
        .pb_1()
        .child(
            div()
                .text_xl()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .when_some(description.into(), |intro, description| intro.child(
            div()
                .text_sm()
                .text_color(Theme::global(cx).colors.muted_foreground)
                .child(description),
        ))
}

pub(super) fn settings_card(
    title: impl Into<gpui::SharedString>,
    description: impl Into<Option<&'static str>>,
    cx: &App,
) -> gpui::Div {
    let theme = Theme::global(cx);
    div()
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .flex_shrink_0()
        .overflow_hidden()
        .gap_3()
        .p_4()
        .rounded(crate::appearance::themes::ThemeLibrary::frame_radius(cx, theme.radius))
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.sidebar)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title.into()),
                )
                .when_some(description.into(), |header, description| header.child(
                    div()
                        .text_sm()
                        .text_color(theme.colors.muted_foreground)
                        .child(description),
                )),
        )
}

/// Mirrors the outer modal p-4, its 1/16-rem border and inner p-4.
/// The result is a definite logical-pixel width for scrollable content.
pub(super) fn modal_inner_width(window: &Window, nominal_width: f32) -> f32 {
    modal_inner_width_for(f32::from(window.viewport_size().width), f32::from(window.rem_size()), nominal_width)
}

// The workshop changes the active rem size while it is open. Measure its
// frame and its contents in the same logical pixels across theme switches.
pub(super) const WORKSHOP_WIDTH: f32 = 1280.;
pub(super) fn workshop_inner_width(window: &Window) -> f32 {
    modal_inner_width_for(f32::from(window.viewport_size().width), 16., WORKSHOP_WIDTH)
}

fn modal_inner_width_for(viewport: f32, rem: f32, nominal: f32) -> f32 {
    ((viewport - 2. * rem).min(nominal * rem / 16.) - 2.125 * rem).max(0.)
}

fn settings_wide(width: f32, rem: f32) -> bool {
    width >= 205. + rem * 0.75 + 400. + rem * 0.5
}

pub(super) fn settings_content_width(width: f32, rem: f32) -> f32 {
    let sidebar = if settings_wide(width, rem) { 205. + rem * 0.75 } else { 0. };
    (width - sidebar - rem * 0.5).max(0.)
}

pub(super) fn entity_settings(
    tabs: Option<impl IntoElement>,
    body: impl IntoElement,
    width: f32,
    window: &Window,
    cx: &Context<Workspace>,
) -> impl IntoElement {
    entity_settings_with_footer(tabs, body, None, width, window, cx)
}

/// The action dock is a sibling of the scroll viewport, not a child of it.
pub(super) fn settings_action_dock(cx: &Context<Workspace>) -> gpui::Div {
    let theme = Theme::global(cx);
    // Keep the border inside its parent's paint bounds even when scaled or
    // when the dock wraps. The bottom clearance also separates it from the
    // rounded modal frame. Only the scrolling pane owns a content mask.
    div().w_full().min_w(px(0.)).flex().flex_wrap().justify_end().items_center().gap_2()
        .mb_1().p_2().rounded(theme.radius).border_1().border_color(theme.colors.border)
        .bg(theme.colors.sidebar).flex_shrink_0()
}

pub(super) fn entity_settings_with_footer(
    tabs: Option<impl IntoElement>, body: impl IntoElement, footer: Option<AnyElement>,
    width: f32, window: &Window, cx: &Context<Workspace>,
) -> impl IntoElement {
    let theme = Theme::global(cx);
    let has_tabs = tabs.is_some();
    let framed = has_tabs || footer.is_some();
    let rem = f32::from(window.rem_size());
    let gap = rem * 0.75;
    // Reserve room for actual form controls before keeping a sidebar.
    let wide = has_tabs && settings_wide(width, rem);
    let nav_width = if wide { 205. } else { width };
    let pane_width = if wide { width - nav_width - gap } else { width };
    let content_width = if has_tabs { settings_content_width(width, rem) } else if framed { (width - rem * 0.5).max(0.) } else { width };
    let compact_tabs_height = (f32::from(window.viewport_size().height) * 0.23).min(160.);
    div()
        .w(px(width)).min_w(px(0.)).flex().gap_3()
        .when(framed, |shell| shell.h_full().min_h(px(0.)))
        .when(!wide, |shell| shell.flex_col())
        .when_some(tabs, |shell, tabs| {
            shell.child(
                div().id("entity-settings-tabs")
                    .w(px(nav_width)).flex_shrink_0().min_h(px(0.))
                    .when(wide, |pane| pane.h_full())
                    .when(!wide, |pane| pane.max_h(px(compact_tabs_height)))
                    .overflow_y_scroll().overflow_x_hidden()
                    .p_3().rounded(theme.radius).border_1()
                    .border_color(theme.colors.border).bg(theme.colors.sidebar)
                    .child(div().w(px((nav_width - 1.5 * rem - 2.).max(0.)))
                        .flex().flex_col().flex_shrink_0().child(tabs)),
            )
        })
        .child(
            div().w(px(pane_width)).min_w(px(0.)).min_h(px(0.))
                .when(wide, |pane| pane.h_full().flex_shrink_0())
                .when(framed && !wide, |pane| pane.flex_1())
                .flex().flex_col().gap_2()
                .child(div().id("entity-settings-body").w_full().min_w(px(0.))
                    .when(framed, |pane| pane.flex_1().min_h(px(0.)).overflow_y_scroll().overflow_x_hidden().pr_2().pb_3())
                    .flex().flex_col()
                    .child(div().w(px(content_width)).min_w(px(content_width))
                        .flex().flex_col().flex_shrink_0().child(body)))
                .children(footer),
        )
}

impl Workspace {
    pub(super) fn open_modal(
        &mut self,
        content: ModalContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_system_screen_picker(cx);
        self.clear_microphone_test(cx);
        let refresh_voice = matches!(&content, ModalContent::Settings(SettingsTab::VoiceVideo));
        // Opening a child of Settings remembers where to return. Keep the
        // origin through further nested modals, but never when explicitly
        // opening another Settings screen from elsewhere in the app.
        let return_to_settings = if matches!(&content, ModalContent::Settings(_)) {
            None
        } else {
            self.modal
                .as_ref()
                .and_then(|previous| match &previous.content {
                    ModalContent::Settings(tab) => Some(*tab),
                    _ => previous.return_to_settings,
                })
        };
        self.dismiss_mini_profile_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.presence_menu_open = false;
        self.dismiss_inbox_now(window, cx);
        self.close_context_menu(window, cx);
        self.search.quick_open = false;
        self.profile_popover = None;
        self.profile_editor = None;
        self.embed_editor = None;
        self.discard_artwork_editor(window);
        self.artwork_loading = false;
        self.artwork_error = None;
        self.modal_sequence += 1;
        let restore_focus = match self.modal.take() {
            Some(previous) => previous.restore_focus,
            None => window.focused(cx),
        };
        let focus = cx.focus_handle();
        focus.focus(window);
        self.modal = Some(OpenModal {
            content,
            focus,
            restore_focus,
            return_to_settings,
            sequence: self.modal_sequence,
            settings_nav_open: false,
            motion: Motion::themed(
                cx, crate::appearance::themes::MotionKind::Modals,
                cx.global::<AppearancePreferences>().options.animate_modals,
                165,
                135,
            ),
        });
        if refresh_voice {
            self.refresh_voice_devices(cx);
        }
        cx.notify();
    }

    pub(super) fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.artwork {
            if !editor.pending {
                self.discard_artwork_editor(window);
                self.artwork_error = None;
                if let Some(modal) = &self.modal {
                    modal.focus.focus(window);
                }
                cx.notify();
            }
            return;
        }
        if self.profile_popover.is_some() {
            self.close_profile_popover(window, cx);
            return;
        }
        if self.profile_editor.is_some() && !self.profile_busy() && self.artwork.is_none() {
            if self.block_close_for_profile_draft(cx) { return; }
            self.profile_editor = None;
            cx.notify();
            return;
        }
        if self.server_action_pending
            || self.delete_pending
            || self.server_removal_pending()
            || self.server_settings_pending()
            || self.layout_dialog_pending()
            || self.profile_busy()
            || self.embed_busy()
        {
            return;
        }
        if self.dismiss_color_picker(cx) { return; }
        let settings_width = if matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::ServerSettings(_))) {
            super::server_settings::SERVER_SETTINGS_WIDTH
        } else { SETTINGS_WIDTH };
        if !settings_wide(modal_inner_width(window, settings_width), f32::from(window.rem_size())) {
            if let Some(modal) = self.modal.as_mut().filter(|modal| modal.settings_nav_open) {
                modal.settings_nav_open = false;
                cx.notify();
                return;
            }
        }
        if matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::ThemeWorkshop))
            && self.dismiss_theme_editor(window, cx)
        {
            return;
        }
        if let Some(ModalContent::ServerSettings(settings)) =
            self.modal.as_mut().map(|modal| &mut modal.content) {
            if settings.block_close_for_unsaved_changes(cx) {
                cx.notify();
                return;
            }
        }
        if self.block_close_for_unsaved_layout(cx) { return; }
        self.cancel_system_screen_picker(cx);
        self.clear_microphone_test(cx);
        let Some(modal) = &mut self.modal else { return };
        if modal.motion.closing() {
            return;
        }
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(duration) = modal.motion.close(animated) else {
            self.finish_modal_close(window, cx);
            return;
        };
        let sequence = modal.sequence;
        modal.focus.focus(window);
        let timer = cx.background_executor().timer(duration);
        cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view
                    .modal
                    .as_ref()
                    .is_some_and(|modal| modal.sequence == sequence)
                {
                    view.finish_modal_close(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_modal_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .modal
            .as_ref()
            .and_then(|modal| modal.return_to_settings)
        {
            // open_modal keeps
            // the original focus-restoration target for when Settings closes.
            self.open_modal(ModalContent::Settings(tab), window, cx);
        } else {
            self.dismiss_modal_now(window, cx);
        }
    }

    // A forced dismissal (logout, navigation to a search result, etc.) must
    // NOT navigate back into Settings.
    pub(super) fn dismiss_modal_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_microphone_test(cx);
        if let Some(modal) = self.modal.take() {
            if self.context_menu.as_ref().is_some_and(|menu| matches!(menu.kind, super::menus::MenuKind::VoiceDevices { .. })) {
                self.dismiss_context_menu_now(window, cx);
            }
            self.discard_artwork_editor(window);
            self.profile_popover = None;
            self.profile_editor = None;
            self.embed_editor = None;
            self.artwork_loading = false;
            self.artwork_error = None;
            self.reset_server_action_form(None);
            self.server_action_drafts = Default::default();
            self.delete_error = None;
            if modal.focus.contains_focused(window, cx) || modal.focus.is_focused(window) {
                if let Some(previous) = modal.restore_focus {
                    previous.focus(window);
                } else {
                    window.blur();
                }
            }
            cx.notify();
        }
    }

    fn cycle_modal_focus(&self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_ref().filter(|modal| !modal.motion.closing()) else {
            return;
        };
        if self.server_action_pending
            || self.delete_pending
            || self.server_removal_pending()
            || self.server_settings_pending()
            || self.layout_dialog_pending()
            || self.profile_busy()
            || self.embed_busy()
        {
            return;
        }
        let mut first = None;
        loop {
            if backwards {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            if modal.focus.contains_focused(window, cx) {
                return;
            }
            let current = window.focused(cx);
            if current.is_none() || first == current {
                modal.focus.focus(window);
                return;
            }
            if first.is_none() {
                first = current;
            }
        }
    }

    pub(super) fn modal_contents(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.modal.as_ref()?;
        if let Some(editor) = &self.artwork {
            return Some(self.artwork_body(editor, window, cx).into_any_element());
        }
        let body = match &modal.content {
            ModalContent::ThemeWorkshop => self.theme_workshop_body(window, cx).into_any_element(),
            ModalContent::EmbedEditor => self
                .embed_editor_body(modal_inner_width(window, 940.), window, cx)
                .into_any_element(),
            ModalContent::CameraPreview(preview) => self.camera_preview_body(preview, cx).into_any_element(),
            ModalContent::ScreenPicker(picker) => self.screen_picker_body(picker, cx).into_any_element(),
            ModalContent::ServerAction => self.server_action_body(cx).into_any_element(),
            ModalContent::RulesChannel => self.rules_channel_body(cx).into_any_element(),
            ModalContent::Search => self.search_body(cx).into_any_element(),
            ModalContent::Layout(dialog) => self.layout_editor_body(dialog, window, cx).into_any_element(),
            ModalContent::ServerSettings(settings) => self
                .server_settings_body(settings, window, cx)
                .into_any_element(),
            ModalContent::Settings(tab) => self.settings_body(*tab, window, cx).into_any_element(),
            ModalContent::Proxy => self.proxy_dialog_body(window, cx).into_any_element(),
            ModalContent::ReactiveImages { group_name, user_id, set_name } => {
                self.obs_body(group_name, user_id, set_name, cx).into_any_element()
            }
            ModalContent::ManageAccounts => self.manage_accounts_body(cx).into_any_element(),
            ModalContent::DeleteMessage(_) => self.delete_message_body(cx).into_any_element(),
            ModalContent::ServerRemoval(removal) => self.server_removal_body(removal, cx).into_any_element(),
            ModalContent::Profile {
                card,
                own,
                user_id,
                scope,
            } => {
                let body = self.profile_body(card, *own, user_id, scope, window, cx);
                if self.profile_editor.is_some() {
                    div().h_full().min_h(px(0.)).flex().flex_col().gap_2()
                        .child(div().id("profile-editor-scroll").flex_1().min_h(px(0.))
                            .overflow_y_scroll().overflow_x_hidden().child(body))
                        .child(self.profile_editor_actions(cx)).into_any_element()
                } else { body.into_any_element() }
            },
        };
        Some(body)
    }

    pub(super) fn modal_layer(
        &self,
        window: &Window,
        surface: gpui::EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.modal.as_ref()?;
        let workshop = self.artwork.is_none() && matches!(modal.content, ModalContent::ThemeWorkshop);
        let framed = self.artwork.is_none()
            && match &modal.content {
                ModalContent::Layout(dialog) => dialog.editing_existing(),
                ModalContent::Profile { .. } => self.profile_editor.is_some(),
                ModalContent::ServerSettings(_)
                | ModalContent::Search
                | ModalContent::Settings(_)
                | ModalContent::EmbedEditor
                | ModalContent::CameraPreview(_)
                | ModalContent::ScreenPicker(_)
                | ModalContent::ThemeWorkshop
                | ModalContent::Proxy
                | ModalContent::ReactiveImages { .. }
                | ModalContent::ManageAccounts => true,
                _ => false,
            };
        // Server actions contain short forms as well as variable-length invite
        // previews. Measure their natural height instead of reserving space
        // for the largest state. The animation still only changes paint.
        let fit_server_content = self.artwork.is_none()
            && matches!(&modal.content, ModalContent::ServerAction | ModalContent::ServerRemoval(_));
        let available_height = (f32::from(window.viewport_size().height)
            - 2. * f32::from(window.rem_size())).max(0.);
        // Other modal dimensions stay constant throughout the animation.
        // Resizing the rem base on every frame reflows controls and text.
        let (title, width, height) = if self.artwork.is_some() {
            (tr("settings.image_editor"), 500.0, 510.0)
        } else {
            match &modal.content {
                ModalContent::ThemeWorkshop => (tr(if self.theme_workshop_editing() { "themes.gallery.editor_title" } else { "settings.theme_workshop" }), WORKSHOP_WIDTH, 820.0),
                ModalContent::EmbedEditor => ("Embed", 940.0, 680.0),
                ModalContent::CameraPreview(_) => (tr("voice.preview"), 600., 490.),
                ModalContent::ScreenPicker(_) => (tr("voice.screen_picker.title"), 600.0, if cfg!(any(target_os = "linux", target_os = "windows")) { 560.0 } else { 460.0 }),
                ModalContent::Search => (tr("common.advanced_search"), 940.0, 690.0),
                ModalContent::ServerAction => match self.server_action {
                    None => (tr("app.add_server"), 420.0, 280.0),
                    Some(action @ super::ServerAction::Join) => (action.title(), 560.0, 470.0),
                    Some(action @ super::ServerAction::Create) => (action.title(), 420.0, 245.0),
                },
                ModalContent::Layout(dialog) => (
                    dialog.action.title(),
                    if dialog.channel_settings() {
                        880.0
                    } else {
                        520.0
                    },
                    dialog.window_height(),
                ),
                ModalContent::ServerSettings(_) => (tr("common.server_settings"), super::server_settings::SERVER_SETTINGS_WIDTH, 700.0),
                ModalContent::RulesChannel => (tr("rules.title"), 750.0, 650.0),
                ModalContent::Settings(_) => (tr("common.settings"), SETTINGS_WIDTH, 780.0),
                ModalContent::Proxy => (tr("proxy.network"), 560.0, 560.0),
                ModalContent::ReactiveImages { .. } => (tr("obs.title"), 940.0, 760.0),
                ModalContent::ManageAccounts => (tr("accounts.manage"), 610.0, 510.0),
                ModalContent::DeleteMessage(_) => (tr("settings.delete_message"), 420.0, 145.0),
                ModalContent::ServerRemoval(removal) => (tr(removal.title()), 460.0, 180.0),
                ModalContent::Profile { own, .. } => (
                    if *own {
                        tr("settings.my_profile")
                    } else {
                        tr("common.profile")
                    },
                    700.0,
                    660.0,
                ),
            }
        };

        let target = match &modal.content {
            ModalContent::Layout(dialog) => dialog.target_name(),
            ModalContent::ServerSettings(settings) => Some(settings.target_name()),
            _ => None,
        };
        let title = target.map_or_else(|| title.to_owned(), |name| format!("{title} · {name}"));
        let colors = Theme::global(cx).colors;
        let radius = Theme::global(cx).radius_lg;
        let closing = modal.motion.closing();
        let progress = if cx.global::<AppearancePreferences>().options.animate_modals {
            modal.motion.frame(window, surface)
        } else {
            1.0
        };
        let can_dismiss = !self.server_action_pending
            && !self.delete_pending
            && !self.server_removal_pending()
            && !self.server_settings_pending()
            && !self.layout_dialog_pending()
            && !self.profile_busy()
            && !(matches!(&modal.content, ModalContent::ThemeWorkshop) && self.workshop_busy(cx));
        let goes_back = modal.return_to_settings.is_some()
            || (matches!(&modal.content, ModalContent::ThemeWorkshop) && self.theme_workshop_editing());
        let focus = modal.focus.clone();
        let (scrim_top, scrim_bottom) = if Theme::global(cx).mode.is_dark() {
            (rgba(0x151019a6), rgba(0x09070ddb))
        } else {
            (rgba(0x3529358c), rgba(0x130d19bc))
        };

        let layer = div()
            .id("postline-modal-layer")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .when(workshop, |layer| layer.p(px(16.)))
            .key_context(MODAL_CONTEXT)
            .track_focus(&focus)
            .tab_group()
            .on_action(cx.listener(|view, _: &DismissModal, window, cx| {
                view.close_modal(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &ConfirmModal, window, cx| {
                if view
                    .modal
                    .as_ref()
                    .is_some_and(|modal| modal.motion.closing())
                {
                    cx.stop_propagation();
                } else if view.artwork.is_some() {
                    view.save_artwork(window, cx);
                    cx.stop_propagation();
                } else if matches!(
                    view.modal.as_ref().map(|modal| &modal.content),
                    Some(ModalContent::ServerAction)
                ) {
                    if view.server_action.is_some() {
                        view.submit_server_action(window, cx);
                    }
                    // The chooser has no default action. Do not send a message
                    // or submit a stale server form behind the modal.
                    cx.stop_propagation();
                } else if matches!(view.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::CameraPreview(_) | ModalContent::ScreenPicker(_))) {
                    // A source must be explicitly confirmed, never start capture on a global Enter.
                    cx.stop_propagation();
                } else if matches!(view.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::ServerRemoval(_))) {
                    // Destructive operations require an explicit button activation.
                    cx.stop_propagation();
                } else if matches!(
                    view.modal.as_ref().map(|modal| &modal.content),
                    Some(ModalContent::ServerSettings(_))
                ) {
                    view.submit_server_settings(window, cx);
                    cx.stop_propagation();
                } else if matches!(
                    view.modal.as_ref().map(|modal| &modal.content),
                    Some(ModalContent::Layout(_))
                ) {
                    view.submit_layout_editor(window, cx);
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|view, _: &NextModalControl, window, cx| {
                view.cycle_modal_focus(false, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &PreviousModalControl, window, cx| {
                view.cycle_modal_focus(true, window, cx);
                cx.stop_propagation();
            }));
        let scrim = div()
            .id("modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(linear_gradient(
                145.0,
                linear_color_stop(scrim_top, 0.0),
                linear_color_stop(scrim_bottom, 1.0),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_modal(window, cx);
                }),
            );
        let panel = div()
            .id("modal-frame")
            .w(rems(width / 16.0))
            .when(!fit_server_content, |panel| panel.h(rems(height / 16.0)))
            .when(workshop, |panel| panel.w(px(width)).h(px(height)))
            .when(fit_server_content, |panel| panel.flex().flex_col())
            .text_base()
            .relative()
            .occlude()
            .overflow_hidden()
            .bg(crate::appearance::wallpaper::Region::Dialog.tint(colors.background, cx))
            .map(|mut frame| {
                let stroke = Some(if workshop { px(1.).into() } else { rems(1.0 / 16.0).into() });
                let edges = &mut frame.style().border_widths;
                edges.top = stroke;
                edges.right = stroke;
                edges.bottom = stroke;
                edges.left = stroke;
                frame.style().box_shadow = Some(vec![BoxShadow {
                    color: rgba(0x05030972).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(36.0),
                    spread_radius: px(0.0),
                }]);
                frame
            })
            .border_color(colors.border)
            .rounded(radius)
            .max_w_full()
            .max_h_full()
            .when(fit_server_content, |panel| panel.max_h(px(available_height)))
            .child(
                div()
                    .w_full()
                    .when(!fit_server_content, |body| body.h_full())
                    .when(fit_server_content, |body| body.flex_initial().min_h(px(0.)))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .flex_shrink_0()
                            .gap_2()
                            .px_4()
                            .py_3()
                            .map(|mut header| {
                                header.style().border_widths.bottom = Some(rems(1.0 / 16.0).into());
                                header
                            })
                            .border_color(colors.border)
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .when(can_dismiss, |header| {
                                header.child(
                                    Button::new("modal-close")
                                        .ghost()
                                        .when(goes_back, |button| {
                                            button.child(div().text_lg().child("←"))
                                        })
                                        .when(!goes_back, |button| {
                                            button.child(Icon::new(IconName::Close).size(rems(1.0)))
                                        })
                                        .tooltip(if goes_back {
                                            tr("common.back")
                                        } else {
                                            tr("common.close")
                                        })
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.close_modal(window, cx);
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("modal-content")
                            .w_full().min_w(px(0.))
                            .flex().flex_col()
                            .when(!fit_server_content, |content| content.flex_1())
                            .when(fit_server_content, |content| content.flex_initial())
                            .min_h(px(0.0))
                            .when(!framed, |content| content.overflow_y_scroll())
                            .p_4()
                            .when(workshop, |content| content.p(px(16.)).overflow_hidden())
                            .children(self.artwork_error.iter().map(|error| {
                                div()
                                    .mb_2()
                                    .text_sm()
                                    .text_color(colors.danger)
                                    .child(error.clone())
                            }))
                            .child(div().w(px(if workshop { workshop_inner_width(window) } else { modal_inner_width(window, width) }))
                                .min_w(px(0.))
                                .when(framed, |content| content.flex_1().min_h(px(0.)).flex().flex_col())
                                .when(!framed, |content| content.flex_shrink_0())
                                .child(self.modal_content_surface.clone())),
                    ),
            )
            .paint_transition(crate::ui::motion::modal_scale(progress), progress);
        let scene = ModalScene {
            layer,
            scrim,
            panel,
            progress,
        };
        Some(
            scene
                .into_element()
                .when(closing, |layer| {
                    layer.child(div().absolute().inset_0().occlude())
                })
                .into_any_element(),
        )
    }

    fn server_chooser_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        let options = [
            ("server-choose-join", super::ServerAction::Join, JOIN, "app.join_server_hint"),
            ("server-choose-create", super::ServerAction::Create, ADD, "app.create_server_hint"),
        ];
        div().w_full().min_w(px(0.)).flex().flex_col().gap_3()
            .children(options.into_iter().map(|(id, action, icon, hint)| {
                Button::new(id).row()
                    .disabled(self.server_action_pending)
                    .child(div().flex_shrink_0().child(action_icon(icon).size(px(20.))))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap_1()
                        .child(div().font_weight(gpui::FontWeight::MEDIUM).child(action.title()))
                        .child(div().text_sm().text_color(colors.muted_foreground).child(tr(hint))))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.choose_server_action(action, window, cx);
                    }))
            }))
    }

    fn server_action_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.server_action.is_none() {
            return self.server_chooser_body(cx);
        }
        let colors = Theme::global(cx).colors;
        let pending = self.server_action_pending;
        let join = matches!(self.server_action, Some(super::ServerAction::Join));
        let preview = if join { self.server_action_preview.as_ref() } else { None };
        let label = if join && preview.is_none() {
            tr("invitations.preview")
        } else {
            self.server_action.map(|action| action.confirmation()).unwrap_or(tr("settings.confirm"))
        };
        let mut body = div().flex().flex_col().gap_3();
        if let Some(invite) = preview {
            body = body.child(
                div().flex().flex_col().gap_2().p_3()
                    .border_1().border_color(colors.border)
                    .rounded(Theme::global(cx).radius)
                    .child(div().flex().items_center().gap_3()
                        .child(div().size(px(46.0))
                            .rounded(Theme::global(cx).radius)
                            .overflow_hidden().bg(colors.sidebar)
                            .flex().items_center().justify_center()
                            .child(self.server_action_preview_icon.clone().map_or_else(
                                || div().text_lg().child(initial(&invite.server_name)).into_any_element(),
                                |icon| img(icon).size_full().rounded(Theme::global(cx).radius).object_fit(ObjectFit::Cover).into_any_element()
                            )))
                        .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(invite.server_name.clone())))
                    .child(div().text_sm().text_color(colors.muted_foreground)
                        .child(if invite.kind == "official" {
                            tr("invitations.official").to_owned()
                        } else { tr("invitations.ordinary").to_owned() }))
                    .when(invite.requirements.rules.required, |panel| panel.child(
                        div().text_sm().child(tr("invitations.requires_rules"))))
                    .when(invite.requirements.approval_required, |panel| panel.child(
                        div().text_sm().child(tr("invitations.requires_approval"))))
                    .when(invite.requirements.questionnaire.required, |panel| panel.child(
                        div().text_sm().child(tr("invitations.requires_questionnaire"))))
                    .when(invite.account_state.already_member, |panel| panel.child(
                        div().text_sm().child(tr("invitations.already_member"))))
                    .when_some(invite.destination_channel.as_ref(), |panel, channel| panel.child(
                        div().text_sm().child(format!("# {}", channel.name))))
            );
            if invite.requirements.rules.required {
                body = body.child(self.invite_rules_body(cx));
            }
            body = body.child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM)
                .child(tr("invitations.account")));
            let selected_id = self.session.as_ref().map(|s| s.user.id.as_str());
            body = body.child(
                div().flex().flex_col().gap_1()
                    .when_some(self.session.as_ref(), |list, session| list.child(
                        super::controls::navigation_row("invite-current-account", session.user.label().to_owned())
                            .selected(true).disabled(true)
                    ))
                    .children(self.saved_accounts.iter().enumerate()
                        .filter(|(_, account)| selected_id != Some(account.user_id.as_str()))
                        .map(|(index, account)| {
                            let id = account.user_id.clone();
                            let label = format!("{} · @{}", account.display_name, account.username);
                            super::controls::navigation_row(("invite-account", index), label)
                                .disabled(pending)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.select_invite_account(&id, window, cx)
                                }))
                        }))
            );
        } else {
            body = body.child(Input::new(&self.server_entry).disabled(pending));
        }
        body = body.children(self.server_action_error.iter().cloned().map(|error|
            div().text_sm().text_color(colors.danger).child(error)
        ));
        body.child(
            div().flex().flex_wrap().justify_end().gap_2()
                .when(preview.is_some(), |actions| actions.child(
                    Button::new("server-invite-edit")
                        .label(tr("invitations.change_link"))
                        .disabled(pending)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.server_action_preview = None;
                            view.server_action_preview_icon = None;
                            view.server_action_rules = None;
                            view.server_action_rules_loading = false;
                            view.server_action_rules_accepted = false;
                            view.server_action_error = None;
                            cx.notify();
                        }))
                ))
                .child(Button::new("server-cancel")
                    .label(tr(if self.server_action_from_chooser { "common.back" } else { "common.cancel" }))
                    .disabled(pending).on_click(cx.listener(|view, _, window, cx| {
                        if view.server_action_from_chooser {
                            view.back_to_server_chooser(window, cx);
                        } else {
                            view.close_modal(window, cx);
                        }
                    })))
                .child(Button::new("server-confirm").primary()
                    .label(if pending { tr("settings.working") } else { label })
                    .disabled(pending || preview.is_some_and(|p|
                        p.requirements.questionnaire.required || p.requirements.approval_required ||
                        (p.requirements.rules.required &&
                         (!self.server_action_rules_accepted || self.server_action_rules.is_none()))))
                    .on_click(cx.listener(|view, _, window, cx| view.submit_server_action(window, cx))))
        )
        .when(preview.is_some_and(|p| p.requirements.questionnaire.required
            || p.requirements.approval_required), |body| {
                body.child(div().text_sm().text_color(colors.muted_foreground)
                    .child(tr("invitations.onboarding_pending")))
        })
    }

    pub(super) fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.as_ref().is_some_and(|modal| matches!(modal.content, ModalContent::Settings(_))) {
            self.close_modal(window, cx);
            return;
        }
        if !self.server_action_pending {
            self.open_modal(ModalContent::Settings(SettingsTab::Appearance), window, cx);
        }
    }

    pub(super) fn settings_navigation(
        &self, list: AnyElement, label: &'static str, width: f32, window: &Window, cx: &Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        if settings_wide(width, f32::from(window.rem_size())) {
            return (list, None);
        }
        let open = self.modal.as_ref().is_some_and(|modal| modal.settings_nav_open);
        let button = super::controls::row_button("settings-section-picker")
            .w_full().justify_between().selected(open)
            .child(div().min_w(px(0.)).truncate().child(if open { tr("settings.choose_section") } else { label }))
            .child(div().flex_shrink_0().child(if open { "▴" } else { "▾" }))
            .on_click(cx.listener(|view, _, _, cx| {
                if let Some(modal) = &mut view.modal {
                    modal.settings_nav_open = !modal.settings_nav_open;
                    cx.notify();
                }
            }))
            .into_any_element();
        (button, open.then_some(list))
    }

    fn settings_body(&self, selected: SettingsTab, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let started = std::time::Instant::now();
        let colors = Theme::global(cx).colors;
        let busy = self.profile_busy();
        let groups: [(_, &[SettingsTab]); 4] = [
            (tr("settings.category_account"), &SettingsTab::ACCOUNT),
            (tr("settings.category_preferences"), &SettingsTab::PREFERENCES),
            (tr("settings.category_activity"), &SettingsTab::ACTIVITY),
            (tr("settings.category_advanced"), &SettingsTab::ADVANCED),
        ];
        let tabs = div().flex().flex_col().gap_4().children(groups.map(|(label, tabs)| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(settings_nav_heading(label, cx))
                .children(tabs.iter().copied().map(|tab| user_settings_nav_button(tab, selected, busy, cx)))
        }));

        let width = modal_inner_width(window, SETTINGS_WIDTH);
        let (tabs, picker) = self.settings_navigation(tabs.into_any_element(), selected.label(), width, window, cx);
        if let Some(picker) = picker {
            return entity_settings_with_footer(Some(tabs), picker, None, width, window, cx)
                .into_any_element();
        }

        let preferences = cx.global::<AppearancePreferences>();
        let options = preferences.options;
        let save_error = preferences.save_error;
        let content = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_page_intro(selected.label(), None, cx));
        let content = match selected {
            SettingsTab::Language => content
                .child(settings_card(tr("settings.language_list"), Some(tr("settings.language_applies_immediately")), cx)
                    .children(crate::locale::Language::ALL.iter().copied().enumerate().map(|(index, language)| {
                        let current = language == options.language;
                        super::controls::row_button(("setting-language", index))
                            .w_full()
                            .justify_between()
                            .selected(current)
                            .child(div().text_sm().child(language.label()))
                            .when(current, |button| button.child(div().text_xs().child("✓")))
                            .on_click(cx.listener(move |view, _, window, cx| view.change_language(language, window, cx)))
                    }))),
            SettingsTab::Appearance => content
                .child(
                    settings_card(tr("settings.app_theme"), None, cx)
                        .child(super::controls::segmented_control(
                            "settings-theme",
                            ThemeChoice::ALL
                                .map(|choice| (choice.label(), choice == preferences.choice)),
                            cx,
                            |index, button| {
                                let choice = ThemeChoice::ALL[index];
                                button.on_click(cx.listener(move |_, _, window, cx| {
                                    AppearancePreferences::set(choice, window, cx);
                                    cx.notify();
                                }))
                            },
                        ))
                        .child(controls_workshop_entry(cx)),
                )
                .child(self.wallpaper_card(cx))
                .child(
                    settings_card(
                        tr("settings.interface_section"),
                        None,
                        cx,
                    )
                    .child(
                        settings_toggle(
                            "modal-motion",
                            tr("settings.interface_animations"),
                            options.animate_modals,
                            cx,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            AppearancePreferences::set_options(cx, |updated| {
                                updated.animate_modals = !options.animate_modals
                            });
                            cx.notify();
                        })),
                    ),
                ),
            SettingsTab::Chat => content.child(
                settings_card(tr("settings.input"), None, cx)
                    .child(
                        settings_toggle(
                            "enter-sends",
                            tr("settings.send_on_enter"),
                            options.enter_sends,
                            cx,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            AppearancePreferences::set_options(cx, |updated| {
                                updated.enter_sends = !options.enter_sends
                            });
                            cx.notify();
                        })),
                    )
                    .child(div().text_sm().text_color(colors.muted_foreground).child(
                        if options.enter_sends {
                            tr("settings.chat_keys_enter_sends")
                        } else if cfg!(target_os = "macos") {
                            tr("settings.chat_keys_command_sends")
                        } else {
                            tr("settings.chat_keys_control_sends")
                        },
                    )),
            ).child(
                settings_card(tr("chat_tools.tabs"), Some(tr("chat_tools.tabs_help")), cx)
                    .child(settings_toggle("chat-tabs", tr("chat_tools.show_tabs"), options.chat_tabs, cx)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_chat_tabs(cx)))),
            ),
            SettingsTab::Notifications => content.child(self.notifications_body(cx)),
            SettingsTab::VoiceVideo => content.child(self.voice_video_body(cx)),
            SettingsTab::RichPresence => content.child(self.desktop_activity_body(cx)),
            SettingsTab::Plugins => content.child(self.plugins_body(cx)),
            SettingsTab::Network => content.child(self.proxy_body(cx)),
            SettingsTab::Security => content.child(self.security_body(cx)),
            SettingsTab::Account => content.child(self.account_settings_body(cx)),
            SettingsTab::About => content.child(self.about_body(cx)),
        };

        let footer = (selected == SettingsTab::Network).then(|| self.proxy_action_dock(cx).into_any_element());
        let result = entity_settings_with_footer(
            Some(tabs),
            motion::reveal(
                content.when(save_error, |body| {
                    body.child(
                        div()
                            .text_sm()
                            .text_color(colors.danger)
                            .child(tr("settings.could_not_save_settings")),
                    )
                }),
                ("settings-tab", selected as usize),
                options.animate_modals,
                cx,
            ),
            footer,
            width,
            window,
            cx,
        )
        .into_any_element();
        if started.elapsed().as_millis() >= 8 {
            static PERF_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *PERF_ENABLED.get_or_init(|| std::env::var_os("POSTLINE_PERF_DEBUG").is_some()) {
                eprintln!("[Postline][Perf] Settings UI building: {} ms", started.elapsed().as_millis());
            }
        }
        result
    }

    fn profile_body(
        &self,
        card: &Entity<ProfileCard>,
        own: bool,
        user_id: &str,
        scope: &super::profiles::ProfileScope,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let user_id = user_id.to_owned();
        let editing = self.profile_editor.is_some();
        let friend_button = (!own).then(|| self.profile_friend_button(&user_id, card, cx)).flatten();
        let width = modal_inner_width(window, 700.);
        let wide = width >= super::profiles::PROFILE_WIDTH + 220. + f32::from(window.rem_size());
        let activity = (!editing).then(|| card.read(cx).profile_activity_body(false, cx)).flatten();
        let (activity_side, activity_inline) = if wide { (activity, None) } else { (None, activity) };
        let profile_width = if activity_side.is_some() { super::profiles::PROFILE_WIDTH } else { width };
        let avatar_action_top = px(profile_width / super::profiles::PROFILE_BANNER_ASPECT_RATIO + 12.);
        div().w(px(width))
            .flex()
            .flex_wrap()
            .items_start()
            .gap_4()
            .child(
                div()
                    .w(px(profile_width))
                    .max_w_full()
                    .min_w(px(0.))
                    .rounded(Theme::global(cx).radius)
                    .overflow_hidden()
                    .bg(colors.sidebar)
                    .pb_4()
                    .child(div().relative().child(card.clone()).when(
                        own && !scope.selected,
                        |identity| {
                            identity
                                .child(
                                    div().absolute().top_2().right_2().child(
                                        super::controls::icon_action(
                                            "choose-profile-banner",
                                            tr("common.change_banner"),
                                            crate::server_icons::IMAGE,
                                        )
                                        .bg(colors.background)
                                        .disabled(self.artwork_loading || self.profile_busy())
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.choose_artwork(
                                                    super::artwork::ArtworkTarget::ProfileBanner,
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ),
                                    ),
                                )
                                .child(
                                    div().absolute().left(px(72.)).top(avatar_action_top).child(
                                        super::controls::icon_action(
                                            "choose-avatar",
                                            tr("settings.change_avatar"),
                                            crate::server_icons::IMAGE,
                                        )
                                        .bg(colors.background)
                                        .disabled(self.artwork_loading || self.profile_busy())
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.choose_artwork(
                                                    super::artwork::ArtworkTarget::Avatar,
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ),
                                    ),
                                )
                        },
                    ))
                    .child(
                        div()
                            .px_4()
                            .pt_3()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when_some(
                                scope.server.as_ref().filter(|_| scope.selected),
                                |body, (_, name)| {
                                    body.child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(name.clone()),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(own && !editing, |row| {
                                        row.child(
                                            super::controls::labelled_action(
                                                "open-profile-editor", tr("common.edit_profile"),
                                            ).primary()
                                            .on_click(
                                                cx.listener(|view, _, window, cx| {
                                                    view.open_profile_editor(window, cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .when(!own, |row| {
                                        row.child(
                                            super::controls::labelled_action(
                                                "profile-message", tr("common.message"),
                                            ).primary()
                                            .disabled(self.social_busy())
                                            .on_click(
                                                cx.listener(move |view, _, window, cx| {
                                                    view.open_direct_message(
                                                        user_id.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                }),
                                            ),
                                        )
                                    })
                                    .children(friend_button)
                                    .child(
                                        super::controls::icon_action(
                                            "profile-more",
                                            tr("settings.more"),
                                            crate::server_icons::MORE,
                                        )
                                        .disabled(editing)
                                        .on_click(
                                            cx.listener(
                                                |view, event: &gpui::ClickEvent, window, cx| {
                                                    view.open_profile_popover(
                                                        false,
                                                        super::controls::menu_position(event),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            ),
                                        ),
                                    ),
                            )
                            .child(if editing {
                                self.profile_editor_body(cx)
                            } else {
                                self.profile_details(card, scope, cx)
                            })
                            .children(activity_inline),
                    ),
            )
            .children(activity_side.map(|panel| {
                div().id("profile-activity").flex_1().min_w(px(220.)).child(panel)
            }))
            .children(self.social_error().map(|error| {
                div()
                    .w_full()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.to_owned())
            }))
    }

    pub(super) fn show_global_profile(
        &mut self,
        user_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server = self.server.as_ref().map(|server| server.id.as_str());
        self.open_profile(super::profiles::ProfileTarget::new(user_id, server), false, None, window, cx);
    }

    pub(super) fn show_profile(
        &mut self,
        target: super::profiles::ProfileTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_profile(target, true, None, window, cx);
    }

    pub(super) fn open_profile(
        &mut self,
        target: super::profiles::ProfileTarget,
        prefer_server: bool,
        previous_scope: Option<super::profiles::ProfileScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server_action_pending
            || self.delete_pending
            || self.server_removal_pending()
            || self.server_settings_pending()
            || self.layout_dialog_pending()
            || self.profile_busy()
            || self.embed_busy()
        {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let own = target.user == session.user.id;
        let server = self.profile_server_context(&target);
        let selected = prefer_server && server.is_some();
        self.clear_social_feedback();
        let card = self.profile_card_for(&target, false, cx);
        let reused = previous_scope.is_some();
        let scope = previous_scope.unwrap_or_else(|| super::profiles::ProfileScope::new(server));
        let user_id = target.user;
        self.open_modal(
            ModalContent::Profile {
                card: card.clone(),
                own,
                user_id: user_id.clone(),
                scope,
            },
            window,
            cx,
        );

        if selected {
            self.select_profile_scope(true, cx);
        }
        if !reused || card.read(cx).result.as_ref().is_some_and(Result::is_err) {
            self.refresh_profile_card(user_id, card, session, cx);
        } else {
            self.watch_profile_activity(user_id, &card, session, cx);
        }
    }

    fn watch_profile_activity(
        &mut self,
        user_id: String,
        card: &Entity<ProfileCard>,
        session: postline_core::Session,
        cx: &mut Context<Self>,
    ) {
        if !card.update(cx, |card, _| !std::mem::replace(&mut card.activity_polling, true)) {
            return;
        }
        let card = card.downgrade();
        let account = self.account_revision;
        let api = self.api.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            let mut supported = false;
            loop {
                let request = runtime.spawn({
                    let (api, session, user_id) = (api.clone(), session.clone(), user_id.clone());
                    async move { api.profile_activity(&session, &user_id).await }
                });
                let result = request.await.ok().and_then(Result::ok);
                supported |= result.is_some();
                let visible = view.update(cx, |view, cx| {
                    if view.account_revision != account { return false; }
                    let Some(card) = card.upgrade() else { return false; };
                    let id = card.entity_id();
                    let visible = view.mini_profile.as_ref().is_some_and(|mini| mini.uses_card(id))
                        || view.modal.as_ref().is_some_and(|modal| {
                            matches!(&modal.content, ModalContent::Profile { card, .. } if card.entity_id() == id)
                        });
                    let polling = visible && supported;
                    let changed = card.update(cx, |card, cx| {
                        card.activity_polling = polling;
                        if let Some(activity) = result.filter(|activity| card.activity != *activity) {
                            card.activity = activity;
                            cx.notify();
                            true
                        } else if card.activity.activity.as_ref().is_some_and(|activity| {
                            activity.expires_at <= chrono::Utc::now().timestamp_millis()
                        }) {
                            card.activity.activity = None;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    });
                    if visible && changed { cx.notify(); }
                    polling
                }).unwrap_or(false);
                if !visible { break; }
                cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
            }
        }).detach();
    }

    pub(super) fn refresh_profile_card(
        &mut self,
        user_id: String,
        card: Entity<ProfileCard>,
        session: postline_core::Session,
        cx: &mut Context<Self>,
    ) {
        self.watch_profile_activity(user_id.clone(), &card, session.clone(), cx);
        let Some(generation) = card.update(cx, |card, _| {
            if card.profile_fetched_at.is_some_and(|when| when.elapsed() < std::time::Duration::from_secs(60)) {
                return None;
            }
            card.profile_fetched_at = Some(std::time::Instant::now());
            card.generation += 1;
            Some(card.generation)
        }) else { return; };
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.profile(&session, &user_id).await });
        let card = card.downgrade();
        let revision = self.account_revision;
        cx.spawn(async move |view, cx| {
            let result = match request.await {
                Ok(Ok(profile)) => Ok(profile),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let requests = view.update(cx, |view, cx| {
                if revision != view.account_revision
                    || card
                        .upgrade()
                        .is_none_or(|card| card.read(cx).generation != generation)
                {
                    return None;
                }
                if result.is_err() {
                    let _ = card.update(cx, |card, cx| {
                        if card.generation == generation {
                            card.profile_fetched_at = None;
                            if card.result.is_none() {
                                card.result = Some(result);
                                cx.notify();
                            }
                        }
                    });
                    cx.notify();
                    return None;
                }
                let profile = result.as_ref().ok();
                let avatar = profile
                    .and_then(|profile| profile.avatar_url.as_ref())
                    .map(|url| view.request_icon(url.clone()));
                let banner = profile
                    .and_then(|profile| profile.banner_url.as_ref())
                    .map(|url| view.request_image(url.clone(), decode_banner));
                if card
                    .update(cx, |card, cx| {
                        if card.generation == generation {
                            if result.is_ok() || card.result.is_none() {
                                card.result = Some(result);
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return None;
                }
                cx.notify();
                Some((avatar, banner))
            });
            let Ok(Some((avatar, banner))) = requests else {
                return;
            };
            let (avatar, banner) = futures_images(avatar, banner).await;
            let _ = card.update(cx, |card, cx| {
                if card.generation == generation {
                    card.avatar = avatar;
                    card.banner = banner;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

type ImageRequest = tokio::task::JoinHandle<Option<Arc<RenderImage>>>;

pub(super) async fn futures_images(
    avatar: Option<ImageRequest>,
    banner: Option<ImageRequest>,
) -> (Option<Arc<RenderImage>>, Option<Arc<RenderImage>>) {
    let image = |request: Option<ImageRequest>| async move { request?.await.ok().flatten() };
    tokio::join!(image(avatar), image(banner))
}

pub(super) struct ProfileCard {
    name: String,
    pub(super) result: Option<Result<Profile, String>>,
    pub(super) name_override: Option<String>,
    pub(super) generation: usize,
    profile_fetched_at: Option<std::time::Instant>,
    activity: postline_core::ProfileActivity,
    activity_polling: bool,
    pub(super) compact_user: Option<String>,
    avatar: Option<Arc<RenderImage>>,
    banner: Option<Arc<RenderImage>>,
    preview_style: Option<crate::appearance::themes::PreviewStyle>,
}

impl ProfileCard {
    pub(super) fn profile_activity_body(&self, compact: bool, cx: &App) -> Option<gpui::Div> {
        let colors = Theme::global(cx).colors;
        let now = chrono::Utc::now().timestamp_millis();
        let activity = self.activity.activity.as_ref().filter(|activity| activity.expires_at > now);
        let recent: Vec<_> = self.activity.recent_games.iter()
            .filter(|game| activity.is_none_or(|active| active.application != game.name))
            .take(if compact { 1 } else { 3 })
            .collect();
        let mutual = self.activity.mutual_friends > 0 || self.activity.mutual_servers > 0;
        if activity.is_none() && recent.is_empty() && !mutual { return None; }
        Some(div().w_full().min_w(px(0.)).flex().flex_col().gap_3()
            .when_some(activity, |panel, activity| {
                panel.child(settings_card(tr(match activity.kind.as_deref() {
                    Some("game") => "activity.playing",
                    Some("application") => "activity.using_app",
                    _ => "activity.current",
                }), None, cx)
                    .child(div().min_w(px(0.)).flex().items_center().gap_2()
                        .child(action_icon(crate::server_icons::MONITOR).size(px(20.)))
                        .child(div().min_w(px(0.)).flex_1().text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(activity.application.clone())))
                    .when(!activity.details.is_empty(), |card| {
                        card.child(div().text_sm().child(activity.details.clone()))
                    })
                    .children(activity.state.as_ref().filter(|state| !state.is_empty()).map(|state| {
                        div().text_xs().text_color(colors.muted_foreground).child(state.clone())
                    }))
                    .when(!activity.buttons.is_empty(), |card| {
                        card.child(div().flex().flex_wrap().gap_1().children(
                            activity.buttons.iter().filter(|button| {
                                !button.label.trim().is_empty() && button.url.starts_with("https://")
                                    && postline_core::valid_url(&button.url)
                            }).take(2).enumerate().map(|(index, button)| {
                                let url = button.url.clone();
                                super::controls::labelled_action(("profile-activity-link", index), button.label.clone())
                                    .tooltip(url.clone()).on_click(move |_, _, cx| cx.open_url(&url))
                            }),
                        ))
                    }))
            })
            .when(!recent.is_empty(), |panel| {
                panel.child(settings_card(tr("activity.recent_games"), None, cx)
                    .children(recent.into_iter().map(|game| {
                        let time = chrono::DateTime::from_timestamp_millis(game.played_at)
                            .map(|time| crate::locale::date(&time.with_timezone(&chrono::Local), crate::locale::DateStyle::ShortDateTime));
                        div().w_full().min_w(px(0.)).flex().flex_col().gap_1()
                            .child(div().text_sm().child(game.name.clone()))
                            .children(time.map(|time| div().text_xs().text_color(colors.muted_foreground).child(time)))
                    })))
            })
            .when(mutual, |panel| {
                panel.child(div().flex().flex_wrap().gap_2().text_xs().text_color(colors.muted_foreground)
                    .when(self.activity.mutual_friends > 0, |row| {
                        row.child(crate::locale::plural("profiles.mutual_friends", self.activity.mutual_friends))
                    })
                    .when(self.activity.mutual_servers > 0, |row| {
                        row.child(crate::locale::plural("profiles.mutual_servers", self.activity.mutual_servers))
                    }))
            }))
    }

    pub(super) fn prepare(
        &mut self,
        name: String,
        name_override: Option<String>,
        compact_user: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.name = name;
        self.name_override = name_override;
        self.compact_user = compact_user;
        cx.notify();
    }

    pub(super) fn set_artwork(
        &mut self,
        avatar: bool,
        image: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        self.generation += 1;
        if avatar {
            self.avatar = Some(image);
        } else {
            self.banner = Some(image);
        }
        cx.notify();
    }

    pub(super) fn new(name: String) -> Self {
        Self {
            name,
            result: None,
            avatar: None,
            banner: None,
            name_override: None,
            generation: 0,
            profile_fetched_at: None,
            activity: Default::default(),
            activity_polling: false,
            compact_user: None,
            preview_style: None,
        }
    }

    pub(super) fn set_preview_style(&mut self, style: &crate::appearance::themes::PreviewStyle, cx: &mut Context<Self>) {
        if self.preview_style.as_ref() != Some(style) {
            self.preview_style = Some(style.clone());
            cx.notify();
        }
    }

    pub(super) fn set_images(
        &mut self,
        avatar: Option<Arc<RenderImage>>,
        banner: Option<Arc<RenderImage>>,
        generation: usize,
        cx: &mut Context<Self>,
    ) {
        if self.generation == generation {
            self.avatar = avatar;
            self.banner = banner;
            cx.notify();
        }
    }

    pub(super) fn tag(&self) -> Option<String> {
        let profile = self.result.as_ref()?.as_ref().ok()?;
        Some(format!("@{}", profile.username))
    }
}

pub(super) struct OpenFullProfile;
impl gpui::EventEmitter<OpenFullProfile> for ProfileCard {}

impl Render for ProfileCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let preview = self.preview_style.as_ref();
        let base = |key, fallback| preview.map_or(fallback, |p| p.color(key));
        let radius = preview.map_or(theme.radius, |p| p.radius());
        let font = preview.map(|p| p.font());
        let popup = || preview.map_or_else(|| crate::ui::popup::Style::get(crate::ui::popup::Kind::Popover, cx),
            |p| crate::ui::popup::Style::for_preview(crate::ui::popup::Kind::Popover, p));
        let portrait_radius = |size| preview.map_or_else(|| super::people::portrait_radius(size, cx),
            |p| if p.document.geometry.round_avatars { size / 2. } else { px(0.) });
        let identity_padding = if self.compact_user.is_some() { popup().padding } else { px(16.) };
        let identity_background = if self.compact_user.is_some() { popup().background } else { base("background", colors.background) };
        let banner_radius = if self.compact_user.is_some() { popup().radius } else { radius };
        let profile = self.result.as_ref().and_then(|result| result.as_ref().ok());
        let name = profile.map_or(self.name.as_str(), |profile| {
            profile.global_name.as_deref().unwrap_or(&profile.username)
        });
        let name = self.name_override.as_deref().unwrap_or(name);
        let tag = self.tag();
        let username = profile
            .filter(|_| tag.is_none())
            .map(|profile| profile.username.clone());
        let custom_accent = profile
            .and_then(|profile| profile.accent_color.as_deref())
            .and_then(super::profiles::profile_accent);
        let accent = custom_accent.unwrap_or(base("highlight", colors.accent));
        let portrait = match &self.avatar {
            Some(image) => img(image.clone())
                .size_full()
                .rounded(portrait_radius(px(88.)))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size_full()
                .rounded(portrait_radius(px(96.)))
                .flex()
                .items_center()
                .justify_center()
                .bg(base("highlight", colors.list_active))
                .text_xl().when_some(font, |node, font| node.text_size(font * 1.25))
                .child(initial(name))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .when_some(font, |body, font| body.text_size(font))
            .child(
                div()
                    .relative()
                    .pb(px(48.))
                    .child(
                        div()
                            .w_full()
                            .map(|mut banner| {
                                banner.style().aspect_ratio = Some(super::profiles::PROFILE_BANNER_ASPECT_RATIO);
                                banner
                            })
                            .rounded(banner_radius)
                            .overflow_hidden()
                            .bg(accent)
                            .children(self.banner.iter().map(|image| {
                                img(image.clone())
                                    .size_full()
                                    .rounded(banner_radius)
                                    .object_fit(ObjectFit::Cover)
                            })),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_3()
                            .bottom_0()
                            .id("profile-avatar")
                            .size(px(96.))
                            .when(self.compact_user.is_some(), |avatar| {
                                avatar
                                    .cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .on_key_down(cx.listener(
                                        |_, event: &gpui::KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                cx.emit(OpenFullProfile);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenFullProfile)))
                            })
                            .rounded(portrait_radius(px(96.)))
                            .p_1()
                            .bg(identity_background)
                            .when_some(custom_accent, |avatar, accent| avatar.border_2().border_color(accent))
                            .child(portrait)
                            .children(profile.map(|profile| {
                                let status = profile.status.as_deref().unwrap_or(
                                    if profile.online == Some(true) {
                                        "online"
                                    } else {
                                        "offline"
                                    },
                                );
                                let label = super::people::presence_label(status);
                                super::people::presence_indicator_with_style(status, px(20.), preview.map_or_else(|| crate::appearance::presence_style(px(20.), cx), |p| crate::appearance::PresenceStyle::for_preview(px(20.), p)))
                                    .id("profile-presence")
                                    .absolute()
                                    .left(px(8.))
                                    .bottom(px(8.))
                                    .tooltip(move |window, cx| {
                                        crate::ui::popup::tooltip(label, window, cx)
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(identity_padding)
                    .gap_1()
                    .child(
                        div()
                            .id("profile-name")
                            .when(self.compact_user.is_some(), |name| {
                                name.cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .on_key_down(cx.listener(
                                        |_, event: &gpui::KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                cx.emit(OpenFullProfile);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenFullProfile)))
                            })
                            .text_xl().when_some(font, |node, font| node.text_size(font * 1.25))
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .text_sm().when_some(font, |node, font| node.text_size(font * 0.875))
                            .text_color(base("muted", colors.muted_foreground))
                            .when_some(tag, |row, tag| {
                                row.child(
                                    Button::new("profile-tag")
                                        .when_some(preview, |button, style| button.preview_style(style))
                                        .link()
                                        .compact()
                                        .p_0()
                                        .h_auto()
                                        .max_w_full()
                                        .min_w(px(0.))
                                        .flex_col()
                                        .map(|mut button| {
                                            button.style().align_items =
                                                Some(gpui::AlignItems::Stretch);
                                            button
                                        })
                                        .child(div().min_w(px(0.)).truncate().child(tag.clone()))
                                        .tooltip(tr("common.copy_tag"))
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                tag.clone(),
                                            ));
                                        }),
                                )
                            })
                            .children(username.map(|username| div().child(username))),
                    )
                    // Server-issued account badges, visible in both the full and mini profile.
                    // No special privileges are associated with these visual markers.
                    .children(profile.into_iter().filter(|p| !p.badges.is_empty()).map(|p| {
                        div()
                            .id("profile-badges")
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .pt_1()
                            .children(p.badges.iter().map(|badge| {
                                let title = super::people::badge_tooltip(badge);
                                let (background, foreground) = super::people::badge_colors(badge);
                                div()
                                    .id(gpui::SharedString::from(format!("profile-badge-{}", badge.id)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(25.))
                                    .rounded(radius)
                                    .overflow_hidden()
                                    .bg(background)
                                    .text_color(foreground)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_sm().when_some(font, |node, font| node.text_size(font * 0.875))
                                    .child(if badge.icon.is_empty() { "✦".to_owned() } else { badge.icon.clone() })
                                    .tooltip(move |window, cx| {
                                        crate::ui::popup::tooltip(title.clone(), window, cx)
                                    })
                            }))
                    })),
            )
            .children(match &self.result {
                None => None,
                Some(Err(_)) => Some(
                    div()
                        .text_sm().when_some(font, |node, font| node.text_size(font * 0.875))
                        .text_color(base("danger", colors.danger))
                        .child(tr("settings.could_not_load_the_profile")),
                ),
                Some(Ok(_)) => None,
            })
    }
}

fn settings_toggle(
    id: &'static str,
    label: &'static str,
    checked: bool,
    cx: &App,
) -> crate::ui::controls::Button {
    super::controls::switch_row(id, label, checked, cx)
}

struct ModalScene {
    layer: gpui::Stateful<gpui::Div>,
    scrim: gpui::Stateful<gpui::Div>,
    panel: gpui::Stateful<gpui::Div>,
    progress: f32,
}

impl IntoElement for ModalScene {
    type Element = gpui::Stateful<gpui::Div>;

    fn into_element(self) -> Self::Element {
        // Fade the full-window scrim separately; the panel and all its painted
        // descendants scale together around its center, with fixed layout.
        self.layer
            .child(self.scrim.opacity(self.progress))
            .child(self.panel)
    }
}

fn controls_workshop_entry(cx: &Context<Workspace>) -> impl IntoElement {
    let theme = Theme::global(cx);
    let name = cx
        .global::<crate::appearance::themes::ThemeLibrary>()
        .active()
        .name;
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .pt_2()
        .border_t_1()
        .border_color(theme.colors.border)
        .child(
            div().flex().items_center().justify_between().gap_2()
                .child(div().flex().flex_col().gap_1()
                    .child(div().text_xs().text_color(theme.colors.muted_foreground)
                        .child(tr("settings.active_theme")))
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(name)))
        )
        .child(
            Button::new("open-theme-workshop")
                .label(tr("settings.open_theme_workshop"))
                .on_click(cx.listener(|view, _, window, cx| view.show_theme_workshop(window, cx))),
        )
}

#[cfg(test)]
mod responsive_modal_tests {
    use super::*;
    #[test]
    fn content_budget_matches_modal_cap_and_padding() {
        assert_eq!(modal_inner_width_for(960., 16., 1280.), 894.);
        assert_eq!(modal_inner_width_for(2000., 16., 940.), 906.);
        assert_eq!(modal_inner_width_for(40., 16., 940.), 0.);
        assert_eq!(modal_inner_width_for(960., 20., 1280.), 877.5);
    }

    #[test]
    fn settings_sidebar_never_starves_the_form() {
        for rem in [12., 16., 20., 24.] {
            for width in (320..=1300).map(|w| w as f32) {
                let content = settings_content_width(width, rem);
                assert!(content >= 0. && content <= width);
                if settings_wide(width, rem) { assert!(content >= 400.); }
                else { assert_eq!(content, width - rem * 0.5); }
            }
        }
    }
}
