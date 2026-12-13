use std::{collections::BTreeMap, sync::Arc};

use gpui::prelude::*;
use gpui::{
    div, img, px, App, ClipboardItem, Context, FocusHandle, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ObjectFit, Pixels, Point, RenderImage, SharedString, Window,
};
use gpui_component::{button::ButtonVariants, scroll::ScrollableElement, Selectable, Theme};
use gpui_component::slider::{SliderEvent, SliderState, SliderValue};
use postline_core::Channel;

use crate::{
    locale::tr,
    server_icons::{action_icon, decode_banner, FIT, HEADPHONES_OFF, MIC_OFF},
    ui::{
        controls::Button,
        menu::{Item, Menu},
    },
    workspace::{
        controls::{icon_action, menu_position},
        menus::MenuKind,
        profiles::ProfileTarget,
    },
};

use super::{video, Command, Person, Phase, VolumeKind, Workspace};

// A viewer never owns a media track. It only changes where the existing Feed
// entity is rendered, so opening it cannot start another capture/subscription.
pub(super) struct StreamView {
    stream: String,
    feed_id: gpui::EntityId,
    channel: String,
    generation: u64,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    fullscreen: bool,
    owns_fullscreen: bool,
}

type StageFeed<'a> = (&'a str, &'a gpui::Entity<video::Feed>);

enum StageTile<'a> {
    Person(&'a Person),
    Screen(StageFeed<'a>),
}

#[derive(Clone, Copy)]
enum ParticipantAction {
    Profile,
    ToggleMicrophone,
    ToggleSound,
    ToggleParticipantSound,
    Disconnect,
    CopyId,
}

const STAGE_PADDING: f32 = 16.;
const TILE_GAP: f32 = 12.;
// A soft minimum decides when a narrow scene needs an extra row. It is not a
// maximum tile size: large scenes distribute all their width across the row.
const MIN_TILE_WIDTH: f32 = 240.;

fn stage_grid(width: f32, count: usize) -> (usize, f32) {
    let available = (width - STAGE_PADDING * 2.).max(1.);
    let preferred = if count <= 3 { count.max(1) } else { (count as f64).sqrt().ceil() as usize };
    let fitting = ((available + TILE_GAP) / (MIN_TILE_WIDTH + TILE_GAP)).floor() as usize;
    let columns = preferred.min(fitting.max(1));
    let tile_width = ((available - TILE_GAP * (columns - 1) as f32) / columns as f32).max(1.);
    (columns, tile_width)
}

// Prefer the largest equal-sized tiles that fit the actual stage, including
// the last row. For crowded rooms keep readable tiles and scroll vertically.
fn fitted_grid(width: f32, height: f32, count: usize) -> (usize, f32) {
    if height <= 0. || count == 0 {
        return stage_grid(width, count);
    }
    let available = (width - 2. * STAGE_PADDING).max(1.);
    let vertical = (height - 2. * STAGE_PADDING).max(1.);
    let max_columns = (((available + TILE_GAP) / (MIN_TILE_WIDTH + TILE_GAP)).floor() as usize)
        .clamp(1, count);
    let mut best = (1, 0.);
    for columns in 1..=max_columns {
        let rows = count.div_ceil(columns);
        let horizontal_limit = (available - TILE_GAP * (columns - 1) as f32) / columns as f32;
        let vertical_limit = (vertical - TILE_GAP * (rows - 1) as f32) / rows as f32 * 16. / 9.;
        let tile = horizontal_limit.min(vertical_limit);
        if tile > best.1 {
            best = (columns, tile);
        }
    }
    if best.1 >= MIN_TILE_WIDTH.min(available) || count == 1 {
        return (best.0, best.1.floor().max(1.));
    }
    let tile = (available - TILE_GAP * (max_columns - 1) as f32) / max_columns as f32;
    (max_columns, tile.min((vertical * 16. / 9.).max(MIN_TILE_WIDTH)).floor().max(1.))
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Pin {
    Person(String),
    Screen(String),
}

#[derive(Default)]
pub(super) struct MiniVideo {
    pub(super) stream: Option<String>,
    position: Option<Point<Pixels>>,
    drag_offset: Option<Point<Pixels>>,
}

impl Workspace {
    fn tile_actions(&self, pin: Pin, stream: Option<&str>, cx: &Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let pinned = self.voice.pins.contains(&pin);
        div().absolute().top_2().right_2().flex().gap_1()
            .rounded(theme.radius).bg(theme.colors.background.opacity(0.9))
            .when(!pinned, |bar| bar.invisible().group_hover("voice-tile", |bar| bar.visible()))
            .when_some(stream, |bar, id| {
                let stream = id.to_owned();
                let active = self.voice.mini.stream.as_deref() == Some(id);
                bar.child(icon_action("voice-mini", tr(if active { "voice.close_mini" } else { "voice.mini" }), crate::server_icons::MONITOR)
                    .size(px(28.)).p_0().selected(active)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.voice.mini = MiniVideo { stream: (!active).then(|| stream.clone()), ..Default::default() };
                        cx.notify();
                    })))
            })
            .child(icon_action("voice-pin", tr(if pinned { "voice.unpin" } else { "voice.pin" }), crate::server_icons::PIN)
                .size(px(28.)).p_0().selected(pinned)
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    if !view.voice.pins.remove(&pin) {
                        view.voice.pins.insert(pin.clone());
                        view.voice.stage_scroll.set_offset(gpui::point(px(0.), px(0.)));
                    }
                    cx.notify();
                })))
    }

    pub(in crate::workspace) fn mini_video(&self, window: &Window, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let mini = &self.voice.mini;
        let feed = self.voice.video_feeds.get(mini.stream.as_ref()?)?;
        if !self.stage_feed_visible(self.voice.channel_id.as_deref()?, feed, cx) { return None; }
        let info = &feed.read(cx).info;
        let name = self.authors.get(&info.owner_id)
            .or_else(|| self.voice.people.iter().find(|p| p.id == info.owner_id).map(|p| &p.name))
            .unwrap_or(&info.name).clone();
        let size = window.viewport_size();
        let width = px(320.).min(size.width - px(16.)).min((size.height - px(90.)) * (16. / 9.)).max(px(1.));
        let height = width * (9. / 16.) + px(34.);
        let max_x = (size.width - width - px(8.)).max(px(8.));
        let max_y = (size.height - height - px(8.)).max(px(40.));
        let mut pos = mini.position.unwrap_or_else(|| gpui::point(max_x, px(84.)));
        pos.x = pos.x.clamp(px(8.), max_x);
        pos.y = pos.y.clamp(px(40.), max_y);
        let colors = Theme::global(cx).colors;
        let panel = div().id("mini-video").absolute().left(pos.x).top(pos.y)
            .w(width).h(height).flex().flex_col().occlude().shadow_lg()
            .rounded(Theme::global(cx).radius).overflow_hidden().bg(colors.background)
            .border_1().border_color(colors.border)
            .child(div().flex().items_center().h(px(32.)).flex_shrink_0().pl_2()
                .child(div().id("mini-grip").flex_1().min_w(px(0.)).text_sm().truncate()
                    .cursor_grab().child(name)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        view.voice.mini.drag_offset = Some(event.position - pos);
                        cx.stop_propagation();
                        cx.notify();
                    })))
                .child(icon_action("close-mini", tr("voice.close_mini"), crate::server_icons::CLOSE)
                    .size(px(28.)).p_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.voice.mini = Default::default();
                        cx.notify();
                    }))))
            .child(div().flex_1().min_h(px(0.)).child(feed.clone()));
        Some(div().absolute().inset_0().child(panel)
            .when_some(mini.drag_offset, |root, offset| root.child(
                div().id("mini-drag").absolute().inset_0().occlude().cursor_grab()
                    .on_mouse_move(cx.listener(move |view, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            view.voice.mini.position = Some(event.position - offset);
                        } else {
                            view.voice.mini.drag_offset = None;
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                        view.voice.mini.drag_offset = None;
                        cx.notify();
                    }))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, cx| {
                        view.voice.mini.drag_offset = None;
                        cx.notify();
                    }))
            )).into_any_element())
    }

    fn stage_feed_visible(&self, channel: &str, feed: &gpui::Entity<video::Feed>, cx: &App) -> bool {
        if self.voice.phase != Phase::Connected || self.voice.channel_id.as_deref() != Some(channel) {
            return false;
        }
        let info = &feed.read(cx).info;
        self.voice.people.iter().find(|person| person.id == info.owner_id).is_some_and(|person| {
            info.kind != video::Kind::Screen || self.voice.person_is_live(channel, person, self.is_own_voice_person(&person.id))
        })
    }

    fn selected_stage_channel(&self) -> Option<&str> {
        self.channel.as_ref().and_then(|chat| self.voice_room_for_chat(&chat.id)).map(|room| room.id.as_str())
    }

    pub(in crate::workspace) fn stream_view_valid(&self, cx: &App) -> bool {
        self.voice.stream_view.as_ref().is_some_and(|view| {
            view.generation == self.voice.generation
                && self.session.is_some()
                && self.selected_stage_channel() == Some(view.channel.as_str())
                && self.voice.video_feeds.get(&view.stream).is_some_and(|feed| {
                    feed.entity_id() == view.feed_id && self.stage_feed_visible(&view.channel, feed, cx)
                })
        })
    }

    fn open_stream_view(&mut self, stream: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.stream_view_valid(cx) { return; }
        let Some(channel) = self.selected_stage_channel().map(str::to_owned) else { return; };
        let Some(feed) = self.voice.video_feeds.get(stream).filter(|feed| self.stage_feed_visible(&channel, feed, cx)) else { return; };
        let feed_id = feed.entity_id();
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        self.voice.stream_view = Some(StreamView {
            stream: stream.to_owned(), feed_id, channel, generation: self.voice.generation,
            focus: focus.clone(), previous_focus, fullscreen: false, owns_fullscreen: false,
        });
        window.focus(&focus);
        cx.notify();
    }

    fn release_stream_fullscreen(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Wayland applies fullscreen asynchronously. If the viewer closes
        // before configure arrives, remember to undo our late transition.
        if window.is_fullscreen() {
            self.voice.stream_fullscreen_restore_until = None;
            window.defer(cx, |window, _| {
                if window.is_fullscreen() { window.toggle_fullscreen(); }
            });
        } else {
            self.voice.stream_fullscreen_restore_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
        }
    }

    fn toggle_stream_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stream_view_valid(cx) { return; }
        let Some(view) = self.voice.stream_view.as_mut() else { return; };
        let focus = view.focus.clone();
        if view.fullscreen {
            let owned = view.owns_fullscreen;
            view.fullscreen = false;
            view.owns_fullscreen = false;
            if owned { self.release_stream_fullscreen(window, cx); }
        } else {
            let pending = self.voice.stream_fullscreen_restore_until.take().is_some_and(|until| until > std::time::Instant::now());
            let native = window.is_fullscreen();
            view.owns_fullscreen = pending || !native;
            view.fullscreen = true;
            if !pending && !native { window.toggle_fullscreen(); }
        }
        window.focus(&focus);
        cx.notify();
    }

    fn close_stream_view(&mut self, window: &mut Window, cx: &mut Context<Self>, restore_focus: bool) {
        let Some(view) = self.voice.stream_view.take() else { return; };
        if view.owns_fullscreen { self.release_stream_fullscreen(window, cx); }
        if restore_focus {
            if let Some(previous) = view.previous_focus { window.focus(&previous); }
            else { window.blur(); }
        } else if window.focused(cx).is_some_and(|focus| focus == view.focus) {
            window.blur();
        }
        cx.notify();
    }

    fn stream_view_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.stream_view.as_ref().is_some_and(|view| view.fullscreen) {
            self.toggle_stream_fullscreen(window, cx);
        } else {
            self.close_stream_view(window, cx, true);
        }
    }

    // Called even if the cached base surface is not currently being rendered.
    // Leave fullscreen on room changes, unpublish, disconnect, or feed removal.
    pub(in crate::workspace) fn sync_voice_stream_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(until) = self.voice.stream_fullscreen_restore_until {
            if until <= std::time::Instant::now() {
                self.voice.stream_fullscreen_restore_until = None;
            } else if window.is_fullscreen() {
                self.release_stream_fullscreen(window, cx);
            }
        }
        if self.voice.stream_view.is_some() && !self.stream_view_valid(cx) {
            self.close_stream_view(window, cx, false);
        }
    }

    pub(in crate::workspace) fn voice_stream_fullscreen_layer(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let view = self.voice.stream_view.as_ref().filter(|view| view.fullscreen)?;
        let feed = self.voice.video_feeds.get(&view.stream)?;
        Some(self.stream_view_content(view, feed, cx).into_any_element())
    }

    fn stream_view_content(&self, view: &StreamView, feed: &gpui::Entity<video::Feed>, cx: &Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = crate::appearance::themes::FrameTarget::VoiceTile.current(cx);
        div().id("voice-stream-view").w_full().min_w(px(0.)).min_h(px(0.))
            .when(view.fullscreen, |root| root.h_full())
            .when(!view.fullscreen, |root| root.flex_1())
            .flex().flex_col().bg(colors.background).text_color(colors.foreground)
            .track_focus(&view.focus).key_context("PostlineVoiceStreamView")
            .on_key_down(cx.listener(|workspace, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    workspace.stream_view_back(window, cx);
                }
            }))
            .when(!view.fullscreen, |root| root.p_2())
            .child(
                div().relative().flex_1().min_h(px(0.)).min_w(px(0.)).w_full().rounded(radius)
                    .when(!view.fullscreen, |panel| panel.border_1().border_color(colors.border))
                    .overflow_hidden().bg(colors.sidebar)
                    .child(
                        div().id("voice-stream-frame").absolute().inset_0().child(feed.clone())
                            .when(!view.fullscreen, |frame| {
                                frame.cursor_pointer().on_click(cx.listener(|workspace, _, window, cx| {
                                    workspace.stream_view_back(window, cx);
                                }))
                            }),
                    )
                    .child(
                        div().absolute().bottom_2().right_2().rounded(theme.radius)
                            .bg(colors.background.opacity(0.88))
                            .child(
                                icon_action("voice-stream-fullscreen", tr(if view.fullscreen {
                                    "voice.exit_fullscreen"
                                } else {
                                    "voice.fullscreen"
                                }), FIT)
                                .selected(view.fullscreen)
                                .on_click(cx.listener(|workspace, _, window, cx| {
                                    cx.stop_propagation();
                                    workspace.toggle_stream_fullscreen(window, cx);
                                })),
                            ),
                    ),
            )
    }

    pub(in crate::workspace) fn voice_fullscreen_button(&self, window: &Window, cx: &Context<Self>) -> Button {
        let fullscreen = window.is_fullscreen();
        let label = if fullscreen {
            tr("voice.exit_fullscreen")
        } else {
            tr("voice.fullscreen")
        };
        icon_action("voice-stage-fullscreen", label, FIT)
            .selected(fullscreen)
            .on_click(cx.listener(|workspace, _, window, _| {
                workspace.voice.stream_fullscreen_restore_until = None;
                window.toggle_fullscreen();
            }))
    }

    pub(in crate::workspace) fn voice_stage(
        &self,
        room: &Channel,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if let Some(view) = self.voice.stream_view.as_ref().filter(|view| !view.fullscreen && view.channel == room.id) {
            if self.stream_view_valid(cx) {
                if let Some(feed) = self.voice.video_feeds.get(&view.stream) {
                    return self.stream_view_content(view, feed, cx).into_any_element();
                }
            }
        }
        let colors = Theme::global(cx).colors;
        let active = self.voice.phase != Phase::Disconnected
            && self.voice.channel_id.as_deref() == Some(room.id.as_str());
        let connected = active && self.voice.phase == Phase::Connected;
        let connecting = active && self.voice.phase == Phase::Connecting;
        let unavailable = self.voice.unavailable_channel_id.as_deref() == Some(room.id.as_str());
        let people = if connected {
            self.voice.people.as_slice()
        } else {
            &[]
        };
        let mut tiles: Vec<_> = people.iter().map(StageTile::Person).collect();
        let mut cameras = BTreeMap::new();
        if connected {
            for (id, feed) in &self.voice.video_feeds {
                let info = &feed.read(cx).info;
                let stream = (id.as_str(), feed);
                match info.kind {
                    video::Kind::Camera => {
                        cameras.insert(info.owner_id.as_str(), stream);
                    }
                    video::Kind::Screen if self.stage_feed_visible(&room.id, feed, cx) => {
                        tiles.push(StageTile::Screen(stream));
                    }
                    video::Kind::Screen => {}
                }
            }
        }
        if !self.voice.pins.is_empty() {
            tiles.sort_by_cached_key(|tile| !self.voice.pins.contains(&match tile {
                StageTile::Person(person) => Pin::Person(person.id.clone()),
                StageTile::Screen((id, _)) => Pin::Screen((*id).to_owned()),
            }));
        }
        let measured = self.voice.stage_scroll.clone();
        let viewport = measured.bounds().size;
        let (columns, tile_width) = fitted_grid(width, f32::from(viewport.height), tiles.len());
        let observer = cx.weak_entity();
        let roster = self.voice.participants(&room.id);
        let cancel = connecting && !unavailable;
        let join_room = room.clone();

        let stage_content = div()
            .id("voice-stage-scroll")
            .size_full()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .track_scroll(&self.voice.stage_scroll)
            .p(px(STAGE_PADDING))
            .flex()
            .flex_col()
            .child(div().flex_1().min_h(px(0.)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(TILE_GAP))
                    .children(tiles.chunks(columns).map(|row| {
                        div().w_full().flex().flex_shrink_0().justify_center()
                            .gap(px(TILE_GAP))
                            .children(row.iter().map(|tile| match tile {
                                StageTile::Person(person) => self.voice_tile(
                                    room, person, cameras.get(person.id.as_str()).copied(), px(tile_width), cx,
                                ).into_any_element(),
                                StageTile::Screen((id, feed)) => self.voice_stream_tile(id, feed, px(tile_width), cx).into_any_element(),
                            }))
                    }))
                    .when(tiles.is_empty(), |grid| {
                        grid.child(
                            div()
                                .w_full()
                                .py_8()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3()
                                .text_center()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(div().max_w_full().truncate().font_weight(FontWeight::SEMIBOLD)
                                    .text_lg().text_color(colors.foreground).child(room.name.clone()))
                                .when(!roster.is_empty(), |empty| {
                                    let names = roster.iter().take(4)
                                        .map(|p| self.authors.get(&p.id).unwrap_or(&p.name).as_str())
                                        .collect::<Vec<_>>().join(", ");
                                    let extra = roster.len().saturating_sub(4);
                                    empty.child(div().flex().items_center().gap_1()
                                        .children(roster.iter().take(4).map(|p| {
                                            let name = self.authors.get(&p.id).unwrap_or(&p.name);
                                            self.person_avatar(name, self.author_avatar_source(&p.id, None), px(32.), cx.weak_entity())
                                        })))
                                        .child(div().max_w_full().truncate().child(if extra == 0 {
                                            names
                                        } else { format!("{names} +{extra}") }))
                                })
                                .child(if unavailable {
                                    tr("voice.temporarily_unavailable")
                                } else if connecting {
                                    tr("voice.connecting")
                                } else if connected {
                                    tr("voice.connected")
                                } else {
                                    tr("voice.stage_empty")
                                })
                                .when(cancel, |empty| empty.child(
                                    Button::new("voice-stage-cancel").label(tr("common.cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| view.leave_voice(cx)))
                                ))
                                .when(!active && !unavailable, |empty| {
                                    empty.child(
                                        Button::new("voice-stage-connect")
                                            .primary()
                                            .label(tr("voice.join_channel"))
                                            .on_click(cx.listener(move |view, _, window, cx| {
                                                view.join_voice_channel(
                                                    join_room.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                }),
                        )
                    }),
            )
            .child(div().flex_1().min_h(px(0.)));
        let grid = div()
            .id("voice-stage")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .child(stage_content)
            // Measure after layout: tabs, title bar and notices can all change height.
            .child(gpui::canvas(|_, _, _| {}, move |_, _, window, cx| {
                if (measured.bounds().size.height - viewport.height).abs() >= px(1.) {
                    let observer = observer.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = observer.update(cx, |_, cx| cx.notify());
                    });
                }
            }).absolute().inset_0())
            .vertical_scrollbar(&self.voice.stage_scroll);
        div().group("stage-controls").flex_1().min_h(px(0.)).min_w(px(0.)).flex().flex_col()
            .child(grid)
            .when(connected && width >= 286., |stage| {
                stage.child(div().flex().justify_center().flex_shrink_0().pb_2()
                    .child(div().id("stage-call-bar").invisible().group_hover("stage-controls", |bar| bar.visible())
                        .w(px(width.min(396.) - 16.)).p(px(5.))
                        .rounded(Theme::global(cx).radius_lg).shadow_md()
                        .bg(colors.background.opacity(0.96)).border_1().border_color(colors.border)
                        .child(self.call_controls(true, cx))))
            }).into_any_element()
    }

    fn voice_tile(
        &self,
        room: &Channel,
        person: &Person,
        camera: Option<StageFeed<'_>>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let name = self.authors.get(&person.id).unwrap_or(&person.name);
        let portrait = self.author_avatar_source(&person.id, None);
        let banner = self
            .voice
            .banners
            .get(&person.id)
            .and_then(|image| image.clone());
        let own = self.is_own_voice_person(&person.id);
        let microphone_muted = person.microphone_muted || (own && self.voice.microphone_muted);
        let sound_muted = self.voice.sound_muted_for(&person.id, own);
        let profile = ProfileTarget::new(
            person.id.clone(),
            room.server_id
                .as_deref()
                .or_else(|| self.server.as_ref().map(|server| server.id.as_str())),
        );
        let radius = crate::appearance::themes::FrameTarget::VoiceTile.current(cx);
        let height = width * (9. / 16.);
        let avatar_size = (height / 3.).min(px(96.));
        let channel = room.id.clone();
        let user = person.id.clone();
        let camera_stream = camera.map(|(id, _)| id.to_owned());
        div()
            .id(SharedString::from(format!(
                "voice-stage-person-{}",
                person.id
            )))
            .group("voice-tile").relative()
            .min_w(px(0.))
            .w(width)
            .h(height)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .overflow_hidden()
            .bg(colors.sidebar)
            .border_2()
            .border_color(if person.speaking && !microphone_muted {
                colors.ring
            } else {
                colors.border
            })
            .cursor_pointer()
            .when(camera.is_none(), |tile| {
                tile.children(banner.map(|image| {
                    div().absolute().inset_0().child(
                        img(image)
                            .size_full()
                            .rounded(radius)
                            .object_fit(ObjectFit::Fill)
                            .opacity(0.64),
                    )
                }))
                .child(self.person_avatar(name, portrait, avatar_size, cx.weak_entity()))
            })
            .when_some(camera, |tile, (_, feed)| {
                tile.child(div().absolute().inset_0().child(feed.clone()))
            })
            .child(
                div().absolute().bottom_2().left_2().right_2().flex().child(
                    div()
                        .min_w(px(0.))
                        .max_w_full()
                        .px_2()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(theme.radius)
                        .bg(colors.background.opacity(0.88))
                        .text_color(colors.foreground)
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().min_w(px(0.)).truncate().child(name.clone()))
                        .when(self.voice.person_is_live(&room.id, person, own), |row| row.child(video::live_badge(cx)))
                        .when(microphone_muted, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .child(action_icon(MIC_OFF).size(px(15.))),
                            )
                        })
                        .when(sound_muted, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .child(action_icon(HEADPHONES_OFF).size(px(15.))),
                            )
                        }),
                ),
            )
            .child(self.tile_actions(Pin::Person(user.clone()), camera_stream.as_deref(), cx))
            .on_click(cx.listener(move |view, event, window, cx| {
                if let Some(stream) = &camera_stream {
                    view.open_stream_view(stream, window, cx);
                } else {
                    view.show_mini_profile(profile.clone(), menu_position(event), window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.show_voice_participant_menu(&channel, &user, event.position, window, cx);
                }),
            )
    }

    fn voice_stream_tile(
        &self,
        id: &str,
        feed: &gpui::Entity<video::Feed>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let info = &feed.read(cx).info;
        let name = self.authors.get(&info.owner_id).or_else(|| self.voice.people.iter()
            .find(|person| person.id == info.owner_id).map(|person| &person.name))
            .unwrap_or(&info.name);
        let radius = crate::appearance::themes::FrameTarget::VoiceTile.current(cx);
        let stream = id.to_owned();
        let owner = info.owner_id.clone();
        let menu_channel = self.voice.channel_id.clone();
        div().id(SharedString::from(format!("voice-stage-stream-{id}")))
            .group("voice-tile").relative().min_w(px(0.)).w(width).h(width * (9. / 16.))
            .flex_none().rounded(radius).overflow_hidden()
            .bg(colors.sidebar).border_2().border_color(colors.border)
            .cursor_pointer()
            .on_click(cx.listener(move |workspace, _, window, cx| workspace.open_stream_view(&stream, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workspace, event: &MouseDownEvent, window, cx| {
                if let Some(channel) = menu_channel.as_deref() {
                    cx.stop_propagation();
                    workspace.show_voice_participant_menu(channel, &owner, event.position, window, cx);
                }
            }))
            .child(div().absolute().inset_0().child(feed.clone()))
            .child(div().absolute().bottom_2().left_2().right_2().flex().child(
                div().min_w(px(0.)).max_w_full().px_2().py_1().flex().items_center().gap_2()
                    .rounded(theme.radius).bg(colors.background.opacity(0.88))
                    .text_color(colors.foreground).text_sm().font_weight(FontWeight::SEMIBOLD)
                    .child(div().min_w(px(0.)).truncate().child(name.clone()))
                    .child(video::live_badge(cx)),
            ))
            .child(self.tile_actions(Pin::Screen(id.to_owned()), Some(id), cx))
    }

    pub(super) fn prefetch_voice_banners(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let voice = &mut self.voice;
        let generation = voice.generation;
        voice
            .banners
            .retain(|id, _| voice.people.iter().any(|person| &person.id == id));
        for person in &voice.people {
            let id = person.id.clone();
            if voice.banners.contains_key(&id) {
                continue;
            }
            voice.banners.insert(id.clone(), None);
            let cached = self
                .profile_cards
                .get(&id)
                .and_then(|card| card.read(cx).result.as_ref()?.as_ref().ok())
                .map(|profile| profile.banner_url.clone());
            let api = self.api.clone();
            let session = session.clone();
            let slots = self.icon_slots.clone();
            let user = id.clone();
            let lookup = self.runtime.spawn(async move {
                if let Some(cached) = cached {
                    return cached;
                }
                let _slot = slots.acquire().await.ok()?;
                api.profile(&session, &user).await.ok()?.banner_url
            });
            cx.spawn(async move |workspace, cx| {
                let Ok(Some(source)) = lookup.await else {
                    return;
                };
                let request = workspace
                    .update(cx, |view, _| {
                        (view.voice.generation == generation
                            && view.voice.banners.contains_key(&id))
                        .then(|| view.request_image(source, decode_stage_banner))
                    })
                    .ok()
                    .flatten();
                let Some(request) = request else { return };
                let Ok(Some(image)) = request.await else {
                    return;
                };
                let _ = workspace.update(cx, |view, cx| {
                    if view.voice.generation == generation {
                        if let Some(banner @ None) = view.voice.banners.get_mut(&id) {
                            *banner = Some(image);
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub(in crate::workspace) fn remember_voice_banner(
        &mut self,
        id: &str,
        image: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        if !self.voice.banners.contains_key(id) {
            return;
        }
        let id = id.to_owned();
        let generation = self.voice.generation;
        let job = self
            .runtime
            .spawn_blocking(move || crop_stage_banner(image));
        cx.spawn(async move |workspace, cx| {
            if let Ok(Some(image)) = job.await {
                let _ = workspace.update(cx, |view, cx| {
                    if view.voice.generation == generation {
                        if let Some(banner) = view.voice.banners.get_mut(&id) {
                            *banner = Some(image);
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn is_own_voice_person(&self, id: &str) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.user.id == id)
    }

    pub(super) fn show_voice_participant_menu(
        &mut self,
        channel: &str,
        user: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some()
            || !self
                .voice
                .participants(channel)
                .iter()
                .any(|person| person.id == user)
        {
            return;
        }
        let voice = self.voice.phase == Phase::Connected
            && self.voice.channel_id.as_deref() == Some(channel);
        let own = self.is_own_voice_person(user);
        let workspace = cx.weak_entity();
        let revision = self.account_revision;
        let generation = self.voice.generation;
        let channel = channel.to_owned();
        let user = user.to_owned();
        let server = self
            .channels
            .iter()
            .find(|room| room.id == channel)
            .and_then(|room| room.server_id.as_deref())
            .or_else(|| self.server.as_ref().map(|server| server.id.as_str()))
            .map(str::to_owned);
        let item = |label: SharedString, action| {
            let target = ProfileTarget::new(user.clone(), server.as_deref());
            let workspace = workspace.clone();
            let channel = channel.clone();
            let icon = match action {
                ParticipantAction::Profile => crate::server_icons::PEOPLE,
                ParticipantAction::ToggleMicrophone => crate::server_icons::MIC,
                ParticipantAction::ToggleSound | ParticipantAction::ToggleParticipantSound => crate::server_icons::HEADPHONES,
                ParticipantAction::Disconnect => crate::server_icons::CALL_END,
                ParticipantAction::CopyId => crate::server_icons::ID,
            };
            Item::new(label).symbol(icon).on_click(move |_, window, cx: &mut App| {
                let target = target.clone();
                let channel = channel.clone();
                let workspace = workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |view, cx| {
                        view.close_context_menu(window, cx);
                        if view.account_revision != revision
                            || view.voice.generation != generation
                            || !view
                                .voice
                                .participants(&channel)
                                .iter()
                                .any(|person| person.id == target.user)
                        {
                            return;
                        }
                        match action {
                            ParticipantAction::Profile => view.show_profile(target, window, cx),
                            ParticipantAction::ToggleMicrophone => view.toggle_voice_microphone(cx),
                            ParticipantAction::ToggleSound => view.toggle_voice_deafen(cx),
                            ParticipantAction::ToggleParticipantSound => {
                                view.toggle_voice_participant_sound(target.user, cx)
                            }
                            ParticipantAction::Disconnect => view.leave_voice(cx),
                            ParticipantAction::CopyId => {
                                cx.write_to_clipboard(ClipboardItem::new_string(target.user))
                            }
                        }
                    });
                });
            })
        };
        let live = self.voice.participants(&channel).iter().any(|person| person.id == user
            && self.voice.person_is_live(&channel, person, own));
        let mut make_slider = |kind: VolumeKind| {
            let selected_volume = self.participant_volume(&user, kind);
            let slider = cx.new(|_| SliderState::new().step(1.).default_value(f32::from(selected_volume)));
            let user = user.clone();
            let channel = channel.clone();
            cx.subscribe_in(&slider, window, move |view, source, event: &SliderEvent, window, cx| {
                if view.account_revision != revision || view.voice.generation != generation
                    || view.voice.phase != Phase::Connected
                    || view.voice.channel_id.as_deref() != Some(channel.as_str())
                    || !view.voice.participants(&channel).iter().any(|person| person.id == user)
                {
                    return;
                }
                if let SliderEvent::Change(SliderValue::Single(value)) = event {
                    let requested = value.round().clamp(0., 100.) as u8;
                    view.set_participant_volume(user.clone(), kind, requested, cx);
                    let applied = view.participant_volume(&user, kind);
                    if applied != requested {
                        source.update(cx, |slider, cx| slider.set_value(f32::from(applied), window, cx));
                    }
                }
            }).detach();
            slider
        };
        let volume_slider = (voice && !own).then(|| make_slider(VolumeKind::Microphone));
        let screen_slider = (voice && !own && live).then(|| make_slider(VolumeKind::Screen));
        let menu = Menu::build(window, cx, |menu, _, _| {
            menu.item(item(
                tr("voice.open_profile").into(),
                ParticipantAction::Profile,
            ))
            .when(voice && own, |menu| {
                menu.separator()
                    .item(item(
                        tr(if self.voice.microphone_muted {
                            "voice.microphone_off"
                        } else {
                            "voice.microphone_on"
                        })
                        .into(),
                        ParticipantAction::ToggleMicrophone,
                    ))
                    .item(item(
                        tr(if self.voice.deafened {
                            "voice.sound_off"
                        } else {
                            "voice.sound_on"
                        })
                        .into(),
                        ParticipantAction::ToggleSound,
                    ))
                    .item(
                        item(tr("voice.disconnect").into(), ParticipantAction::Disconnect)
                            .danger(true),
                    )
            })
            .when(voice && !own, |menu| {
                menu.separator().item(
                    item(
                        tr("voice.mute_participant_locally").into(),
                        ParticipantAction::ToggleParticipantSound,
                    )
                    .checked(self.voice.muted_participants.contains(&user)),
                )
            })
            .when_some(volume_slider, |menu, slider| {
                menu.item(Item::slider(tr("voice.participant_volume_label"), slider).symbol(crate::server_icons::MIC))
            })
            .when_some(screen_slider, |menu, slider| {
                menu.item(Item::slider(tr("voice.screen_volume_label"), slider).symbol(crate::server_icons::MONITOR))
            })
            .separator()
            .item(item(
                tr("account_popup.copy_user_id").into(),
                ParticipantAction::CopyId,
            ))
        });
        self.show_context_menu(MenuKind::VoiceParticipant(user.to_owned()), menu, position, window, cx);
    }

    fn participant_volume(&self, user: &str, kind: VolumeKind) -> u8 {
        let preferences = &self.voice.settings.preferences;
        let volumes = match kind {
            VolumeKind::Microphone => &preferences.participant_volumes,
            VolumeKind::Screen => &preferences.screen_volumes,
        };
        self.session
            .as_ref()
            .and_then(|session| volumes.get(&session.user.id)?.get(user))
            .copied()
            .unwrap_or(100)
            .min(100)
    }

    fn set_participant_volume(&mut self, id: String, kind: VolumeKind, percent: u8, cx: &mut Context<Self>) {
        let percent = percent.min(100);
        if self.participant_volume(&id, kind) == percent { return; }
        let Some(account) = self.session.as_ref().map(|session| session.user.id.clone()) else {
            return;
        };
        if !self.voice.commands.as_ref().is_some_and(|commands| {
            commands
                .send(Command::ParticipantVolume {
                    id: id.clone(),
                    kind,
                    percent,
                })
                .is_ok()
        }) {
            return;
        }
        let mut preferences = self.voice.settings.preferences.clone();
        let volumes = match kind {
            VolumeKind::Microphone => &mut preferences.participant_volumes,
            VolumeKind::Screen => &mut preferences.screen_volumes,
        };
        volumes.entry(account)
            .or_default()
            .insert(id, percent);
        self.save_voice_preferences(preferences, cx);
    }

    fn toggle_voice_participant_sound(&mut self, id: String, cx: &mut Context<Self>) {
        let muted = !self.voice.muted_participants.contains(&id);
        if self.voice.phase != Phase::Connected
            || self.is_own_voice_person(&id)
            || !self.voice.commands.as_ref().is_some_and(|commands| {
                commands
                    .send(Command::MuteParticipant {
                        id: id.clone(),
                        muted,
                    })
                    .is_ok()
            })
        {
            return;
        }
        if muted {
            self.voice.muted_participants.insert(id);
        } else {
            self.voice.muted_participants.remove(&id);
        }
        cx.notify();
    }
}

// GPUI Cover draws an oversized quad and clips it to a rectangle. Crop before
// upload so the rounded image quad and the voice tile have the same geometry.
fn decode_stage_banner(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    crop_stage_banner(decode_banner(bytes)?)
}

fn crop_stage_banner(image: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
    let mut frames = Vec::with_capacity(image.frame_count());
    for index in 0..image.frame_count() {
        let size = image.size(index);
        let (width, height) = (size.width.0 as u32, size.height.0 as u32);
        let pixels = image::RgbaImage::from_raw(width, height, image.as_bytes(index)?.to_vec())?;
        let crop_width = width.min((height * 16 / 9).max(1));
        let crop_height = height.min((width * 9 / 16).max(1));
        let crop = image::imageops::crop_imm(
            &pixels,
            (width - crop_width) / 2,
            (height - crop_height) / 2,
            crop_width,
            crop_height,
        )
        .to_image();
        frames.push(image::Frame::from_parts(crop, 0, 0, image.delay(index)));
    }
    Some(Arc::new(RenderImage::new(frames)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_respects_short_windows_and_balances_rows() {
        for (width, height, count) in [(1600., 500., 1), (1024., 700., 3), (810., 450., 4), (400., 600., 2)] {
            let (cols, tile) = fitted_grid(width, height, count);
            let rows = count.div_ceil(cols);
            assert!(tile * cols as f32 + TILE_GAP * (cols - 1) as f32 <= width - 2. * STAGE_PADDING);
            assert!(tile * 9. / 16. * rows as f32 + TILE_GAP * (rows - 1) as f32 <= height - 2. * STAGE_PADDING);
        }
        assert_eq!(fitted_grid(1024., 700., 3).0, 2);
        assert!(fitted_grid(810., 450., 80).1 >= MIN_TILE_WIDTH);
        assert_eq!(fitted_grid(710., 0., 2), stage_grid(710., 2));
    }

    #[test]
    fn two_participants_use_the_available_stage_width() {
        assert_eq!(stage_grid(710., 2), (2, 333.));
        assert_eq!(stage_grid(1600., 2), (2, 778.));
        assert_eq!(stage_grid(1600., 1), (1, 1568.));
        assert_eq!(stage_grid(400., 2), (1, 368.));
    }

    #[test]
    fn screen_stream_counts_as_an_extra_stage_tile() {
        assert_eq!(stage_grid(710., 1 + 1), (2, 333.));
        assert_eq!(stage_grid(400., 1 + 1), (1, 368.));
    }

    #[test]
    fn stage_rows_fit_and_keep_an_equal_tile_size() {
        for width in [96., 320., 524., 710., 1024., 1920., 3840.] {
            for count in 0..=100 {
                let (columns, tile) = stage_grid(width, count);
                assert!(columns >= 1 && columns <= count.max(1));
                assert!(tile > 0.);
                assert!((tile * columns as f32 + TILE_GAP * (columns - 1) as f32
                    - (width - STAGE_PADDING * 2.).max(1.)).abs() < 0.001);
            }
        }
    }

    #[test]
    fn banner_crop_centers_the_image_and_preserves_animation_timing() {
        let pixels = image::RgbaImage::from_fn(48, 18, |x, _| image::Rgba([x as u8, 0, 0, 255]));
        let delay = image::Delay::from_numer_denom_ms(80, 1);
        let image = Arc::new(RenderImage::new(vec![
            image::Frame::from_parts(pixels.clone(), 0, 0, delay),
            image::Frame::from_parts(pixels, 0, 0, delay),
        ]));
        let banner = crop_stage_banner(image).unwrap();
        assert_eq!(banner.frame_count(), 2);
        assert_eq!(banner.delay(1), delay);
        assert_eq!((banner.size(1).width.0, banner.size(1).height.0), (32, 18));
        assert_eq!(banner.as_bytes(1).unwrap()[0], 8);
    }
}
