use super::{media_player_backend, media_player_format::Format, Workspace};
use gpui::{div, prelude::*, px, App, Context, RenderImage, RenderOnce, WeakEntity, Window};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const PARALLEL_PREVIEWS: usize = 2;
const PENDING_LIMIT: usize = 24;
const CACHE_LIMIT: usize = 48;

struct Request {
    source: String,
    format: Format,
    channel_revision: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    results: HashMap<String, Completed>,
    completed: VecDeque<String>,
    queued: VecDeque<Request>,
    running: HashSet<String>,
}

struct Completed {
    poster: Option<Arc<RenderImage>>,
    retry_after: Instant,
}

impl Cache {
    pub fn poster(&self, source: &str) -> Option<Arc<RenderImage>> {
        self.results.get(source)?.poster.clone()
    }
}

#[derive(IntoElement)]
pub(super) struct Probe {
    pub source: String,
    pub format: Format,
    pub workspace: WeakEntity<Workspace>,
}

impl RenderOnce for Probe {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.queue_video_preview(self.source, self.format, cx);
        });
        div().absolute().size(px(0.))
    }
}

impl Workspace {
    fn queue_video_preview(&mut self, source: String, format: Format, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        let cache = &mut self.attachments.video_previews;
        let channel_revision = self.channel_revision;
        cache
            .queued
            .retain(|job| job.channel_revision == channel_revision);
        if cache
            .results
            .get(&source)
            .is_some_and(|entry| entry.poster.is_some() || Instant::now() < entry.retry_after)
            || cache.running.contains(&source)
            || cache.queued.iter().any(|job| job.source == source)
            || cache.queued.len() >= PENDING_LIMIT
        {
            return;
        }
        if cache.results.remove(&source).is_some() {
            cache.completed.retain(|item| item != &source);
        }
        cache.queued.push_back(Request {
            source,
            format,
            channel_revision,
        });
        self.start_video_previews(cx);
    }

    fn start_video_previews(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let cache = &mut self.attachments.video_previews;
        while cache.running.len() < PARALLEL_PREVIEWS {
            let Some(job) = cache.queued.pop_front() else {
                break;
            };
            if job.channel_revision != self.channel_revision {
                continue;
            }
            let revision = self.account_revision;
            let api = self.api.clone();
            let session = session.clone();
            let runtime = self.runtime.clone();
            let source = job.source.clone();
            cache.running.insert(source.clone());
            let task = self.runtime.spawn_blocking(move || {
                media_player_backend::preview(api, session, runtime, job.source, job.format)
            });
            cx.spawn(async move |view, cx| {
                let poster = task.await.ok().flatten();
                let _ = view.update(cx, |workspace, cx| {
                    if workspace.account_revision == revision {
                        workspace.finish_video_preview(source, poster, cx);
                    }
                });
            })
            .detach();
        }
    }

    fn finish_video_preview(
        &mut self,
        source: String,
        poster: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let cache = &mut self.attachments.video_previews;
        cache.running.remove(&source);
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
        self.start_video_previews(cx);
        if let Some(poster) = poster {
            self.apply_video_poster(&source, poster, cx);
            for (index, message) in self.history.timeline.items().iter().enumerate() {
                if message.media.iter().any(|media| media.source() == source) {
                    self.refresh_message_row(index);
                }
            }
            cx.notify();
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
