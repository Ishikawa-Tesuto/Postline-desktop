use crate::locale::tr;
use std::sync::Arc;

use chrono::{DateTime, Local};

use gpui::prelude::*;
use gpui::{
    actions, div, img, linear_color_stop, linear_gradient, point, px, rems, rgba, AnyElement, App,
    AppContext, Bounds, BoxShadow, ClipboardItem, Context, Element, ElementId, Entity, FocusHandle,
    GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton, ObjectFit,
    Pixels, Render, RenderImage, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::Input,
    Disableable, Icon, IconName, Selectable, Theme,
};
use lunarus_core::Profile;

use super::{
    channel_layout::LayoutDialog,
    motion::{self, Motion},
    server_settings::ServerSettings,
    Workspace,
};
use crate::{
    appearance::{AppearancePreferences, ThemeChoice},
    server_icons::{decode_banner, initial},
};

const MODAL_CONTEXT: &str = "LunarusModal";

actions!(
    lunarus_modal,
    [
        DismissModal,
        ConfirmModal,
        NextModalControl,
        PreviousModalControl
    ]
);

pub(crate) fn init(cx: &mut App) {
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
    pub(super) sequence: usize,
    motion: Motion,
}

pub(super) enum ModalContent {
    ServerAction,
    ServerSettings(ServerSettings),
    Layout(LayoutDialog),
    DeleteMessage(u64),
    Settings(SettingsTab),
    Profile {
        card: Entity<ProfileCard>,
        own: bool,
        user_id: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    Appearance,
    Chat,
    Account,
    Security,
}

impl SettingsTab {
    const ALL: [Self; 4] = [Self::Appearance, Self::Chat, Self::Account, Self::Security];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => tr("Оформление", "Appearance"),
            Self::Chat => tr("Чат", "Chat"),
            Self::Account => tr("Аккаунт", "Account"),
            Self::Security => tr("Безопасность", "Security"),
        }
    }
}

pub(super) fn settings_nav_button(label: &'static str) -> Button {
    Button::new(label)
        .ghost()
        .h_auto()
        .min_h(px(32.))
        .min_w(px(0.))
        .px_2()
        .py_1()
        .justify_start()
        .child(div().flex_1().min_w(px(0.)).child(label))
}

pub(super) fn entity_settings(
    tabs: Option<impl IntoElement>,
    body: impl IntoElement,
    cx: &Context<Workspace>,
) -> impl IntoElement {
    let border = Theme::global(cx).colors.border;
    let framed = tabs.is_some();
    div()
        .flex()
        .gap_4()
        .when(framed, |shell| shell.size_full().min_h(px(0.0)))
        .when_some(tabs, |shell, tabs| {
            shell.child(
                div()
                    .id("entity-settings-tabs")
                    .overflow_y_scroll()
                    .w(rems(12.0))
                    .max_w(gpui::relative(0.36))
                    .flex_shrink_0()
                    .overflow_x_hidden()
                    .border_r_1()
                    .border_color(border)
                    .child(div().min_w(px(0.)).mr_3().child(tabs)),
            )
        })
        .child(
            div()
                .id("entity-settings-body")
                .flex_1()
                .min_w(px(0.0))
                .when(framed, |pane| {
                    pane.min_h(px(0.0)).overflow_y_scroll().pr_2()
                })
                .child(body),
        )
}

impl Workspace {
    pub(super) fn open_modal(
        &mut self,
        content: ModalContent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu(window, cx);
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
            sequence: self.modal_sequence,
            motion: Motion::new(
                cx.global::<AppearancePreferences>().options.animate_modals,
                165,
                135,
            ),
        });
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
        if self.server_action_pending
            || self.delete_pending
            || self.server_settings_pending()
            || self.layout_dialog_pending()
        {
            return;
        }
        let Some(modal) = &mut self.modal else { return };
        if modal.motion.closing() {
            return;
        }
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(duration) = modal.motion.close(animated) else {
            self.dismiss_modal_now(window, cx);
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
                    view.dismiss_modal_now(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn dismiss_modal_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.modal.take() {
            self.discard_artwork_editor(window);
            self.artwork_loading = false;
            self.artwork_error = None;
            self.server_action = None;
            self.server_action_error = None;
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
            || self.server_settings_pending()
            || self.layout_dialog_pending()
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

    pub(super) fn modal_layer(
        &self,
        window: &Window,
        surface: gpui::EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.modal.as_ref()?;
        let framed = self.artwork.is_none()
            && match &modal.content {
                ModalContent::Layout(dialog) => dialog.channel_settings(),
                ModalContent::ServerSettings(_) | ModalContent::Settings(_) => true,
                _ => false,
            };
        let (title, width, height, body) = if let Some(editor) = &self.artwork {
            (
                tr("Редактор изображения", "Image editor"),
                500.0,
                510.0,
                self.artwork_body(editor, window, cx).into_any_element(),
            )
        } else {
            match &modal.content {
                ModalContent::ServerAction => {
                    let action = self.server_action?;
                    (
                        action.title(),
                        420.0,
                        245.0,
                        self.server_action_body(cx).into_any_element(),
                    )
                }
                ModalContent::Layout(dialog) => (
                    dialog.action.title(),
                    if dialog.channel_settings() {
                        880.0
                    } else {
                        520.0
                    },
                    dialog.window_height(),
                    self.layout_editor_body(dialog, cx).into_any_element(),
                ),
                ModalContent::ServerSettings(settings) => (
                    tr("Настройки сервера", "Server settings"),
                    1010.0,
                    700.0,
                    self.server_settings_body(
                        settings,
                        window.viewport_size().width >= px(790.0),
                        cx,
                    )
                    .into_any_element(),
                ),
                ModalContent::Settings(tab) => (
                    tr("Настройки", "Settings"),
                    750.0,
                    520.0,
                    self.settings_body(*tab, cx).into_any_element(),
                ),
                ModalContent::DeleteMessage(_) => (
                    tr("Удалить сообщение?", "Delete message?"),
                    420.0,
                    145.0,
                    self.delete_message_body(cx).into_any_element(),
                ),
                ModalContent::Profile { card, own, user_id } => (
                    if *own {
                        tr("Мой профиль", "My profile")
                    } else {
                        tr("Профиль", "Profile")
                    },
                    460.0,
                    490.0,
                    self.profile_body(card, *own, user_id, cx)
                        .into_any_element(),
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
            && !self.server_settings_pending()
            && !self.layout_dialog_pending();
        let focus = modal.focus.clone();
        let (scrim_top, scrim_bottom) = if Theme::global(cx).mode.is_dark() {
            (rgba(0x151019a6), rgba(0x09070ddb))
        } else {
            (rgba(0x3529358c), rgba(0x130d19bc))
        };

        let layer = div()
            .id("lunarus-modal-layer")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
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
                } else if view.server_action.is_some() {
                    view.submit_server_action(window, cx);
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
        let panel = ScaledModal {
            body: Some(
                div()
                    .id("modal-frame")
                    .w(rems(width / 16.0))
                    .h(rems(height / 16.0))
                    .text_base()
                    .relative()
                    .occlude()
                    .overflow_hidden()
                    .bg(colors.background)
                    .map(|mut frame| {
                        let stroke = Some(rems(1.0 / 16.0).into());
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
                    .child(
                        div()
                            .size_full()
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
                                        header.style().border_widths.bottom =
                                            Some(rems(1.0 / 16.0).into());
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
                                                .child(Icon::new(IconName::Close).size(rems(1.0)))
                                                .tooltip(tr("Закрыть", "Close"))
                                                .on_click(cx.listener(|view, _, window, cx| {
                                                    view.close_modal(window, cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("modal-content")
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .when(!framed, |content| content.overflow_y_scroll())
                                    .p_4()
                                    .children(self.artwork_error.iter().map(|error| {
                                        div()
                                            .mb_2()
                                            .text_sm()
                                            .text_color(colors.danger)
                                            .child(error.clone())
                                    }))
                                    .child(body),
                            ),
                    ),
            ),
            progress,
        };
        let scene = ModalScene {
            layer,
            scrim,
            panel,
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

    fn server_action_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = Theme::global(cx).danger;
        let pending = self.server_action_pending;
        let label = self
            .server_action
            .map(|action| action.confirmation())
            .unwrap_or(tr("Подтвердить", "Confirm"));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(Input::new(&self.server_entry).disabled(pending))
            .children(
                self.server_action_error
                    .iter()
                    .cloned()
                    .map(|error| div().text_sm().text_color(danger).child(error)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("server-cancel")
                            .label(tr("Отмена", "Cancel"))
                            .disabled(pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("server-confirm")
                            .primary()
                            .label(if pending {
                                tr("Выполняется…", "Working…")
                            } else {
                                label
                            })
                            .disabled(pending)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.submit_server_action(window, cx)
                            })),
                    ),
            )
    }

    pub(super) fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.server_action_pending {
            self.open_modal(ModalContent::Settings(SettingsTab::Appearance), window, cx);
        }
    }

    fn settings_body(&self, selected: SettingsTab, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let tabs = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(SettingsTab::ALL.map(|tab| {
                settings_nav_button(tab.label())
                    .selected(tab == selected)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(OpenModal {
                            content: ModalContent::Settings(selected),
                            ..
                        }) = &mut view.modal
                        {
                            *selected = tab;
                            if tab == SettingsTab::Security {
                                view.load_security_sessions(true, window, cx);
                            }
                            cx.notify();
                        }
                    }))
            }));

        let preferences = cx.global::<AppearancePreferences>();
        let options = preferences.options;
        let save_error = preferences.save_error;
        let content = div().flex().flex_col().gap_4().child(
            div()
                .text_xl()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(selected.label()),
        );
        let content =
            match selected {
                SettingsTab::Appearance => content
                    .child(settings_section(
                        tr("Язык", "Language"),
                        colors.muted_foreground,
                    ))
                    .child(div().flex().flex_wrap().gap_2().children(
                        crate::locale::Language::ALL.map(|language| {
                            Button::new(language.key())
                                .label(language.label())
                                .selected(options.language == language)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    language.activate();
                                    AppearancePreferences::set_options(cx, |options| {
                                        options.language = language
                                    });
                                    for (input, label) in [
                                        (&view.email, tr("Электронная почта", "Email")),
                                        (&view.password, tr("Пароль", "Password")),
                                        (&view.draft, tr("Написать сообщение", "Write a message")),
                                    ] {
                                        input.update(cx, |input, cx| {
                                            input.set_placeholder(label, window, cx)
                                        });
                                    }
                                    view.home.update_language(window, cx);
                                    cx.notify();
                                }))
                        }),
                    ))
                    .child(settings_section(
                        tr("Тема клиента", "App theme"),
                        colors.muted_foreground,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(ThemeChoice::ALL.map(|choice| {
                                Button::new(choice.label())
                                    .label(choice.label())
                                    .selected(choice == preferences.choice)
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        AppearancePreferences::set(choice, window, cx);
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        settings_toggle(
                            "modal-motion",
                            tr("Анимации интерфейса", "Interface animations"),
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
                SettingsTab::Chat => content
                    .child(settings_section(
                        tr("Ввод", "Input"),
                        colors.muted_foreground,
                    ))
                    .child(
                        settings_toggle(
                            "enter-sends",
                            tr("Отправлять по Enter", "Send on Enter"),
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
                            tr("Shift+Enter — новая строка", "Shift+Enter for a new line")
                        } else {
                            tr("Ctrl+Enter — отправить", "Ctrl+Enter to send")
                        },
                    )),
                SettingsTab::Security => content.child(self.security_body(cx)),
                SettingsTab::Account => {
                    let Some(session) = &self.session else {
                        return entity_settings(Some(tabs), content, cx).into_any_element();
                    };
                    let user_id = session.user.id.clone();
                    content
                        .child(settings_section(
                            tr("Текущий аккаунт", "Current account"),
                            colors.muted_foreground,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(session.user.label().to_owned()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.muted_foreground)
                                        .child(format!("@{}", session.user.username)),
                                ),
                        )
                        .children(self.security.logout_error.as_ref().map(|error| {
                            div()
                                .text_sm()
                                .text_color(colors.danger)
                                .child(error.clone())
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("account-profile")
                                        .label(tr("Открыть профиль", "Open profile"))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.show_profile(user_id.clone(), window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("account-logout")
                                        .danger()
                                        .label(tr("Выйти из аккаунта", "Sign out"))
                                        .disabled(self.security.logout_pending)
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.sign_out(window, cx)
                                        })),
                                ),
                        )
                }
            };

        entity_settings(
            Some(tabs),
            motion::reveal(
                content.when(save_error, |body| {
                    body.child(div().text_sm().text_color(colors.danger).child(tr(
                        "Не удалось сохранить настройки.",
                        "Could not save settings.",
                    )))
                }),
                ("settings-tab", selected as usize),
                options.animate_modals,
            ),
            cx,
        )
        .into_any_element()
    }

    fn profile_body(
        &self,
        card: &Entity<ProfileCard>,
        own: bool,
        user_id: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let user_id = user_id.to_owned();
        let colors = Theme::global(cx).colors;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(own, |body| {
                use super::artwork::ArtworkTarget;
                body.child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            (
                                "choose-avatar",
                                tr("Выбрать аватар", "Choose avatar"),
                                ArtworkTarget::Avatar,
                            ),
                            (
                                "choose-profile-banner",
                                tr("Выбрать баннер", "Choose banner"),
                                ArtworkTarget::ProfileBanner,
                            ),
                        ]
                        .map(|(id, label, target)| {
                            Button::new(id)
                                .label(label)
                                .disabled(self.artwork_loading)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.choose_artwork(target, window, cx)
                                }))
                        }),
                    ),
                )
            })
            .child(card.clone())
            .when(!own, |body| {
                body.children(self.social_error().map(|message| {
                    div()
                        .text_sm()
                        .text_color(colors.danger)
                        .child(message.to_owned())
                }))
            })
            .when(!own, |body| {
                body.child(
                    div().flex().items_start().child(
                        Button::new("profile-message")
                            .primary()
                            .label(tr("Написать", "Message"))
                            .disabled(self.social_busy())
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_direct_message(user_id.clone(), window, cx);
                            })),
                    ),
                )
            })
    }

    pub(super) fn show_profile(
        &mut self,
        user_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server_action_pending
            || self.delete_pending
            || self.server_settings_pending()
            || self.layout_dialog_pending()
        {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let own = user_id == session.user.id;
        let fallback = if own {
            session.user.label().to_owned()
        } else {
            self.authors
                .get(&user_id)
                .cloned()
                .unwrap_or_else(|| user_id.clone())
        };
        self.clear_social_feedback();
        let avatar = own.then(|| self.account_avatar.clone()).flatten();
        let card = cx.new(|_| ProfileCard {
            name: fallback,
            result: None,
            avatar,
            banner: None,
        });
        self.open_modal(
            ModalContent::Profile {
                card: card.clone(),
                own,
                user_id: user_id.clone(),
            },
            window,
            cx,
        );

        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.profile(&session, &user_id).await });
        let card = card.downgrade();
        cx.spawn(async move |view, cx| {
            let result = match request.await {
                Ok(Ok(profile)) => Ok(profile),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let requests = view.update(cx, |view, cx| {
                let profile = result.as_ref().ok();
                let avatar = profile
                    .and_then(|profile| profile.avatar_url.as_ref())
                    .map(|url| view.request_icon(url.clone()));
                let banner = profile
                    .and_then(|profile| profile.banner_url.as_ref())
                    .map(|url| view.request_image(url.clone(), decode_banner));
                if card
                    .update(cx, |card, cx| {
                        card.result = Some(result);
                        cx.notify();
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
                if avatar.is_some() {
                    card.avatar = avatar;
                }
                card.banner = banner;
                cx.notify();
            });
        })
        .detach();
    }
}

type ImageRequest = tokio::task::JoinHandle<Option<Arc<RenderImage>>>;

async fn futures_images(
    avatar: Option<ImageRequest>,
    banner: Option<ImageRequest>,
) -> (Option<Arc<RenderImage>>, Option<Arc<RenderImage>>) {
    let image = |request: Option<ImageRequest>| async move { request?.await.ok().flatten() };
    tokio::join!(image(avatar), image(banner))
}

pub(super) struct ProfileCard {
    name: String,
    result: Option<Result<Profile, String>>,
    avatar: Option<Arc<RenderImage>>,
    banner: Option<Arc<RenderImage>>,
}

impl ProfileCard {
    fn tag(&self) -> Option<String> {
        let profile = self.result.as_ref()?.as_ref().ok()?;
        let tag = profile.discriminator.as_ref()?;
        Some(format!("{}#{tag}", profile.username))
    }
}

impl Render for ProfileCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let profile = self.result.as_ref().and_then(|result| result.as_ref().ok());
        let name = profile.map_or(self.name.as_str(), |profile| {
            profile.global_name.as_deref().unwrap_or(&profile.username)
        });
        let tag = self.tag();
        let username = profile
            .filter(|_| tag.is_none())
            .map(|profile| profile.username.clone());
        let accent = profile
            .and_then(|profile| profile.accent_color.as_deref())
            .and_then(|value| value.strip_prefix('#'))
            .filter(|hex| hex.len() == 6)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(|value| gpui::Hsla::from(gpui::rgb(value)))
            .unwrap_or(colors.accent);
        let portrait = match &self.avatar {
            Some(image) => img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(colors.list_active)
                .text_xl()
                .child(initial(name))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .relative()
                    .h(rems(11.25))
                    .child(div().h(rems(10.0)).overflow_hidden().bg(accent).children(
                        self.banner.iter().map(|image| {
                            img(image.clone()).size_full().object_fit(ObjectFit::Cover)
                        }),
                    ))
                    .child(
                        div()
                            .absolute()
                            .left_3()
                            .bottom_0()
                            .size(rems(3.75))
                            .p_1()
                            .bg(colors.background)
                            .child(portrait),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .when_some(tag, |row, tag| {
                                row.child(
                                    Button::new("profile-tag")
                                        .link()
                                        .compact()
                                        .p_0()
                                        .h_auto()
                                        .label(tag.clone())
                                        .tooltip(tr("Копировать тег", "Copy tag"))
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                tag.clone(),
                                            ));
                                        }),
                                )
                            })
                            .children(username.map(|username| div().child(username)))
                            .children(profile.and_then(|profile| profile.online).map(|online| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().size(rems(0.4)).rounded_full().bg(if online {
                                        colors.success
                                    } else {
                                        colors.muted_foreground
                                    }))
                                    .child(if online {
                                        tr("В сети", "Online")
                                    } else {
                                        tr("Не в сети", "Offline")
                                    })
                            })),
                    ),
            )
            .children(
                profile
                    .and_then(|profile| profile.bio.as_ref())
                    .filter(|bio| !bio.trim().is_empty())
                    .map(|bio| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .pt_2()
                            .border_t_1()
                            .border_color(colors.border)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("О себе", "About me")),
                            )
                            .child(div().text_sm().child(bio.clone()))
                    }),
            )
            .children(
                profile
                    .and_then(|profile| profile.created_at)
                    .and_then(DateTime::from_timestamp_millis)
                    .map(|created_at| {
                        div().text_xs().text_color(colors.muted_foreground).child(
                            crate::locale::localized_format!(
                                "В Postline с {}",
                                "On Postline since {}",
                                created_at.with_timezone(&Local).format("%d.%m.%Y")
                            ),
                        )
                    }),
            )
            .children(match &self.result {
                None => Some(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("Загрузка…", "Loading…")),
                ),
                Some(Err(_)) => Some(div().text_sm().text_color(colors.danger).child(tr(
                    "Не удалось загрузить профиль.",
                    "Could not load the profile.",
                ))),
                Some(Ok(_)) => None,
            })
    }
}

fn settings_toggle(id: &'static str, label: &'static str, checked: bool, cx: &App) -> Button {
    let colors = Theme::global(cx).colors;
    Button::new(id).w_full().child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(label)
            .child(
                div()
                    .text_xs()
                    .text_color(if checked {
                        colors.accent_foreground
                    } else {
                        colors.muted_foreground
                    })
                    .bg(if checked {
                        colors.accent
                    } else {
                        colors.secondary
                    })
                    .px_2()
                    .py_1()
                    .child(if checked {
                        tr("Вкл.", "On")
                    } else {
                        tr("Выкл.", "Off")
                    }),
            ),
    )
}

fn settings_section(title: &'static str, color: gpui::Hsla) -> impl IntoElement {
    div().text_sm().text_color(color).child(title)
}

struct ModalScene {
    layer: gpui::Stateful<gpui::Div>,
    scrim: gpui::Stateful<gpui::Div>,
    panel: ScaledModal,
}

impl IntoElement for ModalScene {
    type Element = gpui::Stateful<gpui::Div>;

    fn into_element(self) -> Self::Element {
        let fade = self.panel.progress;
        self.layer.child(self.scrim.opacity(fade)).child(self.panel)
    }
}

// GPUI 0.2 has no transform for a Div subtree. All modal dimensions and typography
// use rems so the frame and its children share a single scale around the center.
struct ScaledModal {
    body: Option<gpui::Stateful<gpui::Div>>,
    progress: f32,
}

impl IntoElement for ScaledModal {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for ScaledModal {
    type RequestLayoutState = (Pixels, AnyElement);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let rem = window.rem_size() * (0.94 + 0.06 * self.progress);
        let mut body = self
            .body
            .take()
            .expect("modal should be laid out once")
            .opacity(self.progress)
            .into_any_element();
        let layout = window.with_rem_size(Some(rem), |window| body.request_layout(window, cx));
        (layout, (rem, body))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (rem, body): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(*rem), |window| body.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (rem, body): &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(*rem), |window| body.paint(window, cx));
    }
}
