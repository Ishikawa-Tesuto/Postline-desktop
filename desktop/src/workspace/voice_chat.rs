//! A movable view of the same account-scoped history used by the main chat.
use std::collections::HashMap;

use gpui::{div, list, px, prelude::*, Context, Focusable, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, Window};
use gpui_component::{input::{InputEvent, InputState}, Theme};
use postline_core::{Channel, Delta, GatewayEvent, Message, Timeline, TimelineChange};

use crate::{appearance::themes, background::ChannelView, locale::tr, server_icons};
use super::{bookmark_message_index, chat, drafts, media_player::Surface, render, HistoryScrollBookmark, Workspace};

const WIDTH: f32 = 390.0;
const MARGIN: f32 = 12.0;

pub(super) struct VoiceChat {
    pub open: bool,
    pub dragging: Option<Drag>,
    pub(super) channel_id: Option<String>,
    pub(super) server_id: Option<String>,
    room: Option<Channel>,
    pub(super) messages: Timeline,
    pub(super) input: gpui::Entity<InputState>,
    loading: bool,
    pub(super) live: bool,
    pub(super) error: Option<String>,
    generation: u64,
    list: ListState,
    positions: HashMap<String, HistoryScrollBookmark>,
    position: Option<(f32, f32)>,
}

pub(super) struct Drag {
    pointer: (f32, f32),
    origin: (f32, f32),
}

impl VoiceChat {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx)
            .placeholder(tr("common.write_a_message"))
            .auto_grow(1, 5));
        cx.subscribe(&input, |view, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) || !view.voice_chat.open { return; }
            let Some(id) = view.voice_chat.channel_id.as_ref() else { return; };
            let text = input.read(cx).value().to_string();
            let draft = view.drafts.entry(id.clone()).or_default();
            if draft.text != text {
                draft.text = text;
                view.schedule_draft_save(cx);
                cx.notify();
            }
        }).detach();
        Self {
            open: false,
            dragging: None,
            channel_id: None,
            server_id: None,
            room: None,
            messages: Timeline::default(),
            input,
            loading: false,
            live: false,
            error: None,
            generation: 0,
            list: ListState::new(0, ListAlignment::Bottom, px(240.0)),
            positions: HashMap::new(),
            position: None,
        }
    }

    fn position(&self, window: &Window) -> (f32, f32) {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let max_x = (width - WIDTH.min((width - 2.0 * MARGIN).max(0.0)) - MARGIN).max(MARGIN);
        let overlay_height = (height - 210.0).clamp(160.0, 520.0);
        let max_y = (height - overlay_height - MARGIN).max(MARGIN);
        let (x, y) = self.position.unwrap_or((max_x, 195.0));
        (x.clamp(MARGIN, max_x), y.clamp(MARGIN, max_y))
    }

    pub(super) fn message(&self, id: u64) -> Option<&Message> {
        if !self.open { return None; }
        let messages = self.messages.items();
        let index = messages.binary_search_by_key(&id, |message| message.id).ok()?;
        messages.get(index)
    }

    fn remember_scroll(&mut self) {
        let Some(id) = &self.channel_id else { return; };
        let offset = self.list.logical_scroll_top();
        let bookmark = match self.messages.items().get(offset.item_ix) {
            Some(message) => HistoryScrollBookmark::Message {
                id: message.id,
                offset_in_item: offset.offset_in_item,
            },
            None => HistoryScrollBookmark::Bottom,
        };
        self.positions.insert(id.clone(), bookmark);
    }

    fn replace_history(&mut self, history: Vec<Message>) {
        self.messages.replace(history);
        let messages = self.messages.items();
        self.list.reset(messages.len());
        let Some(channel) = &self.channel_id else { return; };
        if let Some(HistoryScrollBookmark::Message { id, offset_in_item }) = self.positions.remove(channel) {
            if let Some(index) = bookmark_message_index(messages.len(), id, |index| messages[index].id) {
                self.list.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: if messages[index].id == id { offset_in_item } else { px(0.0) },
                });
            }
        }
    }

    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.open = false;
        self.dragging = None;
        self.channel_id = None;
        self.server_id = None;
        self.room = None;
        self.replace_history(Vec::new());
        self.loading = false;
        self.live = false;
        self.error = None;
    }
}

impl Workspace {
    /// Invoked by the room chat header and the compact call widget.
    pub(super) fn toggle_floating_voice_chat(&mut self, room: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_chat.open && self.voice_chat.channel_id.as_deref() == room.linked_text_channel_id.as_deref() {
            self.close_floating_voice_chat(cx);
        } else {
            self.open_floating_voice_chat(room, window, cx);
        }
    }

    fn open_floating_voice_chat(&mut self, room: Channel, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = room.linked_text_channel_id.as_ref().filter(|id| !id.is_empty()).cloned() else { return; };
        if self.session.is_none() { return; }
        self.close_floating_voice_chat(cx);
        let draft = self.drafts.get(&id).map(|draft| draft.text.clone()).unwrap_or_default();
        self.voice_chat.input.update(cx, |input, cx| input.set_value(draft, window, cx));
        self.voice_chat.open = true;
        self.voice_chat.channel_id = Some(id.clone());
        self.voice_chat.server_id = room.server_id.clone().or_else(|| self.server.as_ref().map(|server| server.id.clone()));
        self.voice_chat.room = Some(room);
        self.voice_chat.loading = true;
        self.start_floating_voice_chat_watcher(id, window, cx);
        cx.notify();
    }

    /// Reattach the window without restarting the account's channel stream.
    pub(super) fn resume_floating_voice_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.voice_chat.channel_id.clone() else { return; };
        self.start_floating_voice_chat_watcher(id, window, cx);
    }

    fn start_floating_voice_chat_watcher(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        self.voice_chat.generation = self.voice_chat.generation.wrapping_add(1);
        let generation = self.voice_chat.generation;
        let account_revision = self.account_revision;
        let mut receiver = self.background.attach_channel(
            self.api.clone(), session, id, self.voice_chat.server_id.clone(), ChannelView::VoiceChat,
        );
        // The hot history is already queued when attach_channel returns.
        // Paint it on the first frame instead of showing a loading placeholder.
        while let Ok(event) = receiver.try_recv() {
            if !self.apply_voice_chat_event(event, window, cx) { return; }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                let result = this.update_in(cx, |view, window, cx| {
                    if view.account_revision != account_revision || view.voice_chat.generation != generation { return false; }
                    let keep_open = view.apply_voice_chat_event(event, window, cx);
                    cx.notify();
                    keep_open
                });
                if !matches!(result, Ok(true)) { break; }
            }
        }).detach();
    }

    fn apply_voice_chat_event(&mut self, event: GatewayEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let done = matches!(&event, GatewayEvent::SessionEnded | GatewayEvent::ChannelUnavailable | GatewayEvent::Stopped(_));
        match event {
            GatewayEvent::Snapshot(history) => {
                self.reconcile_outbox_history(&history.items, cx);
                if !self.voice_chat.messages.items().is_empty() {
                    self.voice_chat.remember_scroll();
                }
                self.voice_chat.replace_history(history.items);
                self.voice_chat.loading = false;
                self.voice_chat.live = true;
                self.voice_chat.error = None;
            }
            GatewayEvent::Delta(delta) => {
                if matches!(&delta, Delta::Delete(_)) {
                    self.close_media_for_message(delta.id(), cx);
                }
                if let Delta::Create(message) = &delta {
                    self.reconcile_outbox_message(message, cx);
                }
                let chat = &mut self.voice_chat;
                match chat.messages.apply(delta) {
                    Some(TimelineChange::Insert(index)) => chat.list.splice(index..index, 1),
                    Some(TimelineChange::Update(index)) => chat.list.splice(index..index + 1, 1),
                    Some(TimelineChange::Remove(index)) => chat.list.splice(index..index + 1, 0),
                    None => {}
                }
            }
            GatewayEvent::Retrying(error) | GatewayEvent::Stopped(error) => {
                self.voice_chat.loading = false;
                self.voice_chat.live = false;
                self.voice_chat.error = Some(error);
            }
            GatewayEvent::ChannelUnavailable => {
                self.close_media_on(super::media_player::Surface::VoiceChat, cx);
                self.voice_chat.replace_history(Vec::new());
                self.voice_chat.error = Some(tr("channels.channel_is_no_longer_available").to_string());
                self.voice_chat.loading = false;
                self.voice_chat.live = false;
            }
            GatewayEvent::SessionEnded => {
                self.invalidate_session(window, cx);
                return false;
            }
        }
        !done
    }

    pub(super) fn close_floating_voice_chat(&mut self, cx: &mut Context<Self>) {
        self.close_media_on(super::media_player::Surface::VoiceChat, cx);
        if let Some(id) = &self.voice_chat.channel_id {
            self.background.detach_channel(id, ChannelView::VoiceChat);
            if !self.voice_chat.messages.items().is_empty() {
                self.voice_chat.remember_scroll();
            }
        }
        self.voice_chat.clear();
        cx.notify();
    }

    pub(super) fn reset_floating_voice_chat(&mut self, cx: &mut Context<Self>) {
        self.close_floating_voice_chat(cx);
        self.voice_chat.positions.clear();
    }

    pub(super) fn send_floating_voice_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.voice_chat.live { return; }
        let Some(session) = self.session.clone() else { return; };
        let Some(channel_id) = self.voice_chat.channel_id.clone() else { return; };
        let content = self.voice_chat.input.read(cx).value().to_string();
        if self.attachment_pending(&channel_id) || content.chars().count() > super::MESSAGE_LIMIT { return; }
        let draft = self.drafts.get(&channel_id);
        let media = draft.map(|draft| draft.media.clone()).unwrap_or_default();
        let embeds = self.embed_drafts.get(&channel_id).cloned().unwrap_or_default();
        if content.trim().is_empty() && media.is_empty() && embeds.is_empty() { return; }
        let outgoing = drafts::Outgoing {
            nonce: drafts::next_nonce(),
            content,
            embeds,
            media,
            reply_to: draft.and_then(|draft| draft.reply_to),
            sending: true,
            error: None,
        };
        self.outbox.entry(channel_id.clone()).or_default().push(outgoing.clone());
        self.clear_attachment_preview(&channel_id);
        self.embed_drafts.remove(&channel_id);
        self.voice_chat.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.drafts.remove(&channel_id);
        self.start_outgoing_request(session, channel_id, outgoing, cx);
    }

    pub(super) fn start_voice_reply(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.voice_chat.live || self.voice_chat.message(id).is_none() { return; }
        let Some(channel) = self.voice_chat.channel_id.clone() else { return; };
        self.set_reply_for(channel, Some(id), cx);
        self.voice_chat.input.focus_handle(cx).focus(window);
    }

    pub(super) fn scroll_voice_chat_to(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Ok(index) = self.voice_chat.messages.items().binary_search_by_key(&id, |message| message.id) {
            self.voice_chat.list.scroll_to_reveal_item(index);
            cx.notify();
        }
    }

    fn start_voice_chat_drag(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let pointer = (f32::from(event.position.x), f32::from(event.position.y));
        let origin = self.voice_chat.position(window);
        self.voice_chat.dragging = Some(Drag { pointer, origin });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn move_voice_chat_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.voice_chat.dragging else { return; };
        let x = drag.origin.0 + f32::from(event.position.x) - drag.pointer.0;
        let y = drag.origin.1 + f32::from(event.position.y) - drag.pointer.1;
        self.voice_chat.position = Some((x, y));
        let clamped = self.voice_chat.position(window);
        self.voice_chat.position = Some(clamped);
        cx.notify();
    }

    pub(super) fn voice_chat_drag_capture(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().id("voice-chat-drag-capture").absolute().inset_0().occlude().cursor_grab()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    view.move_voice_chat_drag(event, window, cx);
                } else {
                    view.voice_chat.dragging = None;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.voice_chat.dragging = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.voice_chat.dragging = None;
                cx.notify();
            }))
    }

    pub(super) fn floating_voice_chat(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let (x, y) = self.voice_chat.position(window);
        let width = (f32::from(window.viewport_size().width) - 2.0 * MARGIN).max(140.0).min(WIDTH);
        let height = (f32::from(window.viewport_size().height) - 210.0).clamp(160.0, 520.0);
        let view = cx.weak_entity();
        let timeline = list(self.voice_chat.list.clone(), move |index, _, cx| {
            view.upgrade().and_then(|handle| {
                let workspace = handle.read(cx);
                let message = workspace.voice_chat.messages.items().get(index)?;
                Some(chat::message_row(&handle, message, index, Surface::VoiceChat, cx))
            }).unwrap_or_else(|| div().into_any_element())
        }).flex_1().w_full();
        div()
            .id("floating-voice-room-chat")
            .absolute()
            .top(px(y)).left(px(x))
            .w(px(width)).h(px(height))
            .flex().flex_col().min_h(px(0.0))
            .rounded(theme.radius_lg)
            .bg(themes::surface(themes::Surface::Canvas, cx))
            .overflow_hidden()
            .border_1().border_color(colors.border)
            .shadow_lg().occlude()
            .child(div().id("voice-chat-grip").flex().items_center().justify_between()
                .h(px(44.0)).flex_shrink_0().gap_2().px_3()
                .border_b_1().border_color(colors.border)
                .child(div().flex_1().min_w(px(0.0)).h_full().flex().items_center().cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(|view, event, window, cx| {
                        view.start_voice_chat_drag(event, window, cx);
                    }))
                    .when_some(self.voice_chat.room.as_ref(), |title, room| {
                        title.child(render::channel_title(room).font_weight(gpui::FontWeight::BOLD))
                    }))
                .child(render::icon_button("close-floating-voice-chat", tr("common.close"), server_icons::CLOSE)
                    .on_click(cx.listener(|view, _, _, cx| view.close_floating_voice_chat(cx)))))
            .child(div().id("floating-voice-history").flex_1().min_h(px(0.0)).flex().flex_col()
                .when(self.voice_chat.loading, |list| list.child(div().p_4().text_sm().text_color(colors.muted_foreground)
                    .child(tr("messages.loading_history"))))
                .when(self.voice_chat.live && self.voice_chat.messages.items().is_empty(), |list| list.child(div().p_4().text_sm()
                    .text_color(colors.muted_foreground).child(tr("messages.no_messages_yet"))))
                .child(timeline))
            .when_some(self.voice_chat.error.as_ref(), |panel, error| {
                panel.child(render::notice(error.clone(), colors.danger))
            })
            .when_some(self.voice_chat.channel_id.as_deref(), |panel, id| {
                panel.child(self.outgoing_panel(id, self.voice_chat.live, cx))
                    .child(self.composer(Surface::VoiceChat, id, cx))
            })
    }
}
