use gpui::prelude::*;
use gpui::{
    div, img, px, App, Context, Div, IntoElement, ObjectFit, Pixels, RenderImage, RenderOnce,
    WeakEntity, Window,
};
use gpui_component::Theme;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;

use super::Workspace;
use crate::server_icons::{decode_icon, initial};

type ImageKey = (String, usize);
pub(super) type ImageCell = Arc<OnceCell<(Option<Arc<RenderImage>>, Instant)>>;

#[derive(Default)]
pub(super) struct ImageCache {
    entries: HashMap<ImageKey, ImageCell>,
    order: VecDeque<ImageKey>,
}

impl ImageCache {
    pub(super) fn cell(
        &mut self,
        source: String,
        decoder: fn(Vec<u8>) -> Option<Arc<RenderImage>>,
    ) -> ImageCell {
        let key = (source, decoder as usize);
        if let Some(cell) = self.entries.get(&key) {
            let retry = cell.get().is_some_and(|(image, at)| {
                image.is_none() && at.elapsed() > Duration::from_secs(30)
            });
            if !retry {
                return cell.clone();
            }
            self.entries.remove(&key);
            self.order.retain(|old| old != &key);
        }
        let cell = Arc::new(OnceCell::new());
        self.order.push_back(key.clone());
        self.entries.insert(key, cell.clone());
        cell
    }

    pub(super) fn get(
        &self,
        source: &str,
        decoder: fn(Vec<u8>) -> Option<Arc<RenderImage>>,
    ) -> Option<Arc<RenderImage>> {
        self.entries
            .get(&(source.to_owned(), decoder as usize))?
            .get()?
            .0
            .clone()
    }

    fn trim(&mut self) -> Vec<Arc<RenderImage>> {
        let mut removed = Vec::new();
        while self.order.len() > 384 {
            let Some(key) = self.order.pop_front() else {
                break;
            };
            if let Some(cell) = self.entries.remove(&key) {
                removed.extend(cell.get().and_then(|(image, _)| image.clone()));
            }
        }
        removed
    }
}

pub(super) fn new_cache() -> Arc<Mutex<ImageCache>> {
    Arc::new(Mutex::new(ImageCache::default()))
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
        if let Some(session) = self
            .session
            .as_ref()
            .filter(|session| session.user.id == user)
        {
            return session.user.avatar_url.as_deref();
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
        let sources: std::collections::HashSet<_> = sources
            .into_iter()
            .filter(|source| !source.is_empty())
            .collect();
        let revision = self.account_revision;
        for source in sources {
            let should_request = self
                .image_cache
                .lock()
                .map(|cache| {
                    match cache
                        .entries
                        .get(&(source.clone(), decode as *const () as usize))
                        .and_then(|cell| cell.get())
                    {
                        Some((Some(_), _)) => false,
                        Some((None, at)) => at.elapsed() > Duration::from_secs(30),
                        None => !cache
                            .entries
                            .contains_key(&(source.clone(), decode as *const () as usize)),
                    }
                })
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
                    let removed = view
                        .image_cache
                        .lock()
                        .map(|mut cache| cache.trim())
                        .unwrap_or_default();
                    for image in removed {
                        cx.drop_image(image, None);
                    }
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
    let style = crate::appearance::presence_style(size, cx);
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
