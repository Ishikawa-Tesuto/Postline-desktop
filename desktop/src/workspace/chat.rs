use super::menus::MenuKind;
use crate::ui::controls::Button;
use crate::ui::menu::{Item as PopupMenuItem, Menu as PopupMenu};
use std::time::Duration;

use crate::locale::tr;
use chrono::{DateTime, Local};
use gpui::prelude::*;
use gpui::{
    actions, div, list, px, Animation, AnimationExt, AnyElement, AnyView, App, ClipboardItem,
    Context, Entity, Focusable, KeyBinding, MouseButton, Pixels, Point, Window,
};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{
    button::ButtonVariants,
    input::{Enter, Input, InputState},
    tooltip::Tooltip,
    Disableable, Theme,
};
use postline_core::{Channel, Message};

use super::{
    media_player::Surface,
    modals::ModalContent,
    render::{channel_title, icon_button, notice},
    selection::{self, CopyChatSelection},
    Workspace,
};
use crate::{appearance::AppearancePreferences, server_icons::{action_icon, HISTORY, MIC, MIC_OFF, HEADPHONES, HEADPHONES_OFF, CHAT, CALL_END}};

const COMPOSER_CONTEXT: &str = "PostlineComposer";
const GROUP_INTERVAL_MS: u64 = 5 * 60 * 1000;

actions!(postline_chat, [SubmitChat, CancelEdit]);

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
    pub(super) id: u64,
    input: Entity<InputState>,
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
        if self.channel.is_none()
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
            || (self.editing.is_some() && self.send_pending)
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
        self.composer_input().update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace(text.to_owned(), window, cx);
        });
        cx.stop_propagation();
    }

    pub(super) fn chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
        let header = div()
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
            .child(if self.server.is_some() {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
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
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.0))
                    .children(self.conversation_portrait(cx))
                    .child(
                        div()
                            .truncate()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(channel.name.clone()),
                    )
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .when(voice_room.is_some(), |tools| {
                        tools.child(
                            Button::new("voice-chat-popout")
                                .compact()
                                .label(tr("voice.chat_popout"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    if let Some(room) = view.channel.as_ref()
                                        .and_then(|current| view.voice_room_for_chat(&current.id)).cloned() {
                                        view.toggle_floating_voice_chat(room, window, cx);
                                    }
                                })),
                        )
                    })
                    .when(!self.live && !self.connection.is_empty(), |tools| {
                        tools.child(
                            div()
                                .text_xs()
                                .truncate()
                                .max_w(px(150.0))
                                .text_color(colors.muted_foreground)
                                .child(self.connection.render()),
                        )
                    })
                    .when(self.before.is_some(), |tools| {
                        tools.child(
                            icon_button(
                                "older",
                                if self.older.is_some() {
                                    tr("messages.loading_history")
                                } else {
                                    tr("messages.load_history")
                                },
                                HISTORY,
                            )
                            .disabled(self.older.is_some() || !self.live)
                            .on_click(cx.listener(|view, _, _, cx| view.load_older(cx))),
                        )
                    }),
            );

        // The linked text channel shares the normal chat pipeline, but its
        // primary workspace is the Voice Stage. Its text remains available
        // through the chat popout until shared dock/pane rendering is wired.
        if let Some(room) = voice_room {
            return area.child(header)
                .children(self.notice.iter().cloned().map(|text| notice(text, colors.danger)))
                .child(self.voice_stage(room, cx));
        }

        area.child(header)
            .when(self.live && self.timeline.items().is_empty(), |area| {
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

    /// Voice Stage is independent of the linked text channel's message list.
    /// It uses existing user avatars and theme geometry. LiveKit currently
    /// supplies identity and live speaking events for connected participants.
    /// Remote mute/deafen still need explicit authoritative state.
    fn voice_stage(&self, room: &Channel, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let active_room = self.voice.channel_id.as_deref() == Some(room.id.as_str());
        let connected = active_room && self.voice.phase == super::voice::Phase::Connected;
        let connecting = active_room && self.voice.phase == super::voice::Phase::Connecting;
        let unavailable = self.voice.unavailable_channel_id.as_deref() == Some(room.id.as_str());
        let people = if connected { self.voice.people.as_slice() } else { &[] };
        let mic_icon = if self.voice.microphone_muted { MIC_OFF } else { MIC };
        let sound_icon = if self.voice.deafened { HEADPHONES_OFF } else { HEADPHONES };
        let chat_room = room.clone();
        let join_room = room.clone();
        let has_chat = room.linked_text_channel_id.as_ref().is_some_and(|id| !id.is_empty());

        div().id("voice-stage").flex_1().min_h(px(0.0)).min_w(px(0.0))
            .flex().flex_col()
            .child(
                div().id("voice-stage-grid").flex_1().min_h(px(0.0))
                    .overflow_y_scrollbar().p_4()
                    .child(
                        div().w_full().flex().flex_wrap().justify_center().items_start().gap_3()
                            .children(people.iter().map(|person| {
                                let portrait = self.author_avatar_source(&person.id, None);
                                let is_self = self.session.as_ref()
                                    .is_some_and(|session| session.user.id == person.id);
                                div().id(gpui::SharedString::from(format!("voice-stage-person-{}", person.id)))
                                    .w(px(235.0)).min_w(px(170.0)).max_w(px(420.0))
                                    .flex_grow().h(px(205.0))
                                    .flex().flex_col().items_center().justify_center().gap_3()
                                    .rounded(theme.radius).overflow_hidden()
                                    .bg(colors.sidebar)
                                    // Keep border width constant to avoid layout jumps while speaking.
                                    .border_2().border_color(if person.speaking { colors.ring } else { colors.border })
                                    .child(self.person_avatar(
                                        &person.name, portrait, px(78.0), cx.weak_entity(),
                                    ))
                                    .child(div().max_w_full().px_3().flex().items_center().gap_2()
                                        .child(div().min_w(px(0.0)).truncate().text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(person.name.clone()))
                                        .when(is_self && self.voice.microphone_muted, |row| {
                                            row.child(div().flex_shrink_0()
                                                .child(action_icon(MIC_OFF).size(px(15.0))))
                                        })
                                        .when(is_self && self.voice.deafened, |row| {
                                            row.child(div().flex_shrink_0()
                                                .child(action_icon(HEADPHONES_OFF).size(px(15.0))))
                                        }))
                            }))
                            .when(people.is_empty() && !connected, |grid| {
                                grid.child(div().w_full().py_8().text_center().text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(if unavailable {
                                        tr("voice.temporarily_unavailable")
                                    } else if connecting {
                                        tr("voice.connecting")
                                    } else {
                                        tr("voice.stage_empty")
                                    }))
                            })
                    )
            )
            .child(div().id("voice-stage-controls").flex_shrink_0()
                .border_t_1().border_color(colors.border)
                .py_3().px_4()
                .flex().flex_wrap().items_center().justify_center().gap_2()
                .when(!connected && !connecting && !unavailable, |bar| {
                    bar.child(Button::new("voice-stage-connect").primary()
                        .label(tr("voice.join_channel"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.join_voice_channel(join_room.clone(), window, cx);
                        })))
                })
                .when(connected || connecting, |bar| {
                    bar.child(Button::new("voice-stage-microphone").compact().ghost()
                        .disabled(!connected)
                        .tooltip(if self.voice.microphone_muted { tr("voice.microphone_off") } else { tr("voice.microphone_on") })
                        .child(action_icon(mic_icon).size(px(20.0)))
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_microphone(cx))))
                    .child(Button::new("voice-stage-deafen").compact().ghost()
                        .disabled(!connected)
                        .tooltip(if self.voice.deafened { tr("voice.sound_off") } else { tr("voice.sound_on") })
                        .child(action_icon(sound_icon).size(px(20.0)))
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_deafen(cx))))
                })
                .child(Button::new("voice-stage-chat").compact().ghost()
                    .disabled(!has_chat)
                    .tooltip(tr("voice.chat_toggle"))
                    .child(action_icon(CHAT).size(px(20.0)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.toggle_floating_voice_chat(chat_room.clone(), window, cx);
                    })))
                .when(connected || connecting, |bar| {
                    bar.child(Button::new("voice-stage-disconnect").compact().ghost()
                        .tooltip(tr("voice.disconnect"))
                        .child(action_icon(CALL_END).size(px(20.0)))
                        .on_click(cx.listener(|view, _, _, cx| view.leave_voice(cx))))
                }))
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
                    let description = if let Some(media) = entry.media.first() {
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
        let view = cx.entity().downgrade();
        let timeline = list(self.list.clone(), move |index, _, cx| {
            view.upgrade()
                .and_then(|handle| {
                    let message = handle.read(cx).timeline.items().get(index)?;
                    Some(message_row(&handle, message, index, Surface::History, cx))
                })
                .unwrap_or_else(|| div().into_any_element())
        })
        .flex_1()
        .w_full();

        div()
            .id("chat-history")
            .key_context(selection::CONTEXT)
            .track_focus(&self.chat_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .on_action(cx.listener(|view, _: &CopyChatSelection, _, cx| view.copy_selection(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.selection.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| {
                    if let Some(selection) = &mut view.selection {
                        selection.dragging = false;
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, _| {
                    if let Some(selection) = &mut view.selection {
                        selection.dragging = false;
                    }
                }),
            )
            .relative()
            // Let GPUI's virtualized ListState handle the wheel directly.
            // Its scrollbar range is initially estimated from measured rows;
            // intercepting the first wheel ticks using that range consumed
            // input or jumped when more items became measured.
            .child(timeline)
            .when(
                self.looking_at_history || self.new_messages_away > 0,
                |history| {
                    let label = if self.looking_at_history {
                        tr("messages.back_to_latest_messages").to_owned()
                    } else {
                        crate::locale::plural(
                            "messages.new_messages",
                            self.new_messages_away as u64,
                        )
                    };
                    history.child(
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
                                    .disabled(self.jump_pending)
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.return_to_latest(cx)),
                                    ),
                            ),
                    )
                },
            )
    }

    pub(super) fn composer_input(&self) -> &Entity<InputState> {
        self.editing
            .as_ref()
            .map_or(&self.draft, |edit| &edit.input)
    }

    pub(super) fn composer(
        &self,
        surface: Surface,
        channel: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let main = surface == Surface::History;
        let editing = main && self.editing.is_some();
        let input = if main { self.composer_input() } else { &self.voice_chat.input };
        let count = input.read(cx).value().chars().count();
        let reply = self.drafts.get(channel).and_then(|draft| draft.reply_to);
        let reply_channel = channel.to_owned();
        let limit = super::MESSAGE_LIMIT;
        let over_limit = count > limit;
        div()
            .id("chat-composer")
            .key_context(composer_key_context(cx))
            .on_action(cx.listener(move |view, _: &SubmitChat, window, cx| {
                if main {
                    view.send(window, cx);
                } else {
                    view.send_floating_voice_message(window, cx);
                }
                cx.stop_propagation();
            }))
            .when(editing, |composer| {
                composer.on_action(cx.listener(|view, _: &CancelEdit, window, cx| {
                    view.finish_edit(window, cx);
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
                                .disabled(self.send_pending)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.finish_edit(window, cx);
                                })),
                        ),
                )
            })
            .when(!editing, |composer| {
                if let Some(reply_id) = reply {
                    let description = self
                        .message_on_surface(reply_id, surface)
                        .map(|target| {
                            let author = author_name(self, target);
                            let preview: String = target.content.chars().take(85).collect();
                            format!("{author}: {preview}")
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
                        Input::new(input).disabled(editing && self.send_pending),
                    ))
                    .when(editing, |row| {
                        row.child(
                            Button::new("save-message-edit")
                                .primary()
                                .label(if self.send_pending {
                                    tr("common.saving")
                                } else {
                                    tr("common.save")
                                })
                                .disabled(self.send_pending || !self.live || over_limit)
                                .on_click(cx.listener(|view, _, window, cx| view.send(window, cx))),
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
        let items = self.timeline.items();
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

    pub(super) fn open_message_menu_with_image(
        &mut self,
        id: u64,
        image: Option<super::image_viewer::Source>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let surface = if self.voice_chat.message(id).is_some() {
            Surface::VoiceChat
        } else {
            Surface::History
        };
        self.open_message_menu(id, surface, image, position, window, cx);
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
        let main = surface == Surface::History;
        let own = self.session.as_ref().is_some_and(|session| session.user.id == message.author_id);
        let can_edit = main && own && message.kind == "text";
        let can_delete = self.can_delete_message(message, surface);
        let delete_enabled = self.can_delete_now(id);
        let has_embeds = !message.embeds.is_empty();
        let can_embed = self.can_create_embeds();
        let can_write = self.live && !self.send_pending;
        let has_selection = main && self.has_selection();
        let can_start_edit = can_write && self.editing.is_none();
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
                        item(tr("messages.copy_selection"), |view, _, _, cx| {
                            view.copy_selection(cx)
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
                }).disabled(if main { !can_write } else { !self.voice_chat.live }))
                .item(item(
                    tr("messages.author_profile"),
                    Self::show_message_author,
                ))
                .when(can_edit || can_delete, |menu| {
                    menu.separator()
                        .when(can_edit, |menu| {
                            menu.item(
                                item(tr("common.edit"), Self::start_edit).disabled(!can_start_edit),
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
        if self.message(id).is_some() && self.live {
            self.reply_to_message(id, window, cx);
        }
    }

    fn show_message_author(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(message) = self.message(id).or_else(|| self.voice_chat.message(id)) {
            self.show_profile(message.author_id.clone(), window, cx);
        }
    }

    fn start_edit(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live || self.send_pending || self.editing.is_some() {
            return;
        }
        let Some(message) = self
            .own_message(id)
            .filter(|message| message.kind == "text")
        else {
            return;
        };
        let content = message.content.clone();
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
        self.editing = Some(EditingMessage { id, input });
        self.notice = None;
        cx.notify();
    }

    pub(super) fn finish_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.send_pending && self.editing.take().is_some() {
            self.draft.focus_handle(cx).focus(window);
            self.notice = None;
            cx.notify();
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
                        if view.editing.as_ref().is_some_and(|edit| edit.id == id) {
                            view.finish_edit(window, cx);
                        }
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

pub(super) fn message_row(
    view: &Entity<Workspace>,
    message: &Message,
    index: usize,
    surface: Surface,
    cx: &App,
) -> AnyElement {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let workspace = view.read(cx);
    let main = surface == Surface::History;
    let items = if main { workspace.timeline.items() } else { workspace.voice_chat.messages.items() };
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
    let last_read = workspace
        .channel
        .as_ref()
        .and_then(|channel| channel.last_read_message_id.as_deref())
        .and_then(|id| id.parse::<u64>().ok())
        .unwrap_or(0);
    let own_id = workspace.session.as_ref().map(|session| session.user.id.as_str()).unwrap_or("");
    let is_first_unread = main && message.id > last_read && message.author_id != own_id
        && (index > 0 || workspace.before.is_none())
        && !workspace.timeline.items()[..index].iter().any(|earlier|
            earlier.id > last_read && earlier.author_id != own_id
        );
    let name = author_name(workspace, message);
    let selectable = !message.content.is_empty();
    let replied_to = message
        .reply_to_id
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok());
    let reply_preview = replied_to.map(|target_id| {
        workspace
            .message_on_surface(target_id, surface)
            .map(|target| {
                let author = author_name(workspace, target);
                let snippet: String = target.content.chars().take(100).collect();
                format!("{author}: {snippet}")
            })
            .unwrap_or_else(|| format!("#{}", target_id))
    });
    let (text, text_layout) = selection::message_text(view, message, main, cx);
    let drag_view = view.downgrade();
    let id = message.id;
    let author_id = message.author_id.clone();
    let menu_view = view.downgrade();
    let row_view = menu_view.clone();
    let jump_view = menu_view.clone();
    let profile_view = menu_view.clone();
    let avatar_view = menu_view.clone();
    let avatar_author = author_id.clone();
    let active = workspace.editing.as_ref().is_some_and(|edit| edit.id == id);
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
        .when(main && selectable, |row| {
            row.on_mouse_move(move |event, _, cx| {
                let _ = drag_view.update(cx, |view, cx| {
                    selection::extend_selection(view, id, &text_layout, event, cx)
                });
            })
        })
        .child(
            div()
                .id("message-avatar-profile")
                .w(px(32.))
                .flex_shrink_0()
                .when(!grouped, |avatar| {
                    avatar
                        .cursor_pointer()
                        .on_click(move |event, window, cx| {
                            let _ = avatar_view.update(cx, |view, cx| {
                                view.show_mini_profile(
                                    avatar_author.clone(),
                                    super::controls::menu_position(event),
                                    window,
                                    cx,
                                );
                            });
                        })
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
                                            .when_some(
                                                workspace
                                                    .author_colors
                                                    .get(&message.author_id)
                                                    .copied(),
                                                |name, color| name.text_color(color),
                                            )
                                            .child(name.to_owned()),
                                    )
                                    .tooltip(tr("common.profile"))
                                    .on_click(move |event, window, cx| {
                                        let _ = profile_view.update(cx, |view, cx| {
                                            view.show_mini_profile(
                                                author_id.clone(),
                                                super::controls::menu_position(event),
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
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
                                        if main {
                                            view.jump_to_message(target_id, cx);
                                        } else {
                                            view.scroll_voice_chat_to(target_id, cx);
                                        }
                                    });
                                }),
                        )
                    },
                )
                .when(selectable, |body| body.child(text))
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
                        cx,
                    )
                }))
                .children(message.embeds.iter().enumerate().map(|(index, embed)| {
                    super::embeds::render_embed(
                        embed,
                        &format!("message-{id}-{index}"),
                        view.downgrade(),
                        Some(id),
                    )
                }))
                .when(message.edited_at.is_some(), |body| {
                    body.child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("messages.edited")),
                    )
                }),
        )
        .child(message_toolbar(workspace, message, surface, menu_view, cx));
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

pub(super) fn author_name<'a>(workspace: &'a Workspace, message: &'a Message) -> &'a str {
    workspace
        .authors
        .get(&message.author_id)
        .map(String::as_str)
        .or_else(|| {
            workspace
                .session
                .as_ref()
                .filter(|session| session.user.id == message.author_id)
                .map(|session| session.user.label())
        })
        .or_else(|| {
            workspace
                .active_group()?
                .recipients
                .iter()
                .find(|recipient| recipient.id == message.author_id)
                .map(|recipient| recipient.label())
        })
        .or_else(|| {
            workspace
                .authors
                .get(&message.author_id)
                .map(String::as_str)
        })
        .unwrap_or(&message.author_id)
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
    let writable = workspace.live && !workspace.send_pending;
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
        ).disabled(if main { !writable } else { !workspace.voice_chat.live }))
        .child(action(
            "message-author",
            tr("messages.author_profile"),
            icons::PEOPLE,
            Workspace::show_message_author,
        ))
        .when(own && message.kind == "text", |bar| {
            bar.child(
                action(
                    "message-edit",
                    tr("common.edit"),
                    icons::EDIT,
                    Workspace::start_edit,
                )
                .disabled(!writable || workspace.editing.is_some()),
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
