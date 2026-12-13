//! Context-independent menu model and renderer. Callers supply actions; the
//! component owns focus, keyboard navigation, submenus and themed geometry.
use super::{
    motion::Motion,
    popup::{Kind, Style},
};
use gpui::{
    actions, div, prelude::*, px, App, Bounds, ClickEvent, Context, Corner, DismissEvent, Entity,
    EventEmitter, FocusHandle, Focusable, KeyBinding, Pixels, Render, SharedString, WeakEntity,
    Window,
};
use gpui_component::{slider::{Slider, SliderEvent, SliderState, SliderValue}, Icon, Theme};
use crate::appearance::themes::{MotionKind, PreviewStyle};
use std::rc::Rc;

actions!(
    postline_menu,
    [Up, Down, OpenSubmenu, Back, Activate, Dismiss]
);
const CONTEXT: &str = "PostlineMenu";
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", Up, Some(CONTEXT)),
        KeyBinding::new("down", Down, Some(CONTEXT)),
        KeyBinding::new("right", OpenSubmenu, Some(CONTEXT)),
        KeyBinding::new("left", Back, Some(CONTEXT)),
        KeyBinding::new("enter", Activate, Some(CONTEXT)),
        KeyBinding::new("space", Activate, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
    ]);
}
type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
#[derive(Clone)]
pub(crate) struct Item {
    label: SharedString,
    icon: Option<Icon>,
    disabled: bool,
    checked: bool,
    danger: bool,
    shortcut: Option<SharedString>,
    handler: Option<Handler>,
    submenu: Option<Entity<Menu>>,
    separator: bool,
    heading: bool,
    slider: Option<Entity<SliderState>>,
}
impl Item {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            disabled: false,
            checked: false,
            danger: false,
            shortcut: None,
            handler: None,
            submenu: None,
            separator: false,
            heading: false,
            slider: None,
        }
    }
    pub fn submenu(label: impl Into<SharedString>, menu: Entity<Menu>) -> Self {
        Self {
            submenu: Some(menu),
            ..Self::new(label)
        }
    }
    pub fn label(label: impl Into<SharedString>) -> Self {
        Self {
            heading: true,
            ..Self::new(label)
        }
    }
    /// An embedded control is not a menu action and must never dismiss the menu.
    pub fn slider(label: impl Into<SharedString>, state: Entity<SliderState>) -> Self {
        Self { slider: Some(state), ..Self::new(label) }
    }
    pub fn separator() -> Self {
        Self {
            separator: true,
            ..Self::new("")
        }
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
    pub fn shortcut(mut self, label: impl Into<SharedString>) -> Self {
        self.shortcut = Some(label.into());
        self
    }
    pub fn symbol(self, path: &'static str) -> Self {
        self.icon(crate::server_icons::action_icon(path))
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.handler = Some(Rc::new(f));
        self
    }
    fn selectable(&self) -> bool {
        !self.disabled && !self.separator && !self.heading
    }
    fn enabled(&self) -> bool {
        self.selectable() && self.slider.is_none()
    }
}
pub(crate) struct Menu {
    focus: FocusHandle,
    items: Vec<Item>,
    selected: Option<usize>,
    opened: Option<usize>,
    child_generation: u64,
    parent: Option<WeakEntity<Menu>>,
    bounds: Bounds<Pixels>,
    rows: Vec<Bounds<Pixels>>,
    min_width: Pixels,
    max_width: Pixels,
    inline: bool,
    motion: Option<Motion>,
    preview_style: Option<PreviewStyle>,
    outside_press: Option<gpui::Point<Pixels>>,
}
impl gpui::prelude::FluentBuilder for Menu {}
impl Menu {
    pub fn build(
        window: &mut Window,
        cx: &mut App,
        build: impl FnOnce(Self, &mut Window, &mut Context<Self>) -> Self,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let menu = build(
                Self {
                    focus: cx.focus_handle(),
                    items: vec![],
                    selected: None,
                    opened: None,
                    child_generation: 0,
                    parent: None,
                    bounds: Bounds::default(),
                    rows: vec![],
                    min_width: px(232.),
                    max_width: px(360.),
                    inline: false,
                    motion: None,
                    preview_style: None,
                    outside_press: None,
                },
                window,
                cx,
            );
            for slider in menu.items.iter().filter_map(|item| item.slider.as_ref()) {
                cx.observe(slider, |_, _, cx| cx.notify()).detach();
            }
            menu
        })
    }
    /// Embedded sample/editor surface; popup hosts use the default fixed width.
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }
    /// Only embedded workshop menus receive an explicit appearance.
    pub fn set_preview_style(&mut self, style: &PreviewStyle, cx: &mut Context<Self>) {
        if self.preview_style.as_ref() == Some(style) { return; }
        self.preview_style = Some(style.clone());
        for child in self.items.iter().filter_map(|item| item.submenu.clone()) {
            child.update(cx, |child, cx| child.set_preview_style(style, cx));
        }
        cx.notify();
    }
    fn appearance(&self, cx: &App) -> Style {
        self.preview_style.as_ref().map_or_else(|| Style::get(Kind::Menu, cx), |p| Style::for_preview(Kind::Menu, p))
    }
    pub fn min_w(mut self, width: Pixels) -> Self {
        self.min_width = width;
        self
    }
    pub fn item(mut self, item: Item) -> Self {
        self.items.push(item);
        self.rows.push(Bounds::default());
        self
    }
    pub fn separator(self) -> Self {
        self.item(Item::separator())
    }
    fn contains(&self, position: &gpui::Point<Pixels>, cx: &App) -> bool {
        self.bounds.contains(position)
            || self
                .opened
                .and_then(|ix| self.items.get(ix)?.submenu.as_ref())
                .is_some_and(|child| child.read(cx).contains(position, cx))
    }
    fn ancestor_contains(&self, position: &gpui::Point<Pixels>, cx: &App) -> bool {
        self.parent
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|parent| {
                let parent = parent.read(cx);
                parent.bounds.contains(position) || parent.ancestor_contains(position, cx)
            })
    }
    fn emit_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade) {
            parent.update(cx, |parent, cx| parent.emit_dismiss(window, cx));
        } else {
            cx.emit(DismissEvent);
        }
    }

    pub(crate) fn outside_press(&self) -> Option<gpui::Point<Pixels>> {
        self.outside_press
    }

    fn dismiss_from_outside(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade) {
            parent.update(cx, |parent, cx| parent.dismiss_from_outside(position, cx));
        } else {
            self.outside_press = Some(position);
            cx.emit(DismissEvent);
        }
    }
    fn open_child(&mut self, ix: usize, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(child) = self
            .items
            .get(ix)
            .filter(|item| item.enabled())
            .and_then(|item| item.submenu.clone())
        else {
            return;
        };
        if self.opened == Some(ix) && child.read(cx).motion.as_ref().is_some_and(Motion::closing) {
            self.child_generation += 1;
            let animated = cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals;
            child.update(cx, |child, cx| {
                if let Some(motion) = child.motion.as_mut() {
                    motion.reopen(animated);
                }
                cx.notify();
            });
        } else if self.opened != Some(ix) {
            self.opened = Some(ix);
            self.child_generation += 1;
            let parent = cx.entity().downgrade();
            let style = self.appearance(cx);
            let animated = cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals;
            let motion = self.preview_style.as_ref().map_or_else(|| style.motion(cx), |preview| {
                Motion::new(animated, preview.duration(MotionKind::Popups, u64::from(style.enter_ms)),
                    preview.duration(MotionKind::Popups, u64::from(style.exit_ms)))
            });
            child.update(cx, |child, cx| {
                child.parent = Some(parent);
                child.motion = Some(motion);
                child.opened = None;
                child.selected = None;
                cx.notify();
            });
        }
        if focus {
            child.focus_handle(cx).focus(window);
            child.update(cx, |child, cx| child.step(1, cx));
        }
        cx.notify();
    }
    fn close_child(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.opened else {
            return;
        };
        let Some(child) = self.items[ix].submenu.clone() else {
            return;
        };
        if child.read(cx).motion.as_ref().is_some_and(Motion::closing) {
            return;
        }
        let animated = cx
            .global::<crate::appearance::AppearancePreferences>()
            .options
            .animate_modals;
        let duration = child.update(cx, |child, cx| {
            if child.focus.contains_focused(window, cx) {
                self.focus.focus(window);
            }
            child
                .motion
                .as_mut()
                .and_then(|motion| motion.close(animated))
        });
        if let Some(duration) = duration {
            let generation = self.child_generation;
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(duration).await;
                let _ = view.update(cx, |view, cx| {
                    if view.opened == Some(ix)
                        && view.child_generation == generation
                        && child.read(cx).motion.as_ref().is_some_and(Motion::closing)
                    {
                        view.opened = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.opened = None;
        }
        cx.notify();
    }
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.items.len();
        if count == 0 {
            return;
        }
        let start = self
            .selected
            .map(|ix| ix as isize)
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        for step in 1..=count {
            let ix = (start + delta * step as isize).rem_euclid(count as isize) as usize;
            if self.items[ix].selectable() {
                self.selected = Some(ix);
                break;
            }
        }
        cx.notify();
    }
    // Left/right adjust an embedded percent slider without invoking a menu action.
    fn adjust_selected_slider(&self, delta: f32, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(slider) = self.selected.and_then(|ix| self.items.get(ix))
            .filter(|item| item.selectable()).and_then(|item| item.slider.as_ref()) else { return false; };
        let SliderValue::Single(current) = slider.read(cx).value() else { return true; };
        let value = (current + delta).clamp(0., 100.);
        if value != current {
            slider.update(cx, |slider, cx| {
                slider.set_value(value, window, cx);
                cx.emit(SliderEvent::Change(SliderValue::Single(value)));
            });
        }
        true
    }
    fn activate(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.items.get(ix).filter(|item| item.enabled()).cloned() else {
            return;
        };
        if item.submenu.is_some() {
            self.open_child(ix, true, window, cx);
            return;
        }
        self.emit_dismiss(window, cx);
        if let Some(handler) = item.handler {
            handler(event, window, cx);
        }
    }
}
impl EventEmitter<DismissEvent> for Menu {}
impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = self.appearance(cx);
        let colors = Theme::global(cx).colors;
        let preview = self.preview_style.as_ref();
        let muted = preview.map_or(colors.muted_foreground, |p| p.color("muted"));
        let danger = preview.map_or(colors.danger, |p| p.color("danger"));
        let font = preview.map(PreviewStyle::font);
        let transition_ms = preview.map_or_else(|| super::controls::microinteraction_ms(cx), |p| {
            if cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals { p.duration(MotionKind::Controls, 90) as u16 } else { 0 }
        });
        let progress = self
            .motion
            .as_ref()
            .map(|motion| motion.frame(window, cx.entity_id()))
            .unwrap_or(1.);
        let closing = self.motion.as_ref().is_some_and(Motion::closing);
        let weak = cx.weak_entity();
        let mut body = style
            .shell("context-menu")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .debug_selector(|| "context-menu".into())
            .w(self
                .min_width
                .min((window.viewport_size().width - px(16.)).max(px(0.))))
            .max_w(self.max_width.min(window.viewport_size().width - px(16.)))
            .when(self.inline, |body| body.w_full().min_w(px(0.)).max_w_full())
            .when_some(font, |body, font| body.text_size(font))
            .paint_transition(crate::ui::motion::popup_scale(progress), progress)
            .top(px(-style.offset * (1. - progress)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &OpenSubmenu, window, cx| {
                if !this.adjust_selected_slider(1., window, cx) {
                    if let Some(ix) = this.selected {
                        this.open_child(ix, true, window, cx);
                    }
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| {
                if this.adjust_selected_slider(-1., window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if let Some(parent) = this.parent.as_ref().and_then(WeakEntity::upgrade) {
                    // Release the child's event lease before updating its parent.
                    window.defer(cx, move |window, cx| {
                        parent.update(cx, |parent, cx| parent.close_child(window, cx));
                    });
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &Activate, window, cx| {
                if let Some(ix) = this.selected {
                    this.activate(ix, &ClickEvent::default(), window, cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                this.emit_dismiss(window, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if !this.contains(&event.position, cx) {
                        if this.ancestor_contains(&event.position, cx) {
                            return;
                        }
                        this.dismiss_from_outside(event.position, cx);
                    }
                }),
            )
            .child(
                div()
                    .id("context-menu-items")
                    // Leave the inset outside the scroll mask, so a partially
                    // visible highlighted row cannot paint over a rounded corner.
                    .max_h((window.viewport_size().height - px(32.) - style.padding * 2.).max(px(0.)))
                    .my(style.padding)
                    .px(style.padding)
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(
                        self.items
                            .iter()
                            .cloned()
                            .enumerate()
                            .filter(|(ix, item)| !(item.separator && *ix + 1 == self.items.len()))
                            .map(|(ix, item)| {
                                if item.separator {
                                    return div()
                                        .h(px(1.))
                                        .my_1()
                                        .bg(style.border)
                                        .into_any_element();
                                }
                                if let Some(slider) = item.slider.as_ref() {
                                    let percent = match slider.read(cx).value() {
                                        SliderValue::Single(value) => value.round().clamp(0., 100.) as u8,
                                        _ => 0,
                                    };
                                    let mut row = div()
                                        .id(("menu-slider", ix))
                                        .w_full().min_w(px(0.)).px_2().py_2()
                                        .flex().flex_col().gap_1()
                                        .rounded(style.radius)
                                        .when(self.selected == Some(ix), |row| row.bg(style.highlight))
                                        .capture_any_mouse_down(cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                            if event.button == gpui::MouseButton::Left {
                                                this.selected = Some(ix);
                                                this.focus.focus(window);
                                                this.close_child(window, cx);
                                                cx.notify();
                                            }
                                        }))
                                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(div().flex().items_center().gap_2().text_sm()
                                            .children(item.icon.map(|icon| icon.size(px(16.))))
                                            .child(div().flex_1().min_w(px(0.)).child(item.label))
                                            .child(div().flex_shrink_0().text_xs().text_color(muted).child(format!("{percent}%"))))
                                        // The thumb extends past the track at 0 and 100.
                                        .child(div().w_full().px(px(8.)).child(
                                            Slider::new(slider).horizontal().w_full().rounded(style.radius),
                                        ));
                                    row.interactivity().on_any_mouse_up(|_, _, cx| cx.stop_propagation());
                                    return row.into_any_element();
                                }
                                if item.heading {
                                    return div()
                                        .px_2()
                                        .py_1()
                                        .text_xs()
                                        .when_some(font, |row, font| row.text_size(font * 0.75))
                                        .text_color(muted)
                                        .child(item.label)
                                        .into_any_element();
                                }
                                let selected = self.selected == Some(ix);
                                let enabled = item.enabled();
                                let submenu = item.submenu.is_some();
                                let weak = weak.clone();
                                div()
                                    .id(("menu-item", ix))
                                    .background_transition(if enabled { transition_ms } else { 0 })
                                    .debug_selector(move || format!("menu-item-{ix}"))
                                    .relative()
                                    .min_w(px(0.))
                                    .min_h(style.row_height)
                                    .px_2()
                                    .py_1()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .rounded(style.radius.min(px(8.)))
                                    .text_sm()
                                    .when_some(font, |row, font| row.text_size(font))
                                    .when(enabled, |row| row.cursor_pointer())
                                    .when(!enabled, |row| row.opacity(0.45))
                                    .when(selected, |row| row.bg(style.highlight))
                                    .when(item.danger, |row| row.text_color(danger))
                                    .child(div().size(px(18.)).flex_shrink_0().flex().items_center().justify_center()
                                        .child(item.icon.unwrap_or_else(|| crate::server_icons::action_icon(
                                            if item.danger { crate::server_icons::TRASH } else { crate::server_icons::MORE }
                                        )).size(px(16.))))
                                    .child(
                                        div().flex_1().min_w(px(0.)).truncate().child(item.label),
                                    )
                                    .when(item.checked, |row| row.child(
                                        crate::server_icons::action_icon(crate::server_icons::CHECK).size(px(15.))
                                    ))
                                    .children(item.shortcut.map(|text| {
                                        div()
                                            .text_xs()
                                            .when_some(font, |row, font| row.text_size(font * 0.75))
                                            .text_color(muted)
                                            .child(text)
                                    }))
                                    .when(submenu, |row| {
                                        row.child(div().flex_shrink_0().child("›"))
                                    })
                                    .on_hover(cx.listener(move |this, hovered, window, cx| {
                                        if *hovered && enabled {
                                            this.focus.focus(window);
                                            this.selected = Some(ix);
                                            if submenu {
                                                this.open_child(ix, false, window, cx);
                                            } else {
                                                this.close_child(window, cx);
                                            }
                                            cx.notify();
                                        }
                                    }))
                                    .on_click(cx.listener(move |this, event, window, cx| {
                                        this.activate(ix, event, window, cx)
                                    }))
                                    .child(
                                        gpui::canvas(
                                            move |bounds, _, cx| {
                                                let _ = weak
                                                    .update(cx, |this, _| this.rows[ix] = bounds);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .into_any_element()
                            }),
                    ),
            )
            .child(
                gpui::canvas(
                    {
                        let weak = cx.weak_entity();
                        move |bounds, _, cx| {
                            let _ = weak.update(cx, |this, _| this.bounds = bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        // Clip the item viewport only. Submenus extend outside the parent shell.
        if let Some((ix, child)) = self
            .opened
            .and_then(|ix| Some((ix, self.items[ix].submenu.clone()?)))
        {
            let row = self.rows[ix];
            let left =
                row.right() + child.read(cx).min_width > window.viewport_size().width - px(8.);
            let (position, corner) = if left {
                (row.origin, Corner::TopRight)
            } else {
                (row.top_right(), Corner::TopLeft)
            };
            body = if self.inline && preview.is_some() {
                body.child(div().px(style.padding).pb(style.padding).child(child))
            } else {
                body.child(style.place(child, position, corner, 1.))
            };
        }
        body.when(closing, |body| {
            body.child(div().absolute().inset_0().occlude())
        })
    }
}
