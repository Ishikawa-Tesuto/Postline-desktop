//! A movable view of the same account-scoped history used by the main chat.
use std::collections::HashMap;

use gpui::{
    div, prelude::*, px, Context, FocusHandle, Focusable,
    MouseButton, MouseDownEvent, MouseMoveEvent, Window,
};
use gpui_component::{input::{InputEvent, InputState}, Theme};
use postline_core::{Channel, Delta, GatewayEvent, History, Message};

use crate::{
    appearance::{
        layout::{floating::{Edge, FloatingArea, FloatingBounds, ResizeEdges}, MARGIN},
        themes,
    },
    background::ChannelView,
    locale::tr,
    server_icons,
};
use super::{
    bookmark_message_index, history::{ChatHistory, HistoryView},
    media_player::Surface, render, HistoryScrollBookmark, Workspace,
};

const DEFAULT_WIDTH: f32 = 390.0;
const MIN_SIZE: (f32, f32) = (300.0, 240.0);
const HEADER_HEIGHT: f32 = 44.0;
const EDGE_HANDLE: f32 = 6.0;
const CORNER_HANDLE: f32 = 14.0;
const RESIZE_HANDLES: [ResizeEdges; 8] = [
    ResizeEdges { horizontal: Some(Edge::Start), vertical: None },
    ResizeEdges { horizontal: Some(Edge::End), vertical: None },
    ResizeEdges { horizontal: None, vertical: Some(Edge::Start) },
    ResizeEdges { horizontal: None, vertical: Some(Edge::End) },
    ResizeEdges { horizontal: Some(Edge::Start), vertical: Some(Edge::Start) },
    ResizeEdges { horizontal: Some(Edge::End), vertical: Some(Edge::Start) },
    ResizeEdges { horizontal: Some(Edge::Start), vertical: Some(Edge::End) },
    ResizeEdges { horizontal: Some(Edge::End), vertical: Some(Edge::End) },
];

pub(super) struct VoiceChat {
    pub open: bool,
    pub dragging: Option<Drag>,
    pub(super) channel_id: Option<String>,
    pub(super) server_id: Option<String>,
    room: Option<Channel>,
    pub(super) history: ChatHistory,
    pub(super) history_focus: FocusHandle,
    pub(super) input: gpui::Entity<InputState>,
    pub(super) live: bool,
    pub(super) error: Option<String>,
    generation: u64,
    jump_after_snapshot: Option<u64>,
    positions: HashMap<String, HistoryScrollBookmark>,
}

pub(super) struct Drag {
    pointer: (f32, f32),
    start: FloatingBounds,
    preferred: FloatingBounds,
    preview: FloatingBounds,
    resize: Option<ResizeEdges>,
}

impl VoiceChat {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx)
            .placeholder(tr("common.write_a_message"))
            .multi_line(true));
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
        let history = ChatHistory::new(px(240.0));
        history.watch_manual_scroll(HistoryView::VoiceChat, cx);
        Self {
            open: false,
            dragging: None,
            channel_id: None,
            server_id: None,
            room: None,
            history,
            history_focus: cx.focus_handle(),
            input,
            live: false,
            error: None,
            generation: 0,
            jump_after_snapshot: None,
            positions: HashMap::new(),
        }
    }

    pub(super) fn message(&self, id: u64) -> Option<&Message> {
        if !self.open { return None; }
        let messages = self.history.timeline.items();
        let index = messages.binary_search_by_key(&id, |message| message.id).ok()?;
        messages.get(index)
    }

    fn remember_scroll(&mut self) {
        let Some(id) = &self.channel_id else { return; };
        let offset = self.history.bookmark_offset();
        let bookmark = match self.history.timeline.items().get(offset.item_ix) {
            Some(message) => HistoryScrollBookmark::Message {
                id: message.id,
                offset_in_item: offset.offset_in_item,
            },
            None => HistoryScrollBookmark::Bottom,
        };
        self.positions.insert(id.clone(), bookmark);
    }

    fn replace_history(&mut self, history: History) -> bool {
        self.history.reset(history);
        let messages = self.history.timeline.items();
        let Some(channel) = &self.channel_id else { return false; };
        match self.positions.remove(channel) {
            Some(HistoryScrollBookmark::Message { id, offset_in_item }) => {
                let Some(index) = bookmark_message_index(messages.len(), id, |index| messages[index].id)
                else { return false; };
                self.history.at_bottom = false;
                self.history.scroll_to_message(index,
                    if messages[index].id == id { offset_in_item } else { px(0.0) });
                true
            }
            Some(HistoryScrollBookmark::Bottom) | None => false,
        }
    }

    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.open = false;
        self.dragging = None;
        self.channel_id = None;
        self.server_id = None;
        self.room = None;
        self.jump_after_snapshot = None;
        self.history.clear();
        self.live = false;
        self.error = None;
    }
}

impl Workspace {
    pub(super) fn voice_chat_open_for(&self, room: &Channel) -> bool {
        self.voice_chat.open && room.linked_text_channel_id.as_deref()
            .is_some_and(|id| !id.is_empty() && self.voice_chat.channel_id.as_deref() == Some(id))
    }

    pub(super) fn voice_chat_action(&self, room: &Channel) -> &'static str {
        if self.voice_chat_open_for(room) { tr("voice.close_chat") } else { tr("channels.open_voice_chat") }
    }

    pub(super) fn toggle_floating_voice_chat(&mut self, room: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_chat_open_for(&room) {
            self.close_floating_voice_chat(cx);
        } else {
            self.open_floating_voice_chat(room, None, window, cx);
        }
    }

    pub(super) fn jump_to_voice_chat_message(
        &mut self,
        room: Option<Channel>,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(room) = room {
            if !self.voice_chat.open
                || self.voice_chat.channel_id.as_deref() != room.linked_text_channel_id.as_deref()
                || self.voice_chat.server_id != room.server_id
            {
                self.open_floating_voice_chat(room, Some(id), window, cx);
                return;
            }
        }
        if self.voice_chat.live {
            self.jump_in_history(HistoryView::VoiceChat, id, cx);
        } else if self.voice_chat.open {
            self.voice_chat.jump_after_snapshot = Some(id);
        }
    }

    fn open_floating_voice_chat(
        &mut self,
        room: Channel,
        jump_after_snapshot: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = room.linked_text_channel_id.as_ref().filter(|id| !id.is_empty()).cloned() else { return; };
        if self.session.is_none() { return; }
        self.close_floating_voice_chat(cx);
        let draft = self.drafts.get(&id).map(|draft| draft.text.clone()).unwrap_or_default();
        self.voice_chat.input.update(cx, |input, cx| input.set_value(draft, window, cx));
        self.voice_chat.open = true;
        self.voice_chat.channel_id = Some(id.clone());
        self.voice_chat.server_id = room.server_id.clone().or_else(|| {
            self.server.as_ref()
                .filter(|_| self.channels.iter().any(|channel| channel.id == room.id))
                .map(|server| server.id.clone())
        });
        self.voice_chat.room = Some(room);
        self.voice_chat.jump_after_snapshot = jump_after_snapshot;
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
        let (cached, mut receiver) = self.background.attach_channel(
            self.api.clone(), session, id, self.voice_chat.server_id.clone(), ChannelView::VoiceChat, None,
        );
        if let Some(history) = cached {
            if !self.apply_voice_chat_event(GatewayEvent::Snapshot(history), window, cx) { return; }
        }
        // Subsequent events use the same ordered receiver as the main chat.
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
                if let Some(channel) = &self.voice_chat.channel_id {
                    self.reactions.invalidate_channel(channel);
                }
                let jump = self.voice_chat.jump_after_snapshot.take()
                    .or_else(|| self.voice_chat.history.pending_jump_target());
                self.reconcile_outbox_history(&history.items, cx);
                if !self.voice_chat.history.timeline.items().is_empty() {
                    self.voice_chat.remember_scroll();
                }
                let restored = self.voice_chat.replace_history(history);
                self.voice_chat.live = true;
                self.voice_chat.error = None;
                if let Some(id) = jump {
                    self.jump_in_history(HistoryView::VoiceChat, id, cx);
                } else if !restored {
                    self.jump_to_unread_on_open(HistoryView::VoiceChat, cx);
                }
            }
            GatewayEvent::Delta(delta) => {
                if let Delta::Delete(message) = &delta {
                    self.reactions.remove(message.id);
                    self.close_media_for_message(message.id, cx);
                    self.mark_edit_deleted(&message.channel_id, message.id);
                }
                if let Delta::Create(message) = &delta {
                    self.reconcile_outbox_message(message, cx);
                }
                self.voice_chat.history.apply_delta(delta);
            }
            GatewayEvent::ReactionChanged(change) => self.receive_reaction_change(change, cx),
            GatewayEvent::Retrying(error) | GatewayEvent::Stopped(error) => {
                self.voice_chat.live = false;
                self.voice_chat.error = Some(error);
                self.voice_chat.jump_after_snapshot = if done {
                    None
                } else {
                    self.voice_chat.jump_after_snapshot.or_else(|| self.voice_chat.history.pending_jump_target())
                };
                self.voice_chat.history.cancel_request();
            }
            GatewayEvent::ChannelUnavailable => {
                self.media_scheduler.clear(super::media_player::Surface::VoiceChat);
                self.close_media_on(super::media_player::Surface::VoiceChat, cx);
                self.voice_chat.history.clear();
                self.voice_chat.jump_after_snapshot = None;
                self.voice_chat.error = Some(tr("channels.channel_is_no_longer_available").to_string());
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
        self.media_scheduler.clear(super::media_player::Surface::VoiceChat);
        self.close_media_on(super::media_player::Surface::VoiceChat, cx);
        if let Some(id) = &self.voice_chat.channel_id {
            self.background.detach_channel(id, ChannelView::VoiceChat);
            if !self.voice_chat.history.timeline.items().is_empty() {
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

    pub(super) fn start_voice_reply(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.voice_chat.live || self.editing_on(Surface::VoiceChat).is_some() || self.voice_chat.message(id).is_none() { return; }
        let Some(channel) = self.voice_chat.channel_id.clone() else { return; };
        self.set_reply_for(channel, Some(id), cx);
        self.voice_chat.input.focus_handle(cx).focus(window);
    }

    fn voice_chat_area(window: &Window) -> FloatingArea {
        let view = window.viewport_size();
        FloatingArea::new((view.width.into(), view.height.into()), MIN_SIZE, HEADER_HEIGHT)
    }

    fn preferred_voice_chat_bounds(&self, window: &Window) -> FloatingBounds {
        self.layout_editor.voice_chat_bounds().unwrap_or_else(|| {
            let viewport = window.viewport_size();
            let width = f32::from(viewport.width);
            let height = f32::from(viewport.height);
            let panel_height = (height - 210.0).clamp(MIN_SIZE.1, 520.0);
            FloatingBounds {
                x: width - DEFAULT_WIDTH - MARGIN,
                y: 195.0_f32.min(height - panel_height - MARGIN),
                width: DEFAULT_WIDTH,
                height: panel_height,
            }
        })
    }

    fn start_voice_chat_drag(
        &mut self,
        event: &MouseDownEvent,
        resize: Option<ResizeEdges>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preferred = self.preferred_voice_chat_bounds(window);
        let start = Self::voice_chat_area(window).fit(preferred);
        self.voice_chat.dragging = Some(Drag {
            pointer: (event.position.x.into(), event.position.y.into()),
            start,
            preferred,
            preview: start,
            resize,
        });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn move_voice_chat_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.voice_chat.dragging else { return; };
        let delta = (
            f32::from(event.position.x) - drag.pointer.0,
            f32::from(event.position.y) - drag.pointer.1,
        );
        let area = Self::voice_chat_area(window);
        let bounds = match drag.resize {
            Some(edges) => area.resize(drag.start, delta, edges),
            None => area.fit(FloatingBounds {
                x: drag.start.x + delta.0,
                y: drag.start.y + delta.1,
                ..drag.start
            }),
        };
        if drag.preview != bounds {
            drag.preview = bounds;
            cx.notify();
        }
    }

    fn finish_voice_chat_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.voice_chat.dragging.take() else { return; };
        if drag.preview != drag.start {
            // A small native window may temporarily clamp dimensions. Moving the
            // panel or resizing only one axis must preserve the other preference.
            let mut bounds = drag.preferred;
            if drag.preview.x != drag.start.x { bounds.x = drag.preview.x; }
            if drag.preview.y != drag.start.y { bounds.y = drag.preview.y; }
            if drag.preview.width != drag.start.width { bounds.width = drag.preview.width; }
            if drag.preview.height != drag.start.height { bounds.height = drag.preview.height; }
            if let Err(error) = self.layout_editor.save_voice_chat_bounds(bounds) {
                eprintln!("Postline: cannot save floating chat layout: {error}");
            }
        }
        cx.notify();
    }

    pub(super) fn voice_chat_drag_capture(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let resize = self.voice_chat.dragging.as_ref().and_then(|drag| drag.resize);
        with_drag_cursor(div().id("voice-chat-drag-capture").absolute().inset_0().occlude(), resize)
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    view.move_voice_chat_drag(event, window, cx);
                } else {
                    view.finish_voice_chat_drag(cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.finish_voice_chat_drag(cx);
                cx.stop_propagation();
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.finish_voice_chat_drag(cx);
            }))
    }

    fn voice_chat_resize_handle(
        index: usize,
        edges: ResizeEdges,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let grip_radius = theme.radius;
        let corner = edges.horizontal.is_some() && edges.vertical.is_some();
        let size = px(if corner { CORNER_HANDLE } else { EDGE_HANDLE });
        let handle = div().id(("voice-chat-resize", index)).absolute();
        let handle = match edges.horizontal {
            Some(Edge::Start) => handle.left_0().w(size),
            Some(Edge::End) => handle.right_0().w(size),
            None => handle.left(px(CORNER_HANDLE)).right(px(CORNER_HANDLE)),
        };
        let handle = match edges.vertical {
            Some(Edge::Start) => handle.top_0().h(size),
            Some(Edge::End) => handle.bottom_0().h(size),
            None => handle.top(px(CORNER_HANDLE)).bottom(px(CORNER_HANDLE)),
        };
        with_drag_cursor(handle, Some(edges))
            // Place the visible grip along the straight part of the frame.
            .when(matches!((edges.horizontal, edges.vertical), (None, Some(Edge::End))), |handle| {
                handle
                    .group("voice-chat-resize-edge")
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(24.0))
                            .h(px(2.0))
                            .rounded(grip_radius)
                            .bg(colors.muted_foreground.opacity(0.6))
                            .group_hover("voice-chat-resize-edge", |grip| grip.bg(colors.ring)),
                    )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(move |view, event, window, cx| {
                view.start_voice_chat_drag(event, Some(edges), window, cx);
            }))
    }

    pub(super) fn voice_chat_bounds(&self, window: &Window) -> FloatingBounds {
        let preferred = self.voice_chat.dragging.as_ref().map(|drag| drag.preview)
            .unwrap_or_else(|| self.preferred_voice_chat_bounds(window));
        Self::voice_chat_area(window).fit(preferred)
    }

    pub(super) fn floating_voice_chat(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let FloatingBounds { x, y, width, height } = self.voice_chat_bounds(window);
        div()
            .id("floating-voice-room-chat")
            .absolute()
            .top(px(y)).left(px(x))
            .w(px(width)).h(px(height))
            .flex().flex_col().min_h(px(0.0))
            .rounded(themes::FrameTarget::VoiceChat.current(cx))
            .bg(themes::surface(themes::Surface::Canvas, cx))
            .overflow_hidden()
            .border_1().border_color(colors.border)
            .shadow_lg().occlude()
            .when_some(self.voice_chat.channel_id.clone(), |panel, channel| {
                panel.on_drop(cx.listener(move |view, paths: &gpui::ExternalPaths, _, cx| {
                    view.drop_attachment_paths(Surface::VoiceChat, channel.clone(), paths, cx);
                }))
            })
            .child(div().id("voice-chat-grip").flex().items_center().justify_between()
                .h(px(HEADER_HEIGHT)).flex_shrink_0().gap_2().px_3()
                .border_b_1().border_color(colors.border)
                .child(div().flex_1().min_w(px(0.0)).h_full().overflow_hidden().flex().items_center().cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(|view, event, window, cx| {
                        view.start_voice_chat_drag(event, None, window, cx);
                    }))
                    .when_some(self.voice_chat.room.as_ref(), |title, room| {
                        title.child(render::channel_title(room, cx).font_weight(gpui::FontWeight::BOLD))
                    }))
                .children(self.older_history_button(HistoryView::VoiceChat, self.voice_chat.live, cx))
                .child(render::icon_button("close-floating-voice-chat", tr("voice.close_chat"), server_icons::CLOSE)
                    .on_click(cx.listener(|view, _, _, cx| view.close_floating_voice_chat(cx)))))
            .child(div().id("floating-voice-history").relative().flex_1().min_h(px(0.0)).flex().flex_col()
                .when(self.voice_chat.live && self.voice_chat.history.timeline.items().is_empty()
                    && !self.voice_chat.history.has_older() && !self.voice_chat.history.browsing_history()
                    && self.history_outgoing(HistoryView::VoiceChat, cx).is_empty(), |list| list.child(div().p_4().text_sm()
                    .text_color(colors.muted_foreground).child(tr("messages.no_messages_yet"))))
                .child(self.history_list(HistoryView::VoiceChat, cx))
                .when(self.voice_chat.history.browsing_history(), |area| {
                    area.child(self.latest_history_button(HistoryView::VoiceChat, cx))
                }))
            .when_some(self.voice_chat.error.as_ref(), |panel, error| {
                panel.child(render::notice(error.clone(), colors.danger))
            })
            .when_some(self.voice_chat.channel_id.as_deref(), |panel, id| {
                panel.child(self.outgoing_panel(id, HistoryView::VoiceChat, self.voice_chat.live, cx))
                    .child(self.composer(Surface::VoiceChat, id, width, height, cx))
            })
            .children(RESIZE_HANDLES.into_iter().enumerate().map(|(index, edges)| {
                Self::voice_chat_resize_handle(index, edges, cx)
            }))
    }
}

fn with_drag_cursor<T: Styled>(style: T, resize: Option<ResizeEdges>) -> T {
    let Some(edges) = resize else { return style.cursor_grab(); };
    match (edges.horizontal, edges.vertical) {
        (Some(Edge::Start), Some(Edge::Start)) | (Some(Edge::End), Some(Edge::End)) => {
            style.cursor_nwse_resize()
        }
        (Some(_), Some(_)) => style.cursor_nesw_resize(),
        (Some(_), None) => style.cursor_col_resize(),
        (None, Some(_)) => style.cursor_row_resize(),
        (None, None) => style,
    }
}
