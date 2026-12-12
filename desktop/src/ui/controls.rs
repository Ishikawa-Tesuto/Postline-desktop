//! Shared control styling. Native GPUI-component buttons keep their focus,
//! keyboard activation and disabled-event handling; content colors are explicit
//! so library hover defaults cannot leak into labels and icons.
use crate::{
    appearance::themes::{parse_hex, MotionKind, PreviewStyle, ThemeLibrary},
    locale::tr,
};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, Entity, Hsla, Interactivity,
    RenderOnce, SharedString, StyleRefinement, Window,
};
use gpui_component::{
    button::{Button as NativeButton, ButtonCustomVariant, ButtonVariant, ButtonVariants},
    input::{Input, InputState},
    Disableable, Selectable, StyledExt, Theme,
};

/// Shared microinteraction timing. Use the existing interface animation
/// preference so reduced motion disables these effects as well as popups.
pub(crate) fn microinteraction_ms(cx: &App) -> u16 {
    control_transition_ms(cx, MotionKind::Controls, 90)
}

fn control_transition_ms(cx: &App, kind: MotionKind, base: u64) -> u16 {
    if cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals {
        super::motion::duration_ms(cx, kind, base) as u16
    } else {
        0
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum State {
    #[default]
    Normal,
    Hover,
    Pressed,
    Focus,
    Disabled,
    Error,
}
#[derive(Clone, Copy)]
pub(crate) struct Geometry {
    pub height: gpui::Pixels,
    pub row_height: gpui::Pixels,
    pub padding: gpui::Pixels,
    pub radius: gpui::Pixels,
}
impl Geometry {
    pub fn get(cx: &App) -> Self {
        Self::for_document(cx.global::<ThemeLibrary>().effective_ref(), Theme::global(cx).radius)
    }
    fn for_document(doc: &crate::appearance::themes::Document, radius: gpui::Pixels) -> Self {
        let spec = &doc.components.controls;
        Self {
            height: px(spec.height as f32),
            row_height: px(spec.row_height as f32),
            padding: px(spec.padding as f32),
            radius: spec
                .radius
                .map(|v| px(v as f32))
                .unwrap_or(radius),
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Button {
    inner: NativeButton,
    variant: ButtonVariant,
    children: Vec<AnyElement>,
    state: State,
    disabled: bool,
    selected: bool,
    row: bool,
    icon_only: bool,
    focus_ring: bool,
    appearance: Option<PreviewStyle>,
}
impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            inner: NativeButton::new(id),
            variant: ButtonVariant::Secondary,
            children: vec![],
            state: State::Normal,
            disabled: false,
            selected: false,
            row: false,
            icon_only: false,
            focus_ring: true,
            appearance: None,
        }
    }
    pub fn row(mut self) -> Self {
        self.row = true;
        self
    }
    pub fn icon_only(mut self) -> Self {
        self.icon_only = true;
        self
    }
    /// The enclosing row paints hover and press across all of its hit targets.
    pub fn grouped(self) -> Self {
        self.text()
    }

    pub fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring = enabled;
        self
    }
    pub fn preview_style(mut self, appearance: &PreviewStyle) -> Self {
        self.appearance = Some(appearance.clone());
        self
    }
    pub fn preview(mut self, state: State) -> Self {
        self.state = state;
        self
    }
    pub fn label(self, label: impl Into<SharedString>) -> Self {
        self.child(label.into())
    }
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.inner = self.inner.tab_stop(tab_stop);
        self
    }
    pub fn tooltip(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.tooltip(label);
        self
    }
    pub fn compact(mut self) -> Self {
        self.inner = self.inner.compact();
        self
    }
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self.inner.on_click(handler);
        self
    }
}
impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}
impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}
impl ParentElement for Button {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(children);
    }
}
impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}
impl Selectable for Button {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
    fn is_selected(&self) -> bool {
        self.selected
    }
}
impl ButtonVariants for Button {
    fn with_variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }
}
impl RenderOnce for Button {
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let appearance = self.appearance.as_ref();
        let document = appearance.map_or_else(|| cx.global::<ThemeLibrary>().effective_ref(), |p| p.document.as_ref());
        let geometry = Geometry::for_document(document, appearance.map_or(theme.radius, PreviewStyle::radius));
        let spec = &document.components.controls;
        let palette = if appearance.map_or(theme.mode.is_dark(), |p| p.dark) { &spec.dark } else { &spec.light };
        let base = |key: &str, fallback| appearance.map_or(fallback, |p| p.color(key));
        let color = |value: &Option<String>, fallback: Hsla| {
            value.as_deref().and_then(parse_hex).unwrap_or(fallback)
        };
        let (background, foreground, hover, pressed) = match self.variant {
            ButtonVariant::Primary => (
                base("primary", colors.primary),
                base("primaryText", colors.primary_foreground),
                base("accent", colors.primary_hover),
                base("accent", colors.primary_active),
            ),
            ButtonVariant::Danger => (
                base("danger", colors.danger),
                base("primaryText", colors.danger_foreground),
                base("danger", colors.danger_hover),
                base("danger", colors.danger_active),
            ),
            ButtonVariant::Link => (
                gpui::transparent_black(),
                base("accent", colors.link),
                gpui::transparent_black(),
                gpui::transparent_black(),
            ),
            ButtonVariant::Text => (
                gpui::transparent_black(),
                color(&palette.text, base("text", colors.foreground)),
                gpui::transparent_black(),
                gpui::transparent_black(),
            ),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                color(&palette.text, base("text", colors.foreground)),
                color(&palette.highlight, base("highlight", colors.list_hover)),
                color(&palette.pressed, base("highlight", colors.list_active)),
            ),
            _ => (
                color(&palette.background, base("panel", colors.secondary)),
                color(&palette.text, base("text", colors.secondary_foreground)),
                color(&palette.highlight, base("highlight", colors.secondary_hover)),
                color(&palette.pressed, base("highlight", colors.secondary_active)),
            ),
        };
        let disabled = self.disabled || self.state == State::Disabled;
        let explicit = self
            .inner
            .text_style()
            .as_ref()
            .and_then(|style| style.color);
        let foreground = if disabled {
            color(&palette.disabled_text, base("muted", colors.muted_foreground))
        } else {
            explicit.unwrap_or(foreground)
        };
        let bg = if disabled {
            color(&palette.disabled_background, base("panel", colors.secondary))
        } else {
            match self.state {
                State::Hover => hover,
                State::Pressed => pressed,
                _ => background,
            }
        };
        let border = match self.state {
            _ if matches!(self.variant, ButtonVariant::Text) => gpui::transparent_black(),
            State::Focus => base("accent", colors.ring),
            State::Error => base("danger", colors.danger),
            _ => color(
                &palette.border,
                if matches!(
                    self.variant,
                    ButtonVariant::Ghost | ButtonVariant::Link | ButtonVariant::Text
                ) {
                    gpui::transparent_black()
                } else {
                    base("border", colors.border)
                },
            ),
        };
        let variant = match self.variant {
            ButtonVariant::Custom(custom) => custom,
            _ => ButtonCustomVariant::new(cx)
                .color(bg)
                .foreground(foreground)
                .hover(if self.state == State::Pressed {
                    pressed
                } else {
                    hover
                })
                .active(pressed)
                .border(border),
        };
        let focus_color = base("accent", colors.ring);
        let preview_font = appearance.map(PreviewStyle::font);
        let native_link = appearance.is_none() && matches!(self.variant, ButtonVariant::Link);
        let preview_duration = appearance.map(|p| {
            if cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals {
                p.duration(MotionKind::Controls, 90) as u16
            } else { 0 }
        });
        use crate::appearance::themes::ConversationDesign;
        let glass = document.geometry.design == ConversationDesign::Glass && !disabled
            && matches!(self.variant, ButtonVariant::Primary | ButtonVariant::Danger)
            && !self.row;
        let caller_style = self.inner.style().clone();
        self.inner = self
            .inner
            .h(geometry.height)
            .px(geometry.padding)
            .rounded(geometry.radius)
            .when(glass, |button| button.rounded_full().shadow_sm()
                .bg(document.geometry.design.glossy_fill(bg, 0.38)))
            .when_some(preview_font, |button, font| button.text_size(font))
            .when(self.row, |button| {
                button
                    .h_auto()
                    .min_h(geometry.row_height)
                    .w_full()
                    .justify_start()
                    .py_1()
                    .flex_col()
                    .map(|mut button| {
                        button.style().align_items = Some(gpui::AlignItems::Stretch);
                        button
                    })
            })
            .when(self.icon_only, |button| button.size(geometry.height).p_0())
            .refine_style(&caller_style);
        // The wrapper is also used by the workbench. Forced states are passive
        // visuals of the exact same color resolver as real hover/active states.
        let duration = if disabled || self.state != State::Normal {
            0
        } else {
            preview_duration.unwrap_or_else(|| microinteraction_ms(cx))
        };
        self.inner
            .background_transition(duration)
            .custom(variant)
            .when(native_link, |button| {
                button.link()
            })
            .selected(self.selected)
            .disabled(disabled)
            .when(self.focus_ring, |button| {
                button.focus(move |style| style.border_1().border_color(focus_color))
            })
            .when(disabled, |button| button.bg(bg).opacity(0.55))
            .when(
                self.state == State::Focus || self.state == State::Error,
                |button| button.border_1().border_color(border),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(foreground)
                    .when_some(preview_font, |label, font| label.text_size(font))
                    .when(self.row, |label| label.w_full().flex_1())
                    .children(self.children),
            )
    }
}

/// One focusable target covers both label and switch; long labels can wrap.
pub(crate) fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    cx: &App,
) -> Button {
    toggle_with_style(id, label, checked, cx, None)
}
pub(crate) fn toggle_with_style(
    id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool, cx: &App,
    appearance: Option<&PreviewStyle>,
) -> Button {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let geometry = appearance.map_or_else(|| Geometry::get(cx), |p| Geometry::for_document(&p.document, p.radius()));
    let base = |key, fallback| appearance.map_or(fallback, |p| p.color(key));
    let timing = |base| appearance.map_or_else(|| control_transition_ms(cx, MotionKind::Switches, base), |p| {
        if cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals { p.duration(MotionKind::Switches, base) as u16 } else { 0 }
    });
    Button::new(id).ghost().row().when_some(appearance, |button, p| button.preview_style(p)).child(
        div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().min_w(px(0.)).text_sm()
                .when_some(appearance, |label, p| label.text_size(p.font() * 0.875)).child(label.into()))
            .child(
                div()
                    .id("toggle-track")
                    .background_transition(timing(90))
                    .w(px(36.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .p(px(2.))
                    .rounded(geometry.radius)
                    .bg(if checked {
                        base("primary", colors.primary)
                    } else {
                        base("muted", colors.switch)
                    })
                    .child(SwitchThumb {
                        checked,
                        duration_ms: u64::from(timing(120)),
                        radius: geometry.radius,
                        color: base("primaryText", colors.switch_thumb),
                    }),
            ),
    )
}

/// The thumb occupies a fixed 32x16 layout slot. Only its painted quad
/// moves, leaving the parent button's hitbox and text layout untouched.
struct SwitchThumb {
    checked: bool,
    duration_ms: u64,
    radius: gpui::Pixels,
    color: Hsla,
}

impl IntoElement for SwitchThumb {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for SwitchThumb {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("toggle-thumb".into())
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = gpui::Style::default();
        style.size = gpui::size(px(32.).into(), px(16.).into());
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        let phase = if let Some(id) = id {
            window.with_element_state(id, |previous: Option<super::motion::Motion>, window| {
                let mut motion = previous.unwrap_or_else(|| {
                    let mut motion = super::motion::Motion::new(false, self.duration_ms, self.duration_ms);
                    if !self.checked {
                        let _ = motion.close(false);
                    }
                    motion
                });
                motion.set_timings(self.duration_ms, self.duration_ms);
                if self.checked {
                    motion.reopen(self.duration_ms != 0);
                } else {
                    let _ = motion.close(self.duration_ms != 0);
                }
                (motion.frame(window, window.current_view()), motion)
            })
        } else if self.checked {
            1.
        } else {
            0.
        };
        let side = bounds.size.width.min(bounds.size.height).max(px(0.));
        let travel = (bounds.size.width - side).max(px(0.));
        let origin = bounds.origin + gpui::point(travel * phase, (bounds.size.height - side) * 0.5);
        let thumb = gpui::Bounds::new(origin, gpui::size(side, side));
        window.paint_quad(gpui::fill(thumb, self.color).corner_radii(self.radius.min(side * 0.5)));
    }
}

#[derive(IntoElement)]
pub(crate) struct Field {
    input: Entity<InputState>,
    label: Option<SharedString>,
    hint: Option<SharedString>,
    error: Option<SharedString>,
    disabled: bool,
    preview: State,
    multiline: bool,
    appearance: Option<PreviewStyle>,
}
impl Field {
    pub fn new(input: &Entity<InputState>) -> Self {
        Self {
            input: input.clone(),
            label: None,
            hint: None,
            error: None,
            disabled: false,
            preview: State::Normal,
            multiline: false,
            appearance: None,
        }
    }
    pub fn preview_style(mut self, appearance: &PreviewStyle) -> Self {
        self.appearance = Some(appearance.clone());
        self
    }
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn error(mut self, error: impl Into<SharedString>) -> Self {
        self.error = Some(error.into());
        self
    }
    pub fn preview(mut self, state: State) -> Self {
        self.preview = state;
        self
    }
}
impl Disableable for Field {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}
impl RenderOnce for Field {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let appearance = self.appearance.as_ref();
        let geometry = appearance.map_or_else(|| Geometry::get(cx), |p| Geometry::for_document(&p.document, p.radius()));
        let base = |key, fallback| appearance.map_or(fallback, |p| p.color(key));
        let danger = base("danger", colors.danger);
        let ring = base("accent", colors.ring);
        let muted = base("muted", colors.muted_foreground);
        let invalid = self.error.is_some() || self.preview == State::Error;
        div()
            .w_full()
            .min_w(px(0.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(appearance, |field, p| field.text_color(p.color("text")).text_size(p.font()))
            .children(self.label.map(|label| div().w_full().min_w(px(0.)).flex_shrink_0().text_sm().when_some(appearance, |node, p| node.text_size(p.font() * 0.875)).child(label)))
            .child(
                Input::new(&self.input)
                    .w_full()
                    .disabled(self.disabled || self.preview == State::Disabled)
                    .when(!self.multiline, |input| input.h(geometry.height))
                    .rounded(geometry.radius)
                    .when_some(appearance, |input, p| input.bg(p.color("background")).text_color(p.color("text")).text_size(p.font()).border_color(p.color("border")))
                    .when(invalid, |input| input.border_color(danger))
                    .when(self.preview == State::Focus && !invalid, |input| {
                        input.border_color(ring)
                    }),
            )
            .children(
                self.error
                    .or_else(|| invalid.then(|| tr("controls.check_this_value").into()))
                    .or(self.hint)
                    .map(|message| {
                        div().w_full().min_w(px(0.)).flex_shrink_0()
                            .text_xs()
                            .when_some(appearance, |node, p| node.text_size(p.font() * 0.75))
                            .text_color(if invalid {
                                danger
                            } else {
                                muted
                            })
                            .child(message)
                    }),
            )
    }
}
