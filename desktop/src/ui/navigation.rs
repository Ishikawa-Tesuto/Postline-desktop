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
            crate::appearance::themes::ConversationDesign::current(cx).selection(
                row, colors.list_active, colors.list_active_border, 1.,
            )
        })
        .when_some(focus, |row, focus| {
            row.track_focus(focus)
                .focus(move |row| row.border_color(colors.ring))
        })
}

/// The primary click target can take the remaining width next to row actions.
pub(crate) fn content() -> Div {
    div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .text_sm()
}

/// Give the text column a definite flex basis so truncation does not affect
/// the space reserved for the avatar, metadata or trailing actions.
pub(crate) fn labels() -> Div {
    div().flex().flex_col().flex_1().w(px(0.)).min_w(px(0.))
}

pub(crate) fn secondary(text: impl Into<SharedString>, color: gpui::Hsla) -> Div {
    div()
        .w_full()
        .min_w(px(0.))
        .truncate()
        .text_xs()
        .text_color(color)
        .child(text.into())
}

pub(crate) fn unread_badge(count: u64, cx: &App) -> Option<Div> {
    let theme = Theme::global(cx);
    (count > 0).then(|| {
        div()
            .flex_shrink_0()
            .px_2()
            .rounded(theme.radius)
            .bg(theme.colors.list_active_border)
            .text_color(theme.colors.background)
            .text_xs()
            .child(count.min(999).to_string())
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

/// A single background for a primary action and its trailing controls.
pub(crate) fn action_group(id: impl Into<gpui::ElementId>, cx: &App) -> Stateful<Div> {
    let colors = Theme::global(cx).colors;
    div()
        .id(id)
        .flex()
        .items_center()
        .background_transition(super::controls::microinteraction_ms(cx))
        .hover(move |group| group.bg(colors.list_hover))
        .active(move |group| group.bg(colors.list_active))
}

/// A scrollable strip of compact conversation tabs.
pub(crate) fn tab_strip(id: &'static str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .overflow_x_scroll()
        .px_2()
        .py_1()
        .bg(Theme::global(cx).colors.sidebar)
}

pub(crate) fn tab(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    label: super::controls::Button,
    cx: &App,
) -> Stateful<Div> {
    let colors = Theme::global(cx).colors;
    action_group(id, cx)
        .flex_none()
        .h(px(36.))
        .min_w(px(112.))
        .max_w(px(280.))
        .pr_1()
        .rounded(px(11.))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected, |tab| {
            tab.bg(colors.list_active).border_color(colors.list_active_border)
        })
        .child(
            label
                .grouped()
                .focus_ring(!selected)
                .flex_1()
                .min_w(px(0.))
                .h(px(34.))
                .px_2()
                .text_sm()
                .justify_start(),
        )
}

pub(crate) fn tab_label(icon: impl IntoElement, title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w(px(0.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.))
                .flex_shrink_0()
                .child(icon),
        )
        .child(div().min_w(px(0.)).truncate().child(title.into()))
}
