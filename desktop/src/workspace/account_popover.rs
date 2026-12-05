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
use gpui_component::{button::ButtonVariants, Disableable, Selectable, Theme};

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
        self.accounts_menu_open = false;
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
        if !self.account_mini_open {
            self.accounts_menu_open = false;
        }
        let desired = if self.session.is_none() || self.modal.is_some() {
            None
        } else if self.account_mini_open {
            // The status and accounts menus are layers over this same card.
            Some(Content::Account)
        } else if self.presence_menu_open {
            Some(Content::Presence)
        } else {
            None
        };
        if let Some(content) = desired {
            if let Some(popup) = self.account_popup.as_mut().filter(|popup| popup.content == content) {
                if popup.motion.closing() {
                    self.account_popup_sequence += 1;
                    popup.sequence = self.account_popup_sequence;
                    if !popup.focus.contains_focused(window, cx) {
                        popup.previous = window.focused(cx);
                    }
                    popup.focus.focus(window);
                    popup.motion.reopen(cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals);
                }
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
        // Keep the mini-profile mounted when the account switcher is open.
        // The switcher is a SECOND anchored layer, not a replacement for the
        // account card (which would appear to close on every button press).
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
            if popup.content == Content::Account { Kind::Popover } else { Kind::Menu },
            cx,
        );
        let progress = popup.motion.frame(window, surface);
        let body = if popup.content == Content::Account {
            self.account_mini_profile(window, cx).into_any_element()
        } else {
            self.presence_menu(window, cx).into_any_element()
        };
        let frame = div()
            .id("account-popup-frame")
            .key_context(CONTEXT)
            .track_focus(&popup.focus)
            .on_action(cx.listener(|view, _: &DismissAccountPopup, _, cx| {
                view.account_mini_open = false;
                view.accounts_menu_open = false;
                view.presence_menu_open = false;
                cx.notify();
                cx.stop_propagation();
            }))
            .child(style.place(
                div()
                    .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                    .child(body)
                    .when(popup.motion.closing(), |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
                position,
                corner,
                progress,
            ));
        let frame = if popup.content == Content::Account && self.accounts_menu_open {
            // This rectangle is measured around the compact button, not the
            // full-width section that contains it.
            let trigger = self.popover_triggers.accounts_button
                .lock().ok().and_then(|bounds| *bounds);
            if let Some(trigger) = trigger {
                let menu_style = Style::get(Kind::Menu, cx);
                frame.child(menu_style.place(
                    div()
                        .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                        .child(self.accounts_menu(window, cx))
                        .when(popup.motion.closing(), |body| {
                            body.child(div().absolute().inset_0().occlude())
                        }),
                    if f32::from(trigger.top_right().x) + 255.
                        > f32::from(window.viewport_size().width) - 8.
                    {
                        trigger.origin + gpui::point(px(-6.), px(0.))
                    } else {
                        trigger.top_right() + gpui::point(px(6.), px(0.))
                    },
                    if f32::from(trigger.top_right().x) + 255.
                        > f32::from(window.viewport_size().width) - 8.
                    {
                        gpui::Corner::TopRight
                    } else {
                        gpui::Corner::TopLeft
                    },
                    progress,
                ))
            } else {
                frame
            }
        } else {
            frame
        };
        let frame = if popup.content == Content::Account && self.presence_menu_open {
            let trigger = self.popover_triggers.mini_presence
                .lock().ok().and_then(|bounds| *bounds);
            if let Some(trigger) = trigger {
                let menu_style = Style::get(Kind::Menu, cx);
                let to_left = f32::from(trigger.top_right().x) + 245.
                    > f32::from(window.viewport_size().width) - 8.;
                frame.child(menu_style.place(
                    div()
                        .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                        .child(self.presence_menu(window, cx))
                        .when(popup.motion.closing(), |body| {
                            body.child(div().absolute().inset_0().occlude())
                        }),
                    if to_left {
                        trigger.origin + gpui::point(px(-6.), px(0.))
                    } else {
                        trigger.top_right() + gpui::point(px(6.), px(0.))
                    },
                    if to_left { gpui::Corner::TopRight } else { gpui::Corner::TopLeft },
                    progress,
                ))
            } else {
                frame
            }
        } else {
            frame
        };
        Some(frame.into_any_element())
    }

    fn account_mini_profile(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let corner_radius = Theme::global(cx).radius;
        let user = &self
            .session
            .as_ref()
            .expect("mini profile requires a session")
            .user;
        let name = self
            .account_mini_details
            .as_ref()
            .and_then(|profile| profile.global_name.as_deref())
            .unwrap_or_else(|| user.label())
            .to_owned();
        let tag = self
            .account_mini_details
            .as_ref()
            .and_then(|profile| profile.discriminator.as_deref())
            .filter(|tag| !tag.is_empty())
            .map(|tag| format!("{}#{tag}", user.username))
            .unwrap_or_else(|| format!("@{}", user.username));
        let bio = self
            .account_mini_details
            .as_ref()
            .and_then(|profile| profile.bio.as_deref())
            .filter(|bio| !bio.trim().is_empty())
            .map(str::to_owned);
        let badges = self
            .account_mini_details
            .as_ref()
            .map(|profile| profile.badges.as_slice())
            .unwrap_or(&[]);
        let avatar = self.account_avatar.clone();
        let banner = self.account_mini_banner.clone();
        let user_id = user.id.clone();
        let portrait_radius = super::people::portrait_radius(px(72.), cx);
        let style = Style::get(Kind::Popover, cx);
        let banner_radius = (style.radius - px(1.)).max(px(0.));

        style
            .shell("account-mini-profile")
            .debug_selector(|| "account-mini-profile".into())
            .w(px(320.).min(window.viewport_size().width - px(16.)))
            .max_h((window.viewport_size().height - px(16.)).max(px(0.)))
            .overflow_y_scroll()
            .rounded(style.radius)
            .border_1()
            .border_color(style.border)
            .bg(style.background)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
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
                // A nested menu belongs to this mini-profile. Clicking it
                // must not dismiss the parent card.
                if (view.accounts_menu_open
                    && view
                        .popover_triggers
                        .accounts_menu
                        .lock()
                        .ok()
                        .and_then(|bounds| *bounds)
                        .is_some_and(|bounds| bounds.contains(&event.position)))
                    || (view.presence_menu_open
                        && view
                            .popover_triggers
                            .mini_presence_menu
                            .lock()
                            .ok()
                            .and_then(|bounds| *bounds)
                            .is_some_and(|bounds| bounds.contains(&event.position)))
                {
                    return;
                }
                view.account_mini_open = false;
                view.accounts_menu_open = false;
                view.presence_menu_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(108.))
                    .flex_shrink_0()
                    .rounded_tl(banner_radius)
                    .rounded_tr(banner_radius)
                    .overflow_hidden()
                    .bg(colors.list_active)
                    .children(banner.into_iter().map(|image| {
                        // A previous GIF can leave a cached frame index > 0.
                        // Bind GPUI's image element state to the actual image,
                        // so replacing the GIF with a one-frame PNG never reuses it.
                        let image_id = image.id.0;
                        img(image)
                            .size_full()
                            .rounded_tl(banner_radius)
                            .rounded_tr(banner_radius)
                            .object_fit(gpui::ObjectFit::Cover)
                            .id(gpui::SharedString::from(format!("account-popup-banner-{image_id}")))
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
                        div()
                            .flex()
                            .items_end()
                            .child(
                                div()
                                    .id("mini-account-avatar")
                                    .mt(px(-34.))
                                    .size(px(72.))
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .relative()
                                    .rounded(portrait_radius)
                                    .overflow_hidden()
                                    .border_2()
                                    .border_color(style.background)
                                    .bg(colors.list_active)
                                    .child(if let Some(image) = avatar {
                                        let image_id = image.id.0;
                                        img(image)
                                            .size_full()
                                            .rounded(portrait_radius)
                                            .object_fit(gpui::ObjectFit::Cover)
                                            .id(gpui::SharedString::from(format!("account-popup-avatar-{image_id}")))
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
                                    .on_click(cx.listener({
                                        let id = user_id.clone();
                                        move |view, _, window, cx| {
                                            view.dismiss_account_popup_now(window, cx);
                                            view.show_global_profile(id.clone(), window, cx);
                                        }
                                    })),
                            ),
                    )
                    // The account name and its badges share one compact row.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("mini-account-name")
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .cursor_pointer()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_lg()
                                            .child(name)
                                            .on_click(cx.listener({
                                                let id = user_id.clone();
                                                move |view, _, window, cx| {
                                                    view.dismiss_account_popup_now(window, cx);
                                                    view.show_global_profile(id.clone(), window, cx);
                                                }
                                            })),
                                    )
                                    .when(!badges.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .id("mini-account-badges")
                                                .flex()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap_1()
                                                .children(badges.iter().take(4).map(|badge| {
                                                    let (background, foreground) =
                                                        super::people::badge_colors(badge);
                                                    let tooltip = if badge.description.is_empty() {
                                                        badge.name.clone()
                                                    } else {
                                                        format!("{} — {}", badge.name, badge.description)
                                                    };
                                                    div()
                                                        .id(gpui::SharedString::from(format!(
                                                            "mini-account-badge-{}", badge.id
                                                        )))
                                                        .size(px(25.))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(corner_radius)
                                                        .overflow_hidden()
                                                        .bg(background)
                                                        .text_color(foreground)
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_sm()
                                                        .child(if badge.icon.is_empty() {
                                                            "✦".to_owned()
                                                        } else {
                                                            badge.icon.clone()
                                                        })
                                                        .tooltip(move |window, cx| {
                                                            gpui_component::tooltip::Tooltip::new(
                                                                tooltip.clone(),
                                                            )
                                                            .build(window, cx)
                                                        })
                                                }))
                                                .when(badges.len() > 4, |items| {
                                                    items.child(
                                                        div()
                                                            .min_w(px(25.))
                                                            .h(px(25.))
                                                            .px_1()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .rounded(corner_radius)
                                                            .bg(colors.list_active)
                                                            .text_color(colors.foreground)
                                                            .text_xs()
                                                            .child(format!("+{}", badges.len() - 4)),
                                                    )
                                                }),
                                        )
                                    }),
                            )
                            .child(div().text_sm().text_color(colors.muted_foreground).child(tag)),
                    )
                    .when_some(bio, |panel, bio| {
                        panel.child(
                            div()
                                .w_full()
                                .min_w(px(0.))
                                .p_3()
                                .rounded(corner_radius)
                                .bg(colors.list_active)
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(tr("profiles.about_me")),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w(px(0.))
                                        .text_sm()
                                        .line_height(px(20.))
                                        .max_h(px(60.))
                                        .overflow_hidden()
                                        .child(bio),
                                ),
                        )
                    })
                    // A single action group, as in the supplied reference.
                    // Every row below performs a real operation.
                    .child(
                        div()
                            .w_full()
                            .mt_1()
                            .border_t_1()
                            .border_color(colors.border)
                            .pt_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .child(
                                        Button::new("mini-profile-accounts")
                                            .ghost()
                                            .w_full()
                                            .justify_start()
                                            .min_h(style.row_height)
                                            .custom(style.button(cx))
                                            .child(
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(crate::server_icons::action_icon(
                                                        crate::server_icons::PEOPLE,
                                                    ).size(px(16.)))
                                                    .child(tr("account_popup.switch_accounts"))
                                                    .child(div().flex_1())
                                                    .child("›"),
                                            )
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.accounts_menu_open = !view.accounts_menu_open;
                                                view.presence_menu_open = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        gpui::canvas(
                                            {
                                                let rect = self.popover_triggers.accounts_button.clone();
                                                let surface = self.account_popup_surface.entity_id();
                                                move |bounds, window, _| {
                                                    if let Ok(mut saved) = rect.lock() {
                                                        if *saved != Some(bounds) {
                                                            *saved = Some(bounds);
                                                            window.on_next_frame(move |_, cx| {
                                                                cx.notify(surface)
                                                            });
                                                        }
                                                    }
                                                }
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    ),
                            )
                            .child(
                                Button::new("mini-profile-copy-id")
                                    .ghost()
                                    .w_full()
                                    .justify_start()
                                    .min_h(style.row_height)
                                    .custom(style.button(cx))
                                    .child(
                                        div().flex().items_center().gap_2()
                                            .child(crate::server_icons::action_icon(
                                                crate::server_icons::COPY,
                                            ).size(px(16.)))
                                            .child(tr("account_popup.copy_user_id")),
                                    )
                                    .on_click({
                                        let id = user_id.clone();
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                id.clone(),
                                            ));
                                        }
                                    }),
                            ),
                    ),
            )
    }

    /// Compact account switcher, opened by the button in the mini-profile.
    /// The list shows an account's real discriminator only if it has been
    /// returned by the API. The server owns the username/tag, not this view.
    fn accounts_menu(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = Style::get(Kind::Menu, cx);
        let current_id = self.session.as_ref().map(|session| session.user.id.as_str());
        style
            .shell("postline-accounts-context-menu")
            .w(px(255.).min(window.viewport_size().width - px(16.)))
            .p(style.padding)
            .flex()
            .flex_col()
            .gap_1()
            .rounded(style.radius)
            .border_1()
            .border_color(style.border)
            .bg(style.background)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                // The trigger toggles the submenu itself; an outside-mouse
                // handler must not eat the second click on that button.
                if view.popover_triggers.accounts_button
                    .lock().ok().and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                // Clicking the mini-profile closes only the submenu. Clicking
                // outside both layers also dismisses the profile via its own
                // outside-click handler.
                view.accounts_menu_open = false;
                cx.notify();
            }))
            .children(self.saved_accounts.iter().map(|entry| {
                let id = entry.user_id.clone();
                let label = entry.tag();
                let selected = current_id == Some(entry.user_id.as_str());
                Button::new(gpui::SharedString::from(format!("account-menu-{id}")))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .min_h(style.row_height)
                    .custom(style.button(cx))
                    .selected(selected)
                    .child(
                        div().w_full().flex().items_center().justify_between()
                            .child(div().min_w(px(0.)).truncate().child(label))
                            .when(selected, |row| row.child("✓")),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.accounts_menu_open = false;
                        view.account_mini_open = false;
                        view.switch_account(&id, window, cx);
                    }))
            }))
            .when(!self.security.saved, |menu| {
                menu.child(
                    div().px_2().py_1().text_xs().text_color(Theme::global(cx).colors.muted_foreground)
                        .child(tr("accounts.save_before_switch")),
                )
            })
            .child(div().h(px(1.)).w_full().bg(style.border))
            .child(
                Button::new("postline-manage-accounts")
                    .ghost()
                    .w_full()
                    .justify_start()
                    .min_h(style.row_height)
                    .custom(style.button(cx))
                    .label(tr("accounts.manage"))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.accounts_menu_open = false;
                        view.account_mini_open = false;
                        view.open_modal(super::modals::ModalContent::ManageAccounts, window, cx);
                    })),
            )
            .child(
                gpui::canvas(
                    {
                        let trigger = self.popover_triggers.accounts_menu.clone();
                        let surface = self.account_popup_surface.entity_id();
                        move |bounds, window, _| {
                            if let Ok(mut stored) = trigger.lock() {
                                if *stored != Some(bounds) {
                                    *stored = Some(bounds);
                                    window.on_next_frame(move |_, cx| cx.notify(surface));
                                }
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    /// Local saved identities. Removal affects only inactive accounts and
    /// requires an inline confirmation before touching the OS keyring.
    pub(super) fn manage_accounts_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let active = self.session.as_ref().map(|session| session.user.id.as_str());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div().text_sm().text_color(colors.muted_foreground)
                    .child(tr("accounts.manage_hint")),
            )
            .children(self.saved_accounts.iter().map(|entry| {
                let id = entry.user_id.clone();
                let selected = active == Some(entry.user_id.as_str());
                let pending = self.account_remove_pending.is_some();
                let removing = self.account_remove_pending.as_deref() == Some(entry.user_id.as_str());
                let confirming = self.account_remove_confirm.as_deref() == Some(entry.user_id.as_str());
                let tag = entry.tag();
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div().flex_1().min_w(px(0.)).flex().flex_col().gap_1()
                                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tag))
                                    .child(div().text_xs().text_color(colors.muted_foreground)
                                        .child(entry.display_name.clone())),
                            )
                            .when(selected, |row| row.child(div().text_xs().child(tr("accounts.current"))))
                            .when(!selected, |row| {
                                let switch_id = id.clone();
                                let remove_id = id.clone();
                                row.child(
                                    div().flex().items_center().gap_1()
                                        .child(
                                            Button::new(gpui::SharedString::from(format!("manage-switch-{id}")))
                                                .ghost()
                                                .disabled(pending)
                                                .label(tr("accounts.switch"))
                                                .on_click(cx.listener(move |view, _, window, cx| {
                                                    view.switch_account(&switch_id, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(gpui::SharedString::from(format!("manage-remove-{id}")))
                                                .ghost()
                                                .disabled(pending)
                                                .label(tr("accounts.remove"))
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.account_remove_confirm = Some(remove_id.clone());
                                                    view.account_remove_error = None;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                            }),
                    )
                    .when(confirming && !selected, |block| {
                        let confirm_id = id.clone();
                        block.child(
                            div().flex().flex_col().gap_2()
                                .child(div().text_sm().text_color(colors.muted_foreground)
                                    .child(tr("accounts.remove_confirm")))
                                .child(
                                    div().flex().items_center().gap_2()
                                        .child(
                                            Button::new(gpui::SharedString::from(format!("remove-cancel-{id}")))
                                                .ghost()
                                                .disabled(pending)
                                                .label(tr("common.cancel"))
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.account_remove_confirm = None;
                                                    view.account_remove_error = None;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new(gpui::SharedString::from(format!("remove-confirm-{id}")))
                                                .disabled(pending)
                                                .label(if removing {
                                                    tr("accounts.removing")
                                                } else {
                                                    tr("accounts.remove")
                                                })
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.remove_saved_account(&confirm_id, cx);
                                                })),
                                        ),
                                ),
                        )
                    })
            }))
            .when_some(self.account_remove_error.clone(), |body, error| {
                body.child(div().text_sm().text_color(colors.danger).child(error))
            })
            .child(div().h(px(1.)).w_full().bg(colors.border))
            .child(
                Button::new("manage-add-account")
                    .ghost()
                    .disabled(self.account_remove_pending.is_some())
                    .justify_start()
                    .label(tr("accounts.add"))
                    .on_click(cx.listener(|view, _, window, cx| view.add_account(window, cx))),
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
                    || view
                        .popover_triggers
                        .mini_presence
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
            .child(
                gpui::canvas(
                    {
                        let rect = self.popover_triggers.mini_presence_menu.clone();
                        let surface = self.account_popup_surface.entity_id();
                        move |bounds, window, _| {
                            if let Ok(mut saved) = rect.lock() {
                                if *saved != Some(bounds) {
                                    *saved = Some(bounds);
                                    window.on_next_frame(move |_, cx| cx.notify(surface));
                                }
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
}
