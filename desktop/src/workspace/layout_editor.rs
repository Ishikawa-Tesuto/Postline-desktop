//! Floating widget layout editor. All pointer movement updates an in-memory
//! draft. Only Save writes layout.json; Cancel leaves the disk untouched.
use crate::{
    appearance::layout::{
        account_dock_dimensions, floating::FloatingBounds, Corner, LayoutStore, Placement, WidgetId, WorkspaceLayout,
        ACCOUNT_MAX_WIDTH, ACCOUNT_MIN_WIDTH, ACCOUNT_WIDTH, MARGIN,
        VOICE_DOCK_SECTION_HEIGHT, VOICE_DOCK_DIVIDER_HEIGHT,
    },
    locale::tr,
    ui::controls::Button,
};
use gpui::{
    div, prelude::*, px, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Window,
};
use gpui_component::{button::ButtonVariants, tooltip::Tooltip, Theme};

use super::{
    modals::{ModalContent, OpenModal},
    Workspace,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    Left,
    Right,
}

#[derive(Clone, Copy)]
struct DockResize {
    edge: ResizeEdge,
    placement: Placement,
    left: f32,
    width: f32,
    preferred_width: f32,
}

impl DockResize {
    fn adjusted(self, change: f32, viewport_width: f32) -> (f32, Placement) {
        let room = match self.edge {
            ResizeEdge::Left => self.left + self.width - MARGIN,
            ResizeEdge::Right => viewport_width - self.left - MARGIN,
        }
        .min(viewport_width - 2. * MARGIN)
        .min(ACCOUNT_MAX_WIDTH);
        if change == 0. || room < ACCOUNT_MIN_WIDTH {
            return (self.preferred_width, self.placement);
        }
        let width = (self.width + change).clamp(ACCOUNT_MIN_WIDTH, room);
        if width == self.width {
            return (self.preferred_width, self.placement);
        }

        // Keep the other edge fixed while updating the normalized free position.
        let left = match self.edge {
            ResizeEdge::Left => self.left + self.width - width,
            ResizeEdge::Right => self.left,
        };
        (
            width,
            self.placement.with_free_x(left, viewport_width, width),
        )
    }
}

#[derive(Clone, Copy)]
enum WidgetDrag {
    Move {
        widget: WidgetId,
        pointer: (f32, f32),
        origin: (f32, f32),
    },
    Resize {
        start: DockResize,
        pointer_x: f32,
    },
}

pub(super) struct LayoutEditor {
    store: LayoutStore,
    saved: WorkspaceLayout,
    draft: Option<WorkspaceLayout>,
    suspended_modal: Option<OpenModal>,
    drag: Option<WidgetDrag>,
    error: Option<String>,
    focus: Option<FocusHandle>,
}

impl LayoutEditor {
    pub(super) fn new() -> Self {
        let store = LayoutStore::new();
        let saved = store.load();
        Self { store, saved, draft: None, suspended_modal: None, drag: None, error: None, focus: None }
    }

    pub(super) fn editing(&self) -> bool { self.draft.is_some() }
    pub(super) fn dragging(&self) -> bool { self.drag.is_some() }

    fn current(&self) -> &WorkspaceLayout {
        self.draft.as_ref().unwrap_or(&self.saved)
    }

    pub(super) fn voice_chat_bounds(&self) -> Option<FloatingBounds> {
        self.saved.voice_chat
    }

    pub(super) fn save_voice_chat_bounds(&mut self, bounds: FloatingBounds) -> std::io::Result<()> {
        self.saved.voice_chat = Some(bounds);
        self.store.save(&self.saved)
    }

    fn placement(&self, widget: WidgetId) -> Placement {
        self.current().position(widget)
    }

    pub(super) fn position_with_size(&self, widget: WidgetId, window: &Window, size: (f32, f32)) -> (f32, f32) {
        let viewport = window.viewport_size();
        self.placement(widget).resolve((viewport.width.into(), viewport.height.into()), size)
    }

    pub(super) fn account_is_default(&self) -> bool {
        self.placement(WidgetId::AccountPanel) == Placement::default()
    }
}

fn animated_dock_dimensions(progress: f32, viewport_width: f32, preferred_width: f32) -> (f32, f32) {
    let (width, height) = account_dock_dimensions(false, viewport_width, preferred_width);
    (width, height + (VOICE_DOCK_SECTION_HEIGHT + VOICE_DOCK_DIVIDER_HEIGHT) * progress.clamp(0., 1.))
}

impl Workspace {
    pub(super) fn account_dock_size(&self, window: &Window) -> (f32, f32) {
        let viewport_width = f32::from(window.viewport_size().width);
        let progress = self.dock_reveal.progress(self.voice.phase != super::voice::Phase::Disconnected);
        animated_dock_dimensions(progress, viewport_width, self.layout_editor.current().account_width())
    }

    pub(super) fn account_dock_position(&self, window: &Window) -> (f32, f32) {
        self.layout_editor.position_with_size(
            WidgetId::AccountPanel, window, self.account_dock_size(window),
        )
    }

    pub(super) fn start_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout_editor.editing() || self.session.is_none()
            || !matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::ThemeWorkshop))
        {
            return;
        }
        // Preserve the *same* workshop modal (including its Settings return
        // destination and unfinished theme draft) for later restoration.
        self.layout_editor.suspended_modal = self.modal.take();
        self.layout_editor.draft = Some(self.layout_editor.saved.clone());
        self.media_scheduler.clear(super::media_player::Surface::VoiceChat);
        self.layout_editor.drag = None;
        self.layout_editor.error = None;
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_mini_profile_now(window, cx);
        let focus = cx.focus_handle();
        focus.focus(window);
        self.layout_editor.focus = Some(focus);
        cx.notify();
    }

    pub(super) fn stop_layout_editor(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.layout_editor.draft.as_ref() {
            if save {
                if let Err(err) = self.layout_editor.store.save(draft) {
                    self.layout_editor.error = Some(err.to_string());
                    cx.notify();
                    return;
                }
                self.layout_editor.saved = draft.clone();
            }
        } else {
            return;
        }
        self.layout_editor.draft = None;
        self.layout_editor.drag = None;
        self.layout_editor.error = None;
        self.layout_editor.focus = None;
        self.modal = self.layout_editor.suspended_modal.take();
        if let Some(modal) = &self.modal {
            modal.focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn reset_layout_widget(&mut self, widget: WidgetId, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.layout_editor.draft {
            draft.set(widget, Placement::default());
            if widget == WidgetId::AccountPanel {
                draft.set_account_width(ACCOUNT_WIDTH);
            }
            cx.notify();
        }
    }

    pub(super) fn reset_all_layout_widgets(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.layout_editor.draft {
            *draft = WorkspaceLayout::default();
            cx.notify();
        }
    }

    pub(super) fn begin_widget_drag(
        &mut self,
        widget: WidgetId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.layout_editor.editing() {
            return;
        }
        let pointer = (event.position.x.into(), event.position.y.into());
        let origin = self.account_dock_position(window);
        self.layout_editor.drag = Some(WidgetDrag::Move {
            widget,
            pointer,
            origin,
        });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn update_widget_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let pointer: (f32, f32) = (event.position.x.into(), event.position.y.into());
        let viewport = window.viewport_size();
        let viewport = (f32::from(viewport.width), f32::from(viewport.height));
        let Some(drag) = self.layout_editor.drag else {
            return;
        };
        let (widget, position) = match drag {
            WidgetDrag::Move {
                widget,
                pointer: start,
                origin,
            } => (
                widget,
                (
                    origin.0 + pointer.0 - start.0,
                    origin.1 + pointer.1 - start.1,
                ),
            ),
            WidgetDrag::Resize { start, pointer_x } => {
                let change = match start.edge {
                    ResizeEdge::Left => pointer_x - pointer.0,
                    ResizeEdge::Right => pointer.0 - pointer_x,
                };
                self.apply_dock_resize(start.adjusted(change, viewport.0), cx);
                return;
            }
        };
        let dimensions = self.account_dock_size(window);
        let mut placement = Placement::from_pixels(position.0, position.1, viewport, dimensions);
        // Snap to a corner within 12 logical pixels. Keep free coordinates for
        // all other placements (including the middle of the screen).
        let clamped = placement.resolve(viewport, dimensions);
        let (w, h) = dimensions;
        let anchors = [
            (Corner::TopLeft, MARGIN, MARGIN),
            (Corner::TopRight, viewport.0 - w - MARGIN, MARGIN),
            (Corner::BottomLeft, MARGIN, viewport.1 - h - MARGIN),
            (
                Corner::BottomRight,
                viewport.0 - w - MARGIN,
                viewport.1 - h - MARGIN,
            ),
        ];
        for (anchor, x, y) in anchors {
            if (clamped.0 - x).abs() <= 12. && (clamped.1 - y).abs() <= 12. {
                placement = Placement::Corner {
                    anchor,
                    offset_x: MARGIN,
                    offset_y: MARGIN,
                };
                break;
            }
        }
        if let Some(draft) = &mut self.layout_editor.draft {
            if draft.position(widget) != placement {
                draft.set(widget, placement);
                cx.notify();
            }
        }
    }

    fn finish_widget_drag(&mut self, cx: &mut Context<Self>) {
        if self.layout_editor.drag.take().is_some() { cx.notify(); }
    }

    fn dock_resize_start(&self, edge: ResizeEdge, window: &Window) -> DockResize {
        DockResize {
            edge,
            placement: self.layout_editor.placement(WidgetId::AccountPanel),
            left: self.account_dock_position(window).0,
            width: self.account_dock_size(window).0,
            preferred_width: self.layout_editor.current().account_width(),
        }
    }

    fn apply_dock_resize(&mut self, (width, placement): (f32, Placement), cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.layout_editor.draft {
            let widget = WidgetId::AccountPanel;
            if width != draft.account_width() || placement != draft.position(widget) {
                draft.set_account_width(width);
                draft.set(widget, placement);
                cx.notify();
            }
        }
    }

    fn resize_dock_with_keyboard(&mut self, change: f32, window: &Window, cx: &mut Context<Self>) {
        let viewport_width = f32::from(window.viewport_size().width);
        let edge = match self.layout_editor.placement(WidgetId::AccountPanel) {
            Placement::Corner {
                anchor: Corner::TopRight | Corner::BottomRight,
                ..
            } => ResizeEdge::Left,
            Placement::Free { x, .. } if x > 0.5 => ResizeEdge::Left,
            _ => ResizeEdge::Right,
        };
        let start = self.dock_resize_start(edge, window);
        self.apply_dock_resize(start.adjusted(change, viewport_width), cx);
    }

    pub(super) fn account_resize_grips(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let grip_color = theme.colors.ring;
        let hover_color = theme.colors.accent;
        let radius = theme.radius;
        let placement = self.layout_editor.placement(WidgetId::AccountPanel);
        let edges: &[ResizeEdge] = match placement {
            Placement::Corner {
                anchor: Corner::TopRight | Corner::BottomRight,
                ..
            } => &[ResizeEdge::Left],
            Placement::Corner { .. } => &[ResizeEdge::Right],
            Placement::Free { .. } => &[ResizeEdge::Left, ResizeEdge::Right],
        };
        div()
            .absolute()
            .inset_0()
            .children(edges.iter().copied().map(|edge| {
                let (id, on_left) = match edge {
                    ResizeEdge::Left => ("layout-resize-dock-left", true),
                    ResizeEdge::Right => ("layout-resize-dock-right", false),
                };
                div()
                    .id(id)
                    .absolute()
                    .when(on_left, |grip| grip.left_0())
                    .when(!on_left, |grip| grip.right_0())
                    .top_0()
                    .bottom_0()
                    .w(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_col_resize()
                    .rounded(radius)
                    .hover(move |grip| grip.bg(hover_color))
                    .tooltip(|window, cx| Tooltip::new(tr("layout.resize_hint")).build(window, cx))
                    .child(div().w(px(3.)).h(px(20.)).rounded(radius).bg(grip_color))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            let start = view.dock_resize_start(edge, window);
                            view.layout_editor.drag = Some(WidgetDrag::Resize {
                                start,
                                pointer_x: event.position.x.into(),
                            });
                            window.prevent_default();
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
            }))
    }

    /// A transparent canvas prevents unrelated workspace buttons from firing
    /// while the layout editor is active. Its sibling floating widgets remain interactive.
    pub(super) fn layout_editor_backdrop(&self) -> impl IntoElement {
        div().id("layout-editor-backdrop").absolute().inset_0().occlude()
    }

    pub(super) fn widget_drag_capture(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("layout-widget-drag-capture")
            .absolute()
            .inset_0()
            .occlude()
            .when(
                matches!(self.layout_editor.drag, Some(WidgetDrag::Resize { .. })),
                |capture| capture.cursor_col_resize(),
            )
            .when(
                matches!(self.layout_editor.drag, Some(WidgetDrag::Move { .. })),
                |capture| capture.cursor_grab(),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    view.finish_widget_drag(cx);
                } else {
                    view.update_widget_drag(event, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_widget_drag(cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_widget_drag(cx);
                }),
            )
    }

    pub(super) fn layout_editor_toolbar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let viewport = window.viewport_size();
        let available = f32::from(viewport.width).max(0.);
        let width = (available - MARGIN * 2.).max(0.).min(580.);
        let (_, dock_top) = self.account_dock_position(window);
        let (_, dock_height) = self.account_dock_size(window);
        let dock_in_upper_half = dock_top + dock_height / 2. < f32::from(viewport.height) / 2.;
        div()
            .id("layout-editor-toolbar")
            .key_context("PostlineLayoutEditor")
            .when_some(self.layout_editor.focus.as_ref(), |bar, focus| {
                bar.track_focus(focus)
            })
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => view.stop_layout_editor(false, window, cx),
                    "left" if !view.layout_editor.dragging() => {
                        view.resize_dock_with_keyboard(-8., window, cx)
                    }
                    "right" if !view.layout_editor.dragging() => {
                        view.resize_dock_with_keyboard(8., window, cx)
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .absolute()
            .when(dock_in_upper_half, |bar| bar.bottom(px(MARGIN)))
            .when(!dock_in_upper_half, |bar| bar.top(px(MARGIN)))
            .left(px(((available - width) / 2.).max(0.)))
            .w(px(width))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .p_2()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .shadow_lg()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("layout.editor_title")),
            )
            .child(
                Button::new("layout-reset-account")
                    .ghost()
                    .label(tr("layout.reset_widget"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.reset_layout_widget(WidgetId::AccountPanel, cx)
                    })),
            )
            .child(
                Button::new("layout-reset-all")
                    .ghost()
                    .label(tr("layout.reset_all"))
                    .on_click(cx.listener(|view, _, _, cx| view.reset_all_layout_widgets(cx))),
            )
            .child(
                Button::new("layout-cancel")
                    .ghost()
                    .label(tr("common.cancel"))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.stop_layout_editor(false, window, cx)
                    })),
            )
            .child(
                Button::new("layout-save")
                    .primary()
                    .label(tr("common.save"))
                    .on_click(
                        cx.listener(|view, _, window, cx| {
                            view.stop_layout_editor(true, window, cx)
                        }),
                    ),
            )
            .when_some(self.layout_editor.error.as_ref(), |bar, error| {
                bar.child(
                    div()
                        .text_xs()
                        .text_color(colors.danger)
                        .child(error.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_reveal_preserves_width_and_bottom_anchor() {
        for viewport in [(260., 400.), (900., 600.), (1920., 1080.)] {
            for preferred in [ACCOUNT_MIN_WIDTH, ACCOUNT_WIDTH, ACCOUNT_MAX_WIDTH] {
                let closed = account_dock_dimensions(false, viewport.0, preferred);
                let open = account_dock_dimensions(true, viewport.0, preferred);
                assert_eq!(animated_dock_dimensions(0., viewport.0, preferred), closed);
                assert_eq!(animated_dock_dimensions(1., viewport.0, preferred), open);
                for i in 0..=100 {
                    let size = animated_dock_dimensions(i as f32 / 100., viewport.0, preferred);
                    let position = Placement::default().resolve(viewport, size);
                    assert_eq!(size.0, closed.0);
                    assert!((position.1 + size.1 - (viewport.1 - MARGIN)).abs() < 0.001);
                    assert!((closed.1..=open.1).contains(&size.1));
                }
            }
        }
    }

    #[test]
    fn resize_preserves_corner_anchors_and_free_opposite_edges() {
        let viewport = (900., 600.);
        let height = 151.;
        let width = ACCOUNT_WIDTH;
        for (placement, edge) in [
            (Placement::default(), ResizeEdge::Right),
            (
                Placement::Corner {
                    anchor: Corner::BottomRight,
                    offset_x: MARGIN,
                    offset_y: MARGIN,
                },
                ResizeEdge::Left,
            ),
            (
                Placement::from_pixels(300., 120., viewport, (width, height)),
                ResizeEdge::Left,
            ),
            (
                Placement::from_pixels(300., 120., viewport, (width, height)),
                ResizeEdge::Right,
            ),
        ] {
            let origin = placement.resolve(viewport, (width, height));
            let start = DockResize {
                edge,
                placement,
                left: origin.0,
                width,
                preferred_width: width,
            };
            let (new_width, resized) = start.adjusted(82., viewport.0);
            let new_origin = resized.resolve(viewport, (new_width, height));
            assert_eq!(new_width, 322.);
            assert_eq!(new_origin.1, origin.1);
            let opposite_edge = match edge {
                ResizeEdge::Left => new_origin.0 + new_width - (origin.0 + width),
                ResizeEdge::Right => new_origin.0 - origin.0,
            };
            assert!(opposite_edge.abs() < 0.01);
            if matches!(placement, Placement::Corner { .. }) {
                assert_eq!(resized, placement);
            }
        }
    }

    #[test]
    fn resize_clamps_to_available_space_without_overwriting_a_clipped_preference() {
        let start = DockResize {
            edge: ResizeEdge::Right,
            placement: Placement::default(),
            left: MARGIN,
            width: ACCOUNT_WIDTH,
            preferred_width: ACCOUNT_WIDTH,
        };
        assert_eq!(start.adjusted(-900., 800.).0, ACCOUNT_MIN_WIDTH);
        assert_eq!(start.adjusted(900., 800.).0, ACCOUNT_MAX_WIDTH);
        assert_eq!(start.adjusted(900., 300.).0, 276.);
        let clipped = DockResize {
            width: 196.,
            preferred_width: 350.,
            ..start
        };
        assert_eq!(clipped.adjusted(-40., 220.), (350., clipped.placement));
        let clipped = DockResize {
            width: 276.,
            ..clipped
        };
        assert_eq!(clipped.adjusted(0., 300.), (350., clipped.placement));
        assert_eq!(clipped.adjusted(40., 300.), (350., clipped.placement));
    }
}
