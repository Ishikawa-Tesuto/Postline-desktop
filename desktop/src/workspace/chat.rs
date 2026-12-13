use super::menus::MenuKind;
use crate::ui::controls::Button;
use crate::ui::menu::{Item as PopupMenuItem, Menu as PopupMenu};
use std::{cell::Cell, rc::Rc, time::Duration};

use crate::locale::tr;
use chrono::{DateTime, Local};
use gpui::prelude::*;
use gpui::{
    actions, canvas, div, list_with_width, point, px, size, Bounds, Animation, AnimationExt, AnyElement, AnyView, App, ClipboardItem,
    Context, Entity, Focusable, KeyBinding, MouseButton, Pixels, Point, Window,
};
use gpui_component::scroll::{ScrollableElement, Scrollbar, ScrollbarShow};
use gpui_component::{
    Selectable,
    button::ButtonVariants,
    input::{Enter, Input, InputState, Paste},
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
const COMPACT_BUBBLE_WIDTH: f32 = 620.;

fn right_align_outgoing(width: Option<Pixels>) -> bool {
    width.is_some_and(|width| width <= px(COMPACT_BUBBLE_WIDTH))
}

const BUBBLE_EDGE: f32 = 16.;
const BUBBLE_AVATAR_COLUMN: f32 = 32.;
const BUBBLE_AVATAR_GAP: f32 = 8.;
const BUBBLE_MEDIA_PADDING: f32 = 12.;

fn composer_text_height(height: f32, preview_open: bool) -> Pixels {
    let reserved = if preview_open { 240. } else { 0. };
    px((height * 0.55 - reserved).clamp(64., 510.))
}

fn bubble_width_limit(chat_width: Pixels, on_right: bool, fraction: f32) -> Pixels {
    let avatar_gutter = if on_right { 0. } else { BUBBLE_AVATAR_COLUMN + BUBBLE_AVATAR_GAP };
    let gutter = px(BUBBLE_EDGE * 2. + avatar_gutter);
    ((chat_width - gutter) * fraction).max(px(1.))
}

fn fit_media_bubble(preferred: Pixels, chat_width: Option<Pixels>, on_right: bool) -> Pixels {
    chat_width.map_or(preferred, |chat| preferred.min(bubble_width_limit(chat, on_right, 0.96)))
}

// The measured text must receive the inner width, not the outer bubble width.
// This also applies to captions next to an attachment and optimistic messages.
fn bubble_text_limit(
    chat_width: Option<Pixels>, on_right: bool, media_width: Option<Pixels>, padding: Pixels,
) -> Option<Pixels> {
    media_width.or_else(|| chat_width.map(|width| bubble_width_limit(width, on_right, 0.88)))
        .map(|width| (width - padding * 2.).max(px(1.)))
}

fn animate_send(
    row: impl IntoElement + Styled + 'static,
    nonce: Option<&str>,
    workspace: &Workspace,
    cx: &App,
) -> AnyElement {
    let Some((nonce, started)) = nonce.and_then(|nonce| {
        workspace.recent_sends.iter().find(|(recent, _)| recent == nonce)
    }).filter(|_| cx.global::<AppearancePreferences>().options.animate_modals) else {
        return row.into_any_element();
    };
    let duration = Duration::from_millis(crate::ui::motion::duration_ms(
        cx, crate::appearance::themes::MotionKind::Panels, 190,
    ));
    let started = *started;
    if started.elapsed() >= duration {
        return row.into_any_element();
    }
    row.with_animation(
        gpui::SharedString::from(format!("send-entrance-{nonce}")),
        Animation::new(duration),
        move |row, _| {
            let time = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.);
            let remaining = (1. - time).powi(3);
            // A relative offset moves the row without changing its measured height.
            row.relative().top(px(22. * remaining)).opacity(1. - 0.65 * remaining)
        },
    ).into_any_element()
}

actions!(postline_chat, [SubmitChat, CancelEdit, PasteChatAttachment, ReplyToLatest, EditLatest, CompleteChatCommand]);

pub(crate) fn init(cx: &mut App) {
    cx.set_global(gpui::InlineTextImages(super::chat_picker::inline_emoji_images));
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
        KeyBinding::new("tab", CompleteChatCommand, Some("(PostlineComposer && ChatCommandSuggestions) > Input")),
        KeyBinding::new("ctrl-up", ReplyToLatest, Some("PostlineComposer > Input")),
        KeyBinding::new("ctrl-shift-up", EditLatest, Some("PostlineComposer > Input")),
        KeyBinding::new("escape", CancelEdit, Some("PostlineComposer > Input")),
        KeyBinding::new("ctrl-v", PasteChatAttachment, Some(selection::CONTEXT)),
        KeyBinding::new("cmd-v", PasteChatAttachment, Some(selection::CONTEXT)),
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
            .when(crate::appearance::wallpaper::enabled(cx), |bar| {
                bar.bg(crate::appearance::wallpaper::Region::Toolbar.surface(cx))
            })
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
                    .child(channel_title(voice_room.unwrap_or(channel), cx).font_weight(gpui::FontWeight::BOLD))
                    .children(channel.topic.as_ref().map(|topic| {
                        let text = topic.clone();
                        div()
                            .id("channel-topic")
                            .tooltip(move |window, cx| {
                                crate::ui::popup::tooltip(text.clone(), window, cx)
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
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        icon_button("dm-back-to-friends", tr("common.back"), crate::server_icons::BACK)
                            .size(px(28.))
                            .p_0()
                            .flex_shrink_0()
                            .on_click(cx.listener(|view, _, window, cx| {
                                if view.session.is_some() && view.server.is_none() && view.modal.is_none() {
                                    view.show_home(window, cx);
                                }
                            })),
                    )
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
                                    .tooltip(move |window, cx| crate::ui::popup::tooltip(tr("common.profile"), window, cx))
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
                    .when_some(voice_room, |tools, room| {
                        let room = room.clone();
                        tools.child(super::controls::icon_action(
                            "voice-stage-chat", self.voice_chat_action(&room), crate::server_icons::CHAT,
                        ).selected(self.voice_chat_open_for(&room))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.toggle_floating_voice_chat(room.clone(), window, cx);
                            })))
                    })
                    .when(voice_room.is_some() && !self.stream_view_valid(cx), |tools| tools.child(self.voice_fullscreen_button(window, cx)))
                    .child(self.conversation_tools(if voice_room.is_some() { width - 44. } else { width }, window, cx)),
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
                .when(self.voice.channel_id.as_deref() == Some(&room.id), |area| {
                    area.children(self.voice.video_error.iter().cloned().map(|text| notice(text, colors.danger)))
                })
                .child(self.voice_stage(room, width, cx));
        }

        let drop_channel = channel.id.clone();
        area.on_drop(cx.listener(move |view, paths: &gpui::ExternalPaths, _, cx| {
            view.drop_attachment_paths(Surface::History, drop_channel.clone(), paths, cx);
        }))
            .when(self.live && self.history.timeline.items().is_empty() && !self.history.has_older() && !self.history.browsing_history()
                && self.history_outgoing(HistoryView::Main, cx).is_empty(), |area| {
                area.child(
                    div()
                        .p_4()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("messages.no_messages_yet")),
                )
            })
            .when(self.direct_call_shows_video(&channel.id), |area| {
                area.children(self.voice_video_panel(cx))
                    .children(self.voice.video_error.iter().cloned().map(|text| notice(text, colors.danger)))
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
            .child(self.outgoing_panel(&channel.id, HistoryView::Main, self.live, cx))
            .child(self.composer(Surface::History, &channel.id, width, f32::from(window.viewport_size().height), cx))
    }

    /// Local outgoing messages are virtual history rows, not server messages.
    pub(super) fn history_outgoing(&self, history_view: HistoryView, _cx: &App) -> &[super::drafts::Outgoing] {
        if self.history(history_view).browsing_history() {
            return &[];
        }
        self.history_channel_id(history_view).and_then(|id| self.outbox.get(id))
            .map(Vec::as_slice).unwrap_or_default()
    }

    /// Show unacknowledged messages above the composer. The outbox is sized
    /// to its contents: a scrollable with only `max_h` expands to that maximum
    /// even for a single row, creating a large empty area in the chat.
    pub(super) fn outgoing_panel(
        &self,
        channel_id: &str,
        history_view: HistoryView,
        _live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.history_outgoing(history_view, cx).is_empty() {
            return div().into_any_element();
        }
        let entries = self.outbox.get(channel_id).cloned().unwrap_or_default();
        if entries.is_empty() { return div().into_any_element(); }
        let surface = match history_view { HistoryView::Main => Surface::History, HistoryView::VoiceChat => Surface::VoiceChat };
        let history = self.history(history_view);
        let width = history.list.viewport_bounds().size.width;
        let media = self.media_scheduler.batch(surface);
        let view = cx.entity();
        let visible = Rc::new(Cell::new(None));
        let count = entries.len();
        let panel = div().id("outgoing-history-panel").w_full().flex_shrink_0().flex().flex_col()
            .overflow_hidden().children(entries.iter().enumerate().filter_map(|(index, entry)| {
                let message = outgoing_message(self, history_view, entry)?;
                Some(message_row(&view, self, &message, history.timeline.items().len() + index, surface,
                    (width > px(0.)).then_some(width), false, visible.clone(), media.row(), Some(entry), None, cx))
            }));
        // Do not move the reader to the latest history on send. Keep the
        // optimistic rows in a bounded panel until the newest page is reached.
        if count > 3 || entries.iter().any(|entry| !entry.media.is_empty()) {
            panel.max_h(px(240.)).overflow_y_scrollbar().into_any_element()
        } else { panel.into_any_element() }
    }

    pub(super) fn chat_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("chat-history")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .relative()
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
        history.sync_outgoing_rows(self.history_outgoing(history_view, cx));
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
        let drag_zones = super::history_drag::DragZones::default();
        let row_zones = drag_zones.clone();
        let overlap = history.composer_overlap;
        let scrollbar = Scrollbar::vertical(&super::history::HistoryScrollbar(state.clone(), overlap))
            .scrollbar_show(ScrollbarShow::Always);
        let row_count = state.item_count();
        let timeline = list_with_width(state, move |index, width, _, cx| {
            let row = row_view.upgrade().and_then(|handle| {
                let workspace = handle.read(cx);
                let history = workspace.history(history_view);
                match history.row(index)? {
                    HistoryRow::Message(message_index) => {
                        let message = history.timeline.items().get(message_index)?;
                        Some(message_row(&handle, workspace, message, message_index, surface, width, unread == Some(message.id), row_sample.clone(), row_media.row(), None, Some(&row_zones), cx))
                    }
                    HistoryRow::Outgoing(outgoing_index) => {
                        let entry = workspace.history_outgoing(history_view, cx).get(outgoing_index)?;
                        let message = outgoing_message(workspace, history_view, entry)?;
                        Some(message_row(&handle, workspace, &message, history.timeline.items().len() + outgoing_index,
                            surface, width, false, row_sample.clone(), row_media.row(), Some(entry), Some(&row_zones), cx))
                    }
                    edge => {
                        let older = edge == HistoryRow::OlderGap;
                        let failed = if older { history.older_failed() } else { history.newer_failed() };
                        Some(row_zones.protect(div().relative().child(history_skeleton(older, failed, live, history_view, account, revision,
                            row_view.clone(), edge_sample.clone(), cx))).into_any_element())
                    }
                }
            }).unwrap_or_else(|| div().into_any_element());
            // GPUI excludes list padding from max_offset_for_scrollbar. Give
            // the final row the inset so wheel, drag and thumb agree.
            if index + 1 == row_count && overlap > px(0.) {
                div().w_full().pb(overlap).child(row).into_any_element()
            } else {
                row
            }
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
            .on_action(cx.listener(move |view, _: &PasteChatAttachment, window, cx| {
                if !view.selection_focus(history_view).is_focused(window)
                    || view.session.is_none()
                    || view.modal.is_some()
                    || view.image_viewer.is_some()
                    || view.media_player.as_ref().is_some_and(|player| player.expanded)
                    || view.mini_profile.is_some()
                    || view.inbox.visible()
                    || view.context_menu.as_ref().is_some_and(|menu| !menu.closing())
                    || view.panel_drag.is_some()
                    || view.layout_editor.editing()
                    || view.edit_pending(surface)
                {
                    return;
                }
                let Some(channel) = view.channel_id_on_surface(surface) else { return };
                if surface == Surface::History && view.voice_room_for_chat(channel).is_some() {
                    return;
                }
                view.composer_input(surface).focus_handle(cx).focus(window);
                view.paste_chat_attachment(surface, window, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    if view.history_mut(history_view).selection.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    if view.finish_history_drag(history_view, window, cx) { cx.stop_propagation(); }
                    view.finish_selection_drag(history_view);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.finish_history_drag(history_view, window, cx);
                    view.finish_selection_drag(history_view);
                }),
            )
            .on_mouse_down(MouseButton::Middle, cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                view.start_history_drag(history_view, event.position.y, MouseButton::Middle);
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
            // Extend only the paint area beneath the composer. Matching row
            // padding keeps the last message and scroll range above the field.
            .child(div().absolute().top_0().left_0().right_0().bottom(-overlap)
                .flex().flex_col().child(timeline))
            .child(scrollbar)
            .child(self.history_wheel_mask(history_view, drag_zones, cx))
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
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let bash = crate::appearance::themes::bash::active(cx);
        let add_attachment = |cx: &mut Context<Self>| super::controls::icon_action(
                "compose-add",
                tr("attachments.add"),
                crate::server_icons::ADD,
            )
            .debug_selector(|| "compose-add".into())
            .size(px(30.))
            .min_w(px(30.))
            .mt(px(3.))
            .on_click(cx.listener(
                move |view, event, window, cx| {
                    view.open_composer_menu(
                        surface,
                        super::controls::menu_position(event),
                        window,
                        cx,
                    )
                },
            ));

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
        let preview_available = !editing && self.plugins.message_preview_enabled();
        let can_preview = preview_available && self.has_message_preview(channel, &content);
        let preview_open = can_preview && self.message_preview_open(surface, channel);
        let preview_channel = channel.to_owned();
        let limit_height = composer_text_height(height, preview_open);
        let prompt_color = crate::appearance::themes::bash::prompt_color(Theme::global(cx).mode.is_dark());
        let suggest_commands = !editing && super::chat_commands::has_suggestions(&content);
        let attachments = !editing && !preview_open && self.attachment_count(channel) > 0;
        let embeds = !editing && self.embed_drafts.contains_key(channel);
        let radius = Theme::global(cx).radius;
        let corner = px(crate::ui::corner_inset(f32::from(radius)));
        let extra_controls = editing || reply.is_some() || attachments || embeds;
        let shared_backing = extra_controls || preview_open || bash || count >= 1800;
        let history_view = if surface == Surface::VoiceChat { HistoryView::VoiceChat } else { HistoryView::Main };
        let has_notice = if surface == Surface::VoiceChat { self.voice_chat.error.is_some() } else { self.notice.is_some() };
        let separate_panel = has_notice || (self.history_outgoing(history_view, cx).is_empty()
            && self.outbox.get(channel).is_some_and(|entries| !entries.is_empty()));
        let previous_overlap = self.history(history_view).composer_overlap;
        let workspace = cx.weak_entity();
        let mut key_context = composer_key_context(cx);
        if suggest_commands { key_context.add("ChatCommandSuggestions"); }
        div()
            .id("chat-composer")
            .key_context(key_context)
            .on_action(cx.listener(move |view, _: &CompleteChatCommand, window, cx| {
                view.complete_chat_command(surface, window, cx);
                cx.stop_propagation();
            }))
            // Capture the standard input action before gpui-component consumes
            // it. This keeps keyboard and dispatched paste actions on one path.
            .capture_action(cx.listener(move |view, _: &Paste, window, cx| {
                if view.composer_input(surface).focus_handle(cx).is_focused(window) {
                    view.paste_chat_attachment(surface, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(move |view, _: &SubmitChat, window, cx| {
                view.submit_composer(surface, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |view, _: &ReplyToLatest, window, cx| {
                view.latest_message_action(surface, false, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |view, _: &EditLatest, window, cx| {
                view.latest_message_action(surface, true, window, cx);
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
            .relative()
            .flex_shrink_0()
            .gap_2()
            .mx_4()
            .mt(px(8.))
            .mb_3()
            .occlude()
            // Keep the command menu and input as separate rounded surfaces.
            // Plain text controls (reply, edit, counter) need a common backing.
            .when(shared_backing, |panel| panel.bg(colors.background).rounded(radius))
            .overflow_hidden()
            .when(extra_controls, |panel| panel.pt(corner))
            .when(count >= 1800, |panel| panel.pb(corner))
            .child(canvas(|_, _, _| {}, move |bounds, _, window, cx| {
                let overlap = if separate_panel { px(0.) } else { bounds.size.height + px(8.) };
                if overlap != previous_overlap {
                    let workspace = workspace.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = workspace.update(cx, |view, cx| {
                            view.history_mut(history_view).composer_overlap = overlap;
                            cx.notify();
                        });
                    });
                }
            }).absolute().inset_0())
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
                    .when(attachments, |composer| composer.child(self.attachment_strip(channel, cx)))
                    .when(embeds, |composer| composer.child(self.embed_draft_strip(surface, channel, cx)))
                    .when(preview_open, |composer| {
                        composer.child(self.message_preview_panel(surface, channel, &content, cx))
                    })
            })
            .when(suggest_commands, |composer| {
                composer.child(self.command_suggestions(surface, channel, &content, cx))
            })
            .when(bash, |composer| {
                let user = self.display_user().map_or("user", |u| u.username.as_str());
                let path = self.channel.as_ref().filter(|c| c.id == channel)
                    .or_else(|| self.channels.iter().find(|c| c.id == channel))
                    .map_or("voice", |c| c.name.as_str());
                composer.gap_1().border_t_1().border_color(colors.border)
                    .child(crate::appearance::themes::bash::prompt(user, path, colors.foreground, colors.link, 1.))
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_1()
                    .min_w(px(0.))
                    .min_h(px(46.))
                    .overflow_hidden()
                    .px_2()
                    .py_1()
                    .rounded(Theme::global(cx).radius)
                    .map(|bar| {
                        let design = crate::appearance::themes::ConversationDesign::current(cx);
                        let fill = crate::appearance::wallpaper::Region::Composer.tint(
                            design.glossy_fill(colors.muted, 0.16), cx,
                        );
                        let bar = bar.bg(fill).when(!editing, |row| row.child(add_attachment(cx)));
                        design.composer(bar, if bash { prompt_color } else { colors.primary }, colors.border.opacity(0.65), 1.)
                    })
                    .child(
                        // Let GPUI wrap the draft at the actual column width. The editor
                        // fills this bounded box and owns the only live scroll position.
                        div().relative().flex_1().min_w(px(0.)).min_h(px(36.)).max_h(limit_height)
                            .overflow_hidden()
                            .child(div().invisible().w_full().whitespace_normal()
                                .text_size(gpui::rems(1.)).line_height(gpui::rems(1.25))
                                .py(px(8.)).pl(px(4.)).pr(px(14.))
                                .child(if content.ends_with('\n') { format!("{content} ").into() } else { content.clone() }))
                            .child(div().absolute().inset_0().child(
                                Input::new(input).appearance(false).focus_bordered(false).disabled(pending)
                                    .h(gpui::relative(1.)).px(px(4.)).py(px(8.)).text_size(gpui::rems(1.))
                            ))
                    )
                    .when(!editing && width >= 340., |row| row.child(
                        Button::new("compose-stickers").ghost().compact().size(px(28.)).p_0().mt(px(4.))
                            .disabled(pending)
                            .child(super::controls::ActionGlyph(crate::server_icons::STICKER))
                            .tooltip(tr("picker.stickers"))
                            .on_click(cx.listener(move |view, event, window, cx| {
                                view.open_picker_tab(surface, None, true, super::controls::menu_position(event), window, cx);
                            })),
                    ))
                    .child(
                        Button::new("compose-picker").ghost().compact().size(px(28.)).p_0().mt(px(4.))
                            .disabled(pending)
                            .child(super::controls::ActionGlyph(crate::server_icons::EMOJI))
                            .tooltip(tr("picker.open"))
                            .on_click(cx.listener(move |view, event, window, cx| {
                                view.open_chat_picker(surface, None, super::controls::menu_position(event), window, cx);
                            })),
                    )
                    .when(preview_available, |row| row.child(
                        super::controls::icon_action(
                            "toggle-message-preview",
                            tr("messages.preview"),
                            crate::server_icons::EYE,
                        )
                        .size(px(30.)).min_w(px(30.)).mt(px(3.))
                        .disabled(!can_preview).selected(preview_open)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.toggle_message_preview(surface, &preview_channel, window, cx);
                        })),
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
                    })
                    .when(!shared_backing, |bar| {
                        div().rounded(radius).bg(colors.background).child(bar)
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

    pub(super) fn message_on_surface(&self, id: u64, surface: Surface) -> Option<&Message> {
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
        if session.user.id == message.author_id && !message.is_system_membership() { return true; }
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
        let channel = message.channel_id.clone();
        let view = cx.entity().downgrade();
        let item =
            |label: &'static str, icon,
             action: fn(&mut Workspace, u64, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                let channel = channel.clone();
                PopupMenuItem::new(label).symbol(icon).on_click(move |_, window, cx| {
                    let view = view.clone();
                    let channel = channel.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.account_revision == account_revision
                                && (!main || revision == view.channel_revision)
                                && view.channel_id_on_surface(surface) == Some(channel.as_str())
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
            menu.min_w(px(256.0))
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
                        item(tr("messages.copy_selection"), crate::server_icons::COPY, match history_view {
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
                    menu.item(PopupMenuItem::new(tr("messages.copy_text")).symbol(crate::server_icons::COPY).on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                        },
                    ))
                })
                .item(
                    PopupMenuItem::new(tr("messages.copy_id")).symbol(crate::server_icons::ID).on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()));
                    }),
                )
                .when(!message.is_system_membership(), |menu| {
                    let label = if self.is_saved_message(surface, id) {
                        tr("chat_tools.remove_saved")
                    } else {
                        tr("chat_tools.save_message")
                    };
                    menu.item(item(label, crate::server_icons::BOOKMARK, if main {
                        |view, id, _, cx| view.toggle_saved_message(Surface::History, id, cx)
                    } else {
                        |view, id, _, cx| view.toggle_saved_message(Surface::VoiceChat, id, cx)
                    }))
                })
                .when(!message.is_system_membership(), |menu| {
                    menu.item(item(tr("messages.add_reaction"), crate::server_icons::EMOJI, if main {
                        Self::react_to_main_message
                    } else {
                        Self::react_to_voice_message
                    }).disabled(!self.chat_live(surface)))
                })
                .when(main && own && has_embeds && can_write && can_embed, |menu| {
                    menu.item(item(tr("messages.edit_embeds"), crate::server_icons::EMBED, Self::edit_message_embeds))
                })
                .when(!message.is_system_membership(), |menu| {
                    menu.item(item(tr("messages.reply_2"), crate::server_icons::REPLY, if main {
                        Self::start_reply_to_message
                    } else {
                        Self::start_voice_reply
                    }).disabled(!can_start_edit))
                })
                .when(can_edit || can_delete, |menu| {
                    menu.separator()
                        .when(can_edit, |menu| {
                            menu.item(
                                item(tr("common.edit"), crate::server_icons::EDIT, if main {
                                    Self::start_main_edit
                                } else {
                                    Self::start_voice_edit
                                }).disabled(!can_start_edit),
                            )
                        })
                        .when(can_delete, |menu| {
                            menu.item(item(tr("common.delete"), crate::server_icons::TRASH, Self::confirm_delete_message)
                                .danger(true)
                                .disabled(!delete_enabled))
                        })
                })
        });

        self.show_context_menu(MenuKind::Message(id), popup, position, window, cx);
    }

    fn react_to_main_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_chat_picker(Surface::History, Some(id), window.mouse_position(), window, cx);
    }

    fn react_to_voice_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_chat_picker(Surface::VoiceChat, Some(id), window.mouse_position(), window, cx);
    }

    fn latest_message_action(&mut self, surface: Surface, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chat_live(surface) || self.editing_on(surface).is_some() { return; }
        let history = match surface {
            Surface::History => HistoryView::Main,
            Surface::VoiceChat => HistoryView::VoiceChat,
            Surface::Inbox => return,
        };
        let history = self.history(history);
        if history.browsing_history() { return; }
        let latest = history.timeline.items().iter().rev().find(|message| {
            if edit { self.can_edit_message_text(message) } else { !message.is_system_membership() }
        }).map(|message| message.id);
        if let Some(id) = latest {
            if edit {
                self.start_message_edit(surface, id, window, cx);
            } else if surface == Surface::VoiceChat {
                self.start_voice_reply(id, window, cx);
            } else {
                self.start_reply_to_message(id, window, cx);
            }
        }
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
                .multi_line(true)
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
        } else if !self.prepare_chat_command(surface, window, cx) {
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
    view: gpui::WeakEntity<Workspace>, pending: bool, cx: &App) -> impl IntoElement {
    let colors = Theme::global(cx).colors;
    let account = workspace.account_revision;
    let entry = workspace.invite_cards.entries.get(&identifier);
    let name = entry.and_then(|entry| entry.title.clone()).unwrap_or_else(|| identifier.clone());
    let icon = entry.and_then(|entry| entry.icon.clone());
    div().flex().flex_col().gap_2().p_3().w(px(300.)).max_w_full()
        .overflow_hidden()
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
            .disabled(pending)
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


fn grouped_messages(earlier: &Message, later: &Message) -> bool {
    !earlier.is_system_membership() && !later.is_system_membership()
        && earlier.author_id == later.author_id
        && earlier.ts.zip(later.ts).is_some_and(|(earlier, later)| {
            later.checked_sub(earlier).is_some_and(|gap| gap < GROUP_INTERVAL_MS)
        })
        && message_time(earlier).zip(message_time(later)).is_some_and(|(earlier, later)| {
            earlier.date_naive() == later.date_naive()
        })
}

// Nonces already contain the creation time in nanoseconds. Retrying the
// same nonce preserves the optimistic timestamp and grouping.
fn outgoing_timestamp(nonce: &str) -> Option<u64> {
    let nanos = u128::from_str_radix(nonce.strip_prefix('p')?.split('_').next()?, 16).ok()?;
    u64::try_from(nanos / 1_000_000).ok()
}

fn outgoing_message(workspace: &Workspace, history_view: HistoryView, entry: &super::drafts::Outgoing) -> Option<Message> {
    let user = &workspace.session.as_ref()?.user;
    Some(Message {
        // Local display model only. The row is keyed by nonce, and server
        // actions, read receipts and selection are disabled until confirmed.
        id: 0,
        channel_id: workspace.history_channel_id(history_view)?.to_owned(),
        author_id: user.id.clone(),
        author_avatar_url: user.avatar_url.clone(),
        client_nonce: Some(entry.nonce.clone()),
        content: entry.content.clone(),
        embeds: entry.embeds.clone(),
        kind: "text".into(),
        sticker_id: entry.sticker_id.clone(),
        media: entry.media.clone(),
        ts: outgoing_timestamp(&entry.nonce),
        edited_at: None,
        reply_to_id: entry.reply_to.map(|id| id.to_string()),
    })
}

fn outgoing_failure(
    view: &Entity<Workspace>, channel: &str, entry: &super::drafts::Outgoing,
    live: bool, cx: &App,
) -> impl IntoElement {
    let colors = Theme::global(cx).colors;
    let retry_view = view.downgrade();
    let discard_view = retry_view.clone();
    let retry_channel = channel.to_owned();
    let discard_channel = retry_channel.clone();
    let retry_nonce = entry.nonce.clone();
    let discard_nonce = retry_nonce.clone();
    div().flex().flex_col().min_w(px(0.)).max_w_full().gap_1()
        .child(div().text_xs().text_color(colors.danger)
            .child(entry.error.clone().unwrap_or_else(|| tr("messages.could_not_send").to_string())))
        .child(div().flex().flex_wrap().gap_1()
            .child(Button::new("retry-bubble").ghost().compact().label(tr("common.retry"))
                .disabled(!live).on_click(move |_, _, cx| {
                    let _ = retry_view.update(cx, |view, cx| view.retry_outgoing(&retry_channel, &retry_nonce, cx));
                }))
            .child(Button::new("discard-bubble").ghost().compact().label(tr("messages.discard"))
                .on_click(move |_, _, cx| {
                    let _ = discard_view.update(cx, |view, cx| view.discard_outgoing(&discard_channel, &discard_nonce, cx));
                })))
}

fn message_row(
    view: &Entity<Workspace>,
    workspace: &Workspace,
    message: &Message,
    index: usize,
    surface: Surface,
    chat_width: Option<Pixels>,
    is_first_unread: bool,
    visible: Rc<Cell<Option<u64>>>,
    previews: super::media_scheduler::Row,
    outgoing: Option<&super::drafts::Outgoing>,
    drag_zones: Option<&super::history_drag::DragZones>,
    cx: &App,
) -> AnyElement {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    use crate::appearance::themes::ConversationDesign;
    let geometry = &cx.global::<crate::appearance::themes::ThemeLibrary>().effective_ref().geometry;
    let design = geometry.design;
    let bubbles = !geometry.message_style.is_inline();
    let bash = design == ConversationDesign::Bash;
    let clock = !bubbles && design.time_column();
    let compact_actions = outgoing.is_none() && compact_message_actions(chat_width);
    let compact = clock && chat_width.is_some_and(|width| width < px(320.));
    let bubble_surface = bubbles && message.sticker_id.is_none();
    let main = surface == Surface::History;
    let history_view = if main { HistoryView::Main } else { HistoryView::VoiceChat };
    let history = workspace.history(history_view);
    let overlap = if drag_zones.is_some() { history.composer_overlap } else { px(0.) };
    let items = history.timeline.items();
    let local = outgoing.is_some();
    let reactions_channel = (!local).then(|| message.channel_id.clone());
    let sending = outgoing.is_some_and(|entry| entry.sending);
    let entries = if local && history.browsing_history() {
        workspace.outbox.get(&message.channel_id).map(Vec::as_slice).unwrap_or_default()
    } else { workspace.history_outgoing(history_view, cx) };
    let local_neighbor = |index: usize| index.checked_sub(items.len())
        .and_then(|index| entries.get(index))
        .and_then(|entry| outgoing_message(workspace, history_view, entry));
    let previous_local = index.checked_sub(1).and_then(&local_neighbor);
    let next_local = local_neighbor(index + 1);
    let previous = if local && history.browsing_history() { previous_local.as_ref() } else {
        index.checked_sub(1).and_then(|index| items.get(index)).or(previous_local.as_ref())
    };
    let next = items.get(index + 1).or(next_local.as_ref());
    let time = message_time(message);
    let grouped = previous.is_some_and(|previous| grouped_messages(previous, message));
    let group_continues = next.is_some_and(|next| grouped_messages(message, next));
    let own_bubble = bubbles && workspace.display_user()
        .is_some_and(|user| user.id == message.author_id);
    let bubble_on_right = own_bubble && right_align_outgoing(chat_width);
    let avatar_at_end = bubbles && design != ConversationDesign::Prism;
    let show_avatar = !bubble_on_right && if avatar_at_end { !group_continues } else { !grouped };
    let joined = !bubbles && matches!(design, ConversationDesign::Atelier | ConversationDesign::Timeline | ConversationDesign::Notebook);
    let new_day = time.is_some_and(|time| {
        previous.and_then(message_time).is_none_or(|previous| previous.date_naive() != time.date_naive())
    });
    let day_label = time.filter(|_| new_day)
        .map(|time| crate::locale::date(&time, crate::locale::DateStyle::Date));
    if message.is_system_membership() {
        let id = message.id;
        let name = author_name(workspace, message, surface, cx);
        let actor = if name == message.author_id && !message.content.trim().is_empty() {
            message.content.trim()
        } else {
            name
        };
        let label = tr(if message.kind == "system_join" { "messages.system_join" } else { "messages.system_leave" });
        let (prefix, suffix) = label.split_once("{name}").unwrap_or(("", label));
        let profile_view = view.downgrade();
        let menu_view = view.downgrade();
        let author = Button::new(("system-message-author", id)).link().compact()
            .p_0().min_w(px(0.)).h_auto()
            .child(div().min_w(px(0.)).truncate().child(actor.to_owned()))
            .tooltip(tr("common.profile"))
            .on_click(move |event, window, cx| {
                let _ = profile_view.update(cx, |view, cx| {
                    if let Some(target) = view.message_profile_target(id, surface) {
                        view.show_mini_profile(target, super::controls::menu_position(event), window, cx);
                    }
                });
            });
        return div().relative().w_full().min_w(px(0.)).flex().flex_col()
            .when_some(day_label, |wrapper, label| {
                wrapper.child(design.day(label,colors.muted,colors.primary,colors.muted_foreground,theme.radius, |badge| badge))
            })
            .child(div().id(("system-message", id)).w_full().min_w(px(0.)).flex().items_center().justify_center()
                .when_some(drag_zones, |row, zones| zones.protect(row))
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    let _ = menu_view.update(cx, |view, cx| {
                        view.open_message_menu(id, surface, None, event.position, window, cx);
                    });
                })
                .gap_2().px_4().py_2().text_sm().text_color(colors.muted_foreground)
                .child(div().flex_shrink_0().child(crate::server_icons::action_icon(
                    if message.kind == "system_join" { crate::server_icons::JOIN } else { crate::server_icons::BACK }
                ).size(px(14.))))
                .child(div().flex().min_w(px(0.)).items_center()
                    .when(!prefix.is_empty(), |row| row.child(div().whitespace_nowrap().child(prefix.to_owned())))
                    .child(author)
                    .when(!suffix.is_empty(), |row| row.child(div().whitespace_nowrap().child(suffix.to_owned()))))
                .when_some(time, |row, time| row.child(div().flex_shrink_0().text_xs()
                    .child(crate::locale::date(&time, crate::locale::DateStyle::Time)))))
            .into_any_element();
    }
    let name = author_name(workspace, message, surface, cx);
    let invitation = native_invitation(&message.content);
    let has_text = invitation.is_none() && if bubbles {
        !message.content.trim().is_empty()
    } else {
        !message.content.is_empty()
    };
    let selectable = has_text && !local;
    let invite_fetch = (!local).then(|| invitation.clone()).flatten();
    let invite_account = workspace.account_revision;
    let replied_to = message
        .reply_to_id
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok());
    let reply_preview = replied_to.map(|target_id| {
        let target = workspace.message_on_surface(target_id, surface);
        let author = target.map(|target| author_name(workspace, target, surface, cx).to_owned());
        let snippet = target.map_or_else(|| format!("#{target_id}"), |target| {
            if target.sticker_id.is_some() {
                tr("picker.sticker").to_string()
            } else if bubbles && target.content.trim().is_empty() {
                target.media.first().map_or_else(
                    || tr("messages.message_with_embeds").to_string(),
                    |media| if media.is_image() { tr("viewer.image").to_string() } else { media.name().to_owned() },
                )
            } else if bubbles {
                target.content.lines().find(|line| !line.trim().is_empty()).unwrap_or_default()
                    .chars().take(100).collect()
            } else {
                target.content.chars().take(100).collect()
            }
        });
        let thumbnail = target.and_then(|target| target.media.first())
            .filter(|media| bubbles && media.is_image() && !media.spoiler
                && workspace.api.is_local_attachment(media.source()))
            .map(|media| media.source().to_owned());
        (target_id, author, snippet, thumbnail)
    });
    let attachment_time = time.map(|time| {
        gpui::SharedString::from(crate::locale::date(&time, crate::locale::DateStyle::Time))
    });
    let visual_media_only = !message.media.is_empty()
        && message.media.iter().all(|media| super::attachments::has_visual_preview(media, workspace, local))
        && message.content.trim().is_empty() && message.embeds.is_empty() && message.sticker_id.is_none();
    let bubble_metadata = attachment_time.as_ref().map(gpui::SharedString::as_str).filter(|_| bubbles).map(|time| {
        if message.edited_at.is_some() {
            format!("{} · {time}", tr("messages.edited"))
        } else {
            time.to_owned()
        }
    });
    let metadata_in_text = has_text && message.embeds.is_empty();
    let location = |index| super::media_player::Location { surface, message: message.id, index };
    // Keep room for the contents even when the chat is squeezed by side panels.
    // Reserve a narrow action gutter even before hover so text never reflows.
    let chat_width = chat_width.map(|width| if bubbles && compact_actions {
        width - (px(36.) - px(BUBBLE_EDGE))
    } else { width });
    let bubble_padding = chat_width.filter(|_| bubbles).map_or(px(BUBBLE_MEDIA_PADDING), |width| {
        px(BUBBLE_MEDIA_PADDING).min(bubble_width_limit(width, bubble_on_right, 0.88) * 0.25)
    });
    let bubble_media_width = if !bubbles {
        None
    } else {
        let reserved = bubble_padding * 2.;
        let preferred = message.media.iter().enumerate().map(|(index, media)| {
            super::attachments::preferred_card_width(media, location(index), workspace, local, cx) + reserved
        }).chain(invitation.is_some().then_some(px(300.) + reserved))
            .chain((!message.embeds.is_empty()).then_some(px(416.)))
            .max();
        preferred.map(|width| fit_media_bubble(width, chat_width, bubble_on_right))
    };
    let wrap_limit = if bubbles {
        bubble_text_limit(chat_width, bubble_on_right, bubble_media_width,
            if bubble_surface { bubble_padding } else { px(0.) })
    } else { None };
    let revision = history.viewport_revision;
    let (text, text_layout) = if local {
        let text = gpui::StyledText::new(message.content.clone()).with_wrap_limit(wrap_limit);
        let text = if let Some(label) = bubble_metadata.as_deref().filter(|_| metadata_in_text) {
            text.with_trailing_label(label.to_owned(), colors.muted_foreground)
        } else { text };
        let layout = text.layout().clone();
        (div().min_w(px(0.)).max_w_full().whitespace_normal()
            .when(sending, |text| text.opacity(0.65)).child(text).into_any_element(), layout)
    } else {
        let (text, layout) = selection::message_text(view, message, history_view,
            bubble_metadata.as_deref().filter(|_| metadata_in_text), wrap_limit, cx);
        (text.into_any_element(), layout)
    };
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
    let active = !local && workspace.editing_on(surface).is_some_and(|edit| edit.id == id);
    let grouped_time = grouped.then(|| time.as_ref().map(|time| crate::locale::date(time, crate::locale::DateStyle::Time))).flatten();
    let timestamp = attachment_time.clone().filter(|_| !visual_media_only);

    let author_button = || {
        Button::new(("message-author", id)).link().compact().p_0().min_w(px(0.)).h_auto()
            .child(div().min_w(px(0.)).truncate()
                .when_some(author_color, |name, color| name.text_color(color))
                .child(name.to_owned()))
            .tooltip(tr("common.profile"))
            .disabled(local)
            .on_click(open_author.clone())
    };
    let media_timestamp = if bubbles && visual_media_only {
        bubble_metadata.as_ref().map(|value| gpui::SharedString::from(value.clone()))
    } else {
        attachment_time.clone()
    };
    let text_drag_layout = text_layout.clone();
    let has_interactive_content = reply_preview.is_some() || !message.media.is_empty()
        || !message.embeds.is_empty() || invitation.is_some() || message.sticker_id.is_some()
        || outgoing.is_some();
    let mut media = message.media.iter().enumerate().map(|(index, media)| {
        let presentation = super::attachments::CardPresentation {
            max_width: bubble_media_width.map(|width| (width - bubble_padding * 2.).max(px(1.))),
            timestamp: media_timestamp.clone()
                .filter(|_| super::attachments::has_visual_preview(media, workspace, local)),
            pending: local,
            sending,
            indicator: outgoing.filter(|entry| entry.sending).and_then(|entry|
                workspace.attachments.upload_indicators.get(&(entry.nonce.clone(), index)).cloned()),
        };
        super::attachments::media_card(
            media, location(index), view.downgrade(), workspace, previews.clone(), presentation, cx,
        )
    }).collect::<Vec<_>>();
    let inline_media = if bubbles { Vec::new() } else { std::mem::take(&mut media) };

    let row_key: gpui::ElementId = if workspace.display_user().is_some_and(|user| user.id == message.author_id) {
        message.client_nonce.as_ref().filter(|nonce| !nonce.is_empty())
            .map(|nonce| gpui::SharedString::from(format!("message-nonce-{nonce}")).into())
            .unwrap_or_else(|| ("message", id).into())
    } else { ("message", id).into() };
    let row = div()
        .id(row_key)
        .group("message-row")
        .relative()
        .flex()
        .when(!joined, |row| row.items_start())
        .gap_2()
        .w_full()
        .pl_4()
        .pr(px(if compact_actions { 36. } else if bubbles { BUBBLE_EDGE } else { 54. }))
        .when(bubbles, |row| row.pl(px(BUBBLE_EDGE)).gap(px(BUBBLE_AVATAR_GAP)))
        .when(avatar_at_end, |row| row.items_end())
        .when(clock, |row| row.pl_2().gap_1())
        .when(clock && design == ConversationDesign::Ledger && index % 2 == 1, |row| row.bg(colors.muted.opacity(0.32)))
        .pt(px(if clock || grouped { 2. } else { 10. }))
        .pb(px(if clock { 1. } else { 3. }))
        .when(joined && grouped, |row| row.pt_0())
        .when(joined && group_continues, |row| row.pb_0())
        .when(active, |row| row.bg(colors.accent))
        .when(!bubbles, |row| row.hover(|row| row.bg(colors.list_hover)))
        .when(!local, |row| row.on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            let _ = row_view.update(cx, |view, cx| {
                view.open_message_menu(id, surface, None, event.position, window, cx);
            });
        }))
        .when(selectable, |row| {
            row.on_mouse_move(move |event, _, cx| {
                let _ = drag_view.update(cx, |view, cx| {
                    if view.history(history_view).viewport_revision == revision {
                        selection::extend_selection(view, history_view, id, &text_layout, event, cx);
                    }
                });
            })
        })
        .when(clock, |row| row.child(
            div().w(px(if compact && bash { 44. } else if compact { 32. } else { design.clock_width() })).flex_shrink_0().pt(px(3.)).text_right()
                .text_size(px(if compact { 10. } else { 11. })).text_color(colors.muted_foreground)
                .children(time.map(|t| t.format(if compact && bash { "[%H:%M]" } else if compact { "%H:%M" } else { design.time_format() }).to_string()))
        ))
        .when(!bubble_on_right && !clock, |row| row.child(
            div()
                .id("message-avatar-profile")
                .w(px(32.))
                .flex_shrink_0()
                .relative()
                .when_some(drag_zones, |avatar, zones| zones.protect(avatar))
                .when_some(grouped_time.filter(|_| !bubbles && !visual_media_only), |avatar, time| {
                    avatar.child(div().absolute().right_0().top_0().w(px(46.))
                        .text_right().text_size(px(10.))
                        .text_color(colors.muted_foreground).whitespace_nowrap()
                        .invisible().group_hover("message-row", |style| style.visible())
                        .child(time))
                })
                .when(show_avatar, |avatar| {
                    avatar
                        // A normal flex child aligned to the bottom of the
                        // row reserves exactly its natural height.
                        .when(!local, |avatar| avatar.cursor_pointer().on_click(open_author.clone()))
                        .child(div()
                            .child(workspace.person_avatar(
                                name,
                                workspace.author_avatar_source(
                                    &message.author_id,
                                    message.author_avatar_url.as_deref(),
                                ),
                                px(32.),
                                view.downgrade(),
                            )))
                }),
        ))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .when(joined && group_continues, |body| body.pb(px(5.)))
                .when(!bubbles, |body| design.decorate_body(body, 1., colors.border, colors.primary, !grouped, !group_continues))
                .when(bash && !bubbles, |body| body.flex().items_start().gap_1()
                    .child(if grouped {
                        div().flex_shrink_0().text_color(colors.muted_foreground).child("|")
                    } else {
                        div().relative().flex().items_center().min_w(px(0.)).max_w(gpui::relative(0.38))
                            .child(author_button())
                            .child(div().flex_shrink_0().text_color(colors.primary).child("$"))
                            .when_some(drag_zones, |prefix, zones| zones.protect(prefix))
                    }))
                .when(!bash && !bubbles && !grouped, |body| {
                    body.child(div().relative().flex().items_center().gap_2()
                        .when(design == ConversationDesign::Console, |header| header.child(div().text_color(colors.primary).child(">")))
                        .child(author_button())
                        .when_some(drag_zones, |header, zones| zones.protect(header))
                        .children(timestamp.filter(|_| !clock).map(|time| {
                            div().flex_shrink_0().text_xs().text_color(colors.muted_foreground).child(time)
                        })))
                })
                .child(
                    div()
                        .when(bash && !bubbles, |wrapper| wrapper.flex_1().min_w(px(0.)))
                        .when(bubbles, |wrapper| wrapper.w_full().min_w(px(0.)).flex().items_start()
                            .when(bubble_on_right, |wrapper| wrapper.justify_end()))
                    .child(div()
                        .relative().min_w(px(0.)).max_w_full()
                        .when_some(drag_zones, |body, zones| {
                            if has_interactive_content {
                                zones.protect(body)
                            } else if has_text {
                                zones.protect_text(body, text_drag_layout)
                            } else {
                                body
                            }
                        })
                        .when(bubbles, |body| {
                            let fraction = if bubble_media_width.is_some() { 0.96 } else { 0.88 };
                            body.max_w(gpui::relative(fraction))
                                .when_some(chat_width, |body, width| {
                                    body.max_w(bubble_width_limit(width, bubble_on_right, fraction))
                                })
                                .flex().flex_col().gap_1().h_auto().flex_none()
                                .when_some(bubble_media_width, |body, width| body.w(width))
                        })
                        .when(bubble_surface, |body| {
                            design.bubble_card(body, if own_bubble { colors.list_active } else { colors.muted }, colors.primary, own_bubble)
                                .rounded(theme.radius).overflow_hidden().px(bubble_padding).py_2()
                                .when(grouped, |body| {
                                    if bubble_on_right { body.rounded_tr(theme.radius * 0.4) }
                                    else { body.rounded_tl(theme.radius * 0.4) }
                                })
                                .when(group_continues, |body| {
                                    if bubble_on_right { body.rounded_br(theme.radius * 0.4) }
                                    else { body.rounded_bl(theme.radius * 0.4) }
                                })
                        })
                        .when(bubble_surface && !own_bubble && !grouped
                            && (workspace.server_id_on_surface(surface).is_some()
                                || workspace.home.is_group_dm(&message.channel_id)), |body| {
                            body.child(div().flex().child(author_button()))
                        })
                        .when_some(reply_preview, |body, (target_id, author, snippet, thumbnail)| {
                            let name = author.clone().unwrap_or_default();
                            let inline_preview = author.map_or_else(|| snippet.clone(), |name| format!("{name}: {snippet}"));
                            let thumbnail = thumbnail.map(|source| super::embeds::EmbedImage {
                                source, view: view.downgrade(), width: 30., height: 30., blurred: false,
                                frame: Some((30., 30.)), inspect: None, preview: Some(previews.clone()),
                            });
                            body.child(
                                Button::new(("message-reply", id))
                                    .ghost().compact().justify_start()
                                    .tooltip(tr("messages.jump_to_original_message"))
                                    .when(bubbles, |button| button.w_full().min_w(px(0.)).max_w_full().h_auto().p_0().overflow_hidden())
                                    .child(if bubbles {
                                        div().min_w(px(0.)).w_full().max_w_full().overflow_hidden().flex().items_center().gap_2()
                                            .bg(colors.list_hover).rounded(theme.radius)
                                            .border_l_2().border_color(colors.primary).px_2().py_1()
                                            .children(thumbnail)
                                            .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                                                .when(!name.is_empty(), |quote| quote.child(
                                                    div().truncate().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).child(name)))
                                                .child(div().truncate().text_xs().text_color(colors.muted_foreground).child(snippet)))
                                            .into_any_element()
                                    } else {
                                        div().min_w(px(0.)).truncate().text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(format!("↪ {inline_preview}")).into_any_element()
                                    })
                                    .on_click(move |_, _, cx| {
                                        let _ = jump_view.update(cx, |view, cx| {
                                            view.jump_in_history(history_view, target_id, cx);
                                        });
                                    }),
                            )
                        })
                        .children(media)
                        .when(has_text, |body| body.child(text))
                        .when_some(invitation, |body, identifier| {
                            body.child(invitation_card(identifier, id, surface, workspace, view.downgrade(), local, cx))
                        })
                        .children(inline_media)
                        .children(message.sticker_id.as_deref().map(|id| {
                            div().when(sending, |body| body.opacity(0.65)).child(super::chat_picker::render_sticker(id))
                        }))
                        .children(message.embeds.iter().enumerate().map(|(index, embed)| {
                            div().when(sending, |body| body.opacity(0.65)).child(super::embeds::render_embed(
                                embed,
                                &format!("message-{id}-{index}"),
                                view.downgrade(),
                                (!local).then_some((surface, id)),
                                Some(previews.clone()),
                            ))
                        }))
                        .when(!local, |body| {
                            body.children(workspace.reactions.row(
                                message, surface, workspace.chat_live(surface), view.downgrade(), cx,
                            ).map(|row| row.when_some(drag_zones, |row, zones| zones.protect(row))))
                        })
                        .when_some(bubble_metadata.filter(|_| !metadata_in_text && !visual_media_only), |body, metadata| {
                            body.child(div().min_w(px(0.)).max_w_full().h_auto().flex_none().text_right().text_xs().truncate()
                                .text_color(colors.muted_foreground).child(metadata))
                        })
                        .when_some(outgoing.filter(|entry| !entry.sending), |body, entry| {
                            body.child(outgoing_failure(view, &message.channel_id, entry, workspace.chat_live(surface), cx))
                        })
                        .when(!bubbles && message.edited_at.is_some(), |body| {
                            body.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("messages.edited")),
                            )
                        })),
            ),
        )
        .when(!local, |row| row.child(message_toolbar(workspace, message, surface, menu_view, drag_zones, compact_actions, cx)))
        .child(canvas(|_, _, _| {}, move |bounds, _, window, cx| {
            let mut viewport = window.content_mask().bounds;
            viewport.size.height = (viewport.size.height - overlap).max(px(0.));
            if !local { previews.observe_position(index, bounds, viewport); }
            if let Some(channel) = reactions_channel.as_ref().filter(|_| bounds.intersects(&viewport)) {
                if let Some(handle) = visibility_view.upgrade() {
                    let workspace = handle.read(cx);
                    if workspace.account_revision == invite_account && workspace.reactions.needs_read(id) {
                        let channel = channel.clone();
                        let weak = visibility_view.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = weak.update(cx, |workspace, cx| {
                                if workspace.account_revision == invite_account
                                    && workspace.channel_id_on_surface(surface) == Some(channel.as_str())
                                {
                                    workspace.read_message_reactions(&channel, id, cx);
                                }
                            });
                        });
                    }
                }
            }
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
            if local || !super::read_state::row_is_readable(bounds, viewport) {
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
    let send_nonce = message.client_nonce.as_deref().filter(|_| {
        history.at_bottom && !history.browsing_history()
            && workspace.session.as_ref().is_some_and(|session| session.user.id == message.author_id)
    });
    let row = animate_send(row, send_nonce, workspace, cx);
    // GPUI ListState sizes each item from its root element. Ensure the root
    // takes the whole chat width, not the intrinsic width of the message text.
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .when_some(day_label, |wrapper, label| {
            wrapper.child(design.day(label,colors.muted,colors.primary,colors.muted_foreground,theme.radius,
                |badge| badge.when_some(drag_zones, |badge, zones| zones.protect(badge))))
        })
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
                    .child(div().relative().when_some(drag_zones, |label, zones| zones.protect(label))
                        .child(tr("messages.unread")))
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

fn compact_message_actions(width: Option<Pixels>) -> bool {
    width.is_none_or(|width| width <= px(560.))
}

fn message_toolbar(
    workspace: &Workspace,
    message: &Message,
    surface: Surface,
    view: gpui::WeakEntity<Workspace>,
    drag_zones: Option<&super::history_drag::DragZones>,
    compact: bool,
    cx: &App,
) -> impl IntoElement {
    use crate::server_icons as icons;
    let id = message.id;
    let revision = workspace.channel_revision;
    let account_revision = workspace.account_revision;
    let main = surface == Surface::History;
    let toolbar = div()
        .id(("message-actions", id))
        .debug_selector(|| "message-actions".into())
        .absolute()
        .when_some(drag_zones, |toolbar, zones| zones.protect(toolbar))
        .invisible()
        .group_hover("message-row", |style| style.visible());
    if compact {
        return toolbar.right(px(8.)).top_0().child(
            super::controls::icon_action(("message-more", id), tr("settings.more"), icons::MORE)
                .size(px(24.)).p_0()
                .on_click(move |event, window, cx| {
                    let _ = view.update(cx, |workspace, cx| {
                        if workspace.account_revision == account_revision
                            && (!main || workspace.channel_revision == revision)
                        {
                            workspace.open_message_menu(id, surface, None,
                                super::controls::menu_position(event), window, cx);
                        }
                    });
                }),
        );
    }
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
    let reaction_view = view.clone();
    let react = Button::new(("message-react", id)).ghost().compact().size(px(26.))
        .disabled(!workspace.chat_live(surface))
        .p_0().child(super::controls::ActionGlyph(crate::server_icons::EMOJI))
        .tooltip(tr("messages.add_reaction"))
        .on_click(move |event, window, cx| {
            let _ = reaction_view.update(cx, |view, cx| {
                if view.account_revision == account_revision && view.modal.is_none()
                    && view.chat_live(surface) && view.message_on_surface(id, surface).is_some()
                {
                    view.open_chat_picker(surface, Some(id), super::controls::menu_position(event), window, cx);
                }
            });
        });
    toolbar.right_4().top(px(-10.))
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
        .children(workspace.emoji_preferences.iter().flat_map(|preferences| preferences.quick_reactions())
            .filter(|_| writable && !message.is_system_membership())
            .map(|glyph| {
                let view = view.clone();
                let glyph = glyph.to_owned();
                let channel = message.channel_id.clone();
                Button::new(gpui::SharedString::from(format!("quick-reaction-{id}-{glyph}")))
                    .ghost().compact().size(px(26.))
                    .label(glyph.clone()).tooltip(tr("messages.add_reaction"))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.account_revision == account_revision && view.modal.is_none()
                                && view.channel_id_on_surface(surface) == Some(channel.as_str())
                            {
                                view.toggle_message_reaction(surface, id, &glyph, cx);
                            }
                        });
                    })
            }))
        .child(react)
        .when(!message.is_system_membership(), |toolbar| {
            let channel = message.channel_id.clone();
            let saved = workspace.is_saved_message(surface, id);
            let view = view.clone();
            toolbar.child(super::controls::icon_action(
                ("message-bookmark", id),
                if saved { tr("chat_tools.remove_saved") } else { tr("chat_tools.save_message") },
                icons::bookmark_icon(saved),
            ).size(px(26.)).min_w(px(26.)).selected(saved)
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if view.account_revision == account_revision && view.modal.is_none()
                            && view.channel_id_on_surface(surface) == Some(channel.as_str())
                        {
                            view.toggle_saved_message(surface, id, cx);
                        }
                    });
                }))
        })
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
    #[test]
    fn outgoing_timestamp_is_stable_across_retries() {
        let millis = 1_800_000_000_123u64;
        let nonce = format!("p{:x}_abc_1", u128::from(millis) * 1_000_000 + 999);
        assert_eq!(super::outgoing_timestamp(&nonce), Some(millis));
        assert_eq!(super::outgoing_timestamp("legacy_nonce"), None);
        assert_eq!(super::outgoing_timestamp("pnot_hex_1_2"), None);
    }

    #[test]
    fn media_bubble_accounts_for_padding_and_the_avatar_column() {
        let padding = gpui::px(super::BUBBLE_MEDIA_PADDING * 2.);
        let preferred = gpui::px(super::super::media_player::CARD_WIDTH) + padding;
        let wide = super::fit_media_bubble(preferred, Some(gpui::px(900.)), false);
        assert_eq!(wide - padding, gpui::px(super::super::media_player::CARD_WIDTH));

        let narrow = super::fit_media_bubble(preferred, Some(gpui::px(320.)), false);
        let outgoing = super::fit_media_bubble(preferred, Some(gpui::px(320.)), true);
        assert!(narrow <= gpui::px(320. - 72.));
        assert!(outgoing <= gpui::px(320. - 32.));
        assert!(narrow < outgoing);
    }

    #[test]
    fn bubble_text_wrap_limit_reserves_padding_and_uses_media_width() {
        use gpui::px;
        let chat = Some(px(320.));
        let padding = px(12.);
        assert_eq!(super::bubble_text_limit(chat, true, None, padding),
            Some(super::bubble_width_limit(px(320.), true, 0.88) - px(24.)));
        assert_eq!(super::bubble_text_limit(chat, false, Some(px(150.)), padding), Some(px(126.)));
        assert_eq!(super::bubble_text_limit(chat, false, Some(px(20.)), padding), Some(px(1.)));
        assert_eq!(super::bubble_text_limit(None, false, None, padding), None);
    }

    #[test]
    fn grouping_requires_a_matching_author_and_a_forward_gap_under_five_minutes() {
        let first: postline_core::Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channelId": "chat", "authorId": "user",
            "content": "message", "kind": "text", "ts": 1_800_000_000_000u64
        })).unwrap();
        let mut next = first.clone();
        next.id = 2;
        assert!(super::grouped_messages(&first, &next));
        next.kind = "system_join".into();
        assert!(!super::grouped_messages(&first, &next));
        assert!(!super::grouped_messages(&next, &first));
        next.kind = "text".into();
        next.author_id = "other".into();
        assert!(!super::grouped_messages(&first, &next));
        next.author_id = first.author_id.clone();
        next.ts = first.ts.map(|ts| ts + super::GROUP_INTERVAL_MS);
        assert!(!super::grouped_messages(&first, &next));
        next.ts = first.ts.map(|ts| ts - 1);
        assert!(!super::grouped_messages(&first, &next));
    }

    #[test]
    fn bubble_width_limits_reserve_the_avatar_and_edges() {
        for width in [96., 160., 320., 620., 900.] {
            let chat = gpui::px(width);
            let left = super::bubble_width_limit(chat, false, 0.88);
            let right = super::bubble_width_limit(chat, true, 0.88);
            assert!(left > gpui::px(0.));
            assert!(left < right);
            assert!(left + gpui::px(72.) <= chat);
            assert!(right + gpui::px(32.) <= chat);
        }
    }

    #[test]
    fn narrow_chats_collapse_actions_before_first_measurement_and_on_resize() {
        assert!(super::compact_message_actions(None));
        assert!(super::compact_message_actions(Some(gpui::px(320.))));
        assert!(super::compact_message_actions(Some(gpui::px(560.))));
        assert!(!super::compact_message_actions(Some(gpui::px(561.))));
    }

    #[test]
    fn composer_leaves_space_for_history_and_preview() {
        assert_eq!(super::composer_text_height(1200., false), gpui::px(510.));
        assert_eq!(super::composer_text_height(600., false), gpui::px(330.));
        assert_eq!(super::composer_text_height(600., true), gpui::px(90.));
        assert_eq!(super::composer_text_height(320., true), gpui::px(64.));
    }

    #[test]
    fn bubble_alignment_uses_the_chat_width() {
        assert!(super::right_align_outgoing(Some(gpui::px(390.))));
        assert!(super::right_align_outgoing(Some(gpui::px(620.))));
        assert!(!super::right_align_outgoing(Some(gpui::px(621.))));
        assert!(!super::right_align_outgoing(None));
    }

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
