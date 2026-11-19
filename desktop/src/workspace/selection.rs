use crate::locale::tr;
use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    actions, div, App, ClipboardItem, Context, Entity, HighlightStyle, KeyBinding, MouseButton,
    StyledText, TextLayout,
};
use gpui_component::Theme;
use postline_core::Message;

use super::{
    chat::{author_name, message_time},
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
    pub(super) dragging: bool,
}

impl Selection {
    fn range(&self, message: &Message) -> Option<Range<usize>> {
        if self.anchor == self.head {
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
}

impl Workspace {
    pub(super) fn copy_selection(&self, cx: &mut App) {
        if let Some(content) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(content));
        }
    }

    pub(super) fn has_selection(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selection.anchor != selection.head)
    }

    fn selected_text(&self) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let start_id = selection.anchor.id.min(selection.head.id);
        let end_id = selection.anchor.id.max(selection.head.id);
        let messages = self.timeline.items();
        let first = messages.partition_point(|message| message.id < start_id);
        let mut parts = messages[first..]
            .iter()
            .take_while(|message| message.id <= end_id)
            .filter_map(|message| {
                let range = selection.range(message)?;
                Some((message, &message.content[range]))
            });
        let (first, text) = parts.next()?;
        let Some((second, second_text)) = parts.next() else {
            return Some(text.to_owned());
        };
        let format_part = |message: &Message, text: &str| {
            let name = author_name(self, message);
            let date = message_time(message)
                .map(|time| crate::locale::date(&time, crate::locale::DateStyle::Date))
                .unwrap_or_else(|| tr("app.no_date").into());
            format!("{name} - {date}: {text}")
        };
        let mut output = format_part(first, text);
        for (message, text) in std::iter::once((second, second_text)).chain(parts) {
            output.push('\n');
            output.push_str(&format_part(message, text));
        }
        Some(output)
    }
}

pub(super) fn message_text(
    view: &Entity<Workspace>,
    message: &Message,
    selectable: bool,
    cx: &App,
) -> (impl IntoElement, TextLayout) {
    let colors = Theme::global(cx).colors;
    let range = view
        .read(cx)
        .selection
        .as_ref()
        .filter(|_| selectable)
        .and_then(|selection| selection.range(message));
    let text = StyledText::new(message.content.clone()).with_highlights(range.map(|range| {
        (
            range,
            HighlightStyle {
                background_color: Some(colors.ring.opacity(0.40)),
                ..Default::default()
            },
        )
    }));
    let layout = text.layout().clone();
    let hit_layout = layout.clone();
    let id = message.id;
    let view = view.downgrade();
    (
        div()
            .id(("select-message-text", id))
            .child(text)
            .when(selectable, |row| {
                row.cursor_text().on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    let byte = hit_layout
                        .index_for_position(event.position)
                        .unwrap_or_else(|byte| byte);
                    let endpoint = Endpoint { id, byte };
                    let _ = view.update(cx, |view, cx| {
                        let anchor = if event.modifiers.shift {
                            view.selection
                                .as_ref()
                                .map_or(endpoint, |selection| selection.anchor)
                        } else {
                            endpoint
                        };
                        view.selection = Some(Selection {
                            anchor,
                            head: endpoint,
                            dragging: true,
                        });
                        view.chat_focus.focus(window);
                        cx.notify();
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                })
            }),
        layout,
    )
}

pub(super) fn extend_selection(
    view: &mut Workspace,
    id: u64,
    layout: &TextLayout,
    event: &gpui::MouseMoveEvent,
    cx: &mut Context<Workspace>,
) {
    let Some(selection) = view
        .selection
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
