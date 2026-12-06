//! Schedule visible previews and warm the cache for nearby messages.
use super::{
    history::HistoryView, media_player::Surface, media_player_backend, media_player_format::Format,
    people, Workspace,
};
use crate::server_icons::{decode_attachment, decode_spoiler};
use gpui::{canvas, App, Bounds, Canvas, Context, Pixels, RenderImage, Styled, WeakEntity, Window};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::watch;

const IMAGE_SLOTS: usize = 3;
const POSTER_SLOTS: usize = 2;
const NEARBY_MESSAGES: usize = 2;
const PREFETCH_LIMIT: usize = 6;
const PREFETCH_MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Preview {
    Image { spoiler: bool },
    Poster(Format),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Request {
    source: String,
    preview: Preview,
}

impl Preview {
    fn decoder(self) -> Option<people::Decoder> {
        match self {
            Self::Image { spoiler: false } => Some(decode_attachment),
            Self::Image { spoiler: true } => Some(decode_spoiler),
            Self::Poster(_) => None,
        }
    }
}

#[derive(Default, Eq, PartialEq)]
struct Demand {
    visible: Vec<Request>,
    nearby: Vec<Request>,
}

impl Surface {
    fn preview_index(self) -> usize {
        match self {
            Self::Inbox => 0,
            Self::VoiceChat => 1,
            Self::History => 2,
        }
    }
}

#[derive(Clone)]
pub(super) struct Batch {
    surface: Surface,
    revision: u64,
    visible: Rc<RefCell<Vec<Request>>>,
    rows: Rc<Cell<Option<(usize, usize)>>>,
}

impl Batch {
    pub(super) fn row(&self) -> Row {
        Row {
            batch: self.clone(),
        }
    }

    pub(super) fn flush(&self, view: &WeakEntity<Workspace>, window: &Window, cx: &mut App) {
        let visible = self.visible.take();
        let rows = self.rows.take();
        let surface = self.surface;
        let revision = self.revision;
        let demand = view
            .read_with(cx, |workspace, _| {
                let state = &workspace.media_scheduler;
                if state.revisions[surface.preview_index()] != revision {
                    return None;
                }
                let nearby = if window.is_window_active()
                    && workspace.modal.is_none()
                    && workspace.image_viewer.is_none()
                {
                    nearby_requests(workspace, surface, rows)
                } else {
                    Vec::new()
                };
                let demand = Demand { visible, nearby };
                (demand != state.demands[surface.preview_index()]).then_some(demand)
            })
            .ok()
            .flatten();
        let Some(demand) = demand else {
            return;
        };
        let view = view.clone();
        window.defer(cx, move |_, cx| {
            let _ = view.update(cx, |workspace, cx| {
                let state = &mut workspace.media_scheduler;
                if state.revisions[surface.preview_index()] == revision {
                    state.demands[surface.preview_index()] = demand;
                    workspace.sync_media_previews(cx);
                }
            });
        });
    }
}

#[derive(Clone)]
pub(super) struct Row {
    batch: Batch,
}

impl Row {
    pub(super) fn observe_position(
        &self,
        index: usize,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
    ) {
        if super::media_transition::positive(bounds.intersect(&clip)) {
            let (first, last) = self.batch.rows.get().unwrap_or((index, index));
            self.batch
                .rows
                .set(Some((first.min(index), last.max(index))));
        }
    }

    pub(super) fn image(&self, source: String, spoiler: bool) -> Canvas<()> {
        self.sample(source, Preview::Image { spoiler })
    }

    pub(super) fn poster(&self, source: String, format: Format) -> Canvas<()> {
        self.sample(source, Preview::Poster(format))
    }

    fn sample(&self, source: String, preview: Preview) -> Canvas<()> {
        let visible = self.batch.visible.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if !source.is_empty()
                    && super::media_transition::positive(
                        bounds.intersect(&window.content_mask().bounds),
                    )
                {
                    visible.borrow_mut().push(Request { source, preview });
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    revisions: [u64; 3],
    // In foreground order, then in paint order within each surface.
    demands: [Demand; 3],
    running: HashMap<Request, Job>,
    sync_pending: bool,
}

struct Job {
    cancel: watch::Sender<bool>,
    speculative: bool,
}

impl Scheduler {
    pub(super) fn batch(&self, surface: Surface) -> Batch {
        Batch {
            surface,
            revision: self.revisions[surface.preview_index()],
            visible: Rc::default(),
            rows: Rc::default(),
        }
    }

    pub(super) fn clear(&mut self, surface: Surface) {
        let index = surface.preview_index();
        self.revisions[index] = self.revisions[index].wrapping_add(1);
        self.demands[index] = Demand::default();
        self.cancel_obsolete();
    }

    pub(super) fn clear_all(&mut self) {
        for revision in &mut self.revisions {
            *revision = revision.wrapping_add(1);
        }
        self.demands = Default::default();
        self.cancel_obsolete();
    }

    fn visible(&self) -> impl Iterator<Item = &Request> {
        self.demands.iter().flat_map(|demand| &demand.visible)
    }

    fn nearby(&self) -> impl Iterator<Item = &Request> {
        self.demands.iter().flat_map(|demand| &demand.nearby)
    }

    fn cancel_obsolete(&mut self) {
        let visible_image_waiting = self.visible().any(|request| {
            request.preview.decoder().is_some() && !self.running.contains_key(request)
        });
        for (request, job) in &self.running {
            let keep = self.visible().any(|visible| visible == request)
                || (job.speculative
                    && !visible_image_waiting
                    && self.nearby().any(|nearby| nearby == request));
            if !keep {
                job.cancel.send_if_modified(|cancelled| {
                    let changed = !*cancelled;
                    *cancelled = true;
                    changed
                });
            }
        }
    }

    fn next(&self, eligible: impl Fn(&Request) -> bool) -> Option<Request> {
        let images = self
            .running
            .keys()
            .filter(|request| request.preview.decoder().is_some())
            .count();
        let posters = self.running.len() - images;
        let pending =
            |request: &&Request| !self.running.contains_key(*request) && eligible(request);
        let mut visible = self.visible().filter(pending).peekable();
        if visible.peek().is_some() {
            return visible
                .find(|request| {
                    if request.preview.decoder().is_some() {
                        images < IMAGE_SLOTS
                    } else {
                        posters < POSTER_SLOTS
                    }
                })
                .cloned();
        }

        // At most one nearby job, leaving a free image slot for the next viewport.
        if images + 1 >= IMAGE_SLOTS
            || self.running.iter().any(|(request, job)| {
                job.speculative && !self.visible().any(|visible| visible == request)
            })
        {
            return None;
        }
        self.nearby().find(pending).cloned()
    }
}

fn nearby_message_indices(first: usize, last: usize, len: usize) -> impl Iterator<Item = usize> {
    (1..=NEARBY_MESSAGES).flat_map(move |distance| {
        [
            first.checked_sub(distance),
            last.checked_add(distance).filter(|&index| index < len),
        ]
        .into_iter()
        .flatten()
    })
}

fn nearby_requests(
    workspace: &Workspace,
    surface: Surface,
    rows: Option<(usize, usize)>,
) -> Vec<Request> {
    let Some((first, last)) = rows else {
        return Vec::new();
    };
    let history = match surface {
        Surface::History if workspace.live => workspace.history(HistoryView::Main),
        Surface::VoiceChat if workspace.voice_chat.live => {
            workspace.history(HistoryView::VoiceChat)
        }
        _ => return Vec::new(),
    };
    let messages = history.timeline.items();
    let mut requests = Vec::new();
    for index in nearby_message_indices(first, last, messages.len()) {
        let Some(message) = messages.get(index) else {
            continue;
        };
        for media in &message.media {
            let source = media.source();
            if !matches!(
                media.mime.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            ) || media.size == 0
                || media.size > PREFETCH_MAX_BYTES
                || !workspace.api.is_local_attachment(source)
            {
                continue;
            }
            let preview = Preview::Image {
                spoiler: media.spoiler
                    && !workspace.attachments.spoiler_revealed(message.id, source),
            };
            if !requests
                .iter()
                .any(|request: &Request| request.source == source && request.preview == preview)
            {
                requests.push(Request {
                    source: source.to_owned(),
                    preview,
                });
                if requests.len() == PREFETCH_LIMIT {
                    return requests;
                }
            }
        }
    }
    requests
}

pub(super) async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|value| *value).await;
}

pub(super) fn is_cancelled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow() || cancel.has_changed().is_err()
}

enum Outcome {
    Cancelled,
    Ready(Option<Arc<RenderImage>>),
    Poster(Option<media_player_backend::VideoPreview>),
}

async fn load_image(
    cell: people::ImageCell,
    cache: super::media_cache::Cache,
    api: postline_core::Api,
    session: postline_core::Session,
    source: String,
    decode: people::Decoder,
    mut cancel: watch::Receiver<bool>,
) -> Outcome {
    if let Some(decoded) = cell.get() {
        return Outcome::Ready(decoded.image.clone());
    }

    let bytes = tokio::select! {
        biased;
        _ = cancelled(&mut cancel) => return Outcome::Cancelled,
        result = cache.download(&api, Some(&session), &source) => result.ok(),
    };
    if is_cancelled(&cancel) {
        return Outcome::Cancelled;
    }

    // A native decode already in progress keeps its slot until it returns.
    // The result can still be reused by an open viewer or a later viewport.
    let result = cell
        .get_or_try_init(|| async move {
            if is_cancelled(&cancel) {
                return Err(());
            }
            let decoded = match bytes {
                Some(bytes) => {
                    tokio::task::spawn_blocking(move || people::decode_cached(bytes, decode))
                        .await
                        .ok()
                }
                None => None,
            };
            Ok(decoded.unwrap_or_else(|| people::DecodedImage::new(None, None)))
        })
        .await;
    match result {
        Ok(decoded) => Outcome::Ready(decoded.image.clone()),
        Err(()) => Outcome::Cancelled,
    }
}

impl Workspace {
    pub(crate) fn cancel_media_previews(&mut self) {
        self.media_scheduler.clear_all();
    }

    fn sync_media_previews(&mut self, cx: &mut Context<Self>) {
        if self.media_scheduler.sync_pending {
            return;
        }
        self.media_scheduler.sync_pending = true;
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |workspace, cx| {
                // Reconcile all painted surfaces together. Moving an image
                // between two viewports must not restart a shared download.
                workspace.media_scheduler.sync_pending = false;
                workspace.media_scheduler.cancel_obsolete();
                workspace.start_media_previews(cx);
            });
        });
    }

    fn start_media_previews(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        while let Some(request) = self.media_scheduler.next(|request| {
            if let Some(decode) = request.preview.decoder() {
                self.image_cache
                    .lock()
                    .is_ok_and(|cache| cache.needs_preview(&request.source, decode))
            } else {
                self.api.can_play_attachment(&request.source)
                    && self
                        .attachments
                        .video_previews
                        .needs_preview(&request.source)
            }
        }) {
            let (cancel, stop) = watch::channel(false);
            let speculative = !self
                .media_scheduler
                .visible()
                .any(|visible| visible == &request);
            self.media_scheduler.running.insert(
                request.clone(),
                Job {
                    cancel,
                    speculative,
                },
            );
            let revision = self.account_revision;
            let source = request.source.clone();
            let api = self.api.clone();
            let media_session = session.clone();
            let task = match request.preview {
                Preview::Image { .. } => {
                    let decode = request.preview.decoder().expect("image decoder");
                    let cell = self
                        .image_cache
                        .lock()
                        .expect("image cache")
                        .cell(source.clone(), decode);
                    self.runtime.spawn(load_image(
                        cell,
                        self.attachments.downloads.clone(),
                        api,
                        media_session,
                        source,
                        decode,
                        stop,
                    ))
                }
                Preview::Poster(format) => {
                    let runtime = self.runtime.clone();
                    self.runtime.spawn_blocking(move || {
                        let poster = media_player_backend::preview(
                            api,
                            media_session,
                            runtime,
                            source,
                            format,
                            stop.clone(),
                        );
                        if poster.is_none() && is_cancelled(&stop) {
                            Outcome::Cancelled
                        } else {
                            Outcome::Poster(poster)
                        }
                    })
                }
            };
            cx.spawn(async move |view, cx| {
                let outcome = task.await.unwrap_or_else(|_| match request.preview {
                    Preview::Poster(_) => Outcome::Poster(None),
                    Preview::Image { .. } => Outcome::Ready(None),
                });
                let _ = view.update(cx, |workspace, cx| {
                    workspace.media_scheduler.running.remove(&request);
                    if workspace.account_revision == revision {
                        workspace.finish_media_preview(&request, outcome, cx);
                    }
                    workspace.start_media_previews(cx);
                });
            })
            .detach();
        }
    }

    fn finish_media_preview(
        &mut self,
        request: &Request,
        outcome: Outcome,
        cx: &mut Context<Self>,
    ) {
        let image = match outcome {
            Outcome::Cancelled => return,
            Outcome::Ready(image) => image,
            Outcome::Poster(preview) => {
                let image = preview.as_ref().map(|preview| preview.poster.clone());
                self.store_video_preview(request.source.clone(), preview, cx);
                image
            }
        };

        let mut visible = false;
        for demand in &mut self.media_scheduler.demands {
            let before = demand.visible.len();
            demand.visible.retain(|candidate| candidate != request);
            demand.nearby.retain(|candidate| candidate != request);
            visible |= demand.visible.len() != before;
        }
        if request.preview.decoder().is_some() {
            people::trim_images(&self.image_cache, cx);
        }
        if visible && image.is_some() {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::media_player_format::Kind;
    use super::*;

    fn image(source: &str, spoiler: bool) -> Request {
        Request {
            source: source.into(),
            preview: Preview::Image { spoiler },
        }
    }

    fn set(scheduler: &mut Scheduler, surface: Surface, requests: &[Request]) {
        scheduler.demands[surface.preview_index()].visible = requests.to_vec();
    }

    fn start(scheduler: &mut Scheduler, request: Request) -> watch::Receiver<bool> {
        let (sender, receiver) = watch::channel(false);
        let speculative = scheduler.nearby().any(|nearby| nearby == &request)
            && !scheduler.visible().any(|visible| visible == &request);
        assert!(scheduler
            .running
            .insert(
                request,
                Job {
                    cancel: sender,
                    speculative
                }
            )
            .is_none());
        receiver
    }

    #[test]
    fn nearby_candidates_are_bounded_on_both_sides_of_the_painted_rows() {
        assert_eq!(
            nearby_message_indices(2, 4, 8).collect::<Vec<_>>(),
            vec![1, 5, 0, 6]
        );
        assert!(nearby_message_indices(0, 2, 3).next().is_none());
    }

    #[test]
    fn a_visible_preview_promotes_the_existing_job_and_preempts_unrelated_prefetch() {
        let mut scheduler = Scheduler::default();
        let nearby = image("nearby", false);
        let another = image("another", false);
        let index = Surface::History.preview_index();
        scheduler.demands[index].nearby = vec![nearby.clone(), another.clone()];
        assert_eq!(scheduler.next(|_| true), Some(nearby.clone()));
        let first = start(&mut scheduler, nearby.clone());
        assert_eq!(scheduler.next(|_| true), None);

        set(&mut scheduler, Surface::VoiceChat, &[nearby]);
        scheduler.cancel_obsolete();
        assert!(!is_cancelled(&first));
        assert_eq!(scheduler.next(|_| true), Some(another.clone()));
        let speculative = start(&mut scheduler, another);

        let visible = image("visible", false);
        set(&mut scheduler, Surface::History, &[visible.clone()]);
        scheduler.cancel_obsolete();
        assert!(is_cancelled(&speculative));
        assert_eq!(scheduler.next(|_| true), Some(visible));
    }

    #[test]
    fn foreground_preview_uses_the_next_available_image_slot() {
        let mut scheduler = Scheduler::default();
        let lower = image("history", false);
        let foreground = image("inbox", false);
        set(&mut scheduler, Surface::History, &[lower.clone()]);
        set(&mut scheduler, Surface::Inbox, &[foreground.clone()]);
        assert_eq!(scheduler.next(|_| true), Some(foreground.clone()));
        let _foreground_job = start(&mut scheduler, foreground);
        assert_eq!(scheduler.next(|_| true), Some(lower));
    }

    #[test]
    fn cancellation_waits_until_the_last_surface_leaves() {
        let mut scheduler = Scheduler::default();
        let normal = image("shared", false);
        let spoiler = image("shared", true);
        set(
            &mut scheduler,
            Surface::History,
            &[normal.clone(), spoiler.clone()],
        );
        set(&mut scheduler, Surface::VoiceChat, &[normal.clone()]);
        let main = scheduler.batch(Surface::History);
        let normal_job = start(&mut scheduler, normal);
        let spoiler_job = start(&mut scheduler, spoiler);

        scheduler.clear(Surface::History);
        assert_ne!(
            main.revision,
            scheduler.revisions[Surface::History.preview_index()]
        );
        assert!(!is_cancelled(&normal_job));
        assert!(is_cancelled(&spoiler_job));

        scheduler.clear(Surface::VoiceChat);
        assert!(is_cancelled(&normal_job));
    }

    #[test]
    fn retired_image_jobs_hold_their_slots_until_they_finish() {
        let mut scheduler = Scheduler::default();
        let old: Vec<_> = (0..IMAGE_SLOTS)
            .map(|id| image(&id.to_string(), false))
            .collect();
        let receivers: Vec<_> = old
            .iter()
            .cloned()
            .map(|request| start(&mut scheduler, request))
            .collect();
        let replacement = image("new image", false);
        let video = Request {
            source: "video".into(),
            preview: Preview::Poster(Format {
                kind: Kind::Video,
                mime: "video/mp4",
                demuxer: c"mov",
            }),
        };

        set(
            &mut scheduler,
            Surface::History,
            &[replacement.clone(), video.clone()],
        );
        scheduler.cancel_obsolete();
        assert!(receivers.iter().all(is_cancelled));
        assert_eq!(scheduler.next(|_| true), Some(video));

        scheduler.running.remove(&old[0]);
        assert_eq!(scheduler.next(|_| true), Some(replacement));
    }
}
