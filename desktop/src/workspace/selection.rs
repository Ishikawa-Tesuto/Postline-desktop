use crate::locale::tr;
use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    actions, div, px, App, ClipboardItem, Context, Entity, FocusHandle, HighlightStyle, KeyBinding, MouseButton, Pixels,
    StyledText, TextLayout,
};
use gpui_component::Theme;
use postline_core::Message;

use super::{
    chat::{author_name, message_time},
    history::HistoryView,
    media_player::Surface,
    Workspace,
};

pub(super) const CONTEXT: &str = "PostlineHistory";
actions!(postline_selection, [CopyChatSelection]);

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-c", CopyChatSelection, Some(CONTEXT)),
        KeyBinding::new("cmd-c", CopyChatSelection, Some(CONTEXT)),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Endpoint {
    id: u64,
    byte: usize,
}

pub(super) struct Selection {
    anchor: Endpoint,
    head: Endpoint,
    dragging: bool,
}

impl Selection {
    pub(super) fn has_endpoint(&self, id: u64) -> bool {
        self.anchor.id == id || self.head.id == id
    }

    fn range(&self, message: &Message) -> Option<Range<usize>> {
        if message.is_system_membership() || self.anchor == self.head {
            return None;
        }
        let start = self.anchor.min(self.head);
        let end = self.anchor.max(self.head);
        if !(start.id..=end.id).contains(&message.id) {
            return None;
        }

        // A live edit can shorten a message or change its UTF-8 boundaries.
        let boundary = |byte: usize| {
            let mut index = byte.min(message.content.len());
            while !message.content.is_char_boundary(index) {
                index -= 1;
            }
            index
        };
        let from = if start.id == message.id {
            boundary(start.byte)
        } else {
            0
        };
        let to = if end.id == message.id {
            boundary(end.byte)
        } else {
            message.content.len()
        };
        (from < to).then_some(from..to)
    }

    fn parts<'a>(
        &'a self,
        messages: &'a [Message],
    ) -> impl Iterator<Item = (&'a Message, &'a str)> {
        let start_id = self.anchor.id.min(self.head.id);
        let end_id = self.anchor.id.max(self.head.id);
        let first = messages.partition_point(|message| message.id < start_id);
        messages[first..].iter()
            .take_while(move |message| message.id <= end_id)
            .filter_map(move |message| {
                let range = self.range(message)?;
                Some((message, &message.content[range]))
            })
    }

    fn text(
        &self,
        messages: &[Message],
        format_part: impl Fn(&Message, &str) -> String,
    ) -> Option<String> {
        let mut parts = self.parts(messages);
        let (first, text) = parts.next()?;
        let Some((second, second_text)) = parts.next() else {
            return Some(text.to_owned());
        };
        let mut output = format_part(first, text);
        for (message, text) in std::iter::once((second, second_text)).chain(parts) {
            output.push('\n');
            output.push_str(&format_part(message, text));
        }
        Some(output)
    }
}

impl Workspace {
    pub(super) fn selection_focus(&self, history_view: HistoryView) -> &FocusHandle {
        match history_view {
            HistoryView::Main => &self.chat_focus,
            HistoryView::VoiceChat => &self.voice_chat.history_focus,
        }
    }

    pub(super) fn finish_selection_drag(&mut self, history_view: HistoryView) {
        if let Some(selection) = &mut self.history_mut(history_view).selection {
            selection.dragging = false;
        }
    }

    pub(super) fn copy_selection(&self, history_view: HistoryView, cx: &mut App) {
        let history = self.history(history_view);
        let Some(selection) = &history.selection else { return; };
        let surface = match history_view {
            HistoryView::Main => Surface::History,
            HistoryView::VoiceChat => Surface::VoiceChat,
        };
        let content = selection.text(history.timeline.items(), |message, text| {
            let name = author_name(self, message, surface, cx);
            let date = message_time(message)
                .map(|time| crate::locale::date(&time, crate::locale::DateStyle::Date))
                .unwrap_or_else(|| tr("app.no_date").into());
            format!("{name} - {date}: {text}")
        });
        if let Some(content) = content {
            cx.write_to_clipboard(ClipboardItem::new_string(content));
        }
    }

    pub(super) fn has_selection(&self, history_view: HistoryView) -> bool {
        let history = self.history(history_view);
        history.selection.as_ref().is_some_and(|selection| {
            selection.parts(history.timeline.items()).next().is_some()
        })
    }
}

pub(super) fn message_text(
    view: &Entity<Workspace>,
    message: &Message,
    history_view: HistoryView,
    trailing_label: Option<&str>,
    wrap_limit: Option<Pixels>,
    cx: &App,
) -> (impl IntoElement, TextLayout) {
    let colors = Theme::global(cx).colors;
    let history = view.read(cx).history(history_view);
    let revision = history.viewport_revision;
    let range = history.selection
        .as_ref()
        .and_then(|selection| selection.range(message));
    let text = StyledText::new(message.content.clone()).with_wrap_limit(wrap_limit).with_highlights(range.map(|range| {
        (
            range,
            HighlightStyle {
                background_color: Some(colors.ring.opacity(0.40)),
                ..Default::default()
            },
        )
    }));
    let text = if let Some(label) = trailing_label {
        text.with_trailing_label(label.to_owned(), colors.muted_foreground)
    } else {
        text
    };
    let layout = text.layout().clone();
    let hit_layout = layout.clone();
    let id = message.id;
    let view = view.downgrade();
    (
        div()
            .id(("select-message-text", id))
            .min_w(px(0.)).max_w_full().whitespace_normal()
            .child(text)
            .cursor_text()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let history = view.history(history_view);
                    if history.viewport_revision != revision
                        || history.timeline.items().binary_search_by_key(&id, |message| message.id).is_err()
                    {
                        return;
                    }
                    let byte = hit_layout
                        .index_for_position(event.position)
                        .unwrap_or_else(|byte| byte);
                    let endpoint = Endpoint { id, byte };
                    let anchor = if event.modifiers.shift {
                        history.selection.as_ref().map_or(endpoint, |selection| selection.anchor)
                    } else {
                        endpoint
                    };
                    view.finish_selection_drag(HistoryView::Main);
                    view.finish_selection_drag(HistoryView::VoiceChat);
                    view.history_mut(history_view).selection = Some(Selection {
                        anchor,
                        head: endpoint,
                        dragging: true,
                    });
                    view.selection_focus(history_view).focus(window);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                });
            }),
        layout,
    )
}

pub(super) fn extend_selection(
    view: &mut Workspace,
    history_view: HistoryView,
    id: u64,
    layout: &TextLayout,
    event: &gpui::MouseMoveEvent,
    cx: &mut Context<Workspace>,
) {
    let Some(selection) = view.history_mut(history_view).selection
        .as_mut()
        .filter(|selection| selection.dragging)
    else {
        return;
    };
    if event.pressed_button != Some(MouseButton::Left) {
        selection.dragging = false;
        return;
    }
    let byte = layout
        .index_for_position(event.position)
        .unwrap_or_else(|byte| byte);
    let head = Endpoint { id, byte };
    if selection.head != head {
        selection.head = head;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::history::ChatHistory;
    use postline_core::{Delta, History};
    use serde_json::json;

    fn message(id: u64, content: &str) -> Message {
        serde_json::from_value(json!({
            "id": id.to_string(), "channelId": "chat", "authorId": "Tesuto",
            "content": content, "kind": "text"
        }))
        .unwrap()
    }

    #[test]
    fn copies_backwards_selection_in_history_order_and_skips_empty_messages() {
        let messages = [message(1, "до чата"), message(2, ""), message(3, "после")];
        let selection = Selection {
            anchor: Endpoint { id: 3, byte: "по".len() },
            head: Endpoint { id: 1, byte: "до ".len() },
            dragging: false,
        };
        assert_eq!(
            selection.text(&messages, |message, text| {
                format!("{} - 19.11.2026: {text}", message.author_id)
            }),
            Some("Tesuto - 19.11.2026: чата\nTesuto - 19.11.2026: по".into())
        );
    }

    #[test]
    fn copies_only_text_and_clamps_byte_offsets_after_an_edit() {
        let messages = [message(1, "я\nчат")];
        let selection = Selection {
            anchor: Endpoint { id: 1, byte: 1 },
            head: Endpoint { id: 1, byte: 40 },
            dragging: false,
        };
        assert_eq!(
            selection.text(&messages, |_, _| unreachable!()),
            Some("я\nчат".into())
        );
    }

    #[test]
    fn replacing_or_deleting_messages_only_clears_affected_history_selection() {
        let mut main = ChatHistory::new(px(240.0));
        let mut voice = ChatHistory::new(px(240.0));
        for history in [&mut main, &mut voice] {
            history.reset(History { items: vec![message(1, "один"), message(2, "два"), message(3, "три")], has_more: false });
            history.selection = Some(Selection {
                anchor: Endpoint { id: 1, byte: 0 },
                head: Endpoint { id: 3, byte: "три".len() },
                dragging: false,
            });
        }

        let delete = |id: u64| -> Delta {
            serde_json::from_value(json!({
                "t": "MESSAGE_DELETE", "d": { "id": id.to_string(), "channelId": "chat" }
            }))
            .unwrap()
        };
        voice.apply_delta(delete(2));
        assert!(voice.selection.is_some());
        voice.apply_delta(delete(3));
        assert!(voice.selection.is_none());
        assert!(main.selection.is_some());
        main.clear();
        assert!(main.selection.is_none());
    }
}
