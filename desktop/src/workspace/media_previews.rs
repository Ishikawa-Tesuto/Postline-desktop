use super::{media_player_backend::VideoPreview, Workspace};
use gpui::{Context, RenderImage};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const CACHE_LIMIT: usize = 48;
// Tiny geometry entries outlive decoded posters and their GPU textures.
const ASPECT_LIMIT: usize = 2048;

#[derive(Default)]
pub(super) struct Cache {
    results: HashMap<String, Completed>,
    completed: VecDeque<String>,
    aspects: HashMap<String, f32>,
    aspect_order: VecDeque<String>,
}

struct Completed {
    poster: Option<Arc<RenderImage>>,
    retry_after: Instant,
}

impl Cache {
    pub fn poster(&self, source: &str) -> Option<Arc<RenderImage>> {
        self.results.get(source)?.poster.clone()
    }

    pub(super) fn aspect(&self, source: &str) -> Option<f32> {
        self.aspects.get(source).copied()
    }

    fn remember_aspect(&mut self, source: &str, aspect: f32) -> bool {
        if !aspect.is_finite() || aspect <= 0. {
            return false;
        }
        let newly_known = !self.aspects.contains_key(source);
        self.aspects.entry(source.to_owned()).or_insert(aspect);
        self.aspect_order.retain(|entry| entry != source);
        self.aspect_order.push_back(source.to_owned());
        if self.aspect_order.len() > ASPECT_LIMIT {
            if let Some(old) = self.aspect_order.pop_front() {
                self.aspects.remove(&old);
            }
        }
        newly_known
    }

    pub(super) fn needs_preview(&self, source: &str) -> bool {
        self.results
            .get(source)
            .is_none_or(|entry| entry.poster.is_none() && Instant::now() >= entry.retry_after)
    }
}

impl Workspace {
    pub(super) fn store_video_preview(
        &mut self,
        source: String,
        preview: Option<VideoPreview>,
        cx: &mut Context<Self>,
    ) {
        let cache = &mut self.attachments.video_previews;
        let newly_known = preview.as_ref().is_some_and(|preview| {
            cache.remember_aspect(&source, preview.aspect)
        });
        let aspect = cache.aspect(&source);
        let poster = preview.map(|preview| preview.poster);
        cache.results.insert(
            source.clone(),
            Completed {
                poster: poster.clone(),
                retry_after: Instant::now() + Duration::from_secs(30),
            },
        );
        self.touch_video_preview(&source, cx);
        if let Some(poster) = poster {
            self.apply_video_poster(&source, poster, aspect, cx);
        }
        if newly_known {
            self.refresh_video_geometry(&source);
            cx.notify();
        }
    }

    pub(super) fn remember_video_aspect(
        &mut self,
        source: &str,
        aspect: f32,
        cx: &mut Context<Self>,
    ) {
        let cache = &mut self.attachments.video_previews;
        let newly_known = cache.remember_aspect(source, aspect);
        if newly_known {
            self.refresh_video_geometry(source);
            cx.notify();
        }
    }

    fn refresh_video_geometry(&self, source: &str) {
        // GPUI's virtual list retains measured row heights. Invalidate only
        // messages whose attachment just acquired its display dimensions.
        for history in [&self.history, &self.voice_chat.history] {
            for (index, message) in history.timeline.items().iter().enumerate() {
                if message.media.iter().any(|media| media.source() == source) {
                    history.refresh_row(index);
                }
            }
        }
    }

    fn touch_video_preview(&mut self, source: &str, cx: &mut Context<Self>) {
        let cache = &mut self.attachments.video_previews;
        cache.completed.retain(|entry| entry != source);
        cache.completed.push_back(source.to_owned());
        if cache.completed.len() > CACHE_LIMIT {
            if let Some(old) = cache.completed.pop_front() {
                if let Some(image) = cache.results.remove(&old).and_then(|entry| entry.poster) {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            }
        }
    }

    pub(super) fn clear_video_previews(&mut self, cx: &mut Context<Self>) {
        let cache = std::mem::take(&mut self.attachments.video_previews);
        cx.defer(move |cx| {
            for poster in cache.results.into_values().filter_map(|entry| entry.poster) {
                cx.drop_image(poster, None);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_outlives_poster_eviction_and_keeps_first_aspect() {
        let mut cache = Cache::default();
        assert!(cache.remember_aspect("portrait", 9. / 16.));
        assert!(!cache.remember_aspect("portrait", 16. / 9.));
        assert!(!cache.remember_aspect("invalid", f32::NAN));
        cache.results.insert("portrait".into(), Completed {
            poster: None,
            retry_after: Instant::now(),
        });
        // The poster cache removes completed entries independently of geometry.
        cache.results.remove("portrait");
        assert_eq!(cache.aspect("portrait"), Some(9. / 16.));
        assert!(cache.poster("portrait").is_none());
    }

    #[test]
    fn geometry_cache_is_bounded() {
        let mut cache = Cache::default();
        for index in 0..=ASPECT_LIMIT {
            cache.remember_aspect(&index.to_string(), 1.);
        }
        assert_eq!(cache.aspects.len(), ASPECT_LIMIT);
        assert_eq!(cache.aspect("0"), None);
        assert_eq!(cache.aspect(&ASPECT_LIMIT.to_string()), Some(1.));
    }
}
