//! Local-only samples: this surface never sends messages or edits account data.
use super::*;
use crate::{
    server_icons::{action_icon, EDIT, SETTINGS},
    ui::{
        controls::{self as ui, Field, State},
        menu::{Item, Menu},
        popup::{Kind, Style},
    },
};
use gpui::{DismissEvent, Focusable, Subscription};
use themes::PreviewStyle;

#[derive(Default)]
pub(super) struct Bench {
    pub state: State,
    pub checked: bool,
    pub tab: usize,
    pub clicks: u64,
    pub menu_open: bool,
    assets: Option<Assets>,
}
/// A local test surface: the same Motion and controls as the application,
/// with a fixed preview area so testing cannot resize the whole workshop.
#[derive(Default)]
struct MotionPreview {
    motion: Option<crate::ui::motion::Motion>,
    checked: bool,
    appearance: Option<PreviewStyle>,
}

impl MotionPreview {
    fn set_preview_style(&mut self, style: &PreviewStyle, cx: &mut Context<Self>) {
        if self.appearance.as_ref() != Some(style) {
            self.appearance = Some(style.clone());
            cx.notify();
        }
    }
}
impl gpui::Render for MotionPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::{appearance::themes::MotionKind, ui::motion::{modal_scale, Motion}};
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let open = self.motion.as_ref().is_some_and(|motion| !motion.closing());
        let progress = self.motion.as_ref().map_or(0., |motion| {
            if animated { motion.frame(window, cx.entity_id()) } else if open { 1. } else { 0. }
        });
        let Some(style) = self.appearance.as_ref() else { return div(); };
        let radius = style.radius();
        let large_radius = px(f32::from(style.document.geometry.large_radius));
        div().w_full().min_w(px(0.)).flex().flex_col().gap_3().text_color(style.color("text")).text_size(style.font())
            .child(div().text_sm().text_color(style.color("muted")).child(tr("themes.motion.preview_help")))
            .child(ui::toggle_with_style("motion-preview-switch", tr("themes.motion.sample_switch"), self.checked, cx, Some(style))
                .on_click(cx.listener(|view, _, _, cx| { view.checked = !view.checked; cx.notify(); })))
            .child(ui::Button::new("motion-preview-window").preview_style(style).label(tr(if open { "themes.motion.close_example" } else { "themes.motion.open_example" }))
                .on_click(cx.listener(|view, _, _, cx| {
                    let animated = cx.global::<AppearancePreferences>().options.animate_modals;
                    let Some(style) = view.appearance.as_ref() else { return; };
                    let enter = style.duration(MotionKind::Modals, 165);
                    let exit = style.duration(MotionKind::Modals, 135);
                    if let Some(motion) = view.motion.as_mut() {
                        motion.set_timings(enter, exit);
                        if motion.closing() { motion.reopen(animated); } else { let _ = motion.close(animated); }
                    } else { view.motion = Some(Motion::new(animated, enter, exit)); }
                    cx.notify();
                })))
            .child(div().w_full().h(px(128.)).flex_shrink_0().flex().items_center().justify_center()
                .rounded(radius).border_1().border_color(style.color("border")).bg(style.color("background")).overflow_hidden()
                .when(progress > 0., |area| area.child(div().p_3().mx_2().rounded(large_radius)
                    .bg(style.color("panel")).text_color(style.color("text")).border_1().border_color(style.color("border"))
                    .paint_transition(modal_scale(progress), progress)
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("themes.motion.sample_title")))
                    .child(div().text_xs().child(tr("themes.motion.sample_body"))))))
    }
}

struct Assets {
    fields: [Entity<InputState>; 3],
    profile: Entity<super::super::modals::ProfileCard>,
    menu: Entity<Menu>,
    motion_preview: Entity<MotionPreview>,
    _dismiss: Subscription,
    _input: Subscription,
    _profile: Subscription,
    language: crate::locale::Language,
}
impl Workspace {
    pub(super) fn ensure_workbench(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .theme_workshop
            .bench
            .assets
            .as_ref()
            .is_some_and(|assets| assets.language == crate::locale::current_language())
        {
            return;
        }
        let fields = [
            tr("themes.type_something"),
            tr("themes.disabled_field"),
            tr("themes.invalid_value"),
        ]
        .map(|value| cx.new(|cx| InputState::new(window, cx).default_value(value)));
        let profile=cx.new(|_|{
            let mut card=super::super::modals::ProfileCard::new("Postline".into());
            card.result=Some(Ok(serde_json::from_value(serde_json::json!({"username":"postline","globalName":"Postline","bio":tr("themes.sample_profile"),"status":"online"})).unwrap()));
            card.compact_user=Some("preview".into());
            card
        });
        let weak = cx.weak_entity();
        let action = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
            let _ = weak.update(cx, |view, cx| {
                view.theme_workshop.bench.clicks += 1;
                cx.notify();
            });
        };
        let child = Menu::build(window, cx, |menu, _, _| {
            menu.inline().item(Item::new(tr("themes.sample_action")).symbol(crate::server_icons::CHAT).on_click(action))
        });
        let weak = cx.weak_entity();
        let menu = Menu::build(window, cx, |menu, _, _| {
            menu.inline()
                .item(
                    Item::new(tr("common.edit"))
                        .icon(action_icon(EDIT))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.theme_workshop.bench.clicks += 1;
                                cx.notify();
                            });
                        }),
                )
                .item(Item::new(tr("themes.checked_item")).symbol(crate::server_icons::EYE).checked(true))
                .item(Item::new(tr("themes.unavailable")).symbol(crate::server_icons::SHIELD).disabled(true))
                .item(Item::submenu(tr("themes.more"), child))
                .separator()
                .item(Item::new(tr("common.delete_2")).danger(true))
        });
        let dismiss = cx.subscribe_in(&menu, window, |view, _, _: &DismissEvent, window, cx| {
            view.theme_workshop.bench.menu_open = false;
            if let Some(modal) = &view.modal {
                modal.focus.focus(window);
            }
            cx.notify();
        });
        let input = cx.subscribe(&fields[0], |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let profile_action = cx.subscribe(
            &profile,
            |view, _, _: &super::super::modals::OpenFullProfile, cx| {
                view.theme_workshop.bench.clicks += 1;
                cx.notify();
            },
        );
        let motion_preview = cx.new(|_| MotionPreview::default());
        self.theme_workshop.bench.assets = Some(Assets {
            fields,
            profile,
            menu,
            motion_preview,
            _dismiss: dismiss,
            _input: input,
            _profile: profile_action,
            language: crate::locale::current_language(),
        });
    }

    pub(super) fn motion_preview(&self, style: &PreviewStyle, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(assets) = &self.theme_workshop.bench.assets else { return div().into_any_element(); };
        assets.motion_preview.update(cx, |preview, cx| preview.set_preview_style(style, cx));
        div().w_full().min_w(px(0.)).child(assets.motion_preview.clone()).into_any_element()
    }

    pub(super) fn workbench_body(&self, style: &PreviewStyle, cx: &mut Context<Self>) -> gpui::AnyElement {
        let bench = &self.theme_workshop.bench;
        let Some(assets) = &bench.assets else {
            return div().into_any_element();
        };
        let section = self.theme_workshop.section;
        if section == Section::Menus {
            assets.menu.update(cx, |menu, cx| menu.set_preview_style(style, cx));
            return div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(ui::Button::new("bench-menu-toggle")
                    .preview_style(style)
                    .ghost()
                    .label(tr("themes.try_the_menu"))
                    .selected(bench.menu_open)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.theme_workshop.bench.menu_open = !view.theme_workshop.bench.menu_open;
                        if view.theme_workshop.bench.menu_open {
                            if let Some(assets) = &view.theme_workshop.bench.assets {
                                assets.menu.focus_handle(cx).focus(window);
                            }
                        }
                        cx.notify();
                    })))
                .when(bench.menu_open, |preview| preview.child(assets.menu.clone()))
                .into_any_element();
        }
        if section == Section::Popovers {
            assets.profile.update(cx, |profile, cx| profile.set_preview_style(style, cx));
            let popup = Style::for_preview(Kind::Popover, style);
            return popup.shell("bench-profile")
                .debug_selector(|| "bench-profile".into())
                .flex_shrink_0()
                .w(px(super::super::profiles::PROFILE_WIDTH))
                .max_w_full()
                .text_size(style.font())
                .overflow_hidden()
                .child(assets.profile.clone())
                .child(div().p(popup.padding).text_sm().child(tr("themes.about_me_sample_profile")))
                .into_any_element();
        }
        let state = bench.state;
        let sample = |id, label| ui::Button::new(id).preview_style(style).label(label).preview(state);
        let count = bench.clicks;
        let increment = cx.listener(|view: &mut Workspace, _, _, cx| {
            view.theme_workshop.bench.clicks += 1;
            cx.notify();
        });
        let invalid = assets.fields[0].read(cx).value().chars().count() > 24;
        let cases = [
            (State::Normal, tr("themes.normal")),
            (State::Hover, tr("themes.colors.hover")),
            (State::Pressed, tr("themes.pressed")),
            (State::Focus, tr("themes.focus")),
            (State::Disabled, tr("themes.disabled")),
            (State::Error, tr("themes.error")),
        ];
        // Samples share a narrow preview pane. Zero-basis flex columns can
        // collapse beside the profile, so retain full widths and natural heights.
        div().debug_selector(||"control-workbench".into()).min_w(px(0.)).w_full().flex_shrink_0().flex().flex_col().gap_4().text_color(style.color("text")).text_size(style.font())
            .child(controls::segmented_control("bench-states",cases.map(|(case,label)|(label,case==state)),cx,|index,button|button.on_click(cx.listener(move|view,_,_,cx|{view.theme_workshop.bench.state=cases[index].0;cx.notify();}))))
            .child(div().flex().flex_wrap().gap_2().items_center()
                .child(sample("bench-primary",tr("common.save")).primary().debug_selector(||"bench-primary".into()).on_click(increment))
                .child(sample("bench-secondary",tr("common.cancel")))
                .child(sample("bench-ghost",tr("themes.action")).ghost())
                .child(sample("bench-danger",tr("common.delete_2")).danger())
                .child(ui::Button::new("bench-icon").preview_style(style).ghost().icon_only().preview(state).child(action_icon(SETTINGS).size(px(18.))).tooltip(tr("common.settings")))
                .child(div().text_xs().text_color(style.color("muted")).child(crate::locale::tf!("themes.clicks", count = crate::locale::number(count as u64)))))
            .child(ui::toggle_with_style("bench-toggle",tr("themes.a_switch_with_a_long_label_text_wraps_and_the_entire_row_stays_clickable"),bench.checked,cx,Some(style))
                .preview(state).debug_selector(||"bench-toggle".into()).on_click(cx.listener(|view,_,_,cx|{view.theme_workshop.bench.checked=!view.theme_workshop.bench.checked;cx.notify();})))
            .child(div().flex().flex_wrap().gap_1().overflow_hidden()
                .p(px(4.).max(px(crate::ui::corner_inset(f32::from(style.radius())))))
                .bg(style.color("panel")).rounded(style.radius())
                .children([tr("themes.overview"),tr("common.members"),tr("common.permissions_2")].into_iter().enumerate().map(|(index, label)|
                    ui::Button::new(("bench-tabs", index)).preview_style(style).label(label).ghost().selected(bench.tab == index)
                        .on_click(cx.listener(move |view,_,_,cx| { view.theme_workshop.bench.tab=index; cx.notify(); })))))
            .child(div().w_full().min_w(px(0.)).flex_shrink_0().flex().flex_col().gap_3()
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[0]).preview_style(style).label(tr("themes.text_field")).hint(tr("themes.up_to_24_characters_type_here_and_navigate_with_tab")).preview(state)
                    .when(invalid,|field|field.error(tr("themes.use_at_most_24_characters")))))
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[1]).preview_style(style).label(tr("themes.disabled_field")).disabled(true)))
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[2]).preview_style(style).label(tr("themes.validation")).error(tr("themes.example_validation_message")))))
            .into_any_element()
    }

    pub(super) fn theme_layout_preview(
        &self,
        document: &Document,
        dark: bool,
        viewport_width: f32,
    ) -> gpui::Div {
        super::preview_scene::layout_scenes(document, dark, viewport_width)
    }
}
