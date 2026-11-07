//! Intrinsic image measurement keeps content-sized cards responsive in both axes.
use gpui::{
    px, size, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ObjectFit, Pixels, RenderImage, Style, Window,
};
use std::sync::Arc;

pub(super) struct FittedImage {
    pub(super) image: Arc<RenderImage>,
    pub(super) max_width: f32,
    pub(super) max_height: f32,
}
impl IntoElement for FittedImage {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for FittedImage {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, ()) {
        let source = self.image.size(0);
        let source_width = u32::from(source.width) as f32;
        let source_height = u32::from(source.height) as f32;
        let max_width = self.max_width;
        let max_height = self.max_height;
        let mut style = Style::default();
        style.flex_shrink = 0.;
        style.align_self = Some(gpui::AlignSelf::FlexStart);
        let layout = window.request_measured_layout(style, move |known, available, _, _| {
            let available_width = known
                .width
                .or_else(|| match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                })
                .map(f32::from)
                .unwrap_or(max_width);
            let scale = (available_width.max(0.).min(max_width) / source_width)
                .min(max_height / source_height)
                .min(1.);
            size(px(source_width * scale), px(source_height * scale))
        });
        (layout, ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let image_bounds = ObjectFit::Contain.get_bounds(bounds, self.image.size(0));
        let _ = window.paint_image(
            image_bounds,
            gpui::Corners::all(px(0.)),
            self.image.clone(),
            0,
            false,
        );
    }
}
