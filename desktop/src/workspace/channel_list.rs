use crate::locale::tr;
use crate::ui::{
    menu::{Item as PopupMenuItem, Menu as PopupMenu},
    navigation,
};
use gpui::prelude::*;
use gpui::{
    actions, div, point, px, App, Context, FocusHandle, KeyBinding, MouseButton, Pixels, Point, Render,
    SharedString, Subscription, Window,
};
use gpui_component::Theme;
use postline_core::{Category, Channel};

use super::{
    channel_layout::LayoutAction,
    menus::MenuKind,
    render::{channel_title, icon_button, sidebar},
    smooth_scroll::VerticalRegion,
    Workspace,
};
use crate::server_icons::{ADD, CHAT, SETTINGS};

const CHANNEL_LIST_CONTEXT: &str = "PostlineChannelList";
const FIRST_ITEM: usize = 1; // The sidebar title is the first scroll child.

actions!(channel_list, [PreviousChannelRow, NextChannelRow, ActivateChannelRow, ChannelRowMenu]);

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PreviousChannelRow, Some(CHANNEL_LIST_CONTEXT)),
        KeyBinding::new("down", NextChannelRow, Some(CHANNEL_LIST_CONTEXT)),
        KeyBinding::new("enter", ActivateChannelRow, Some(CHANNEL_LIST_CONTEXT)),
        KeyBinding::new("shift-f10", ChannelRowMenu, Some(CHANNEL_LIST_CONTEXT)),
    ]);
}

/// A single Tab stop follows the active row. Keeping the same handle lets
/// menus return focus even if an update reordered the channels.
pub(super) struct ChannelListFocus {
    handle: FocusHandle,
    channel: Option<String>,
    _on_focus: Subscription,
}

impl ChannelListFocus {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let handle = cx.focus_handle().tab_stop(true);
        let _on_focus = Self::subscribe(&handle, window, cx);
        Self { handle, channel: None, _on_focus }
    }

    pub(super) fn reattach(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        self._on_focus = Self::subscribe(&self.handle, window, cx);
    }

    pub(super) fn reset(&mut self, window: &mut Window) {
        self.channel = None;
        if self.handle.is_focused(window) {
            window.blur();
        }
    }

    fn subscribe(handle: &FocusHandle, window: &mut Window, cx: &mut Context<Workspace>) -> Subscription {
        cx.on_focus(handle, window, |view, _, cx| {
            let items = view.channel_sidebar_items();
            if let Some(target) = view.channel_list_target(&items) {
                view.reveal_channel_row(target.scroll_index, cx);
            }
        })
    }
}

enum SidebarItem<'a> {
    Channel(&'a Channel),
    Category(&'a Category),
    DropEnd { key: String, parent: Option<String>, categories: bool },
}

#[derive(Clone, Copy)]
struct ChannelRow<'a> {
    channel: &'a Channel,
    scroll_index: usize,
}

fn channel_rows<'a, 'items>(
    items: &'items [SidebarItem<'a>],
) -> impl DoubleEndedIterator<Item = ChannelRow<'a>> + 'items {
    items.iter().enumerate().filter_map(|(index, item)| match item {
        SidebarItem::Channel(channel) => Some(ChannelRow { channel, scroll_index: index + FIRST_ITEM }),
        _ => None,
    })
}

fn focus_target<'a>(
    items: &[SidebarItem<'a>],
    remembered: Option<&str>,
    selected: Option<&str>,
) -> Option<ChannelRow<'a>> {
    [remembered, selected].into_iter().flatten()
        .find_map(|id| channel_rows(items).find(|row| row.channel.id == id))
        .or_else(|| channel_rows(items).next())
}

fn adjacent_row<'a>(
    items: &[SidebarItem<'a>],
    current: ChannelRow<'a>,
    down: bool,
) -> ChannelRow<'a> {
    if down {
        channel_rows(items).find(|row| row.scroll_index > current.scroll_index)
    } else {
        channel_rows(items).rev().find(|row| row.scroll_index < current.scroll_index)
    }.unwrap_or(current)
}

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
    VoiceChat,
    Rules,
    CreateIn(String),
    Move(Option<String>, Option<String>),
}

impl Workspace {
    fn channel_visibility_key(&self) -> Option<(String, String)> {
        Some((self.session.as_ref()?.user.id.clone(), self.server.as_ref()?.id.clone()))
    }

    fn channel_sidebar_items(&self) -> Vec<SidebarItem<'_>> {
        let manage = self.can_manage_channels();
        let mut items = Vec::new();
        let hide_muted = self.channel_visibility_key()
            .is_some_and(|key| self.hide_muted_channels.contains(&key));
        let now = super::notifications::now_ms();
        let muted = |id: &str| self.notifications.preferences.channels.get(id)
            .is_some_and(|rule| rule.muted(now));
        let shown = self.channels.iter().filter(|channel| {
            !self.is_linked_voice_chat(&channel.id)
                && (!hide_muted || !(muted(channel.id.as_str())
                    || channel.linked_text_channel_id.as_deref().is_some_and(muted)))
        });
        items.extend(shown.clone().filter(|channel| {
            channel.category_id.as_ref()
                .is_none_or(|id| !self.categories.iter().any(|category| category.id == *id))
        }).map(SidebarItem::Channel));
        if manage {
            items.push(SidebarItem::DropEnd { key: "root-drop".into(), parent: None, categories: false });
        }
        for category in &self.categories {
            let channels = shown.clone()
                .filter(|channel| channel.category_id.as_deref() == Some(category.id.as_str()));
            if manage || channels.clone().next().is_some() {
                items.push(SidebarItem::Category(category));
                items.extend(channels.map(SidebarItem::Channel));
                if manage {
                    items.push(SidebarItem::DropEnd {
                        key: format!("end-{}", category.id), parent: Some(category.id.clone()), categories: false,
                    });
                }
            }
        }
        if manage && !self.categories.is_empty() {
            items.push(SidebarItem::DropEnd { key: "categories-end".into(), parent: None, categories: true });
        }
        items
    }

    fn channel_list_target<'a>(&self, items: &[SidebarItem<'a>]) -> Option<ChannelRow<'a>> {
        let selected = self.channel.as_ref().map(|channel| {
            self.voice_room_for_chat(&channel.id).unwrap_or(channel).id.as_str()
        }).or(self.voice.channel_id.as_deref());
        focus_target(items, self.channel_list_focus.channel.as_deref(), selected)
    }

    pub(super) fn channel_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.server_header(cx);
        let items = self.channel_sidebar_items();
        let focus = self.channel_list_target(&items).map(|row| row.channel.id.as_str());
        let channels = sidebar("channels", tr("app.channels"), width, cx)
            .flex_1()
            .on_mouse_down(MouseButton::Right, cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                view.open_channel_list_background_menu(event.position, window, cx);
            }))
            .children(items.into_iter().map(|entry| match entry {
                SidebarItem::Channel(channel) => self.channel_list_row(
                    channel,
                    (focus == Some(channel.id.as_str())).then_some(&self.channel_list_focus.handle),
                    cx,
                ).into_any_element(),
                SidebarItem::Category(category) => self.category_toolbar(category, cx).into_any_element(),
                SidebarItem::DropEnd { key, parent, categories } => {
                    self.layout_drop_end(key, parent, categories, cx).into_any_element()
                }
            }));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .min_h(px(0.0))
            .bg(crate::appearance::wallpaper::Region::Navigation.surface(cx))
            .children(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(channels.track_scroll(&self.channels_wheel.handle))
                    .child(self.vertical_wheel_mask(VerticalRegion::Channels, cx)),
            )
    }

    fn move_channel_focus(&mut self, down: bool, cx: &mut Context<Self>) {
        let items = self.channel_sidebar_items();
        let Some(current) = self.channel_list_target(&items) else { return; };
        let target = adjacent_row(&items, current, down);
        let index = target.scroll_index;
        self.channel_list_focus.channel = Some(target.channel.id.clone());
        self.reveal_channel_row(index, cx);
    }

    fn reveal_channel_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.channels_wheel.cancel();
        let scroll = &self.channels_wheel.handle;
        if let Some(bounds) = scroll.bounds_for_item(index) {
            // Voice participants are rendered under the row in the same scroll
            // child. Reveal the channel heading even if the roster is taller
            // than the viewport.
            let visible = scroll.bounds();
            let row_top = bounds.top() + scroll.offset().y;
            let row_bottom = row_top + bounds.size.height.min(px(32.0)).min(visible.size.height);
            let shift = if row_top < visible.top() {
                visible.top() - row_top
            } else if row_bottom > visible.bottom() {
                visible.bottom() - row_bottom
            } else {
                px(0.0)
            };
            let offset = (scroll.offset().y + shift).clamp(-scroll.max_offset().height, px(0.0));
            scroll.set_offset(point(scroll.offset().x, offset));
        } else {
            scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn open_focused_channel_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.channel_sidebar_items();
        let Some(row) = self.channel_list_target(&items) else { return; };
        let (channel, index) = (row.channel.clone(), row.scroll_index);
        self.reveal_channel_row(index, cx);
        let scroll = &self.channels_wheel.handle;
        let viewport = scroll.bounds();
        let y = scroll.bounds_for_item(index).map_or(viewport.top(), |bounds| {
            bounds.top() + scroll.offset().y + bounds.size.height.min(px(26.0))
        });
        let position = point(viewport.left() + px(8.0), y.clamp(viewport.top(), viewport.bottom()));
        self.open_channel_row_menu(channel, position, window, cx);
    }

    fn focus_channel_row(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.channel_list_focus.channel = Some(id.to_owned());
        self.channel_list_focus.handle.focus(window);
        cx.notify();
    }

    fn activate_channel_row(&mut self, channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        self.record_channel_navigation(&channel);
        self.focus_channel_row(&channel.id, window, cx);
        if channel.is_rules() {
            self.open_rules_channel(window, cx);
        } else if channel.is_voice() {
            self.open_voice_room(channel, window, cx);
        } else {
            // Re-selecting the current live row keeps the history, draft and scroll.
            if self.live && self.channel.as_ref().is_some_and(|current| current.id == channel.id) {
                return;
            }
            self.select_channel(channel, window, cx);
        }
    }

    fn open_channel_row_menu(
        &mut self,
        channel: Channel,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() { return; }
        self.focus_channel_row(&channel.id, window, cx);
        let item = self.channel_layout_item(&channel);
        self.show_layout_menu(item, Some(channel), None, position, window, cx);
    }

    fn channel_layout_item(&self, channel: &Channel) -> LayoutItem {
        LayoutItem {
            id: channel.id.clone(),
            name: channel.name.clone(),
            category: false,
            parent: channel.category_id.clone(),
            revision: self.server_revision,
        }
    }

    fn has_voice_chat(&self, channel: &Channel) -> bool {
        channel.is_voice() && channel.linked_text_channel_id.as_deref()
            .is_some_and(|id| self.channels.iter().any(|chat| chat.id == id))
    }

    fn channel_list_row(
        &self,
        channel: &Channel,
        focus: Option<&FocusHandle>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let item = self.channel_layout_item(channel);
        let selected = self
            .channel
            .as_ref()
            .is_some_and(|active| active.id == item.id)
            || (channel.is_voice() && (self.voice.channel_id.as_deref() == Some(item.id.as_str())
                || channel.linked_text_channel_id.as_ref().zip(self.channel.as_ref())
                    .is_some_and(|(linked, active)| active.id == *linked)));
        let group = SharedString::from(format!("channel-row-{}", item.id));
        let manage = self.can_manage_channels() && !channel.is_rules();
        let settings = self.can_change_channel_access() && !channel.is_rules();
        let accent = Theme::global(cx).colors.list_active_border;
        let select = channel.clone();
        let voice_channel = channel.is_voice();
        let unread_count = if voice_channel {
            channel.linked_text_channel_id.as_deref()
                .and_then(|id| self.channels.iter().find(|text| text.id == id))
                .map_or(0, |text| text.unread_count)
        } else {
            channel.unread_count
        };
        let participant_channel = channel.id.clone();
        let edit = channel.clone();
        let has_voice_chat = self.has_voice_chat(channel);
        let chat_room = channel.clone();
        let menu_channel = channel.clone();
        let drag = item.clone();
        let target = item.clone();
        let row = navigation::row(group.clone(), selected, focus, cx)
            .cursor_pointer()
            .when(focus.is_some(), |row| {
                row
                    .key_context(CHANNEL_LIST_CONTEXT)
                    .on_action(cx.listener(|view, _: &PreviousChannelRow, _, cx| {
                        view.move_channel_focus(false, cx);
                    }))
                    .on_action(cx.listener(|view, _: &NextChannelRow, _, cx| {
                        view.move_channel_focus(true, cx);
                    }))
                    .on_action(cx.listener(|view, _: &ActivateChannelRow, window, cx| {
                        let items = view.channel_sidebar_items();
                        if let Some(channel) = view.channel_list_target(&items).map(|row| row.channel.clone()) {
                            view.activate_channel_row(channel, window, cx);
                        }
                    }))
                    .on_action(cx.listener(|view, _: &ChannelRowMenu, window, cx| {
                        view.open_focused_channel_menu(window, cx);
                    }))
            })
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
                    cx.stop_propagation();
                    view.open_channel_row_menu(menu_channel.clone(), event.position, window, cx);
                }),
            )
            .child(
                navigation::content()
                    .id(SharedString::from(format!("channel-{}", channel.id)))
                    .when(crate::appearance::themes::bash::active(cx), |row| row.child(
                        div().flex_shrink_0().text_color(accent).child(if selected { "->" } else { "|-" })
                    ))
                    .child(channel_title(channel, cx).flex_1().min_w(px(0.0)))
                    .children(navigation::unread_badge(unread_count, cx))
                    .on_mouse_down(gpui::MouseButton::Middle, cx.listener({
                        let channel = channel.clone();
                        move |view, _, _, cx| view.open_channel_tab(&channel, cx)
                    }))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.activate_channel_row(select.clone(), window, cx);
                    })),
            )
            .when(!channel.is_voice() && !channel.is_rules() || has_voice_chat || settings || manage, |row| {
                row.child(
                    navigation::hover_actions(group)
                        .children(self.channel_bookmark_button(channel, cx))
                        .when(has_voice_chat, |actions| {
                            actions.child(
                                icon_button("voice-row-open-chat", self.voice_chat_action(&chat_room), CHAT)
                                    .tab_stop(false)
                                    .size(px(24.0))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.focus_channel_row(&chat_room.id, window, cx);
                                        view.toggle_floating_voice_chat(chat_room.clone(), window, cx);
                                    })),
                            )
                        })
                        .when(settings || manage, |actions| {
                            actions.child(
                                icon_button("edit-channel", tr("channels.channel_settings"), SETTINGS)
                                    .tab_stop(false)
                                    .size(px(24.0))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.focus_channel_row(&edit.id, window, cx);
                                        let action = if view.can_manage_channels() {
                                            LayoutAction::Channel(Some(edit.clone()))
                                        } else {
                                            LayoutAction::Access(edit.clone())
                                        };
                                        view.open_layout_editor(action, window, cx);
                                    })),
                            )
                        }),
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
        let menu_item = item.clone();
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
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if view.can_manage_channels() {
                        view.show_layout_menu(
                            menu_item.clone(),
                            None,
                            Some(menu_category.clone()),
                            event.position,
                            window,
                            cx,
                        );
                    }
                }),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .child(if crate::appearance::themes::bash::active(cx) {
                        format!("+-- {}/", category.name)
                    } else { category.name.clone() }),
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

    fn channel_list_common_items(
        &self,
        category: Option<String>,
        cx: &Context<Self>,
    ) -> Vec<PopupMenuItem> {
        let Some(key) = self.channel_visibility_key() else { return Vec::new(); };
        let revision = self.server_revision;
        let account_revision = self.account_revision;
        let weak = cx.weak_entity();
        let item = |label, icon, run: fn(&mut Workspace, Option<&str>, &mut Window, &mut Context<Workspace>)| {
            let weak = weak.clone();
            let category = category.clone();
            PopupMenuItem::new(label).symbol(icon).on_click(move |_, window, cx| {
                let weak = weak.clone();
                let category = category.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.server_revision == revision && view.account_revision == account_revision
                            && view.modal.is_none() {
                            view.dismiss_context_menu_now(window, cx);
                            run(view, category.as_deref(), window, cx);
                        }
                    });
                });
            })
        };
        let mut items = vec![item(tr("channels.hide_muted_channels"), crate::server_icons::EYE, |view, _, _, cx| {
            if let Some(key) = view.channel_visibility_key() {
                if !view.hide_muted_channels.remove(&key) {
                    view.hide_muted_channels.insert(key);
                    if !view.notifications.loaded {
                        view.load_notifications(cx);
                    }
                }
                cx.notify();
            }
        }).checked(self.hide_muted_channels.contains(&key))];
        if self.can_manage_channels() {
            items.push(item(tr("common.create_channel"), crate::server_icons::ADD, |view, category, window, cx| {
                if view.can_manage_channels() {
                    match category {
                        Some(id) => view.create_channel_in(id.to_owned(), window, cx),
                        None => view.create_channel_from_menu(window, cx),
                    }
                }
            }));
            items.push(item(tr("common.create_category"), crate::server_icons::FOLDER, |view, _, window, cx| {
                if view.can_manage_channels() {
                    view.create_category_from_menu(window, cx);
                }
            }));
        }
        if self.can_invite() {
            items.push(item(tr("servers.copy_invite"), crate::server_icons::LINK, |view, _, _, cx| view.invite(cx))
                .disabled(self.invite_pending));
        }
        items
    }

    fn open_channel_list_background_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() || self.server.is_none() {
            return;
        }
        let items = self.channel_list_common_items(None, cx);
        let popup = PopupMenu::build(window, cx, |menu, _, _| {
            items.into_iter().fold(menu.min_w(px(220.0)), |menu, item| menu.item(item))
        });
        self.show_context_menu(MenuKind::ChannelListBackground, popup, position, window, cx);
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
        let rules = channel.as_ref().is_some_and(Channel::is_rules);
        let common_items = channel.as_ref()
            .map(|channel| self.channel_list_common_items(channel.category_id.clone(), cx))
            .unwrap_or_default();
        let manage = self.can_manage_channels() && !rules;
        let weak = cx.weak_entity();
        let make = |label: SharedString, action: ListAction| {
            let action = std::rc::Rc::new(action);
            let weak = weak.clone();
            let item = item.clone();
            let icon = match action.as_ref() {
                ListAction::Open(_) => crate::server_icons::SETTINGS,
                ListAction::Rules => crate::server_icons::SHIELD,
                ListAction::Notifications(_) => crate::server_icons::BELL,
                ListAction::VoiceChat => crate::server_icons::VOICE,
                ListAction::CreateIn(_) => crate::server_icons::ADD,
                ListAction::Move(..) => crate::server_icons::FOLDER,
            };
            PopupMenuItem::new(label).symbol(icon).on_click(move |_, window, cx| {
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
                            ListAction::VoiceChat => {
                                let room = view.channels.iter()
                                    .find(|room| room.id == item.id && view.has_voice_chat(room))
                                    .cloned();
                                if let Some(room) = room {
                                    view.toggle_floating_voice_chat(room, window, cx);
                                }
                            }
                            ListAction::Rules => view.open_rules_channel(window, cx),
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
        if rules {
            options.push(make(tr("channels.open_rules").into(), ListAction::Rules));
        } else if let Some(channel) = channel {
            if self.has_voice_chat(&channel) {
                options.push(make(
                    tr("channels.open_voice_chat").into(),
                    ListAction::VoiceChat,
                ));
            }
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
            let menu = if let Some(destinations) = destinations {
                menu.item(PopupMenuItem::submenu(tr("channels.move_to"), destinations).symbol(crate::server_icons::FOLDER))
            } else {
                menu
            };
            if common_items.is_empty() {
                menu
            } else {
                common_items.into_iter().fold(menu.separator(), |menu, item| menu.item(item))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(id: &str) -> Channel {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": id,
            "type": "text",
        })).unwrap()
    }

    #[test]
    fn keyboard_order_skips_category_titles_and_drop_targets() {
        let first = channel("general");
        let second = channel("project");
        let category = Category { id: "work".into(), name: "Work".into(), position: 0 };
        let items = [
            SidebarItem::Channel(&first),
            SidebarItem::DropEnd { key: "root".into(), parent: None, categories: false },
            SidebarItem::Category(&category),
            SidebarItem::Channel(&second),
        ];
        let initial = focus_target(&items, None, None).unwrap();
        assert_eq!(initial.scroll_index, 1);
        assert_eq!(adjacent_row(&items, initial, false).channel.id, "general");
        let next = adjacent_row(&items, initial, true);
        assert_eq!(next.scroll_index, 4);
        assert_eq!(adjacent_row(&items, next, true).channel.id, "project");
        assert_eq!(adjacent_row(&items, next, false).channel.id, "general");
    }

    #[test]
    fn focus_uses_the_same_channel_after_reordering_and_recovers_after_removal() {
        let first = channel("general");
        let second = channel("project");
        let reordered = [SidebarItem::Channel(&second), SidebarItem::Channel(&first)];
        let restored = focus_target(&reordered, Some("general"), Some("project")).unwrap();
        assert_eq!(restored.channel.id, "general");
        assert_eq!(restored.scroll_index, 2);
        let remaining = [SidebarItem::Channel(&second)];
        assert_eq!(
            focus_target(&remaining, Some("general"), Some("project")).unwrap().channel.id,
            "project",
        );
        assert!(focus_target(&[], Some("general"), None).is_none());
    }
}
