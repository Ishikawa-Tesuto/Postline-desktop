//! Shared styling and focus for compact navigation rows.
use crate::appearance::themes::{self, ConversationDesign, Document, ThemeLibrary};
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
                row,
                colors.list_active,
                colors.list_active_border,
                1.,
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
        .bg(crate::appearance::wallpaper::Region::Toolbar.surface(cx))
}

/// The workshop and live tabs use the same geometry and selection markers.
pub(crate) struct TabStyle {
    design: ConversationDesign,
    pub height: gpui::Pixels,
    radius: gpui::Pixels,
    fill: gpui::Hsla,
    accent: gpui::Hsla,
    hover: gpui::Hsla,
    scale: f32,
}

impl TabStyle {
    pub fn new(doc: &Document, dark: bool, scale: f32) -> Self {
        let controls = &doc.components.controls;
        let palette = doc.palette(dark);
        let overrides = if dark {
            &controls.dark
        } else {
            &controls.light
        };
        let height = f32::from(controls.row_height);
        let radius = f32::from(controls.radius.unwrap_or(doc.geometry.radius));
        let hover = overrides
            .highlight
            .as_deref()
            .and_then(themes::parse_hex)
            .unwrap_or_else(|| palette.color("highlight"));
        let accent = palette.color("accent");
        Self {
            design: doc.geometry.design,
            height: px(height * scale),
            radius: px(radius.min(height / 2.) * scale),
            fill: overrides
                .pressed
                .as_deref()
                .and_then(themes::parse_hex)
                .unwrap_or_else(|| hover.blend(accent.opacity(0.13))),
            accent,
            hover,
            scale,
        }
    }

    pub fn frame<T: Styled + ParentElement>(&self, tab: T, selected: bool) -> T {
        let tab = tab
            .relative()
            .h(self.height)
            .rounded(self.radius)
            .border_1()
            .border_color(gpui::transparent_black());
        if selected {
            let frame = self
                .design
                .selection(tab, self.fill, self.accent, self.scale);
            match self.design {
                ConversationDesign::Classic
                | ConversationDesign::Glass
                | ConversationDesign::Bash => frame.border_color(self.accent),
                _ => frame,
            }
        } else if self.design == ConversationDesign::Glass {
            tab.bg(self.design.glossy_fill(self.hover.opacity(0.58), 0.25))
                .border_color(self.accent.opacity(0.35))
        } else {
            tab
        }
    }
}

/// Native buttons add a second focus ring inside the tab. A focusable
/// div keeps Enter/Space activation without painting another frame.
pub(crate) fn tab_target(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
        .flex()
        .items_center()
}

pub(crate) fn tab(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    label: Stateful<Div>,
    cx: &App,
) -> Stateful<Div> {
    let style = TabStyle::new(
        cx.global::<ThemeLibrary>().effective_ref(),
        Theme::global(cx).mode.is_dark(),
        1.,
    );
    let hover = style.design.glossy_fill(
        if selected {
            style.fill.blend(style.accent.opacity(0.08))
        } else {
            style.hover
        },
        0.42,
    );
    let pressed = style.design.glossy_fill(style.fill, 0.2);
    let tab = div()
        .id(id)
        .flex()
        .items_center()
        .background_transition(super::controls::microinteraction_ms(cx))
        .hover(move |tab| tab.bg(hover))
        .active(move |tab| tab.bg(pressed))
        .flex_none()
        .min_w(px(112.))
        .max_w(px(280.))
        .pr_1();
    style.frame(tab, selected).child(
        label
            .focus(|label| label.underline())
            .flex_1()
            .min_w(px(0.))
            .h(style.height - px(2.))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_geometry_scales_with_the_theme_without_clipping_the_close_button() {
        for doc in themes::builtins() {
            for dark in [false, true] {
                let live = TabStyle::new(doc, dark, 1.);
                let preview = TabStyle::new(doc, dark, 0.5);
                assert_eq!(live.design, doc.geometry.design);
                assert_eq!(
                    live.height,
                    px(f32::from(doc.components.controls.row_height))
                );
                assert!(live.height >= px(24.));
                assert!(live.radius <= live.height / 2.);
                assert_eq!(preview.height, live.height / 2.);
                assert_eq!(preview.radius, live.radius / 2.);
                assert_eq!(preview.fill, live.fill);
            }
        }
    }

    #[test]
    fn custom_control_overrides_apply_to_the_tab_frame() {
        let mut doc = themes::builtin("bash").unwrap();
        let controls = &mut doc.components.controls;
        controls.radius = Some(30);
        controls.row_height = 40;
        controls.dark.highlight = Some("#123456".into());
        controls.dark.pressed = Some("#654321".into());
        let tab = TabStyle::new(&doc, true, 1.);
        assert_eq!(tab.radius, px(20.));
        assert_eq!(tab.hover, themes::parse_hex("#123456").unwrap());
        assert_eq!(tab.fill, themes::parse_hex("#654321").unwrap());
    }
}
