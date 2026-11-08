use crate::locale::tr;
use gpui::prelude::*;
use gpui::{div, AppContext, Context, Entity, IntoElement, SharedString, Window};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    switch::Switch,
    Disableable, Selectable, Theme,
};
use postline_core::{Category, Channel, ChannelDraft, ChannelOverwrite, Role};

use super::{modals::ModalContent, Workspace};

#[derive(Clone)]
pub(super) enum LayoutAction {
    Channel(Option<Channel>),
    Category(Option<Category>),
    DeleteChannel(Channel),
    DeleteCategory(Category),
    Access(Channel),
}

impl LayoutAction {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Channel(None) => tr("Создать канал", "Create channel"),
            Self::Channel(Some(_)) => tr("Настройки канала", "Channel settings"),
            Self::Category(None) => tr("Создать категорию", "Create category"),
            Self::Category(Some(_)) => tr("Изменить категорию", "Edit category"),
            Self::DeleteChannel(_) => tr("Удалить канал?", "Delete channel?"),
            Self::DeleteCategory(_) => tr("Удалить категорию?", "Delete category?"),
            Self::Access(_) => tr("Доступ к каналу", "Channel access"),
        }
    }
}

pub(super) struct LayoutDialog {
    pub(super) action: LayoutAction,
    name: Entity<InputState>,
    icon: Entity<InputState>,
    topic: Entity<InputState>,
    selected_role: Option<String>,
    access_tab: bool,
    visible_roles: Vec<String>,
    category: Option<String>,
    private: bool,
    pending: bool,
    error: Option<String>,
    roles: Vec<Role>,
    overwrites: Vec<ChannelOverwrite>,
}

enum AccessChange {
    Private(bool),
    Permission(String, &'static str, &'static str),
}

impl LayoutDialog {
    pub(super) fn target_name(&self) -> Option<&str> {
        match &self.action {
            LayoutAction::Channel(Some(channel)) => Some(&channel.name),
            LayoutAction::Category(Some(category)) => Some(&category.name),
            _ => None,
        }
    }

    pub(super) fn window_height(&self) -> f32 {
        match &self.action {
            LayoutAction::Channel(None) => 680.0,
            LayoutAction::Channel(Some(_)) => 700.0,
            LayoutAction::Category(_) => 265.0,
            LayoutAction::DeleteChannel(_) | LayoutAction::DeleteCategory(_) => 190.0,
            LayoutAction::Access(_) => 700.0,
        }
    }

    pub(super) fn channel_settings(&self) -> bool {
        matches!(self.action, LayoutAction::Channel(Some(_)))
    }
}

impl Workspace {
    pub(super) fn can_manage_channels(&self) -> bool {
        self.server.is_some() && (self.can_manage_server() || self.server_access.manage_channels)
    }

    pub(super) fn can_change_channel_access(&self) -> bool {
        self.can_manage_channels() || (self.server.is_some() && self.server_access.manage_roles)
    }

    pub(super) fn reload_layout(
        &mut self,
        preferred: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        self.layout_generation += 1;
        let generation = self.layout_generation;
        let revision = self.server_revision;
        self.channels_pending = true;
        let id = server.id.clone();
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            tokio::try_join!(api.channels(&session, &id), api.categories(&session, &id))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision || generation != view.layout_generation {
                    return;
                }
                view.channels_pending = false;
                match result {
                    Ok(Ok((channels, categories))) => {
                        if view.search_jump_target.as_ref().is_some_and(|(id, _)|
                            !channels.iter().any(|channel| channel.id == *id)) {
                            view.search_jump_target = None;
                            view.notice = Some(tr("Канал больше недоступен.",
                                "Channel is no longer available.").into());
                        }
                        let current = view.channel.as_ref().map(|channel| channel.id.as_str());
                        let chosen = preferred
                            .as_deref()
                            .or_else(|| view.search_jump_target.as_ref().map(|(id, _)| id.as_str()))
                            .and_then(|id| channels.iter().find(|channel| channel.id == id))
                            .or_else(|| {
                                current
                                    .and_then(|id| channels.iter().find(|channel| channel.id == id))
                            })
                            .or_else(|| channels.first())
                            .cloned();
                        let same = chosen
                            .as_ref()
                            .is_some_and(|channel| Some(channel.id.as_str()) == current);
                        view.channels = channels;
                        view.categories = categories;
                        match chosen {
                            Some(channel) if same => view.channel = Some(channel),
                            Some(channel) => view.select_channel(channel, window, cx),
                            None if view.channel.is_some() => view.clear_channel(window, cx),
                            None => {}
                        }
                    }
                    Ok(Err(error)) => {
                        view.notice = Some(crate::locale::localized_format!(
                            "Каналы · {error}",
                            "Channels · {error}"
                        ))
                    }
                    Err(error) => {
                        view.notice = Some(crate::locale::localized_format!(
                            "Каналы · {error}",
                            "Channels · {error}"
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_layout_editor(
        &mut self,
        action: LayoutAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let access = matches!(action, LayoutAction::Access(_));
        if self.layout_dialog_pending()
            || !(if access {
                self.can_change_channel_access()
            } else {
                self.can_manage_channels()
            })
        {
            return;
        }
        let (name, category, private) = match &action {
            LayoutAction::Channel(Some(channel)) | LayoutAction::Access(channel) => (
                channel.name.clone(),
                channel.category_id.clone(),
                channel.is_private,
            ),
            LayoutAction::Category(Some(category)) => (category.name.clone(), None, false),
            _ => (String::new(), None, false),
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let existing = match &action {
            LayoutAction::Channel(Some(channel)) | LayoutAction::Access(channel) => Some(channel),
            _ => None,
        };
        let icon = existing
            .and_then(|channel| channel.icon.clone())
            .unwrap_or_default();
        let topic = existing
            .and_then(|channel| channel.topic.clone())
            .unwrap_or_default();
        let icon = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(icon)
                .placeholder("#")
        });
        let topic = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(3, 6)
                .default_value(topic)
        });
        self.open_modal(
            ModalContent::Layout(LayoutDialog {
                action: match action {
                    LayoutAction::Access(channel) => LayoutAction::Channel(Some(channel)),
                    action => action,
                },
                name,
                icon,
                topic,
                selected_role: None,
                access_tab: access,
                visible_roles: Vec::new(),
                category,
                private,
                pending: false,
                error: None,
                roles: Vec::new(),
                overwrites: Vec::new(),
            }),
            window,
            cx,
        );
        if access {
            self.load_role_access(window, cx);
        }
    }

    pub(super) fn layout_dialog_pending(&self) -> bool {
        matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::Layout(dialog)) if dialog.pending)
    }

    fn layout_dialog_mut(&mut self) -> Option<&mut LayoutDialog> {
        match &mut self.modal.as_mut()?.content {
            ModalContent::Layout(dialog) => Some(dialog),
            _ => None,
        }
    }

    pub(super) fn submit_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_channels() {
            return;
        }
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let Some(sequence) = self.modal.as_ref().map(|modal| modal.sequence) else {
            return;
        };
        let Some(dialog) = self.layout_dialog_mut().filter(|dialog| !dialog.pending) else {
            return;
        };
        if dialog.access_tab {
            return;
        }
        let name = dialog.name.read(cx).value().trim().to_owned();
        let needs_name = matches!(
            dialog.action,
            LayoutAction::Channel(_) | LayoutAction::Category(_)
        );
        if needs_name && name.is_empty() {
            dialog.error = Some(tr("Введите название.", "Enter a name.").into());
            cx.notify();
            return;
        }
        let icon = dialog.icon.read(cx).value().trim().to_owned();
        let topic = dialog.topic.read(cx).value().trim().to_owned();
        let unchanged_icon = matches!(&dialog.action,
            LayoutAction::Channel(Some(channel)) if channel.icon.as_deref() == Some(icon.as_str()));
        if topic.encode_utf16().count() > 1024 || (!unchanged_icon && icon.chars().count() > 16) {
            dialog.error = Some(
                tr(
                    "Тема — до 1024 символов. Значок — до 16.",
                    "Topic: up to 1,024 characters. Icon: up to 16.",
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let action = dialog.action.clone();
        let category = dialog.category.clone();
        let private = dialog.private;
        let visible_roles = dialog.visible_roles.clone();
        dialog.pending = true;
        dialog.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            match action {
                LayoutAction::Channel(original) => {
                    let channel = api
                        .save_channel(
                            &session,
                            &server_id,
                            original.as_ref(),
                            ChannelDraft {
                                name: &name,
                                icon: (!icon.is_empty()).then_some(icon.as_str()),
                                topic: (!topic.is_empty()).then_some(topic.as_str()),
                                category: category.as_deref(),
                                private,
                                visible_roles: &visible_roles,
                            },
                        )
                        .await?;
                    Ok(original.is_none().then_some(channel.id))
                }
                LayoutAction::Category(original) => {
                    api.save_category(
                        &session,
                        &server_id,
                        original.as_ref().map(|category| category.id.as_str()),
                        &name,
                        None,
                    )
                    .await?;
                    Ok(None)
                }
                LayoutAction::DeleteChannel(channel) => {
                    api.delete_layout_item(&session, false, &channel.id).await?;
                    Ok(None)
                }
                LayoutAction::DeleteCategory(category) => {
                    api.delete_layout_item(&session, true, &category.id).await?;
                    Ok(None)
                }
                LayoutAction::Access(_) => unreachable!(),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result: anyhow::Result<Option<String>> = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision
                    || view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence)
                {
                    return;
                }
                let Some(dialog) = view.layout_dialog_mut() else {
                    return;
                };
                dialog.pending = false;
                match result {
                    Ok(preferred) => {
                        view.close_modal(window, cx);
                        view.reload_layout(preferred, window, cx);
                    }
                    Err(error) => dialog.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_role_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_role_access(None, window, cx);
    }

    fn update_role_access(
        &mut self,
        change: Option<AccessChange>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_channel_access()
            || (matches!(change, Some(AccessChange::Private(_))) && !self.can_manage_channels())
        {
            return;
        }
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let Some(sequence) = self.modal.as_ref().map(|modal| modal.sequence) else {
            return;
        };
        let Some(dialog) = self.layout_dialog_mut().filter(|dialog| !dialog.pending) else {
            return;
        };
        let channel_id = match &dialog.action {
            LayoutAction::Channel(channel) => channel.as_ref().map(|channel| channel.id.clone()),
            _ => return,
        };
        dialog.pending = true;
        dialog.error = None;
        let api = self.api.clone();
        let privacy = match change {
            Some(AccessChange::Private(private)) => Some(private),
            _ => None,
        };
        let request = self.runtime.spawn(async move {
            if let Some(channel_id) = channel_id {
                if let Some(private) = privacy {
                    api.set_channel_private(&session, &channel_id, private)
                        .await?;
                    return Ok(None);
                }
                if let Some(AccessChange::Permission(role, permission, state)) = change {
                    api.change_channel_role_permission(
                        &session,
                        &channel_id,
                        &role,
                        permission,
                        state,
                    )
                    .await?;
                }
                tokio::try_join!(
                    api.server_roles(&session, &server_id),
                    api.channel_overwrites(&session, &channel_id)
                )
                .map(Some)
            } else {
                Ok(Some((
                    api.server_roles(&session, &server_id).await?,
                    Vec::new(),
                )))
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision
                    || view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence)
                {
                    return;
                }
                let Some(dialog) = view.layout_dialog_mut() else {
                    return;
                };
                dialog.pending = false;
                match result {
                    Ok(Some((roles, overwrites))) => {
                        dialog.roles = roles;
                        dialog.overwrites = overwrites;
                    }
                    Ok(None) => {
                        if let Some(private) = privacy {
                            dialog.private = private;
                            if let LayoutAction::Channel(Some(channel)) = &mut dialog.action {
                                channel.is_private = private;
                            }
                        }
                        view.reload_layout(None, window, cx);
                    }
                    Err(error) => dialog.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn channel_access_body(
        &self,
        dialog: &LayoutDialog,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let selected = dialog.selected_role.as_deref();
        let everyone = self
            .server
            .as_ref()
            .map(|server| format!("r_{}_member", server.id));
        let role = dialog
            .roles
            .iter()
            .find(|role| Some(role.id.as_str()) == selected)
            .or_else(|| {
                dialog
                    .roles
                    .iter()
                    .find(|role| Some(&role.id) == everyone.as_ref())
            })
            .or_else(|| dialog.roles.first());
        let panel = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(tr("Закрытый канал", "Private channel"))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(
                                if dialog.private {
                                    tr(
                                        "Доступ зависит от прав ролей.",
                                        "Access depends on role permissions.",
                                    )
                                } else {
                                    tr(
                                        "Канал виден участникам по умолчанию.",
                                        "Members can see this channel by default.",
                                    )
                                },
                            )),
                    )
                    .child(
                        Switch::new("edit-channel-privacy")
                            .checked(dialog.private)
                            .disabled(dialog.pending || !self.can_manage_channels())
                            .on_click(cx.listener(|view, value, window, cx| {
                                view.update_role_access(
                                    Some(AccessChange::Private(*value)),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("Права ролей", "Role permissions")),
            );
        let Some(role) = role else {
            return panel
                .child(if dialog.pending {
                    tr("Загрузка ролей…", "Loading roles…")
                } else {
                    tr("Нет доступных ролей.", "No roles available.")
                })
                .into_any_element();
        };
        let override_for_role = dialog
            .overwrites
            .iter()
            .find(|entry| entry.target_type == "role" && entry.target_id == role.id);
        let selected_id = role.id.clone();
        let nav = div()
            .id("channel-role-list")
            .flex()
            .flex_col()
            .gap_1()
            .w(gpui::px(130.))
            .max_w(gpui::relative(0.36))
            .flex_shrink_0()
            .max_h(gpui::px(320.))
            .overflow_y_scroll()
            .children(dialog.roles.iter().map(|role| {
                let id = role.id.clone();
                let label = if Some(&id) == everyone.as_ref() {
                    "@everyone".into()
                } else {
                    role.name.clone()
                };
                Button::new(SharedString::from(format!("access-role-{id}")))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .child(div().min_w(gpui::px(0.)).truncate().child(label))
                    .selected(id == selected_id)
                    .disabled(dialog.pending)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(dialog) = view.layout_dialog_mut() {
                            dialog.selected_role = Some(id.clone());
                            cx.notify();
                        }
                    }))
            }));
        let rights = div()
            .flex_1()
            .min_w(gpui::px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .children(
                [
                    (
                        "viewChannel",
                        tr("Видеть канал", "View channel"),
                        tr(
                            "Открывать канал и читать историю.",
                            "Open the channel and read its history.",
                        ),
                    ),
                    (
                        "sendMessages",
                        tr("Отправлять сообщения", "Send messages"),
                        tr(
                            "Писать сообщения в этом канале.",
                            "Write messages in this channel.",
                        ),
                    ),
                    (
                        "createEmbeds",
                        tr("Создавать Embed", "Create embeds"),
                        tr("Публиковать карточки в этом канале.", "Publish cards in this channel."),
                    ),
                    (
                        "manageMessages",
                        tr("Управлять сообщениями", "Manage messages"),
                        tr(
                            "Удалять чужие сообщения и управлять закреплениями.",
                            "Delete others’ messages and manage pins.",
                        ),
                    ),
                ]
                .into_iter()
                .map(|(key, label, details)| {
                    let enabled = |allow: bool| {
                        override_for_role.is_some_and(|entry| {
                            (if allow { &entry.allow } else { &entry.deny })
                                .get(key)
                                .and_then(|value| value.as_bool())
                                == Some(true)
                        })
                    };
                    let (allow, deny) = (enabled(true), enabled(false));
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pb_2()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(div().text_sm().child(label))
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(details),
                        )
                        .child(
                            div().flex().flex_wrap().gap_1().children(
                                [
                                    ("deny", tr("Запретить", "Deny"), deny),
                                    ("default", tr("По умолчанию", "Default"), !allow && !deny),
                                    ("allow", tr("Разрешить", "Allow"), allow),
                                ]
                                .into_iter()
                                .map(|(state, label, active)| {
                                    let id = selected_id.clone();
                                    Button::new(SharedString::from(format!("{key}-{state}")))
                                        .ghost()
                                        .label(label)
                                        .selected(active)
                                        .disabled(dialog.pending || active)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.update_role_access(
                                                Some(AccessChange::Permission(
                                                    id.clone(),
                                                    key,
                                                    state,
                                                )),
                                                window,
                                                cx,
                                            );
                                        }))
                                }),
                            ),
                        )
                }),
            );
        panel
            .child(div().flex().items_start().gap_3().child(nav).child(rights))
            .into_any_element()
    }

    pub(super) fn layout_editor_body(
        &self,
        dialog: &LayoutDialog,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let pending = dialog.pending;
        let mut body = div().flex().flex_col().gap_3();
        let page = match &dialog.action {
            LayoutAction::Channel(Some(channel)) if dialog.access_tab => {
                LayoutAction::Access(channel.clone())
            }
            action => action.clone(),
        };
        match &page {
            LayoutAction::Channel(_) | LayoutAction::Category(_) => {
                body = body
                    .child(div().text_sm().child(tr("Название", "Name")))
                    .child(Input::new(&dialog.name).disabled(pending));
                if matches!(dialog.action, LayoutAction::Channel(_)) {
                    body = body
                        .child(div().text_sm().child(tr("Значок канала", "Channel icon")))
                        .child(Input::new(&dialog.icon).disabled(pending))
                        .child(div().text_sm().child(tr("Тема канала", "Channel topic")))
                        .child(Input::new(&dialog.topic).disabled(pending));
                }
                if matches!(dialog.action, LayoutAction::Channel(_)) {
                    body = body
                        .child(div().text_sm().child(tr("Категория", "Category")))
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                std::iter::once((
                                    None,
                                    tr("Без категории", "No category").to_owned(),
                                ))
                                .chain(self.categories.iter().map(|category| {
                                    (Some(category.id.clone()), category.name.clone())
                                }))
                                .map(|(id, name)| {
                                    Button::new(SharedString::from(format!(
                                        "pick-category-{}",
                                        id.as_deref().unwrap_or("none")
                                    )))
                                    .label(name)
                                    .selected(dialog.category == id)
                                    .disabled(pending)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(dialog) = view.layout_dialog_mut() {
                                            dialog.category = id.clone();
                                            cx.notify();
                                        }
                                    }))
                                }),
                            ),
                        );
                    if matches!(dialog.action, LayoutAction::Channel(None)) {
                        body = body.child(
                            Button::new("private-channel")
                                .label(tr("Закрытый канал", "Private channel"))
                                .selected(dialog.private)
                                .disabled(pending)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    let Some(dialog) = view.layout_dialog_mut() else {
                                        return;
                                    };
                                    dialog.private = !dialog.private;
                                    if dialog.private
                                        && matches!(dialog.action, LayoutAction::Channel(None))
                                    {
                                        view.load_role_access(window, cx);
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
                if dialog.private && matches!(dialog.action, LayoutAction::Channel(None)) {
                    let default_role = self
                        .server
                        .as_ref()
                        .map(|server| format!("r_{}_member", server.id));
                    body = body
                        .child(
                            div()
                                .text_sm()
                                .child(tr("Кто сможет видеть канал", "Who can see this channel")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr(
                                    "Выберите роли, которым нужен доступ.",
                                    "Select roles that need access.",
                                )),
                        )
                        .when(pending, |body| {
                            body.child(tr("Загрузка ролей…", "Loading roles…"))
                        })
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                dialog
                                    .roles
                                    .iter()
                                    .filter(|role| Some(&role.id) != default_role.as_ref())
                                    .map(|role| {
                                        let id = role.id.clone();
                                        Button::new(SharedString::from(format!(
                                            "create-allow-{id}"
                                        )))
                                        .label(role.name.clone())
                                        .selected(dialog.visible_roles.contains(&id))
                                        .disabled(pending)
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Some(dialog) = view.layout_dialog_mut() {
                                                    if let Some(index) = dialog
                                                        .visible_roles
                                                        .iter()
                                                        .position(|role| role == &id)
                                                    {
                                                        dialog.visible_roles.remove(index);
                                                    } else {
                                                        dialog.visible_roles.push(id.clone());
                                                    }
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    }),
                            ),
                        );
                }
                let delete = match &dialog.action {
                    LayoutAction::Category(Some(category)) => {
                        Some(LayoutAction::DeleteCategory(category.clone()))
                    }
                    _ => None,
                };
                if let Some(delete) = delete {
                    body = body.child(
                        Button::new("confirm-layout-delete")
                            .danger()
                            .label(tr("Удалить…", "Delete…"))
                            .disabled(pending)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_layout_editor(delete.clone(), window, cx)
                            })),
                    );
                }
            }
            LayoutAction::DeleteChannel(channel) => {
                body = body.child(crate::locale::localized_format!(
                    "Удалить «{}»? История канала станет недоступна.",
                    "Delete “{}”? Its message history will become unavailable.",
                    channel.name
                ))
            }
            LayoutAction::DeleteCategory(category) => {
                body = body.child(crate::locale::localized_format!(
                    "Удалить «{}»? Её каналы переместятся в общий список.",
                    "Delete “{}”? Its channels will move to the main list.",
                    category.name
                ))
            }
            LayoutAction::Access(_) => {
                body = body.child(self.channel_access_body(dialog, cx));
            }
        }
        let deleting = matches!(
            dialog.action,
            LayoutAction::DeleteChannel(_) | LayoutAction::DeleteCategory(_)
        );
        let access = dialog.access_tab;
        let form = body
            .children(dialog.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("close-layout-editor")
                            .label(if access {
                                tr("Закрыть", "Close")
                            } else {
                                tr("Отмена", "Cancel")
                            })
                            .disabled(pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                            ),
                    )
                    .when(!access, |row| {
                        row.child(
                            Button::new("save-layout-editor")
                                .label(if deleting {
                                    tr("Удалить", "Delete")
                                } else if matches!(
                                    dialog.action,
                                    LayoutAction::Channel(None) | LayoutAction::Category(None)
                                ) {
                                    tr("Создать", "Create")
                                } else {
                                    tr("Сохранить", "Save")
                                })
                                .disabled(pending)
                                .map(|button| {
                                    if deleting {
                                        button.danger()
                                    } else {
                                        button.primary()
                                    }
                                })
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.submit_layout_editor(window, cx)
                                })),
                        )
                    }),
            );
        let tabs = if let LayoutAction::Channel(Some(channel)) = &dialog.action {
            let delete = channel.clone();
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(
                        [
                            (
                                false,
                                tr("Основное", "Overview"),
                                self.can_manage_channels(),
                            ),
                            (
                                true,
                                tr("Доступ", "Access"),
                                self.can_change_channel_access(),
                            ),
                        ]
                        .into_iter()
                        .filter(|(_, _, visible)| *visible)
                        .map(|(access, label, _)| {
                            super::modals::settings_nav_button(label)
                                .selected(dialog.access_tab == access)
                                .disabled(pending)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if let Some(dialog) = view.layout_dialog_mut() {
                                        dialog.access_tab = access;
                                        dialog.error = None;
                                        if access {
                                            view.load_role_access(window, cx);
                                        }
                                        cx.notify();
                                    }
                                }))
                        }),
                    )
                    .when(self.can_manage_channels(), |nav| {
                        nav.child(
                            div()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(colors.border)
                                .child(
                                    Button::new("confirm-layout-delete")
                                        .danger()
                                        .ghost()
                                        .w_full()
                                        .justify_start()
                                        .label(tr("Удалить канал…", "Delete channel…"))
                                        .disabled(pending)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.open_layout_editor(
                                                LayoutAction::DeleteChannel(delete.clone()),
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                    }),
            )
        } else {
            None
        };
        super::modals::entity_settings(tabs, form, cx)
    }

    pub(super) fn create_channel_in(
        &mut self,
        category: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_channel_from_menu(window, cx);
        if let Some(dialog) = self
            .layout_dialog_mut()
            .filter(|dialog| matches!(dialog.action, LayoutAction::Channel(None)))
        {
            dialog.category = Some(category);
            cx.notify();
        }
    }

    pub(super) fn create_channel_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_layout_editor(LayoutAction::Channel(None), window, cx);
    }

    pub(super) fn create_category_from_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_layout_editor(LayoutAction::Category(None), window, cx);
    }
}
