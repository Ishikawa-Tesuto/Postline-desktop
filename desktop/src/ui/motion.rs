//! Shared one-shot transitions. Keep the linear phase separate from the
//! presentation curve so reversing an in-flight transition never jumps.
use crate::appearance::themes::{MotionKind, ThemeLibrary};
use gpui::{App, EntityId, Window};

pub(crate) fn duration_ms(cx: &App, kind: MotionKind, base_ms: u64) -> u64 {
    cx.global::<ThemeLibrary>().effective_ref().components.motion.duration(kind, base_ms)
}
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) struct Motion {
    start: Instant,
    from: f32,
    to: f32,
    enter: Duration,
    exit: Duration,
    duration: Duration,
    frame_pending: Rc<Cell<bool>>,
}

// Smooth at either endpoint, monotonic, and identical in both directions.
// No overshoot: opacity and popup placement stay within their valid bounds.
pub(crate) fn ease_phase(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Subtle uniform scale, using the same eased phase as the fade.
/// These are motion parameters, not component geometry or theme radii.
pub(crate) fn modal_scale(progress: f32) -> f32 {
    0.96 + 0.04 * progress.clamp(0., 1.)
}

pub(crate) fn popup_scale(progress: f32) -> f32 {
    0.98 + 0.02 * progress.clamp(0., 1.)
}

impl Motion {
    pub(crate) fn themed(cx: &App, kind: MotionKind, animated: bool, enter: u64, exit: u64) -> Self {
        Self::new(animated, duration_ms(cx, kind, enter), duration_ms(cx, kind, exit))
    }

    /// Existing transitions keep their current trajectory; future retargets use the new timings.
    pub(crate) fn set_timings(&mut self, enter: u64, exit: u64) {
        self.enter = Duration::from_millis(enter);
        self.exit = Duration::from_millis(exit);
    }

    pub(crate) fn new(animated: bool, enter_ms: u64, exit_ms: u64) -> Self {
        let enter = Duration::from_millis(enter_ms);
        Self {
            start: Instant::now(),
            from: if animated { 0. } else { 1. },
            to: 1.,
            enter,
            exit: Duration::from_millis(exit_ms),
            duration: if animated { enter } else { Duration::ZERO },
            frame_pending: Rc::new(Cell::new(false)),
        }
    }

    pub(crate) fn progress(&self) -> f32 {
        ease_phase(self.phase_at(Instant::now()))
    }

    pub(crate) fn closing(&self) -> bool {
        self.to == 0.
    }

    pub(crate) fn close(&mut self, animated: bool) -> Option<Duration> {
        self.retarget_at(0., animated, Instant::now())
    }

    pub(crate) fn reopen(&mut self, animated: bool) {
        let _ = self.retarget_at(1., animated, Instant::now());
    }

    fn phase_at(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.duration {
            return self.to;
        }
        let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        self.from + (self.to - self.from) * t
    }

    fn retarget_at(&mut self, target: f32, animated: bool, now: Instant) -> Option<Duration> {
        if self.to == target && animated {
            let remaining = self.duration.saturating_sub(now.saturating_duration_since(self.start));
            return (!remaining.is_zero()).then_some(remaining);
        }
        let current = self.phase_at(now);
        let full = if target == 0. { self.exit } else { self.enter };
        self.start = now;
        self.from = current;
        self.to = target;
        // A half-open popup only needs half its usual exit duration.
        self.duration = if animated {
            full.mul_f32((target - current).abs().clamp(0., 1.))
        } else {
            Duration::ZERO
        };
        (!self.duration.is_zero()).then_some(self.duration)
    }

    pub(crate) fn frame(&self, window: &Window, view: EntityId) -> f32 {
        self.frame_pair(window, view, None)
    }

    /// Some layout transitions affect two independently rendered surfaces.
    /// Notify only those surfaces, never their shared Workspace state.
    pub(crate) fn frame_pair(&self, window: &Window, view: EntityId, other: Option<EntityId>) -> f32 {
        let now = Instant::now();
        if now.saturating_duration_since(self.start) < self.duration
            && !self.frame_pending.replace(true)
        {
            // Multiple renders in one frame must not queue multiple callbacks.
            // A weak flag also prevents an obsolete/dropped popup from waking
            // its old surface after a replacement has been created.
            let pending = Rc::downgrade(&self.frame_pending);
            window.on_next_frame(move |_, cx| {
                if let Some(pending) = pending.upgrade() {
                    pending.set(false);
                    cx.notify(view);
                    if let Some(other) = other {
                        if other != view {
                            cx.notify(other);
                        }
                    }
                }
            });
        }
        ease_phase(self.phase_at(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_motion_and_zero_duration_reach_the_target_immediately() {
        let mut reduced = Motion::new(false, 120, 100);
        assert_eq!(reduced.phase_at(reduced.start), 1.);
        assert_eq!(reduced.close(false), None);
        assert_eq!(reduced.phase_at(reduced.start), 0.);
        reduced.reopen(false);
        assert_eq!(reduced.phase_at(reduced.start), 1.);
        let mut instant = Motion::new(true, 0, 0);
        assert_eq!(instant.phase_at(instant.start), 1.);
        assert_eq!(instant.close(true), None);
        assert_eq!(instant.phase_at(instant.start), 0.);
    }

    #[test]
    fn reversal_preserves_phase_and_uses_only_remaining_distance() {
        let mut motion = Motion::new(true, 200, 100);
        let halfway = motion.start + Duration::from_millis(100);
        let before = ease_phase(motion.phase_at(halfway));
        let exit = motion.retarget_at(0., true, halfway).unwrap();
        assert!((exit.as_secs_f32() - 0.05).abs() < 0.00001);
        assert_eq!(before, ease_phase(motion.phase_at(halfway)));
        let reverse = halfway + Duration::from_millis(25);
        let before = ease_phase(motion.phase_at(reverse));
        let enter = motion.retarget_at(1., true, reverse).unwrap();
        assert!((enter.as_secs_f32() - 0.15).abs() < 0.00001);
        assert_eq!(before, ease_phase(motion.phase_at(reverse)));
        assert_eq!(motion.phase_at(reverse + enter), 1.);
        assert!(!motion.closing());
    }

    #[test]
    fn updating_timings_keeps_active_phase_and_changes_next_transition() {
        let mut motion = Motion::new(true, 200, 100);
        let now = motion.start + Duration::from_millis(100);
        let before = motion.phase_at(now);
        motion.set_timings(400, 200);
        assert_eq!(motion.phase_at(now), before);
        let exit = motion.retarget_at(0., true, now).unwrap();
        assert_eq!(exit, Duration::from_millis(100));
    }

    #[test]
    fn repeated_target_does_not_restart_clock() {
        let mut motion = Motion::new(false, 160, 100);
        let now = motion.start;
        motion.retarget_at(0., true, now).unwrap();
        let later = now + Duration::from_millis(40);
        let remaining = motion.retarget_at(0., true, later).unwrap();
        assert_eq!(motion.start, now);
        assert!((remaining.as_secs_f32() - 0.06).abs() < 0.00001);
        assert_eq!(motion.phase_at(now + motion.duration), 0.);
    }

    #[test]
    fn scale_tracks_the_same_phase_and_finishes_at_identity() {
        assert_eq!(modal_scale(0.), 0.96);
        assert_eq!(popup_scale(0.), 0.98);
        assert_eq!(modal_scale(1.), 1.);
        assert_eq!(popup_scale(1.), 1.);
        for step in 0..=1000 {
            let phase = ease_phase(step as f32 / 1000.);
            assert!(modal_scale(phase) <= popup_scale(phase));
            assert!((0.96..=1.).contains(&modal_scale(phase)));
            assert!((0.98..=1.).contains(&popup_scale(phase)));
        }
    }

    #[test]
    fn curve_is_monotonic_and_bounded() {
        let mut previous = 0.;
        for i in 0..=1000 {
            let value = ease_phase(i as f32 / 1000.);
            assert!(value >= previous && value <= 1.);
            previous = value;
        }
        assert_eq!(previous, 1.);
    }
}
