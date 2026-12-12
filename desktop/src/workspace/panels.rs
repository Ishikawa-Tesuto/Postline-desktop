use gpui::prelude::*;
use gpui::{div, px, Context, IntoElement, MouseButton, Pixels};
use gpui_component::Theme;

use super::Workspace;
use crate::appearance::{AppearancePreferences, Panel, PanelWidths};

pub(super) const RAIL_WIDTH: f32 = 60.0;
pub(super) const HANDLE_WIDTH: f32 = 7.0;

pub(super) struct PanelLayout {
    pub(super) left: f32,
    pub(super) right: f32,
    pub(super) center: f32,
    pub(super) conversation: f32,
    left_limit: f32,
    right_limit: f32,
    friends_limit: f32,
}

impl PanelLayout {
    pub(super) fn for_window(
        width: f32,
        widths: PanelWidths,
        left_panel: Panel,
        members: bool,
    ) -> Self {
        Self::for_window_with_stable_navigation(width, widths, left_panel, members, members)
    }

    fn for_window_with_stable_navigation(
        width: f32,
        widths: PanelWidths,
        left_panel: Panel,
        members: bool,
        members_available: bool,
    ) -> Self {
        let available =
            (width - RAIL_WIDTH - HANDLE_WIDTH * if members { 2.0 } else { 1.0 }).max(0.0);
        let center = (available * 0.5).min(320.0);
        let side_budget = available - center;
        // Use the same navigation budget with and without the optional members
        // column. Otherwise a narrow window (especially navigation on the right)
        // can still move the shared header when members are toggled.
        let reserve_members = members || members_available;
        let navigation_available = (width - RAIL_WIDTH
            - HANDLE_WIDTH * if reserve_members { 2.0 } else { 1.0 }).max(0.0);
        let navigation_budget = navigation_available - (navigation_available * 0.5).min(320.0);
        let left_limit = (navigation_budget
            - if reserve_members {
                Panel::Members.min_width().min(navigation_budget * 0.5)
            } else {
                0.0
            })
        .max(0.0);
        let left = left_panel.clamp(widths.get(left_panel), left_limit);
        let right_limit = (side_budget - left).max(0.0);
        let right = if members {
            Panel::Members.clamp(widths.get(Panel::Members), right_limit)
        } else {
            0.0
        };
        let friends_limit = (available - left - right - HANDLE_WIDTH).max(0.0);
        Self {
            left,
            right,
            center: available - left - right,
            conversation: (width - RAIL_WIDTH - HANDLE_WIDTH - left).max(0.0),
            left_limit,
            right_limit,
            friends_limit,
        }
    }

    /// `self` is the fully expanded layout. Keep the saved sidebar width
    /// for the inner contents, revealing only a fraction of its outer slot.
    pub(super) fn reveal_members(&mut self, progress: f32) -> f32 {
        let full = self.right + HANDLE_WIDTH;
        let visible = full * progress.clamp(0., 1.);
        let released = full - visible;
        self.center += released;
        self.friends_limit += released;
        visible
    }

    pub(super) fn limit(&self, panel: Panel) -> f32 {
        match panel {
            Panel::Channels | Panel::Conversations => self.left_limit,
            Panel::Members => self.right_limit,
            Panel::Friends => self.friends_limit,
        }
    }
}

pub(super) struct PanelDrag {
    panel: Panel,
    start_x: Pixels,
    start_width: f32,
    direction: f32,
    limit: f32,
    width: f32,
}

impl Workspace {
    pub(super) fn workspace_panel_layout(
        &self,
        window: &gpui::Window,
        cx: &Context<Self>,
        navigation: Panel,
        members: bool,
    ) -> PanelLayout {
        PanelLayout::for_window_with_stable_navigation(
            window.viewport_size().width.into(),
            self.panel_widths(cx),
            navigation,
            members,
            self.has_member_panel(),
        )
    }

    pub(super) fn panel_widths(&self, cx: &Context<Self>) -> PanelWidths {
        let mut widths = crate::appearance::themes::ThemeLibrary::layout(cx).widths;
        if let Some(drag) = &self.panel_drag {
            widths.set(drag.panel, drag.width);
        }
        widths
    }

    pub(super) fn panel_handle(
        &self,
        panel: Panel,
        width: f32,
        limit: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let active = self
            .panel_drag
            .as_ref()
            .is_some_and(|drag| drag.panel == panel);
        div()
            .id(panel.key())
            .w(px(HANDLE_WIDTH))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .flex()
            .items_center()
            .justify_center()
            .bg(crate::appearance::wallpaper::Region::Navigation.tint(colors.background, cx))
            .hover(|bar| bar.bg(colors.accent))
            .when(active, |bar| bar.bg(colors.accent))
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .bg(if active { colors.ring } else { colors.border }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    if view.modal.is_some() {
                        return;
                    }
                    view.dismiss_context_menu_now(window, cx);
                    view.panel_drag = Some(PanelDrag {
                        panel,
                        start_x: event.position.x,
                        start_width: width,
                        direction: if crate::appearance::themes::ThemeLibrary::layout(cx).positions.side(panel)==crate::appearance::themes::Side::Left {1.} else {-1.},
                        limit,
                        width,
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    pub(super) fn panel_drag_layer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("panel-drag-capture")
            .absolute()
            .inset_0()
            .occlude()
            .cursor_col_resize()
            .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    view.finish_panel_drag(cx);
                    return;
                }
                if let Some(drag) = &mut view.panel_drag {
                    let delta = f32::from(event.position.x - drag.start_x) * drag.direction;
                    let width = drag
                        .panel
                        .clamp(drag.start_width + delta, drag.limit)
                        .round();
                    if width != drag.width {
                        drag.width = width;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_drag(cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_drag(cx);
                }),
            )
    }

    fn finish_panel_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.panel_drag.take() {
            if drag.width != drag.start_width {
                AppearancePreferences::set_options(cx, |options| {
                    options.panels.set(drag.panel, drag.width);
                });
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod shared_header_tests {
    use super::*;

    #[test]
    fn reveal_preserves_header_and_total_width() {
        for width in [380., 520., 780., 1600.] {
            let hidden = PanelLayout::for_window_with_stable_navigation(
                width, PanelWidths::default(), Panel::Channels, false, true,
            );
            for i in 0..=100 {
                let mut layout = PanelLayout::for_window_with_stable_navigation(
                    width, PanelWidths::default(), Panel::Channels, true, true,
                );
                let full = layout.right;
                let visible = layout.reveal_members(i as f32 / 100.);
                assert_eq!(layout.left, hidden.left);
                assert_eq!(layout.conversation, hidden.conversation);
                assert_eq!(layout.right, full);
                assert!((layout.center + visible - layout.conversation).abs() < 0.001);
            }
        }
    }

    #[test]
    fn member_toggle_and_resize_preserve_navigation_and_header_widths() {
        for navigation in [Panel::Channels, Panel::Conversations] {
            for width in [380., 520., 640., 780., 1080., 1600.] {
                let mut widths = PanelWidths::default();
                widths.set(navigation, 320.);
                let hidden = PanelLayout::for_window_with_stable_navigation(
                    width, widths, navigation, false, true,
                );
                for member_width in [148., 220., 420.] {
                    widths.set(Panel::Members, member_width);
                    let visible = PanelLayout::for_window_with_stable_navigation(
                        width, widths, navigation, true, true,
                    );
                    assert_eq!(hidden.left, visible.left);
                    assert_eq!(hidden.conversation, visible.conversation);
                    assert!(visible.center <= hidden.center);
                    assert_eq!(visible.center + visible.right + HANDLE_WIDTH, visible.conversation);
                }
            }
        }
    }
}
