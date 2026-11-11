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
struct Assets {
    fields: [Entity<InputState>; 3],
    profile: Entity<super::super::modals::ProfileCard>,
    menu: Entity<Menu>,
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
        self.theme_workshop.bench.assets = Some(Assets {
            fields,
            profile,
            menu,
            _dismiss: dismiss,
            _input: input,
            _profile: profile_action,
            language: crate::locale::current_language(),
        });
    }

    pub(super) fn workbench_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let bench = &self.theme_workshop.bench;
        let Some(assets) = &bench.assets else {
            return div().into_any_element();
        };
        let colors = Theme::global(cx).colors;
        let state = bench.state;
        let sample = |id, label| ui::Button::new(id).label(label).preview(state);
        let count = bench.clicks;
        let increment = cx.listener(|view: &mut Workspace, _, _, cx| {
            view.theme_workshop.bench.clicks += 1;
            cx.notify();
        });
        let popup = Style::get(Kind::Popover, cx);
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
            .child(div().text_lg().child(tr("themes.component_workbench")))
            .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.these_are_the_same_controls_used_in_the_client_sample_actions_never_send_me")))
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
            .child(div().w_full().min_w(px(0.)).flex_shrink_0().flex().flex_col().items_start().gap_4()
                .child(div().w_full().min_w(px(0.)).flex_shrink_0().flex().flex_col().items_start().gap_2()
                    .child(ui::Button::new("bench-menu-toggle")
                        .ghost().border_1().border_color(colors.border).px_3()
                        .label(tr("themes.try_the_menu")).selected(bench.menu_open).on_click(cx.listener(|view,_,window,cx|{
                        view.theme_workshop.bench.menu_open=!view.theme_workshop.bench.menu_open;
                        if view.theme_workshop.bench.menu_open {if let Some(assets)=&view.theme_workshop.bench.assets {assets.menu.focus_handle(cx).focus(window);}}
                        cx.notify();
                    })))
                    .when(bench.menu_open,|body|body.child(assets.menu.clone()))
                    .child(div().w_full().min_w(px(0.)).flex_shrink_0().p_3().rounded(Theme::global(cx).radius).bg(colors.sidebar).flex().items_start().gap_2()
                        .child(div().flex_shrink_0().child(super::super::people::portrait("Postline",px(32.),None,cx)))
                        .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap_1()
                            .child(div().flex().items_center().gap_2().child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child("Postline")).child(super::super::people::owner_badge(cx)))
                            .child(div().text_sm().child(tr("themes.sample_message_check_text_readability_spacing_and_colors"))))))
                .child(popup.shell("bench-profile").debug_selector(||"bench-profile".into()).flex_shrink_0().w(px(super::super::profiles::PROFILE_WIDTH)).max_w_full().overflow_hidden()
                    .child(assets.profile.clone())
                    .child(div().p(popup.padding).text_sm().child(tr("themes.about_me_sample_profile")))))
            .into_any_element()
    }
}
