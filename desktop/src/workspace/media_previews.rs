use super::Workspace;
use gpui::{Context, RenderImage};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const CACHE_LIMIT: usize = 48;

#[derive(Default)]
pub(super) struct Cache {
    results: HashMap<String, Completed>,
    completed: VecDeque<String>,
}

struct Completed {
    poster: Option<Arc<RenderImage>>,
    retry_after: Instant,
}

impl Cache {
    pub fn poster(&self, source: &str) -> Option<Arc<RenderImage>> {
        self.results.get(source)?.poster.clone()
    }

    pub(super) fn needs_preview(&self, source: &str) -> bool {
        self.results.get(source).is_none_or(|entry| {
            entry.poster.is_none() && Instant::now() >= entry.retry_after
        })
    }
}

impl Workspace {
    pub(super) fn store_video_preview(
        &mut self,
        source: String,
        poster: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let cache = &mut self.attachments.video_previews;
        cache.completed.retain(|entry| entry != &source);
        cache.results.insert(
            source.clone(),
            Completed {
                poster: poster.clone(),
                retry_after: Instant::now() + Duration::from_secs(30),
            },
        );
        cache.completed.push_back(source.clone());
        if cache.completed.len() > CACHE_LIMIT {
            if let Some(old) = cache.completed.pop_front() {
                if let Some(image) = cache.results.remove(&old).and_then(|entry| entry.poster) {
                    cx.defer(move |cx| cx.drop_image(image, None));
                }
            }
        }
        if let Some(poster) = poster {
            self.apply_video_poster(&source, poster, cx);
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
