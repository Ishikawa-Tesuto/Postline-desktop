//! Account popovers are anchored to live painted bounds, not a screen corner.
use super::{motion::Motion, Workspace};
use crate::ui::controls::Button;
use crate::{
    locale::tr,
    server_icons::initial,
    ui::popup::{above_trigger, Kind, Style},
};
use gpui::{
    actions, div, img, prelude::*, px, AnyElement, App, Context, EntityId, FocusHandle, KeyBinding,
    Window,
};
use gpui_component::{button::ButtonVariants, Selectable, Theme};

const CONTEXT: &str = "PostlineAccountPopup";
actions!(account_popup, [DismissAccountPopup]);
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        DismissAccountPopup,
        Some(CONTEXT),
    )]);
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Account,
    Presence,
}
pub(super) struct AccountPopup {
    content: Content,
    motion: Motion,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    sequence: u64,
}
impl Workspace {
    pub(super) fn dismiss_account_popup_now(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account_mini_open = false;
        self.presence_menu_open = false;
        if let Some(popup) = self.account_popup.take() {
            if popup.focus.contains_focused(window, cx) {
                if let Some(previous) = popup.previous {
                    previous.focus(window);
                }
            }
            cx.notify();
        }
    }

    pub(super) fn sync_account_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let desired = if self.session.is_none() || self.modal.is_some() {
            None
        } else if self.presence_menu_open {
            Some(Content::Presence)
        } else if self.account_mini_open {
            Some(Content::Account)
        } else {
            None
        };
        if let Some(content) = desired {
            if self
                .account_popup
                .as_ref()
                .is_some_and(|popup| popup.content == content && !popup.motion.closing())
            {
                return;
            }
            if let Some(popup) = self.account_popup.take() {
                if popup.focus.contains_focused(window, cx) {
                    if let Some(focus) = popup.previous {
                        focus.focus(window);
                    }
                }
            }
            self.account_popup_sequence += 1;
            let focus = cx.focus_handle();
            let previous = window.focused(cx);
            focus.focus(window);
            let style = Style::get(
                if content == Content::Account {
                    Kind::Popover
                } else {
                    Kind::Menu
                },
                cx,
            );
            self.account_popup = Some(AccountPopup {
                content,
                motion: style.motion(cx),
                focus,
                previous,
                sequence: self.account_popup_sequence,
            });
        } else if let Some(popup) = self.account_popup.as_mut() {
            if popup.motion.closing() {
                return;
            }
            if popup.focus.contains_focused(window, cx) {
                if let Some(focus) = popup.previous.take() {
                    focus.focus(window);
                }
            }
            let animated = cx
                .global::<crate::appearance::AppearancePreferences>()
                .options
                .animate_modals;
            let sequence = popup.sequence;
            if let Some(duration) = popup.motion.close(animated) {
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(duration).await;
                    let _ = view.update(cx, |view, cx| {
                        if view.account_popup.as_ref().is_some_and(|popup| {
                            popup.sequence == sequence && popup.motion.closing()
                        }) {
                            view.account_popup = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            } else {
                self.account_popup = None;
            }
        }
    }
    pub(super) fn account_popup_layer(
        &self,
        window: &mut Window,
        surface: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popup = self.account_popup.as_ref()?;
        self.session.as_ref()?;
        let trigger = if popup.content == Content::Account {
            &self.popover_triggers.account
        } else {
            &self.popover_triggers.presence
        };
        let bounds = trigger.lock().ok().and_then(|bounds| *bounds)?;
        // A floating account panel can occupy any corner. Anchor to its
        // *painted* button bounds and open toward available window space.
        let right = f32::from(bounds.origin.x) > f32::from(window.viewport_size().width) * 0.5;
        let below = f32::from(bounds.origin.y) < f32::from(window.viewport_size().height) * 0.5;
        let (position, corner) = if below {
            if right {
                (bounds.bottom_right() + gpui::point(px(0.), px(6.)), gpui::Corner::TopRight)
            } else {
                (bounds.bottom_left() + gpui::point(px(0.), px(6.)), gpui::Corner::TopLeft)
            }
        } else {
            above_trigger(bounds, right)
        };
        let style = Style::get(
            if popup.content == Content::Account {
                Kind::Popover
            } else {
                Kind::Menu
            },
            cx,
        );
        let progress = popup.motion.frame(window, surface);
        let body = if popup.content == Content::Account {
            self.account_mini_profile(window, cx).into_any_element()
        } else {
            self.presence_menu(window, cx).into_any_element()
        };
        Some(
            style.place(
                div()
                    .id("account-popup-frame")
                    .key_context(CONTEXT)
                    .track_focus(&popup.focus)
                    .opacity(progress)
                    .on_action(cx.listener(|view, _: &DismissAccountPopup, _, cx| {
                        view.account_mini_open = false;
                        view.presence_menu_open = false;
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .child(body)
                    .when(popup.motion.closing(), |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
                position,
                corner,
                progress,
            ),
        )
    }
    fn account_mini_profile(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let user = &self
            .session
            .as_ref()
            .expect("mini profile requires a session")
            .user;
        let user_id = user.id.clone();
        let name = self
            .account_mini_details
            .as_ref()
            .and_then(|profile| profile.global_name.as_deref())
            .unwrap_or_else(|| user.label())
            .to_owned();
        let handle = format!("@{}", user.username);
        let avatar = self.account_avatar.clone();
        let banner = self.account_mini_banner.clone();
        let bio = self
            .account_mini_details
            .as_ref()
            .and_then(|profile| profile.bio.as_ref())
            .filter(|bio| !bio.trim().is_empty())
            .cloned();
        let radius = super::people::portrait_radius(px(68.), cx);
        let style = Style::get(Kind::Popover, cx);
        let card_radius = style.radius;
        style
            .shell("account-mini-profile")
            .debug_selector(|| "account-mini-profile".into())
            .w(px(310.).min(window.viewport_size().width - px(16.)))
            .max_h((window.viewport_size().height - px(16.)).max(px(0.)))
            .overflow_y_scroll()
            .rounded(card_radius)
            .overflow_hidden()
            .border_1()
            .border_color(style.border)
            .bg(style.background)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                // The trigger itself owns the close-on-second-click behavior.
                if view
                    .popover_triggers
                    .account
                    .lock()
                    .ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                view.account_mini_open = false;
                cx.notify();
            }))
            // Banner and portrait are clipped to the outer card radius.
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(110.))
                    .bg(colors.list_active)
                    .children(banner.into_iter().map(|image| {
                        img(image)
                            .size_full()
                            .rounded(card_radius)
                            .object_fit(gpui::ObjectFit::Cover)
                            .id("account-popup-banner-image")
                    })),
            )
            .child(
                div()
                    .px_4()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div().flex().items_end().child(
                            div()
                                .id("mini-account-avatar")
                                .mt(px(-30.))
                                .size(px(68.))
                                .relative()
                                .flex_shrink_0()
                                .cursor_pointer()
                                .rounded(radius)
                                .overflow_hidden()
                                .border_2()
                                .border_color(style.background)
                                .bg(colors.list_active)
                                .child(if let Some(image) = avatar {
                                    img(image)
                                        .size_full()
                                        .rounded(radius)
                                        .object_fit(gpui::ObjectFit::Cover)
                                        .id("account-popup-avatar-image")
                                        .into_any_element()
                                } else {
                                    div()
                                        .size_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(initial(&name))
                                        .into_any_element()
                                })
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.account_mini_open = false;
                                    view.show_global_profile(user_id.clone(), window, cx);
                                })),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .id("mini-account-name")
                                    .cursor_pointer()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_lg()
                                    .child(name)
                                    .on_click(cx.listener({
                                        let id = user.id.clone();
                                        move |view, _, window, cx| {
                                            view.account_mini_open = false;
                                            view.show_global_profile(id.clone(), window, cx);
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(handle),
                            ),
                    )
                    .children(bio.map(|bio| {
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .border_l_2()
                            .border_color(colors.border)
                            .pl_3()
                            .text_sm()
                            .line_height(px(19.))
                            .max_h(px(57.))
                            .overflow_hidden()
                            .child(bio)
                    })),
            )
            .child(
                div()
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(colors.border)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("accounts.title")),
                    )
                    .children(self.saved_accounts.iter().map(|entry| {
                        let user_id = entry.user_id.clone();
                        let label = format!("{} (@{})", entry.display_name, entry.username);
                        let selected = user_id == user.id;
                        Button::new(gpui::SharedString::from(format!("switch-account-{user_id}")))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .min_h(px(32.))
                            .selected(selected)
                            .child(
                                div().w_full().flex().items_center().justify_between()
                                    .child(div().truncate().child(label))
                                    .when(selected, |row| row.child(tr("accounts.current"))),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.switch_account(&user_id, window, cx);
                            }))
                    }))
                    .when(!self.security.saved, |section| {
                        section.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("accounts.save_before_switch")),
                        )
                    })
                    .child(
                        Button::new("postline-add-account")
                            .ghost()
                            .w_full()
                            .justify_start()
                            .min_h(px(32.))
                            .label(tr("accounts.add"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.add_account(window, cx);
                            })),
                    ),
            )
    }

    fn presence_menu(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.presence_mode.as_str();
        let style = Style::get(Kind::Menu, cx);
        style
            .shell("global-presence-menu")
            .debug_selector(|| "global-presence-menu".into())
            .w(px(245.).min(window.viewport_size().width - px(16.)))
            .p(style.padding)
            .flex()
            .flex_col()
            .gap_1()
            .rounded(style.radius)
            .border_1()
            .border_color(style.border)
            .bg(style.background)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if view
                    .popover_triggers
                    .presence
                    .lock()
                    .ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                view.presence_menu_open = false;
                cx.notify();
            }))
            .children(
                [
                    ("online", tr("common.online")),
                    ("idle", tr("common.idle")),
                    ("dnd", tr("common.do_not_disturb")),
                    ("invisible", tr("common.invisible")),
                ]
                .into_iter()
                .map(|(mode, label)| {
                    Button::new(gpui::SharedString::from(format!("presence-{mode}")))
                        .ghost()
                        .w_full()
                        .justify_start()
                        .min_h(style.row_height)
                        .custom(style.button(cx))
                        .h_auto()
                        .rounded(style.radius.min(px(8.)))
                        .selected(current == mode)
                        .text_color(style.text)
                        .when(current == mode, |row| row.bg(style.highlight))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(super::people::presence_indicator(mode, px(18.), cx))
                                .child(label),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.set_global_presence(mode, cx);
                        }))
                }),
            )
    }
}
