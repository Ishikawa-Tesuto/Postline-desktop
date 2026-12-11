use gpui::prelude::*;
use gpui::{
    div, img, px, App, Context, Div, IntoElement, ObjectFit, Pixels, RenderImage, RenderOnce,
    WeakEntity, Window,
};
use gpui_component::Theme;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;

use super::Workspace;
use crate::server_icons::{decode_icon, initial};

type ImageKey = (String, usize);
pub(super) type Decoder = fn(Vec<u8>) -> Option<Arc<RenderImage>>;
pub(super) type ImageCell = Arc<OnceCell<DecodedImage>>;
const MAX_DECODED_BYTES: usize = 96 * 1024 * 1024;
const MAX_ENTRIES: usize = 384;

pub(super) struct DecodedImage {
    pub(super) image: Option<Arc<RenderImage>>,
    original_size: Option<(u32, u32)>,
    completed: Instant,
}

impl DecodedImage {
    pub(super) fn new(image: Option<Arc<RenderImage>>, original_size: Option<(u32, u32)>) -> Self {
        Self { image, original_size, completed: Instant::now() }
    }

    fn retry(&self) -> bool {
        self.image.is_none() && self.completed.elapsed() > Duration::from_secs(30)
    }
}

struct ImageEntry {
    cell: ImageCell,
    used: u64,
    bytes: Option<usize>,
}

pub(super) struct ImageCache {
    entries: HashMap<ImageKey, ImageEntry>,
    clock: u64,
    // Viewer work does not wait behind queued avatar/thumbnail HTTP requests.
    // Shared for the entire account, including rapidly switched galleries.
    pub(super) viewer_slots: Arc<tokio::sync::Semaphore>,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self { entries: HashMap::new(), clock: 0,
            viewer_slots: Arc::new(tokio::sync::Semaphore::new(2)) }
    }
}

fn key(source: &str, decoder: Decoder) -> ImageKey {
    (source.to_owned(), decoder as usize)
}

fn retry(cell: &ImageCell) -> bool {
    match cell.get() {
        Some(decoded) => decoded.retry(),
        None => Arc::strong_count(cell) == 1,
    }
}

fn decoded_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|index| image.as_bytes(index))
        .map(|bytes| bytes.len())
        .sum()
}

impl ImageCache {
    pub(super) fn cell(&mut self, source: String, decoder: Decoder) -> ImageCell {
        let key = (source, decoder as usize);
        self.clock = self.clock.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            if !retry(&entry.cell) {
                entry.used = self.clock;
                return entry.cell.clone();
            }
        }
        let cell = Arc::new(OnceCell::new());
        self.entries.insert(key, ImageEntry { cell: cell.clone(), used: self.clock, bytes: None });
        cell
    }

    pub(super) fn get(&mut self, source: &str, decoder: Decoder) -> Option<Arc<RenderImage>> {
        self.decoded(source, decoder)?.image.clone()
    }

    fn decoded(&mut self, source: &str, decoder: Decoder) -> Option<&DecodedImage> {
        let entry = self.entries.get_mut(&key(source, decoder))?;
        let decoded = entry.cell.get()?;
        decoded.image.as_ref()?;
        self.clock = self.clock.saturating_add(1);
        entry.used = self.clock;
        Some(decoded)
    }

    pub(super) fn viewer_preview(&mut self, source: &str) -> Option<(Arc<RenderImage>, Option<(u32, u32)>)> {
        let preview = |decoded: &DecodedImage| Some((decoded.image.clone()?, decoded.original_size));
        self.decoded(source, crate::server_icons::decode_full_attachment).and_then(preview)
            .or_else(|| self.decoded(source, crate::server_icons::decode_attachment).and_then(preview))
    }

    fn should_request(&self, source: &str, decoder: Decoder) -> bool {
        self.entries.get(&key(source, decoder)).map_or(true, |entry| retry(&entry.cell))
    }

    pub(super) fn needs_preview(&self, source: &str, decoder: Decoder) -> bool {
        self.entries.get(&key(source, decoder)).and_then(|entry| entry.cell.get())
            .is_none_or(DecodedImage::retry)
    }

    pub(super) fn seed(&mut self, source: &str, decoder: Decoder, image: Arc<RenderImage>, original_size: Option<(u32, u32)>) {
        let _ = self.cell(source.to_owned(), decoder).set(DecodedImage::new(Some(image), original_size));
    }

    pub(super) fn trim(&mut self) -> Vec<Arc<RenderImage>> {
        self.trim_to(MAX_DECODED_BYTES, MAX_ENTRIES)
    }

    fn trim_to(&mut self, byte_limit: usize, entry_limit: usize) -> Vec<Arc<RenderImage>> {
        let mut completed = 0usize;
        let mut bytes = 0usize;
        self.entries.retain(|_, entry| entry.cell.initialized() || Arc::strong_count(&entry.cell) > 1);
        for entry in self.entries.values_mut() {
            let Some(decoded) = entry.cell.get() else { continue };
            completed += 1;
            let cost = *entry.bytes.get_or_insert_with(|| decoded.image.as_deref().map_or(0, decoded_bytes));
            bytes = bytes.saturating_add(cost);
        }
        if completed <= entry_limit && bytes <= byte_limit { return Vec::new(); }
        // Sort/clone keys only when the cache is actually over budget.
        let mut candidates = Vec::new();
        for (key, entry) in &self.entries {
            let Some(decoded) = entry.cell.get() else { continue };
            // Do not evict an in-flight result or a displayed image. Its atlas
            // tile may still be referenced by an active viewer/profile.
            if Arc::strong_count(&entry.cell) == 1
                && decoded.image.as_ref().map_or(true, |image| Arc::strong_count(image) == 1)
            {
                candidates.push((entry.used, key.clone(), entry.bytes.unwrap_or(0)));
            }
        }
        candidates.sort_unstable_by_key(|(used, _, _)| *used);
        let mut removed = Vec::new();
        for (_, key, cost) in candidates {
            if completed <= entry_limit && bytes <= byte_limit { break; }
            if let Some(entry) = self.entries.remove(&key) {
                completed -= 1;
                bytes = bytes.saturating_sub(cost);
                removed.extend(entry.cell.get().and_then(|decoded| decoded.image.clone()));
            }
        }
        removed
    }

    pub(super) fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.entries.drain().filter_map(|(_, entry)|
            entry.cell.get().and_then(|decoded| decoded.image.clone())).collect()
    }
}

pub(super) fn new_cache() -> Arc<Mutex<ImageCache>> {
    Arc::new(Mutex::new(ImageCache::default()))
}

/// Trim from the foreground, after the consumer has taken its Arc. Atlas
/// deletion is deferred until the current window is back in App.
pub(super) fn trim_images(cache: &Arc<Mutex<ImageCache>>, cx: &mut App) {
    let removed = cache.lock().map(|mut cache| cache.trim()).unwrap_or_default();
    if !removed.is_empty() {
        cx.defer(move |cx| {
            for image in removed { cx.drop_image(image, None); }
            // Stateless images and other cached views must not replay old
            // atlas tiles after a cache eviction. Only evictions trigger this.
            cx.refresh_windows();
        });
    }
}

/// The original compressed bytes are already an Arc. Do not copy the whole
/// download merely to satisfy the legacy decoder signature.
pub(super) fn decode_shared(bytes: super::media_cache::Bytes, decoder: Decoder) -> Option<Arc<RenderImage>> {
    use crate::server_icons as icons;
    if std::ptr::fn_addr_eq(decoder, icons::decode_attachment as Decoder) {
        icons::decode_attachment_ref(bytes.as_slice())
    } else if std::ptr::fn_addr_eq(decoder, icons::decode_spoiler as Decoder) {
        icons::decode_spoiler_ref(bytes.as_slice())
    } else if std::ptr::fn_addr_eq(decoder, icons::decode_full_attachment as Decoder) {
        icons::decode_full_attachment_ref(bytes.as_slice())
    } else {
        // Legacy artwork decoders take ownership of their buffer.
        decoder(Arc::try_unwrap(bytes).unwrap_or_else(|bytes| bytes.as_ref().clone()))
    }
}

pub(super) fn decode_cached(bytes: super::media_cache::Bytes, decoder: Decoder) -> DecodedImage {
    use crate::server_icons::{decode_attachment, decode_spoiler};
    let original_size = if [decode_attachment as Decoder, decode_spoiler]
        .into_iter().any(|candidate| std::ptr::fn_addr_eq(decoder, candidate))
    {
        super::media_cache::image_metadata(bytes.as_slice())
            .ok().map(|(_, width, height)| (width, height))
    } else {
        None
    };
    DecodedImage::new(decode_shared(bytes, decoder), original_size)
}

pub(super) fn portrait_radius(size: Pixels, cx: &App) -> Pixels {
    if rounded_portraits(cx) {
        size / 2.
    } else {
        px(0.)
    }
}

/// Independent badge background and glyph colors. The server may override
/// each one; built-in badges retain distinct high-contrast fallbacks.
pub(super) fn badge_tooltip(badge: &postline_core::AccountBadge) -> String {
    let name = match badge.id.as_str() {
        "founder" => crate::locale::tr("badges.founder"),
        "developer" => crate::locale::tr("badges.developer"),
        "tester" => crate::locale::tr("badges.tester"),
        _ => &badge.name,
    };
    if badge.description.is_empty() {
        name.to_owned()
    } else {
        format!("{name} — {}", badge.description)
    }
}

pub(super) fn badge_colors(badge: &postline_core::AccountBadge) -> (gpui::Hsla, gpui::Hsla) {
    let (fallback_bg, fallback_icon) = match badge.id.as_str() {
        "founder" => (0x563915, 0xffdfa0),
        "developer" => (0x332b62, 0xdcd0ff),
        "tester" => (0x572543, 0xffd0ec),
        _ => (0x353044, 0xf5e9ff),
    };
    let background = badge
        .background_color
        .as_deref()
        .and_then(super::render::parse_role_color)
        .unwrap_or_else(|| gpui::rgb(fallback_bg).into());
    let icon = badge
        .icon_color
        .as_deref()
        .and_then(super::render::parse_role_color)
        .unwrap_or_else(|| gpui::rgb(fallback_icon).into());
    (background, icon)
}

pub(super) fn rounded_portraits(cx: &App) -> bool {
    let document = cx
        .global::<crate::appearance::themes::ThemeLibrary>()
        .effective_ref();
    if document.paper_style() {
        Theme::global(cx).radius > px(0.)
    } else {
        document.geometry.round_avatars
    }
}

pub(super) fn portrait(name: &str, size: Pixels, image: Option<Arc<RenderImage>>, cx: &App) -> Div {
    let colors = Theme::global(cx).colors;
    let radius = portrait_radius(size, cx);
    div()
        .size(size)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius)
        .overflow_hidden()
        .bg(colors.accent)
        .text_color(colors.accent_foreground)
        .text_sm()
        .child(match image {
            Some(image) => img(image.clone())
                .size_full()
                .rounded(radius)
                .object_fit(ObjectFit::Cover)
                .id(("portrait-animated-image", image.id.0))
                .into_any_element(),
            None => div().child(initial(name)).into_any_element(),
        })
}

#[derive(IntoElement)]
pub(super) struct PersonAvatar {
    view: WeakEntity<Workspace>,
    name: String,
    source: Option<String>,
    size: Pixels,
}

impl RenderOnce for PersonAvatar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let image = self
            .view
            .update(cx, |view, cx| {
                view.prefetch_avatars(self.source.clone(), cx);
                self.source
                    .as_deref()
                    .and_then(|source| view.image_cache.lock().ok()?.get(source, decode_icon))
            })
            .ok()
            .flatten();
        portrait(&self.name, self.size, image, cx)
    }
}

impl Workspace {
    pub(super) fn person_avatar(
        &self,
        name: &str,
        source: Option<&str>,
        size: Pixels,
        view: WeakEntity<Workspace>,
    ) -> PersonAvatar {
        PersonAvatar {
            view,
            name: name.to_owned(),
            source: source.map(str::to_owned),
            size,
        }
    }

    pub(super) fn author_avatar_source<'a>(
        &'a self,
        user: &str,
        fallback: Option<&'a str>,
    ) -> Option<&'a str> {
        if let Some(profile) = self.display_user().filter(|profile| profile.id == user) {
            return profile.avatar_url.as_deref();
        }
        match self.author_avatars.get(user) {
            Some(url) => url.as_deref(),
            None => fallback,
        }
    }

    pub(super) fn prefetch_avatars(
        &self,
        sources: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        self.prefetch_images(sources, decode_icon, cx);
    }

    pub(super) fn prefetch_images(
        &self,
        sources: impl IntoIterator<Item = String>,
        decode: fn(Vec<u8>) -> Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() { return; }
        let sources: std::collections::HashSet<_> = sources
            .into_iter()
            .filter(|source| !source.is_empty())
            .collect();
        let revision = self.account_revision;
        for source in sources {
            let should_request = self
                .image_cache
                .lock()
                .map(|cache| cache.should_request(&source, decode))
                .unwrap_or(false);
            if !should_request {
                continue;
            }
            let request = self.request_image(source.clone(), decode);
            cx.spawn(async move |view, cx| {
                let _ = request.await;
                let _ = view.update(cx, |view, cx| {
                    if revision != view.account_revision {
                        return;
                    }
                    trim_images(&view.image_cache, cx);
                    for (index, message) in view.history.timeline.items().iter().enumerate() {
                        if view.author_avatar_source(
                            &message.author_id,
                            message.author_avatar_url.as_deref(),
                        ) == Some(&source)
                            || message
                                .media
                                .iter()
                                .any(|media| media.source() == source.as_str())
                            || message.embeds.iter().any(|e| {
                                e.image_url.as_ref() == Some(&source)
                                    || e.thumbnail_url.as_ref() == Some(&source)
                                    || e.author.as_ref().and_then(|a| a.icon_url.as_ref())
                                        == Some(&source)
                                    || e.footer.as_ref().and_then(|a| a.icon_url.as_ref())
                                        == Some(&source)
                            })
                        {
                            view.refresh_message_row(index);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

/// Public presence is global to a user; the server-specific profile only changes
/// nicknames, roles and artwork, not the presence color or shape.
pub(super) fn presence_label(status: &str) -> &'static str {
    match status {
        "online" => crate::locale::tr("common.online"),
        "idle" => crate::locale::tr("common.idle"),
        "dnd" => crate::locale::tr("common.do_not_disturb"),
        "invisible" => crate::locale::tr("common.invisible"),
        _ => crate::locale::tr("common.offline"),
    }
}

/// Respects theme-specific indicator radius and colors, including Paper A3.
pub(super) fn presence_indicator(status: &str, size: Pixels, cx: &App) -> Div {
    presence_indicator_with_style(status, size, crate::appearance::presence_style(size, cx))
}
pub(super) fn presence_indicator_with_style(status: &str, size: Pixels, style: crate::appearance::PresenceStyle) -> Div {
    let border = if size >= px(16.) { px(2.) } else { px(1.) };
    let color = match status {
        "online" => style.online,
        "idle" => style.idle,
        "dnd" => style.dnd,
        _ => style.offline,
    };
    div()
        .size(size)
        .rounded(style.radius)
        .border(border)
        .border_color(style.border)
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .when(status == "dnd", |badge| {
            badge.child(
                div()
                    .w(size * 0.52)
                    .h((size * 0.14).max(px(1.)))
                    .rounded(style.radius.min(size * 0.07))
                    .bg(style.offline_symbol),
            )
        })
        .when(status == "offline" || status == "invisible", |badge| {
            badge.child(
                div()
                    .size(size * 0.4)
                    .rounded(style.radius.min(size * 0.2))
                    .bg(style.offline_symbol),
            )
        })
        .when(status == "idle", |badge| {
            badge.child(
                div()
                    .size(size * 0.42)
                    .rounded(style.radius.min(size * 0.21))
                    .bg(style.offline_symbol),
            )
        })
}

/// Shared owner marker for members and the theme workbench.
pub(super) fn owner_badge(cx: &gpui::App) -> impl gpui::IntoElement {
    use gpui::prelude::*;
    use gpui_component::tooltip::Tooltip;
    let theme = gpui_component::Theme::global(cx);
    let background = theme.colors.sidebar;
    let accent = crate::appearance::owner_accent(background.into());
    gpui::div()
        .id("owner-badge")
        .debug_selector(|| "owner-badge".into())
        .size(gpui::px(18.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            crate::server_icons::action_icon(crate::server_icons::CROWN)
                .size(gpui::px(18.))
                .text_color(accent),
        )
        .tooltip(|window, cx| Tooltip::new(crate::locale::tr("members.owner")).build(window, cx))
}

#[cfg(test)]
mod decoded_cache_tests {
    use super::*;
    use crate::server_icons::{decode_attachment, decode_full_attachment, decode_spoiler};

    fn picture() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(8, 8))]))
    }

    #[test]
    fn cache_tracks_recent_reads_and_separates_spoilers() {
        let mut cache = ImageCache::default();
        cache.seed("one", decode_attachment, picture(), None);
        cache.seed("two", decode_attachment, picture(), None);
        assert!(cache.get("one", decode_spoiler).is_none());
        assert!(cache.get("one", decode_full_attachment).is_none());
        assert!(cache.get("one", decode_attachment).is_some());
        assert_eq!(cache.trim_to(256, 10).len(), 1);
        assert!(cache.get("one", decode_attachment).is_some());
        assert!(cache.get("two", decode_attachment).is_none());
    }

    #[test]
    fn viewer_prefers_full_quality_and_counts_all_frames() {
        let mut cache = ImageCache::default();
        cache.seed("one", decode_attachment, picture(), None);
        let full = Arc::new(RenderImage::new(vec![
            image::Frame::new(image::RgbaImage::new(8, 8)),
            image::Frame::new(image::RgbaImage::new(8, 8)),
        ]));
        assert_eq!(decoded_bytes(&full), 512);
        cache.seed("one", decode_full_attachment, full.clone(), Some((1600, 900)));
        let (image, dimensions) = cache.viewer_preview("one").unwrap();
        assert!(Arc::ptr_eq(&image, &full));
        assert_eq!(dimensions, Some((1600, 900)));
    }

    #[test]
    fn preview_remembers_source_geometry_after_downsampling() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1024, 512)
            .write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let decoded = decode_cached(Arc::new(bytes.into_inner()), decode_attachment);
        assert_eq!(decoded.original_size, Some((1024, 512)));
        let size = decoded.image.unwrap().size(0);
        assert_eq!((size.width.0, size.height.0), (640, 320));
    }

    #[test]
    fn active_image_is_pinned_until_released() {
        let mut cache = ImageCache::default();
        let active = picture();
        cache.seed("full", decode_full_attachment, active.clone(), None);
        assert!(cache.trim_to(0, 0).is_empty());
        drop(active);
        assert_eq!(cache.trim_to(0, 0).len(), 1);
        assert!(cache.get("full", decode_full_attachment).is_none());
    }

    #[test]
    fn same_source_and_variant_share_pending_cell() {
        let mut cache = ImageCache::default();
        let a = cache.cell("one".into(), decode_attachment);
        let b = cache.cell("one".into(), decode_attachment);
        let spoiler = cache.cell("one".into(), decode_spoiler);
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &spoiler));
        assert!(cache.trim_to(0, 0).is_empty());
    }
}
