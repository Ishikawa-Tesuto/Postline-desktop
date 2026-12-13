use gpui::{div, prelude::*, px, Context, SharedString};
use gpui_component::{Selectable, Theme};
use postline_core::Channel;

use crate::{
    locale::tr,
    navigation::{
        ConversationTab, SavedMessage, SavedMessagePreview, MAX_SAVED_MESSAGES, MAX_TABS,
    },
    server_icons::{bookmark_icon, CHAT, CLOSE, MAIL, PIN},
    ui::controls::Button,
};

use super::{
    controls::icon_action, media_player::Surface, message_jump::MessageTarget,
    title_navigation::Destination, Workspace,
};

impl Workspace {
    fn conversation_on_surface(&self, surface: Surface) -> Option<ConversationTab> {
        let channel_id = self.channel_id_on_surface(surface)?;
        let server_id = self.server_id_on_surface(surface);
        let label = if surface == Surface::History {
            self.channel.as_ref().map(|channel| channel.name.clone())
        } else {
            self.channel_config(channel_id, server_id)
                .map(|channel| channel.name.clone())
        }
        .unwrap_or_else(|| tr("chat_tools.conversation").into());
        Some(ConversationTab {
            server_id: server_id.map(str::to_owned),
            channel_id: channel_id.into(),
            label,
            pinned: false,
        })
    }

    fn current_chat_tab(&self) -> ConversationTab {
        self.conversation_on_surface(Surface::History)
            .unwrap_or_else(|| ConversationTab {
                channel_id: self
                    .pending_server_channel
                    .clone()
                    .or_else(|| self.pending_dm_restore.clone())
                    .unwrap_or_default(),
                server_id: self.server.as_ref().map(|server| server.id.clone()),
                label: self
                    .server
                    .as_ref()
                    .map(|server| server.name.clone())
                    .unwrap_or_else(|| tr("app.home").into()),
                pinned: false,
            })
    }

    pub(super) fn toggle_chat_tabs(&mut self, cx: &mut Context<Self>) {
        use crate::appearance::AppearancePreferences;
        let enabled = cx.global::<AppearancePreferences>().options.chat_tabs;
        if enabled {
            self.remember_chat_tab();
            self.active_chat_tab = 0;
            self.primary_tab = Some(self.current_chat_tab());
        }
        AppearancePreferences::set_options(cx, |options| options.chat_tabs = !enabled);
        self.persist_chat_tools();
        cx.notify();
    }

    pub(super) fn chat_tools_snapshot(&self) -> (Option<ConversationTab>, Vec<ConversationTab>) {
        let mut primary = self.primary_tab.clone();
        let mut tabs = self.conversation_tabs.clone();
        if self.active_chat_tab == 0 {
            primary = Some(self.current_chat_tab());
        } else if self.channel.is_none() && self.exact_server_channel.is_some() {
            return (primary, tabs);
        } else if let Some(tab) = tabs
            .get_mut(self.active_chat_tab - 1)
            .filter(|tab| !tab.pinned)
        {
            *tab = self.current_chat_tab();
        }
        (primary, tabs)
    }

    fn remember_chat_tab(&mut self) {
        (self.primary_tab, self.conversation_tabs) = self.chat_tools_snapshot();
    }

    pub(super) fn leave_pinned_chat_tab(&mut self) {
        if self
            .active_chat_tab
            .checked_sub(1)
            .and_then(|index| self.conversation_tabs.get(index))
            .is_some_and(|tab| tab.pinned)
        {
            self.active_chat_tab = 0;
        }
    }

    pub(super) fn open_channel_tab(&mut self, channel: &Channel, cx: &mut Context<Self>) {
        if self.session.is_none()
            || self.layout_editor.editing()
            || !cx
                .global::<crate::appearance::AppearancePreferences>()
                .options
                .chat_tabs
            || self.conversation_tabs.len() >= MAX_TABS
        {
            return;
        }
        let Some(tab) = self.tab_for_channel(channel) else {
            return;
        };
        self.conversation_tabs.push(tab);
        self.persist_chat_tools();
        cx.notify();
    }

    fn tab_for_channel(&self, channel: &Channel) -> Option<ConversationTab> {
        if channel.is_rules() || channel.is_voice() {
            return None;
        }
        Some(ConversationTab {
            server_id: channel.server_id.clone().or_else(|| {
                self.server
                    .as_ref()
                    .filter(|_| self.channels.iter().any(|entry| entry.id == channel.id))
                    .map(|server| server.id.clone())
            }),
            channel_id: channel.id.clone(),
            label: channel.name.clone(),
            pinned: false,
        })
    }

    fn switch_chat_tab(
        &mut self,
        index: usize,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if index == self.active_chat_tab {
            if self.channel.is_none() && self.exact_server_channel.is_some() {
                self.reload_layout(None, window, cx);
            }
            return true;
        }
        let target = if index == 0 {
            self.primary_tab
                .clone()
                .map_or(Destination::Home, |tab| destination(&tab))
        } else {
            let Some(tab) = self.conversation_tabs.get(index - 1) else {
                return false;
            };
            destination(tab)
        };
        let previous = self.title_destination();
        self.remember_chat_tab();
        let old_index = self.active_chat_tab;
        self.active_chat_tab = index;
        if previous != target && !self.open_tab_destination(target, window, cx) {
            self.active_chat_tab = old_index;
            self.notice = Some(tr("chat_tools.tab_unavailable").into());
            cx.notify();
            return false;
        }
        self.persist_chat_tools();
        cx.notify();
        true
    }

    fn close_chat_tab(&mut self, index: usize, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if index == 0 || index > self.conversation_tabs.len() {
            return;
        }
        if self.active_chat_tab == index && !self.switch_chat_tab(0, window, cx) {
            // The previous main chat may have been deleted. Keep a usable main tab.
            self.active_chat_tab = 0;
        }
        self.conversation_tabs.remove(index - 1);
        if self.active_chat_tab > index {
            self.active_chat_tab -= 1;
        }
        self.persist_chat_tools();
        cx.notify();
    }

    pub(super) fn conversation_tab_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        if self.session.is_none()
            || !cx
                .global::<crate::appearance::AppearancePreferences>()
                .options
                .chat_tabs
        {
            return None;
        }
        let current = self.current_chat_tab();
        use crate::ui::navigation::{tab, tab_label, tab_strip, tab_target};
        let focus_color = Theme::global(cx).colors.primary;
        let primary = tab_target("primary-chat-tab")
            .child(tab_label(
                Self::tab_symbol(MAIL, cx),
                tr("chat_tools.primary_tab"),
            ))
            .on_click(cx.listener(|view, _, window, cx| {
                view.switch_chat_tab(0, window, cx);
            }));
        Some(
            tab_strip("conversation-tabs", cx)
                .child(tab(
                    ("chat-tab", 0usize),
                    self.active_chat_tab == 0,
                    primary,
                    cx,
                ))
                .children(
                    self.conversation_tabs
                        .iter()
                        .enumerate()
                        .map(|(offset, entry)| {
                            let index = offset + 1;
                            let selected = self.active_chat_tab == index;
                            let shown = if selected && !entry.pinned {
                                &current
                            } else {
                                entry
                            };
                            let label = &shown.label;
                            let pinned = entry.pinned;
                            let title = label.clone();
                            let open = tab_target(("switch-chat-tab", index))
                                .tooltip(move |window, cx| crate::ui::popup::tooltip(title.clone(), window, cx))
                                .child(tab_label(self.chat_tab_icon(shown, cx), label.clone()))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.switch_chat_tab(index, window, cx);
                                }));
                            tab(("chat-tab", index), selected, open, cx)
                                .on_mouse_down(
                                    gpui::MouseButton::Middle,
                                    cx.listener(move |view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.close_chat_tab(index, window, cx);
                                    }),
                                )
                                .on_mouse_down(
                                    gpui::MouseButton::Right,
                                    cx.listener(
                                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            view.open_chat_tab_menu(
                                                offset,
                                                pinned,
                                                event.position,
                                                window,
                                                cx,
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    tab_target(("close-chat-tab", index))
                                    .size(px(22.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .focus(move |close| close.text_color(focus_color))
                                    .tooltip(|window, cx| crate::ui::popup::tooltip(tr("chat_tools.close_tab"), window, cx))
                                    .child(super::controls::ActionGlyph(CLOSE))
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.close_chat_tab(index, window, cx);
                                        },
                                    )),
                                )
                        }),
                ),
        )
    }

    fn tab_symbol(icon: &'static str, cx: &gpui::App) -> gpui::AnyElement {
        use crate::appearance::themes::{aero, bash, ConversationDesign};
        if bash::active(cx) {
            return super::controls::ActionGlyph(icon).into_any_element();
        }
        aero::icon(ConversationDesign::current(cx) == ConversationDesign::Glass, icon, px(16.))
    }

    fn chat_tab_icon(&self, tab: &ConversationTab, cx: &Context<Self>) -> gpui::AnyElement {
        if tab.pinned {
            return Self::tab_symbol(PIN, cx);
        }
        if let Some(server) = tab.server_id.as_ref() {
            if let Some(icon) = self.server_icons.get(server) {
                return gpui::img(icon.clone())
                    .size_full()
                    .rounded_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element();
            }
            return div().text_sm().child("#").into_any_element();
        }
        if let Some(dm) = self.home.find_dm(&tab.channel_id) {
            return self
                .person_avatar(
                    &tab.label,
                    dm.recipient_avatar_url.as_deref().filter(|_| !dm.is_group),
                    px(16.),
                    cx.weak_entity(),
                )
                .into_any_element();
        }
        Self::tab_symbol(if tab.channel_id.is_empty() { MAIL } else { CHAT }, cx)
    }

    fn open_chat_tab_menu(
        &mut self,
        offset: usize,
        pinned: bool,
        position: gpui::Point<gpui::Pixels>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        use super::menus::MenuKind;
        use crate::ui::menu::{Item, Menu};
        let kind = MenuKind::ChatTab(offset);
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.kind == kind && !menu.closing())
        {
            self.close_context_menu(window, cx);
            return;
        }
        let weak = cx.weak_entity();
        let popup = Menu::build(window, cx, |menu, _, _| {
            menu.item(
                Item::new(if pinned {
                    tr("chat_tools.unpin_tab")
                } else {
                    tr("chat_tools.pin_tab")
                }).symbol(crate::server_icons::PIN)
                .on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.dismiss_context_menu_now(window, cx);
                            view.remember_chat_tab();
                            if let Some(tab) = view.conversation_tabs.get_mut(offset) {
                                tab.pinned = !pinned;
                                view.persist_chat_tools();
                                cx.notify();
                            }
                        });
                    });
                }),
            )
        });
        self.show_context_menu(kind, popup, position, window, cx);
    }

    pub(super) fn channel_bookmark_button(
        &self,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let tab = self.tab_for_channel(channel)?;
        let saved = self
            .saved_channels
            .iter()
            .any(|entry| same_chat(entry, &tab));
        Some(
            icon_action(
                "bookmark-channel",
                if saved {
                    tr("chat_tools.remove_saved")
                } else {
                    tr("chat_tools.save_channel")
                },
                bookmark_icon(saved),
            )
            .size(px(24.))
            .min_w(px(24.))
            .selected(saved)
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.remove_saved_channel(&tab) {
                    view.saved_channels.insert(0, tab.clone());
                    view.saved_channels.truncate(MAX_SAVED_MESSAGES);
                }
                view.persist_chat_tools();
                cx.notify();
            })),
        )
    }

    fn remove_saved_channel(&mut self, tab: &ConversationTab) -> bool {
        let count = self.saved_channels.len();
        self.saved_channels.retain(|entry| !same_chat(entry, tab));
        self.saved_channels.len() != count
    }

    fn bookmark_source(&self, tab: &ConversationTab) -> (String, String) {
        if let Some(server_id) = tab.server_id.as_deref() {
            let channel = self
                .channel_config(&tab.channel_id, Some(server_id))
                .map_or_else(|| tab.label.clone(), |channel| channel.name.clone());
            let server = self
                .servers
                .iter()
                .find(|server| server.id == server_id)
                .map(|server| server.name.clone())
                .unwrap_or_else(|| tr("chat_tools.server_channel").into());
            (format!("# {channel}"), server)
        } else {
            let label = self
                .home
                .find_dm(&tab.channel_id)
                .map(|dm| dm.channel().name)
                .unwrap_or_else(|| tab.label.clone());
            (label, tr("common.direct_messages").into())
        }
    }

    fn bookmark_preview(
        &self,
        message: &postline_core::Message,
        surface: Surface,
        cx: &gpui::App,
    ) -> SavedMessagePreview {
        let author = super::chat::author_name(self, message, surface, cx);
        SavedMessagePreview {
            author: if author == message.author_id {
                String::new()
            } else {
                author.chars().take(80).collect()
            },
            text: bookmark_excerpt(&message.content),
            timestamp: message.ts,
            attachment: !message.media.is_empty(),
            sticker: message.sticker_id.is_some(),
            embed: !message.embeds.is_empty(),
        }
    }

    fn live_bookmark_preview(
        &self,
        saved: &SavedMessage,
        cx: &gpui::App,
    ) -> Option<SavedMessagePreview> {
        [Surface::History, Surface::VoiceChat]
            .into_iter()
            .filter(|&surface| {
                self.channel_id_on_surface(surface) == Some(saved.conversation.channel_id.as_str())
                    && self.server_id_on_surface(surface) == saved.conversation.server_id.as_deref()
            })
            .find_map(|surface| {
                self.message_on_surface(saved.id, surface)
                    .map(|message| self.bookmark_preview(message, surface, cx))
            })
    }

    pub(super) fn saved_channel_list(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .id("saved-channel-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .when(self.saved_channels.is_empty(), |list| {
                list.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("chat_tools.no_saved_channels")),
                )
            })
            .children(self.saved_channels.iter().enumerate().map(|(index, tab)| {
                let target = destination(tab);
                let remove = tab.clone();
                bookmark_row(
                    ("saved-channel-row", index),
                    Button::new(("open-saved-channel", index))
                        .child({
                            let (title, source) = self.bookmark_source(tab);
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(0.))
                                .items_start()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(source),
                                )
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.dismiss_inbox_now(window, cx);
                            view.record_title_navigation(target.clone());
                            if !view.open_title_destination(target.clone(), window, cx) {
                                view.notice = Some(tr("chat_tools.tab_unavailable").into());
                            }
                            cx.notify();
                        })),
                    icon_action(
                        ("remove-saved-channel", index),
                        tr("chat_tools.remove_saved"),
                        CLOSE,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.remove_saved_channel(&remove);
                        view.persist_chat_tools();
                        cx.notify();
                    })),
                    cx,
                )
            }))
    }

    pub(super) fn is_saved_message(&self, surface: Surface, id: u64) -> bool {
        self.conversation_on_surface(surface)
            .is_some_and(|conversation| {
                self.saved_messages
                    .iter()
                    .any(|saved| saved.id == id && same_chat(&saved.conversation, &conversation))
            })
    }

    pub(super) fn toggle_saved_message(
        &mut self,
        surface: Surface,
        id: u64,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() {
            return;
        }
        let Some(conversation) = self.conversation_on_surface(surface) else {
            return;
        };
        let Some(preview) = self
            .message_on_surface(id, surface)
            .map(|message| self.bookmark_preview(message, surface, cx))
        else {
            return;
        };
        let saved = SavedMessage {
            conversation,
            id,
            preview: Some(preview),
        };
        if !self.remove_saved_message(&saved) {
            self.saved_messages.insert(0, saved);
            self.saved_messages.truncate(MAX_SAVED_MESSAGES);
        }
        self.persist_chat_tools();
        cx.notify();
    }

    fn remove_saved_message(&mut self, target: &SavedMessage) -> bool {
        let count = self.saved_messages.len();
        self.saved_messages.retain(|saved| {
            saved.id != target.id || !same_chat(&saved.conversation, &target.conversation)
        });
        self.saved_messages.len() != count
    }

    fn persist_chat_tools(&self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if let Err(error) =
            crate::navigation::save(&self.api, &session.user.id, self.navigation_snapshot())
        {
            eprintln!("Postline: cannot persist chat tools: {error:#}");
        }
    }

    pub(super) fn saved_message_list(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .id("saved-message-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .when(self.saved_messages.is_empty(), |list| {
                list.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("chat_tools.no_saved_messages")),
                )
            })
            .children(self.saved_messages.iter().map(|saved| {
                let (channel, source) = self.bookmark_source(&saved.conversation);
                let live = self.live_bookmark_preview(saved, cx);
                let preview = live.as_ref().or(saved.preview.as_ref());
                let author = preview.and_then(|preview| {
                    (!preview.author.is_empty()).then_some(preview.author.clone())
                });
                let timestamp = preview
                    .and_then(|preview| preview.timestamp)
                    .and_then(|ts| i64::try_from(ts).ok())
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|ts| {
                        crate::locale::date(
                            &ts.with_timezone(&chrono::Local),
                            crate::locale::DateStyle::ShortDateTime,
                        )
                    });
                let body = preview
                    .map(|preview| {
                        if !preview.text.is_empty() {
                            preview.text.clone()
                        } else if preview.sticker {
                            tr("chat_tools.sticker_preview").into()
                        } else if preview.attachment {
                            tr("chat_tools.attachment_preview").into()
                        } else if preview.embed {
                            tr("chat_tools.embed_preview").into()
                        } else {
                            tr("chat_tools.no_message_preview").into()
                        }
                    })
                    .unwrap_or_else(|| tr("chat_tools.no_message_preview").into());
                let target = MessageTarget::from_saved(saved);
                let remove = saved.clone();
                let key =
                    SharedString::from(format!("{}-{}", saved.conversation.channel_id, saved.id));
                bookmark_row(
                    SharedString::from(format!("saved-message-row-{key}")),
                    Button::new(SharedString::from(format!("open-saved-message-{key}")))
                        .tooltip(tr("chat_tools.open_message"))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .min_w(px(0.))
                                .w_full()
                                .items_start()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(format!("{source} · {channel}")),
                                )
                                .child(div().w_full().line_clamp(2).text_sm().child(body))
                                .when(author.is_some() || timestamp.is_some(), |card| {
                                    let details = author
                                        .into_iter()
                                        .chain(timestamp)
                                        .collect::<Vec<_>>()
                                        .join(" · ");
                                    card.child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(details),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.open_message_target(target.clone(), window, cx)
                        })),
                    icon_action(
                        SharedString::from(format!("remove-saved-message-{key}")),
                        tr("chat_tools.remove_saved"),
                        CLOSE,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.remove_saved_message(&remove) {
                            view.persist_chat_tools();
                            cx.notify();
                        }
                    })),
                    cx,
                )
            }))
    }
}

fn bookmark_row(
    id: impl Into<gpui::ElementId>,
    open: Button,
    remove: Button,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let theme = Theme::global(cx);
    crate::ui::navigation::action_group(id, cx)
        .flex_shrink_0()
        .gap_1()
        .pr_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.background)
        .child(
            open.grouped()
                .flex_1()
                .min_w(px(0.))
                .justify_start()
                .h_auto()
                .min_h(px(48.))
                .py_2(),
        )
        .child(remove.grouped().size(px(28.)).min_w(px(28.)))
}

fn same_chat(a: &ConversationTab, b: &ConversationTab) -> bool {
    a.channel_id == b.channel_id && a.server_id == b.server_id
}

fn destination(tab: &ConversationTab) -> Destination {
    match &tab.server_id {
        Some(id) => Destination::Server {
            id: id.clone(),
            channel: (!tab.channel_id.is_empty()).then(|| tab.channel_id.clone()),
        },
        None if tab.channel_id.is_empty() => Destination::Home,
        None => Destination::Dm(tab.channel_id.clone()),
    }
}

fn bookmark_excerpt(content: &str) -> String {
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let mut excerpt: String = chars.by_ref().take(239).collect();
    if let Some(last) = chars.next() {
        excerpt.push(if chars.next().is_some() { '…' } else { last });
    }
    excerpt
}

#[cfg(test)]
mod tests {
    use super::bookmark_excerpt;

    #[test]
    fn bookmark_excerpt_fits_multibyte_text_and_collapses_whitespace() {
        assert_eq!(bookmark_excerpt("  Первая\n\nстрока  "), "Первая строка");
        let text = "🦊".repeat(240);
        assert_eq!(bookmark_excerpt(&text), text);
        let clipped = bookmark_excerpt(&(text + "…"));
        assert_eq!(clipped.chars().count(), 240);
        assert!(clipped.ends_with('…'));
    }
}
