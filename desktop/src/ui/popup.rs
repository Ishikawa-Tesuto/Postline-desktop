use super::motion::Motion;
use crate::appearance::{
    themes::{parse_hex, MotionKind, ThemeLibrary},
    AppearancePreferences,
};
use gpui::{
    anchored, div, point, prelude::*, px, AnyElement, App, Bounds, Corner, Div, ElementId, Hsla,
    Pixels, Point,
};
use gpui_component::Theme;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Menu,
    Popover,
}
#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub radius: Pixels,
    pub row_height: Pixels,
    pub padding: Pixels,
    pub background: Hsla,
    pub text: Hsla,
    pub highlight: Hsla,
    pub border: Hsla,
    pub enter_ms: u16,
    pub exit_ms: u16,
    pub offset: f32,
    pub shadow: bool,
}
impl Style {
    pub fn button(self, cx: &App) -> gpui_component::button::ButtonCustomVariant {
        gpui_component::button::ButtonCustomVariant::new(cx)
            .foreground(self.text)
            .hover(self.highlight)
            .active(self.highlight)
    }

    pub fn get(kind: Kind, cx: &App) -> Self {
        let theme = Theme::global(cx);
        let document = cx.global::<ThemeLibrary>().effective_ref();
        let spec = match kind {
            Kind::Menu => &document.components.menu,
            Kind::Popover => &document.components.popover,
        };
        let palette = if theme.mode.is_dark() {
            &spec.dark
        } else {
            &spec.light
        };
        let color = |value: &Option<String>, fallback: Hsla| {
            value.as_deref().and_then(parse_hex).unwrap_or(fallback)
        };
        Self {
            radius: spec.radius.map(|v| px(v as f32)).unwrap_or(theme.radius),
            row_height: px(spec.row_height as f32),
            padding: px(spec.padding as f32),
            background: color(&palette.background, theme.colors.popover),
            text: color(&palette.text, theme.colors.popover_foreground),
            highlight: color(&palette.highlight, theme.colors.list_hover),
            border: color(&palette.border, theme.colors.border),
            enter_ms: spec.enter_ms,
            exit_ms: spec.exit_ms,
            offset: spec.offset as f32,
            shadow: document.geometry.shadows,
        }
    }
    pub fn motion(self, cx: &App) -> Motion {
        Motion::themed(
            cx, MotionKind::Popups,
            cx.global::<AppearancePreferences>().options.animate_modals,
            self.enter_ms as u64,
            self.exit_ms as u64,
        )
    }
    pub fn shell(self, id: impl Into<ElementId>) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .relative()
            .occlude()
            .flex()
            .flex_col()
            .bg(self.background)
            .text_color(self.text)
            .border_1()
            .border_color(self.border)
            .rounded(self.radius)
            .when(self.shadow, |body| body.shadow_lg())
    }
    pub fn place(
        self,
        body: impl IntoElement,
        position: Point<Pixels>,
        corner: Corner,
        progress: f32,
    ) -> AnyElement {
        anchored()
            .anchor(corner)
            .position(position - point(px(0.), px(self.offset * (1. - progress))))
            .snap_to_window_with_margin(px(8.))
            .child(body)
            .into_any_element()
    }
}
/// Anchoring to painted trigger bounds makes placement follow panel moves/resizes.
pub(crate) fn above_trigger(bounds: Bounds<Pixels>, right: bool) -> (Point<Pixels>, Corner) {
    if right {
        (
            bounds.top_right() - point(px(0.), px(6.)),
            Corner::BottomRight,
        )
    } else {
        (bounds.origin - point(px(0.), px(6.)), Corner::BottomLeft)
    }
}
