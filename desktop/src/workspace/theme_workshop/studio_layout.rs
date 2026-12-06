//! Device-local Theme Studio layout; never serialized into a theme document.
use super::{tr, Context, Page, Workspace};
use gpui::{div, prelude::*, px, App, DragMoveEvent, IntoElement, Pixels, Window};
use gpui_component::{tooltip::Tooltip, Theme};
use std::cell::Cell;

const NAV_MIN: f32 = 156.;
const NAV_MAX: f32 = 280.;
const RIGHT_MIN: f32 = 340.;
const RIGHT_MAX: f32 = 560.;
const CENTER_MIN: f32 = 400.;
const GRIP: f32 = 8.;
const WIDE_MIN: f32 = 1000.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SidePane { Navigation, Preview }

#[derive(Clone, Copy)]
pub(super) struct StudioLayout {
    navigation: f32,
    preview: f32,
    pub navigation_hidden: bool,
    pub preview_hidden: bool,
}

impl Default for StudioLayout {
    fn default() -> Self {
        Self { navigation: 180., preview: 420., navigation_hidden: false, preview_hidden: false }
    }
}

#[derive(Clone, Copy)]
pub(super) struct StudioWidths {
    pub navigation: f32,
    pub preview: f32,
    pub wide: bool,
}

impl StudioWidths {
    pub(super) fn center(self, available: f32) -> f32 {
        (available - self.navigation - self.preview - self.grips()).max(0.)
    }

    fn pane(self, side: SidePane) -> f32 {
        match side { SidePane::Navigation => self.navigation, SidePane::Preview => self.preview }
    }
    pub(super) fn grips(self) -> f32 {
        GRIP * (u8::from(self.navigation > 0.) + u8::from(self.preview > 0.)) as f32
    }
}

impl StudioLayout {
    pub fn widths(self, available: f32) -> StudioWidths {
        if available < WIDE_MIN {
            return StudioWidths { navigation: 0., preview: 0., wide: false };
        }
        let nav_min = if self.navigation_hidden { 0. } else { NAV_MIN };
        let preview_min = if self.preview_hidden { 0. } else { RIGHT_MIN };
        let grips = GRIP * (u8::from(!self.navigation_hidden) + u8::from(!self.preview_hidden)) as f32;
        let budget = available - CENTER_MIN - grips;
        let navigation = if self.navigation_hidden { 0. } else {
            self.navigation.clamp(NAV_MIN, NAV_MAX.min(budget - preview_min).max(NAV_MIN))
        };
        let preview = if self.preview_hidden { 0. } else {
            self.preview.clamp(RIGHT_MIN, RIGHT_MAX.min(budget - navigation).max(preview_min))
        };
        debug_assert!(navigation >= nav_min && preview >= preview_min);
        StudioWidths { navigation, preview, wide: true }
    }

    pub fn toggle(&mut self, side: SidePane) {
        match side {
            SidePane::Navigation => self.navigation_hidden = !self.navigation_hidden,
            SidePane::Preview => self.preview_hidden = !self.preview_hidden,
        }
    }

    fn resize(&mut self, side: SidePane, requested: f32, available: f32, other: f32, grips: f32) -> bool {
        if available < WIDE_MIN { return false; }
        let (value, min, max, hidden) = match side {
            SidePane::Navigation => (&mut self.navigation, NAV_MIN, NAV_MAX, self.navigation_hidden),
            SidePane::Preview => (&mut self.preview, RIGHT_MIN, RIGHT_MAX, self.preview_hidden),
        };
        if hidden { return false; }
        let limit = max.min(available - CENTER_MIN - other - grips).max(min);
        let next = requested.round().clamp(min, limit);
        if *value == next { return false; }
        *value = next;
        true
    }
}

/// The modal is capped at 1280 nominal px, with 16 px outer and inner
/// padding on each side and a 1 px frame (all rem-scaled in modals.rs).
pub(super) fn available_width(window: &Window) -> f32 {
    super::super::modals::modal_inner_width(window, 1280.)
}

struct ResizeDrag {
    side: SidePane,
    theme_id: String,
    start_width: f32,
    start_x: Cell<Option<Pixels>>,
    other: f32,
    grips: f32,
}

struct EmptyDrag;
impl gpui::Render for EmptyDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(0.))
    }
}

impl Workspace {
    pub(super) fn studio_resize_grip(&self, side: SidePane, widths: StudioWidths, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let other = match side { SidePane::Navigation => widths.preview, SidePane::Preview => widths.navigation };
        let data = ResizeDrag {
            side, theme_id: self.theme_workshop.selected.clone(), start_width: widths.pane(side),
            start_x: Cell::new(None), other, grips: widths.grips(),
        };
        div().id(match side { SidePane::Navigation => "studio-nav-grip", SidePane::Preview => "studio-preview-grip" })
            .w(px(GRIP)).h_full().flex_shrink_0().flex().items_center().justify_center()
            .cursor_col_resize().hover(|bar| bar.bg(colors.accent))
            .child(div().w(px(1.)).h_full().bg(colors.border))
            .tooltip(|window, cx| Tooltip::new(tr("themes.studio.resize_panel")).build(window, cx))
            .on_drag(data, |drag, _, window, cx: &mut App| {
                drag.start_x.set(Some(window.mouse_position().x));
                cx.new(|_| EmptyDrag)
            })
            .on_drag_move(cx.listener(move |view, event: &DragMoveEvent<ResizeDrag>, window, cx| {
                let drag = event.drag(cx);
                if drag.side != side || view.theme_workshop.page != Page::Editor || drag.theme_id != view.theme_workshop.selected {
                    return;
                }
                let Some(start_x) = drag.start_x.get() else { return; };
                let delta = f32::from(event.event.position.x - start_x);
                let requested = drag.start_width + if side == SidePane::Navigation { delta } else { -delta };
                let other = drag.other;
                let grips = drag.grips;
                if view.theme_workshop.studio_layout.resize(side, requested, available_width(window), other, grips) {
                    cx.notify();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_layout_does_not_change_panel_preferences() {
        let layout = StudioLayout::default();
        assert!(!layout.widths(WIDE_MIN - 1.).wide);
        assert_eq!(layout.widths(1200.).navigation, 180.);
        assert_eq!(layout.widths(1200.).preview, 420.);
    }

    #[test]
    fn keeps_center_space_when_window_shrinks() {
        let layout = StudioLayout { navigation: NAV_MAX, preview: RIGHT_MAX, ..Default::default() };
        for available in [WIDE_MIN, 1020., 1100., 1280.] {
            let widths = layout.widths(available);
            assert!(widths.navigation >= NAV_MIN && widths.preview >= RIGHT_MIN);
            assert!(available - widths.navigation - widths.preview - widths.grips() >= CENTER_MIN);
        }
    }

    #[test]
    fn layout_budget_stays_valid_with_hidden_panels_and_saved_widths() {
        for available in (1..=1600).map(|w| w as f32) {
            for navigation_hidden in [false, true] {
                for preview_hidden in [false, true] {
                    let layout = StudioLayout { navigation: NAV_MAX, preview: RIGHT_MAX,
                        navigation_hidden, preview_hidden };
                    let widths = layout.widths(available);
                    if widths.wide { assert!(widths.center(available) >= CENTER_MIN); }
                    else { assert_eq!(widths.center(available), available); }
                }
            }
        }
    }

    #[test]
    fn collapsing_and_restoring_retains_widths() {
        let mut layout = StudioLayout::default();
        layout.toggle(SidePane::Navigation);
        assert_eq!(layout.widths(1200.).navigation, 0.);
        layout.toggle(SidePane::Preview);
        assert_eq!(layout.widths(1200.).preview, 0.);
        layout.toggle(SidePane::Navigation);
        layout.toggle(SidePane::Preview);
        assert_eq!(layout.widths(1200.).navigation, 180.);
        assert_eq!(layout.widths(1200.).preview, 420.);
    }

    #[test]
    fn dragging_respects_limits_and_preserves_other_pane() {
        let mut layout = StudioLayout::default();
        let widths = layout.widths(1100.);
        assert!(layout.resize(SidePane::Preview, 999., 1100., widths.navigation, widths.grips()));
        let next = layout.widths(1100.);
        assert_eq!(next.navigation, widths.navigation);
        assert!(1100. - next.navigation - next.preview - next.grips() >= CENTER_MIN);
        assert!(layout.resize(SidePane::Preview, 0., 1100., next.navigation, next.grips()));
        assert_eq!(layout.widths(1100.).preview, RIGHT_MIN);
        assert!(!layout.resize(SidePane::Navigation, 200., 700., 0., 0.));
    }
}
