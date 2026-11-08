use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{div, px, uniform_list, App, Context, IntoElement, SharedString, WeakEntity};
use gpui_component::{button::ButtonVariants, Theme};

use super::{render::parse_role_color, Workspace};
use crate::server_icons::{action_icon, CROWN};

impl Workspace {
    pub(super) fn has_member_panel(&self) -> bool {
        self.server.is_some() || self.active_group().is_some()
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
                        view.authors = members
                            .iter()
                            .map(|member| (member.user_id.clone(), member.label().to_owned()))
                            .collect();
                        view.author_colors = members
                            .iter()
                            .filter_map(|member| {
                                let color =
                                    member.role_color.as_deref().and_then(parse_role_color)?;
                                Some((member.user_id.clone(), color))
                            })
                            .collect();
                        view.author_avatars = members
                            .iter()
                            .map(|member| (member.user_id.clone(), member.avatar_url.clone()))
                            .collect();
                        view.prefetch_avatars(
                            members
                                .iter()
                                .filter_map(|member| member.avatar_url.clone()),
                            cx,
                        );
                        view.server_members = Some(Ok(members));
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
            .bg(crate::appearance::themes::surface(
                crate::appearance::themes::Surface::Panel,
                cx,
            ))
            .p_2()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .py_2()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(if detail.is_none() {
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
                        let own_id = workspace
                            .session
                            .as_ref()
                            .map(|session| session.user.id.as_str());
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
                                    id,
                                    name,
                                    Some(id) == own_id,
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
            return Some((
                &member.user_id,
                member.label(),
                server.owner_id.as_deref(),
                member.status.as_deref().unwrap_or("offline"),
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
    id: &str,
    name: &str,
    own: bool,
    owner: bool,
    role_color: Option<gpui::Hsla>,
    status: &str,
    avatar: super::people::PersonAvatar,
    cx: &App,
) -> Button {
    let colors = Theme::global(cx).colors;
    let id = id.to_owned();
    Button::new(SharedString::from(format!("member-{id}")))
        .ghost()
        .w_full()
        .justify_start()
        .px_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(
                    div().relative().flex_shrink_0().child(avatar).child(
                        super::people::presence_indicator(status, px(10.), cx)
                            .absolute()
                            .bottom_0()
                            .left_0(),
                    ),
                )
                .child(
                    div()
                        .truncate()
                        .when_some(role_color, |name, color| name.text_color(color))
                        .child(name.to_owned()),
                )
                .when(owner, |row| {
                    row.child(
                        action_icon(CROWN)
                            .size(px(14.))
                            .text_color(colors.accent)
                            .flex_shrink_0(),
                    )
                })
                .when(own && !owner, |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("common.you")),
                    )
                }),
        )
        .tooltip(name.to_owned())
        .on_click(move |event, window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.show_mini_profile(
                    id.clone(),
                    super::controls::menu_position(event),
                    window,
                    cx,
                )
            });
        })
}
