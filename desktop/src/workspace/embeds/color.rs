//! Inline controls: GPUI 0.2.2 cannot nest a deferred popup inside a deferred modal.
use super::{CardInputs, Workspace};
use crate::locale::tr;
use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, rgb, rgba, Bounds, Context, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Rgba, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::Input,
    Colorize, Disableable, Theme,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct Hsv {
    h: f32,
    s: f32,
    v: f32,
}
impl Hsv {
    fn from_rgb(Rgba { r, g, b, .. }: Rgba, fallback: f32) -> Self {
        let v = r.max(g).max(b);
        let delta = v - r.min(g).min(b);
        let s = if v == 0. { 0. } else { delta / v };
        let h = if delta < 0.0001 {
            fallback
        } else {
            let sector = if v == r {
                (g - b) / delta
            } else if v == g {
                (b - r) / delta + 2.
            } else {
                (r - g) / delta + 4.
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
pub(super) fn color_value(card: &CardInputs, cx: &gpui::App) -> Option<u32> {
    let value = card.color.read(cx).value();
    let value = value.trim().strip_prefix('#')?;
    (value.len() == 6)
        .then(|| u32::from_str_radix(value, 16).ok())
        .flatten()
}
impl Workspace {
    pub(super) fn embed_color_picker(
        &self,
        card: &CardInputs,
        pending: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let selected = color_value(card, cx)
            .map(rgb)
            .unwrap_or_else(|| rgb(0x9c859b));
        let hsv = Hsv::from_rgb(selected, card.picker_hue);
        let hue_color = |h| Hsv { h, s: 1., v: 1. }.rgb();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("embed-color-toggle")
                            .ghost()
                            .h(px(32.))
                            .min_w(px(32.))
                            .p_1()
                            .tooltip(tr("Выбрать цвет", "Choose color"))
                            .child(
                                div()
                                    .size(px(22.))
                                    .rounded(Theme::global(cx).radius)
                                    .bg(selected)
                                    .border_1()
                                    .border_color(colors.border),
                            )
                            .disabled(pending)
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(editor) =
                                    view.embed_editor.as_mut().filter(|e| !e.pending)
                                {
                                    let card = &mut editor.cards[editor.active];
                                    card.picker_open = !card.picker_open;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .child(Input::new(&card.color).disabled(pending)),
                    ),
            )
            .when(color_value(card, cx).is_none(), |control| {
                control.child(
                    div()
                        .text_xs()
                        .text_color(colors.danger)
                        .child(tr("Формат: #RRGGBB", "Format: #RRGGBB")),
                )
            })
            .when(card.picker_open, |control| {
                control.child(
                    div()
                        .id("embed-color-palette")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w_full()
                        .max_w(px(265.))
                        .p_3()
                        .bg(colors.sidebar)
                        .rounded(Theme::global(cx).radius)
                        .border_1()
                        .border_color(colors.border)
                        .child(
                            self.embed_color_surface(false, hsv, cx)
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
                            self.embed_color_surface(true, hsv, cx)
                                .child(div().flex().size_full().children((0..6).map(|i| {
                                    div().flex_1().h_full().bg(linear_gradient(
                                        90.,
                                        linear_color_stop(hue_color(i as f32 / 6.), 0.),
                                        linear_color_stop(hue_color((i + 1) as f32 / 6.), 1.),
                                    ))
                                })))
                                .child(marker(hsv.h, 0.5)),
                        ),
                )
            })
    }
    fn embed_color_surface(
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
                "embed-hue-strip"
            } else {
                "embed-sv-field"
            })
            .relative()
            .w_full()
            .h(px(if hue { 14. } else { 148. }))
            .overflow_hidden()
            .rounded(Theme::global(cx).radius)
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
                        view.set_embed_spectrum(hue, hsv, bounds, event.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        if let Some(bounds) = drag.get() {
                            view.set_embed_spectrum(hue, hsv, bounds, event.position, window, cx);
                        }
                    }
                }),
            )
    }
    fn set_embed_spectrum(
        &mut self,
        hue: bool,
        hsv: Hsv,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.embed_editor.as_mut().filter(|e| !e.pending) else {
            return;
        };
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let card = &mut editor.cards[editor.active];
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
        card.picker_hue = value.h;
        let hex = gpui::Hsla::from(value.rgb()).to_hex();
        card.color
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spectrum_round_trip_and_grey_hue() {
        for c in [0xff0000, 0x00ff00, 0x0000ff, 0x9c859b, 0xffffff, 0x000000] {
            let source = rgb(c);
            let actual = Hsv::from_rgb(source, 0.25).rgb();
            assert!(
                (source.r - actual.r).abs() < 0.0001
                    && (source.g - actual.g).abs() < 0.0001
                    && (source.b - actual.b).abs() < 0.0001
            );
        }
        assert_eq!(Hsv::from_rgb(rgb(0x888888), 0.75).h, 0.75);
    }
}
