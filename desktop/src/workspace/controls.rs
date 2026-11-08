//! Shared control geometry for Paper A3 and custom themes.
use crate::server_icons::action_icon;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{div, px, App, Div, ElementId, IntoElement, SharedString};
use gpui_component::{button::ButtonVariants, Theme};

pub(super) fn icon_action(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    icon: &'static str,
) -> Button {
    Button::new(id)
        .ghost()
        .icon_only()
        .child(action_icon(icon).size(px(18.)))
        .tooltip(name)
}

pub(super) fn labelled_action(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).child(
        div()
            .text_size(px(13.))
            .line_height(px(18.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(label.into()),
    )
}

pub(super) fn navigation_row(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    // A column stretches Button's internal label container across the available width.
    // Wrapping belongs to the child so translations can increase the row's height.
    row_button(id).child(div().flex_1().min_w(px(0.)).text_sm().child(label.into()))
}

pub(super) fn row_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).ghost().row().min_w(px(0.))
}

pub(super) fn segmented_control(
    id: &'static str,
    options: impl IntoIterator<Item = (&'static str, bool)>,
    cx: &App,
    mut action: impl FnMut(usize, Button) -> Button,
) -> Div {
    let colors = Theme::global(cx).colors;
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .p_1()
        .bg(colors.sidebar)
        .rounded(Theme::global(cx).radius)
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (label, selected))| {
                    use gpui_component::Selectable;
                    action(
                        index,
                        labelled_action((id, index), label)
                            .ghost()
                            .selected(selected),
                    )
                }),
        )
}

pub(super) fn switch_row(id: &'static str, label: &'static str, checked: bool, cx: &App) -> Button {
    crate::ui::controls::toggle(id, label, checked, cx)
}

pub(super) fn field_action(preview: impl IntoElement, action: impl IntoElement) -> Div {
    // Keep the edit affordance visible so empty artwork is just as discoverable.
    div()
        .relative()
        .map(|mut field| {
            field.style().align_self = Some(gpui::AlignSelf::FlexStart);
            field
        })
        .child(preview)
        .child(div().absolute().bottom(px(4.)).right(px(4.)).child(action))
}

pub(super) fn menu_position(event: &gpui::ClickEvent) -> gpui::Point<gpui::Pixels> {
    match event {
        gpui::ClickEvent::Mouse(event) => event.up.position,
        gpui::ClickEvent::Keyboard(event) => event.bounds.bottom_left(),
    }
}
