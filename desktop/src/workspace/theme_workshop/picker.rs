//! Anchored, out-of-flow spectrum within the theme editor modal.
use super::{parameters, Workspace};
use crate::{
    appearance::{
        themes,
        Hsv,
    },
};
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, Bounds, Context,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Rgba, Window,
};
use gpui_component::Theme;
use std::{cell::Cell, rc::Rc};
impl Workspace {
    pub(in crate::workspace) fn dismiss_workshop_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.modal.as_ref().map(|modal| &modal.content), Some(super::ModalContent::ThemeWorkshop))
            || self.theme_workshop.picker.take().is_none() { return false; }
        self.theme_workshop.picker_position = None;
        cx.notify();
        true
    }

    pub(in crate::workspace) fn workshop_picker_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !matches!(self.modal.as_ref().map(|modal| &modal.content), Some(super::ModalContent::ThemeWorkshop))
            || self.theme_workshop.page != super::Page::Editor || self.workshop_busy(cx) { return None; }
        let (_, position) = self.theme_workshop.picker.zip(self.theme_workshop.picker_position)?;
        let body = self.workshop_spectrum(cx);
        Some(self.floating_color_picker("workshop-floating-picker", position, body, cx))
    }
    pub(super) fn workshop_spectrum(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.theme_workshop;
        let Some((editor, index)) = state.editors.get(&state.selected).zip(state.picker) else {
            return div().into_any_element();
        };
        let raw = editor.color_input(state.dark, index).read(cx).value();
        let color = themes::parse_hex(raw.trim()).unwrap_or_else(|| {
            parameters::inherited_color(&editor.preview_document, state.dark, index)
        });
        let hsv = Hsv::from_rgb(Rgba::from(color), state.hue);
        let hue = |h| Hsv { h, s: 1., v: 1. }.rgb();
        let colors = Theme::global(cx).colors;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .max_w(px(280.))
            .w_full()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(div().text_sm().child(parameters::field_label(index)))
            .child(
                self.workshop_color_surface(false, hsv, cx)
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb(0xffffff), 0.),
                        linear_color_stop(hue(hsv.h), 1.),
                    ))
                    .child(div().absolute().inset_0().bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0x00000000), 0.),
                        linear_color_stop(rgb(0), 1.),
                    )))
                    .child(marker(hsv.s, 1. - hsv.v)),
            )
            .child(
                self.workshop_color_surface(true, hsv, cx)
                    .child(div().size_full().flex().children((0..6).map(|i| {
                        div().flex_1().h_full().bg(linear_gradient(
                            90.,
                            linear_color_stop(hue(i as f32 / 6.), 0.),
                            linear_color_stop(hue((i + 1) as f32 / 6.), 1.),
                        ))
                    })))
                    .child(marker(hsv.h, 0.5)),
            )
            .into_any_element()
    }
    fn workshop_color_surface(
        &self,
        hue: bool,
        hsv: Hsv,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let bounds = Rc::new(Cell::<Option<Bounds<Pixels>>>::new(None));
        let measure = bounds.clone();
        let drag = bounds.clone();
        div()
            .id(if hue {
                "workshop-hue"
            } else {
                "workshop-spectrum"
            })
            .relative()
            .w_full()
            .h(px(if hue { 14. } else { 140. }))
            .cursor_pointer()
            .overflow_hidden()
            .rounded(Theme::global(cx).radius)
            .child(
                canvas(
                    move |bounds, _, _| measure.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    if let Some(bounds) = bounds.get() {
                        view.set_workshop_color(hue, hsv, bounds, event.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        if let Some(bounds) = drag.get() {
                            view.set_workshop_color(hue, hsv, bounds, event.position, window, cx);
                        }
                    }
                }),
            )
    }
    fn set_workshop_color(
        &mut self,
        hue: bool,
        hsv: Hsv,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workshop_busy(cx) || bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let x =
            (f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width)).clamp(0., 1.);
        let y =
            (f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height)).clamp(0., 1.);
        let hsv = if hue {
            Hsv {
                h: x.min(0.9999),
                ..hsv
            }
        } else {
            Hsv {
                s: x,
                v: 1. - y,
                ..hsv
            }
        };
        self.theme_workshop.hue = hsv.h;
        let Rgba { r, g, b, .. } = hsv.rgb();
        let hex = format!(
            "#{:02X}{:02X}{:02X}",
            (r * 255.).round() as u8,
            (g * 255.).round() as u8,
            (b * 255.).round() as u8
        );
        let state = &self.theme_workshop;
        if let Some((editor, index)) = state.editors.get(&state.selected).zip(state.picker) {
            let input = editor.color_input(state.dark, index).clone();
            input.update(cx, |input, cx| input.set_value(hex, window, cx));
        }
        self.queue_theme_preview(cx);
        cx.notify();
    }
}
fn marker(x: f32, y: f32) -> impl IntoElement {
    div()
        .absolute()
        .left(gpui::relative(x))
        .top(gpui::relative(y))
        .ml(px(-4.))
        .mt(px(-4.))
        .size(px(8.))
        .border_2()
        .border_color(rgb(0xffffff))
        .bg(rgba(0x00000033))
}
