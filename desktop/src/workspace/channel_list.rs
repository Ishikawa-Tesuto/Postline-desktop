use crate::locale::tr;
use crate::ui::menu::{Item as PopupMenuItem, Menu as PopupMenu};
use gpui::prelude::*;
use gpui::{div, px, Context, MouseButton, Pixels, Point, Render, SharedString, Window};
use gpui_component::Theme;
use postline_core::{Category, Channel};

use super::{
    channel_layout::LayoutAction,
    menus::MenuKind,
    render::{channel_title, icon_button},
    Workspace,
};
use crate::server_icons::{ADD, CHAT, SETTINGS};

#[derive(Clone)]
struct LayoutItem {
    id: String,
    name: String,
    category: bool,
    parent: Option<String>,
    revision: u64,
}

impl Render for LayoutItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        div()
            .px_3()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.colors.sidebar)
            .border_1()
            .border_color(theme.colors.list_active_border)
            .text_color(theme.colors.foreground)
            .child(self.name.clone())
    }
}

enum ListAction {
    Open(LayoutAction),
    Notifications(Channel),
    CreateIn(String),
    Move(Option<String>, Option<String>),
}

impl Workspace {
    pub(super) fn channel_list_row(
        &self,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let item = LayoutItem {
            id: channel.id.clone(),
            name: channel.name.clone(),
            category: false,
            parent: channel.category_id.clone(),
            revision: self.server_revision,
        };
        let selected = self
            .channel
            .as_ref()
            .is_some_and(|active| active.id == item.id)
            || (channel.is_voice() && (self.voice.channel_id.as_deref() == Some(item.id.as_str())
                || (self.channel.as_ref().map(|c| c.id.as_str()) == channel.linked_text_channel_id.as_deref())));
        let group = SharedString::from(format!("channel-row-{}", item.id));
        let manage = self.can_manage_channels() && !channel.is_rules();
        let settings = self.can_change_channel_access() && !channel.is_rules();
        let theme = Theme::global(cx);
        let accent = theme.colors.list_active_border;
        let colors = theme.colors;
        let radius = theme.radius;
        let select = channel.clone();
        let voice_channel = channel.is_voice();
        let rules_channel = channel.is_rules();
        let participant_channel = channel.id.clone();
        let edit = channel.clone();
        let has_voice_chat = voice_channel && channel.linked_text_channel_id.as_deref()
            .is_some_and(|id| self.channels.iter().any(|chat| chat.id == id));
        let chat_room = channel.clone();
        let menu_channel = channel.clone();
        let drag = item.clone();
        let target = item.clone();
        let row = div()
            .id(group.clone())
            .group(group.clone())
            .w_full()
            .flex()
            .items_center()
            .rounded(radius)
            .cursor_pointer()
            .border_l_1()
            .border_color(if selected {
                accent
            } else {
                gpui::transparent_black()
            })
            .hover(move |row| row.bg(colors.list_hover))
            .when(selected, |row| row.bg(colors.list_active))
            .when(manage, |row| {
                row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<LayoutItem>({
                        let id = target.id.clone();
                        move |style, drag, _, _| {
                            if drag.category || drag.id == id {
                                style
                            } else {
                                // Show the drop marker only while dragging.
                                // A permanent top border leaks into selected rows.
                                style.border_t_1().border_color(accent)
                            }
                        }
                    })
                    .on_drop(cx.listener(move |view, drag: &LayoutItem, window, cx| {
                        if !drag.category && drag.id != target.id {
                            view.move_list_item(
                                drag,
                                target.parent.clone(),
                                Some(target.id.clone()),
                                window,
                                cx,
                            );
                        }
                    }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    if menu_channel.is_rules() { return; }
                    view.show_layout_menu(
                        item.clone(),
                        Some(menu_channel.clone()),
                        None,
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("channel-{}", channel.id)))
                    .flex_1()
                    .min_w(px(0.0))
                    .px_2()
                    .py_1()
                    .text_sm()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(channel_title(channel).flex_1().min_w(px(0.0)))
                            .when(channel.unread_count > 0, |label| {
                                label.child(
                                    div()
                                        .px_2()
                                        .rounded_full()
                                        .bg(accent)
                                        .text_color(colors.background)
                                        .text_xs()
                                        .child(channel.unread_count.min(999).to_string()),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if rules_channel {
                            view.open_rules_channel(window, cx);
                        } else if voice_channel {
                            view.open_voice_room(select.clone(), window, cx);
                        } else {
                            view.select_channel(select.clone(), window, cx);
                        }
                    })),
            )
            .when(has_voice_chat, |row| {
                row.child(
                    div()
                        .id("voice-row-chat")
                        .flex_shrink_0()
                        .invisible()
                        .group_hover(group.clone(), |button| button.visible())
                        .child(
                            icon_button("voice-row-open-chat", tr("voice.chat_popout"), CHAT)
                                .size(px(24.0))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.toggle_floating_voice_chat(chat_room.clone(), window, cx);
                                })),
                        ),
                )
            })
            .when(settings || manage, |row| {
                row.child(
                    div()
                        .id("channel-row-settings")
                        .flex_shrink_0()
                        .when(!selected, |button| {
                            button
                                .invisible()
                                .group_hover(group, |button| button.visible())
                        })
                        .child(
                            icon_button("edit-channel", tr("channels.channel_settings"), SETTINGS)
                                .size(px(24.0))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    let action = if view.can_manage_channels() {
                                        LayoutAction::Channel(Some(edit.clone()))
                                    } else {
                                        LayoutAction::Access(edit.clone())
                                    };
                                    view.open_layout_editor(action, window, cx);
                                })),
                        ),
                )
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(row)
            .when(voice_channel, |column| column.children(self.voice_people(&participant_channel, cx)))
    }

    pub(super) fn category_toolbar(
        &self,
        category: &Category,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let item = LayoutItem {
            id: category.id.clone(),
            name: category.name.clone(),
            category: true,
            parent: None,
            revision: self.server_revision,
        };
        let id = item.id.clone();
        let create_in = item.id.clone();
        let target = item.id.clone();
        let menu_category = category.clone();
        let group = SharedString::from(format!("category-row-{id}"));
        let colors = Theme::global(cx).colors;
        div()
            .id(group.clone())
            .group(group.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .pl_2()
            .min_h(px(24.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .child(category.name.clone()),
            )
            .when(self.can_manage_channels(), |row| {
                row.border_t_1()
                    .border_color(gpui::transparent_black())
                    .on_drag(item.clone(), |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<LayoutItem>(move |style, drag, _, _| {
                        if drag.category {
                            style.border_color(colors.list_active_border)
                        } else {
                            style.bg(colors.list_hover)
                        }
                    })
                    .on_drop(cx.listener(move |view, drag: &LayoutItem, window, cx| {
                        let (parent, before) = if drag.category {
                            (None, Some(target.clone()))
                        } else {
                            (Some(target.clone()), None)
                        };
                        view.move_list_item(drag, parent, before, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.show_layout_menu(
                                item.clone(),
                                None,
                                Some(menu_category.clone()),
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .id("add-in-category")
                            .invisible()
                            .group_hover(group, |button| button.visible())
                            .child(
                                icon_button("create-in-category", tr("common.create_channel"), ADD)
                                    .size(px(24.0))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.create_channel_in(create_in.clone(), window, cx);
                                    })),
                            ),
                    )
            })
    }

    pub(super) fn layout_drop_end(
        &self,
        key: String,
        parent: Option<String>,
        categories: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let accent = Theme::global(cx).colors.list_active_border;
        div()
            .id(SharedString::from(key))
            .h(px(7.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(gpui::transparent_black())
            .drag_over::<LayoutItem>(move |style, drag, _, _| {
                if drag.category == categories {
                    style.border_color(accent)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |view, drag: &LayoutItem, window, cx| {
                if drag.category == categories {
                    view.move_list_item(drag, parent.clone(), None, window, cx);
                }
            }))
    }

    fn move_list_item(
        &mut self,
        item: &LayoutItem,
        parent: Option<String>,
        before: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if item.revision != self.server_revision
            || !self.can_manage_channels()
            || self.modal.is_some()
            || before.as_ref() == Some(&item.id)
        {
            return;
        }
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let item = item.clone();
        let server_id = server.id.clone();
        let api = self.api.clone();
        let revision = item.revision;
        let task = self.runtime.spawn(async move {
            api.move_layout_item(
                &session,
                &server_id,
                if item.category { "category" } else { "channel" },
                &item.id,
                parent.as_deref(),
                before.as_deref(),
            )
            .await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision {
                    return;
                }
                if let Err(error) = result {
                    view.notice = Some(crate::locale::tf!("channels.move", error = error));
                }
                view.reload_layout(None, window, cx);
            });
        })
        .detach();
    }

    fn show_layout_menu(
        &mut self,
        item: LayoutItem,
        channel: Option<Channel>,
        category: Option<Category>,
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
            .is_some_and(|menu| menu.is_channel_list(&item.id))
        {
            self.close_context_menu(window, cx);
            return;
        }
        let manage = self.can_manage_channels();
        let weak = cx.weak_entity();
        let make = |label: SharedString, action: ListAction| {
            let action = std::rc::Rc::new(action);
            let weak = weak.clone();
            let item = item.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let weak = weak.clone();
                let item = item.clone();
                let action = action.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if item.revision != view.server_revision || view.modal.is_some() {
                            return;
                        }
                        view.close_context_menu(window, cx);
                        match action.as_ref() {
                            ListAction::Notifications(channel) => view.open_notification_settings(
                                Some(super::notifications::Target::channel(
                                    channel.id.clone(),
                                    channel.name.clone(),
                                    false,
                                )),
                                window,
                                cx,
                            ),
                            ListAction::Open(action) => {
                                view.open_layout_editor(action.clone(), window, cx)
                            }
                            ListAction::CreateIn(id) => {
                                view.create_channel_in(id.clone(), window, cx)
                            }
                            ListAction::Move(parent, before) => view.move_list_item(
                                &item,
                                parent.clone(),
                                before.clone(),
                                window,
                                cx,
                            ),
                        }
                    });
                });
            })
        };
        let mut options = Vec::new();
        if let Some(channel) = channel {
            options.push(make(
                tr("common.notifications").into(),
                ListAction::Notifications(channel.clone()),
            ));
            if manage || self.can_change_channel_access() {
                let action = if manage {
                    LayoutAction::Channel(Some(channel))
                } else {
                    LayoutAction::Access(channel)
                };
                options.push(make(
                    tr("channels.channel_settings").into(),
                    ListAction::Open(action),
                ));
            }
        }
        if let Some(category) = category {
            options.push(make(
                tr("common.create_channel").into(),
                ListAction::CreateIn(category.id.clone()),
            ));
            options.push(make(
                tr("channels.category_settings").into(),
                ListAction::Open(LayoutAction::Category(Some(category))),
            ));
        }
        if manage {
            let siblings: Vec<_> = if item.category {
                self.categories
                    .iter()
                    .map(|category| &category.id)
                    .collect()
            } else {
                self.channels
                    .iter()
                    .filter(|channel| channel.category_id == item.parent)
                    .map(|channel| &channel.id)
                    .collect()
            };
            if let Some(index) = siblings.iter().position(|id| **id == item.id) {
                if index > 0 {
                    options.push(make(
                        tr("channels.move_up").into(),
                        ListAction::Move(item.parent.clone(), Some(siblings[index - 1].clone())),
                    ));
                }
                if index + 1 < siblings.len() {
                    options.push(make(
                        tr("channels.move_down").into(),
                        ListAction::Move(
                            item.parent.clone(),
                            siblings.get(index + 2).map(|id| (*id).clone()),
                        ),
                    ));
                }
            }
        }
        let destinations = std::iter::once((None, tr("channels.no_category").to_owned()))
            .chain(
                self.categories
                    .iter()
                    .map(|category| (Some(category.id.clone()), category.name.clone())),
            )
            .filter(|(id, _)| id != &item.parent)
            .collect::<Vec<_>>();
        let destinations = (manage && !item.category && !destinations.is_empty()).then(|| {
            PopupMenu::build(window, cx, |menu, _, _| {
                destinations.into_iter().fold(menu, |menu, (id, name)| {
                    menu.item(make(name.into(), ListAction::Move(id, None)))
                })
            })
        });
        let popup = PopupMenu::build(window, cx, |menu, _, _| {
            let menu = options
                .into_iter()
                .fold(menu.min_w(px(200.0)), |menu, option| menu.item(option));
            if let Some(destinations) = destinations {
                menu.item(PopupMenuItem::submenu(tr("channels.move_to"), destinations))
            } else {
                menu
            }
        });
        self.show_context_menu(
            MenuKind::ChannelList(item.id.clone()),
            popup,
            position,
            window,
            cx,
        );
    }
}
