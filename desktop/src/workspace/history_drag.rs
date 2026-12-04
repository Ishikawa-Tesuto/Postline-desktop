//! Grab-style scrolling for the virtualized histories. Middle drag leaves
//! primary-button text selection, link activation and media controls intact.
use std::time::{Duration, Instant};

use gpui::{
    point, px, Context, ListState, MouseButton, MouseMoveEvent, Pixels, WeakEntity, Window,
};

use super::{history::HistoryView, Workspace};

#[derive(Default)]
pub(super) struct DragScroll {
    previous: Option<(Pixels, Instant)>,
    velocity: f32,
    epoch: u64,
}

impl DragScroll {
    pub(super) fn cancel(&mut self) {
        self.previous = None;
        self.velocity = 0.;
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
    pub(super) fn start_history_drag(&mut self, view: HistoryView, y: Pixels) {
        if self.modal.is_some()
            || self.image_viewer.is_some()
            || self.context_menu.is_some()
            || self.inbox.visible()
        {
            return;
        }
        let history = self.history_mut(view);
        history.drag_scroll.cancel();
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
        if event.pressed_button != Some(MouseButton::Middle) {
            history.drag_scroll.cancel();
            return false;
        }
        let now = Instant::now();
        let distance = f32::from(y - event.position.y);
        let seconds = now.duration_since(last_event).as_secs_f32().max(0.006);
        history.drag_scroll.previous = Some((event.position.y, now));
        let moved = move_list(&history.list, distance);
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
        true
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
