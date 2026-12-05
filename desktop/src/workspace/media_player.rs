use super::{
    controls,
    media_player_backend::{Command, Phase, Status, Worker},
    media_player_format::{Format, Kind},
    media_transition::{self, Anchor, Flight, Key, Registry},
    motion::Motion,
    Workspace,
};
use crate::{appearance::AppearancePreferences, locale::tr, server_icons as icons};
use gpui::{
    canvas, div, point, prelude::*, px, App, Bounds, Context, Corners, Div, Entity, FocusHandle,
    ObjectFit, Pixels, Render, RenderImage, Subscription, Task, Visibility, WeakEntity, Window,
};
use gpui_component::{
    button::ButtonVariants,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    Disableable, Theme,
};
use std::{sync::Arc, time::Duration};

pub(super) const CARD_WIDTH: f32 = 400.;
const INLINE_VIDEO_MAX_HEIGHT: f32 = 320.;
const INLINE_VIDEO_MIN_WIDTH: f32 = 96.;
const VIDEO_HOVER_GROUP: &str = "video-surface";
const DEFAULT_VIDEO_ASPECT: f32 = 16. / 9.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VideoControls {
    Minimal,
    Compact,
    Full,
}

impl VideoControls {
    fn for_width(width: Pixels) -> Self {
        if width < px(132.) {
            Self::Minimal
        } else if width < px(320.) {
            Self::Compact
        } else {
            Self::Full
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum Surface {
    History,
    Inbox,
    VoiceChat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Location {
    pub surface: Surface,
    pub message: u64,
    pub index: usize,
}

pub(super) struct Opened {
    pub view: Entity<Player>,
    pub expanded: bool,
    location: Location,
    source: String,
    resize_sequence: u64,
    _actions: Subscription,
}

enum Action {
    Resize,
    Collapse,
    Close,
}

pub(super) struct Player {
    name: String,
    source: String,
    workspace: WeakEntity<Workspace>,
    kind: Kind,
    focus: FocusHandle,
    expanded: bool,
    motion: Motion,
    anchors: Registry,
    anchor_key: Key,
    flight_anchor: Option<Anchor>,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    download: Option<tokio::task::AbortHandle>,
    task: Option<Task<()>>,
    worker: Option<Worker>,
    status: Status,
    download_failed: bool,
    frame: Option<Arc<RenderImage>>,
    poster: Option<Arc<RenderImage>>,
    metadata_aspect: Option<f32>,
    learned_aspect: Option<f32>,
    video_controls: Option<VideoControls>,
    keyboard_controls: bool,
}

impl gpui::EventEmitter<Action> for Player {}

impl Workspace {
    fn open_media_player(
        &mut self,
        location: Location,
        media: postline_core::Media,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = media.source().to_owned();
        let Some(session) = self.session.clone() else {
            return;
        };
        if !self.api.can_play_attachment(&source) {
            return;
        }
        self.dismiss_context_menu_now(window, cx);
        self.close_media_player_now(cx);
        let workspace = cx.weak_entity();
        let poster = self.attachments.video_previews.poster(&source);
        let learned_aspect = self.attachments.video_previews.aspect(&source);
        let anchors = self.media_anchors.clone();
        let anchor_key = Key {
            revision: self.account_revision,
            surface: location.surface,
            message: location.message,
            index: Some(location.index),
            embed_slot: None,
            source: source.clone(),
        };
        let view = cx.new(|cx| {
            Player::new(
                &media,
                workspace,
                format.kind,
                poster,
                learned_aspect,
                anchors,
                anchor_key,
                cx,
            )
        });
        view.read(cx).focus.focus(window);
        let actions = cx.subscribe_in(&view, window, |workspace, player, action, window, cx| {
            if !workspace
                .media_player
                .as_ref()
                .is_some_and(|open| &open.view == player)
            {
                return;
            }
            match action {
                Action::Resize => workspace.resize_media_player(true, window, cx),
                Action::Collapse => workspace.resize_media_player(false, window, cx),
                Action::Close => workspace.close_media_player_now(cx),
            }
        });
        view.update(cx, |player, cx| {
            player.start(
                self.api.clone(),
                session,
                self.runtime.clone(),
                self.attachments.downloads.clone(),
                format,
                window,
                cx,
            );
        });
        self.media_player = Some(Opened {
            view,
            expanded: false,
            location,
            source,
            resize_sequence: 0,
            _actions: actions,
        });
        self.refresh_media_card(location);
        cx.notify();
    }

    fn resize_media_player(&mut self, toggle: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.media_player else {
            return;
        };
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        if !open.expanded {
            if !toggle { return; }
            open.resize_sequence = open.resize_sequence.wrapping_add(1);
            open.expanded = true;
            let location = open.location;
            open.view.update(cx, |player, cx| {
                player.flight_anchor = player.anchors.get(&player.anchor_key, window);
                player.expanded = true;
                player.send(Command::VideoExpanded(true));
                player.motion = Motion::themed(
                    cx,
                    crate::appearance::themes::MotionKind::Media,
                    animated,
                    200,
                    160,
                );
                player.focus.focus(window);
                cx.notify();
            });
            self.refresh_media_card(location);
            cx.notify();
            return;
        }

        let id = open.view.entity_id();
        if open.view.read(cx).motion.closing() {
            if toggle {
                open.resize_sequence = open.resize_sequence.wrapping_add(1);
                open.view.update(cx, |player, cx| {
                    player.motion.reopen(animated);
                    cx.notify();
                });
            }
            return;
        }
        open.resize_sequence = open.resize_sequence.wrapping_add(1);
        let sequence = open.resize_sequence;
        let duration = open.view.update(cx, |player, cx| {
            let target = player.anchors.get(&player.anchor_key, window);
            if player.motion.progress() >= 1. || player.flight_anchor.is_none() || target.is_none() {
                player.flight_anchor = target;
            }
            let duration = player.motion.close(animated);
            cx.notify();
            duration
        });
        if let Some(duration) = duration {
            let timer = cx.background_executor().timer(duration);
            cx.spawn_in(window, async move |view, cx| {
                timer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    view.collapse_media_player(id, sequence, window, cx)
                });
            })
            .detach();
        } else {
            self.collapse_media_player(id, sequence, window, cx);
        }
    }

    fn collapse_media_player(
        &mut self,
        id: gpui::EntityId,
        sequence: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.media_player.as_mut().filter(|open| {
            open.view.entity_id() == id
                && open.resize_sequence == sequence
                && open.view.read(cx).motion.closing()
        }) else {
            return;
        };
        open.expanded = false;
        let location = open.location;
        open.view.update(cx, |player, cx| {
            player.expanded = false;
            player.send(Command::VideoExpanded(false));
            player.flight_anchor = None;
            player.focus.focus(window);
            cx.notify();
        });
        self.refresh_media_card(location);
        cx.notify();
    }

    pub(super) fn close_media_on(&mut self, surface: Surface, cx: &mut Context<Self>) {
        if self
            .media_player
            .as_ref()
            .is_some_and(|open| open.location.surface == surface)
        {
            self.close_media_player_now(cx);
        }
    }

    pub(super) fn close_media_for_message(&mut self, message: u64, cx: &mut Context<Self>) {
        if self
            .media_player
            .as_ref()
            .is_some_and(|open| open.location.message == message)
        {
            self.close_media_player_now(cx);
        }
    }

    pub(crate) fn close_media_player_now(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.media_player.take() else {
            return;
        };
        open.view.update(cx, |player, cx| {
            player.stop();
            if let Some(frame) = player.frame.take() {
                // Release after any window update so its atlas is back in App.
                cx.defer(move |cx| cx.drop_image(frame, None));
            }
            cx.notify();
        });
        self.refresh_media_card(open.location);
        cx.notify();
    }

    pub(super) fn apply_video_poster(
        &self,
        source: &str,
        poster: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self
            .media_player
            .as_ref()
            .filter(|open| open.source == source)
        {
            open.view.update(cx, |player, cx| {
                if player.frame.is_none() {
                    player.poster = Some(poster);
                    cx.notify();
                }
            });
        }
    }

    fn refresh_media_card(&self, location: Location) {
        let history = match location.surface {
            Surface::History => &self.history,
            Surface::VoiceChat => &self.voice_chat.history,
            Surface::Inbox => return,
        };
        if let Ok(index) = history
            .timeline
            .items()
            .binary_search_by_key(&location.message, |message| message.id)
        {
            history.refresh_row(index);
        }
    }
}

fn card_frame(cx: &App) -> Div {
    let theme = Theme::global(cx);
    div()
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme.colors.sidebar)
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.colors.border)
}

fn video_surface(aspect: Option<f32>, cx: &App) -> Div {
    div()
        .relative()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .bg(gpui::rgb(0x121217))
        .text_color(gpui::rgb(0xf5f5f8))
        .map(|mut frame| {
            frame.style().aspect_ratio = aspect;
            frame
        })
        .rounded(crate::appearance::themes::media_radius(cx))
}

fn video_frame(frame: Arc<RenderImage>, radius: Pixels) -> impl IntoElement + Styled {
    canvas(
        |_, _, _| (),
        move |viewport, (), window, _| {
            if viewport.size.width <= px(0.) || viewport.size.height <= px(0.) {
                return;
            }
            let bounds = ObjectFit::Contain.get_bounds(viewport, frame.size(0));
            let corners = Corners::all(radius).clamp_radii_for_quad_size(bounds.size);
            let _ = window.paint_image(bounds, corners, frame, 0, false);
        },
    )
    .absolute()
    .inset_0()
}

fn video_aspect(frame: Option<&RenderImage>, metadata: Option<f32>) -> f32 {
    frame.map_or_else(
        || metadata.unwrap_or(DEFAULT_VIDEO_ASPECT),
        |frame| {
            let size = frame.size(0);
            u32::from(size.width) as f32 / u32::from(size.height) as f32
        },
    )
}

fn metadata_aspect(media: &postline_core::Media) -> Option<f32> {
    match (media.width, media.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            Some(width as f32 / height as f32)
        }
        _ => None,
    }
}

fn inline_video_width(aspect: f32) -> Pixels {
    px((INLINE_VIDEO_MAX_HEIGHT * aspect).clamp(INLINE_VIDEO_MIN_WIDTH, CARD_WIDTH))
}

fn inline_video_surface(aspect: f32, cx: &App) -> Div {
    video_surface(Some(aspect), cx)
        .w(inline_video_width(aspect))
        .max_w_full()
        .max_h(px(INLINE_VIDEO_MAX_HEIGHT))
}

fn video_download(button: crate::ui::controls::Button, cx: &App) -> gpui::Stateful<Div> {
    let theme = Theme::global(cx);
    div()
        .id("media-download-overlay")
        .on_click(|_, _, cx| cx.stop_propagation())
        .absolute()
        .top(px(4.))
        .right(px(4.))
        .bg(theme.colors.sidebar.opacity(0.88))
        .rounded(theme.radius)
        .child(button.size(px(26.)).min_w(px(26.)))
}

fn video_overlay(mut element: gpui::Stateful<Div>, keyboard: bool) -> gpui::Stateful<Div> {
    if keyboard {
        element
    } else {
        element.style().visibility = Some(Visibility::Hidden);
        element.group_hover(VIDEO_HOVER_GROUP, |mut style| {
            style.visibility = Some(Visibility::Visible);
            style
        })
    }
}

fn save_button(
    workspace: WeakEntity<Workspace>,
    source: String,
    name: String,
) -> crate::ui::controls::Button {
    controls::icon_action("media-save", tr("attachments.save"), icons::DOWNLOAD).on_click(
        move |_, window, cx| {
            cx.stop_propagation();
            let _ = workspace.update(cx, |view, cx| {
                view.save_source_file(source.clone(), name.clone(), window, cx);
            });
        },
    )
}

fn title_row(name: String, kind: Kind) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .child(
            icons::action_icon(match kind {
                Kind::Video => icons::MONITOR,
                Kind::Audio => icons::HEADPHONES,
            })
            .size(px(16.))
            .flex_shrink_0(),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_sm()
                .child(name),
        )
}

pub(super) fn card(
    location: Location,
    media: &postline_core::Media,
    format: Format,
    view: WeakEntity<Workspace>,
    workspace: &Workspace,
    previews: super::media_scheduler::Row,
    cx: &App,
) -> impl IntoElement {
    let source = media.source().to_owned();
    let name = media.name().to_owned();
    let active = workspace
        .media_player
        .as_ref()
        .filter(|open| open.location == location && open.source == source);
    let video = format.kind == Kind::Video;
    let poster = workspace.attachments.video_previews.poster(&source);
    let metadata = metadata_aspect(media);
    let inline_aspect = active.map_or_else(
        || {
            workspace
                .attachments
                .video_previews
                .aspect(&source)
                .unwrap_or_else(|| video_aspect(poster.as_deref(), metadata))
        },
        |open| open.view.read(cx).inline_aspect(),
    );
    let return_tracker = active.filter(|open| open.expanded && video).map(|open| {
        workspace.media_anchors.tracker(
            Key {
                revision: workspace.account_revision,
                surface: location.surface,
                message: location.message,
                index: Some(location.index),
                embed_slot: None,
                source: source.clone(),
            },
            open.view.read(cx).aspect(),
        )
    });
    let revision = workspace.account_revision;
    let channel_revision = workspace.channel_revision;
    let open = {
        let view = view.clone();
        let media = media.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            let _ = view.update(cx, |view, cx| {
                if view.account_revision == revision && view.channel_revision == channel_revision {
                    view.open_media_player(location, media.clone(), format, window, cx);
                }
            });
        }
    };
    let label = if video {
        tr("media_player.open_video")
    } else {
        tr("media_player.open_audio")
    };
    let save = save_button(view.clone(), source.clone(), name.clone());
    div()
        .id(gpui::SharedString::from(format!(
            "media-card-{}-{}",
            location.message, location.index
        )))
        .w(px(CARD_WIDTH))
        .max_w_full()
        .min_w(px(0.))
        .map(|card| {
            let surface = if let Some(open) = active.filter(|open| !open.expanded) {
                open.view.clone().into_any_element()
            } else {
                let play = controls::icon_action("media-play", label, icons::PLAY)
                    .on_click(open.clone())
                    .disabled(active.is_some());
                if video {
                    let request = (active.is_none() && poster.is_none()
                        && workspace.attachments.video_previews.needs_preview(&source))
                    .then(|| previews.poster(source, format));
                    inline_video_surface(inline_aspect, cx)
                        .group(VIDEO_HOVER_GROUP)
                        .when(active.is_none(), |surface| {
                            surface
                                .when_some(poster, |surface, frame| {
                                    surface.child(video_frame(
                                        frame,
                                        crate::appearance::themes::media_radius(cx),
                                    ))
                                })
                                .child(
                                    div()
                                        .id("video-poster-play")
                                        .absolute()
                                        .inset_0()
                                        .cursor_pointer()
                                        .on_click(open)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(play.primary().size(px(40.))),
                                )
                                .child(video_overlay(video_download(save, cx), false))
                        })
                        .children(return_tracker)
                        .children(request)
                        .into_any_element()
                } else {
                    card_frame(cx)
                        .child(title_row(name, format.kind).child(play).child(save))
                        .into_any_element()
                }
            };
            card.child(surface)
        })
}

impl Player {
    fn new(
        media: &postline_core::Media,
        workspace: WeakEntity<Workspace>,
        kind: Kind,
        poster: Option<Arc<RenderImage>>,
        learned_aspect: Option<f32>,
        anchors: Registry,
        anchor_key: Key,
        cx: &mut Context<Self>,
    ) -> Self {
        let seek = cx.new(|_| SliderState::new().step(0.1));
        let volume = cx.new(|_| SliderState::new().default_value(70.));
        cx.subscribe(&seek, |player, _, event: &SliderEvent, _| {
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                player.send(Command::SeekPercent(f64::from(*value)));
            }
        })
        .detach();
        cx.subscribe(&volume, |player, _, event: &SliderEvent, _| {
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                player.send(Command::Volume(f64::from(*value)));
            }
        })
        .detach();
        Self {
            name: media.name().to_owned(),
            source: media.source().to_owned(),
            workspace,
            kind,
            focus: cx.focus_handle(),
            expanded: false,
            motion: Motion::themed(
                cx,
                crate::appearance::themes::MotionKind::Media,
                false,
                140,
                110,
            ),
            anchors,
            anchor_key,
            flight_anchor: None,
            seek,
            volume,
            download: None,
            task: None,
            worker: None,
            status: Status::default(),
            download_failed: false,
            frame: None,
            poster,
            metadata_aspect: metadata_aspect(media),
            learned_aspect,
            video_controls: None,
            keyboard_controls: false,
        }
    }

    fn picture(&self) -> Option<&Arc<RenderImage>> {
        self.frame.as_ref().or(self.poster.as_ref())
    }

    fn aspect(&self) -> f32 {
        video_aspect(self.picture().map(Arc::as_ref), self.metadata_aspect)
    }

    fn inline_aspect(&self) -> f32 {
        self.learned_aspect
            .unwrap_or_else(|| video_aspect(self.poster.as_deref(), self.metadata_aspect))
    }

    fn start(
        &mut self,
        api: postline_core::Api,
        session: postline_core::Session,
        runtime: tokio::runtime::Handle,
        cache: super::media_cache::Cache,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.source.clone();
        let download =
            runtime.spawn(async move { cache.playable(&api, &session, &source).await });
        self.download = Some(download.abort_handle());
        if format.kind == Kind::Video {
            cx.observe_window_activation(window, |player, window, _| {
                player.send(Command::VideoVisible(window.is_window_active()));
            }).detach();
        }
        self.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = download.await;
            let started = view.update_in(cx, |player, window, cx| {
                player.download = None;
                match result {
                    Ok(Ok(bytes)) => match Worker::start(
                        format,
                        bytes,
                        window.is_window_active(),
                        player.expanded,
                    ) {
                        Ok(worker) => player.worker = Some(worker),
                        Err(_) => player.status.phase = Phase::Failed,
                    },
                    _ => player.download_failed = true,
                }
                cx.notify();
                player.worker.as_ref().map(Worker::updates)
            });
            let Ok(Some(mut updated)) = started else { return; };
            while updated.changed().await.is_ok() {
                let active = view.update_in(cx, |player, window, cx| player.poll(window, cx));
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let (status, frame) = worker.snapshot();
        let changed = status != self.status || frame.is_some();
        if (status.time, status.duration) != (self.status.time, self.status.duration) {
            let percent = if status.duration > 0. {
                (100. * status.time / status.duration).clamp(0., 100.) as f32
            } else {
                0.
            };
            self.seek
                .update(cx, |slider, cx| slider.set_value(percent, window, cx));
        }
        self.status = status;
        if let Some(frame) = frame {
            if self.learned_aspect.is_none() {
                let aspect = video_aspect(Some(&frame), self.metadata_aspect);
                self.learned_aspect = Some(aspect);
                let player_id = cx.entity_id();
                let _ = self.workspace.update(cx, |workspace, cx| {
                    let Some(open) = workspace
                        .media_player
                        .as_ref()
                        .filter(|open| open.view.entity_id() == player_id)
                    else {
                        return;
                    };
                    let location = open.location;
                    workspace.remember_video_aspect(&self.source, aspect, cx);
                    workspace.refresh_media_card(location);
                    cx.notify();
                });
            }
            if let Some(previous) = self.frame.replace(frame) {
                cx.drop_image(previous, Some(window));
            }
        }
        if changed {
            cx.notify();
        }
        !matches!(status.phase, Phase::Failed | Phase::MissingLibrary)
    }

    fn stop(&mut self) {
        if let Some(download) = self.download.take() {
            download.abort();
        }
        self.task.take();
        self.worker.take();
    }

    fn send(&self, command: Command) {
        if let Some(worker) = &self.worker {
            worker.send(command);
        }
    }

    fn cycle_focus(&self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut first = None;
        loop {
            if backwards {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            if self.focus.contains_focused(window, cx) {
                return;
            }
            let current = window.focused(cx);
            if current.is_none() || current == first {
                self.focus.focus(window);
                return;
            }
            if first.is_none() {
                first = current;
            }
        }
    }

    fn status_label(&self) -> Option<&'static str> {
        if self.download_failed {
            return Some(tr("media_player.download_failed"));
        }
        match self.status.phase {
            Phase::Loading => None,
            Phase::Failed => Some(tr("media_player.playback_failed")),
            Phase::MissingLibrary => Some(tr("media_player.engine_missing")),
            Phase::Ready => None,
        }
    }

    fn controls(&self, layout: VideoControls, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let theme = Theme::global(cx);
        let video = self.kind == Kind::Video;
        let compact = video && layout != VideoControls::Full;
        let minimal = video && layout == VideoControls::Minimal;
        let (label, icon) = match (self.status.ended, self.status.paused) {
            (true, _) => (tr("media_player.replay"), icons::PLAY),
            (false, true) => (tr("media_player.play"), icons::PLAY),
            (false, false) => (tr("media_player.pause"), icons::PAUSE),
        };
        let (mute_label, mute_icon) = if self.status.muted {
            (tr("media_player.unmute"), icons::HEADPHONES_OFF)
        } else {
            (tr("media_player.mute"), icons::HEADPHONES)
        };
        let ready = self.status.phase == Phase::Ready;
        let resize_label = if self.expanded {
            tr("media_player.collapse_video")
        } else {
            tr("media_player.expand_video")
        };
        div()
            .id("media-controls")
            .on_click(|_, _, cx| cx.stop_propagation())
            .w_full()
            .flex_shrink_0()
            .flex()
            .when(!video, |row| row.flex_wrap())
            .when(video, |row| {
                row.absolute()
                    .bottom_0()
                    .left_0()
                    .bg(theme.colors.sidebar.opacity(0.9))
            })
            .items_center()
            .when(!compact, |row| row.gap_x_2())
            .when(compact, |row| row.gap_x_1())
            .gap_y_1()
            .when(!compact, |row| row.px_2().py_1())
            .when(compact, |row| row.px_1())
            .child(
                controls::icon_action("media-toggle", label, icon)
                    .when(compact, compact_media_button)
                    .disabled(!ready)
                    .on_click(cx.listener(|player, _, _, cx| {
                        cx.stop_propagation();
                        player.send(Command::TogglePause);
                    })),
            )
            .when(!compact, |row| {
                row.child(div().min_w(px(0.)).truncate().text_xs().child(format!(
                    "{} / {}",
                    timestamp(self.status.time),
                    timestamp(self.status.duration)
                )))
            })
            .child(
                div()
                    .id("playback-position")
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(tr("media_player.position"))
                            .rounded(Theme::global(cx).radius)
                            .build(window, cx)
                    })
                    .child(
                        Slider::new(&self.seek)
                            .horizontal()
                            .rounded(theme.radius)
                            .disabled(
                                !ready || !self.status.seekable || self.status.duration <= 0.,
                            ),
                    ),
            )
            .when(!minimal, |row| {
                row.child(
                    div()
                        .id("media-sound")
                        .flex_shrink_0()
                        .when(compact, |sound| {
                            sound.on_scroll_wheel(cx.listener(
                                |player, event: &gpui::ScrollWheelEvent, window, cx| {
                                    let delta = f32::from(event.delta.pixel_delta(px(16.)).y);
                                    if delta != 0. && player.status.phase == Phase::Ready {
                                        player.adjust_volume(delta.signum() * 5., window, cx);
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                        })
                        .child(
                            controls::icon_action("media-mute", mute_label, mute_icon)
                                .when(compact, |button| {
                                    compact_media_button(button).tooltip(format!(
                                        "{} · {}",
                                        mute_label,
                                        tr("media_player.volume_wheel")
                                    ))
                                })
                                .disabled(!ready)
                                .on_click(cx.listener(|player, _, _, cx| {
                                    cx.stop_propagation();
                                    player.send(Command::ToggleMute);
                                })),
                        ),
                )
            })
            .when(!compact, |row| {
                row.child(
                    div()
                        .id("media-volume")
                        .w(px(54.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(tr("media_player.volume"))
                                .rounded(Theme::global(cx).radius)
                                .build(window, cx)
                        })
                        .child(
                            Slider::new(&self.volume)
                                .horizontal()
                                .rounded(theme.radius)
                                .disabled(!ready),
                        ),
                )
            })
            .when(video, |row| {
                row.child(
                    controls::icon_action("media-resize", resize_label, icons::FIT)
                        .when(compact, compact_media_button)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(Action::Resize);
                        })),
                )
            })
    }

    fn adjust_volume(&self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let SliderValue::Single(current) = self.volume.read(cx).value() else {
            return;
        };
        let value = (current + delta).clamp(0., 100.);
        if current != value {
            self.volume
                .update(cx, |slider, cx| slider.set_value(value, window, cx));
            self.send(Command::Volume(f64::from(value)));
        }
    }

    fn panel(
        &self,
        flight: Option<Flight>,
        progress: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let theme = Theme::global(cx);
        let save = save_button(
            self.workspace.clone(),
            self.source.clone(),
            self.name.clone(),
        );
        let label = self.status_label();
        if self.kind == Kind::Video {
            let layout = self.video_controls.unwrap_or_else(|| {
                let width = if self.expanded {
                    window.viewport_size().width
                } else {
                    inline_video_width(self.inline_aspect()).min(window.viewport_size().width)
                };
                VideoControls::for_width(width)
            });
            let keyboard = self.keyboard_controls && self.focus.contains_focused(window, cx);
            let player = cx.weak_entity();
            let measure = canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let layout = VideoControls::for_width(bounds.size.width);
                    if player
                        .read_with(cx, |player, _| player.video_controls == Some(layout))
                        .unwrap_or(true)
                    {
                        return;
                    }
                    let player = player.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = player.update(cx, |player, cx| {
                            if player.video_controls != Some(layout) {
                                player.video_controls = Some(layout);
                                cx.notify();
                            }
                        });
                    });
                },
            )
            .absolute()
            .inset_0();
            let surface = if self.expanded {
                video_surface(None, cx).size_full().bg(gpui::rgba(0x00000000))
            } else {
                inline_video_surface(self.inline_aspect(), cx)
                    .child(self.anchors.tracker(self.anchor_key.clone(), self.aspect()))
            };
            return surface
                .group(VIDEO_HOVER_GROUP)
                .child(measure)
                .when_some(self.picture().cloned(), |surface, frame| {
                    if let Some(flight) = flight {
                        surface.child(flight.layer(video_frame(
                            frame,
                            crate::appearance::themes::media_radius(cx),
                        )))
                    } else {
                        surface.child(
                            video_frame(frame, crate::appearance::themes::media_radius(cx))
                                .opacity(progress),
                        )
                    }
                })
                .when_some(label, |surface, label| {
                    surface.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .p_2()
                            .text_center()
                            .text_sm()
                            .opacity(progress)
                            .child(label),
                    )
                })
                .child(
                    div()
                        .id("video-click-target")
                        .absolute()
                        .inset_0()
                        .cursor_pointer()
                        .on_click(cx.listener(|player, _, window, cx| {
                            cx.stop_propagation();
                            player.keyboard_controls = false;
                            player.focus.focus(window);
                            if !player.motion.closing() {
                                player.send(Command::TogglePause);
                            }
                            cx.notify();
                        })),
                )
                .child(video_overlay(
                    video_download(save, cx).opacity(progress),
                    keyboard,
                ))
                .child(video_overlay(
                    self.controls(layout, cx).opacity(progress),
                    keyboard,
                ));
        }

        let stop = controls::icon_action("media-close", tr("common.close"), icons::CLOSE).on_click(
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(Action::Close);
            }),
        );
        card_frame(cx)
            .child(self.controls(VideoControls::Full, cx))
            .child(
                title_row(self.name.clone(), self.kind)
                    .child(save)
                    .child(stop),
            )
            .when_some(label, |panel, label| {
                panel.child(
                    div()
                        .px_2()
                        .pb_2()
                        .text_sm()
                        .text_color(theme.colors.muted_foreground)
                        .child(label),
                )
            })
    }
}

fn compact_media_button(button: crate::ui::controls::Button) -> crate::ui::controls::Button {
    button.size(px(24.)).min_w(px(24.)).p_0().flex_shrink_0()
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layer = div()
            .id("attachment-player")
            .track_focus(&self.focus)
            .key_context("PostlineAttachmentPlayer")
            .on_mouse_move(cx.listener(|player, _, _, cx| {
                if player.keyboard_controls {
                    player.keyboard_controls = false;
                    cx.notify();
                }
            }))
            .on_key_down(
                cx.listener(|player, event: &gpui::KeyDownEvent, window, cx| {
                    let command = match event.keystroke.key.as_str() {
                        "escape" => {
                            cx.emit(if player.expanded {
                                Action::Collapse
                            } else {
                                Action::Close
                            });
                            cx.stop_propagation();
                            return;
                        }
                        "tab" if player.expanded || player.kind == Kind::Video => {
                            let backwards = event.keystroke.modifiers.shift;
                            if player.kind == Kind::Video && !player.keyboard_controls {
                                player.keyboard_controls = true;
                                cx.notify();
                                if player.expanded {
                                    let view = cx.weak_entity();
                                    window.on_next_frame(move |window, cx| {
                                        let _ = view.update(cx, |player, cx| {
                                            player.cycle_focus(backwards, window, cx)
                                        });
                                    });
                                }
                                cx.stop_propagation();
                                return;
                            }
                            if player.expanded {
                                player.cycle_focus(backwards, window, cx);
                                cx.stop_propagation();
                            }
                            return;
                        }
                        "space" if player.focus.is_focused(window) => Command::TogglePause,
                        "left" => Command::SeekRelative(-5.),
                        "right" => Command::SeekRelative(5.),
                        "up" | "down" if player.status.phase == Phase::Ready => {
                            let step = if event.keystroke.key == "up" { 5. } else { -5. };
                            player.adjust_volume(step, window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    player.send(command);
                    cx.stop_propagation();
                }),
            );

        if !self.expanded {
            return layer
                .w_full()
                .child(self.panel(None, 1., window, cx))
                .into_any_element();
        }

        let _perf = gpui::postline_perf::span("ui.media_player_expanded");
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let progress = if animated { self.motion.frame(window, cx.entity_id()) }
            else if self.motion.closing() { 0. } else { 1. };
        let flight = self.flight_anchor.filter(|anchor| animated && progress < 1. && anchor.matches_viewport(window))
            .map(|anchor| {
                let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
                Flight::new(
                    anchor,
                    media_transition::contain(viewport, self.aspect()),
                    viewport,
                    progress,
                )
            });
        layer
            .absolute()
            .inset_0()
            .occlude()
            .tab_group()
            .bg(gpui::Hsla::from(gpui::rgb(0x121217)).opacity(progress))
            .child(
                div()
                    .id("attachment-player-expanded")
                    .size_full()
                    .child(self.panel(flight, progress, window, cx)),
            )
            .into_any_element()
    }
}

fn timestamp(seconds: f64) -> String {
    let seconds = seconds as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_frames_narrow_the_inline_video() {
        let portrait = RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(54, 96))]);
        let aspect = video_aspect(Some(&portrait), Some(DEFAULT_VIDEO_ASPECT));
        assert_eq!(inline_video_width(aspect), px(180.));
        assert_eq!(inline_video_width(DEFAULT_VIDEO_ASPECT), px(400.));
        assert_eq!(inline_video_width(0.25), px(INLINE_VIDEO_MIN_WIDTH));
    }

    #[test]
    fn control_density_follows_the_measured_width() {
        assert_eq!(VideoControls::for_width(px(95.)), VideoControls::Minimal);
        assert_eq!(VideoControls::for_width(px(180.)), VideoControls::Compact);
        assert_eq!(VideoControls::for_width(px(400.)), VideoControls::Full);
    }
}
