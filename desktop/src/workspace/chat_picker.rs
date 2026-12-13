use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::PathBuf,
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

const FAVORITES: &str = "picker.favorites";
const FREQUENT: &str = "picker.frequent";
const FREQUENT_LIMIT: usize = 32;
const EMOJI_ROW_HEIGHT: f32 = 36.;

fn active_category(header_rows: &[usize], scroll_top: Pixels, max_scroll: Pixels) -> usize {
    if max_scroll > px(0.) && scroll_top + px(0.5) >= max_scroll {
        return header_rows.len().saturating_sub(1);
    }
    let top_row = (scroll_top / px(EMOJI_ROW_HEIGHT)).floor() as usize;
    header_rows.partition_point(|row| *row <= top_row).saturating_sub(1)
}

fn picker_emoji() -> &'static [&'static Emoji] {
    static EMOJI: OnceLock<Vec<&'static Emoji>> = OnceLock::new();
    EMOJI.get_or_init(|| emoji_catalog().iter().filter(|emoji| {
        !emoji.glyph.chars().any(|ch| matches!(ch, '\u{1f3fb}'..='\u{1f3ff}'))
    }).collect())
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct EmojiPreferences {
    favorites: Vec<String>,
    uses: HashMap<String, u32>,
    #[serde(skip)]
    quick: Vec<&'static str>,
}

impl EmojiPreferences {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("Postline").join("emoji.json"))
    }

    pub(super) fn load() -> Self {
        let mut preferences: Self = Self::path().and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        preferences.refresh_quick_reactions();
        preferences
    }

    pub(super) fn quick_reactions(&self) -> impl Iterator<Item = &str> {
        self.quick.iter().copied()
    }

    fn refresh_quick_reactions(&mut self) {
        let known = |glyph: &str| picker_emoji().iter().find(|emoji| emoji.glyph == glyph).map(|emoji| emoji.glyph);
        let mut frequent: Vec<_> = self.uses.iter().collect();
        frequent.sort_unstable_by_key(|(glyph, count)| (std::cmp::Reverse(**count), *glyph));
        let mut quick = Vec::with_capacity(3);
        for glyph in self.favorites.iter().map(String::as_str)
            .chain(frequent.into_iter().map(|(glyph, _)| glyph.as_str()))
            .filter_map(known)
            .chain(["👍", "❤️", "😂"])
        {
            if !quick.contains(&glyph) {
                quick.push(glyph);
                if quick.len() == 3 { break; }
            }
        }
        self.quick = quick;
    }

    fn save(&self) -> anyhow::Result<()> {
        let Some(path) = Self::path() else { return Ok(()); };
        let parent = path.parent().expect("emoji config has a parent");
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(path)?;
        Ok(())
    }

    fn toggle_favorite(&mut self, glyph: &str) {
        if let Some(position) = self.favorites.iter().position(|item| item == glyph) {
            self.favorites.remove(position);
        } else {
            self.favorites.push(glyph.to_owned());
        }
    }

    fn is_favorite(&self, glyph: &str) -> bool {
        self.favorites.iter().any(|item| item == glyph)
    }

    fn used(&mut self, glyph: &str) {
        let count = self.uses.entry(glyph.to_owned()).or_default();
        *count = count.saturating_add(1);
    }
}

enum EmojiRow {
    Header(&'static str),
    Hint(&'static str),
    Tiles(Vec<&'static Emoji>),
}

fn emoji_rows(
    columns: usize,
    filter: &str,
    matches: &[&'static Emoji],
    preferences: Option<&EmojiPreferences>,
) -> Vec<EmojiRow> {
    let mut rows = Vec::new();
    if !filter.is_empty() {
        rows.push(EmojiRow::Header("picker.search"));
        if matches.is_empty() {
            rows.push(EmojiRow::Hint("picker.empty"));
        }
        rows.extend(matches.chunks(columns).map(|items| EmojiRow::Tiles(items.to_vec())));
        return rows;
    }
    let favorites: Vec<_> = preferences.into_iter().flat_map(|preferences| {
        preferences.favorites.iter().filter_map(|glyph| {
            picker_emoji().iter().copied().find(|emoji| emoji.glyph == glyph)
        })
    }).collect();
    let mut frequent: Vec<_> = preferences.into_iter().flat_map(|preferences| {
        picker_emoji().iter().copied().filter_map(|emoji| {
            preferences.uses.get(emoji.glyph).map(|&count| (emoji, count))
        })
    }).collect();
    frequent.sort_unstable_by_key(|(emoji, count)| (std::cmp::Reverse(*count), emoji.ordinal));

    rows.push(EmojiRow::Header(FAVORITES));
    if favorites.is_empty() {
        rows.push(EmojiRow::Hint("picker.favorites_hint"));
    } else {
        rows.extend(favorites.chunks(columns).map(|items| EmojiRow::Tiles(items.to_vec())));
    }
    rows.push(EmojiRow::Header(FREQUENT));
    if frequent.is_empty() {
        rows.push(EmojiRow::Hint("picker.frequent_empty"));
    } else {
        let items: Vec<_> = frequent.into_iter().take(FREQUENT_LIMIT).map(|(emoji, _)| emoji).collect();
        rows.extend(items.chunks(columns).map(|items| EmojiRow::Tiles(items.to_vec())));
    }
    for &(category, label, _) in CATEGORIES {
        rows.push(EmojiRow::Header(label));
        let items: Vec<_> = picker_emoji().iter().copied()
            .filter(|item| item.category == category)
            .collect();
        rows.extend(items.chunks(columns).map(|items| EmojiRow::Tiles(items.to_vec())));
    }
    rows
}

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

pub(super) fn inline_emoji_images(content: &str) -> Vec<(Range<usize>, Arc<RenderImage>)> {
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
            crate::ui::popup::tooltip(tr(sticker.label), window, cx)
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
    reaction_message: Option<u64>,
    filter: String,
    entries: Vec<&'static Emoji>,
    rows: RefCell<Option<(usize, Rc<Vec<EmojiRow>>)>>,
    preview: Option<usize>,
    scroll: UniformListScrollHandle,
    category_scroll: UniformListScrollHandle,
    active_category: usize,
    category_viewport: Pixels,
    motion: Motion,
}

impl Picker {
    fn rebuild_emoji_grid(&mut self) {
        self.entries = picker_emoji().iter().copied()
            .filter(|item| !self.filter.is_empty() && self.filter
                .split_whitespace().all(|word| item.search.contains(word)))
            .collect();
        self.rows.get_mut().take();
        self.active_category = 0;
        self.category_viewport = px(0.);
        self.preview = None;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn rows(&self, columns: usize, preferences: Option<&EmojiPreferences>) -> Rc<Vec<EmojiRow>> {
        let mut cache = self.rows.borrow_mut();
        if let Some((cached_columns, rows)) = cache.as_ref() {
            if *cached_columns == columns {
                return Rc::clone(rows);
            }
        }
        let rows = Rc::new(emoji_rows(columns, &self.filter, &self.entries, preferences));
        *cache = Some((columns, Rc::clone(&rows)));
        rows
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
        reaction_message: Option<u64>,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_picker_tab(surface, reaction_message, false, anchor, window, cx);
    }

    pub(super) fn open_picker_tab(
        &mut self,
        surface: Surface,
        reaction_message: Option<u64>,
        stickers: bool,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else {
            return;
        };
        if reaction_message.is_some_and(|id| {
            !self.chat_live(surface)
                || self.message_on_surface(id, surface).is_none_or(|message| message.is_system_membership())
        }) {
            return;
        }
        if self.popup_closed_on_press(super::menus::PopupTrigger::ChatPicker(surface, reaction_message, stickers), anchor) {
            return;
        }
        if self.chat_picker.as_ref().is_some_and(|picker| {
            picker.surface == surface && picker.channel == channel
                && picker.reaction_message == reaction_message && !picker.motion.closing()
        }) {
            if let Some(picker) = self.chat_picker.as_mut().filter(|p| p.stickers != stickers) {
                picker.stickers = stickers;
                picker.anchor = anchor;
                cx.notify();
            } else {
                self.close_chat_picker(true, window, cx);
            }
            return;
        }
        self.emoji_preferences.get_or_insert_with(EmojiPreferences::load);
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
            stickers,
            reaction_message,
            filter: String::new(),
            entries: Vec::new(),
            rows: RefCell::new(None),
            preview: None,
            scroll: UniformListScrollHandle::new(),
            category_scroll: UniformListScrollHandle::new(),
            active_category: 0,
            category_viewport: px(0.),
            motion: Style::get(Kind::Popover, cx).motion(cx),
        });
        cx.notify();
    }

    fn update_emoji_preferences(
        &mut self, update: impl FnOnce(&mut EmojiPreferences), cx: &mut Context<Self>,
    ) {
        let preferences = self.emoji_preferences.get_or_insert_with(EmojiPreferences::load);
        update(preferences);
        preferences.refresh_quick_reactions();
        if let Err(error) = preferences.save() {
            eprintln!("Postline emoji preferences: {error:#}");
        }
        if let Some(picker) = &mut self.chat_picker {
            picker.rows.get_mut().take();
        }
        cx.notify();
    }

    pub(super) fn record_emoji_use(&mut self, glyph: &str, cx: &mut Context<Self>) {
        if picker_emoji().iter().any(|emoji| emoji.glyph == glyph) {
            self.update_emoji_preferences(|preferences| preferences.used(glyph), cx);
        }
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
            || picker.reaction_message.is_some_and(|id| self.message_on_surface(id, picker.surface).is_none())
        {
            return None;
        }
        let query = &picker.filter;
        let stickers = picker.stickers;
        let reaction_message = picker.reaction_message;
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
            let sidebar = query.is_empty() && width >= px(154.);
            let sidebar_width = if sidebar { px(40.) } else { px(0.) };
            let columns = ((f32::from(width - style.padding * 2. - sidebar_width - px(14.)) / 36.)
                .floor() as usize)
                .max(1);
            let rows = picker.rows(columns, self.emoji_preferences.as_ref());
            let view = cx.weak_entity();
            let query_id = picker.query.entity_id();
            let categories: Vec<_> = [(FAVORITES, "⭐"), (FREQUENT, "🕒")]
                .into_iter()
                .chain(CATEGORIES.iter().map(|&(_, label, icon)| (label, icon)))
                .filter_map(|(label, icon)| {
                    let row = rows.iter().position(|row| matches!(row, EmojiRow::Header(key) if *key == label))?;
                    Some((label, icon, row))
                })
                .collect();
            let header_rows: Vec<_> = categories.iter().map(|&(_, _, row)| row).collect();
            let category_view = view.clone();
            let selected = picker.active_category;
            let category_list = uniform_list("emoji-categories", categories.len(), move |range, _, _| {
                range.map(|index| {
                    let (label, glyph, row) = categories[index];
                    let icon = emoji_catalog().iter().find(|item| item.glyph == glyph);
                    let view = category_view.clone();
                    div().h(px(34.)).flex().items_center().justify_center()
                        .child(Button::new(label).compact().size(px(30.))
                            .when(index != selected, |button| button.ghost())
                            .when(index == selected, |button| {
                                button.primary().border_1().border_color(colors.primary)
                            })
                            .tooltip(tr(label))
                            .children(icon.map(|item| item.visual(px(18.))))
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    if let Some(picker) = view.chat_picker.as_mut() {
                                        picker.scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
                                        cx.notify();
                                    }
                                });
                            }))
                }).collect()
            }).track_scroll(picker.category_scroll.clone()).size_full();
            let grid_scroll = picker.scroll.clone();
            let category_observer = cx.weak_entity();
            let category_viewport = picker.category_viewport;
            // Observe the laid-out grid so wheel, scrollbar dragging, and category
            // jumps all report the same position, including the clamped end.
            let sync_categories = gpui::canvas(|_, _, _| {}, move |bounds, _, window, cx| {
                let state = grid_scroll.0.borrow();
                let Some(size) = state.last_item_size else { return; };
                let scroll_top = -state.base_handle.offset().y;
                let active = active_category(&header_rows, scroll_top, size.contents.height - size.item.height);
                let height = bounds.size.height;
                if active == selected && height == category_viewport { return; }
                let view = category_observer.clone();
                window.defer(cx, move |_, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if let Some(picker) = view.chat_picker.as_mut().filter(|picker| {
                            picker.query.entity_id() == query_id && picker.filter.is_empty() && !picker.stickers
                        }) {
                            if active != picker.active_category || height != picker.category_viewport {
                                picker.active_category = active;
                                picker.category_viewport = height;
                                picker.category_scroll.scroll_to_item_strict(active, ScrollStrategy::Center);
                                cx.notify();
                            }
                        }
                    });
                });
            }).absolute().inset_0();

            let grid = uniform_list("emoji-grid", rows.len(), move |range, _, _| {
                range.map(|row| {
                    let line = div().id(("emoji-row", row)).h(px(EMOJI_ROW_HEIGHT)).flex().items_center();
                    match &rows[row] {
                        EmojiRow::Header(label) => line.px_1().text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD).child(tr(label)),
                        EmojiRow::Hint(label) => line.px_1().text_xs()
                            .text_color(colors.muted_foreground).child(div().truncate().child(tr(label))),
                        EmojiRow::Tiles(items) => line.children(items.iter().map(|item| {
                                let glyph = item.glyph;
                                let ordinal = item.ordinal;
                                let channel = channel.clone();
                                let hover_view = view.clone();
                                let click_view = view.clone();
                                let favorite_view = view.clone();
                                div()
                                    .id(glyph)
                                    .on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = favorite_view.update(cx, |view, cx| {
                                            view.update_emoji_preferences(|preferences| preferences.toggle_favorite(glyph), cx);
                                        });
                                    })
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
                                                    if view.channel_id_on_surface(surface) != Some(channel.as_str())
                                                        || !view.chat_picker.as_ref().is_some_and(|picker| picker.query.entity_id() == query_id)
                                                    {
                                                        return;
                                                    }
                                                    if let Some(id) = reaction_message {
                                                        if !view.toggle_message_reaction(surface, id, glyph, cx) {
                                                            return;
                                                        }
                                                    } else {
                                                        view.composer_input(surface).update(cx, |input, cx| {
                                                            input.replace(glyph, window, cx);
                                                        });
                                                        view.record_emoji_use(glyph, cx);
                                                    }
                                                    view.close_chat_picker(true, window, cx);
                                                });
                                            }),
                                    )
                            })),
                    }
                }).collect()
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
                        .when(sidebar, |body| body.child(
                            div().w(sidebar_width).flex_shrink_0().min_h(px(0.))
                                .border_r_1().border_color(colors.border).child(category_list),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .min_h(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h(px(0.))
                                        .flex()
                                        .child(grid)
                                        .when(sidebar, |grid| grid.child(sync_categories))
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
                                ).child({
                                    let favorite = self.emoji_preferences.as_ref()
                                        .is_some_and(|preferences| preferences.is_favorite(item.glyph));
                                    Button::new("favorite-emoji").ghost().compact().size(px(28.))
                                        .selected(favorite).label(if favorite { "★" } else { "☆" })
                                        .tooltip(tr(if favorite { "picker.remove_favorite" } else { "picker.add_favorite" }))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.update_emoji_preferences(|preferences| preferences.toggle_favorite(item.glyph), cx);
                                        }))
                                })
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
                    .overflow_hidden()
                    .p(style.padding)
                    .gap_2()
                    .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                        if let Some(picker) = &view.chat_picker {
                            view.note_popup_outside_press(super::menus::PopupTrigger::ChatPicker(picker.surface, picker.reaction_message, picker.stickers), event.position);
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
                    .when(reaction_message.is_some(), |body| {
                        body.child(div().text_sm().child(tr("messages.add_reaction")))
                    })
                    .when(reaction_message.is_none(), |body| body.child(div().flex().gap_2().children(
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
                    )))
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
    fn active_emoji_category_uses_top_visible_row_and_reaches_last_at_bottom() {
        let headers = [0, 3, 5, 10];
        assert_eq!(active_category(&headers, px(0.), px(350.)), 0);
        assert_eq!(active_category(&headers, px(107.), px(350.)), 0);
        assert_eq!(active_category(&headers, px(108.), px(350.)), 1);
        assert_eq!(active_category(&headers, px(200.), px(350.)), 2);
        assert_eq!(active_category(&headers, px(350.), px(350.)), 3);
    }

    #[test]
    fn picker_excludes_skin_tones_and_preserves_section_order() {
        let mut preferences = EmojiPreferences::default();
        preferences.toggle_favorite("👍");
        preferences.toggle_favorite("👍🏿");
        preferences.used("😀");
        preferences.used("🚀");
        preferences.used("🚀");
        let rows = emoji_rows(8, "", &[], Some(&preferences));
        let headers: Vec<_> = rows.iter().filter_map(|row| match row {
            EmojiRow::Header(label) => Some(*label),
            _ => None,
        }).collect();
        let expected: Vec<_> = [FAVORITES, FREQUENT].into_iter()
            .chain(CATEGORIES.iter().map(|&(_, label, _)| label)).collect();
        assert_eq!(headers, expected);
        let EmojiRow::Tiles(favorites) = &rows[1] else { panic!("missing favorites") };
        assert_eq!(favorites.iter().map(|emoji| emoji.glyph).collect::<Vec<_>>(), ["👍"]);
        let EmojiRow::Tiles(frequent) = &rows[3] else { panic!("missing frequent emoji") };
        assert_eq!(frequent.iter().map(|emoji| emoji.glyph).collect::<Vec<_>>(), ["🚀", "😀"]);
        assert!(rows.iter().filter_map(|row| match row {
            EmojiRow::Tiles(items) => Some(items),
            _ => None,
        }).flatten().all(|emoji| !emoji.glyph.chars().any(|ch| matches!(ch, '\u{1f3fb}'..='\u{1f3ff}'))));
    }

    #[test]
    fn normalized_search_ignores_shortcut_formatting() {
        assert_eq!(normalize_query(" :Smiling_Face: "), "smiling face");
        assert_eq!(normalize_query(" УЛЫБКА "), "улыбка");
    }
}
