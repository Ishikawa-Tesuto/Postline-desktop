use super::menus::MenuKind;
use crate::ui::controls::Button;
use crate::ui::menu::{Item as PopupMenuItem, Menu as PopupMenu};
use std::{cell::Cell, rc::Rc, time::Duration};

use crate::locale::tr;
use chrono::{DateTime, Local};
use gpui::prelude::*;
use gpui::{
    actions, canvas, div, list, point, px, size, Bounds, Animation, AnimationExt, AnyElement, AnyView, App, ClipboardItem,
    Context, Entity, Focusable, KeyBinding, MouseButton, Pixels, Point, Window,
};
use gpui_component::scroll::{ScrollableElement, Scrollbar, ScrollbarShow};
use gpui_component::{
    button::ButtonVariants,
    input::{Enter, Input, InputState},
    tooltip::Tooltip,
    Disableable, Theme,
};
use postline_core::{Channel, Message};

use super::{
    history::{HistoryRow, HistoryView, GAP_ROW_HEIGHTS},
    media_player::Surface,
    modals::ModalContent,
    profiles::ProfileTarget,
    render::{channel_title, icon_button, notice},
    selection::{self, CopyChatSelection},
    Workspace,
};
use crate::{appearance::AppearancePreferences, server_icons::HISTORY};

const COMPOSER_CONTEXT: &str = "PostlineComposer";
const GROUP_INTERVAL_MS: u64 = 5 * 60 * 1000;

actions!(postline_chat, [SubmitChat, CancelEdit, PasteChatAttachment]);

pub(crate) fn init(cx: &mut App) {
    selection::init(cx);
    cx.bind_keys([
        KeyBinding::new(
            "enter",
            SubmitChat,
            Some("(PostlineComposer && EnterSends) > Input"),
        ),
        KeyBinding::new("ctrl-enter", SubmitChat, Some("PostlineComposer > Input")),
        KeyBinding::new("cmd-enter", SubmitChat, Some("PostlineComposer > Input")),
        KeyBinding::new(
            "shift-enter",
            Enter { secondary: true },
            Some("PostlineComposer > Input"),
        ),
        KeyBinding::new("escape", CancelEdit, Some("PostlineComposer > Input")),
        KeyBinding::new("ctrl-v", PasteChatAttachment, Some("PostlineComposer > Input")),
        KeyBinding::new("cmd-v", PasteChatAttachment, Some("PostlineComposer > Input")),
    ]);
}

pub(super) fn composer_key_context(cx: &App) -> gpui::KeyContext {
    let mut context = gpui::KeyContext::default();
    context.add(COMPOSER_CONTEXT);
    if cx.global::<AppearancePreferences>().options.enter_sends {
        context.add("EnterSends");
    }
    context
}

pub(super) struct EditingMessage {
    id: u64,
    input: Entity<InputState>,
    pending: bool,
    deleted: bool,
    has_other_content: bool,
    error: Option<String>,
}

impl EditingMessage {
    fn can_save(&self, content: &str, live: bool, message: Option<&Message>) -> bool {
        let has_other_content = message.map_or(self.has_other_content, |message| {
            !message.media.is_empty() || !message.embeds.is_empty()
        });
        live && !self.pending && !self.deleted && valid_edit_content(content, has_other_content)
    }
}

fn valid_edit_content(content: &str, has_other_content: bool) -> bool {
    (has_other_content || !content.trim().is_empty())
        && content.chars().count() <= super::MESSAGE_LIMIT
}

impl Workspace {
    pub(super) fn focus_composer_on_typing(
        &mut self,
        event: &gpui::KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = &event.keystroke;
        let modifiers = keys.modifiers;
        let surface = if self.voice_chat.open
            && !self.layout_editor.editing()
            && self.voice_chat.history_focus.is_focused(window)
        {
            Surface::VoiceChat
        } else {
            Surface::History
        };
        let Some(channel) = self.channel_id_on_surface(surface) else { return; };
        if (surface == Surface::History && self.voice_room_for_chat(channel).is_some())
            || self.image_viewer.is_some()
            || self.media_player.as_ref().is_some_and(|player| player.expanded)
            || (matches!(keys.key.as_str(), "space" | "left" | "right")
                && event.context_stack.iter().any(|context| context.contains("PostlineAttachmentPlayer")))
            || self.mini_profile.is_some()
            || self.inbox.visible()
            || self.modal.is_some()
            || self
                .context_menu
                .as_ref()
                .is_some_and(|menu| !menu.closing())
            || self.panel_drag.is_some()
            || self.edit_pending(surface)
            || event.action.is_some()
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
            || modifiers.function
            || event
                .context_stack
                .iter()
                .any(|context| context.contains("Input"))
        {
            return;
        }
        let Some(text) = keys
            .key_char
            .as_deref()
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
        else {
            return;
        };
        self.composer_input(surface).update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace(text.to_owned(), window, cx);
        });
        cx.stop_propagation();
    }

    /// The shared toolbar spans the chat and the optional member column.
    /// Its width is independent of member visibility and member resizing.
    pub(super) fn conversation_header(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let channel = self.channel.as_ref();
        let voice_room = channel.and_then(|channel| self.voice_room_for_chat(&channel.id));
        div()
            .id("channel-toolbar")
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .h(px(44.0))
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(colors.border)
            .when_some(channel.filter(|_| voice_room.is_none()), |header, channel| {
                let channel_id = channel.id.clone();
                header.on_drop(cx.listener(move |view, paths: &gpui::ExternalPaths, _, cx| {
                    view.drop_attachment_paths(Surface::History, channel_id.clone(), paths, cx);
                }))
            })
            .child(if let Some(channel) = channel.filter(|_| self.server.is_some()) {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(channel_title(voice_room.unwrap_or(channel)).font_weight(gpui::FontWeight::BOLD))
                    .children(channel.topic.as_ref().map(|topic| {
                        let text = topic.clone();
                        div()
                            .id("channel-topic")
                            .tooltip(move |window, cx| {
                                Tooltip::new(text.clone())
                                    .max_w(px(420.0))
                                    .build(window, cx)
                            })
                            .min_w(px(0.0))
                            .truncate()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .border_l_1()
                            .border_color(colors.border)
                            .pl_3()
                            .child(topic.lines().next().unwrap_or_default().to_owned())
                    }))
                    .into_any_element()
            } else if let Some(channel) = channel {
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .id("dm-profile-header")
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .max_w_full()
                            .children(self.conversation_portrait(cx))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(channel.name.clone()),
                            )
                            .when_some(self.conversation_profile_target(), |header, target| {
                                header.cursor_pointer()
                                    .tooltip(move |window, cx| Tooltip::new(tr("common.profile")).build(window, cx))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if view.modal.is_none() && view.conversation_profile_target().as_ref() == Some(&target) {
                                            view.show_profile(target.clone(), window, cx);
                                        }
                                    }))
                            }),
                    )
                    .into_any_element()
            } else {
                div().flex_1().min_w(px(0.)).into_any_element()
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .when(channel.is_some() && width >= 600. && !self.live && !self.connection.is_empty(), |tools| {
                        tools.child(
                            div()
                                .text_xs()
                                .truncate()
                                .max_w(px(150.0))
                                .text_color(colors.muted_foreground)
                                .child(self.connection.render()),
                        )
                    })
                    .when(channel.is_some() && voice_room.is_none(), |tools| {
                        tools.children(self.older_history_button(HistoryView::Main, self.live, cx))
                    })
                    .when(self.can_start_direct_call(), |tools| {
                        tools.child(super::controls::icon_action(
                            "start-direct-call", tr("calls.start"), crate::server_icons::VOICE,
                        ).disabled(self.call_button_disabled())
                            .on_click(cx.listener(|view, _, window, cx| view.start_direct_call(window, cx))))
                    })
                    .when(voice_room.is_some(), |tools| tools.child(self.voice_fullscreen_button(window)))
                    .child(self.conversation_tools(width, window, cx)),
            )
    }

    pub(super) fn chat(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let area = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0));
        let Some(channel) = &self.channel else {
            let hint = if self.servers.is_empty() {
                tr("messages.this_account_has_no_servers_yet")
            } else if self.channels_pending {
                tr("messages.loading_channels")
            } else {
                tr("messages.select_a_server_and_a_text_channel")
            };
            return area
                .p_4()
                .gap_3()
                .child(div().text_color(colors.muted_foreground).child(hint))
                .children(
                    self.notice
                        .iter()
                        .cloned()
                        .map(|text| notice(text, colors.danger)),
                );
        };

        let voice_room = self.voice_room_for_chat(&channel.id);
        // The linked text channel shares the normal chat pipeline, but its
        // primary workspace is the Voice Stage. Its text remains available
        // through the chat popout until shared dock/pane rendering is wired.
        if let Some(room) = voice_room {
            return area
                .children(self.notice.iter().cloned().map(|text| notice(text, colors.danger)))
                .child(self.voice_stage(room, width, window, cx));
        }

        let drop_channel = channel.id.clone();
        area.on_drop(cx.listener(move |view, paths: &gpui::ExternalPaths, _, cx| {
            view.drop_attachment_paths(Surface::History, drop_channel.clone(), paths, cx);
        }))
            .when(self.live && self.history.timeline.items().is_empty() && !self.history.has_older() && !self.history.browsing_history(), |area| {
                area.child(
                    div()
                        .p_4()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("messages.no_messages_yet")),
                )
            })
            // The scrim blocks interaction with the history while its paint is
            // reused on frames driven by the modal.
            .child(if self.modal.is_some() {
                AnyView::from(self.history_surface.clone())
                    .cached(div().flex_1().min_h(px(0.0)).w_full().style().clone())
                    .into_any_element()
            } else {
                // Keep the virtualized history in its own GPUI entity so a
                // wheel animation never rebuilds the complete Workspace.
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(AnyView::from(self.history_surface.clone()))
                    .into_any_element()
            })
            .children(
                self.notice
                    .iter()
                    .cloned()
                    .map(|text| notice(text, colors.danger)),
            )
            .child(self.outgoing_panel(&channel.id, self.live, cx))
            .child(self.composer(Surface::History, &channel.id, cx))
    }

    /// Show unacknowledged messages above the composer. The outbox is sized
    /// to its contents: a scrollable with only `max_h` expands to that maximum
    /// even for a single row, creating a large empty area in the chat.
    pub(super) fn outgoing_panel(
        &self,
        channel_id: &str,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let entries = self.outbox.get(channel_id).cloned().unwrap_or_default();
        let count = entries.len();
        if count == 0 {
            return div().into_any_element();
        }

        let panel =
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .children(entries.into_iter().map(|entry| {
                    let retry_channel = channel_id.to_owned();
                    let drop_channel = retry_channel.clone();
                    let retry_nonce = entry.nonce.clone();
                    let drop_nonce = entry.nonce.clone();
                    let is_sending = entry.sending;
                    let status = if is_sending {
                        tr("messages.sending").to_string()
                    } else {
                        entry
                            .error
                            .clone()
                            .unwrap_or_else(|| tr("messages.could_not_send").to_string())
                    };
                    let description = if entry.sticker_id.is_some() {
                        tr("picker.sticker").to_string()
                    } else if let Some(media) = entry.media.first() {
                        format!("{} · {}", media.name(), entry.content)
                    } else if entry.content.is_empty() {
                        tr("messages.message_with_embeds").to_string()
                    } else {
                        entry.content.clone()
                    };
                    let row =
                        div()
                            .id(gpui::SharedString::from(format!(
                                "outgoing-{}",
                                entry.nonce
                            )))
                            .w_full()
                            .flex_shrink_0()
                            // Match the text column of an ordinary chat message.
                            .pl(px(56.0))
                            .pr_4()
                            .py_2()
                            // Sending messages are borderless; keep the error indicator for failures.
                            .when(!is_sending, |row| {
                                row.border_t_1()
                                    .border_color(colors.border)
                                    .border_l_2()
                                    .border_color(colors.danger)
                            })
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().text_sm().truncate().child(description))
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(if is_sending {
                                                colors.muted_foreground
                                            } else {
                                                colors.danger
                                            })
                                            .child(status),
                                    ),
                            )
                            .when(!is_sending, |row| {
                                row.child(
                                    Button::new(gpui::SharedString::from(format!(
                                        "retry-{}",
                                        retry_nonce
                                    )))
                                    .ghost()
                                    .compact()
                                    .label(tr("common.retry"))
                                    .disabled(!live)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.retry_outgoing(&retry_channel, &retry_nonce, cx);
                                    })),
                                )
                                .child(
                                    Button::new(gpui::SharedString::from(format!(
                                        "discard-{}",
                                        drop_nonce
                                    )))
                                    .ghost()
                                    .compact()
                                    .label(tr("messages.discard"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.discard_outgoing(&drop_channel, &drop_nonce, cx);
                                    })),
                                )
                            });

                    if is_sending {
                        // A smooth 2.6-second breathe cycle (1.0 -> 0.48 -> 1.0).
                        // The stable nonce keeps the animation phase across renders,
                        // and the animation disappears as soon as sending ends.
                        row.with_animation(
                            gpui::SharedString::from(format!("sending-pulse-{}", entry.nonce)),
                            Animation::new(Duration::from_millis(2600)).repeat(),
                            |row, progress| {
                                let wave = (std::f32::consts::TAU * progress).cos();
                                row.opacity(0.74 + 0.26 * wave)
                            },
                        )
                        .into_any_element()
                    } else {
                        row.into_any_element()
                    }
                }));

        // A normal one-to-three-message outbox takes only its natural height.
        // Allow scrolling only once there are enough entries to justify a cap.
        if count > 3 {
            panel.h(px(168.0)).overflow_y_scrollbar().into_any_element()
        } else {
            panel.into_any_element()
        }
    }

    pub(super) fn chat_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("chat-history")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            // Let GPUI's virtualized ListState handle the wheel directly.
            // Its scrollbar range is initially estimated from measured rows;
            // intercepting the first wheel ticks using that range consumed
            // input or jumped when more items became measured.
            .child(self.history_list(HistoryView::Main, cx))
            .when(
                self.history.browsing_history() || self.new_messages_away > 0,
                |history| {
                    history.child(self.latest_history_button(HistoryView::Main, cx))
                },
            )
    }

    pub(super) fn history_list(&self, history_view: HistoryView, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.history(history_view);
        let live = match history_view {
            HistoryView::Main => self.live,
            HistoryView::VoiceChat => self.voice_chat.live,
        };
        let surface = match history_view {
            HistoryView::Main => Surface::History,
            HistoryView::VoiceChat => Surface::VoiceChat,
        };
        let revision = history.viewport_revision;
        let account = self.account_revision;
        let unread = self.unread_divider(history_view);
        let visible = Rc::new(Cell::new(None));
        let row_sample = visible.clone();
        let edges = Rc::new(Cell::new((false, false)));
        let edge_sample = edges.clone();
        let view = cx.weak_entity();
        let row_view = view.clone();
        let media = self.media_scheduler.batch(surface);
        let row_media = media.clone();
        let state = history.list.clone();
        let bottom_state = state.clone();
        let scrollbar = Scrollbar::vertical(&state).scrollbar_show(ScrollbarShow::Always);
        let timeline = list(state, move |index, _, cx| {
            row_view.upgrade().and_then(|handle| {
                let workspace = handle.read(cx);
                let history = workspace.history(history_view);
                match history.row(index)? {
                    HistoryRow::Message(message_index) => {
                        let message = history.timeline.items().get(message_index)?;
                        Some(message_row(&handle, message, message_index, surface, unread == Some(message.id), row_sample.clone(), row_media.row(), cx))
                    }
                    edge => {
                        let older = edge == HistoryRow::OlderGap;
                        let failed = if older { history.older_failed() } else { history.newer_failed() };
                        Some(history_skeleton(older, failed, live, history_view, account, revision,
                            row_view.clone(), edge_sample.clone(), cx).into_any_element())
                    }
                }
            }).unwrap_or_else(|| div().into_any_element())
        }).flex_1().w_full();

        div().relative().flex().flex_col().flex_1().min_h(px(0.0)).w_full()
            .id(match history_view {
                HistoryView::Main => "main-history-list",
                HistoryView::VoiceChat => "voice-history-list",
            })
            .key_context(selection::CONTEXT)
            .track_focus(self.selection_focus(history_view))
            .on_action(cx.listener(move |view, _: &CopyChatSelection, window, cx| {
                if view.selection_focus(history_view).is_focused(window) {
                    view.copy_selection(history_view, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    view.history_mut(history_view).drag_scroll.cancel();
                    if view.history_mut(history_view).selection.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |view, _, _, _| view.finish_selection_drag(history_view)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |view, _, _, _| view.finish_selection_drag(history_view)),
            )
            .on_mouse_down(MouseButton::Middle, cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                view.start_history_drag(history_view, event.position.y);
                cx.stop_propagation();
            }))
            .on_mouse_move(cx.listener(move |view, event: &gpui::MouseMoveEvent, window, cx| {
                if view.move_history_drag(history_view, event, window) { cx.stop_propagation(); }
            }))
            .on_mouse_up(MouseButton::Middle, cx.listener(move |view, _, window, cx| {
                if view.finish_history_drag(history_view, window, cx) { cx.stop_propagation(); }
            }))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(move |view, _, window, cx| {
                view.finish_history_drag(history_view, window, cx);
            }))
            .child(timeline)
            .child(scrollbar)
            .child(canvas(|_, _, _| {}, move |_, _, window, cx| {
                let visible = visible.take();
                let (older_visible, newer_visible) = edges.replace((false, false));
                let Some(handle) = view.upgrade() else { return; };
                let workspace = handle.read(cx);
                let history = workspace.history(history_view);
                if workspace.account_revision != account || history.viewport_revision != revision {
                    return;
                }
                let at_bottom = bottom_state.logical_scroll_top().item_ix >= bottom_state.item_count();
                let read = visible.filter(|id| workspace.reads_visible_history(history_view, window)
                    && workspace.should_record_visible_read(history_view, *id));
                let live = match history_view {
                    HistoryView::Main => workspace.live,
                    HistoryView::VoiceChat => workspace.voice_chat.live,
                };
                let auto = live && workspace.reads_visible_history(history_view, window)
                    && history.can_auto_page(older_visible, newer_visible);
                let bottom_changed = history.at_bottom != at_bottom;
                media.flush(&view, window, cx);
                if read.is_none() && !bottom_changed && !auto {
                    return;
                }
                let view = view.clone();
                window.defer(cx, move |window, cx| {
                    let _ = view.update(cx, |workspace, cx| {
                        if workspace.account_revision != account
                            || workspace.history(history_view).viewport_revision != revision
                        {
                            return;
                        }
                        let history = workspace.history_mut(history_view);
                        if history.at_bottom != at_bottom {
                            history.at_bottom = at_bottom;
                            if at_bottom && !history.browsing_history() && history_view == HistoryView::Main {
                                workspace.new_messages_away = 0;
                            }
                            cx.notify();
                        }
                        if auto && workspace.reads_visible_history(history_view, window) {
                            workspace.auto_page_history(history_view, older_visible, newer_visible, cx);
                        }
                        if let Some(id) = read {
                            if workspace.reads_visible_history(history_view, window)
                                && workspace.history(history_view).timeline.items()
                                    .binary_search_by_key(&id, |message| message.id).is_ok()
                            {
                                workspace.record_visible_read(history_view, id, cx);
                            }
                        }
                    });
                });
            }).absolute().inset_0())
    }

    pub(super) fn older_history_button(
        &self,
        view: HistoryView,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let history = self.history(view);
        history.has_older().then(|| {
            icon_button(
                "older",
                tr("messages.load_history"),
                HISTORY,
            )
            .disabled(history.busy() || !live)
            .on_click(cx.listener(move |workspace, _, _, cx| workspace.load_older(view, cx)))
        })
    }

    pub(super) fn latest_history_button(&self, view: HistoryView, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.history(view);
        let label = if history.browsing_history() {
            tr("messages.back_to_latest_messages").to_owned()
        } else {
            crate::locale::plural("messages.new_messages", self.new_messages_away as u64)
        };
        div()
            .absolute()
            .bottom_3()
            .left_4()
            .right_4()
            .flex()
            .justify_center()
            .child(
                Button::new("jump-to-latest")
                    .primary()
                    .label(label)
                    .disabled(history.busy())
                    .on_click(cx.listener(move |workspace, _, _, cx| workspace.return_to_latest(view, cx))),
            )
    }

    pub(super) fn editing_on(&self, surface: Surface) -> Option<&EditingMessage> {
        self.message_edits.get(self.channel_id_on_surface(surface)?)
    }

    pub(super) fn edit_pending(&self, surface: Surface) -> bool {
        self.editing_on(surface).is_some_and(|edit| edit.pending)
    }

    pub(super) fn chat_live(&self, surface: Surface) -> bool {
        match surface {
            Surface::History => self.live,
            Surface::VoiceChat => self.voice_chat.live,
            Surface::Inbox => false,
        }
    }

    pub(super) fn draft_input(&self, surface: Surface) -> &Entity<InputState> {
        if surface == Surface::VoiceChat { &self.voice_chat.input } else { &self.draft }
    }

    pub(super) fn composer_input(&self, surface: Surface) -> &Entity<InputState> {
        self.editing_on(surface)
            .map_or_else(|| self.draft_input(surface), |edit| &edit.input)
    }

    pub(super) fn composer(
        &self,
        surface: Surface,
        channel: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let edit = self.editing_on(surface);
        let editing = edit.is_some();
        let pending = edit.is_some_and(|edit| edit.pending);
        let input = self.composer_input(surface);
        let content = input.read(cx).value();
        let count = content.chars().count();
        let can_save = edit.is_some_and(|edit| {
            edit.can_save(&content, self.chat_live(surface), self.message_on_surface(edit.id, surface))
        });
        let error = edit.and_then(|edit| {
            if edit.deleted {
                Some(tr("app.this_message_can_no_longer_be_edited").into())
            } else {
                edit.error.as_ref().map(|error| crate::locale::tf!("messages.save_edit_error", error = error))
            }
        });
        let reply = self.drafts.get(channel).and_then(|draft| draft.reply_to);
        let reply_channel = channel.to_owned();
        let limit = super::MESSAGE_LIMIT;
        let over_limit = count > limit;
        div()
            .id("chat-composer")
            .key_context(composer_key_context(cx))
            .on_action(cx.listener(move |view, _: &PasteChatAttachment, window, cx| {
                view.paste_chat_attachment(surface, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |view, _: &SubmitChat, window, cx| {
                view.submit_composer(surface, window, cx);
                cx.stop_propagation();
            }))
            .when(editing, |composer| {
                composer.on_action(cx.listener(move |view, _: &CancelEdit, window, cx| {
                    view.cancel_message_edit(surface, window, cx);
                    cx.stop_propagation();
                }))
            })
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(colors.border)
            .when(editing, |composer| {
                composer.child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("messages.editing_message"))
                        .child(
                            Button::new("cancel-message-edit")
                                .ghost()
                                .compact()
                                .label(tr("common.cancel"))
                                .disabled(pending)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.cancel_message_edit(surface, window, cx);
                                })),
                        ),
                )
            })
            .when_some(error, |composer, error| {
                composer.child(div().text_sm().text_color(colors.danger).child(error))
            })
            .when(!editing, |composer| {
                if let Some(reply_id) = reply {
                    let description = self
                        .message_on_surface(reply_id, surface)
                        .map(|target| {
                            let author = author_name(self, target, surface, cx);
                            let preview: String = target.content.chars().take(85).collect();
                            if target.sticker_id.is_some() {
                                format!("{author}: {}", tr("picker.sticker"))
                            } else {
                                format!("{author}: {preview}")
                            }
                        })
                        .unwrap_or_else(|| format!("#{}", reply_id));
                    composer.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .border_l_2()
                            .border_color(colors.primary)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_sm()
                                    .child(format!("{} · {description}", tr("messages.reply"))),
                            )
                            .child(
                                Button::new("cancel-reply")
                                    .ghost()
                                    .compact()
                                    .label(tr("common.cancel"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.set_reply_for(reply_channel.clone(), None, cx);
                                    })),
                            ),
                    )
                } else {
                    composer
                }
            })
            .when(!editing, |composer| {
                composer
                    .child(self.attachment_strip(channel, cx))
                    .child(self.embed_draft_strip(surface, channel, cx))
            })
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .when(!editing, |row| {
                        row.child(
                            super::controls::icon_action(
                                "compose-add",
                                tr("attachments.add"),
                                crate::server_icons::ADD,
                            )
                            .debug_selector(|| "compose-add".into())
                            .size(px(30.))
                            .min_w(px(30.))
                            .mb(px(4.))
                            .on_click(cx.listener(
                                move |view, event, window, cx| {
                                    view.open_composer_menu(
                                        surface,
                                        super::controls::menu_position(event),
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        )
                    })
                    .child(div().flex_1().min_w(px(0.)).child(
                        Input::new(input).disabled(pending).suffix(
                            Button::new("compose-picker").ghost().compact().size(px(26.))
                                .disabled(pending)
                                .label("☺").tooltip(tr("picker.open"))
                                .on_click(cx.listener(move |view, event, window, cx| {
                                    view.open_chat_picker(surface, super::controls::menu_position(event), window, cx);
                                })),
                        ),
                    ))
                    .when(editing, |row| {
                        row.child(
                            Button::new("save-message-edit")
                                .primary()
                                .label(if pending {
                                    tr("common.saving")
                                } else {
                                    tr("common.save")
                                })
                                .disabled(!can_save)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.save_message_edit(surface, window, cx);
                                })),
                        )
                    }),
            )
            .when(count >= 1800, |composer| {
                composer.child(
                    div()
                        .text_xs()
                        .text_color(if over_limit {
                            colors.danger
                        } else {
                            colors.muted_foreground
                        })
                        .child(format!("{count} / {limit}")),
                )
            })
    }

    pub(super) fn message(&self, id: u64) -> Option<&Message> {
        let items = self.history.timeline.items();
        let index = items.binary_search_by_key(&id, |message| message.id).ok()?;
        let message = &items[index];
        let channel = self.channel.as_ref()?;
        (message.channel_id == channel.id).then_some(message)
    }

    pub(super) fn own_message(&self, id: u64) -> Option<&Message> {
        let user = &self.session.as_ref()?.user;
        self.message(id)
            .filter(|message| message.author_id == user.id)
    }

    fn message_on_surface(&self, id: u64, surface: Surface) -> Option<&Message> {
        match surface {
            Surface::History => self.message(id),
            Surface::VoiceChat => self.voice_chat.message(id),
            Surface::Inbox => None,
        }
    }

    pub(super) fn channel_id_on_surface(&self, surface: Surface) -> Option<&str> {
        match surface {
            Surface::History => self.channel.as_ref().map(|channel| channel.id.as_str()),
            Surface::VoiceChat => self.voice_chat.channel_id.as_deref(),
            Surface::Inbox => None,
        }
    }

    pub(super) fn server_id_on_surface(&self, surface: Surface) -> Option<&str> {
        match surface {
            Surface::History => self.server.as_ref().map(|server| server.id.as_str()),
            Surface::VoiceChat => self.voice_chat.server_id.as_deref(),
            Surface::Inbox => None,
        }
    }

    pub(super) fn channel_config(&self, id: &str, server: Option<&str>) -> Option<&Channel> {
        if let Some(server_id) = server {
            if self.server.as_ref().is_some_and(|server| server.id == server_id) {
                return self.channels.iter().find(|channel| channel.id == id)
                    .or_else(|| self.channel.as_ref().filter(|channel| channel.id == id));
            }
            return self.server_cache.entries.get(server_id)?
                .channels.iter().find(|channel| channel.id == id);
        }
        self.channel.as_ref().filter(|channel| channel.id == id)
    }

    pub(super) fn is_server_owner(&self, server_id: Option<&str>) -> bool {
        let Some(server_id) = server_id else { return false; };
        let Some(session) = &self.session else { return false; };
        let server = self.server.as_ref().filter(|server| server.id == server_id)
            .or_else(|| self.servers.iter().find(|server| server.id == server_id));
        server.is_some_and(|server| server.owner_id.as_deref() == Some(session.user.id.as_str()))
    }

    fn can_delete_message(&self, message: &Message, surface: Surface) -> bool {
        let Some(session) = &self.session else { return false; };
        if session.user.id == message.author_id { return true; }
        let server = self.server_id_on_surface(surface);
        self.channel_config(&message.channel_id, server)
            .and_then(|channel| channel.can_manage_messages)
            // Older servers omit the effective permission.
            .unwrap_or_else(|| self.is_server_owner(server))
    }

    fn can_delete_now(&self, id: u64) -> bool {
        [Surface::History, Surface::VoiceChat].into_iter().any(|surface| {
            let live = match surface {
                Surface::History => self.live,
                Surface::VoiceChat => self.voice_chat.live,
                Surface::Inbox => false,
            };
            live && self.message_on_surface(id, surface)
                .is_some_and(|message| self.can_delete_message(message, surface))
        })
    }

    pub(super) fn try_open_message_menu_with_image(
        &mut self,
        id: u64,
        surface: Surface,
        image: &super::image_viewer::Source,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.message_on_surface(id, surface).is_none() {
            return false;
        }
        self.open_message_menu(id, surface, Some(image.clone()), position, window, cx);
        true
    }

    fn open_message_menu(
        &mut self,
        id: u64,
        surface: Surface,
        image: Option<super::image_viewer::Source>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() {
            return;
        }
        if image.is_none()
            && self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.kind == MenuKind::Message(id))
        {
            self.close_context_menu(window, cx);
            return;
        }
        let Some(message) = self.message_on_surface(id, surface) else { return; };
        let content = message.content.clone();
        let history_view = match surface {
            Surface::History => HistoryView::Main,
            Surface::VoiceChat => HistoryView::VoiceChat,
            Surface::Inbox => return,
        };
        let main = history_view == HistoryView::Main;
        let own = self.session.as_ref().is_some_and(|session| session.user.id == message.author_id);
        let can_edit = self.can_edit_message_text(message);
        let can_delete = self.can_delete_message(message, surface);
        let delete_enabled = self.can_delete_now(id);
        let has_embeds = !message.embeds.is_empty();
        let can_embed = self.can_create_embeds();
        let can_write = self.chat_live(surface) && !self.edit_pending(surface);
        let has_selection = self.has_selection(history_view);
        let can_start_edit = can_write && self.editing_on(surface).is_none();
        let revision = self.channel_revision;
        let account_revision = self.account_revision;
        let view = cx.entity().downgrade();
        let item =
            |label: &'static str,
             action: fn(&mut Workspace, u64, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let view = view.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.account_revision == account_revision
                                && (!main || revision == view.channel_revision)
                                && view.message_on_surface(id, surface).is_some()
                                && view.modal.is_none()
                            {
                                view.close_context_menu(window, cx);
                                action(view, id, window, cx);
                            }
                        });
                    });
                })
            };

        let popup = PopupMenu::build(window, cx, |menu, _, _| {
            menu.min_w(px(208.0))
                .when_some(image, |menu, image| {
                    super::image_viewer::image_items(
                        menu,
                        image,
                        view.clone(),
                        self.account_revision,
                    )
                    .separator()
                })
                .when(has_selection, |menu| {
                    menu.item(
                        item(tr("messages.copy_selection"), match history_view {
                            HistoryView::Main => |view, _, _, cx| {
                                view.copy_selection(HistoryView::Main, cx)
                            },
                            HistoryView::VoiceChat => |view, _, _, cx| {
                                view.copy_selection(HistoryView::VoiceChat, cx)
                            },
                        })
                        .shortcut("Ctrl+C"),
                    )
                })
                .when(!content.is_empty(), |menu| {
                    menu.item(PopupMenuItem::new(tr("messages.copy_text")).on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                        },
                    ))
                })
                .item(
                    PopupMenuItem::new(tr("messages.copy_id")).on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()));
                    }),
                )
                .when(main && own && has_embeds && can_write && can_embed, |menu| {
                    menu.item(item(tr("messages.edit_embeds"), Self::edit_message_embeds))
                })
                .item(item(tr("messages.reply_2"), if main {
                    Self::start_reply_to_message
                } else {
                    Self::start_voice_reply
                }).disabled(!can_start_edit))
                .when(can_edit || can_delete, |menu| {
                    menu.separator()
                        .when(can_edit, |menu| {
                            menu.item(
                                item(tr("common.edit"), if main {
                                    Self::start_main_edit
                                } else {
                                    Self::start_voice_edit
                                }).disabled(!can_start_edit),
                            )
                        })
                        .when(can_delete, |menu| {
                            menu.item(item(tr("common.delete"), Self::confirm_delete_message)
                                .danger(true)
                                .disabled(!delete_enabled))
                        })
                })
        });

        self.show_context_menu(MenuKind::Message(id), popup, position, window, cx);
    }

    fn start_reply_to_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.live && self.editing_on(Surface::History).is_none() && self.message(id).is_some() {
            self.reply_to_message(id, window, cx);
        }
    }

    fn message_profile_target(&self, id: u64, surface: Surface) -> Option<ProfileTarget> {
        let message = self.message_on_surface(id, surface)?;
        Some(ProfileTarget::new(message.author_id.clone(), self.server_id_on_surface(surface)))
    }

    fn show_main_message_author(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.message_profile_target(id, Surface::History) {
            self.show_profile(target, window, cx);
        }
    }

    fn show_voice_message_author(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.message_profile_target(id, Surface::VoiceChat) {
            self.show_profile(target, window, cx);
        }
    }

    fn start_main_edit(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.start_message_edit(Surface::History, id, window, cx);
    }

    fn start_voice_edit(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.start_message_edit(Surface::VoiceChat, id, window, cx);
    }

    fn start_message_edit(&mut self, surface: Surface, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat_live(surface) || self.editing_on(surface).is_some() {
            return;
        }
        let (Some(channel), Some(message)) = (
            self.channel_id_on_surface(surface),
            self.message_on_surface(id, surface)
                .filter(|message| self.can_edit_message_text(message)),
        )
        else {
            return;
        };
        let channel = channel.to_owned();
        let content = message.content.clone();
        let has_other_content = !message.embeds.is_empty() || !message.media.is_empty();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(content)
                .auto_grow(1, 5)
        });
        cx.subscribe(
            &input,
            |_, _, event: &gpui_component::input::InputEvent, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    cx.notify();
                }
            },
        )
        .detach();
        input.focus_handle(cx).focus(window);
        self.message_edits.insert(channel, EditingMessage {
            id,
            input,
            pending: false,
            deleted: false,
            has_other_content,
            error: None,
        });
        if surface == Surface::History {
            self.notice = None;
        }
        cx.notify();
    }

    fn can_edit_message_text(&self, message: &Message) -> bool {
        message.kind == "text" && self.session.as_ref()
            .is_some_and(|session| session.user.id == message.author_id)
    }

    fn cancel_message_edit(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else { return; };
        if self.edit_pending(surface) {
            return;
        }
        if self.message_edits.remove(&channel).is_some() {
            self.draft_input(surface).focus_handle(cx).focus(window);
            cx.notify();
        }
    }

    fn submit_composer(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_on(surface).is_some() {
            self.save_message_edit(surface, window, cx);
        } else {
            self.send_message(surface, window, cx);
        }
    }

    fn save_message_edit(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(channel), Some(edit)) = (
            self.session.clone(),
            self.channel_id_on_surface(surface),
            self.editing_on(surface),
        ) else {
            return;
        };
        let content = edit.input.read(cx).value();
        let message = self.message_on_surface(edit.id, surface);
        if !edit.can_save(&content, self.chat_live(surface), message) {
            return;
        }
        let channel = channel.to_owned();
        let id = edit.id;
        let input_id = edit.input.entity_id();
        let content = content.to_string();
        edit.input.focus_handle(cx).focus(window);
        let edit = self.message_edits.get_mut(&channel).expect("edit was just read");
        edit.pending = true;
        edit.error = None;
        let api = self.api.clone();
        let account = self.account_revision;
        let window = window.window_handle();
        let request = self.runtime.spawn(async move {
            api.edit_message(&session, id, &content).await
        });
        // Saving belongs to the conversation even if its window is destroyed.
        cx.spawn(async move |this, cx| {
            let result = match request.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let focus = this.update(cx, |view, cx| {
                if view.account_revision != account {
                    return None;
                }
                let Some(edit) = view.message_edits.get_mut(&channel)
                    .filter(|edit| edit.input.entity_id() == input_id && edit.pending)
                else {
                    return None;
                };
                let focus = match result {
                    Ok(()) => {
                        let editor_focus = edit.input.focus_handle(cx);
                        view.message_edits.remove(&channel);
                        (view.channel_id_on_surface(surface) == Some(channel.as_str()))
                            .then(|| (editor_focus, view.draft_input(surface).focus_handle(cx)))
                    }
                    Err(error) => {
                        edit.pending = false;
                        edit.error = Some(error);
                        None
                    }
                };
                cx.notify();
                focus
            });
            if let Ok(Some((editor, draft))) = focus {
                let _ = window.update(cx, |_, window, _| {
                    if editor.is_focused(window) {
                        draft.focus(window);
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn mark_edit_deleted(&mut self, channel: &str, id: u64) {
        if let Some(edit) = self.message_edits.get_mut(channel).filter(|edit| edit.id == id) {
            edit.deleted = true;
            edit.pending = false;
            edit.error = None;
        }
    }

    pub(super) fn deleting_message(&self) -> Option<u64> {
        match self.modal.as_ref()?.content {
            ModalContent::DeleteMessage(id) => Some(id),
            _ => None,
        }
    }

    fn confirm_delete_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_delete_now(id) {
            self.open_modal(ModalContent::DeleteMessage(id), window, cx);
        }
    }

    fn delete_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(session)) = (self.deleting_message(), self.session.clone()) else {
            return;
        };
        if self.delete_pending {
            return;
        }
        if !self.can_delete_now(id) {
            self.close_modal(window, cx);
            return;
        }
        self.delete_pending = true;
        self.delete_error = None;
        cx.notify();

        let api = self.api.clone();
        let revision = self.channel_revision;
        let request = self
            .runtime
            .spawn(async move { api.delete_message(&session, id).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if revision != view.channel_revision {
                    return;
                }
                view.delete_pending = false;
                match result {
                    Ok(Ok(())) => {
                        view.close_modal(window, cx);
                    }
                    Ok(Err(error)) => {
                        view.delete_error =
                            Some(crate::locale::tf!("messages.delete", error = error))
                    }
                    Err(error) => {
                        view.delete_error =
                            Some(crate::locale::tf!("messages.delete", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn delete_message_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let pending = self.delete_pending;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(
                self.delete_error
                    .iter()
                    .cloned()
                    .map(|text| div().text_sm().text_color(colors.danger).child(text)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-message-delete")
                            .label(tr("common.cancel"))
                            .disabled(pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("confirm-message-delete")
                            .danger()
                            .label(if pending {
                                tr("messages.deleting")
                            } else {
                                tr("common.delete_2")
                            })
                            .disabled(pending || self.deleting_message().is_none_or(|id| !self.can_delete_now(id)))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.delete_message(window, cx)),
                            ),
                    ),
            )
    }
}

// One bounded, in-flow virtual row at each unknown edge. The six lightweight
// message silhouettes share the normal message gutters and themed geometry.
// No text, animation timer, media decoding or fake Message IDs are needed.
fn history_skeleton(
    older: bool,
    failed: bool,
    live: bool,
    history_view: HistoryView,
    account: u64,
    revision: u64,
    view: gpui::WeakEntity<Workspace>,
    visible: Rc<Cell<(bool, bool)>>,
    cx: &App,
) -> gpui::Div {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let radius = theme.radius;
    let avatar_radius = super::people::portrait_radius(px(32.), cx);
    let height = GAP_ROW_HEIGHTS.iter().sum::<f32>();
    let bar = |width: f32, alpha: f32| div().w(px(width)).max_w_full().h(px(9.))
        .flex_shrink_0().rounded(radius).bg(colors.muted_foreground.opacity(alpha));
    let panel = div().relative().flex().flex_col().w_full().min_w(px(0.))
        .h(px(height)).overflow_hidden();
    if failed || !live {
        // Keep the same extent so the retry UI does not jump while scrolling.
        // An offline/failed edge is not presented as an active loading state.
        return panel.items_center()
            .when(older, |panel| panel.justify_end().pb_3())
            .when(!older, |panel| panel.justify_start().pt_3())
            .child(
            Button::new(if older { "retry-older-gap" } else { "retry-newer-gap" })
                .ghost().label(if older { tr("messages.load_history") } else { tr("messages.retry_newer_history") })
                .disabled(!live)
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |workspace, cx| {
                        if workspace.account_revision != account || workspace.history(history_view).viewport_revision != revision {
                            return;
                        }
                        if older { workspace.load_older(history_view, cx); }
                        else { workspace.retry_newer_history(history_view, cx); }
                    });
                })
        );
    }
    let lines: [&[f32]; 6] = [
        &[184., 125.], &[244., 190., 218., 155.], &[220., 146., 182.],
        &[156., 235.], &[202., 264., 175., 130.], &[238., 171., 208.],
    ];
    panel.children(GAP_ROW_HEIGHTS.iter().enumerate().map(|(index, height)| {
        div().flex().items_start().gap_2().w_full().h(px(*height)).flex_shrink_0()
            .pl_4().pr(px(54.)).pt(px(10.))
            .child(div().size(px(32.)).flex_shrink_0().rounded(avatar_radius)
                .bg(colors.muted_foreground.opacity(0.14)))
            .child(div().flex().flex_col().gap_1().flex_1().min_w(px(0.))
                .child(bar([83., 112., 70., 95., 62., 105.][index], 0.26))
                .children(lines[index].iter().map(|width| bar(*width, 0.12))))
    })).child(canvas(|_, _, _| {}, move |bounds, _, window, _| {
        // A bottom-aligned list reports a sentinel rather than the actual
        // first visible item. Sample painted gap bounds, just like read rows.
        if bounds.intersects(&window.content_mask().bounds) {
            let (was_older, was_newer) = visible.get();
            visible.set((was_older || older, was_newer || !older));
        }
    }).absolute().inset_0())
}

/// Only native Postline invitation URIs are recognized automatically. Ordinary
/// URLs and mixed prose stay selectable and are never sent to another host.
fn native_invitation(content: &str) -> Option<String> {
    let value = content.trim();
    let suffix = value.strip_prefix("postline://invite/")?;
    if !(4..=32).contains(&suffix.len()) || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { return None; }
    postline_core::invite_identifier(value).ok().filter(|id| id.as_str() == suffix)
}

const INVITE_CARD_LIMIT: usize = 128;
const INVITE_CARD_IN_FLIGHT: usize = 4;

#[derive(Default)]
pub(super) struct InviteCards {
    entries: std::collections::HashMap<String, InviteCardEntry>,
}
struct InviteCardEntry {
    started: std::time::Instant,
    pending: bool,
    title: Option<String>,
    icon: Option<std::sync::Arc<gpui::RenderImage>>,
}
impl InviteCards {
    fn needs_request(&self, id: &str) -> bool {
        !self.entries.contains_key(id) && self.entries.values().filter(|entry| entry.pending).count() < INVITE_CARD_IN_FLIGHT
    }
}
impl Workspace {
    fn load_message_invitation(&mut self, identifier: String, account: u64, cx: &mut Context<Self>) {
        if self.account_revision != account || !self.invite_cards.needs_request(&identifier) { return; }
        let Some(session) = self.session.clone() else { return; };
        if self.invite_cards.entries.len() >= INVITE_CARD_LIMIT {
            let oldest = self.invite_cards.entries.iter().filter(|(_, entry)| !entry.pending)
                .min_by_key(|(_, entry)| entry.started).map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { return; };
            self.invite_cards.entries.remove(&oldest);
        }
        let started = std::time::Instant::now();
        self.invite_cards.entries.insert(identifier.clone(), InviteCardEntry {
            started, pending: true, title: None, icon: None,
        });
        let api = self.api.clone();
        let request_id = identifier.clone();
        let request = self.runtime.spawn(async move { api.preview_invite(&session, &request_id).await });
        cx.spawn(async move |view, cx| {
            let result = request.await.ok().and_then(Result::ok);
            let task = view.update(cx, |view, cx| {
                if view.account_revision != account { return None; }
                let entry = view.invite_cards.entries.get_mut(&identifier)?;
                entry.pending = false;
                entry.title = result.as_ref().map(|preview| preview.server_name.clone());
                let source = result.and_then(|preview| preview.server_icon)
                    .filter(|source| !source.is_empty() && view.api.is_same_origin_media(source));
                view.refresh_invitation_rows(&identifier, cx);
                source.map(|source| view.request_icon(source))
            }).ok().flatten();
            if let Some(task) = task {
                if let Ok(Some(icon)) = task.await {
                    let _ = view.update(cx, |view, cx| {
                        if view.account_revision != account { return; }
                        if let Some(entry) = view.invite_cards.entries.get_mut(&identifier).filter(|entry| entry.started == started) {
                            entry.icon = Some(icon);
                            view.refresh_invitation_rows(&identifier, cx);
                        }
                    });
                }
            }
        }).detach();
    }
    fn refresh_invitation_rows(&self, identifier: &str, cx: &mut Context<Self>) {
        for surface in [HistoryView::Main, HistoryView::VoiceChat] {
            let history = self.history(surface);
            for (index, message) in history.timeline.items().iter().enumerate() {
                if native_invitation(&message.content).as_deref() == Some(identifier) {
                    history.refresh_row(index);
                }
            }
        }
        cx.notify();
    }
}

fn invitation_card(identifier: String, id: u64, surface: Surface, workspace: &Workspace,
    view: gpui::WeakEntity<Workspace>, cx: &App) -> impl IntoElement {
    let colors = Theme::global(cx).colors;
    let account = workspace.account_revision;
    let entry = workspace.invite_cards.entries.get(&identifier);
    let name = entry.and_then(|entry| entry.title.clone()).unwrap_or_else(|| identifier.clone());
    let icon = entry.and_then(|entry| entry.icon.clone());
    div().flex().flex_col().gap_2().p_3().w(px(300.)).max_w_full()
        .rounded(Theme::global(cx).radius).border_1().border_color(colors.border)
        .bg(colors.sidebar)
        .child(div().text_xs().text_color(colors.muted_foreground).child(tr("invitations.card_title")))
        .child(div().flex().items_center().gap_2().min_w(px(0.))
            .child(div().size(px(36.)).flex_shrink_0().flex().items_center().justify_center()
                .rounded(super::people::portrait_radius(px(36.), cx)).bg(colors.secondary)
                .when(icon.is_none(), |body| body.child(crate::server_icons::action_icon(crate::server_icons::JOIN)))
                .when_some(icon, |body, icon| body.child(gpui::img(icon).id(("invite-icon", id)).size(px(36.)).object_fit(gpui::ObjectFit::Cover)
                        .rounded(super::people::portrait_radius(px(36.), cx)))))
            .child(div().flex_1().min_w(px(0.)).truncate().child(name)))
        .child(Button::new(("message-invite", id)).primary().w_full()
            .label(tr("invitations.card_open"))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = view.update(cx, |workspace, cx| {
                    if workspace.account_revision == account && workspace.modal.is_none()
                        && workspace.message_on_surface(id, surface).and_then(|message| native_invitation(&message.content)).as_ref() == Some(&identifier) {
                        workspace.open_external_invite(identifier.clone(), window, cx);
                    }
                });
            }))
}


fn message_row(
    view: &Entity<Workspace>,
    message: &Message,
    index: usize,
    surface: Surface,
    is_first_unread: bool,
    visible: Rc<Cell<Option<u64>>>,
    previews: super::media_scheduler::Row,
    cx: &App,
) -> AnyElement {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let bubbles = message.sticker_id.is_none() && !cx.global::<crate::appearance::themes::ThemeLibrary>().effective_ref().geometry.message_style.is_inline();
    let workspace = view.read(cx);
    let main = surface == Surface::History;
    let history_view = if main { HistoryView::Main } else { HistoryView::VoiceChat };
    let history = workspace.history(history_view);
    let items = history.timeline.items();
    let previous = index.checked_sub(1).and_then(|index| items.get(index));
    let time = message_time(message);
    let grouped = previous.is_some_and(|previous| {
        previous.author_id == message.author_id
            && previous
                .ts
                .zip(message.ts)
                .is_some_and(|(previous, current)| {
                    current
                        .checked_sub(previous)
                        .is_some_and(|gap| gap < GROUP_INTERVAL_MS)
                })
            && message_time(previous)
                .zip(time)
                .is_some_and(|(previous, current)| previous.date_naive() == current.date_naive())
    });
    let name = author_name(workspace, message, surface, cx);
    let invitation = native_invitation(&message.content);
    let selectable = !message.content.is_empty() && invitation.is_none();
    let invite_fetch = invitation.clone();
    let invite_account = workspace.account_revision;
    let replied_to = message
        .reply_to_id
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok());
    let reply_preview = replied_to.map(|target_id| {
        workspace
            .message_on_surface(target_id, surface)
            .map(|target| {
                let author = author_name(workspace, target, surface, cx);
                let snippet: String = target.content.chars().take(100).collect();
                if target.sticker_id.is_some() {
                    format!("{author}: {}", tr("picker.sticker"))
                } else {
                    format!("{author}: {snippet}")
                }
            })
            .unwrap_or_else(|| format!("#{}", target_id))
    });
    let revision = history.viewport_revision;
    let (text, text_layout) = selection::message_text(view, message, history_view, cx);
    let drag_view = view.downgrade();
    let id = message.id;
    let visibility_view = view.downgrade();
    let menu_view = view.downgrade();
    let row_view = menu_view.clone();
    let jump_view = menu_view.clone();
    let profile_view = menu_view.clone();
    let open_author = move |event: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
        let _ = profile_view.update(cx, |view, cx| {
            if let Some(target) = view.message_profile_target(id, surface) {
                view.show_mini_profile(target, super::controls::menu_position(event), window, cx);
            }
        });
    };
    let author_color = workspace.server_id_on_surface(surface).and_then(|id| {
        if workspace.server.as_ref().is_some_and(|active| active.id == id) {
            workspace.author_colors.get(&message.author_id)
        } else {
            workspace.server_cache.entries.get(id)?.author_colors.get(&message.author_id)
        }
    }).copied();
    let active = workspace.editing_on(surface).is_some_and(|edit| edit.id == id);
    let grouped_time = grouped.then(|| time.as_ref().map(|time| crate::locale::date(time, crate::locale::DateStyle::Time))).flatten();
    let timestamp = time.map(|time| {
        let format = if time.date_naive() == Local::now().date_naive() {
            crate::locale::DateStyle::Time
        } else {
            crate::locale::DateStyle::MessageDateTime
        };
        crate::locale::date(&time, format)
    });

    let row = div()
        .id(("message", id))
        .group("message-row")
        .relative()
        .flex()
        .items_start()
        .gap_2()
        .w_full()
        .pl_4()
        .pr(px(54.0))
        .pt(px(if grouped { 2.0 } else { 10.0 }))
        .pb(px(3.0))
        .when(active, |row| row.bg(colors.accent))
        .hover(|row| row.bg(colors.list_hover))
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            let _ = row_view.update(cx, |view, cx| {
                view.open_message_menu(id, surface, None, event.position, window, cx);
            });
        })
        .when(selectable, |row| {
            row.on_mouse_move(move |event, _, cx| {
                let _ = drag_view.update(cx, |view, cx| {
                    if view.history(history_view).viewport_revision == revision {
                        selection::extend_selection(view, history_view, id, &text_layout, event, cx);
                    }
                });
            })
        })
        .child(
            div()
                .id("message-avatar-profile")
                .w(px(32.))
                .flex_shrink_0()
                .relative()
                .when_some(grouped_time, |avatar, time| {
                    avatar.child(div().absolute().right_0().top_0().w(px(46.))
                        .text_right().text_size(px(10.))
                        .text_color(colors.muted_foreground).whitespace_nowrap()
                        .invisible().group_hover("message-row", |style| style.visible())
                        .child(time))
                })
                .when(!grouped, |avatar| {
                    avatar
                        .cursor_pointer()
                        .on_click(open_author.clone())
                        .child(workspace.person_avatar(
                            name,
                            workspace.author_avatar_source(
                                &message.author_id,
                                message.author_avatar_url.as_deref(),
                            ),
                            px(32.),
                            view.downgrade(),
                        ))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .when(!grouped, |body| {
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(("message-author", id))
                                    .link()
                                    .compact()
                                    .p_0()
                                    .min_w(px(0.0))
                                    .h_auto()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .when_some(author_color, |name, color| name.text_color(color))
                                            .child(name.to_owned()),
                                    )
                                    .tooltip(tr("common.profile"))
                                    .on_click(open_author),
                            )
                            .children(timestamp.map(|time| {
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(time)
                            })),
                    )
                })
                .child(
                    div()
                        .when(bubbles, |wrapper| wrapper.flex().items_start())
                    .child(div()
                        .min_w(px(0.)).max_w_full()
                        .when(bubbles, |body| {
                            body.bg(colors.muted).rounded(theme.radius).px_3().py_2()
                        })
                        .when_some(
                            replied_to.zip(reply_preview),
                            |body, (target_id, description)| {
                                body.child(
                                    Button::new(("message-reply", id))
                                        .ghost()
                                        .compact()
                                        .justify_start()
                                        .tooltip(tr("messages.jump_to_original_message"))
                                        .child(
                                            div()
                                                .min_w(px(0.0))
                                                .truncate()
                                                .text_xs()
                                                .text_color(colors.muted_foreground)
                                                .child(format!("↪ {description}")),
                                        )
                                        .on_click(move |_, _, cx| {
                                            let _ = jump_view.update(cx, |view, cx| {
                                                view.jump_in_history(history_view, target_id, cx);
                                            });
                                        }),
                                )
                            },
                        )
                        .when(selectable, |body| body.child(text))
                        .when_some(invitation, |body, identifier| {
                            body.child(invitation_card(identifier, id, surface, workspace, view.downgrade(), cx))
                        })
                        .children(message.media.iter().enumerate().map(|(index, media)| {
                            super::attachments::media_card(
                                media,
                                super::media_player::Location {
                                    surface,
                                    message: id,
                                    index,
                                },
                                view.downgrade(),
                                workspace,
                                previews.clone(),
                                cx,
                            )
                        }))
                        .children(message.sticker_id.as_deref().map(|id| {
                            super::chat_picker::render_sticker(id)
                        }))
                        .children(message.embeds.iter().enumerate().map(|(index, embed)| {
                            super::embeds::render_embed(
                                embed,
                                &format!("message-{id}-{index}"),
                                view.downgrade(),
                                Some((surface, id)),
                                Some(previews.clone()),
                            )
                        }))
                        .when(message.edited_at.is_some(), |body| {
                            body.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("messages.edited")),
                            )
                        })),
            ),
        )
        .child(message_toolbar(workspace, message, surface, menu_view, cx))
        .child(canvas(|_, _, _| {}, move |bounds, _, window, cx| {
            let viewport = window.content_mask().bounds;
            previews.observe_position(index, bounds, viewport);
            if let Some(identifier) = invite_fetch.as_ref().filter(|_| bounds.intersects(&viewport)) {
                if let Some(handle) = visibility_view.upgrade() {
                    let workspace = handle.read(cx);
                    if workspace.account_revision == invite_account && workspace.invite_cards.needs_request(identifier) {
                        let identifier = identifier.clone();
                        let weak = visibility_view.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = weak.update(cx, |workspace, cx| workspace.load_message_invitation(identifier, invite_account, cx));
                        });
                    }
                }
            }
            if !super::read_state::row_is_readable(bounds, viewport) {
                return;
            }
            if main {
                let Some(handle) = visibility_view.upgrade() else { return; };
                let workspace = handle.read(cx);
                if workspace.voice_chat.open && !workspace.layout_editor.editing() {
                    let popup = workspace.voice_chat_bounds(window);
                    let popup = Bounds::new(point(px(popup.x), px(popup.y)), size(px(popup.width), px(popup.height)));
                    // A partially covered conversation can still be read.
                    // Test its text column, excluding the avatar and action padding.
                    let mut reading = bounds.intersect(&viewport);
                    reading.origin.x += px(56.0);
                    reading.size.width = (reading.size.width - px(56.0)).clamp(px(0.0), px(160.0));
                    if popup.intersects(&reading) {
                        return;
                    }
                }
            }
            visible.set(Some(visible.get().map_or(id, |previous| previous.max(id))));
        }).absolute().inset_0());
    // GPUI ListState sizes each item from its root element. Ensure the root
    // takes the whole chat width, not the intrinsic width of the message text.
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .when(is_first_unread, |wrapper| {
            wrapper.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .text_color(colors.danger)
                    .child(div().flex_1().border_t_1().border_color(colors.danger))
                    .child(tr("messages.unread"))
                    .child(div().flex_1().border_t_1().border_color(colors.danger)),
            )
        })
        .child(row)
        .into_any_element()
}

pub(super) fn author_name<'a>(
    workspace: &'a Workspace,
    message: &'a Message,
    surface: Surface,
    cx: &'a App,
) -> &'a str {
    let user = &message.author_id;
    let scoped = match workspace.server_id_on_surface(surface) {
        Some(server) => workspace.server_author_name(server, user),
        None if surface == Surface::History => workspace.authors.get(user).map(String::as_str),
        None => None,
    };
    scoped.or_else(|| workspace.global_author_name(user, cx)).unwrap_or(user)
}

fn message_toolbar(
    workspace: &Workspace,
    message: &Message,
    surface: Surface,
    view: gpui::WeakEntity<Workspace>,
    cx: &App,
) -> impl IntoElement {
    use crate::server_icons as icons;
    let id = message.id;
    let revision = workspace.channel_revision;
    let account_revision = workspace.account_revision;
    let main = surface == Surface::History;
    let own = main && workspace.own_message(id).is_some();
    let writable = workspace.chat_live(surface) && !workspace.edit_pending(surface);
    let can_start_edit = writable && workspace.editing_on(surface).is_none();
    let colors = Theme::global(cx).colors;
    let action =
        |key: &'static str,
         label: &'static str,
         icon: &'static str,
         handler: fn(&mut Workspace, u64, &mut Window, &mut Context<Workspace>)| {
            let view = view.clone();
            super::controls::icon_action((key, id), label, icon)
                .when(key == "message-delete", |button| {
                    button.text_color(colors.danger)
                })
                .size(px(26.))
                .min_w(px(26.))
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if view.account_revision == account_revision
                            && (!main || view.channel_revision == revision)
                            && view.modal.is_none()
                            && view.message_on_surface(id, surface).is_some()
                        {
                            handler(view, id, window, cx);
                        }
                    });
                })
        };
    div()
        .id(("message-actions", id))
        .debug_selector(|| "message-actions".into())
        .absolute()
        .right_4()
        .top(px(-10.))
        .invisible()
        .group_hover("message-row", |style| style.visible())
        .flex()
        .flex_wrap()
        .max_w(gpui::relative(0.85))
        .items_center()
        .gap_1()
        .p_1()
        .rounded(Theme::global(cx).radius)
        .bg(colors.popover)
        .border_1()
        .border_color(colors.border)
        .child(action(
            "message-copy-id",
            tr("messages.copy_id"),
            icons::ID,
            |_, id, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(id.to_string())),
        ))
        .when(!message.content.is_empty(), |bar| {
            bar.child(action(
                "message-copy-text",
                tr("messages.copy_text"),
                icons::COPY,
                |view, id, _, cx| {
                    if let Some(message) = view.message(id).or_else(|| view.voice_chat.message(id)) {
                        cx.write_to_clipboard(ClipboardItem::new_string(message.content.clone()));
                    }
                },
            ))
        })
        .child(action(
            "message-reply",
            tr("messages.reply_2"),
            icons::REPLY,
            if main { Workspace::start_reply_to_message } else { Workspace::start_voice_reply },
        ).disabled(!can_start_edit))
        .child(action(
            "message-author",
            tr("messages.author_profile"),
            icons::PEOPLE,
            if main { Workspace::show_main_message_author } else { Workspace::show_voice_message_author },
        ))
        .when(workspace.can_edit_message_text(message), |bar| {
            bar.child(
                action(
                    "message-edit",
                    tr("common.edit"),
                    icons::EDIT,
                    if main { Workspace::start_main_edit } else { Workspace::start_voice_edit },
                )
                .disabled(!can_start_edit),
            )
        })
        .when(
            own && !message.embeds.is_empty() && workspace.can_create_embeds(),
            |bar| {
                bar.child(
                    action(
                        "message-edit-embed",
                        tr("messages.edit_embeds"),
                        icons::EMBED,
                        Workspace::edit_message_embeds,
                    )
                    .disabled(!writable),
                )
            },
        )
        .when(workspace.can_delete_message(message, surface), |bar| {
            bar.child(
                action(
                    "message-delete",
                    tr("common.delete"),
                    icons::TRASH,
                    Workspace::confirm_delete_message,
                )
                .disabled(!workspace.can_delete_now(id)),
            )
        })
}

pub(super) fn message_time(message: &Message) -> Option<DateTime<Local>> {
    let ts = i64::try_from(message.ts?).ok()?;
    DateTime::from_timestamp_millis(ts).map(|time| time.with_timezone(&Local))
}

#[cfg(test)]
mod tests {
    use super::valid_edit_content;
    use crate::workspace::MESSAGE_LIMIT;

    #[test]
    fn text_edits_count_characters_and_can_leave_existing_attachments_or_embeds() {
        let content = "я".repeat(MESSAGE_LIMIT);
        assert!(valid_edit_content(&content, false));
        assert!(!valid_edit_content(&format!("{content}я"), true));
        assert!(valid_edit_content(" \n", true));
        assert!(!valid_edit_content(" \n", false));
    }
}

#[cfg(test)]
mod invitation_card_tests {
    use super::native_invitation;
    #[test]
    fn recognizes_only_standalone_native_links() {
        assert_eq!(native_invitation("postline://invite/Jija").as_deref(), Some("Jija"));
        for value in ["Jija", "https://example.org/invite/Jija", "postline://invite/Jija?x=1",
            "join postline://invite/Jija", "postline://invite/Jija hello", "postline://invite/abc"] {
            assert!(native_invitation(value).is_none(), "{value}");
        }
    }
}
