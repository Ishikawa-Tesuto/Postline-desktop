//! Floating widget placement editor. All pointer movement updates an in-memory
//! draft. Only Save writes layout.json; Cancel leaves the disk untouched.
use crate::{
    appearance::layout::{LayoutStore, Placement, WidgetId, WorkspaceLayout, MARGIN},
    locale::tr,
    ui::controls::Button,
};
use gpui::{div, px, prelude::*, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Window};
use gpui_component::{button::ButtonVariants, Theme};

use super::{modals::{ModalContent, OpenModal}, Workspace};

struct WidgetDrag {
    widget: WidgetId,
    pointer: (f32, f32),
    origin: (f32, f32),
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

    pub(super) fn placement(&self, widget: WidgetId) -> Placement {
        self.draft.as_ref().unwrap_or(&self.saved).position(widget)
    }

    pub(super) fn position_with_size(&self, widget: WidgetId, window: &Window, size: (f32, f32)) -> (f32, f32) {
        let viewport = window.viewport_size();
        self.placement(widget).resolve((viewport.width.into(), viewport.height.into()), size)
    }

    pub(super) fn account_is_default(&self) -> bool {
        self.placement(WidgetId::AccountPanel) == Placement::default()
    }
}

impl Workspace {
    /// Voice and account use one placement, so the layout editor must clamp and
    /// snap the complete dock rather than the old 232px account-only panel.
    pub(super) fn account_dock_size(&self, window: &Window) -> (f32, f32) {
        let viewport_width = f32::from(window.viewport_size().width);
        crate::appearance::layout::account_dock_dimensions(
            self.voice.phase != super::voice::Phase::Disconnected,
            viewport_width,
        )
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
        &mut self, widget: WidgetId, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>,
    ) {
        if !self.layout_editor.editing() { return; }
        let pointer = (event.position.x.into(), event.position.y.into());
        let origin = self.account_dock_position(window);
        self.layout_editor.drag = Some(WidgetDrag { widget, pointer, origin });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn update_widget_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.layout_editor.drag else { return; };
        let pointer: (f32, f32) = (event.position.x.into(), event.position.y.into());
        let position = (drag.origin.0 + pointer.0 - drag.pointer.0, drag.origin.1 + pointer.1 - drag.pointer.1);
        let viewport = window.viewport_size();
        let viewport = (f32::from(viewport.width), f32::from(viewport.height));
        let widget = drag.widget;
        let dimensions = self.account_dock_size(window);
        let mut placement = Placement::from_pixels(position.0, position.1, viewport, dimensions);
        // Snap to a corner within 12 logical pixels. Keep free coordinates for
        // all other placements (including the middle of the screen).
        let clamped = placement.resolve(viewport, dimensions);
        let (w, h) = dimensions;
        let anchors = [
            (crate::appearance::layout::Corner::TopLeft, MARGIN, MARGIN),
            (crate::appearance::layout::Corner::TopRight, viewport.0 - w - MARGIN, MARGIN),
            (crate::appearance::layout::Corner::BottomLeft, MARGIN, viewport.1 - h - MARGIN),
            (crate::appearance::layout::Corner::BottomRight, viewport.0 - w - MARGIN, viewport.1 - h - MARGIN),
        ];
        for (anchor, x, y) in anchors {
            if (clamped.0 - x).abs() <= 12. && (clamped.1 - y).abs() <= 12. {
                placement = Placement::Corner { anchor, offset_x: MARGIN, offset_y: MARGIN };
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
            .cursor_grab()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    view.finish_widget_drag(cx);
                } else {
                    view.update_widget_drag(event, window, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.finish_widget_drag(cx);
                cx.stop_propagation();
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.finish_widget_drag(cx);
            }))
    }

    pub(super) fn layout_editor_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let available = f32::from(window.viewport_size().width).max(0.);
        let width = (available - MARGIN * 2.).max(0.).min(580.);
        div()
            .id("layout-editor-toolbar")
            .key_context("PostlineLayoutEditor")
            .when_some(self.layout_editor.focus.as_ref(), |bar, focus| bar.track_focus(focus))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    view.stop_layout_editor(false, window, cx);
                    cx.stop_propagation();
                }
            }))
            .absolute()
            .top(px(MARGIN))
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
            .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("layout.editor_title")))
            .child(Button::new("layout-reset-account").ghost()
                .label(tr("layout.reset_widget"))
                .on_click(cx.listener(|view, _, _, cx| view.reset_layout_widget(WidgetId::AccountPanel, cx))))
            .child(Button::new("layout-reset-all").ghost()
                .label(tr("layout.reset_all"))
                .on_click(cx.listener(|view, _, _, cx| view.reset_all_layout_widgets(cx))))
            .child(Button::new("layout-cancel").ghost()
                .label(tr("common.cancel"))
                .on_click(cx.listener(|view, _, window, cx| view.stop_layout_editor(false, window, cx))))
            .child(Button::new("layout-save").primary()
                .label(tr("common.save"))
                .on_click(cx.listener(|view, _, window, cx| view.stop_layout_editor(true, window, cx))))
            .when_some(self.layout_editor.error.as_ref(), |bar, error| {
                bar.child(div().text_xs().text_color(colors.danger).child(error.clone()))
            })
    }
}
