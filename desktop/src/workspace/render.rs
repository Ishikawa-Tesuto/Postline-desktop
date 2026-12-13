use crate::appearance::themes::bash;
use crate::appearance::wallpaper::{self, Region};
use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{deferred, div, img, px, Context, Render, SharedString, WeakEntity, Window};
use gpui_component::{button::ButtonVariants, input::Input, Disableable, Selectable, Theme};

use postline_core::Channel;

use super::{
    panels::{PanelLayout, RAIL_WIDTH, HANDLE_WIDTH},
    smooth_scroll::VerticalRegion,
    AuthMode, Workspace,
};
use crate::{
    appearance::layout::{ACCOUNT_ROW_HEIGHT, MARGIN, VOICE_DOCK_SECTION_HEIGHT, VOICE_DOCK_DIVIDER_HEIGHT},
    appearance::{Panel, PRODUCT_NAME},
    server_icons::{action_icon, initial, ADD, MAIL, PEOPLE, SETTINGS, SHIELD},
};

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = gpui::postline_perf::span("ui.workspace");
        self.sync_voice_stream_view(window, cx);
        // Do not render a second copy of the Feed in the cached base surface.
        if let Some(stream) = self.voice_stream_fullscreen_layer(cx) {
            return div().relative().size_full().child(stream)
                .children(self.notification_layer(cx).map(|card| deferred(card).with_priority(6)))
                .into_any_element();
        }
        self.sync_dock_reveal(cx);
        if self.display_user().is_none() {
            self.members_reveal = Default::default();
        }
        self.sync_account_popup(window, cx);
        self.sync_folder_popup(window, cx);
        let colors = Theme::global(cx).colors;
        // Only the workspace content is cached. Fading overlays remain outside this
        // boundary so reused paint cannot retain an earlier animation alpha.
        let body = gpui::AnyView::from(self.base_surface.clone())
            .cached(div().size_full().style().clone());
        div()
            .relative()
            .size_full()
            .bg(colors.background)
            .text_color(colors.foreground)
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|view, _, window, cx| view.step_title_history(false, window, cx)))
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward),
                cx.listener(|view, _, window, cx| view.step_title_history(true, window, cx)))
            .on_mouse_move(cx.listener(|view, _, _, cx| {
                if view.note_ui_activity() {
                    cx.notify();
                }
            }))
            .children(wallpaper::layer("client-wallpaper", px(0.), cx))
            .child(body)
            .children(self.chat_picker_layer(window, cx))
            .children(self.direct_call_banner(cx).map(|banner| deferred(banner).with_priority(2)))
            .when(self.layout_editor.editing(), |root| {
                root.child(self.layout_editor_backdrop())
            })
            .when(self.display_user().is_some(), |root| {
                root.child(self.dock_surface.clone())
            })
            .when(self.voice_chat.open && !self.layout_editor.editing(), |root| {
                root.child(self.floating_voice_chat(window, cx))
            })
            .when(!self.layout_editor.editing() && self.modal.is_none(), |root| {
                root.children(self.mini_video(window, cx))
            })
            .when(self.voice_chat.dragging.is_some(), |root| {
                root.child(self.voice_chat_drag_capture(cx))
            })
            .when(self.layout_editor.editing(), |root| {
                root.child(self.layout_editor_toolbar(window, cx))
            })
            .when(self.layout_editor.dragging(), |root| {
                root.child(self.widget_drag_capture(cx))
            })
            .when(self.folder_popup_visible(), |root| {
                root.child(deferred(self.folder_popup_surface.clone()).with_priority(1))
            })
            .when(self.account_popup.is_some(), |root| {
                root.child(deferred(self.account_popup_surface.clone()).with_priority(1))
            })
            .when(self.mini_profile.is_some(), |root| {
                root.child(deferred(self.mini_profile_surface.clone()).with_priority(1))
            })
            .when(self.inbox.visible(), |root| {
                root.child(deferred(self.inbox_surface.clone()).with_priority(1))
            })
            .when(
                self.search.quick_open && self.session.is_some() && self.modal.is_none(),
                |root| root.child(self.quick_search_layer(window, cx)),
            )
            .when(self.panel_drag.is_some(), |root| {
                root.child(self.panel_drag_layer(cx))
            })
            .when(self.context_menu.is_some(), |root| {
                root.child(self.menu_surface.clone())
            })
            .when(self.startup_user.is_some() && self.session.is_none(), |root| {
                let top = if crate::title_bar::client_controls(window) { crate::title_bar::HEIGHT } else { 0. };
                root.child(deferred(div().absolute().inset_0().top(px(top)).occlude()).with_priority(2))
            })
            .when(self.modal.is_some(), |root| {
                root.child(deferred(self.modal_surface.clone()).with_priority(2))
            })
            .when_some(self.image_viewer.as_ref(), |root, open| {
                root.child(deferred(open.view.clone()).with_priority(4))
            })
            .when_some(self.media_player.as_ref().filter(|player| player.expanded), |root, open| {
                root.child(deferred(open.view.clone()).with_priority(5))
            })
            .when_some(self.workshop_picker_overlay(cx), |root, picker| root.child(deferred(picker).with_priority(3)))
            .when_some(self.embed_picker_overlay(cx), |root, picker| root.child(deferred(picker).with_priority(3)))
            .when_some(self.role_picker_overlay(cx), |root, picker| root.child(deferred(picker).with_priority(3)))
            .when(self.profile_popover.is_some(), |root| {
                root.child(deferred(self.profile_menu_surface.clone()).with_priority(3))
            })
            .children(crate::title_bar::resize_handles(window))
            .children(self.notification_layer(cx).map(|card| deferred(card).with_priority(6)))
            .into_any_element()
    }
}

pub(super) enum WorkspaceSurface {
    Base(WeakEntity<Workspace>),
    Dock(WeakEntity<Workspace>),
    History(WeakEntity<Workspace>),
    Inbox(WeakEntity<Workspace>),
    InboxContent(WeakEntity<Workspace>),
    Modal(WeakEntity<Workspace>),
    ModalContent(WeakEntity<Workspace>),
    Menu(WeakEntity<Workspace>),
    ProfileMenu(WeakEntity<Workspace>),
    MiniProfile(WeakEntity<Workspace>),
    AccountPopup(WeakEntity<Workspace>),
    FolderPopup(WeakEntity<Workspace>),
}

impl Render for WorkspaceSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = std::time::Instant::now();
        let kind = match self {
            Self::Base(_) => "base",
            Self::Dock(_) => "dock",
            Self::History(_) => "history",
            Self::Modal(_) => "modal",
            Self::ModalContent(_) => "modal-content",
            Self::Inbox(_) => "inbox",
            Self::InboxContent(_) => "inbox-content",
            Self::Menu(_) => "menu",
            Self::ProfileMenu(_) => "profile-menu",
            Self::MiniProfile(_) => "mini-profile",
            Self::AccountPopup(_) => "account-popup",
            Self::FolderPopup(_) => "folder-popup",
        };
        let _perf = gpui::postline_perf::span(match kind {
            "base" => "ui.base",
            "dock" => "ui.dock",
            "history" => "ui.history",
            "modal" => "ui.modal",
            "modal-content" => "ui.modal_content",
            "inbox" => "ui.inbox",
            "inbox-content" => "ui.inbox_content",
            "menu" => "ui.menu",
            "profile-menu" => "ui.profile_menu",
            "mini-profile" => "ui.mini_profile",
            "account-popup" => "ui.account_popup",
            _ => "ui.folder_popup",
        });
        let surface = cx.entity().entity_id();
        let rendered = match self {
            Self::Base(view) => view
                .update(cx, |view, cx| {
                    if view.session.is_some() {
                        let content = view.workspace(window, surface, cx).into_any_element();
                        gpui::postline_perf::first_authenticated_base();
                        content
                    } else if view.startup_user.is_some() {
                        view.workspace(window, surface, cx).into_any_element()
                    } else if view.restore_pending {
                        view.pending_workspace(window, cx).into_any_element()
                    } else {
                        div().size_full().flex().flex_col()
                            .when(crate::title_bar::client_controls(window), |root| {
                                root.child(crate::title_bar::login_bar(window, cx))
                            })
                            .child(div().flex_1().min_h(px(0.)).child(view.login(cx)))
                            .into_any_element()
                    }
                })
                .unwrap_or_else(|_| div().into_any_element()),
            Self::Dock(view) => view
                .update(cx, |view, cx| {
                    if view.display_user().is_none() {
                        return div().into_any_element();
                    }
                    view.sync_dock_reveal(cx);
                    // The default bottom-left dock reserves navigation space.
                    // A freely placed dock animates independently of the base.
                    let reserve = view.layout_editor.account_is_default()
                        && crate::appearance::themes::ThemeLibrary::layout(cx).positions.navigation
                            == crate::appearance::themes::Side::Left;
                    let base = reserve.then(|| view.base_surface.entity_id());
                    let progress = view.dock_reveal.frame(window, surface, base);
                    view.floating_account_panel(window, progress, cx).into_any_element()
                })
                .unwrap_or_else(|_| div().into_any_element()),
            Self::History(view) => view
                .update(cx, |view, cx| {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(view.chat_history(cx))
                        .into_any_element()
                })
                .unwrap_or_else(|_| div().into_any_element()),
            Self::Inbox(view) => view
                .update(cx, |view, cx| view.inbox_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::InboxContent(view) => view
                .update(cx, |view, cx| view.inbox_contents(cx).into_any_element())
                .unwrap_or_else(|_| div().into_any_element()),
            Self::Modal(view) => view
                .update(cx, |view, cx| view.modal_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::ModalContent(view) => view
                .update(cx, |view, cx| view.modal_contents(window, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::Menu(view) => view
                .update(cx, |view, cx| view.context_menu_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::FolderPopup(view) => view
                .update(cx, |view, cx| view.folder_popup_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::AccountPopup(view) => view
                .update(cx, |view, cx| view.account_popup_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::MiniProfile(view) => view
                .update(cx, |view, cx| view.mini_profile_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::ProfileMenu(view) => view
                .update(cx, |view, cx| {
                    view.profile_popover_layer(window, surface, cx)
                })
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
        };
        if matches!(self, Self::Base(_)) {
            gpui::postline_perf::first_base();
        }
        static PERF_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *PERF_ENABLED.get_or_init(|| std::env::var_os("POSTLINE_PERF_DEBUG").is_some()) {
            let duration = started.elapsed();
            if duration >= std::time::Duration::from_millis(8) {
                eprintln!("[Postline][Perf] {kind} build: {:.1} ms", duration.as_secs_f64() * 1_000.0);
            }
        }
        rendered
    }
}

impl Workspace {
    /// Show the locally selected account's last workspace as a read-only
    /// preview when the live workspace is still being restored.
    fn pending_workspace(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        use crate::appearance::themes::{FrameTarget, Side, ThemeLibrary};
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let positions = ThemeLibrary::layout(cx).positions;
        let width = f32::from(window.viewport_size().width);
        let members = self.restore_server_hint && positions.members_at_width(width);
        let panel = if self.restore_server_hint { Panel::Channels } else { Panel::Conversations };
        let layout = PanelLayout::for_window(width, self.panel_widths(cx), panel, members);
        let cached = self.startup_preview.as_deref();
        let home = cached.and_then(|snapshot| snapshot.home.as_ref());
        let cached_chat = cached.and_then(|snapshot| snapshot.chat_for(self.startup_channel_hint.as_deref()))
            .filter(|chat| !chat.channel_name.is_empty());
        let nav = div().flex().flex_shrink_0().min_h(px(0.))
            .w(px(RAIL_WIDTH + layout.left))
            .rounded(FrameTarget::Navigation.current(cx))
            .overflow_hidden().bg(Region::Navigation.surface(cx))
            .when(positions.navigation == Side::Right, |row| row.flex_row_reverse())
            .child(div().w(px(RAIL_WIDTH)).flex_shrink_0().h_full().flex().flex_col().items_center()
                .border_color(colors.border)
                .when(positions.navigation == Side::Left, |rail| rail.border_r_1())
                .when(positions.navigation == Side::Right, |rail| rail.border_l_1())
                .children(cached.into_iter().flat_map(|snapshot| snapshot.servers.iter().take(12))
                    .map(|server| div().mt_2().size(px(34.)).flex().items_center().justify_center()
                        .rounded(theme.radius).bg(colors.list_active).child(initial(&server.name)))))
            .child(div().flex_1().min_w(px(0.)).px_3().py_2().overflow_hidden()
                .children(if self.restore_server_hint { cached } else { None }.into_iter()
                    .flat_map(|snapshot| snapshot.channel_names.iter().take(16))
                    .map(|name| div().py_1().text_sm().truncate().child(name.clone())))
                .children(if self.restore_server_hint { None } else { home }.into_iter()
                    .flat_map(|home| home.dms.iter().filter(|dm| !dm.archived).take(16))
                    .filter_map(|dm| dm.name.as_ref().or(dm.recipient_display_name.as_ref()).or(dm.recipient_username.as_ref()))
                    .map(|name| div().py_1().text_sm().truncate().child(name.clone()))));
        let divider = || div().w(px(7.)).h_full().flex_shrink_0()
            .flex().items_center().justify_center().bg(Region::Navigation.tint(colors.background, cx))
            .child(div().w(px(1.)).h_full().bg(colors.border));
        let member_panel = || div().w(px(layout.right)).flex_shrink_0()
            .min_h(px(0.)).rounded(FrameTarget::Members.current(cx))
            .bg(Region::Members.surface(cx));
        let chat = div().bg(Region::Canvas.surface(cx)).flex_1().min_w(px(0.)).min_h(px(0.)).p_4().overflow_hidden()
            .flex().flex_col().gap_3()
            .when(cached.is_none(), |chat| {
                chat.justify_end().children([168., 220., 124.].map(|width| {
                    div().w(px(width)).max_w_full().h(px(10.)).rounded(theme.radius)
                        .flex_shrink_0().bg(colors.muted.opacity(0.55))
                }))
            })
            .when_some(cached_chat, |chat, cached_chat| {
                let messages = &cached_chat.history.items;
                chat.justify_end().children(messages[messages.len().saturating_sub(24)..].iter()
                    .map(|message| {
                        let name = home.and_then(|home| home.friends.iter()
                            .find(|friend| friend.user_id == message.author_id))
                            .map(|friend| friend.label().to_owned());
                        div().flex_shrink_0().flex().flex_col().gap_1()
                            .children(name.map(|name| div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(name)))
                            .child(div().text_sm().whitespace_normal().child(gpui::StyledText::new(message.content.clone())))
                    }))
            })
            .children(if self.restore_server_hint || cached_chat.is_some() { None } else { home }.into_iter()
                .flat_map(|home| home.friends.iter()
                    .filter(|friend| friend.relationship_type == postline_core::RelationshipType::Friend)
                    .take(14))
                .map(|friend| div().py_2().truncate().child(friend.label().to_owned())));
        let content = div().flex().flex_1().min_w(px(0.)).min_h(px(0.));
        let content = if members && positions.members == Side::Left {
            content.child(member_panel()).child(divider()).child(chat)
        } else if members {
            content.child(chat).child(divider()).child(member_panel())
        } else { content.child(chat) };
        let conversation = div().flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.))
            .child(div().bg(Region::Canvas.surface(cx)).h(px(44.)).flex_shrink_0().border_b_1().border_color(colors.border)
                .flex().items_center().px_4().min_w(px(0.))
                .children(cached_chat.map(|chat| div().truncate().child(chat.channel_name.clone()))))
            .child(content);
        let row = div().flex().flex_1().min_h(px(0.)).min_w(px(0.));
        let row = if positions.navigation == Side::Left {
            row.child(nav).child(divider()).child(conversation)
        } else { row.child(conversation).child(divider()).child(nav) };
        div().size_full().flex().flex_col()
            .child(crate::title_bar::login_bar(window, cx))
            .child(row)
    }

    fn login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = theme.radius_lg;
        div().id("auth-scroll")
            .flex().flex_col().items_center()
            .size_full().min_h(px(0.)).min_w(px(0.))
            .relative().overflow_y_scroll().overflow_x_hidden()
            .px_3().py_2()
            .child(
                div().absolute().top(px(14.)).right(px(16.))
                    .child(Button::new("login-proxy-settings").ghost().icon_only()
                        .child(action_icon(SHIELD).size(px(20.)))
                        .tooltip(tr("proxy.open_before_login"))
                        .on_click(cx.listener(|view, _, window, cx| view.open_proxy_dialog(window, cx))))
            )
            .child(div().flex_1().min_h(px(48.)))
            .child(
                div()
                    .flex().flex_shrink_0().min_w(px(0.))
                    .flex_col()
                    .gap_4()
                    .w(px(380.0))
                    .max_w_full()
                    .p_6()
                    .rounded(radius)
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.sidebar)
                    .child(
                        div()
                            .text_3xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(PRODUCT_NAME),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(match self.auth_mode {
                                AuthMode::SignIn => tr("app.sign_in_to_your_account"),
                                AuthMode::Register => tr("app.create_an_account"),
                                AuthMode::VerifyEmail => tr("app.email_verification"),
                            }),
                    )
                    .child(Input::new(&self.email).disabled(self.login_pending))
                    .when(self.auth_mode == AuthMode::Register, |panel| {
                        panel.child(Input::new(&self.username).disabled(self.login_pending))
                    })
                    .when(self.auth_mode != AuthMode::VerifyEmail, |panel| {
                        panel.child(Input::new(&self.password).disabled(self.login_pending))
                    })
                    .when(self.auth_mode == AuthMode::Register, |panel| {
                        panel
                            .child(Input::new(&self.confirm_password).disabled(self.login_pending))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("app.password_at_least_8_characters")),
                            )
                    })
                    .when(self.auth_mode == AuthMode::SignIn, |panel| {
                        panel.child(
                            Button::new("sign-in")
                                .primary()
                                .label(if self.login_pending {
                                    tr("app.connecting")
                                } else {
                                    tr("app.sign_in")
                                })
                                .disabled(self.login_pending)
                                .on_click(cx.listener(|view, _, window, cx| view.sign_in(window, cx))),
                        )
                    })
                    .when(self.auth_mode == AuthMode::Register, |panel| {
                        panel.child(
                            Button::new("sign-up")
                                .primary()
                                .label(if self.login_pending {
                                    tr("app.creating_account")
                                } else {
                                    tr("app.register")
                                })
                                .disabled(self.login_pending)
                                .on_click(cx.listener(|view, _, window, cx| view.sign_up(window, cx))),
                        )
                    })
                    .when(self.auth_mode == AuthMode::VerifyEmail, |panel| {
                        panel
                            .when(self.auth_info.is_none(), |panel| {
                                panel.child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.muted_foreground)
                                        .child(tr("app.enter_your_account_email_to_request_a_new_verification_link")),
                                )
                            })
                            .child(
                                Button::new("resend-verification")
                                    .primary()
                                    .label(if self.login_pending {
                                        tr("app.sending")
                                    } else {
                                        tr("app.resend_verification_email")
                                    })
                                    .disabled(self.login_pending)
                                    .on_click(cx.listener(|view, _, window, cx| view.resend_verification(window, cx))),
                            )
                    })
                    .when(self.auth_mode == AuthMode::SignIn, |panel| {
                        panel
                            .child(
                                Button::new("go-register")
                                    .ghost()
                                    .label(tr("app.new_to_postline_register"))
                                    .disabled(self.login_pending)
                                    .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::Register, cx))),
                            )
                            .child(
                                Button::new("need-verification")
                                    .ghost()
                                    .label(tr("app.need_a_verification_email"))
                                    .disabled(self.login_pending)
                                    .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::VerifyEmail, cx))),
                            )
                    })
                    .when(self.auth_mode != AuthMode::SignIn, |panel| {
                        panel.child(
                            Button::new("go-login")
                                .ghost()
                                .label(if self.auth_mode == AuthMode::VerifyEmail {
                                    tr("app.verified_your_email_sign_in")
                                } else {
                                    tr("app.already_have_an_account_sign_in")
                                })
                                .disabled(self.login_pending)
                                .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::SignIn, cx))),
                        )
                    })
                    .when(!self.saved_accounts.is_empty(), |panel| {
                        panel.child(
                            div()
                                .mt_2()
                                .pt_3()
                                .border_t_1()
                                .border_color(colors.border)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(tr("accounts.saved")),
                                )
                                .children(self.saved_accounts.iter().map(|entry| {
                                    let user_id = entry.user_id.clone();
                                    let label = format!("{} (@{})", entry.display_name, entry.username);
                                    Button::new(SharedString::from(format!("restore-account-{user_id}")))
                                        .ghost()
                                        .w_full()
                                        .justify_start()
                                        .label(label)
                                        .disabled(self.login_pending)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.switch_account(&user_id, window, cx);
                                        }))
                                })),
                        )
                    })
                    .when(self.auth_mode == AuthMode::SignIn && self.restore_retry, |panel| {
                        panel.child(
                            Button::new("restore-login")
                                .ghost()
                                .label(tr("app.retry_session_restore"))
                                .disabled(self.login_pending)
                                .on_click(cx.listener(|view, _, window, cx| view.restore_login(window, cx))),
                        )
                    })
                    .children(
                        self.auth_info
                            .iter()
                            .cloned()
                            .map(|text| notice(text, colors.muted_foreground)),
                    )
                    .children(
                        self.notice
                            .iter()
                            .cloned()
                            .map(|text| notice(text, colors.danger)),
                    ),
            )
            .child(div().flex_1().min_h(px(16.)))
    }

    fn sync_dock_reveal(&mut self, cx: &Context<Self>) {
        if self.session.is_none() {
            self.dock_reveal = Default::default();
            return;
        }
        let animated = cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals
            && !self.layout_editor.editing();
        self.dock_reveal.sync(self.voice.phase != super::voice::Phase::Disconnected, animated, super::motion::panel_timings(cx));
    }

    fn workspace(&mut self, window: &Window, surface: gpui::EntityId, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_dock_reveal(cx);
        let show_members = self.members_visible(window, cx);
        // Do not keep a previous server's list mounted when entering a view
        // without a members panel (e.g. Voice Stage or an ordinary DM).
        let animated = cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals
            && !self.layout_editor.editing();
        let progress = if self.has_member_panel() {
            self.members_reveal.sync(show_members, animated, super::motion::panel_timings(cx));
            self.members_reveal.frame(window, surface, None)
        } else {
            self.members_reveal = Default::default();
            0.
        };
        let members = progress > 0.;
        let left_panel = if self.server.is_some() {
            Panel::Channels
        } else {
            Panel::Conversations
        };
        let mut layout = self.workspace_panel_layout(window, cx, left_panel, members);
        let member_slot = if members { layout.reveal_members(progress) } else { 0. };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.workspace_title_bar(window, cx))
            .children(self.conversation_tab_bar(cx))
            .child(self.workspace_columns(&layout, left_panel, member_slot, progress, window, cx))
    }

    fn workspace_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        let (name, icon) = if let Some(server) = &self.server {
            let size = px(18.);
            let icon = self.server_icons.get(&server.id).map_or_else(
                || div().size(size).flex_shrink_0().flex().items_center().justify_center()
                    .rounded(super::people::portrait_radius(size, cx))
                    .bg(colors.accent).text_color(colors.accent_foreground).text_xs()
                    .child(initial(&server.name)).into_any_element(),
                |image| img(image.clone()).id("title-server-icon").size(size).flex_shrink_0()
                    .rounded(super::people::portrait_radius(size, cx))
                    .object_fit(gpui::ObjectFit::Cover).into_any_element(),
            );
            (server.name.clone(), icon)
        } else {
            (self.channel.as_ref().map(|channel| channel.name.clone())
                .unwrap_or_else(|| tr("home.friends").to_owned()),
                action_icon(MAIL).size(px(16.)).into_any_element())
        };
        let title = div().flex().items_center().justify_center().min_w(px(0.)).gap_1()
            .text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
            .when(!bash::active(cx), |title| title.child(icon))
            .child(div().min_w(px(0.)).truncate().child(if bash::active(cx) {
                format!("bash - postline:~/{name}")
            } else { name }));
        let navigation = div().flex().items_center().flex_shrink_0()
            .child(icon_button("title-back", tr("common.back"), crate::server_icons::BACK)
                .size(px(30.)).p_0().disabled(!self.title_history.can_step(false))
                .on_click(cx.listener(|view, _, window, cx| view.step_title_history(false, window, cx))))
            .child(icon_button("title-forward", tr("window.forward"), crate::server_icons::FORWARD)
                .size(px(30.)).p_0().disabled(!self.title_history.can_step(true))
                .on_click(cx.listener(|view, _, window, cx| view.step_title_history(true, window, cx))));
        let inbox = self.title_inbox_button(cx).into_any_element();
        crate::title_bar::bar(window, cx, Some(navigation.into_any_element()),
            title.into_any_element(), Some(inbox))
    }

    fn title_inbox_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let inbox_trigger = self.inbox.trigger.clone();
        div()
            .relative()
            .flex_shrink_0()
            .debug_selector(|| "inbox-trigger".into())
            .child(
                icon_button(
                    "header-inbox",
                    tr("common.inbox"),
                    crate::server_icons::INBOX,
                )
                .size(px(30.))
                .p_0()
                .relative()
                .selected(self.inbox.is_open() && !self.inbox.tab.bookmarks())
                .when(
                    self.inbox.dirty || self.inbox.unread_count() > 0,
                    |button| {
                        button.child(
                            div()
                                .absolute()
                                .right(px(3.))
                                .top(px(3.))
                                .size(px(6.))
                                .rounded(Theme::global(cx).radius)
                                .bg(colors.primary),
                        )
                    },
                )
                .on_click(
                    cx.listener(|view, _, window, cx| {
                        view.toggle_inbox(window, cx)
                    }),
                ),
            )
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        if let Ok(mut stored) = inbox_trigger.lock() {
                            *stored = Some(bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    /// Conversation tools use the full shared header width, not chat width.
    /// Member visibility and member resizing cannot move the search trigger.
    pub(super) fn conversation_tools(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let show_members = self.members_visible(window, cx);
        let colors = Theme::global(cx).colors;
        let search_trigger = self.popover_triggers.quick_search.clone();
        let advanced_search_open = self.modal.as_ref()
            .is_some_and(|modal| matches!(&modal.content, super::modals::ModalContent::Search));
        div().flex().items_center().flex_shrink_0().gap_1()
            .when(self.has_member_panel(), |bar| {
                bar.child(
                    icon_button(
                        "toggle-members",
                        if show_members {
                            tr("app.hide_members")
                        } else {
                            tr("app.show_members")
                        },
                        PEOPLE,
                    )
                    .selected(show_members)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            crate::appearance::AppearancePreferences::set_options(
                                cx,
                                |options| {
                                    options.positions.members_visible = Some(!show_members)
                                },
                            );
                            cx.notify();
                        },
                    )),
                )
            })
            .child(div()
                    .w(px(
                        if width < 350. { 32. } else { (width * 0.38).clamp(120., 260.) }
                    ))
                    .min_w(px(0.0))
                    .debug_selector(|| "header-search".into())
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(width >= 350. && !advanced_search_open, |bar| {
                        bar.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&self.search.query)),
                        )
                    })
                    .when(width >= 350. && advanced_search_open, |bar| {
                        bar.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(tr("app.search_messages")),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                icon_button(
                                    "global-message-search",
                                    tr("common.quick_search"),
                                    crate::server_icons::SEARCH,
                                )
                                .on_click(
                                    cx.listener(move |view, _, window, cx| {
                                        if width < 350. {
                                            view.open_advanced_search(window, cx);
                                        } else {
                                            view.open_search(window, cx);
                                        }
                                    }),
                                ),
                            )
                            .child(
                                gpui::canvas(
                                    move |bounds, _, _| {
                                        if let Ok(mut stored) = search_trigger.lock() {
                                            *stored = Some(bounds);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    ))
    }

    fn workspace_columns(
        &self,
        layout: &PanelLayout,
        navigation: Panel,
        member_slot: f32,
        members_progress: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::appearance::themes::{columns, Column, Side, ThemeLibrary};
        let positions = ThemeLibrary::layout(cx).positions;
        let navigation_column = self.left_navigation(layout.left, window, cx).into_any_element();
        let navigation_handle = self.panel_handle(navigation, layout.left, layout.limit(navigation), cx).into_any_element();
        let header = self.conversation_header(layout.conversation, window, cx).into_any_element();
        let content = div()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .children(columns(positions, member_slot > 0.).into_iter().filter_map(|slot| {
                match slot {
                    Column::Navigation | Column::NavigationHandle => None,
                    Column::Members => Some(self.revealed_member_sidebar(
                        layout, member_slot, members_progress, positions.members, cx,
                    ).into_any_element()),
                    // The handle belongs to the same clipped, sliding slot.
                    Column::MembersHandle => None,
                    Column::Center => Some(div()
                        .when(wallpaper::enabled(cx), |area| area.bg(Region::Canvas.surface(cx)))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .child(self.invite_feedback(cx))
                        .child(if self.server.is_none() && self.channel.is_none() {
                            self.home_page(cx).into_any_element()
                        } else {
                            self.chat(layout.center, window, cx).into_any_element()
                        })
                        .into_any_element()),
                }
            }));
        let conversation = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .when(!wallpaper::enabled(cx), |area| area.bg(Region::Canvas.surface(cx)))
            .child(header)
            .child(content);
        let row = div().flex().flex_1().min_h(px(0.)).min_w(px(0.));
        if positions.navigation == Side::Left {
            row.child(navigation_column).child(navigation_handle).child(conversation)
        } else {
            row.child(conversation).child(navigation_handle).child(navigation_column)
        }
    }

    fn revealed_member_sidebar(
        &self,
        layout: &PanelLayout,
        slot_width: f32,
        progress: f32,
        side: crate::appearance::themes::Side,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::appearance::themes::Side;
        let complete = progress >= 1.;
        let colors = Theme::global(cx).colors;
        let handle = if complete {
            self.panel_handle(Panel::Members, layout.right, layout.limit(Panel::Members), cx)
                .into_any_element()
        } else {
            div().w(px(HANDLE_WIDTH)).h_full().flex_shrink_0().flex()
                .justify_center().bg(Region::Navigation.tint(colors.background, cx))
                .child(div().w(px(1.)).h_full().bg(colors.border)).into_any_element()
        };
        // Keep the content at its final width: slide the clipped strip instead
        // of shrinking names, avatars and rows on every frame. The chat takes
        // only the remaining space; its shared toolbar never changes width.
        div().relative().flex_shrink_0().w(px(slot_width)).h_full().min_w(px(0.)).min_h(px(0.))
            .overflow_hidden()
            .child(div().absolute().top_0().bottom_0().w(px(layout.right + HANDLE_WIDTH))
                .flex().min_h(px(0.))
                .when(side == Side::Left, |row| row.right_0().flex_row_reverse())
                .when(side == Side::Right, |row| row.left_0())
                .child(handle)
                .child(self.member_sidebar(layout.right, cx)))
            // Avoid selecting a clipped row or resizing a moving divider.
            .when(!complete, |slot| slot.child(div().absolute().inset_0().occlude()))
    }

    fn left_navigation(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::appearance::themes::{Side, ThemeLibrary};
        let on_right = ThemeLibrary::layout(cx).positions.navigation == Side::Right;
        let radius = crate::appearance::themes::FrameTarget::Navigation.current(cx);
        // GPUI's overflow mask is rectangular. Inset opaque children just
        // enough to keep them inside the rounded corners of the frame.
        let inset = (f32::from(radius) * (1.0 - std::f32::consts::FRAC_1_SQRT_2)).ceil();
        let sidebar_width = width - inset * 2.0;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(RAIL_WIDTH + width))
            .min_h(px(0.0))
            .rounded(radius)
            .p(px(inset))
            .overflow_hidden()
            .when(!wallpaper::enabled(cx), |nav| nav.bg(Region::Navigation.surface(cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .when(on_right, |row| row.flex_row_reverse())
                    .child(self.server_rail(cx))
                    .child(if self.server.is_none() {
                        self.dm_sidebar(sidebar_width, cx).into_any_element()
                    } else {
                        self.channel_sidebar(sidebar_width, cx).into_any_element()
                    }),
            )
            .when(!on_right && self.layout_editor.account_is_default(), |nav| {
                let (_, dock_height) = self.account_dock_size(window);
                nav.child(div().h(px(dock_height + MARGIN)).flex_shrink_0()
                    .when(wallpaper::enabled(cx), |spacer| spacer.bg(Region::Navigation.surface(cx))))
            })
    }

    fn floating_account_panel(&self, window: &Window, progress: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let widget = crate::appearance::layout::WidgetId::AccountPanel;
        let voice_height = VOICE_DOCK_SECTION_HEIGHT + VOICE_DOCK_DIVIDER_HEIGHT;
        let (x, y) = self.account_dock_position(window);
        let (width, _) = self.account_dock_size(window);
        let colors = Theme::global(cx).colors;
        let radius = crate::appearance::themes::FrameTarget::Dock.current(cx);

        // One placement, one width, one frame. Voice and account are not
        // independent absolute overlays: they move together in Layout Editor.
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("unified-voice-account-dock")
                            .w_full()
                            .flex()
                            .flex_col()
                            .rounded(radius)
                            .border_1()
                            .border_color(colors.border)
                            .bg(Region::Dock.tint(colors.background, cx))
                            .shadow_lg()
                            .overflow_hidden()
                            .occlude()
                            // Reveal a fixed-size upper section inside the same
                            // frame. Keep the account row and widget width stable.
                            .when(progress > 0., |dock| {
                                dock.child(div().relative().w_full().h(px(voice_height * progress))
                                    .flex_shrink_0().overflow_hidden()
                                    .child(div().absolute().bottom_0().left_0().right_0()
                                        .h(px(voice_height)).flex().flex_col().opacity(progress)
                                        .child(self.voice_dock_section(cx))
                                        .child(div().w_full().h(px(VOICE_DOCK_DIVIDER_HEIGHT))
                                            .flex_shrink_0().bg(colors.border)))
                                    .when(progress < 1., |section| {
                                        section.child(div().absolute().inset_0().occlude())
                                    }))
                            })
                            .child(self.account_panel(cx))
                    )
                    .when(self.layout_editor.editing(), |panel| {
                        panel.child(
                            div()
                                .id("account-panel-move-grip")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .cursor_grab()
                                .rounded(radius)
                                .border_2()
                                .border_color(colors.ring)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .rounded(radius)
                                        .bg(colors.sidebar)
                                        .text_sm()
                                        .child(tr("layout.drag_hint"))
                                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                                            crate::locale::tf!("layout.panel_width", width = crate::locale::number(width.round() as u64)),
                                        )),
                                )
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                                        view.begin_widget_drag(widget, event, window, cx);
                                    }),
                                ),
                        )
                        .child(self.account_resize_grips(cx))
                    }),
            )
    }

    fn account_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let user = self.display_user().expect("account panel requires a user");
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let name = user.label().to_owned();
        let popup_surface = self.account_popup_surface.entity_id();
        let account_trigger = self.popover_triggers.account.clone();
        let presence_trigger = self.popover_triggers.presence.clone();

        let avatar = if let Some(image) = &self.account_avatar {
            div()
                .size(px(30.0))
                .rounded(super::people::portrait_radius(px(30.), cx))
                .overflow_hidden()
                .child(
                    img(image.clone())
                        .size_full()
                        .rounded(super::people::portrait_radius(px(30.), cx))
                        .object_fit(gpui::ObjectFit::Cover)
                        .id("account-panel-avatar-image"),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(30.0))
                .rounded(super::people::portrait_radius(px(30.), cx))
                .bg(colors.list_active)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(initial(&name))
                .into_any_element()
        };

        div()
            .id("account-panel")
            .w_full()
            .h(px(ACCOUNT_ROW_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        Button::new("my-profile")
                            .ghost()
                            .row()
                            .w_full()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .h(px(44.0))
                            .px_1()
                            .py_0()
                            .justify_center()
                            // The account is labelled; no hover tooltip can linger after opening the profile.
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .gap_2()
                                    .when(!bash::active(cx), |row| row.child(div().relative().flex_shrink_0().child(avatar)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .flex()
                                            .flex_col()
                                            .items_start()
                                            .child(
                                                div()
                                                    .max_w_full()
                                                    .truncate()
                                                    .text_sm()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .max_w_full()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(colors.muted_foreground)
                                                    .child(format!("@{}", user.username)),
                                            ),
                                    ),
                            )
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.dismiss_mini_profile_now(window, cx);
                                view.toggle_account_mini(cx);
                            })),
                    )
                    .child(
                        gpui::canvas(
                            move |bounds, window, _| {
                                if let Ok(mut stored) = account_trigger.lock() {
                                    if *stored != Some(bounds) {
                                        *stored = Some(bounds);
                                        window.on_next_frame(move |_, cx| cx.notify(popup_surface));
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            // Presence is managed only from the persistent account bar.
            // Opening the mini-profile must never hide this control.
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(
                        Button::new("my-presence")
                            .ghost()
                            .size(px(30.))
                            .p_0()
                            .child(super::people::presence_indicator(
                                self.own_presence_status(),
                                px(18.),
                                cx,
                            ))
                            .disabled(self.presence_pending)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.dismiss_mini_profile_now(window, cx);
                                view.account_mini_open = false;
                                view.presence_menu_open = !view.presence_menu_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        gpui::canvas(
                            move |bounds, window, _| {
                                if let Ok(mut stored) = presence_trigger.lock() {
                                    if *stored != Some(bounds) {
                                        *stored = Some(bounds);
                                        window.on_next_frame(move |_, cx| cx.notify(popup_surface));
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .child(
                Button::new("settings")
                    .ghost()
                    .size(px(30.0))
                    .flex_shrink_0()
                    .p_0()
                    .child(workspace_icon(SETTINGS, 18., cx))
                    // Avoid stale native tooltip when this button opens a modal.
                    .on_click(cx.listener(|view, _, window, cx| view.show_settings(window, cx))),
            )
    }

    /// Toggle the single account popover. Switching channels or servers does
    /// not alter its global identity; server profile is an explicit action.
    fn toggle_account_mini(&mut self, cx: &mut Context<Self>) {
        self.accounts_menu_open = false;
        self.account_mini_open = !self.account_mini_open;
        self.presence_menu_open = false;
        if !self.account_mini_open || self.account_mini_loading {
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.account_mini_loading = true;
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self
            .runtime
            .spawn(async move { api.profile(&session, &session.user.id).await });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let request = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return None;
                }
                view.account_mini_loading = false;
                if let Ok(Ok(profile)) = result {
                    let changed_banner = view
                        .account_mini_details
                        .as_ref()
                        .and_then(|old| old.banner_url.as_deref())
                        != profile.banner_url.as_deref();
                    if changed_banner {
                        view.account_mini_banner = None;
                    }
                    let banner = profile
                        .banner_url
                        .as_ref()
                        .filter(|url| !url.is_empty())
                        .map(|url| {
                            view.request_image(url.clone(), crate::server_icons::decode_banner)
                        });
                    view.account_mini_details = Some(profile);
                    cx.notify();
                    banner
                } else {
                    // The card remains usable with the session's name/avatar
                    // even if the profile endpoint is unavailable.
                    cx.notify();
                    None
                }
            });
            let Ok(Some(request)) = request else {
                return;
            };
            if let Ok(Some(banner)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.account_mini_banner = Some(banner);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn bookmarks_rail_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let trigger = self.inbox.bookmarks_trigger.clone();
        div().relative().flex_shrink_0()
            .child(rail_action("rail-bookmarks", tr("chat_tools.bookmarks"), crate::server_icons::BOOKMARK, cx)
                .selected(self.inbox.is_open() && self.inbox.tab.bookmarks())
                .on_click(cx.listener(|view, _, window, cx| view.toggle_bookmarks(window, cx))))
            .child(gpui::canvas(move |bounds, _, _| {
                if let Ok(mut stored) = trigger.lock() { *stored = Some(bounds); }
            }, |_, _, _, _| {}).absolute().inset_0())
    }

    fn server_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let mut rail = div()
            .id("servers")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .items_center()
            .w(px(RAIL_WIDTH))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .py_2()
            .gap_1()
            .bg(Region::Rail.surface(cx))
            .border_r_1()
            .border_color(colors.border)
            .child(
                Button::new("home")
                    .size(px(38.0))
                    .p_0()
                    .child(workspace_icon(MAIL, 19., cx))
                    .when(self.server.is_some(), |button| {
                        button.tooltip(tr("app.home"))
                    })
                    .selected(self.server.is_none())
                    .on_click(cx.listener(|view, _, window, cx| view.show_home(window, cx))),
            )
            .child(self.bookmarks_rail_button(cx))
            .children(self.servers.iter().map(|server| {
                let selected = self
                    .server
                    .as_ref()
                    .is_some_and(|item| item.id == server.id);
                let badge = if bash::active(cx) {
                    div().text_sm().text_color(if selected { colors.primary } else { colors.foreground })
                        .child(format!("[{}]", initial(&server.name))).into_any_element()
                } else if let Some(icon) = self.server_icons.get(&server.id) {
                    img(icon.clone())
                        .size(px(36.0))
                        .rounded(super::people::portrait_radius(px(36.), cx))
                        .object_fit(gpui::ObjectFit::Cover)
                        .id(SharedString::from(format!("server-rail-icon-{}", server.id)))
                        .into_any_element()
                } else {
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(initial(&server.name))
                        .into_any_element()
                };
                let menu_id = server.id.clone();
                let server = server.clone();
                let button = Button::new(SharedString::from(format!("server-{}", server.id)))
                    .size(px(38.0))
                    .p_0()
                    .selected(selected)
                    .when(!selected, |button| button.tooltip(server.name.clone()))
                    .child(badge)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select_server(server.clone(), window, cx);
                    }));

                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.open_server_context_menu(menu_id.clone(), event.position, window, cx);
                    }))
                    .when(selected, |row| {
                        row.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(9.0))
                                .w(px(2.0))
                                .h(px(20.0))
                                .bg(colors.list_active_border),
                        )
                    })
                    .child(button)
            }));

        if !self.servers.is_empty() {
            rail = rail.child(
                div()
                    .w(px(20.0))
                    .h(px(1.0))
                    .my_1()
                    .flex_shrink_0()
                    .bg(colors.border),
            );
        }
        rail = rail.child(
            rail_action("rail-add-server", tr("app.add_server"), ADD, cx)
                .disabled(self.server_action_pending)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.open_server_chooser(window, cx);
                })),
        );

        div()
            .relative()
            .flex()
            .flex_col()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .child(rail.flex_1().track_scroll(&self.rail_wheel.handle))
            .child(self.vertical_wheel_mask(VerticalRegion::ServerRail, cx))
    }

    fn invite_feedback(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div().when_some(self.invite_result.as_ref(), |panel, result| {
            let message = match result {
                Ok(link) => div().text_xs()
                    .child(crate::locale::tf!("invitations.link_copied", link = link))
                    .into_any_element(),
                Err(error) => notice(error.clone(), colors.danger).into_any_element(),
            };
            panel.p_2().flex().items_center().gap_2().border_b_1().border_color(colors.border)
                .child(div().flex_1().min_w(px(0.)).child(message))
                .child(icon_button("dismiss-invite", crate::locale::tr("common.close"), crate::server_icons::CLOSE)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invite_result = None;
                        cx.notify();
                    })))
        })
    }

}

pub(super) fn icon_button(
    id: impl Into<gpui::ElementId>,
    tooltip: impl Into<SharedString>,
    icon: &'static str,
) -> crate::ui::controls::Button {
    super::controls::icon_action(id, tooltip, icon)
}

fn workspace_icon(icon: &'static str, size:f32, cx:&gpui::App) -> gpui::AnyElement {
    use crate::appearance::themes::{aero,ConversationDesign};
    if bash::active(cx) {
        if let Some(text) = bash::glyph(icon) {
            return div().font_family(bash::FONT).text_size(px(12.)).child(text).into_any_element();
        }
    }
    aero::icon(ConversationDesign::current(cx) == ConversationDesign::Glass,icon,px(size))
}

fn rail_action(id: &'static str, tooltip: &'static str, icon: &'static str, cx:&gpui::App) -> Button {
    Button::new(id)
        .size(px(38.0))
        .p_0()
        .child(workspace_icon(icon, 20., cx))
        .tooltip(tooltip)
}

pub(super) fn sidebar(
    id: &'static str,
    title: &'static str,
    width: f32,
    cx: &Context<Workspace>,
) -> gpui::Stateful<gpui::Div> {
    let colors = Theme::global(cx).colors;
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(px(width))
        .min_h(px(0.0))
        .overflow_y_scroll()
        .gap_1()
        .p_2()
        .when(!wallpaper::enabled(cx), |panel| panel.bg(colors.sidebar))
        .child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(if id == "channels" && bash::active(cx) { "$ tree" } else { title }),
        )
}

pub(super) fn navigation(
    id: String,
    label: impl IntoElement,
    selected: bool,
    cx: &Context<Workspace>,
) -> gpui::Stateful<gpui::Div> {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    div()
        .id(SharedString::from(id))
        .px_2()
        .py_1()
        .rounded(theme.radius)
        .border_l_1()
        .border_color(gpui::transparent_black())
        .text_sm()
        .cursor_pointer()
        .hover(move |style| style.bg(colors.list_hover))
        .when(selected, |style| {
            style
                .bg(colors.list_active)
                .border_color(colors.list_active_border)
        })
        .child(label)
}

pub(super) fn channel_title(channel: &Channel, cx: &gpui::App) -> gpui::Div {
    if bash::active(cx) {
        let kind = if channel.is_rules() { "!" } else if channel.is_voice() { "v" } else { "#" };
        return div().flex().gap_1().min_w(px(0.))
            .child(div().flex_shrink_0().text_color(Theme::global(cx).colors.primary).child(format!("[{kind}]")))
            .child(div().min_w(px(0.)).truncate().child(channel.name.clone()));
    }
    let icon = channel
        .icon
        .as_deref()
        .map(str::trim)
        .filter(|icon| !icon.is_empty())
        .unwrap_or(if channel.is_rules() { "§" } else if channel.is_voice() { "🔊" } else { "#" });
    div()
        .flex()
        .items_center()
        .gap_1()
        .min_w(px(0.0))
        .child(
            div()
                .w(px(24.0))
                .flex_shrink_0()
                .truncate()
                .child(icon.to_owned()),
        )
        .child(div().min_w(px(0.0)).truncate().child(channel.name.clone()))
}

pub(super) fn notice(text: String, color: gpui::Hsla) -> impl IntoElement {
    div().px_3().py_1().text_sm().text_color(color).child(text)
}

pub(super) fn parse_role_color(value: &str) -> Option<gpui::Hsla> {
    let hex = value.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    u32::from_str_radix(hex, 16)
        .ok()
        .map(|value| gpui::rgb(value).into())
}
