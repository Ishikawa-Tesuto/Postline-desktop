use crate::locale::tr;
mod role_editor;

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gpui::prelude::*;
use gpui::{
    canvas, div, img, linear_color_stop, linear_gradient, point, px, rgba, Animation, AnimationExt,
    AnyElement, AppContext, ClipboardItem, Context, Entity, IntoElement, ObjectFit, Pixels, Point,
    RenderImage, SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{PopupMenu, PopupMenuItem},
    Disableable, Selectable, Theme,
};
use postline_core::{Member, Role, Server, ServerPatch};

use super::{artwork::ArtworkTarget, chat::MenuKind, modals::ModalContent, Workspace};
use crate::{
    appearance::AppearancePreferences,
    server_icons::{action_icon, decode_banner, initial, ADD, COPY, JOIN, SETTINGS},
};

pub(super) struct ServerSettings {
    original: Server,
    name: Entity<InputState>,
    icon: Option<String>,
    banner: Option<String>,
    pending: bool,
    error: Option<String>,
    roles_tab: bool,
    roles: Vec<Role>,
    new_role: Entity<InputState>,
    role_search: Entity<InputState>,
    role_members: Vec<Member>,
    role_editor: Option<role_editor::RoleEditor>,
    preview_icon: Option<Arc<RenderImage>>,
    preview_banner: Option<Arc<RenderImage>>,
}

impl ServerSettings {
    pub(super) fn set_uploaded_artwork(
        &mut self,
        target: ArtworkTarget,
        url: String,
        preview: Arc<RenderImage>,
    ) {
        let (input, image) = if matches!(target, ArtworkTarget::ServerIcon) {
            (&mut self.icon, &mut self.preview_icon)
        } else {
            (&mut self.banner, &mut self.preview_banner)
        };
        *input = Some(url);
        *image = Some(preview);
    }

    pub(super) fn target_name(&self) -> &str {
        &self.original.name
    }

    pub(super) fn normalize_roles(&mut self) {
        let base_id = format!("r_{}_member", self.original.id);
        // @everyone is always displayed last, even when old data contains
        // arbitrary/duplicate positions.
        self.roles.sort_by(|a, b| {
            (a.id == base_id).cmp(&(b.id == base_id))
                .then_with(|| b.position.cmp(&a.position))
        });
    }
}

impl Workspace {
    fn owns_selected_server(&self) -> bool {
        self.server
            .as_ref()
            .zip(self.session.as_ref())
            .is_some_and(|(server, session)| {
                server.owner_id.as_deref() == Some(session.user.id.as_str())
            })
    }

    pub(super) fn can_manage_server(&self) -> bool {
        self.owns_selected_server() || self.server_access.manage_server
    }

    pub(super) fn can_invite(&self) -> bool {
        self.can_manage_server()
            || self.server_access.create_invites
            || self.server_access.manage_invites
    }

    pub(super) fn refresh_server_info(&self, cx: &mut Context<Self>) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let id = server.id.clone();
        let revision = self.server_revision;
        let generation = self.server_config_generation;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            tokio::join!(
                api.server_info(&session, &id),
                api.server_access(&session, &id)
            )
        });
        cx.spawn(async move |view, cx| {
            let Ok((server, access)) = request.await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if view.server_revision != revision {
                    return;
                }
                if let Ok(access) = access {
                    view.server_access = access;
                }
                if view.server_config_generation == generation {
                    if let Ok(server) = server {
                        view.apply_server_info(server, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_server_info(&mut self, server: Server, cx: &mut Context<Self>) {
        let Some(current) = self
            .server
            .as_ref()
            .filter(|current| current.id == server.id)
        else {
            return;
        };
        let icon_changed = current.icon != server.icon;
        let banner_changed = current.banner_url != server.banner_url;
        if let Some(entry) = self.servers.iter_mut().find(|entry| entry.id == server.id) {
            *entry = server.clone();
        }
        self.server = Some(server.clone());
        if icon_changed {
            self.server_icons.remove(&server.id);
            self.load_server_icon(&server, cx);
        }
        if banner_changed {
            self.load_server_banner(cx);
        }
    }

    pub(super) fn load_server_banner(&mut self, cx: &mut Context<Self>) {
        self.server_banner = None;
        let Some(source) = self
            .server
            .as_ref()
            .and_then(|server| server.banner_url.clone())
            .filter(|source| !source.trim().is_empty())
        else {
            return;
        };
        let revision = self.server_revision;
        let request = self.request_image(source.clone(), decode_banner);
        cx.spawn(async move |view, cx| {
            if let Ok(Some(image)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if view.server_revision == revision
                        && view
                            .server
                            .as_ref()
                            .and_then(|server| server.banner_url.as_ref())
                            == Some(&source)
                    {
                        view.server_banner = Some(image);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn server_header(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.server.as_ref()?;
        let colors = Theme::global(cx).colors;
        let banner = self.server_banner.clone();
        let over_art = banner.is_some();
        let foreground = if over_art {
            rgba(0xfffaf4ff).into()
        } else {
            colors.foreground
        };
        let anchor = Rc::new(Cell::new(None));
        let track_anchor = anchor.clone();
        let show_menu = self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.is_server() && !menu.closing());
        let icon = self.server_icons.get(&server.id).map_or_else(
            || {
                div()
                    .size(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .bg(if over_art {
                        rgba(0x110c15a0).into()
                    } else {
                        colors.accent
                    })
                    .child(initial(&server.name))
                    .into_any_element()
            },
            |image| {
                img(image.clone())
                    .size(px(22.0))
                    .rounded(super::people::portrait_radius(px(22.), cx))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            },
        );
        let banner_key = SharedString::from(format!(
            "server-art-{}-{}",
            self.server_revision,
            server.banner_url.as_deref().unwrap_or("")
        ));
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        Some(
            div()
                .id("server-header")
                .relative()
                .w_full()
                .flex_shrink_0()
                .h(px(if over_art {
                    (width / 2.35).clamp(90.0, 160.0)
                } else {
                    42.0
                }))
                .overflow_hidden()
                .border_b_1()
                .border_color(colors.border)
                .when_some(banner, |header, image| {
                    let art = img(image).size_full().object_fit(ObjectFit::Cover);
                    header
                        .child(if animated {
                            art.with_animation(
                                banner_key,
                                Animation::new(Duration::from_millis(200)),
                                |art, progress| art.opacity(progress),
                            )
                            .into_any_element()
                        } else {
                            art.into_any_element()
                        })
                        .child(div().absolute().inset_0().bg(linear_gradient(
                            180.0,
                            linear_color_stop(rgba(0x100b13bb), 0.30),
                            linear_color_stop(rgba(0x100b1300), 0.88),
                        )))
                })
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(41.0))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    track_anchor
                                        .set(Some(point(bounds.left() + px(7.0), bounds.bottom())));
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            Button::new("server-header-menu")
                                .ghost()
                                .w_full()
                                .h_full()
                                .px_2()
                                .justify_start()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w(px(0.0))
                                        .text_color(foreground)
                                        .child(div().flex_shrink_0().child(icon))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .child(server.name.clone()),
                                        )
                                        .child(
                                            div().flex_shrink_0().text_xs().child(if show_menu {
                                                "▴"
                                            } else {
                                                "▾"
                                            }),
                                        ),
                                )
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.open_server_menu(
                                        anchor.get().unwrap_or_else(|| window.mouse_position()),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn open_server_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() {
            return;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.is_server())
        {
            self.close_context_menu(window, cx);
            return;
        }
        let Some(id) = self.server.as_ref().map(|server| server.id.clone()) else {
            return;
        };
        let can_invite = self.can_invite();
        let can_manage = self.can_manage_server() || self.server_access.manage_roles;
        let revision = self.server_revision;
        let view = cx.weak_entity();
        let item =
            |name, icon, action: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
                let view = view.clone();
                PopupMenuItem::new(name)
                    .icon(action_icon(icon))
                    .on_click(move |_, window, cx| {
                        let view = view.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if revision == view.server_revision && view.modal.is_none() {
                                    view.close_context_menu(window, cx);
                                    action(view, window, cx);
                                }
                            });
                        });
                    })
            };
        let popup = PopupMenu::build(window, cx, |menu, _, _| {
            menu.min_w(px(208.0))
                .item(item(tr("Уведомления", "Notifications"), crate::server_icons::BELL, Self::show_server_notification_settings))
                .when(can_invite, |menu| {
                    menu.item(
                        item(
                            tr("Копировать приглашение", "Copy invite"),
                            JOIN,
                            |view, _, cx| view.invite(cx),
                        )
                        .disabled(self.invite_pending),
                    )
                })
                .when(can_manage, |menu| {
                    menu.item(item(
                        tr("Настройки сервера", "Server settings"),
                        SETTINGS,
                        Self::show_server_settings,
                    ))
                })
                .when(self.can_manage_channels(), |menu| {
                    menu.item(item(
                        tr("Создать канал", "Create channel"),
                        ADD,
                        Self::create_channel_from_menu,
                    ))
                    .item(item(
                        tr("Создать категорию", "Create category"),
                        ADD,
                        Self::create_category_from_menu,
                    ))
                })
                .when(
                    can_invite || can_manage || self.can_manage_channels(),
                    |menu| menu.separator(),
                )
                .item(
                    PopupMenuItem::new(tr("Копировать ID сервера", "Copy server ID"))
                        .icon(action_icon(COPY))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(id.clone()))
                        }),
                )
        });
        self.show_context_menu(MenuKind::Server, popup, position, window, cx);
    }

    fn show_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(original) = self
            .server
            .clone()
            .filter(|_| self.can_manage_server() || self.server_access.manage_roles)
        else {
            return;
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(original.name.clone()));
        let icon = original.icon.clone();
        let banner = original.banner_url.clone();
        let roles_tab = !self.can_manage_server();
        cx.subscribe(&name, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let preview_icon = self.server_icons.get(&original.id).cloned();
        let preview_banner = self.server_banner.clone();
        let new_role =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("Название роли", "Role name")));
        let role_search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("Поиск ролей", "Search roles")));
        cx.subscribe(&role_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.open_modal(
            ModalContent::ServerSettings(ServerSettings {
                original,
                name,
                icon,
                banner,
                pending: false,
                error: None,
                roles_tab,
                roles: Vec::new(),
                new_role,
                role_search,
                role_members: Vec::new(),
                role_editor: None,
                preview_icon,
                preview_banner,
            }),
            window,
            cx,
        );
        if roles_tab {
            self.load_settings_roles(false, window, cx);
        }
    }

    fn load_settings_roles(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.can_manage_server() || self.server_access.manage_roles) {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending {
            return;
        }
        let name = settings.new_role.read(cx).value().trim().to_owned();
        if create && name.is_empty() {
            return;
        }
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let api = self.api.clone();
        settings.pending = true;
        settings.error = None;
        let task = self.runtime.spawn(async move {
            if create {
                let role = api.create_role(&session, &id, &name).await?;
                let roles = api.server_roles(&session, &id).await?;
                return Ok((roles, None, Some(role.id)));
            }
            tokio::try_join!(
                api.server_roles(&session, &id),
                api.server_members(&session, &id)
            )
            .map(|(roles, members)| (roles, Some(members), None))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                let Some(modal) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                settings.pending = false;
                match result {
                    Ok((roles, None, Some(created))) => {
                        settings.roles = roles;
                        settings.normalize_roles();
                        settings
                            .new_role
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        view.open_role(Some(created), window, cx);
                    }
                    Ok((roles, Some(members), _)) => {
                        settings.roles = roles;
                        settings.normalize_roles();
                        settings.role_members = members;
                    }
                    Ok((roles, None, None)) => {
                        settings.roles = roles;
                        settings.normalize_roles();
                    },
                    Err(error) => settings.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn server_settings_pending(&self) -> bool {
        matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.pending)
    }

    pub(super) fn submit_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.roles_tab)
        {
            if matches!(self.modal.as_ref().map(|modal| &modal.content),
                Some(ModalContent::ServerSettings(settings)) if settings.role_editor.is_some())
            {
                self.save_role(window, cx);
            } else {
                self.load_settings_roles(true, window, cx);
            }
            return;
        }
        if !self.can_manage_server() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending
            || self.server.as_ref().map(|server| &server.id) != Some(&settings.original.id)
        {
            return;
        }
        let name = settings.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            settings.error = Some(tr("Введите название сервера.", "Enter a server name.").into());
            cx.notify();
            return;
        }
        let patch = ServerPatch {
            name: (name != settings.original.name).then_some(name),
            icon: (settings.icon != settings.original.icon).then(|| settings.icon.clone()),
            banner_url: (settings.banner != settings.original.banner_url)
                .then(|| settings.banner.clone()),
        };
        if patch.name.is_none() && patch.icon.is_none() && patch.banner_url.is_none() {
            self.close_modal(window, cx);
            return;
        }
        settings.pending = true;
        settings.error = None;
        let id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.update_server(&session, &id, &patch).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = match request.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision {
                    return;
                }
                let Some(modal) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                settings.pending = false;
                match result {
                    Ok(server) => {
                        view.server_config_generation += 1;
                        view.apply_server_info(server, cx);
                        view.close_modal(window, cx);
                    }
                    Err(error) => {
                        settings.error = Some(crate::locale::localized_format!(
                            "Не удалось сохранить. {error}",
                            "Could not save. {error}"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn server_settings_body(
        &self,
        settings: &ServerSettings,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let pending = settings.pending;
        let fields = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .min_w(px(0.))
            .when(!wide, |fields| fields.w_full())
            .flex_1()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("Основная информация", "General information")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(tr(
                        "Название, которое увидят все участники вашего сервера.",
                        "The name everyone sees when they join this server.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child(tr("Название сервера", "Server name")))
                    .child(Input::new(&settings.name).disabled(pending)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .flex_wrap()
                    .pt_3()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        super::controls::labelled_action(
                            "cancel-server-settings",
                            tr("Отмена", "Cancel"),
                        )
                        .disabled(pending)
                        .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))),
                    )
                    .child(
                        super::controls::labelled_action(
                            "save-server-settings",
                            if pending {
                                tr("Сохраняем…", "Saving…")
                            } else {
                                tr("Сохранить", "Save")
                            },
                        )
                        .primary()
                        .disabled(pending)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.submit_server_settings(window, cx)
                        })),
                    ),
            );
        let appearance = div()
            .flex()
            .when(!wide, |layout| layout.flex_col())
            .items_start()
            .gap_4()
            .child(fields)
            .child(
                div()
                    .min_w(px(220.))
                    .w(px(234.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .rounded(Theme::global(cx).radius)
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.sidebar)
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("Оформление", "Appearance")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("Иконка", "Icon")),
                    )
                    .child(super::controls::field_action(
                        div()
                            .size(px(72.))
                            .rounded(super::people::portrait_radius(px(72.), cx))
                            .overflow_hidden()
                            .bg(colors.sidebar)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(settings.preview_icon.clone().map_or_else(
                                || {
                                    div()
                                        .text_lg()
                                        .child(initial(&settings.name.read(cx).value()))
                                        .into_any_element()
                                },
                                |image| {
                                    img(image)
                                        .size_full()
                                        .rounded(super::people::portrait_radius(px(72.), cx))
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                },
                            )),
                        super::controls::icon_action(
                            "choose-server-icon",
                            tr("Изменить иконку", "Change icon"),
                            crate::server_icons::IMAGE,
                        )
                        .bg(colors.background)
                        .disabled(pending || self.artwork_loading)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.choose_artwork(ArtworkTarget::ServerIcon, window, cx)
                        })),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("Баннер", "Banner")),
                    )
                    .child(super::controls::field_action(
                        self.server_art_preview(settings, cx),
                        super::controls::icon_action(
                            "choose-server-banner",
                            tr("Изменить баннер", "Change banner"),
                            crate::server_icons::IMAGE,
                        )
                        .bg(colors.background)
                        .disabled(pending || self.artwork_loading)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.choose_artwork(ArtworkTarget::ServerBanner, window, cx)
                        })),
                    )),
            );
        let tabs = div().flex().flex_col().gap_1().children(
            [
                (
                    false,
                    tr("Профиль сервера", "Server profile"),
                    self.can_manage_server(),
                ),
                (
                    true,
                    tr("Роли", "Roles"),
                    self.can_manage_server() || self.server_access.manage_roles,
                ),
            ]
            .into_iter()
            .filter(|(_, _, visible)| *visible)
            .map(|(roles_tab, label, _)| {
                super::modals::settings_nav_button(label)
                    .selected(settings.roles_tab == roles_tab)
                    .disabled(pending)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_mut().map(|modal| &mut modal.content)
                        {
                            if settings.roles_tab != roles_tab && settings.has_unsaved_role(cx) {
                                settings.error = Some(
                                    tr(
                                        "Сохраните или сбросьте изменения роли.",
                                        "Save or reset the role changes.",
                                    )
                                    .into(),
                                );
                                cx.notify();
                                return;
                            }
                            if settings.roles_tab != roles_tab {
                                settings.roles_tab = roles_tab;
                                settings.error = None;
                                if roles_tab && settings.role_editor.is_none() {
                                    view.load_settings_roles(false, window, cx);
                                }
                            }
                            cx.notify();
                        }
                    }))
            }),
        );
        let roles = self.role_settings_body(settings, cx);
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_3()
            .w_full()
            .child(if settings.roles_tab {
                roles.into_any_element()
            } else {
                appearance.into_any_element()
            })
            .children(settings.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }));
        super::modals::entity_settings(Some(tabs), body, cx)
    }

    fn server_art_preview(
        &self,
        settings: &ServerSettings,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let name = settings.name.read(cx).value();
        let name = name.trim();
        let over_art = settings.preview_banner.is_some();
        let foreground = if over_art {
            rgba(0xfffaf4ff).into()
        } else {
            colors.foreground
        };
        div()
            .relative()
            .w(px(208.))
            .max_w_full()
            .overflow_hidden()
            .rounded(Theme::global(cx).radius)
            .h(px(118.))
            .bg(colors.sidebar)
            .border_1()
            .border_color(colors.border)
            .when_some(settings.preview_banner.clone(), |header, image| {
                header
                    .child(
                        img(image)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .rounded(Theme::global(cx).radius)
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(div().absolute().inset_0()
                        .rounded(Theme::global(cx).radius)
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(rgba(0x100b13bb), 0.30),
                            linear_color_stop(rgba(0x100b1300), 0.88),
                        )))
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(40.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(foreground)
                    .child(settings.preview_icon.clone().map_or_else(
                        || {
                            div()
                                .size(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .bg(if over_art {
                                    rgba(0x110c15a0).into()
                                } else {
                                    colors.accent
                                })
                                .child(initial(name))
                                .into_any_element()
                        },
                        |image| {
                            img(image)
                                .size(px(22.0))
                                .rounded(super::people::portrait_radius(px(22.), cx))
                                .object_fit(ObjectFit::Cover)
                                .into_any_element()
                        },
                    ))
                    .child(div().truncate().text_sm().child(name.to_owned())),
            )
    }
}
