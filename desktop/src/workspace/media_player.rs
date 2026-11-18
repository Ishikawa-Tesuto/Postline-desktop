use super::{
    controls,
    media_player_backend::{Command, Phase, Status, Worker},
    media_player_format::{Format, Kind},
    motion::Motion,
    Workspace,
};
use crate::{appearance::AppearancePreferences, locale::tr, server_icons as icons};
use gpui::{
    div, img, prelude::*, px, Context, DismissEvent, Entity, FocusHandle, IntoElement, MouseButton,
    Render, RenderImage, Subscription, Task, WeakEntity, Window,
};
use gpui_component::{
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    Disableable, Theme,
};
use std::{sync::Arc, time::Duration};

pub(super) struct Opened {
    pub view: Entity<Player>,
    _dismiss: Subscription,
    restore: Option<FocusHandle>,
}

pub(super) struct Player {
    name: String,
    source: String,
    workspace: WeakEntity<Workspace>,
    kind: Kind,
    focus: FocusHandle,
    motion: Motion,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    download: Option<tokio::task::AbortHandle>,
    task: Option<Task<()>>,
    worker: Option<Worker>,
    status: Status,
    download_failed: bool,
    frame: Option<Arc<RenderImage>>,
}

impl gpui::EventEmitter<DismissEvent> for Player {}

impl Workspace {
    pub(super) fn open_media_player(
        &mut self,
        source: String,
        name: String,
        format: Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() || !self.api.can_play_attachment(&source) {
            return;
        }
        self.dismiss_context_menu_now(window, cx);
        self.close_media_player_now(window, cx);
        let restore = window.focused(cx);
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| Player::new(name, source, workspace, format.kind, animated, cx));
        view.read(cx).focus.focus(window);
        let dismiss = cx.subscribe_in(
            &view,
            window,
            |workspace, player, _: &DismissEvent, window, cx| {
                workspace.request_media_close(&player, window, cx);
            },
        );
        view.update(cx, |player, cx| {
            player.start(self.api.clone(), self.runtime.clone(), format, window, cx);
        });
        self.media_player = Some(Opened {
            view,
            _dismiss: dismiss,
            restore,
        });
        cx.notify();
    }

    fn request_media_close(
        &mut self,
        player: &Entity<Player>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .media_player
            .as_ref()
            .is_some_and(|open| &open.view == player)
            || player.read(cx).motion.closing()
        {
            return;
        }
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let duration = player.update(cx, |player, cx| {
            player.stop();
            let duration = player.motion.close(animated);
            cx.notify();
            duration
        });
        let Some(duration) = duration else {
            self.close_media_player_now(window, cx);
            return;
        };
        let id = player.entity_id();
        let timer = cx.background_executor().timer(duration);
        cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view
                    .media_player
                    .as_ref()
                    .is_some_and(|open| open.view.entity_id() == id)
                {
                    view.close_media_player_now(window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn close_media_player_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.media_player.take() else {
            return;
        };
        open.view.update(cx, |player, cx| {
            player.stop();
            if let Some(frame) = player.frame.take() {
                cx.drop_image(frame, Some(window));
            }
        });
        if let Some(focus) = open.restore {
            focus.focus(window);
        }
        cx.notify();
    }
}

impl Player {
    fn new(
        name: String,
        source: String,
        workspace: WeakEntity<Workspace>,
        kind: Kind,
        animated: bool,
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
            name,
            source,
            workspace,
            kind,
            focus: cx.focus_handle(),
            motion: Motion::new(animated, 140, 110),
            seek,
            volume,
            download: None,
            task: None,
            worker: None,
            status: Status::default(),
            download_failed: false,
            frame: None,
        }
    }

    fn start(
        &mut self,
        api: postline_core::Api,
        runtime: tokio::runtime::Handle,
        format: Format,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.source.clone();
        let download =
            runtime.spawn(async move { api.download_playable_attachment(&source).await });
        self.download = Some(download.abort_handle());
        let executor = cx.background_executor().clone();
        let interval = match self.kind {
            Kind::Video => Duration::from_millis(24),
            Kind::Audio => Duration::from_millis(100),
        };
        self.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = download.await;
            let started = view.update_in(cx, |player, _, cx| {
                player.download = None;
                match result {
                    Ok(Ok(bytes)) => match Worker::start(format, bytes) {
                        Ok(worker) => player.worker = Some(worker),
                        Err(_) => player.status.phase = Phase::Failed,
                    },
                    _ => player.download_failed = true,
                }
                cx.notify();
                player.worker.is_some()
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            loop {
                executor.timer(interval).await;
                let active = view.update_in(cx, |player, window, cx| player.poll(window, cx));
                if !matches!(active, Ok(true)) {
                    return;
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

    fn controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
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
        let ready = self.status.phase == Phase::Ready && !self.motion.closing();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("playback-position")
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        controls::icon_action("media-toggle", label, icon)
                            .disabled(!ready)
                            .on_click(
                                cx.listener(|player, _, _, _| player.send(Command::TogglePause)),
                            ),
                    )
                    .child(div().flex_1().text_xs().child(format!(
                        "{} / {}",
                        timestamp(self.status.time),
                        timestamp(self.status.duration)
                    )))
                    .child(
                        controls::icon_action("media-mute", mute_label, mute_icon)
                            .disabled(!ready)
                            .on_click(
                                cx.listener(|player, _, _, _| player.send(Command::ToggleMute)),
                            ),
                    )
                    .child(
                        div()
                            .id("media-volume")
                            .w(px(72.))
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
                    ),
            )
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let progress = self.motion.frame(window, cx.entity_id());
        let video = self.kind == Kind::Video;
        let title = if video {
            tr("media_player.video")
        } else {
            tr("media_player.audio")
        };
        let size = window.viewport_size();
        let width = if video { 900. } else { 460. };
        let width = (f32::from(size.width) - 32.).max(1.).min(width);
        let picture_height = ((width - 26.) * 9. / 16.)
            .min((f32::from(size.height) - 184.).max(1.))
            .max(1.);
        let status_label = if self.download_failed {
            Some(tr("media_player.download_failed"))
        } else {
            match self.status.phase {
                Phase::Loading => Some(tr("media_player.loading")),
                Phase::Failed => Some(tr("media_player.playback_failed")),
                Phase::MissingLibrary => Some(tr("media_player.engine_missing")),
                Phase::Ready => None,
            }
        };
        let frame = self.frame.clone();
        let workspace = self.workspace.clone();
        let source = self.source.clone();
        let name = self.name.clone();
        div()
            .id("attachment-player")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&self.focus)
            .tab_group()
            .key_context("PostlineAttachmentPlayer")
            .on_key_down(
                cx.listener(|player, event: &gpui::KeyDownEvent, window, cx| {
                    let command = match event.keystroke.key.as_str() {
                        "escape" => {
                            cx.emit(DismissEvent);
                            cx.stop_propagation();
                            return;
                        }
                        "tab" => {
                            player.cycle_focus(event.keystroke.modifiers.shift, window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        "space" if player.focus.is_focused(window) => Command::TogglePause,
                        "left" => Command::SeekRelative(-5.),
                        "right" => Command::SeekRelative(5.),
                        _ => return,
                    };
                    player.send(command);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .id("attachment-player-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(gpui::rgba(0x000000bb))
                    .opacity(progress)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.emit(DismissEvent);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(
                div()
                    .id("attachment-player-panel")
                    .relative()
                    .occlude()
                    .w(px(width))
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .overflow_y_scroll()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.background)
                    .opacity(progress)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                icons::action_icon(if video {
                                    icons::MONITOR
                                } else {
                                    icons::HEADPHONES
                                })
                                .size(px(20.))
                                .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(title),
                                    )
                                    .child(div().truncate().text_sm().child(self.name.clone())),
                            )
                            .child(
                                controls::icon_action(
                                    "media-save",
                                    tr("attachments.save"),
                                    icons::DOWNLOAD,
                                )
                                .on_click(move |_, window, cx| {
                                    let _ = workspace.update(cx, |view, cx| {
                                        view.save_source_file(
                                            source.clone(),
                                            name.clone(),
                                            window,
                                            cx,
                                        )
                                    });
                                }),
                            )
                            .child(
                                controls::icon_action(
                                    "media-close",
                                    tr("common.close"),
                                    icons::CLOSE,
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                            ),
                    )
                    .when(video, |panel| {
                        panel.child(
                            div()
                                .h(px(picture_height))
                                .w_full()
                                .flex_shrink_0()
                                .relative()
                                .overflow_hidden()
                                .rounded(theme.radius)
                                .bg(gpui::rgb(0x000000))
                                .when_some(frame, |picture, frame| {
                                    picture.child(
                                        img(frame)
                                            .size_full()
                                            .object_fit(gpui::ObjectFit::Contain)
                                            .rounded(theme.radius),
                                    )
                                }),
                        )
                    })
                    .when_some(status_label, |panel, text| {
                        panel.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(text),
                        )
                    })
                    .child(self.controls(cx)),
            )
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
