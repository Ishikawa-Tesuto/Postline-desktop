use std::{
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use gpui::{
    div, img, prelude::*, px, uniform_list, AppContext, Context, Entity, Pixels, Point,
    RenderImage, ScrollStrategy, UniformListScrollHandle, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    Disableable, Selectable,
};

use unicode_segmentation::UnicodeSegmentation;

use super::{media_player::Surface, Workspace};
use crate::{
    appearance::AppearancePreferences,
    locale::tr,
    ui::{
        controls::Button,
        motion::{popup_scale, Motion},
        popup::{Kind, Style},
    },
};

const CATEGORIES: &[(u8, &str, &str)] = &[
    (0, "picker.faces", "😀"),
    (1, "picker.people", "👋"),
    (3, "picker.nature", "🐱"),
    (4, "picker.food", "🍕"),
    (5, "picker.travel", "🚗"),
    (6, "picker.activities", "⚽"),
    (7, "picker.objects", "💡"),
    (8, "picker.symbols", "💟"),
    (9, "picker.flags", "🏳️"),
];

struct Emoji {
    category: u8,
    glyph: &'static str,
    english: &'static str,
    russian: &'static str,
    search: String,
    ordinal: usize,
    image: OnceLock<Option<Arc<RenderImage>>>,
}

fn emoji_catalog() -> &'static [Emoji] {
    static CATALOG: OnceLock<Vec<Emoji>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        include_str!("../../assets/emoji/emoji.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .enumerate()
            .map(|(ordinal, line)| {
                let mut fields = line.split('\t');
                let category = fields.next().unwrap().parse().unwrap();
                let glyph = fields.next().unwrap();
                let english = fields.next().unwrap();
                let russian = fields.next().unwrap();
                let search = format!("{glyph} {english} {russian}").to_lowercase();
                Emoji {
                    category,
                    glyph,
                    english,
                    russian,
                    search,
                    ordinal,
                    image: OnceLock::new(),
                }
            })
            .collect()
    })
}

impl Emoji {
    // Each index entry points to one pre-rendered Noto tile.
    fn image_bytes(&self) -> Option<&'static [u8]> {
        const PACK: &[u8] = include_bytes!("../../assets/emoji/noto-color.pack");
        let entry = self.ordinal * 8;
        let offset = u32::from_le_bytes(PACK.get(entry..entry + 4)?.try_into().ok()?) as usize;
        let len = u32::from_le_bytes(PACK.get(entry + 4..entry + 8)?.try_into().ok()?) as usize;
        let start = emoji_catalog().len() * 8 + offset;
        PACK.get(start..start + len)
    }

    fn image(&self) -> Option<Arc<RenderImage>> {
        self.image.get_or_init(|| {
            self.image_bytes()
                .and_then(crate::server_icons::decode_attachment_ref)
        }).clone()
    }

    fn visual(&self, size: Pixels) -> gpui::AnyElement {
        if let Some(image) = self.image() {
            img(image)
                .size(size)
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element()
        } else {
            div()
                .size(size)
                .text_size(size)
                .child(self.glyph)
                .into_any_element()
        }
    }

    fn name(&self) -> &'static str {
        if postline_core::locale::current_language().key() == "ru" && !self.russian.is_empty() {
            self.russian
        } else {
            self.english
        }
    }
}

pub(super) fn emoji_text(content: &str) -> gpui::StyledText {
    gpui::StyledText::new(content.to_owned()).with_inline_images(inline_emoji_images(content))
}

fn inline_emoji_images(content: &str) -> Vec<(Range<usize>, Arc<RenderImage>)> {
    static LOOKUP: OnceLock<HashMap<&'static str, &'static Emoji>> = OnceLock::new();
    if content.is_ascii() {
        return Vec::new();
    }
    let catalog = LOOKUP.get_or_init(|| {
        let mut lookup: HashMap<_, _> = emoji_catalog().iter().map(|emoji| (emoji.glyph, emoji)).collect();
        for emoji in emoji_catalog() {
            if let Some(glyph) = emoji.glyph.strip_suffix('\u{fe0f}') {
                lookup.entry(glyph).or_insert(emoji);
            }
        }
        lookup
    });
    content.grapheme_indices(true)
        .filter_map(|(index, grapheme)| {
            let emoji = catalog.get(grapheme).or_else(|| {
                grapheme.strip_suffix('\u{fe0f}').and_then(|plain| catalog.get(plain))
            })?;
            Some((index..index + grapheme.len(), emoji.image()?))
        }).collect()
}

fn normalize_query(query: &str) -> String {
    query
        .trim()
        .trim_matches(':')
        .replace('_', " ")
        .to_lowercase()
}

struct Sticker {
    id: &'static str,
    label: &'static str,
    bytes: &'static [u8],
    image: OnceLock<Option<std::sync::Arc<RenderImage>>>,
}

static STICKERS: [Sticker; 4] = [
    Sticker {
        id: "hello",
        label: "picker.hello",
        bytes: include_bytes!("../../assets/stickers/hello.png"),
        image: OnceLock::new(),
    },
    Sticker {
        id: "love",
        label: "picker.love",
        bytes: include_bytes!("../../assets/stickers/love.png"),
        image: OnceLock::new(),
    },
    Sticker {
        id: "thanks",
        label: "picker.thanks",
        bytes: include_bytes!("../../assets/stickers/thanks.png"),
        image: OnceLock::new(),
    },
    Sticker {
        id: "sleep",
        label: "picker.sleep",
        bytes: include_bytes!("../../assets/stickers/sleep.png"),
        image: OnceLock::new(),
    },
];

impl Sticker {
    fn image(&self) -> Option<std::sync::Arc<RenderImage>> {
        self.image
            .get_or_init(|| crate::server_icons::decode_attachment_ref(self.bytes))
            .clone()
    }
}

pub(super) fn render_sticker(id: &str) -> gpui::AnyElement {
    let sticker = STICKERS.iter().find(|sticker| sticker.id == id);
    let Some((sticker, image)) =
        sticker.and_then(|sticker| sticker.image().map(|image| (sticker, image)))
    else {
        return div()
            .text_sm()
            .child(tr("picker.sticker"))
            .into_any_element();
    };
    div()
        .id(sticker.id)
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tr(sticker.label)).build(window, cx)
        })
        .w(px(144.))
        .max_w_full()
        .h(px(144.))
        .child(img(image).size_full().object_fit(gpui::ObjectFit::Contain))
        .into_any_element()
}

pub(super) struct Picker {
    surface: Surface,
    channel: String,
    anchor: Point<Pixels>,
    query: Entity<InputState>,
    stickers: bool,
    category: Option<u8>,
    filter: String,
    entries: Rc<Vec<&'static Emoji>>,
    preview: Option<usize>,
    scroll: UniformListScrollHandle,
    motion: Motion,
}

impl Picker {
    fn rebuild_emoji_grid(&mut self) {
        self.entries = Rc::new(
            emoji_catalog()
                .iter()
                .filter(|item| {
                    if self.filter.is_empty() {
                        self.category
                            .is_none_or(|category| category == item.category)
                    } else {
                        self.filter
                            .split_whitespace()
                            .all(|word| item.search.contains(word))
                    }
                })
                .collect(),
        );
        self.preview = None;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn update_query(&mut self, value: &str) -> bool {
        let filter = normalize_query(value);
        if filter == self.filter {
            return false;
        }
        self.filter = filter;
        self.rebuild_emoji_grid();
        true
    }
}

impl Workspace {
    pub(super) fn open_chat_picker(
        &mut self,
        surface: Surface,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else {
            return;
        };
        if self.popup_closed_on_press(super::menus::PopupTrigger::ChatPicker(surface), anchor) {
            return;
        }
        if self.chat_picker.as_ref().is_some_and(|picker| {
            picker.surface == surface && picker.channel == channel && !picker.motion.closing()
        }) {
            self.close_chat_picker(true, window, cx);
            return;
        }
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("picker.search")));
        cx.subscribe(&query, |view, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let value = input.read(cx).value();
            if let Some(picker) = view.chat_picker.as_mut() {
                if picker.query == input && picker.update_query(&value) {
                    cx.notify();
                }
            }
        })
        .detach();
        query.update(cx, |input, cx| input.focus(window, cx));
        self.chat_picker = Some(Picker {
            surface,
            channel,
            anchor,
            query,
            stickers: false,
            category: Some(0),
            filter: String::new(),
            entries: Rc::new(
                emoji_catalog()
                    .iter()
                    .filter(|item| item.category == 0)
                    .collect(),
            ),
            preview: None,
            scroll: UniformListScrollHandle::new(),
            motion: Style::get(Kind::Popover, cx).motion(cx),
        });
        cx.notify();
    }

    fn send_chat_sticker(
        &mut self,
        surface: Surface,
        channel: &str,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.session.clone() else {
            return false;
        };
        if self.channel_id_on_surface(surface) != Some(channel)
            || self.editing_on(surface).is_some()
            || !self.chat_live(surface)
        {
            return false;
        }
        let outgoing = super::drafts::Outgoing {
            nonce: super::drafts::next_nonce(),
            sticker_id: Some(id.to_owned()),
            reply_to: self.drafts.get(channel).and_then(|draft| draft.reply_to),
            sending: true,
            ..Default::default()
        };
        let channel = channel.to_owned();
        self.outbox
            .entry(channel.clone())
            .or_default()
            .push(outgoing.clone());
        self.set_reply_for(channel.clone(), None, cx);
        self.start_outgoing_request(session, channel, outgoing, cx);
        true
    }

    fn close_chat_picker(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.chat_picker.as_mut() else {
            return;
        };
        if picker.motion.closing() {
            return;
        }
        let query_id = picker.query.entity_id();
        let surface = picker.surface;
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        if let Some(duration) = picker.motion.close(animated) {
            let timer = cx.background_executor().timer(duration);
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    if view
                        .chat_picker
                        .as_ref()
                        .is_some_and(|picker| picker.query.entity_id() == query_id)
                    {
                        view.chat_picker = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.chat_picker = None;
        }
        if restore_focus && self.channel_id_on_surface(surface).is_some() {
            self.composer_input(surface)
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn chat_picker_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let picker = self.chat_picker.as_ref()?;
        if self.channel_id_on_surface(picker.surface) != Some(picker.channel.as_str())
            || self.modal.is_some()
        {
            return None;
        }
        let query = &picker.filter;
        let stickers = picker.stickers;
        let size = window.viewport_size();
        let width = px(410.).min((size.width - px(16.)).max(px(1.)));
        let height = px(410.).min((size.height - px(16.)).max(px(1.)));
        let style = Style::get(Kind::Popover, cx);
        let progress = picker.motion.frame(window, cx.entity_id());
        let closing = picker.motion.closing();
        let surface = picker.surface;
        let channel = picker.channel.clone();
        let content = if stickers {
            let editing = self.editing_on(surface).is_some();
            let disabled = editing || !self.chat_live(surface);
            let mut matching = STICKERS
                .iter()
                .filter(|item| {
                    tr(item.label).to_lowercase().contains(query.as_str())
                        || item.id.contains(query.as_str())
                })
                .peekable();
            div()
                .flex_1()
                .min_h(px(0.))
                .id("sticker-grid")
                .overflow_y_scroll()
                .when(matching.peek().is_none(), |body| {
                    body.child(tr("picker.empty"))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(matching.map(|sticker| {
                            let channel = channel.clone();
                            Button::new(sticker.id)
                                .ghost()
                                .size(px(76.))
                                .disabled(disabled)
                                .tooltip(tr(sticker.label))
                                .children(sticker.image().map(|image| {
                                    img(image)
                                        .size(px(62.))
                                        .object_fit(gpui::ObjectFit::Contain)
                                }))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if view.send_chat_sticker(surface, &channel, sticker.id, cx) {
                                        view.close_chat_picker(true, window, cx);
                                    }
                                }))
                        })),
                )
                .into_any_element()
        } else {
            let theme = gpui_component::Theme::global(cx);
            let colors = theme.colors;
            let entries = picker.entries.clone();
            let sidebar = query.is_empty() && width >= px(154.);
            let sidebar_width = if sidebar { px(40.) } else { px(0.) };
            let columns = ((f32::from(width - style.padding * 2. - sidebar_width - px(14.)) / 36.)
                .floor() as usize)
                .max(1);
            let rows = entries.len().div_ceil(columns);
            let view = cx.weak_entity();
            let group = if query.is_empty() {
                CATEGORIES
                    .iter()
                    .find(|(id, _, _)| Some(*id) == picker.category)
                    .map_or("picker.all", |(_, name, _)| *name)
            } else {
                "picker.search"
            };

            let categories = div()
                .id("emoji-categories")
                .w(sidebar_width)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .border_r_1()
                .border_color(colors.border)
                .children(
                    std::iter::once((None, "picker.all", "⭐"))
                        .chain(
                            CATEGORIES
                                .iter()
                                .map(|&(id, name, icon)| (Some(id), name, icon)),
                        )
                        .map(|(category, name, icon)| {
                            let icon = emoji_catalog().iter().find(|item| item.glyph == icon);
                            Button::new(name)
                                .ghost()
                                .compact()
                                .size(px(30.))
                                .selected(picker.category == category)
                                .tooltip(tr(name))
                                .children(icon.map(|item| item.visual(px(18.))))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(picker) = view.chat_picker.as_mut() {
                                        if picker.category != category {
                                            picker.category = category;
                                            picker.rebuild_emoji_grid();
                                            cx.notify();
                                        }
                                    }
                                }))
                        }),
                );

            let grid = uniform_list("emoji-grid", rows, move |range, _, _| {
                range
                    .map(|row| {
                        let start = row * columns;
                        let end = (start + columns).min(entries.len());
                        div()
                            .h(px(36.))
                            .flex()
                            .children(entries[start..end].iter().map(|item| {
                                let glyph = item.glyph;
                                let ordinal = item.ordinal;
                                let channel = channel.clone();
                                let hover_view = view.clone();
                                let click_view = view.clone();
                                div()
                                    .id(glyph)
                                    .on_hover(move |hovered, _, cx| {
                                        if !*hovered {
                                            return;
                                        }
                                        let _ = hover_view.update(cx, |view, cx| {
                                            if let Some(picker) = view.chat_picker.as_mut() {
                                                if picker.preview != Some(ordinal) {
                                                    picker.preview = Some(ordinal);
                                                    cx.notify();
                                                }
                                            }
                                        });
                                    })
                                    .child(
                                        Button::new(glyph)
                                            .ghost()
                                            .compact()
                                            .size(px(36.))
                                            .p_0()
                                            .child(item.visual(px(28.)))
                                            .tooltip(item.name())
                                            .on_click(move |_, window, cx| {
                                                let _ = click_view.update(cx, |view, cx| {
                                                    if view.channel_id_on_surface(surface)
                                                        != Some(channel.as_str())
                                                    {
                                                        return;
                                                    }
                                                    view.composer_input(surface).update(
                                                        cx,
                                                        |input, cx| {
                                                            input.replace(glyph, window, cx);
                                                        },
                                                    );
                                                    view.close_chat_picker(true, window, cx);
                                                });
                                            }),
                                    )
                            }))
                    })
                    .collect()
            })
            .track_scroll(picker.scroll.clone())
            .min_h(px(0.))
            .flex_1()
            .w_full();

            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .gap_2()
                        .when(sidebar, |body| body.child(categories))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .min_h(px(0.))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .px_1()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(tr(group)),
                                )
                                .when(rows == 0, |body| {
                                    body.child(div().px_1().text_sm().child(tr("picker.empty")))
                                })
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h(px(0.))
                                        .flex()
                                        .child(grid)
                                        .vertical_scrollbar(&picker.scroll),
                                ),
                        ),
                )
                .child(
                    div()
                        .h(px(36.))
                        .flex_shrink_0()
                        .flex()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .px_2()
                        .border_t_1()
                        .border_color(colors.border)
                        .when_some(
                            picker.preview.and_then(|index| emoji_catalog().get(index)),
                            |footer, item| {
                                footer.child(item.visual(px(24.))).child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_sm()
                                        .truncate()
                                        .child(item.name()),
                                )
                            },
                        ),
                )
                .into_any_element()
        };
        Some(
            gpui::deferred(
                style
                    .shell("chat-picker")
                    .absolute()
                    .paint_transition(popup_scale(progress), progress)
                    .left(
                        (picker.anchor.x - width)
                            .clamp(px(8.), (size.width - width - px(8.)).max(px(8.))),
                    )
                    .top(
                        (picker.anchor.y - height - px(12.))
                            .clamp(px(8.), (size.height - height - px(8.)).max(px(8.))),
                    )
                    .w(width)
                    .h(height)
                    .p(style.padding)
                    .gap_2()
                    .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                        if let Some(picker) = &view.chat_picker {
                            view.note_popup_outside_press(super::menus::PopupTrigger::ChatPicker(picker.surface), event.position);
                        }
                        view.close_chat_picker(false, window, cx);
                    }))
                    .on_key_down(cx.listener(
                        move |view, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                view.close_chat_picker(true, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(div().flex().gap_2().children(
                        [(false, "picker.emoji"), (true, "picker.stickers")].map(|(tab, label)| {
                            Button::new(label)
                                .ghost()
                                .label(tr(label))
                                .selected(tab == stickers)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(picker) = view.chat_picker.as_mut() {
                                        picker.stickers = tab;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ))
                    .child(Input::new(&picker.query))
                    .child(content)
                    .when(closing, |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inline_emoji_uses_picker_artwork_and_preserves_utf8_ranges() {
        let text = "Текст 😃\n👋🏽 и 🚀";
        let images = inline_emoji_images(text);
        let glyphs: Vec<_> = images.iter().map(|(range, _)| &text[range.clone()]).collect();
        assert_eq!(glyphs, ["😃", "👋🏽", "🚀"]);
        for (glyph, (_, image)) in glyphs.into_iter().zip(images) {
            let item = emoji_catalog().iter().find(|item| item.glyph == glyph).unwrap();
            assert!(Arc::ptr_eq(&image, &item.image().unwrap()));
        }
    }

    use super::*;

    #[test]
    fn noto_pack_has_artwork_for_every_catalog_entry() {
        let catalog = emoji_catalog();
        assert_eq!(catalog.len(), 3944);
        for emoji in catalog {
            let bytes = emoji.image_bytes().expect(emoji.english);
            let image = image::load_from_memory(bytes).expect(emoji.english);
            assert_eq!((image.width(), image.height()), (48, 48));
            assert!(image.to_rgba8().pixels().any(|pixel| pixel[3] > 0));
        }
    }

    #[test]
    fn normalized_search_ignores_shortcut_formatting() {
        assert_eq!(normalize_query(" :Smiling_Face: "), "smiling face");
        assert_eq!(normalize_query(" УЛЫБКА "), "улыбка");
    }
}
