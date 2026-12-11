use super::*;
use crate::appearance::AppearancePreferences;
use crate::ui::controls::Button;
use crate::ui::popup::{Kind, Style};
use crate::workspace::motion::Motion;
use gpui::{actions, AnyElement, App, FocusHandle, KeyBinding, Pixels, Point};
use gpui_component::input::Input;
use gpui_component::{button::ButtonVariants, Selectable};

const CONTEXT: &str = "PostlineProfileMenu";
actions!(
    profile_menu,
    [DismissProfileMenu, NextRole, PreviousRole, ActivateRole]
);

pub(crate) fn init(cx: &mut App) {
    for context in [CONTEXT, "PostlineProfileMenu > Input"] {
        cx.bind_keys([
            KeyBinding::new("escape", DismissProfileMenu, Some(context)),
            KeyBinding::new("down", NextRole, Some(context)),
            KeyBinding::new("up", PreviousRole, Some(context)),
            KeyBinding::new("enter", ActivateRole, Some(context)),
        ]);
    }
}

pub(in crate::workspace) struct ProfilePopover {
    roles: bool,
    position: Point<Pixels>,
    focus: FocusHandle,
    restore_focus: Option<FocusHandle>,
    search: Entity<InputState>,
    cursor: usize,
    motion: Motion,
    scroll: gpui::ScrollHandle,
}

impl Workspace {
    pub(in crate::workspace) fn open_profile_popover(
        &mut self,
        roles: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popup_closed_on_press(crate::workspace::menus::PopupTrigger::Profile(roles), position) {
            return;
        }
        let Some(ModalContent::Profile { scope, .. }) = self.modal.as_ref().map(|m| &m.content)
        else {
            return;
        };
        if roles && (!self.can_assign_profile_roles(scope) || scope.member.is_none()) {
            return;
        }
        if self
            .profile_popover
            .as_ref()
            .is_some_and(|menu| menu.roles == roles && !menu.motion.closing())
        {
            self.close_profile_popover(window, cx);
            return;
        }
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("profiles.search_roles")));
        cx.subscribe(
            &search,
            |view, _, event: &gpui_component::input::InputEvent, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    if let Some(menu) = view.profile_popover.as_mut() {
                        menu.cursor = 0;
                        menu.scroll.scroll_to_item(0);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        let restore_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window);
        self.profile_popover = Some(ProfilePopover {
            roles,
            position,
            focus,
            restore_focus,
            search,
            cursor: 0,
            scroll: gpui::ScrollHandle::new(),
            motion: Style::get(Kind::Menu, cx).motion(cx),
        });
        if roles {
            let view = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = view.update(cx, |view, cx| {
                    if let Some(menu) = &view.profile_popover {
                        if menu.roles && !menu.motion.closing() {
                            menu.search.update(cx, |input, cx| input.focus(window, cx));
                        }
                    }
                });
            });
        }
        cx.notify();
    }

    pub(in crate::workspace) fn close_profile_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.profile_popover.as_mut() else {
            return;
        };
        if menu.motion.closing() {
            return;
        }
        if let Some(focus) = menu.restore_focus.take() {
            focus.focus(window);
        }
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(duration) = menu.motion.close(animated) else {
            self.profile_popover = None;
            cx.notify();
            return;
        };
        let focus = menu.focus.clone();
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(duration).await;
            let _ = view.update(cx, |view, cx| {
                if view
                    .profile_popover
                    .as_ref()
                    .is_some_and(|menu| menu.focus == focus)
                {
                    view.profile_popover = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn profile_role_choices<'a>(&'a self, scope: &'a ProfileScope, cx: &App) -> Vec<&'a Role> {
        let query = self
            .profile_popover
            .as_ref()
            .map(|menu| menu.search.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let Some((server, _)) = &scope.server else {
            return vec![];
        };
        let everyone = format!("r_{server}_member");
        scope
            .roles
            .iter()
            .filter(|role| {
                role.id != everyone && !role.is_managed && role.name.to_lowercase().contains(&query)
            })
            .collect()
    }

    fn move_profile_role_cursor(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(ModalContent::Profile { scope, .. }) = self.modal.as_ref().map(|m| &m.content)
        else {
            return;
        };
        let count = self.profile_role_choices(scope, cx).len();
        if let Some(menu) = self.profile_popover.as_mut() {
            if count > 0 {
                menu.cursor = (menu.cursor as isize + step).rem_euclid(count as isize) as usize;
            }
        }
        if let Some(menu) = &self.profile_popover {
            menu.scroll.scroll_to_item(menu.cursor);
        }
        cx.notify();
    }

    fn activate_profile_role(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = &self.profile_popover else {
            return;
        };
        if !menu.roles || menu.motion.closing() {
            return;
        }
        let Some(ModalContent::Profile { scope, .. }) = self.modal.as_ref().map(|m| &m.content)
        else {
            return;
        };
        let Some(member) = &scope.member else {
            return;
        };
        if scope.changing || !self.can_assign_profile_roles(scope) {
            return;
        }
        let choices = self.profile_role_choices(scope, cx);
        let Some(role) = choices
            .get(menu.cursor)
            .filter(|role| role.can_assign != Some(false))
        else {
            return;
        };
        let assigned = has_role(member, role, &scope.server.as_ref().unwrap().0);
        self.change_profile_role(role.id.clone(), !assigned, cx);
    }

    pub(in crate::workspace) fn profile_popover_layer(
        &self,
        window: &mut Window,
        surface: gpui::EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.profile_popover.as_ref()?;
        let Some(ModalContent::Profile { scope, .. }) = self.modal.as_ref().map(|m| &m.content)
        else {
            return None;
        };
        let colors = Theme::global(cx).colors;
        let progress = menu.motion.frame(window, surface);
        let style = Style::get(Kind::Menu, cx);
        let mut body = style
            .shell("profile-popover")
            .key_context(CONTEXT)
            .track_focus(&menu.focus)
            .tab_group()
            .occlude()
            .w(px(260.))
            .min_w(px(260.))
            .max_w(gpui::relative(0.9))
            .p(style.padding)
            .flex()
            .flex_col()
            .gap_1()
            .paint_transition(crate::ui::motion::popup_scale(progress), progress)
            .on_mouse_down_out(
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    if let Some(menu) = &view.profile_popover {
                        view.note_popup_outside_press(crate::workspace::menus::PopupTrigger::Profile(menu.roles), event.position);
                    }
                    view.close_profile_popover(window, cx);
                }),
            )
            .on_action(cx.listener(|view, _: &DismissProfileMenu, window, cx| {
                view.close_profile_popover(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &NextRole, _, cx| {
                view.move_profile_role_cursor(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &PreviousRole, _, cx| {
                view.move_profile_role_cursor(-1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &ActivateRole, _, cx| {
                view.activate_profile_role(cx);
                cx.stop_propagation();
            }));
        if menu.roles {
            let member = scope.member.as_ref()?;
            let server = &scope.server.as_ref()?.0;
            let choices = self.profile_role_choices(scope, cx);
            let empty = choices.is_empty();
            body = body
                .child(div().w_full().child(Input::new(&menu.search)))
                .child(
                    div()
                        .id("profile-role-options")
                        .track_scroll(&menu.scroll)
                        .w_full()
                        .min_w(px(0.))
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(choices.into_iter().enumerate().map(|(index, role)| {
                            let id = role.id.clone();
                            let assigned = has_role(member, role, server);
                            Button::new(SharedString::from(format!("profile-role-{id}")))
                                .ghost()
                                .w_full()
                                .min_h(style.row_height)
                                .custom(style.button(cx))
                                .h_auto()
                                .rounded(style.radius.min(px(8.)))
                                .justify_start()
                                .selected(index == menu.cursor)
                                .text_color(style.text)
                                .when(index == menu.cursor, |row| row.bg(style.highlight))
                                .disabled(scope.changing || role.can_assign == Some(false))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .w_full()
                                        .min_w(px(0.))
                                        .child(role_badge(role, cx))
                                        .child(div().w(px(16.)).flex_shrink_0().when(
                                            assigned,
                                            |check| {
                                                check.child(
                                                    crate::server_icons::action_icon(
                                                        crate::server_icons::CHECK,
                                                    )
                                                    .size(px(16.)),
                                                )
                                            },
                                        )),
                                )
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.change_profile_role(id.clone(), !assigned, cx)
                                }))
                        }))
                        .when(empty, |body| {
                            body.child(
                                div()
                                    .p_2()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("profiles.no_matching_roles")),
                            )
                        }),
                );
        } else {
            if scope.server.is_some() {
                let selected = !scope.selected;
                body = body.child(
                    super::super::controls::navigation_row(
                        "profile-scope-switch",
                        if selected {
                            tr("profiles.server_profile")
                        } else {
                            tr("profiles.global_profile")
                        },
                    )
                    .min_h(style.row_height)
                    .text_color(style.text)
                    .custom(style.button(cx))
                    .h_auto()
                    .rounded(style.radius.min(px(8.)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.close_profile_popover(window, cx);
                        view.select_profile_scope(selected, cx);
                    })),
                );
            }
            body = body.child(
                super::super::controls::navigation_row("profile-copy-tag", tr("common.copy_tag"))
                    .min_h(style.row_height)
                    .text_color(style.text)
                    .custom(style.button(cx))
                    .h_auto()
                    .rounded(style.radius.min(px(8.)))
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(ModalContent::Profile { card, .. }) =
                            view.modal.as_ref().map(|m| &m.content)
                        {
                            if let Some(tag) = card.read(cx).tag() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(tag));
                            }
                        }
                        view.close_profile_popover(window, cx);
                    })),
            );
        }
        Some(style.place(
            body.when(menu.motion.closing(), |body| {
                body.child(div().absolute().inset_0().occlude())
            }),
            menu.position,
            gpui::Corner::TopLeft,
            progress,
        ))
    }
}
