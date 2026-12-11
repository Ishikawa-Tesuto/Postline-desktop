//! Grab-style scrolling for the virtualized histories.
use std::{cell::RefCell, rc::Rc, time::{Duration, Instant}};

use gpui::{
    point, px, Bounds, Context, ListState, MouseButton, MouseMoveEvent, Pixels, WeakEntity, Window,
};

use super::{history::HistoryView, Workspace};

#[derive(Default)]
pub(super) struct DragScroll {
    previous: Option<(Pixels, Instant)>,
    velocity: f32,
    epoch: u64,
    wheel_remaining: f32,
    button: Option<MouseButton>,
    moved: bool,
}

#[derive(Clone, Default)]
pub(super) struct DragZones(Rc<RefCell<DragTargets>>);

#[derive(Default)]
struct DragTargets {
    controls: Vec<Bounds<Pixels>>,
    text: Vec<(Bounds<Pixels>, gpui::TextLayout)>,
}

impl DragZones {
    pub(super) fn protect<E: gpui::ParentElement>(&self, element: E) -> E {
        use gpui::prelude::*;
        let zones = self.clone();
        element.child(gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| {
            zones.0.borrow_mut().controls.push(bounds.intersect(&window.content_mask().bounds));
        }).absolute().inset_0())
    }

    pub(super) fn protect_text(&self, element: gpui::Div, layout: gpui::TextLayout) -> gpui::Div {
        use gpui::prelude::*;
        let zones = self.clone();
        element.child(gpui::canvas(|_, _, _| {}, move |bounds, _, window, _| {
            zones.0.borrow_mut().text.push((bounds.intersect(&window.content_mask().bounds), layout));
        }).absolute().inset_0())
    }
}

impl DragScroll {
    pub(super) fn cancel(&mut self) {
        self.previous = None;
        self.velocity = 0.;
        self.wheel_remaining = 0.;
        self.button = None;
        self.moved = false;
        self.epoch = self.epoch.wrapping_add(1);
    }
}

fn move_list(list: &ListState, distance: f32) -> bool {
    let max = f32::from(list.max_offset_for_scrollbar().height);
    let current = (-f32::from(list.scroll_px_offset_for_scrollbar().y)).clamp(0., max);
    let next = (current + distance).clamp(0., max);
    if (current - next).abs() < 0.01 {
        return false;
    }
    list.set_offset_from_scrollbar(point(px(0.), px(-next)));
    true
}

impl Workspace {
    pub(super) fn history_wheel_mask(&self, view: HistoryView, zones: DragZones, cx: &Context<Self>) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        let workspace = cx.weak_entity();
        gpui::canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let hitbox = hitbox.id;
                let protected = std::mem::take(&mut *zones.0.borrow_mut());
                let mouse_workspace = workspace.clone();
                window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture && hitbox.is_hovered(window) {
                        let _ = mouse_workspace.update(cx, |workspace, cx| {
                            let scroll = &mut workspace.history_mut(view).drag_scroll;
                            if scroll.wheel_remaining != 0. { scroll.cancel(); }
                            if event.button == MouseButton::Left
                                && event.position.x < bounds.right() - px(16.)
                                && !protected.controls.iter().any(|rect| rect.contains(&event.position))
                                && !protected.text.iter().any(|(rect, layout)|
                                    rect.contains(&event.position) && layout.index_for_position(event.position).is_ok())
                            {
                                if workspace.history_mut(view).selection.take().is_some() {
                                    cx.notify();
                                }
                                workspace.start_history_drag(view, event.position.y, MouseButton::Left);
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let delta = event.delta.pixel_delta(px(28.));
                    let dy = f32::from(delta.y);
                    let handled = workspace.update(cx, |workspace, cx| {
                        if event.delta.precise() {
                            workspace.history_mut(view).drag_scroll.cancel();
                            return false;
                        }
                        if dy == 0. || dy.abs() < f32::from(delta.x).abs()
                            || workspace.media_player.is_some() || workspace.modal.is_some()
                            || workspace.image_viewer.is_some() || workspace.context_menu.is_some()
                            || workspace.inbox.visible()
                        {
                            return false;
                        }
                        let history = workspace.history_mut(view);
                        if history.list.max_offset_for_scrollbar().height <= px(0.) {
                            return false;
                        }
                        let scroll = &mut history.drag_scroll;
                        let amount = (-dy).clamp(-160., 160.);
                        let start = scroll.wheel_remaining == 0.;
                        if start {
                            scroll.cancel();
                        } else if scroll.wheel_remaining.signum() != amount.signum() {
                            scroll.wheel_remaining = 0.;
                        }
                        scroll.wheel_remaining = (scroll.wheel_remaining + amount).clamp(-320., 320.);
                        history.finding_unread = false;
                        if start {
                            Self::animate_history_wheel(cx.weak_entity(), view, history.viewport_revision,
                                scroll.epoch, Instant::now(), window);
                        }
                        true
                    }).unwrap_or(false);
                    if handled { cx.stop_propagation(); }
                });
            },
        ).absolute().inset_0()
    }

    fn animate_history_wheel(workspace: WeakEntity<Self>, view: HistoryView, revision: u64,
        epoch: u64, previous: Instant, window: &Window) {
        window.on_next_frame(move |window, cx| {
            let now = Instant::now();
            let continuing = workspace.update(cx, |workspace, _| {
                let blocked = workspace.modal.is_some() || workspace.image_viewer.is_some()
                    || workspace.context_menu.is_some() || workspace.inbox.visible();
                let history = workspace.history_mut(view);
                let scroll = &mut history.drag_scroll;
                if history.viewport_revision != revision || scroll.epoch != epoch {
                    return false;
                }
                if blocked {
                    scroll.cancel();
                    return false;
                }
                let remaining = scroll.wheel_remaining;
                let elapsed = now.duration_since(previous).as_secs_f32().clamp(0.001, 0.05);
                let distance = if remaining.abs() <= 1. { remaining } else {
                    remaining * (1. - (-26. * elapsed).exp())
                };
                if !move_list(&history.list, distance) {
                    scroll.wheel_remaining = 0.;
                    return false;
                }
                window.refresh();
                scroll.wheel_remaining -= distance;
                scroll.wheel_remaining != 0.
            }).unwrap_or(false);
            if continuing {
                Self::animate_history_wheel(workspace, view, revision, epoch, now, window);
            }
        });
    }

    pub(super) fn start_history_drag(&mut self, view: HistoryView, y: Pixels, button: MouseButton) {
        if self.modal.is_some()
            || self.image_viewer.is_some()
            || self.context_menu.is_some()
            || self.inbox.visible()
        {
            return;
        }
        let history = self.history_mut(view);
        history.drag_scroll.cancel();
        history.drag_scroll.button = Some(button);
        history.drag_scroll.previous = Some((y, Instant::now()));
    }

    pub(super) fn move_history_drag(
        &mut self,
        view: HistoryView,
        event: &MouseMoveEvent,
        window: &mut Window,
    ) -> bool {
        let history = self.history_mut(view);
        let Some((y, last_event)) = history.drag_scroll.previous else {
            return false;
        };
        if event.pressed_button != history.drag_scroll.button {
            history.drag_scroll.cancel();
            return false;
        }
        let now = Instant::now();
        let distance = f32::from(y - event.position.y);
        if !history.drag_scroll.moved && distance.abs() < 4. {
            return false;
        }
        let seconds = now.duration_since(last_event).as_secs_f32().max(0.006);
        history.drag_scroll.previous = Some((event.position.y, now));
        let moved = move_list(&history.list, distance);
        history.drag_scroll.moved |= moved;
        if moved {
            history.finding_unread = false;
        }
        history.drag_scroll.velocity = if moved {
            0.35 * history.drag_scroll.velocity + 0.65 * (distance / seconds).clamp(-3500., 3500.)
        } else {
            0.
        };
        if moved {
            window.refresh();
        }
        true
    }

    pub(super) fn finish_history_drag(
        &mut self,
        view: HistoryView,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        let history = self.history_mut(view);
        let Some((_, last_event)) = history.drag_scroll.previous.take() else {
            return false;
        };
        history.drag_scroll.button = None;
        let moved = history.drag_scroll.moved;
        if last_event.elapsed() < Duration::from_millis(90)
            && history.drag_scroll.velocity.abs() > 30.
        {
            Self::animate_history_drag(
                cx.weak_entity(),
                view,
                history.viewport_revision,
                history.drag_scroll.epoch,
                Instant::now(),
                window,
            );
        }
        moved
    }

    fn animate_history_drag(
        workspace: WeakEntity<Self>,
        view: HistoryView,
        revision: u64,
        epoch: u64,
        last_frame: Instant,
        window: &Window,
    ) {
        window.on_next_frame(move |window, cx| {
            let now = Instant::now();
            let continuing = workspace
                .update(cx, |workspace, _| {
                    if workspace.modal.is_some()
                        || workspace.image_viewer.is_some()
                        || workspace.context_menu.is_some()
                        || workspace.inbox.visible()
                    {
                        return false;
                    }
                    let history = workspace.history_mut(view);
                    if history.viewport_revision != revision || history.drag_scroll.epoch != epoch {
                        return false;
                    }
                    let seconds = now.duration_since(last_frame).as_secs_f32().min(0.05);
                    history.drag_scroll.velocity *= (-8. * seconds).exp();
                    let speed = history.drag_scroll.velocity;
                    if speed.abs() <= 24. {
                        return false;
                    }
                    let moved = move_list(&history.list, speed * seconds);
                    if moved {
                        window.refresh();
                    }
                    moved
                })
                .unwrap_or(false);
            if continuing {
                Self::animate_history_drag(workspace, view, revision, epoch, now, window);
            }
        });
    }
}
