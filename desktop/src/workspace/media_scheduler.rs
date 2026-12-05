//! Schedule attachment previews from the bounds painted in each message surface.
use super::{
    history::HistoryView, media_player::Surface, media_player_backend, media_player_format::Format,
    people, Workspace,
};
use crate::server_icons::{decode_attachment, decode_spoiler};
use gpui::{canvas, App, Canvas, Context, RenderImage, Styled, WeakEntity, Window};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc, time::Instant};
use tokio::sync::watch;

const IMAGE_SLOTS: usize = 3;
const POSTER_SLOTS: usize = 2;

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

#[derive(Clone, Debug, Eq, PartialEq)]
struct Need {
    message: u64,
    request: Request,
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
    visible: Rc<RefCell<Vec<Need>>>,
}

impl Batch {
    pub(super) fn row(&self, message: u64) -> Row {
        Row {
            batch: self.clone(),
            message,
        }
    }

    pub(super) fn flush(&self, view: &WeakEntity<Workspace>, window: &Window, cx: &mut App) {
        let visible = self.visible.take();
        let surface = self.surface;
        let revision = self.revision;
        let unchanged = view
            .read_with(cx, |workspace, _| {
                let state = &workspace.media_scheduler;
                state.revisions[surface.preview_index()] != revision
                    || state.visible[surface.preview_index()] == visible
            })
            .unwrap_or(true);
        if unchanged {
            return;
        }

        let view = view.clone();
        window.defer(cx, move |_, cx| {
            let _ = view.update(cx, |workspace, cx| {
                let state = &mut workspace.media_scheduler;
                if state.revisions[surface.preview_index()] == revision {
                    state.visible[surface.preview_index()] = visible;
                    workspace.sync_media_previews(cx);
                }
            });
        });
    }
}

#[derive(Clone)]
pub(super) struct Row {
    batch: Batch,
    message: u64,
}

impl Row {
    pub(super) fn image(&self, source: String, spoiler: bool) -> Canvas<()> {
        self.sample(source, Preview::Image { spoiler })
    }

    pub(super) fn poster(&self, source: String, format: Format) -> Canvas<()> {
        self.sample(source, Preview::Poster(format))
    }

    fn sample(&self, source: String, preview: Preview) -> Canvas<()> {
        let visible = self.batch.visible.clone();
        let message = self.message;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if !source.is_empty()
                    && super::media_transition::positive(
                        bounds.intersect(&window.content_mask().bounds),
                    )
                {
                    let need = Need {
                        message,
                        request: Request { source, preview },
                    };
                    visible.borrow_mut().push(need);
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
    visible: [Vec<Need>; 3],
    running: HashMap<Request, watch::Sender<bool>>,
    sync_pending: bool,
}

impl Scheduler {
    pub(super) fn batch(&self, surface: Surface) -> Batch {
        Batch {
            surface,
            revision: self.revisions[surface.preview_index()],
            visible: Rc::default(),
        }
    }

    pub(super) fn clear(&mut self, surface: Surface) {
        let index = surface.preview_index();
        self.revisions[index] = self.revisions[index].wrapping_add(1);
        self.visible[index].clear();
        self.cancel_obsolete();
    }

    pub(super) fn clear_all(&mut self) {
        for revision in &mut self.revisions {
            *revision = revision.wrapping_add(1);
        }
        self.visible.iter_mut().for_each(Vec::clear);
        self.cancel_obsolete();
    }

    fn cancel_obsolete(&mut self) {
        for (request, cancel) in &self.running {
            if !self
                .visible
                .iter()
                .flatten()
                .any(|need| &need.request == request)
            {
                cancel.send_if_modified(|cancelled| {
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
        self.visible
            .iter()
            .flatten()
            .map(|need| &need.request)
            .find(|request| {
                let has_room = if request.preview.decoder().is_some() {
                    images < IMAGE_SLOTS
                } else {
                    posters < POSTER_SLOTS
                };
                has_room && !self.running.contains_key(*request) && eligible(request)
            })
            .cloned()
    }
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
    if let Some((image, _)) = cell.get() {
        return Outcome::Ready(image.clone());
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
            let image = match bytes {
                Some(bytes) => {
                    tokio::task::spawn_blocking(move || people::decode_shared(bytes, decode))
                        .await
                        .ok()
                        .flatten()
                }
                None => None,
            };
            Ok((image, Instant::now()))
        })
        .await;
    match result {
        Ok((image, _)) => Outcome::Ready(image.clone()),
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
            self.media_scheduler.running.insert(request.clone(), cancel);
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
                            Outcome::Ready(poster)
                        }
                    })
                }
            };
            cx.spawn(async move |view, cx| {
                let outcome = task.await.unwrap_or(Outcome::Ready(None));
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
        let Outcome::Ready(image) = outcome else {
            return;
        };
        if let Preview::Poster(_) = request.preview {
            self.store_video_preview(request.source.clone(), image.clone(), cx);
        }

        let mut visible = false;
        for (index, needs) in self.media_scheduler.visible.iter_mut().enumerate() {
            needs.retain(|need| {
                if &need.request != request {
                    return true;
                }
                if image.is_some() {
                    visible = true;
                    let history = if index == Surface::History.preview_index() {
                        Some(&self.history)
                    } else if index == Surface::VoiceChat.preview_index() {
                        Some(&self.voice_chat.history)
                    } else {
                        None
                    };
                    if let Some(history) = history {
                        if let Ok(index) = history
                            .timeline
                            .items()
                            .binary_search_by_key(&need.message, |message| message.id)
                        {
                            history.refresh_row(index);
                        }
                    }
                }
                false
            });
        }
        if request.preview.decoder().is_some() {
            people::trim_images(&self.image_cache, cx);
        }
        if visible {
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
        scheduler.visible[surface.preview_index()] = requests
            .iter()
            .cloned()
            .map(|request| Need {
                message: 1,
                request,
            })
            .collect();
    }

    fn start(scheduler: &mut Scheduler, request: Request) -> watch::Receiver<bool> {
        let (sender, receiver) = watch::channel(false);
        assert!(scheduler.running.insert(request, sender).is_none());
        receiver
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
