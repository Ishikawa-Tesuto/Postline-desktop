//! Shared styling and focus for compact navigation rows.
use gpui::{div, prelude::*, px, App, Div, FocusHandle, SharedString, Stateful};
use gpui_component::Theme;

pub(crate) fn row(
    id: SharedString,
    selected: bool,
    focus: Option<&FocusHandle>,
    cx: &App,
) -> Stateful<Div> {
    let theme = Theme::global(cx);
    let colors = theme.colors;
    let radius = theme.radius;
    div()
        .id(id.clone())
        .background_transition(super::controls::microinteraction_ms(cx))
        .group(id)
        .relative()
        .flex()
        .items_center()
        .w_full()
        .min_w(px(0.0))
        .rounded(radius)
        .border_1()
        .border_color(gpui::transparent_black())
        .hover(move |row| row.bg(colors.list_hover))
        .when(selected, |row| {
            row.bg(colors.list_active).child(
                div()
                    .absolute()
                    .left(px(-1.0))
                    .right(px(-1.0))
                    .top(px(-1.0))
                    .bottom(px(-1.0))
                    .rounded(radius)
                    .border_l_1()
                    .border_color(colors.list_active_border),
            )
        })
        .when_some(focus, |row, focus| {
            row.track_focus(focus)
                .focus(move |row| row.border_color(colors.ring))
        })
}

/// The actions keep their width while hidden so hovering cannot shift the title.
pub(crate) fn hover_actions(group: SharedString) -> Stateful<Div> {
    div()
        .id("navigation-row-actions")
        .flex()
        .flex_shrink_0()
        .invisible()
        .group_hover(group, |actions| actions.visible())
}
