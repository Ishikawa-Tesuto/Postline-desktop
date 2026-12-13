use super::motion::Motion;
use crate::appearance::{
    themes::{parse_hex, Document, MotionKind, PreviewStyle, ThemeLibrary},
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
        Self::resolve(kind, document, theme.mode.is_dark(), theme.radius,
            [theme.colors.popover, theme.colors.popover_foreground, theme.colors.list_hover, theme.colors.border])
    }
    pub fn for_preview(kind: Kind, preview: &PreviewStyle) -> Self {
        Self::resolve(kind, &preview.document, preview.dark, preview.radius(),
            [preview.color("panel"), preview.color("text"), preview.color("highlight"), preview.color("border")])
    }
    fn resolve(kind: Kind, document: &Document, dark: bool, radius: Pixels, fallback: [Hsla; 4]) -> Self {
        let spec = match kind {
            Kind::Menu => &document.components.menu,
            Kind::Popover => &document.components.popover,
        };
        let palette = if dark { &spec.dark } else { &spec.light };
        let color = |value: &Option<String>, fallback: Hsla| value.as_deref().and_then(parse_hex).unwrap_or(fallback);
        let radius = spec.radius.map(|v| px(v as f32)).unwrap_or(radius);
        Self {
            radius,
            row_height: px(spec.row_height as f32),
            padding: px(spec.padding as f32).max(px(super::corner_inset(f32::from(radius)))),
            background: color(&palette.background, fallback[0]),
            text: color(&palette.text, fallback[1]),
            highlight: color(&palette.highlight, fallback[2]),
            border: color(&palette.border, fallback[3]),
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
/// Tooltips use the popover palette but remain passive, so they never
/// intercept the pointer or take focus from the control below them.
pub(crate) fn tooltip(label: impl Into<gpui::SharedString>, window: &mut gpui::Window, cx: &mut App) -> gpui::AnyView {
    let label = label.into();
    let max_width = (window.viewport_size().width - px(24.)).clamp(px(1.), px(420.));
    cx.new(|_| Tooltip { label, max_width }).into()
}

struct Tooltip {
    label: gpui::SharedString,
    max_width: Pixels,
}

impl gpui::Render for Tooltip {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let style = Style::get(Kind::Popover, cx);
        let theme = Theme::global(cx);
        let design = cx.global::<ThemeLibrary>().effective_ref().geometry.design;
        let padding = style.padding.clamp(px(4.), px(12.));
        let radius = style.radius.min(px(14.));
        div().child(
            div()
                .m_3()
                .max_w(self.max_width)
                .font_family(theme.font_family.clone())
                .text_sm()
                .whitespace_normal()
                .text_color(style.text)
                .bg(design.glossy_fill(style.background, 0.22))
                .border_1()
                .border_color(style.border)
                .rounded(radius)
                .px(padding.max(radius * 0.75))
                .py(padding * 0.5)
                .when(style.shadow, |tip| tip.shadow_md())
                .child(self.label.clone()),
        )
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
