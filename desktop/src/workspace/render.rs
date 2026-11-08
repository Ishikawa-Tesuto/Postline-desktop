use crate::locale::tr;
use gpui::prelude::*;
use gpui::{deferred, div, img, px, Context, Render, SharedString, WeakEntity, Window};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::Input,
    Disableable, Selectable, Theme,
};

use postline_core::Channel;

use super::{
    panels::{PanelLayout, RAIL_WIDTH},
    smooth_scroll::VerticalRegion, AuthMode, ServerAction, Workspace,
};
use crate::{
    appearance::{Panel, PRODUCT_NAME},
    server_icons::{action_icon, initial, ADD, JOIN, MAIL, PEOPLE, SETTINGS},
};

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        // Only the opaque base is cached. Fading overlays remain outside this
        // boundary so reused paint cannot retain an earlier animation alpha.
        let body = gpui::AnyView::from(self.base_surface.clone())
            .cached(div().size_full().style().clone());
        div()
            .relative()
            .size_full()
            .bg(colors.background)
            .text_color(colors.foreground)
            .on_mouse_move(cx.listener(|view, _, _, cx| {
                if view.note_ui_activity() { cx.notify(); }
            }))
            .child(body)
            .when(self.presence_menu_open, |root| {
                root.child(self.presence_menu(cx))
            })
            .when(self.account_mini_open && self.session.is_some() && self.modal.is_none(), |root| {
                root.child(self.account_mini_profile(cx))
            })
            .when(self.inbox.visible(), |root| root.child(deferred(self.inbox_surface.clone()).with_priority(1)))
            .when(self.search.quick_open && self.session.is_some() && self.modal.is_none(), |root| {
                root.child(self.quick_search_layer(cx))
            })
            .when(self.panel_drag.is_some(), |root| {
                root.child(self.panel_drag_layer(cx))
            })
            .when(self.context_menu.is_some(), |root| {
                root.child(self.menu_surface.clone())
            })
            .when(self.modal.is_some(), |root| {
                root.child(deferred(self.modal_surface.clone()).with_priority(2))
            })
            .when(self.profile_popover.is_some(), |root| {
                root.child(deferred(self.profile_menu_surface.clone()).with_priority(3))
            })
    }
}

pub(super) enum WorkspaceSurface {
    Base(WeakEntity<Workspace>),
    History(WeakEntity<Workspace>),
    Inbox(WeakEntity<Workspace>),
    InboxContent(WeakEntity<Workspace>),
    Modal(WeakEntity<Workspace>),
    ModalContent(WeakEntity<Workspace>),
    Menu(WeakEntity<Workspace>),
    ProfileMenu(WeakEntity<Workspace>),
}

impl Render for WorkspaceSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = cx.entity().entity_id();
        match self {
            Self::Base(view) => view
                .update(cx, |view, cx| {
                    if view.session.is_some() {
                        view.workspace(window, cx).into_any_element()
                    } else {
                        view.login(cx).into_any_element()
                    }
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
            Self::Inbox(view) => view.update(cx, |view, cx| view.inbox_layer(window, surface, cx))
                .ok().flatten().unwrap_or_else(|| div().into_any_element()),
            Self::InboxContent(view) => view.update(cx, |view, cx| view.inbox_contents(cx).into_any_element())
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
                .update(cx, |view, _| view.context_menu_layer(window, surface))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
            Self::ProfileMenu(view) => view
                .update(cx, |view, cx| view.profile_popover_layer(window, surface, cx))
                .ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element()),
        }
    }
}

impl Workspace {
    fn login(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = theme.radius_lg;
        div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .child(
                div()
                    .flex()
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
                                AuthMode::SignIn => tr("Вход в аккаунт", "Sign in to your account"),
                                AuthMode::Register => tr("Создать аккаунт", "Create an account"),
                                AuthMode::VerifyEmail => tr("Подтверждение почты", "Email verification"),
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
                                    .child(tr("Пароль — минимум 8 символов.", "Password — at least 8 characters.")),
                            )
                    })
                    .when(self.auth_mode == AuthMode::SignIn, |panel| {
                        panel.child(
                            Button::new("sign-in")
                                .primary()
                                .label(if self.restore_pending {
                                    tr("Восстанавливаем вход…", "Restoring session…")
                                } else if self.login_pending {
                                    tr("Подключение…", "Connecting…")
                                } else {
                                    tr("Войти", "Sign in")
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
                                    tr("Создание аккаунта…", "Creating account…")
                                } else {
                                    tr("Зарегистрироваться", "Register")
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
                                        .child(tr("Укажите почту аккаунта, чтобы получить новую ссылку подтверждения.", "Enter your account email to request a new verification link.")),
                                )
                            })
                            .child(
                                Button::new("resend-verification")
                                    .primary()
                                    .label(if self.login_pending {
                                        tr("Отправляем…", "Sending…")
                                    } else {
                                        tr("Отправить письмо повторно", "Resend verification email")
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
                                    .label(tr("Нет аккаунта? Зарегистрироваться", "New to Postline? Register"))
                                    .disabled(self.login_pending)
                                    .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::Register, cx))),
                            )
                            .child(
                                Button::new("need-verification")
                                    .ghost()
                                    .label(tr("Не пришло письмо?", "Need a verification email?"))
                                    .disabled(self.login_pending)
                                    .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::VerifyEmail, cx))),
                            )
                    })
                    .when(self.auth_mode != AuthMode::SignIn, |panel| {
                        panel.child(
                            Button::new("go-login")
                                .ghost()
                                .label(if self.auth_mode == AuthMode::VerifyEmail {
                                    tr("Подтвердили почту? Войти", "Verified your email? Sign in")
                                } else {
                                    tr("Уже есть аккаунт? Войти", "Already have an account? Sign in")
                                })
                                .disabled(self.login_pending)
                                .on_click(cx.listener(|view, _, _, cx| view.set_auth_mode(AuthMode::SignIn, cx))),
                        )
                    })
                    .when(self.auth_mode == AuthMode::SignIn && self.restore_retry, |panel| {
                        panel.child(
                            Button::new("restore-login")
                                .ghost()
                                .label(tr("Повторить восстановление", "Retry session restore"))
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
    }

    fn workspace(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_members = self.has_member_panel()
            && crate::appearance::themes::ThemeLibrary::layout(cx).positions.members_visible
                .unwrap_or(window.viewport_size().width >= px(780.0));
        let left_panel = if self.server.is_some() {
            Panel::Channels
        } else {
            Panel::Conversations
        };
        let layout = PanelLayout::for_window(
            window.viewport_size().width.into(),
            self.panel_widths(cx),
            left_panel,
            show_members,
        );
        let colors = Theme::global(cx).colors;
        let inbox_trigger = self.inbox.trigger.clone();
        let search_trigger = self.popover_triggers.quick_search.clone();
        let advanced_search_open = self.modal.as_ref().is_some_and(|modal| {
            matches!(&modal.content, super::modals::ModalContent::Search)
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .px_3()
                    .h(px(42.0))
                    .bg(crate::appearance::themes::surface(crate::appearance::themes::Surface::Toolbar,cx))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(colors.accent)
                            .text_color(colors.accent_foreground)
                            .child(action_icon(MAIL).size(px(16.0))),
                    )
                    .when(window.viewport_size().width >= px(440.), |bar| bar.child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(PRODUCT_NAME),
                    ))
                    .child(div().flex_1())
                    .when(self.has_member_panel(), |bar| {
                        bar.child(
                            icon_button(
                                "toggle-members",
                                if show_members {
                                    tr("Скрыть участников", "Hide members")
                                } else {
                                    tr("Показать участников", "Show members")
                                },
                                PEOPLE,
                            )
                            .selected(show_members)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    crate::appearance::AppearancePreferences::set_options(cx, |options| options.positions.members_visible=Some(!show_members));
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(div().relative().flex_shrink_0().debug_selector(|| "inbox-trigger".into())
                        .child(icon_button("header-inbox", tr("Входящие", "Inbox"), crate::server_icons::INBOX)
                        .relative().selected(self.inbox.is_open())
                        .when(self.inbox.dirty || self.inbox.unread_count()>0, |button| button.child(
                            div().absolute().right(px(3.)).top(px(3.)).size(px(6.)).rounded(Theme::global(cx).radius).bg(colors.primary)))
                        .on_click(cx.listener(|view, _, window, cx| view.toggle_inbox(window,cx))))
                        .child(gpui::canvas(move |bounds, _, _| {
                            if let Ok(mut stored) = inbox_trigger.lock() { *stored = Some(bounds); }
                        }, |_, _, _, _| {}).absolute().inset_0()))
                    .child(div().w(px((f32::from(window.viewport_size().width)*0.32).clamp(120.,260.))).min_w(px(100.0)).flex_shrink_0().debug_selector(|| "header-search".into())
                        .flex().items_center().gap_1()
                        .when(!advanced_search_open, |bar| {
                            bar.child(div().flex_1().min_w(px(0.0))
                                .child(Input::new(&self.search.query)))
                        })
                        .when(advanced_search_open, |bar| {
                            bar.child(div().flex_1().min_w(px(0.0))
                                .text_sm().text_color(colors.muted_foreground)
                                .child(tr("Поиск сообщений", "Search messages")))
                        })
                        .child(div().relative().flex_shrink_0()
                            .child(icon_button(
                                "global-message-search",
                                tr("Быстрый поиск", "Quick search"),
                                crate::server_icons::SEARCH,
                            ).on_click(cx.listener(|view, _, window, cx| view.open_search(window, cx))))
                            .child(gpui::canvas(move |bounds, _, _| {
                                if let Ok(mut stored) = search_trigger.lock() {
                                    *stored = Some(bounds);
                                }
                            }, |_, _, _, _| {}).absolute().inset_0()))),
            )
            .child(self.workspace_columns(&layout, left_panel, show_members, cx))
    }

    fn workspace_columns(&self,layout:&PanelLayout,navigation:Panel,members:bool,cx:&mut Context<Self>)->impl IntoElement {
        use crate::appearance::themes::{columns,Column,ThemeLibrary};
        let positions=ThemeLibrary::layout(cx).positions;
        div().flex().flex_1().min_h(px(0.)).children(columns(positions,members).into_iter().map(|slot|match slot {
            Column::Navigation=>self.left_navigation(layout.left,cx).into_any_element(),
            Column::NavigationHandle=>self.panel_handle(navigation,layout.left,layout.limit(navigation),cx).into_any_element(),
            Column::Members=>self.member_sidebar(layout.right,cx).into_any_element(),
            Column::MembersHandle=>self.panel_handle(Panel::Members,layout.right,layout.limit(Panel::Members),cx).into_any_element(),
            Column::Center=>div().flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.))
                .bg(crate::appearance::themes::surface(crate::appearance::themes::Surface::Canvas,cx))
                .child(self.invite_feedback(cx)).child(if self.server.is_none()&&self.channel.is_none(){self.home_page(layout,cx).into_any_element()}else{self.chat(cx).into_any_element()}).into_any_element(),
        }))
    }

    fn left_navigation(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(RAIL_WIDTH + width))
            .min_h(px(0.0))
            .bg(crate::appearance::themes::surface(crate::appearance::themes::Surface::Panel,cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .when(crate::appearance::themes::ThemeLibrary::layout(cx).positions.navigation==crate::appearance::themes::Side::Right,|row|row.flex_row_reverse())
                    .child(self.server_rail(cx))
                    .child(if self.server.is_none() {
                        self.dm_sidebar(width, cx).into_any_element()
                    } else {
                        self.channel_sidebar(width, cx).into_any_element()
                    }),
            )
            .child(self.account_panel(cx))
    }

    fn account_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let user = &self
            .session
            .as_ref()
            .expect("account panel requires a session")
            .user;
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = theme.radius;
        let name = user.label().to_owned();
        let account_trigger = self.popover_triggers.account.clone();
        let presence_trigger = self.popover_triggers.presence.clone();

        let avatar = if let Some(image) = &self.account_avatar {
            div()
                .size(px(30.0))
                .rounded(super::people::portrait_radius(px(30.), cx))
                .overflow_hidden()
                .child(img(image.clone())
                    .size_full()
                    .rounded(super::people::portrait_radius(px(30.), cx))
                    .object_fit(gpui::ObjectFit::Cover))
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

        div().flex_shrink_0().p_2().child(
            div()
                .id("account-panel")
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .rounded(radius)
                .bg(colors.background)
                .border_1()
                .border_color(colors.border)
                .child(div().relative().flex_1().min_w(px(0.0))
                    .child(Button::new("my-profile")
                        .ghost()
                        .w_full()
                        .min_w(px(0.0))
                        .h(px(44.0))
                        .px_2()
                        .justify_start()
                        // The account is labelled; no hover tooltip can linger after opening the profile.
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .min_w(px(0.0))
                                .gap_2()
                                .child(
                                    div()
                                        .relative()
                                        .flex_shrink_0()
                                        .child(avatar),
                                )
                                .child(
                                    div()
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
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.toggle_account_mini(cx);
                        })))
                    .child(gpui::canvas(move |bounds, _, _| {
                        if let Ok(mut stored) = account_trigger.lock() {
                            *stored = Some(bounds);
                        }
                    }, |_, _, _, _| {}).absolute().inset_0()))
                // Presence is managed only from the persistent account bar.
                // Opening the mini-profile must never hide this control.
                .child(div().relative().flex_shrink_0()
                    .child(Button::new("my-presence")
                        .ghost().size(px(34.)).p_0()
                        .child(super::people::presence_indicator(
                            self.own_presence_status(), px(18.), cx))
                        .disabled(self.presence_pending)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.account_mini_open = false;
                            view.presence_menu_open = !view.presence_menu_open;
                            cx.notify();
                        })))
                    .child(gpui::canvas(move |bounds, _, _| {
                        if let Ok(mut stored) = presence_trigger.lock() {
                            *stored = Some(bounds);
                        }
                    }, |_, _, _, _| {}).absolute().inset_0()))
                .child(
                    Button::new("settings")
                        .ghost()
                        .size(px(34.0))
                        .p_0()
                        .child(action_icon(SETTINGS).size(px(18.0)))
                        // Avoid stale native tooltip when this button opens a modal.
                        .on_click(
                            cx.listener(|view, _, window, cx| view.show_settings(window, cx)),
                        ),
                ),
        )
    }

    /// Toggle the single account popover. Switching channels or servers does
    /// not alter its global identity; server profile is an explicit action.
    fn toggle_account_mini(&mut self, cx: &mut Context<Self>) {
        self.account_mini_open = !self.account_mini_open;
        self.presence_menu_open = false;
        if !self.account_mini_open || self.account_mini_loading {
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else { return; };
        self.account_mini_loading = true;
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            api.profile(&session, &session.user.id).await
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let request = view.update(cx, |view, cx| {
                if view.account_revision != revision { return None; }
                view.account_mini_loading = false;
                if let Ok(Ok(profile)) = result {
                    let changed_banner = view.account_mini_details.as_ref()
                        .and_then(|old| old.banner_url.as_deref())
                        != profile.banner_url.as_deref();
                    if changed_banner { view.account_mini_banner = None; }
                    let banner = profile.banner_url.as_ref()
                        .filter(|url| !url.is_empty())
                        .map(|url| view.request_image(url.clone(), crate::server_icons::decode_banner));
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
            let Ok(Some(request)) = request else { return; };
            if let Ok(Some(banner)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.account_mini_banner = Some(banner);
                        cx.notify();
                    }
                });
            }
        }).detach();
        cx.notify();
    }

    fn account_mini_profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let user = &self.session.as_ref().expect("mini profile requires a session").user;
        let user_id = user.id.clone();
        let name = self.account_mini_details.as_ref()
            .and_then(|profile| profile.global_name.as_deref())
            .unwrap_or_else(|| user.label()).to_owned();
        let handle = format!("@{}", user.username);
        let avatar = self.account_avatar.clone();
        let banner = self.account_mini_banner.clone();
        let bio = self.account_mini_details.as_ref()
            .and_then(|profile| profile.bio.as_ref())
            .filter(|bio| !bio.trim().is_empty()).cloned();
        let radius = super::people::portrait_radius(px(68.), cx);
        let card_radius = Theme::global(cx).radius;
        div()
            .id("account-mini-profile")
            .absolute()
            .left(px(12.))
            .bottom(px(78.))
            .w(px(310.))
            .rounded(card_radius)
            .overflow_hidden()
            .border_1()
            .border_color(colors.border)
            .shadow_lg()
            .bg(colors.popover)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                // The trigger itself owns the close-on-second-click behavior.
                if view.popover_triggers.account.lock().ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                view.account_mini_open = false;
                cx.notify();
            }))
            // Banner and portrait are clipped to the outer card radius.
            .child(div().relative().w_full().h(px(110.))
                .bg(colors.list_active)
                .children(banner.into_iter().map(|image| {
                    img(image).size_full().object_fit(gpui::ObjectFit::Cover)
                })))
            .child(div().px_4().pb_4().flex().flex_col().gap_3()
                .child(div().flex().items_end()
                    .child(
                        div().id("mini-account-avatar").mt(px(-30.)).size(px(68.))
                            .relative().flex_shrink_0().cursor_pointer()
                            .rounded(radius).overflow_hidden()
                            .border_2().border_color(colors.popover)
                            .bg(colors.list_active)
                            .child(if let Some(image) = avatar {
                                img(image).size_full().rounded(radius)
                                    .object_fit(gpui::ObjectFit::Cover).into_any_element()
                            } else {
                                div().size_full().flex().items_center().justify_center()
                                    .child(initial(&name)).into_any_element()
                            })
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.account_mini_open = false;
                                view.show_global_profile(user_id.clone(), window, cx);
                            }))
                    ))
                .child(div().flex().flex_col().gap_1()
                    .child(
                        div().id("mini-account-name").cursor_pointer()
                            .font_weight(gpui::FontWeight::SEMIBOLD).text_lg()
                            .child(name)
                            .on_click(cx.listener({
                                let id = user.id.clone();
                                move |view, _, window, cx| {
                                    view.account_mini_open = false;
                                    view.show_global_profile(id.clone(), window, cx);
                                }
                            }))
                    )
                    .child(div().text_sm().text_color(colors.muted_foreground)
                        .child(handle)))
                .children(bio.map(|bio| {
                    div().w_full().min_w(px(0.)).border_l_2().border_color(colors.border)
                        .pl_3().text_sm().line_height(px(19.))
                        .max_h(px(57.)).overflow_hidden().child(bio)
                }))
            )
    }

    fn presence_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let current = self.presence_mode.as_str();
        div()
            .id("global-presence-menu")
            .absolute()
            .left(px(50.))
            .bottom(px(72.))
            .w(px(245.))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.popover)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if view.popover_triggers.presence.lock().ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                view.presence_menu_open = false;
                cx.notify();
            }))
            .children([
                ("online", tr("В сети", "Online")),
                ("idle", tr("Не активен", "Idle")),
                ("dnd", tr("Не беспокоить", "Do not disturb")),
                ("invisible", tr("Невидимый", "Invisible")),
            ].into_iter().map(|(mode, label)| {
                Button::new(gpui::SharedString::from(format!("presence-{mode}")))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .selected(current == mode)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(super::people::presence_indicator(mode, px(18.), cx))
                            .child(label),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_global_presence(mode, cx);
                    }))
            }))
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
            .bg(crate::appearance::themes::surface(crate::appearance::themes::Surface::Panel,cx))
            .border_r_1()
            .border_color(colors.border)
            .child(
                Button::new("home")
                    .size(px(38.0))
                    .p_0()
                    .child(action_icon(MAIL).size(px(19.0)))
                    .when(self.server.is_some(), |button| button.tooltip(tr("Главная", "Home")))
                    .selected(self.server.is_none())
                    .on_click(cx.listener(|view, _, window, cx| view.show_home(window, cx))),
            )
            .children(self.servers.iter().map(|server| {
                let selected = self
                    .server
                    .as_ref()
                    .is_some_and(|item| item.id == server.id);
                let badge = if let Some(icon) = self.server_icons.get(&server.id) {
                    img(icon.clone())
                        .size(px(36.0))
                        .rounded(super::people::portrait_radius(px(36.), cx))
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(initial(&server.name))
                        .into_any_element()
                };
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
        for (action, icon) in [(ServerAction::Create, ADD), (ServerAction::Join, JOIN)] {
            rail = rail.child(
                rail_action(action.title(), action.title(), icon)
                    .disabled(self.server_action_pending)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_server_action(action, window, cx);
                    })),
            );
        }

        div().relative().flex().flex_col().w(px(RAIL_WIDTH)).h_full().flex_shrink_0()
            .child(rail.flex_1().track_scroll(&self.rail_wheel.handle))
            .child(self.vertical_wheel_mask(VerticalRegion::ServerRail, cx))
    }

    fn invite_feedback(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div().when_some(self.invite_result.as_ref(), |panel, result| {
            let panel = panel.p_3().border_b_1().border_color(colors.border);
            match result {
                Ok(code) => panel.child(div().text_xs().child(crate::locale::localized_format!(
                    "Код скопирован: {code}",
                    "Code copied: {code}"
                ))),
                Err(error) => panel.child(notice(error.clone(), colors.danger)),
            }
        })
    }

    fn channel_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.server_header(width, cx);
        let mut channels = sidebar(
            "channels",
            tr("ТЕКСТОВЫЕ КАНАЛЫ", "TEXT CHANNELS"),
            width,
            cx,
        )
        .flex_1();
        for channel in self.channels.iter().filter(|channel| {
            channel
                .category_id
                .as_ref()
                .is_none_or(|id| !self.categories.iter().any(|category| category.id == *id))
        }) {
            channels = channels.child(self.channel_list_row(channel, cx));
        }
        if self.can_manage_channels() {
            channels = channels.child(self.layout_drop_end("root-drop".into(), None, false, cx));
        }
        for category in &self.categories {
            let contents = self
                .channels
                .iter()
                .filter(|channel| channel.category_id.as_deref() == Some(category.id.as_str()));
            if self.can_manage_channels() || contents.clone().next().is_some() {
                channels = channels
                    .child(self.category_toolbar(category, cx))
                    .children(contents.map(|channel| self.channel_list_row(channel, cx)));
                if self.can_manage_channels() {
                    channels = channels.child(self.layout_drop_end(
                        format!("end-{}", category.id),
                        Some(category.id.clone()),
                        false,
                        cx,
                    ));
                }
            }
        }
        if self.can_manage_channels() && !self.categories.is_empty() {
            channels =
                channels.child(self.layout_drop_end("categories-end".into(), None, true, cx));
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .min_h(px(0.0))
            .bg(crate::appearance::themes::surface(crate::appearance::themes::Surface::Panel,cx))
            .children(header)
            .child(div().relative().flex().flex_col().flex_1().min_h(px(0.0))
                .child(channels.track_scroll(&self.channels_wheel.handle))
                .child(self.vertical_wheel_mask(VerticalRegion::Channels, cx)))
    }
}

pub(super) fn icon_button(
    id: impl Into<gpui::ElementId>,
    tooltip: impl Into<SharedString>,
    icon: &'static str,
) -> Button {
    super::controls::icon_action(id, tooltip, icon)
}

fn rail_action(id: &'static str, tooltip: &'static str, icon: &'static str) -> Button {
    Button::new(id)
        .size(px(38.0))
        .p_0()
        .child(action_icon(icon).size(px(20.0)))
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
        .bg(colors.sidebar)
        .child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(title),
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

pub(super) fn channel_title(channel: &Channel) -> gpui::Div {
    let icon = channel
        .icon
        .as_deref()
        .map(str::trim)
        .filter(|icon| !icon.is_empty())
        .unwrap_or("#");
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
