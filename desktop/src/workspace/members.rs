use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{div, px, uniform_list, App, Context, IntoElement, SharedString, WeakEntity, Window, Point, Pixels};
use gpui_component::{button::ButtonVariants, Theme};

use super::{render::parse_role_color, Workspace};

/// Anchor a profile outside the member column, independent of whether the
/// theme places that column on the left or right of the center canvas.
/// Navigation can live on either side, and both panels are resizable.
fn member_profile_anchor(
    viewport_width: f32,
    navigation_width: f32,
    member_width: f32,
    positions: crate::appearance::themes::PanelPositions,
    clicked_y: Pixels,
) -> (Point<Pixels>, gpui::Corner, Pixels) {
    use crate::appearance::themes::Side;
    let members_left = positions.members == Side::Left;
    let navigation_on_same_side = positions.members == positions.navigation;
    let navigation_extent = if navigation_on_same_side {
        super::panels::RAIL_WIDTH + navigation_width + 7.0
    } else {
        0.0
    };
    let panel_left = if members_left {
        navigation_extent
    } else {
        viewport_width - navigation_extent - member_width
    };
    let gap = 8.0;
    let anchor_x = if members_left {
        panel_left + member_width + gap
    } else {
        panel_left - gap
    };
    let remaining_width = if members_left {
        viewport_width - anchor_x - gap
    } else {
        anchor_x - gap
    }.max(0.0);
    (
        gpui::point(px(anchor_x), clicked_y),
        if members_left { gpui::Corner::TopLeft } else { gpui::Corner::TopRight },
        px(remaining_width),
    )
}

impl Workspace {
    pub(super) fn has_member_panel(&self) -> bool {
        // Voice Stage already represents everyone in the active voice room.
        // Hide the generic server-member column *only while viewing the stage*;
        // keep the user's member-panel preference for regular text channels.
        if self.channel.as_ref().is_some_and(|channel|
            self.voice_room_for_chat(&channel.id).is_some()) {
            return false;
        }
        self.server.is_some() || self.active_group().is_some()
    }

    pub(super) fn members_visible(&self, window: &Window, cx: &App) -> bool {
        self.has_member_panel()
            && crate::appearance::themes::ThemeLibrary::layout(cx)
                .positions
                .members_at_width(window.viewport_size().width.into())
    }

    pub(super) fn show_member_mini_profile(
        &mut self,
        target: super::profiles::ProfileTarget,
        clicked_y: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::appearance::{Panel, themes::ThemeLibrary};
        let viewport_width = f32::from(window.viewport_size().width);
        let positions = ThemeLibrary::layout(cx).positions;
        let nav = if self.server.is_some() { Panel::Channels } else { Panel::Conversations };
        let layout = super::panels::PanelLayout::for_window(
            viewport_width, self.panel_widths(cx), nav, true,
        );
        let (point, corner, max_width) = member_profile_anchor(
            viewport_width, layout.left, layout.right, positions, clicked_y,
        );
        self.show_mini_profile_anchored(target, point, corner, Some(max_width), window, cx);
    }

    pub(super) fn refresh_server_members(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        if self.members_loading {
            return;
        }
        self.members_loading = true;
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let api = self.api.clone();
        let task = self
            .runtime
            .spawn(async move { api.server_members(&session, &server_id).await });
        cx.spawn(async move |view, cx| {
            let result = match task.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |view, cx| {
                if view.server_revision != revision {
                    return;
                }
                view.members_loading = false;
                match result {
                    Ok(mut members) => {
                        members.sort_by_cached_key(|member| member.label().to_lowercase());
                        view.prefetch_avatars(members.iter().filter_map(|member| member.avatar_url.clone()), cx);
                        view.install_member_snapshot(members);
                        view.schedule_startup_checkpoint(cx);
                    }
                    Err(error) if !matches!(view.server_members, Some(Ok(_))) => {
                        view.server_members = Some(Err(error));
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn install_member_snapshot(&mut self, members: Vec<postline_core::Member>) {
        self.authors = members.iter().map(|member| (member.user_id.clone(), member.label().to_owned())).collect();
        self.author_colors = members.iter().filter_map(|member| {
            let color = member.role_color.as_deref().and_then(parse_role_color)?;
            Some((member.user_id.clone(), color))
        }).collect();
        self.author_avatars = members.iter().map(|member| (member.user_id.clone(), member.avatar_url.clone())).collect();
        self.server_members = Some(Ok(members));
    }

    pub(super) fn member_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let (id, count, detail) = if let Some(server) = &self.server {
            let (count, detail) = match &self.server_members {
                Some(Ok(members)) => (members.len(), None),
                Some(Err(_)) => (0, Some(tr("app.could_not_load_members"))),
                None => (0, Some(tr("common.loading"))),
            };
            (&server.id, count, detail)
        } else if let Some(group) = self.active_group() {
            (
                &group.id,
                group.recipients.len() + usize::from(self.session.is_some()),
                None,
            )
        } else {
            return div().id("member-sidebar");
        };
        let view = cx.weak_entity();
        div()
            .id("member-sidebar")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .min_h(px(0.0))
            .rounded(crate::appearance::themes::FrameTarget::Members.current(cx))
            .overflow_hidden()
            .bg(crate::appearance::wallpaper::Region::Members.surface(cx))
            .p_2()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .py_2()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(if detail.is_none() && crate::appearance::themes::bash::active(cx) {
                        format!("$ who  [{count}]")
                    } else if detail.is_none() {
                        crate::locale::tf!(
                            "app.members_2",
                            count = crate::locale::number(count as u64)
                        )
                    } else {
                        tr("app.members").into()
                    }),
            )
            .children(detail.map(|message| {
                div()
                    .px_2()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(message)
            }))
            .child(
                uniform_list(
                    SharedString::from(format!("member-list-{id}")),
                    count,
                    move |range, _, cx| {
                        let Some(handle) = view.upgrade() else {
                            return Vec::new();
                        };
                        let workspace = handle.read(cx);
                        range
                            .filter_map(|index| {
                                let (id, name, owner_id, status) = workspace.member_at(index)?;
                                let avatar = workspace.person_avatar(
                                    name,
                                    workspace.author_avatar_source(id, None),
                                    px(25.),
                                    view.clone(),
                                );
                                Some(member_row(
                                    view.clone(),
                                    super::profiles::ProfileTarget::new(
                                        id.to_owned(),
                                        workspace.server.as_ref().map(|server| server.id.as_str()),
                                    ),
                                    name,
                                    Some(id) == owner_id,
                                    workspace.author_colors.get(id).copied(),
                                    status,
                                    avatar,
                                    cx,
                                ))
                            })
                            .collect()
                    },
                )
                .flex_1()
                .min_h(px(0.0))
                .w_full(),
            )
    }

    fn member_at(&self, index: usize) -> Option<(&str, &str, Option<&str>, &str)> {
        if let Some(server) = &self.server {
            let member = self.server_members.as_ref()?.as_ref().ok()?.get(index)?;
            let status = if self.session.as_ref().is_some_and(|session| {
                session.user.id == member.user_id
            }) {
                self.own_presence_status()
            } else {
                member.status.as_deref().unwrap_or("offline")
            };
            return Some((
                &member.user_id,
                member.label(),
                server.owner_id.as_deref(),
                status,
            ));
        }
        let group = self.active_group()?;
        let owner = group.owner_id.as_deref();
        let index = if let Some(session) = &self.session {
            if index == 0 {
                return Some((
                    &session.user.id,
                    session.user.label(),
                    owner,
                    self.own_presence_status(),
                ));
            }
            index - 1
        } else {
            index
        };
        let member = group.recipients.get(index)?;
        Some((&member.id, member.label(), owner, "offline"))
    }
}

fn member_row(
    view: WeakEntity<Workspace>,
    target: super::profiles::ProfileTarget,
    name: &str,
    owner: bool,
    role_color: Option<gpui::Hsla>,
    status: &str,
    avatar: super::people::PersonAvatar,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let bash = crate::appearance::themes::bash::active(cx);
    let menu_view = view.clone();
    let menu_target = target.clone();
    div().id(SharedString::from(format!("member-menu-{}", target.user))).w_full().on_mouse_down(gpui::MouseButton::Right, move |event, window, cx| {
        cx.stop_propagation();
        let _ = menu_view.update(cx, |view, cx| {
            view.open_member_context_menu(menu_target.clone(), event.position, window, cx);
        });
    }).child(Button::new(SharedString::from(format!("member-{}", target.user)))
        .ghost()
        .w_full()
        .justify_start()
        .px_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .min_w(px(0.0))
                .child(if bash {
                    crate::appearance::themes::bash::presence(status, cx)
                } else {
                    div().relative().flex_shrink_0().child(avatar).child(
                        super::people::presence_indicator(status, px(10.), cx)
                            .absolute()
                            .bottom_0()
                            .left_0(),
                    )
                })
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .when_some(role_color, |name, color| name.text_color(color))
                        .child(name.to_owned()),
                )
                .when(owner, |row| {
                    if bash { row.child(div().text_color(Theme::global(cx).colors.primary).child("[*]")) }
                    else { row.child(div().flex_shrink_0().child(super::people::owner_badge(cx))) }
                }),
        )
        .tooltip(name.to_owned())
        .on_click(move |event, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.show_member_mini_profile(
                    target.clone(),
                    super::controls::menu_position(event).y,
                    window,
                    cx,
                )
            });
        }))
}

impl Workspace {
    fn open_member_context_menu(&mut self, target: super::profiles::ProfileTarget, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::menu::{Item, Menu};
        use super::menus::MenuKind;
        if self.modal.is_some() || self.session.is_none() { return; }
        let own = self.session.as_ref().is_some_and(|session| session.user.id == target.user);
        let account = self.account_revision;
        let revision = self.server_revision;
        let channel = self.channel_revision;
        let weak = cx.weak_entity();
        let id = target.user.clone();
        let action = |label, run: fn(&mut Workspace, super::profiles::ProfileTarget, &mut Window, &mut Context<Workspace>)| {
            let weak = weak.clone(); let target = target.clone();
            Item::new(label).symbol(crate::server_icons::CHAT).on_click(move |_, window, cx| {
                let weak = weak.clone(); let target = target.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.account_revision != account || view.server_revision != revision || view.channel_revision != channel || view.modal.is_some() { return; }
                        view.dismiss_context_menu_now(window, cx);
                        run(view, target, window, cx);
                    });
                });
            })
        };
        let profile = self.profile_context_item(target.clone(), cx);
        let copy = Self::copy_user_id_context_item(id.clone());
        let popup = Menu::build(window, cx, |menu, _, _| {
            menu.min_w(px(200.))
                .item(profile)
                .when(!own, |menu| menu.item(action(tr("common.message"), |view, target, window, cx| view.open_direct_message(target.user, window, cx))))
                .separator()
                .item(copy)
        });
        self.show_context_menu(MenuKind::Member(id), popup, position, window, cx);
    }
}

#[cfg(test)]
mod member_profile_position_tests {
    use super::*;
    use crate::appearance::themes::{PanelPositions, Side};

    #[test]
    fn right_member_panel_places_profile_to_its_left() {
        let p = PanelPositions::default();
        let (anchor, corner, width) = member_profile_anchor(1200., 230., 220., p, px(120.));
        assert_eq!(corner, gpui::Corner::TopRight);
        assert_eq!(f32::from(anchor.x), 972.);
        assert!(f32::from(width) > 300.);
    }

    #[test]
    fn left_panel_with_left_navigation_places_profile_to_the_right() {
        let p = PanelPositions { navigation: Side::Left, members: Side::Left, ..Default::default() };
        let (anchor, corner, _) = member_profile_anchor(1200., 230., 220., p, px(120.));
        assert_eq!(corner, gpui::Corner::TopLeft);
        assert_eq!(f32::from(anchor.x), 525.);
    }

    #[test]
    fn right_panel_with_right_navigation_respects_navigation_width() {
        let p = PanelPositions { navigation: Side::Right, members: Side::Right, ..Default::default() };
        let (anchor, corner, _) = member_profile_anchor(1200., 230., 220., p, px(120.));
        assert_eq!(corner, gpui::Corner::TopRight);
        assert_eq!(f32::from(anchor.x), 675.);
    }
}
