use std::{cell::Cell, rc::Rc};

use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, rgb, rgba, Bounds, Context, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Rgba, Window,
};
use gpui_component::Theme;

use super::{parse_role_color, RoleEditor, Workspace};

#[derive(Clone, Copy)]
struct Hsv {
    h: f32,
    s: f32,
    v: f32,
}

impl Hsv {
    fn from_rgb(Rgba { r, g, b, .. }: Rgba, fallback: f32) -> Self {
        let v = r.max(g).max(b);
        let d = v - r.min(g).min(b);
        let s = if v == 0. { 0. } else { d / v };
        let h = if d < 0.0001 {
            fallback
        } else {
            let sector = if v == r {
                (g - b) / d
            } else if v == g {
                (b - r) / d + 2.
            } else {
                (r - g) / d + 4.
            };
            (sector / 6.).rem_euclid(1.)
        };
        Self { h, s, v }
    }

    fn rgb(self) -> Rgba {
        let sector = self.h.rem_euclid(1.) * 6.;
        let c = self.v * self.s;
        let x = c * (1. - (sector.rem_euclid(2.) - 1.).abs());
        let m = self.v - c;
        let (r, g, b) = match sector as u8 {
            0 => (c, x, 0.),
            1 => (x, c, 0.),
            2 => (0., c, x),
            3 => (0., x, c),
            4 => (x, 0., c),
            _ => (c, 0., x),
        };
        Rgba {
            r: r + m,
            g: g + m,
            b: b + m,
            a: 1.,
        }
    }
}

impl Workspace {
    pub(super) fn role_spectrum(
        &self,
        editor: &RoleEditor,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current = editor.color.read(cx).value();
        let color = parse_role_color(current.trim())
            .map(Rgba::from)
            .unwrap_or_else(|| rgb(0xCE89F5));
        let hsv = Hsv::from_rgb(color, editor.picker_hue);
        let hue_color = |h| Hsv { h, s: 1., v: 1. }.rgb();
        let colors = Theme::global(cx).colors;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(265.))
            .p_3()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(
                self.spectrum_surface(false, hsv, cx)
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb(0xffffff), 0.),
                        linear_color_stop(hue_color(hsv.h), 1.),
                    ))
                    .child(div().absolute().inset_0().bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0x00000000), 0.),
                        linear_color_stop(rgb(0), 1.),
                    )))
                    .child(marker(hsv.s, 1. - hsv.v)),
            )
            .child(
                self.spectrum_surface(true, hsv, cx)
                    .child(div().flex().size_full().children((0..6).map(|i| {
                        div().flex_1().h_full().bg(linear_gradient(
                            90.,
                            linear_color_stop(hue_color(i as f32 / 6.), 0.),
                            linear_color_stop(hue_color((i + 1) as f32 / 6.), 1.),
                        ))
                    })))
                    .child(marker(hsv.h, 0.5)),
            )
    }

    fn spectrum_surface(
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
                "role-hue-strip"
            } else {
                "role-sv-field"
            })
            .relative()
            .w_full()
            .h(px(if hue { 14. } else { 148. }))
            .rounded(px(4.))
            .overflow_hidden()
            .cursor_pointer()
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
                        view.set_spectrum(hue, hsv, bounds, event.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        if let Some(bounds) = drag.get() {
                            view.set_spectrum(hue, hsv, bounds, event.position, window, cx);
                        }
                    }
                }),
            )
    }

    fn set_spectrum(
        &mut self,
        hue: bool,
        hsv: Hsv,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .role_settings_mut()
            .filter(|settings| !settings.pending)
            .and_then(|settings| settings.role_editor.as_mut())
        else {
            return;
        };
        let x = f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width);
        let y = f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height);
        let value = if hue {
            Hsv {
                h: x.clamp(0., 0.9999),
                ..hsv
            }
        } else {
            Hsv {
                s: x.clamp(0., 1.),
                v: 1. - y.clamp(0., 1.),
                ..hsv
            }
        };
        editor.picker_hue = value.h;
        let Rgba { r, g, b, .. } = value.rgb();
        let hex = format!(
            "#{:02X}{:02X}{:02X}",
            (r * 255.).round() as u8,
            (g * 255.).round() as u8,
            (b * 255.).round() as u8
        );
        editor
            .color
            .update(cx, |input, cx| input.set_value(hex, window, cx));
        cx.notify();
    }
}

fn marker(x: f32, y: f32) -> gpui::Div {
    div()
        .absolute()
        .left(gpui::relative(x))
        .top(gpui::relative(y))
        .ml(px(-5.))
        .mt(px(-5.))
        .size(px(10.))
        .rounded_full()
        .border_2()
        .border_color(rgb(0xffffff))
}
