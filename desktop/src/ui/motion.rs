use gpui::{EntityId, Window};
use std::time::{Duration, Instant};

pub(crate) struct Motion {
    start: Instant,
    from: f32,
    to: f32,
    enter: Duration,
    exit: Duration,
    animated: bool,
}

impl Motion {
    pub(crate) fn new(animated: bool, enter_ms: u64, exit_ms: u64) -> Self {
        Self {
            start: Instant::now(),
            from: if animated { 0.0 } else { 1.0 },
            to: 1.0,
            enter: Duration::from_millis(enter_ms),
            exit: Duration::from_millis(exit_ms),
            animated,
        }
    }

    pub(crate) fn closing(&self) -> bool {
        self.to == 0.0
    }

    pub(crate) fn close(&mut self, animated: bool) -> Option<Duration> {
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
        if !self.animated || self.duration().is_zero() {
            return self.to;
        }
        let t = (self.start.elapsed().as_secs_f32() / self.duration().as_secs_f32()).min(1.0);
        let eased = if self.closing() {
            t * t
        } else {
            1.0 - (1.0 - t).powi(3)
        };
        self.from + (self.to - self.from) * eased
    }

    pub(crate) fn frame(&self, window: &Window, view: EntityId) -> f32 {
        if self.animated && self.start.elapsed() < self.duration() {
            window.on_next_frame(move |_, cx| cx.notify(view));
        }
        self.value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reduced_motion_and_zero_duration_reach_the_target_immediately() {
        let mut reduced = Motion::new(false, 120, 100);
        assert_eq!(reduced.value(), 1.);
        assert_eq!(reduced.close(false), None);
        assert_eq!(reduced.value(), 0.);
        let mut instant = Motion::new(true, 0, 0);
        assert_eq!(instant.value(), 1.);
        instant.close(true);
        assert_eq!(instant.value(), 0.);
    }
}
