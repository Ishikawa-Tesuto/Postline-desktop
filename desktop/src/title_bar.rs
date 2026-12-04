use gpui::{
    div, prelude::*, px, AnyElement, App, CursorStyle, Decorations, MouseButton, ResizeEdge, Window,
    WindowControlArea,
};
use gpui_component::{button::ButtonVariants, Theme};

use crate::{appearance::PRODUCT_NAME, locale::tr, server_icons, ui::controls::Button};

gpui::actions!(postline_window, [CloseToTray]);

pub(crate) fn client_controls(window: &Window) -> bool {
    !window.is_fullscreen()
        && (cfg!(target_os = "windows")
            || matches!(window.window_decorations(), Decorations::Client { .. }))
}

fn drag_area(window: &Window, id: &'static str) -> gpui::Stateful<gpui::Div> {
    let area = div().id(id).h_full().min_w(px(0.));
    if !client_controls(window) {
        return area;
    }
    if cfg!(target_os = "windows") {
        return area.window_control_area(WindowControlArea::Drag);
    }
    area.on_mouse_down(MouseButton::Left, |event, window, _| {
        if event.click_count == 2 {
            window.zoom_window();
        } else {
            window.start_window_move();
        }
    })
    .on_mouse_down(MouseButton::Right, |event, window, _| {
        window.show_window_menu(event.position);
    })
}

pub(crate) fn buttons(window: &Window, cx: &App) -> gpui::Div {
    let colors = Theme::global(cx).colors;
    let button = |id, area| {
        Button::new(id)
            .ghost()
            .icon_only()
            .size(px(32.))
            .p_0()
            .when(cfg!(target_os = "windows"), |button| {
                button.window_control_area(area)
            })
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .child(
            button("window-minimize", WindowControlArea::Min)
                .tooltip(tr("window.minimize"))
                .child(div().w(px(10.)).h(px(1.)).bg(colors.foreground))
                .on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            button("window-maximize", WindowControlArea::Max)
                .tooltip(if window.is_maximized() {
                    tr("window.restore")
                } else {
                    tr("window.maximize")
                })
                .child(if window.is_maximized() {
                    server_icons::action_icon(server_icons::COPY)
                        .size(px(14.))
                        .into_any_element()
                } else {
                    div()
                        .size(px(10.))
                        .border_1()
                        .border_color(colors.foreground)
                        .into_any_element()
                })
                .on_click(|_, window, _| window.zoom_window()),
        )
        .child(
            button("window-close", WindowControlArea::Close)
                .tooltip(tr("window.close_to_tray"))
                .child(server_icons::action_icon(server_icons::CLOSE).size(px(14.)))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(CloseToTray), cx)),
        )
}

pub(crate) const HEIGHT: f32 = 34.;

/// Equal side reservations keep the title centered in the *window*, not in
/// the space left over by asymmetric controls. Each blank region is draggable.
pub(crate) fn bar(
    window: &Window,
    cx: &App,
    left: Option<AnyElement>,
    title: AnyElement,
    right: Option<AnyElement>,
) -> gpui::Div {
    let colors = Theme::global(cx).colors;
    let controls = client_controls(window);
    let reserve: f32 = if controls { 132. } else { 64. };
    let side = reserve.min(f32::from(window.viewport_size().width) / 2.);
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(HEIGHT))
        .bg(crate::appearance::themes::surface(
            crate::appearance::themes::Surface::Toolbar, cx,
        ))
        .border_b_1()
        .border_color(colors.border)
        .child(div().flex().items_center().h_full().w(px(side)).flex_shrink_0()
            .children(left)
            .child(drag_area(window, "title-drag-left").flex_1()))
        .child(drag_area(window, "title-drag-center")
            .flex_1().flex().items_center().justify_center().overflow_hidden()
            .child(title))
        .child(div().flex().items_center().h_full().w(px(side)).flex_shrink_0()
            .child(drag_area(window, "title-drag-right").flex_1())
            .children(right)
            .when(controls, |row| row.child(buttons(window, cx))))
}

pub(crate) fn login_bar(window: &Window, cx: &App) -> gpui::Div {
    bar(window, cx, None, div().truncate().text_sm().child(PRODUCT_NAME).into_any_element(), None)
}


pub(crate) fn resize_handles(window: &Window) -> Vec<gpui::Stateful<gpui::Div>> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return Vec::new();
    };
    if !cfg!(target_os = "linux") || window.is_maximized() || window.is_fullscreen() {
        return Vec::new();
    }
    let grip = px(5.);
    use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
    [
        (Top, !tiling.top, CursorStyle::ResizeUpDown),
        (Bottom, !tiling.bottom, CursorStyle::ResizeUpDown),
        (Left, !tiling.left, CursorStyle::ResizeLeftRight),
        (Right, !tiling.right, CursorStyle::ResizeLeftRight),
        (
            TopLeft,
            !(tiling.top || tiling.left),
            CursorStyle::ResizeUpLeftDownRight,
        ),
        (
            TopRight,
            !(tiling.top || tiling.right),
            CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            BottomLeft,
            !(tiling.bottom || tiling.left),
            CursorStyle::ResizeUpRightDownLeft,
        ),
        (
            BottomRight,
            !(tiling.bottom || tiling.right),
            CursorStyle::ResizeUpLeftDownRight,
        ),
    ]
    .into_iter()
    .enumerate()
    .filter(|(_, (_, visible, _))| *visible)
    .map(|(index, (edge, _, cursor))| {
        let handle = div()
            .id(("window-resize", index))
            .absolute()
            .cursor(cursor)
            .occlude();
        let handle = match edge {
            Top => handle.top_0().left(grip).right(grip).h(grip),
            Bottom => handle.bottom_0().left(grip).right(grip).h(grip),
            Left => handle.left_0().top(grip).bottom(grip).w(grip),
            Right => handle.right_0().top(grip).bottom(grip).w(grip),
            TopLeft => handle.top_0().left_0().size(grip),
            TopRight => handle.top_0().right_0().size(grip),
            BottomLeft => handle.bottom_0().left_0().size(grip),
            BottomRight => handle.bottom_0().right_0().size(grip),
        };
        handle.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
    })
    .collect()
}
