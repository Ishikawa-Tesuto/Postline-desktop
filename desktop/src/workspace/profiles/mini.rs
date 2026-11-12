//! Lightweight contextual profile. Shares identity/images with the full profile,
//! but keeps its server data and request lifetime separate from modal state.
use super::*;
use crate::appearance::AppearancePreferences;
use crate::ui::popup::{Kind, Style};
use crate::workspace::motion::Motion;
use gpui::{
    actions, AnyElement, App, EntityId, FocusHandle, KeyBinding, Pixels, Point, Subscription,
};

const CONTEXT: &str = "PostlineMiniProfile";
actions!(mini_profile, [DismissMiniProfile]);

pub(in crate::workspace) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", DismissMiniProfile, Some(CONTEXT))]);
}

pub(in crate::workspace) struct MiniProfile {
    user: String,
    card: Entity<ProfileCard>,
    scope: ProfileScope,
    position: Point<Pixels>,
    corner: gpui::Corner,
    max_width: Option<Pixels>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    motion: Motion,
    sequence: u64,
    // Dropped on close; reopening profiles must not accumulate observers.
    _subscription: Subscription,
    _activation: Subscription,
}

impl Workspace {
    pub(in crate::workspace) fn show_mini_profile(
        &mut self,
        user: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_mini_profile_anchored(user, position, gpui::Corner::TopLeft, None, window, cx);
    }

    pub(in crate::workspace) fn show_mini_profile_anchored(
        &mut self,
        user: String,
        position: Point<Pixels>,
        corner: gpui::Corner,
        max_width: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        // A mouse-down outside the profile happens before the member row's
        // click event. When animations are off the card may already be gone,
        // so suppress reopening it from that same click.
        if self.last_mini_outside_close.take().is_some_and(|(closed_user, when)| {
            closed_user == user && when.elapsed() < std::time::Duration::from_millis(250)
        }) {
            return;
        }
        if self
            .mini_profile
            .as_ref()
            .is_some_and(|mini| mini.user == user)
        {
            // Mouse-down outside can begin the close animation before the
            // click event reaches a member row. Never reopen the same user
            // while their previous mini-profile is still closing.
            self.close_mini_profile(window, cx);
            return;
        }
        self.dismiss_mini_profile_now(window, cx);
        self.dismiss_inbox_now(window, cx);
        self.dismiss_context_menu_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.presence_menu_open = false;
        self.search.quick_open = false;
        let fallback = self.authors.get(&user).cloned().unwrap_or_else(|| {
            if user == session.user.id {
                session.user.label().to_owned()
            } else {
                user.clone()
            }
        });
        let card = match self.profile_cards.get(&user) {
            Some(card) => card.clone(),
            None => {
                if self.profile_cards.len() >= 64 {
                    self.profile_cards.clear();
                }
                let card = cx.new(|_| ProfileCard::new(fallback));
                self.profile_cards.insert(user.clone(), card.clone());
                card
            }
        };
        card.update(cx, |card, cx| {
            card.name_override = None;
            card.compact_user = Some(user.clone());
            cx.notify();
        });
        let server = self
            .server
            .as_ref()
            .map(|server| (server.id.clone(), server.name.clone()));
        let mut scope = ProfileScope::new(server.clone());
        scope.selected = server.is_some();
        scope.loading = scope.selected;
        self.mini_profile_sequence += 1;
        let sequence = self.mini_profile_sequence;
        let revision = self.account_revision;
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window);
        let subscription = cx.observe(&card, |_, _, cx| cx.notify());
        let activation = cx.subscribe_in(
            &card,
            window,
            |view, _, _: &super::super::modals::OpenFullProfile, window, cx| {
                view.expand_mini_profile(false, window, cx)
            },
        );
        self.mini_profile = Some(MiniProfile {
            user: user.clone(),
            card: card.clone(),
            scope,
            position,
            corner,
            max_width,
            focus,
            previous,
            sequence,
            motion: Style::get(Kind::Popover, cx).motion(cx),
            _subscription: subscription,
            _activation: activation,
        });
        self.refresh_profile_card(user.clone(), card, session.clone(), cx);
        if let Some((server, _)) = server {
            let api = self.api.clone();
            let task = self.runtime.spawn(async move {
                let (member, roles) = tokio::try_join!(
                    api.server_profile(&session, &server, &user),
                    api.server_roles(&session, &server)
                )?;
                Ok::<_, anyhow::Error>((member, roles))
            });
            cx.spawn(async move |view, cx| {
                let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision != revision {
                        return;
                    }
                    let Some(mini) = view
                        .mini_profile
                        .as_mut()
                        .filter(|mini| mini.sequence == sequence)
                    else {
                        return;
                    };
                    mini.scope.loading = false;
                    match result {
                        Ok((member, roles)) => {
                            mini.card.update(cx, |card, cx| {
                                card.name_override = member.nickname.clone();
                                cx.notify();
                            });
                            mini.scope.member = Some(member);
                            mini.scope.roles = roles;
                        }
                        Err(_) => {
                            mini.scope.error =
                                Some(tr("profiles.could_not_load_server_profile").into())
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn close_mini_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(mini) = self.mini_profile.as_mut() else {
            return;
        };
        if mini.motion.closing() {
            return;
        }
        if let Some(previous) = mini.previous.take() {
            previous.focus(window);
        }
        let sequence = mini.sequence;
        if let Some(duration) = mini.motion.close(animated) {
            cx.spawn_in(window, async move |view, cx| {
                cx.background_executor().timer(duration).await;
                let _ = view.update_in(cx, |view, window, cx| {
                    if view
                        .mini_profile
                        .as_ref()
                        .is_some_and(|mini| mini.sequence == sequence && mini.motion.closing())
                    {
                        view.dismiss_mini_profile_now(window, cx);
                    }
                });
            })
            .detach();
        } else {
            self.dismiss_mini_profile_now(window, cx);
        }
        cx.notify();
    }

    pub(in crate::workspace) fn dismiss_mini_profile_now(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mini) = self.mini_profile.take() {
            if mini.focus.contains_focused(window, cx) {
                if let Some(previous) = mini.previous {
                    previous.focus(window);
                }
            }
            cx.notify();
        }
    }

    fn expand_mini_profile(&mut self, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mini) = self
            .mini_profile
            .as_ref()
            .filter(|mini| !mini.motion.closing())
        else {
            return;
        };
        let user = mini.user.clone();
        let server = mini.scope.server.clone();
        let selected = mini.scope.selected;
        self.dismiss_mini_profile_now(window, cx);
        self.show_profile_context(user, server, selected, window, cx);
        if edit {
            self.open_profile_editor(window, cx);
        }
    }

    pub(in crate::workspace) fn mini_profile_layer(
        &self,
        window: &mut Window,
        surface: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mini = self.mini_profile.as_ref()?;
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let progress = mini.motion.frame(window, surface);
        let scope = &mini.scope;
        let profile = mini
            .card
            .read(cx)
            .result
            .as_ref()
            .and_then(|r| r.as_ref().ok());
        let bio = scope
            .member
            .as_ref()
            .and_then(|member| member.bio.as_deref())
            .or_else(|| profile.and_then(|profile| profile.bio.as_deref()))
            .filter(|bio| !bio.trim().is_empty())
            .map(str::to_owned);
        let viewport = window.viewport_size();
        let width = px(PROFILE_WIDTH)
            .min(viewport.width - px(16.))
            .min(mini.max_width.unwrap_or(viewport.width));
        let style = Style::get(Kind::Popover, cx);
        let own = self
            .session
            .as_ref()
            .is_some_and(|session| session.user.id == mini.user);
        let body = style
            .shell("mini-profile")
            .key_context(CONTEXT)
            .track_focus(&mini.focus)
            .tab_group()
            .occlude()
            .w(width)
            .max_h((viewport.height - px(16.)).max(px(0.)))
            .flex()
            .flex_col()
            .overflow_hidden()
            .opacity(progress)
            .on_mouse_down_out(cx.listener(|view, _, window, cx| {
                if let Some(mini) = view.mini_profile.as_ref() {
                    view.last_mini_outside_close = Some((mini.user.clone(), std::time::Instant::now()));
                }
                view.close_mini_profile(window, cx);
            }))
            .on_action(cx.listener(|view, _: &DismissMiniProfile, window, cx| {
                view.close_mini_profile(window, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("mini-profile-scroll")
                    .w_full()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(mini.card.clone())
                    .child(
                        div()
                            .p(style.padding)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when_some(scope.server.as_ref(), |body, (_, name)| {
                                body.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(name.clone()),
                                )
                            })
                            .when_some(bio, |body, bio| {
                                body.child(
                                    div()
                                        .text_sm()
                                        .w_full()
                                        .min_w(px(0.))
                                        .whitespace_normal()
                                        .child(bio),
                                )
                            })
                            .when(scope.loading, |body| {
                                body.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(tr("common.loading")),
                                )
                            })
                            .children(scope.error.iter().map(|error| {
                                div()
                                    .text_xs()
                                    .text_color(colors.danger)
                                    .child(error.clone())
                            }))
                            .when_some(scope.member.as_ref(), |body, member| {
                                body.child(
                                    div().flex().flex_wrap().gap_1().children(
                                        scope
                                            .roles
                                            .iter()
                                            .filter(|role| {
                                                scope.server.as_ref().is_some_and(|(server, _)| {
                                                    role.id != format!("r_{server}_member")
                                                        && has_role(member, role, server)
                                                })
                                            })
                                            .map(|role| {
                                                div()
                                                    .max_w_full()
                                                    .rounded(theme.radius)
                                                    .px_2()
                                                    .py_1()
                                                    .bg(colors.list_active)
                                                    .child(role_badge(role, cx))
                                            }),
                                    ),
                                )
                            }),
                    ),
            )
            .when(own, |body| {
                body.child(
                    div().absolute().top_2().right_2().child(
                        super::super::controls::icon_action(
                            "edit-mini-profile",
                            tr("common.edit_profile"),
                            crate::server_icons::EDIT,
                        )
                        .bg(style.background)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.expand_mini_profile(true, window, cx)
                        })),
                    ),
                )
            })
            .when(mini.motion.closing(), |body| {
                body.child(div().absolute().inset_0().occlude())
            });
        Some(style.place(body, mini.position, mini.corner, progress))
    }
}
