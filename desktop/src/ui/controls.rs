//! Shared control styling. Native GPUI-component buttons keep their focus,
//! keyboard activation and disabled-event handling; content colors are explicit
//! so library hover defaults cannot leak into labels and icons.
use crate::{
    appearance::themes::{parse_hex, MotionKind, ThemeLibrary},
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
        let doc = cx.global::<ThemeLibrary>().effective_ref();
        let spec = &doc.components.controls;
        Self {
            height: px(spec.height as f32),
            row_height: px(spec.row_height as f32),
            padding: px(spec.padding as f32),
            radius: spec
                .radius
                .map(|v| px(v as f32))
                .unwrap_or(Theme::global(cx).radius),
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
        let geometry = Geometry::get(cx);
        let spec = &cx
            .global::<ThemeLibrary>()
            .effective_ref()
            .components
            .controls;
        let palette = if theme.mode.is_dark() {
            &spec.dark
        } else {
            &spec.light
        };
        let color = |value: &Option<String>, fallback: Hsla| {
            value.as_deref().and_then(parse_hex).unwrap_or(fallback)
        };
        let (background, foreground, hover, pressed) = match self.variant {
            ButtonVariant::Primary => (
                colors.primary,
                colors.primary_foreground,
                colors.primary_hover,
                colors.primary_active,
            ),
            ButtonVariant::Danger => (
                colors.danger,
                colors.danger_foreground,
                colors.danger_hover,
                colors.danger_active,
            ),
            ButtonVariant::Link => (
                gpui::transparent_black(),
                colors.link,
                gpui::transparent_black(),
                gpui::transparent_black(),
            ),
            ButtonVariant::Ghost | ButtonVariant::Text => (
                gpui::transparent_black(),
                color(&palette.text, colors.foreground),
                color(&palette.highlight, colors.list_hover),
                color(&palette.pressed, colors.list_active),
            ),
            _ => (
                color(&palette.background, colors.secondary),
                color(&palette.text, colors.secondary_foreground),
                color(&palette.highlight, colors.secondary_hover),
                color(&palette.pressed, colors.secondary_active),
            ),
        };
        let disabled = self.disabled || self.state == State::Disabled;
        let explicit = self
            .inner
            .text_style()
            .as_ref()
            .and_then(|style| style.color);
        let foreground = if disabled {
            color(&palette.disabled_text, colors.muted_foreground)
        } else {
            explicit.unwrap_or(foreground)
        };
        let bg = if disabled {
            color(&palette.disabled_background, colors.secondary)
        } else {
            match self.state {
                State::Hover => hover,
                State::Pressed => pressed,
                _ => background,
            }
        };
        let border = match self.state {
            State::Focus => colors.ring,
            State::Error => colors.danger,
            _ => color(
                &palette.border,
                if matches!(
                    self.variant,
                    ButtonVariant::Ghost | ButtonVariant::Link | ButtonVariant::Text
                ) {
                    gpui::transparent_black()
                } else {
                    colors.border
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
        let caller_style = self.inner.style().clone();
        self.inner = self
            .inner
            .h(geometry.height)
            .px(geometry.padding)
            .rounded(geometry.radius)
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
            microinteraction_ms(cx)
        };
        self.inner
            .background_transition(duration)
            .custom(variant)
            .when(matches!(self.variant, ButtonVariant::Link), |button| {
                button.link()
            })
            .selected(self.selected)
            .disabled(disabled)
            .focus(move |style| style.border_1().border_color(colors.ring))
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
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let geometry = Geometry::get(cx);
    Button::new(id).ghost().row().child(
        div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().min_w(px(0.)).text_sm().child(label.into()))
            .child(
                div()
                    .id("toggle-track")
                    .background_transition(control_transition_ms(cx, MotionKind::Switches, 90))
                    .w(px(36.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .p(px(2.))
                    .rounded(geometry.radius)
                    .bg(if checked {
                        colors.primary
                    } else {
                        colors.switch
                    })
                    .child(SwitchThumb {
                        checked,
                        duration_ms: u64::from(control_transition_ms(cx, MotionKind::Switches, 120)),
                        radius: geometry.radius,
                        color: colors.switch_thumb,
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
        }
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
        let geometry = Geometry::get(cx);
        let invalid = self.error.is_some() || self.preview == State::Error;
        div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_1()
            .children(self.label.map(|label| div().text_sm().child(label)))
            .child(
                Input::new(&self.input)
                    .disabled(self.disabled || self.preview == State::Disabled)
                    .when(!self.multiline, |input| input.h(geometry.height))
                    .rounded(geometry.radius)
                    .when(invalid, |input| input.border_color(colors.danger))
                    .when(self.preview == State::Focus && !invalid, |input| {
                        input.border_color(colors.ring)
                    }),
            )
            .children(
                self.error
                    .or_else(|| invalid.then(|| tr("controls.check_this_value").into()))
                    .or(self.hint)
                    .map(|message| {
                        div()
                            .text_xs()
                            .text_color(if invalid {
                                colors.danger
                            } else {
                                colors.muted_foreground
                            })
                            .child(message)
                    }),
            )
    }
}
