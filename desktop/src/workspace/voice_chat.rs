//! Voice-room text chat in a separate, movable overlay. It subscribes to its
//! own text channel instead of borrowing the workspace's active Timeline.
//! This allows messages to remain visible while navigating channels or DMs.
use gpui::{div, px, prelude::*, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Window};
use gpui_component::{input::{Input, InputState}, button::ButtonVariants, scroll::ScrollableElement, Disableable, Theme};
use postline_core::{watch_channel, Channel, Delta, GatewayEvent, Timeline};
use tokio::{sync::mpsc, task::AbortHandle};

use crate::{locale::tr, ui::controls::Button};
use super::{drafts, Workspace};

const WIDTH: f32 = 390.0;
const MARGIN: f32 = 12.0;

pub(super) struct VoiceChat {
    pub open: bool,
    pub dragging: Option<Drag>,
    channel_id: Option<String>,
    room_name: String,
    messages: Timeline,
    input: gpui::Entity<InputState>,
    loading: bool,
    pub(super) sending: bool,
    error: Option<String>,
    generation: u64,
    watcher: Option<AbortHandle>,
    position: Option<(f32, f32)>,
}

pub(super) struct Drag {
    pointer: (f32, f32),
    origin: (f32, f32),
}

impl VoiceChat {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            open: false,
            dragging: None,
            channel_id: None,
            room_name: String::new(),
            messages: Timeline::default(),
            input: cx.new(|cx| InputState::new(window, cx)
                .placeholder(tr("common.write_a_message"))
                .auto_grow(1, 4)),
            loading: false,
            sending: false,
            error: None,
            generation: 0,
            watcher: None,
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

    fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(task) = self.watcher.take() { task.abort(); }
        self.open = false;
        self.dragging = None;
        self.channel_id = None;
        self.room_name.clear();
        self.messages.replace(Vec::new());
        self.loading = false;
        self.sending = false;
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

    pub(super) fn open_floating_voice_chat(&mut self, room: Channel, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = room.linked_text_channel_id.as_ref().filter(|id| !id.is_empty()).cloned() else { return; };
        if self.session.is_none() { return; }
        self.close_media_on(super::media_player::Surface::VoiceChat, cx);
        self.voice_chat.stop();
        self.voice_chat.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.voice_chat.open = true;
        self.voice_chat.channel_id = Some(id.clone());
        self.voice_chat.room_name = room.name;
        self.voice_chat.loading = true;
        self.start_floating_voice_chat_watcher(id, window, cx);
        cx.notify();
    }

    /// Reattach the existing popover's message stream after the native window
    /// has been recreated. Do not clear the open room or its pending draft.
    pub(super) fn resume_floating_voice_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.voice_chat.open { return; }
        let Some(id) = self.voice_chat.channel_id.clone() else { return; };
        self.start_floating_voice_chat_watcher(id, window, cx);
    }

    fn start_floating_voice_chat_watcher(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        if let Some(previous) = self.voice_chat.watcher.take() {
            previous.abort();
        }
        let generation = self.voice_chat.generation;
        let account_revision = self.account_revision;
        let (sender, mut receiver) = mpsc::channel(128);
        let watcher = self.runtime.spawn(watch_channel(self.api.clone(), session, id, sender));
        self.voice_chat.watcher = Some(watcher.abort_handle());
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                let done = matches!(&event, GatewayEvent::SessionEnded | GatewayEvent::ChannelUnavailable | GatewayEvent::Stopped(_));
                let result = this.update_in(cx, |view, window, cx| {
                    if view.account_revision != account_revision || view.voice_chat.generation != generation { return false; }
                    match event {
                        GatewayEvent::Snapshot(history) => {
                            view.voice_chat.messages.replace(history.items);
                            view.voice_chat.loading = false;
                            view.voice_chat.error = None;
                        }
                        GatewayEvent::Delta(delta) => {
                            if matches!(&delta, postline_core::Delta::Delete(_)) {
                                view.close_media_for_message(delta.id(), cx);
                            }
                            view.voice_chat.messages.apply(delta);
                        }
                        GatewayEvent::Retrying(error) | GatewayEvent::Stopped(error) => {
                            view.voice_chat.loading = false;
                            view.voice_chat.error = Some(error);
                        }
                        GatewayEvent::ChannelUnavailable => {
                            view.close_media_on(super::media_player::Surface::VoiceChat, cx);
                            view.voice_chat.error = Some(tr("channels.channel_is_no_longer_available").to_string());
                            view.voice_chat.loading = false;
                        }
                        GatewayEvent::SessionEnded => {
                            view.invalidate_session(window, cx);
                            return false;
                        }
                    }
                    cx.notify();
                    !done
                });
                if !matches!(result, Ok(true)) { break; }
            }
        }).detach();
    }

    pub(super) fn close_floating_voice_chat(&mut self, cx: &mut Context<Self>) {
        self.close_media_on(super::media_player::Surface::VoiceChat, cx);
        self.voice_chat.stop();
        cx.notify();
    }

    pub(super) fn send_floating_voice_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_chat.sending { return; }
        let Some(session) = self.session.clone() else { return; };
        let Some(channel_id) = self.voice_chat.channel_id.clone() else { return; };
        let content = self.voice_chat.input.read(cx).value().trim().to_string();
        if content.is_empty() || content.chars().count() > super::MESSAGE_LIMIT { return; }
        self.voice_chat.sending = true;
        self.voice_chat.error = None;
        let generation = self.voice_chat.generation;
        let revision = self.account_revision;
        let api = self.api.clone();
        let nonce = drafts::next_nonce();
        let request = self.runtime.spawn(async move {
            api.send(&session, &channel_id, &content, &[], None, &nonce, &[]).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.account_revision != revision || view.voice_chat.generation != generation { return; }
                view.voice_chat.sending = false;
                match result {
                    Ok(Ok(message)) => {
                        view.voice_chat.messages.apply(Delta::Create(message));
                        view.voice_chat.input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Ok(Err(error)) => view.voice_chat.error = Some(error.to_string()),
                    Err(error) => view.voice_chat.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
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
        let messages = self.voice_chat.messages.items();
        div()
            .id("floating-voice-room-chat")
            .absolute()
            .top(px(y)).left(px(x))
            .w(px(width)).h(px(height))
            .flex().flex_col().min_h(px(0.0))
            .rounded(theme.radius_lg)
            .bg(colors.sidebar)
            .border_1().border_color(colors.border)
            .shadow_lg().occlude()
            .child(div().id("voice-chat-grip").flex().items_center().justify_between()
                .p_2().border_b_1().border_color(colors.border)
                .child(div().flex_1().min_w(px(0.0)).cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(|view, event, window, cx| {
                        view.start_voice_chat_drag(event, window, cx);
                    }))
                    .child(div().text_sm().truncate().font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{} · {}", tr("voice.room_chat"), self.voice_chat.room_name))))
                .child(Button::new("close-floating-voice-chat").compact().ghost()
                    .label("✕")
                    .on_click(cx.listener(|view, _, _, cx| view.close_floating_voice_chat(cx)))))
            .child(div().id("floating-voice-history").flex_1().min_h(px(0.0))
                .overflow_y_scrollbar().p_3().flex().flex_col().gap_2()
                .when(self.voice_chat.loading, |list| list.child(div().text_sm().text_color(colors.muted_foreground)
                    .child(tr("messages.loading_channels"))))
                .when(!self.voice_chat.loading && messages.is_empty(), |list| list.child(div().text_sm()
                    .text_color(colors.muted_foreground).child(tr("messages.no_messages_yet"))))
                .children(messages.iter().rev().take(100).rev().map(|message| {
                    let author = self.authors.get(&message.author_id)
                        .map(String::as_str).unwrap_or(&message.author_id);
                    div().flex().flex_col().gap_1()
                        .child(div().text_xs().text_color(colors.muted_foreground).child(author.to_string()))
                        .when(!message.content.is_empty(), |row| {
                            row.child(div().text_sm().child(message.content.clone()))
                        })
                        .children(message.media.iter().enumerate().map(|(index, media)| {
                            super::attachments::media_card(
                                media,
                                super::media_player::Location {
                                    surface: super::media_player::Surface::VoiceChat,
                                    message: message.id,
                                    index,
                                },
                                cx.weak_entity(),
                                self,
                                cx,
                            )
                        }))
                })))
            .when_some(self.voice_chat.error.as_ref(), |panel, error| {
                panel.child(div().px_3().py_1().text_xs().text_color(colors.danger).child(error.clone()))
            })
            .child(div().p_2().flex().items_end().gap_2().border_t_1().border_color(colors.border)
                .child(div().flex_1().min_w(px(0.0)).child(Input::new(&self.voice_chat.input).disabled(self.voice_chat.sending)))
                .child(Button::new("send-floating-voice-chat").compact()
                    .disabled(self.voice_chat.sending || self.voice_chat.loading)
                    .label(tr("voice.send"))
                    .on_click(cx.listener(|view, _, window, cx| view.send_floating_voice_message(window, cx)))))
    }
}
