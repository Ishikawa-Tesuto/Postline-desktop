//! The palette is drawn once at the Workspace root, outside modal layout.
use super::{CardInputs, Workspace};
use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, px, rgb, rgba, Bounds, Context, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Window,
};
use gpui_component::{button::ButtonVariants, input::Input, Colorize, Disableable, Theme};
use std::{cell::Cell, rc::Rc};

use crate::appearance::Hsv;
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
                            .tooltip(tr("embeds.choose_color"))
                            .child(
                                div()
                                    .size(px(22.))
                                    .rounded(Theme::global(cx).radius)
                                    .bg(selected)
                                    .border_1()
                                    .border_color(colors.border),
                            )
                            .disabled(pending)
                            .on_click(cx.listener(|view, event, _, cx| {
                                if let Some(editor) =
                                    view.embed_editor.as_mut().filter(|e| !e.pending)
                                {
                                    let card = &mut editor.cards[editor.active];
                                    card.picker_open = !card.picker_open;
                                    card.picker_position = card.picker_open.then(|| crate::workspace::controls::menu_position(event));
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
                        .child(tr("embeds.format_rrggbb")),
                )
            })
    }
    pub(in crate::workspace) fn dismiss_embed_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.modal.as_ref().map(|modal| &modal.content), Some(super::ModalContent::EmbedEditor)) { return false; }
        let Some(editor) = self.embed_editor.as_mut() else { return false; };
        let Some(card) = editor.cards.get_mut(editor.active) else { return false; };
        if !card.picker_open { return false; }
        card.picker_open = false;
        card.picker_position = None;
        cx.notify();
        true
    }
    pub(in crate::workspace) fn embed_picker_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !matches!(self.modal.as_ref().map(|modal| &modal.content), Some(super::ModalContent::EmbedEditor)) { return None; }
        let editor = self.embed_editor.as_ref().filter(|editor| !editor.pending)?;
        let card = editor.cards.get(editor.active).filter(|card| card.picker_open)?;
        let position = card.picker_position?;
        let body = self.embed_color_palette(card, cx);
        Some(self.floating_color_picker("embed-floating-picker", position, body, cx))
    }
    fn embed_color_palette(&self, card: &CardInputs, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let selected = color_value(card, cx).map(rgb).unwrap_or_else(|| rgb(0x9c859b));
        let hsv = Hsv::from_rgb(selected, card.picker_hue);
        let hue_color = |h| Hsv { h, s: 1., v: 1. }.rgb();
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
                                .child(div().absolute().inset_0().rounded(Theme::global(cx).radius).bg(linear_gradient(
                                    180.,
                                    linear_color_stop(rgba(0x00000000), 0.),
                                    linear_color_stop(rgb(0), 1.),
                                )))
                                .child(marker(hsv.s, 1. - hsv.v, Theme::global(cx).radius)),
                        )
                        .child(
                            self.embed_color_surface(true, hsv, cx)
                                .child(div().flex().size_full().children((0..6).map(|i| {
                                    div().flex_1().h_full()
                                        .when(i == 0, |segment| segment.rounded_tl(Theme::global(cx).radius).rounded_bl(Theme::global(cx).radius))
                                        .when(i == 5, |segment| segment.rounded_tr(Theme::global(cx).radius).rounded_br(Theme::global(cx).radius))
                                        .bg(linear_gradient(
                                        90.,
                                        linear_color_stop(hue_color(i as f32 / 6.), 0.),
                                        linear_color_stop(hue_color((i + 1) as f32 / 6.), 1.),
                                    ))
                                })))
                                .child(marker(hsv.h, 0.5, Theme::global(cx).radius)),
                        )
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
fn marker(x: f32, y: f32, radius: Pixels) -> gpui::Div {
    div()
        .absolute()
        .left(gpui::relative(x))
        .top(gpui::relative(y))
        .ml(px(-5.))
        .mt(px(-5.))
        .size(px(10.))
        .rounded(radius)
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
