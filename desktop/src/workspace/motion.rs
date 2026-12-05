use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled};

pub(super) use crate::ui::motion::Motion;

pub(super) fn panel_timings(cx: &gpui::App) -> (u64, u64) {
    use crate::{appearance::themes::MotionKind, ui::motion::duration_ms};
    (duration_ms(cx, MotionKind::Panels, 180), duration_ms(cx, MotionKind::Panels, 160))
}

/// Persistent, reversible layout disclosure. Initial mounting is immediate;
/// later state changes animate. No timer is created for a settled disclosure.
#[derive(Default)]
pub(super) struct LayoutReveal {
    motion: Option<Motion>,
    // The dock and the navigation spacer must use exactly the same sample,
    // even if their separate surfaces are built at different times.
    sampled: f32,
}

impl LayoutReveal {
    pub(super) fn sync(&mut self, open: bool, animated: bool, timings: (u64, u64)) {
        let target = if open { 1. } else { 0. };
        let Some(motion) = self.motion.as_mut() else {
            let mut motion = Motion::new(false, timings.0, timings.1);
            if !open {
                let _ = motion.close(false);
            }
            self.motion = Some(motion);
            self.sampled = target;
            return;
        };
        motion.set_timings(timings.0, timings.1);
        if !animated || motion.closing() == open {
            if open {
                motion.reopen(animated);
            } else {
                let _ = motion.close(animated);
            }
        }
        if !animated {
            self.sampled = target;
        }
    }

    pub(super) fn progress(&self, fallback: bool) -> f32 {
        if self.motion.is_some() { self.sampled } else if fallback { 1. } else { 0. }
    }

    pub(super) fn frame(&mut self, window: &gpui::Window, view: gpui::EntityId, other: Option<gpui::EntityId>) -> f32 {
        self.sampled = self.motion.as_ref().map_or(0., |motion| motion.frame_pair(window, view, other));
        self.sampled
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn initial_mount_and_disabled_motion_are_immediate() {
        for open in [false, true] {
            let mut reveal = LayoutReveal::default();
            reveal.sync(open, true, (180, 160));
            assert_eq!(reveal.progress(!open), if open { 1. } else { 0. });
            reveal.sync(!open, false, (180, 160));
            assert_eq!(reveal.progress(open), if open { 0. } else { 1. });
        }
    }
}


pub(super) fn reveal<E>(body: E, id: impl Into<ElementId>, animated: bool, cx: &gpui::App) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if animated {
        body.with_animation(
            id,
            Animation::new(Duration::from_millis(crate::ui::motion::duration_ms(cx, crate::appearance::themes::MotionKind::Tabs, 115))).with_easing(crate::ui::motion::ease_phase),
            |body, progress| body.opacity(0.72 + 0.28 * progress),
        )
        .into_any_element()
    } else {
        body.into_any_element()
    }
}
