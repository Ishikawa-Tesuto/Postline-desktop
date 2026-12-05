//! Paint inside the embed's reserved slot and preserve the original aspect.
use gpui::{canvas, App, Bounds, Canvas, Corners, DevicePixels, ObjectFit, Pixels, Size, Styled};
use std::sync::Arc;

use super::super::media_transition::{positive, Tracker};

fn fitted_bounds(slot: Bounds<Pixels>, image: Size<DevicePixels>) -> Bounds<Pixels> {
    let fitted = ObjectFit::ScaleDown.get_bounds(slot, image);
    Bounds::new(slot.origin, fitted.size)
}

pub(super) fn fitted(
    image: Arc<gpui::RenderImage>,
    anchor: Option<Tracker>,
    hidden: bool,
    cx: &App,
) -> Canvas<()> {
    let image_size = image.size(0);
    let radius = crate::appearance::themes::media_radius(cx);
    canvas(
        move |bounds, window, _| {
            if let Some(anchor) = anchor {
                if positive(bounds) {
                    anchor.record(fitted_bounds(bounds, image_size), window);
                }
            }
        },
        move |bounds, _, window, _| {
            if !hidden && positive(bounds) {
                let bounds = fitted_bounds(bounds, image_size);
                let corners = Corners::all(radius).clamp_radii_for_quad_size(bounds.size);
                let _ = window.paint_image(bounds, corners, image, 0, false);
            }
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn embedded_pixels_keep_their_aspect_and_top_left_alignment() {
        let slot = Bounds::new(point(px(10.), px(20.)), size(px(440.), px(320.)));
        let portrait = fitted_bounds(slot, size(DevicePixels(900), DevicePixels(1600)));
        assert_eq!(portrait.origin, slot.origin);
        assert_eq!(portrait.size, size(px(180.), px(320.)));
        let small = fitted_bounds(slot, size(DevicePixels(40), DevicePixels(20)));
        assert_eq!(small.size, size(px(40.), px(20.)));
    }
}
