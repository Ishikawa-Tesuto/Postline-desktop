//! Reusable interface primitives; no workspace, message or server dependencies.
pub(crate) mod menu;
pub(crate) mod motion;
pub(crate) mod navigation;
pub(crate) mod popup;

pub(crate) mod controls;

/// GPUI clips child content to a rectangle. Keep a square child's corner
/// inside the parent's circular arc even when the child paints on hover.
pub(crate) fn corner_inset(radius: f32) -> f32 {
    (radius * (1. - std::f32::consts::FRAC_1_SQRT_2)).ceil()
}
