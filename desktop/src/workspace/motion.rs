use std::time::{Duration, Instant};

use gpui::{Animation, AnimationExt, AnyElement, ElementId, EntityId, IntoElement, Styled, Window};

pub(super) struct Motion {
    start: Instant,
    from: f32,
    to: f32,
    enter: Duration,
    exit: Duration,
    animated: bool,
}

impl Motion {
    pub(super) fn new(animated: bool, enter_ms: u64, exit_ms: u64) -> Self {
        Self {
            start: Instant::now(),
            from: if animated { 0.0 } else { 1.0 },
            to: 1.0,
            enter: Duration::from_millis(enter_ms),
            exit: Duration::from_millis(exit_ms),
            animated,
        }
    }

    pub(super) fn closing(&self) -> bool {
        self.to == 0.0
    }

    pub(super) fn close(&mut self, animated: bool) -> Option<Duration> {
        let current = self.value();
        self.start = Instant::now();
        self.from = current;
        self.to = 0.0;
        self.animated = animated;
        (self.animated && current > 0.0).then_some(self.exit)
    }

    fn duration(&self) -> Duration {
        if self.closing() {
            self.exit
        } else {
            self.enter
        }
    }

    fn value(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() / self.duration().as_secs_f32()).min(1.0);
        let eased = if self.closing() {
            t * t
        } else {
            1.0 - (1.0 - t).powi(3)
        };
        self.from + (self.to - self.from) * eased
    }

    pub(super) fn frame(&self, window: &Window, view: EntityId) -> f32 {
        if self.animated && self.start.elapsed() < self.duration() {
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        self.value()
    }
}

pub(super) fn reveal<E>(body: E, id: impl Into<ElementId>, animated: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if animated {
        body.with_animation(
            id,
            Animation::new(Duration::from_millis(115)),
            |body, progress| body.opacity(0.72 + 0.28 * progress),
        )
        .into_any_element()
    } else {
        body.into_any_element()
    }
}
