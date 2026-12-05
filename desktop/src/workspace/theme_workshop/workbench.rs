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
}

impl gpui::Render for MotionPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::{appearance::themes::MotionKind, ui::motion::{duration_ms, modal_scale, Motion}};
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let open = self.motion.as_ref().is_some_and(|motion| !motion.closing());
        let progress = self.motion.as_ref().map_or(0., |motion| {
            if animated { motion.frame(window, cx.entity_id()) } else if open { 1. } else { 0. }
        });
        let colors = Theme::global(cx).colors;
        let radius = Theme::global(cx).radius;
        let large_radius = Theme::global(cx).radius_lg;
        div().w_full().min_w(px(0.)).flex().flex_col().gap_3()
            .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.motion.preview_help")))
            .child(ui::toggle("motion-preview-switch", tr("themes.motion.sample_switch"), self.checked, cx)
                .on_click(cx.listener(|view, _, _, cx| { view.checked = !view.checked; cx.notify(); })))
            .child(ui::Button::new("motion-preview-window").label(tr(if open { "themes.motion.close_example" } else { "themes.motion.open_example" }))
                .on_click(cx.listener(|view, _, _, cx| {
                    let animated = cx.global::<AppearancePreferences>().options.animate_modals;
                    let enter = duration_ms(cx, MotionKind::Modals, 165);
                    let exit = duration_ms(cx, MotionKind::Modals, 135);
                    if let Some(motion) = view.motion.as_mut() {
                        motion.set_timings(enter, exit);
                        if motion.closing() { motion.reopen(animated); } else { let _ = motion.close(animated); }
                    } else { view.motion = Some(Motion::new(animated, enter, exit)); }
                    cx.notify();
                })))
            .child(div().w_full().h(px(128.)).flex_shrink_0().flex().items_center().justify_center()
                .rounded(radius).border_1().border_color(colors.border).bg(colors.background).overflow_hidden()
                .when(progress > 0., |area| area.child(div().p_3().mx_2().rounded(large_radius)
                    .bg(colors.popover).text_color(colors.popover_foreground).border_1().border_color(colors.border)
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
            card.result=Some(Ok(serde_json::from_value(serde_json::json!({"username":"postline","globalName":"Postline","discriminator":"0000","bio":tr("themes.sample_profile"),"status":"online"})).unwrap()));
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
            menu.item(Item::new(tr("themes.sample_action")).on_click(action))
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
                .item(Item::new(tr("themes.checked_item")).checked(true))
                .item(Item::new(tr("themes.unavailable")).disabled(true))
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

    pub(super) fn motion_preview(&self, _cx: &mut Context<Self>) -> gpui::AnyElement {
        div().w_full().min_w(px(0.)).children(self.theme_workshop.bench.assets.as_ref().map(|assets| assets.motion_preview.clone())).into_any_element()
    }

    pub(super) fn workbench_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let bench = &self.theme_workshop.bench;
        let Some(assets) = &bench.assets else {
            return div().into_any_element();
        };
        let colors = Theme::global(cx).colors;
        let section = self.theme_workshop.section;
        if section == Section::Menus {
            return div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(ui::Button::new("bench-menu-toggle")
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
            let popup = Style::get(Kind::Popover, cx);
            return popup.shell("bench-profile")
                .debug_selector(|| "bench-profile".into())
                .flex_shrink_0()
                .w(px(super::super::profiles::PROFILE_WIDTH))
                .max_w_full()
                .overflow_hidden()
                .child(assets.profile.clone())
                .child(div().p(popup.padding).text_sm().child(tr("themes.about_me_sample_profile")))
                .into_any_element();
        }
        let state = bench.state;
        let sample = |id, label| ui::Button::new(id).label(label).preview(state);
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
        div().debug_selector(||"control-workbench".into()).min_w(px(0.)).w_full().flex_shrink_0().flex().flex_col().gap_4()
            .child(controls::segmented_control("bench-states",cases.map(|(case,label)|(label,case==state)),cx,|index,button|button.on_click(cx.listener(move|view,_,_,cx|{view.theme_workshop.bench.state=cases[index].0;cx.notify();}))))
            .child(div().flex().flex_wrap().gap_2().items_center()
                .child(sample("bench-primary",tr("common.save")).primary().debug_selector(||"bench-primary".into()).on_click(increment))
                .child(sample("bench-secondary",tr("common.cancel")))
                .child(sample("bench-ghost",tr("themes.action")).ghost())
                .child(sample("bench-danger",tr("common.delete_2")).danger())
                .child(ui::Button::new("bench-icon").ghost().icon_only().preview(state).child(action_icon(SETTINGS).size(px(18.))).tooltip(tr("common.settings")))
                .child(div().text_xs().text_color(colors.muted_foreground).child(crate::locale::tf!("themes.clicks", count = crate::locale::number(count as u64)))))
            .child(ui::toggle("bench-toggle",tr("themes.a_switch_with_a_long_label_text_wraps_and_the_entire_row_stays_clickable"),bench.checked,cx)
                .preview(state).debug_selector(||"bench-toggle".into()).on_click(cx.listener(|view,_,_,cx|{view.theme_workshop.bench.checked=!view.theme_workshop.bench.checked;cx.notify();})))
            .child(controls::segmented_control("bench-tabs",[(tr("themes.overview"),bench.tab==0),(tr("common.members"),bench.tab==1),(tr("common.permissions_2"),bench.tab==2)],cx,|index,button|button.on_click(cx.listener(move|view,_,_,cx|{view.theme_workshop.bench.tab=index;cx.notify();}))))
            .child(div().w_full().min_w(px(0.)).flex_shrink_0().flex().flex_col().gap_3()
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[0]).label(tr("themes.text_field")).hint(tr("themes.up_to_24_characters_type_here_and_navigate_with_tab")).preview(state)
                    .when(invalid,|field|field.error(tr("themes.use_at_most_24_characters")))))
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[1]).label(tr("themes.disabled_field")).disabled(true)))
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().child(Field::new(&assets.fields[2]).label(tr("themes.validation")).error(tr("themes.example_validation_message")))))
            .into_any_element()
    }

    pub(super) fn theme_layout_preview(
        &self,
        document: &Document,
        dark: bool,
        viewport_width: f32,
    ) -> gpui::Div {
        use crate::appearance::themes::{columns, Column};
        use crate::workspace::panels::{PanelLayout, RAIL_WIDTH};

        let palette = document.palette(dark);
        let positions = document.layout.positions;
        let radius = px(document.geometry.radius.into());
        let frame_radius = px(document.geometry.frame_radius.unwrap_or(document.geometry.large_radius).into());
        let lines = || {
            [0.7, 0.5].map(|width| {
                div().h(px(4.)).w(gpui::relative(width)).rounded(radius).bg(palette.color("highlight"))
            })
        };
        let panel = |kind: Panel, width: f32| {
            div()
                .w(gpui::relative(width / viewport_width.max(1.)))
                .flex_shrink_0()
                .p_1()
                .rounded(radius)
                .bg(palette.color("panel"))
                .text_color(palette.color("text"))
                .text_size(px(11.))
                .child(div().truncate().child(panel_label(kind)))
        };
        let preview = |label, navigation, members, center_label, show_friends| {
            let widths = PanelLayout::for_window(viewport_width, document.layout.widths, navigation, members);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().child(label))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .min_h(px(80.))
                        .p_1()
                        .rounded(frame_radius)
                        .border_1()
                        .border_color(palette.color("border"))
                        .bg(palette.color("background"))
                        .children(columns(positions, members).into_iter().filter_map(|column| {
                            Some(match column {
                                Column::Navigation => panel(navigation, widths.left + RAIL_WIDTH),
                                Column::Members => panel(Panel::Members, widths.right),
                                Column::Center => div().flex_1().min_w(px(0.)).p_1().flex().flex_col().gap_1()
                                    .child(div().truncate().text_xs().text_color(palette.color("text")).child(center_label))
                                    .when(show_friends, |center| {
                                        center.children(lines().map(|line| {
                                            div().flex().gap_1().items_center().min_w(px(0.))
                                                .child(div().size(px(8.)).flex_shrink_0()
                                                    .rounded(radius.min(px(4.))).bg(palette.color("accent")))
                                                .child(line)
                                        }))
                                    })
                                    .when(!show_friends, |center| center.children(lines())),
                                Column::NavigationHandle | Column::MembersHandle => return None,
                            })
                        })),
                )
        };
        div().flex().flex_col().gap_4()
            .child(preview(
                tr("themes.preview_server_layout"),
                Panel::Channels,
                positions.members_at_width(viewport_width),
                tr("themes.message_preview"),
                false,
            ))
            .child(preview(
                tr("themes.preview_home_layout"),
                Panel::Conversations,
                false,
                tr("home.friends"),
                true,
            ))
    }
}
