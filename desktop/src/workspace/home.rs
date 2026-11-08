use crate::locale::tr;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, App, AppContext, Context, Entity, IntoElement, Window};
use gpui_component::{
    button::{Button, ButtonVariants},
    input::{Enter, Input, InputState},
    Disableable, Selectable, Theme,
};
use postline_core::{DirectMessage, Relationship, RelationshipType};

use super::{
    motion,
    panels::PanelLayout,
    render::{icon_button, navigation, notice},
    Workspace,
};
use crate::{
    appearance::{AppearancePreferences, Panel},
    server_icons::{action_icon, CHAT, CHECK, CLOSE, PEOPLE, SEARCH},
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Online,
    #[default]
    All,
    Requests,
    Add,
}

pub(super) struct Home {
    tab: Tab,
    tag: Entity<InputState>,
    friend_search: Entity<InputState>,
    conversation_search: Entity<InputState>,
    friends: Vec<Relationship>,
    dms: Vec<DirectMessage>,
    loading: bool,
    busy: bool,
    feedback: Option<Result<String, String>>,
    load_error: Option<String>,
    refresh: Option<gpui::Task<()>>,
}

impl Home {
    pub(super) fn find_dm(&self, channel_id: &str) -> Option<DirectMessage> {
        self.dms.iter().find(|dm| dm.id == channel_id).cloned()
    }

    pub(super) fn replace_dms(&mut self, dms: Vec<DirectMessage>) {
        self.dms = dms;
    }

    pub(super) fn mark_dm_read(&mut self, channel_id: &str, up_to: u64) {
        for dm in &mut self.dms {
            if dm.id == channel_id {
                let current = dm.last_read_message_id.as_deref()
                    .and_then(|id| id.parse::<u64>().ok()).unwrap_or(0);
                if up_to > current {
                    dm.last_read_message_id = Some(up_to.to_string());
                    dm.unread_count = 0;
                }
            }
        }
    }

    pub(super) fn update_friend_presence(&mut self, user_id: &str, status: &str) {
        for friend in &mut self.friends {
            if friend.user_id == user_id {
                friend.status = status.to_owned();
            }
        }
    }

    pub(super) fn update_language(&self, window: &mut Window, cx: &mut Context<Workspace>) {
        self.friend_search.update(cx, |input, cx| {
            input.set_placeholder(tr("Поиск друзей", "Search friends"), window, cx);
        });
        self.conversation_search.update(cx, |input, cx| {
            input.set_placeholder(tr("Найти переписку", "Find a conversation"), window, cx);
        });
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            tab: Tab::All,
            tag: cx.new(|cx| InputState::new(window, cx).placeholder("username#tag")),
            friend_search: cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr("Поиск друзей", "Search friends"))
            }),
            conversation_search: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr("Найти переписку", "Find a conversation"))
            }),
            friends: Vec::new(),
            dms: Vec::new(),
            loading: false,
            busy: false,
            feedback: None,
            load_error: None,
            refresh: None,
        }
    }
}

enum SocialAction {
    Add { username: String, tag: String },
    Accept(String),
    Remove(String),
    OpenDm(String),
}

enum Outcome {
    Request { accepted: bool },
    RelationshipChanged,
    Dm(DirectMessage),
}

impl Workspace {
    pub(super) fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_server(window, cx);
        self.refresh_home(cx);
        cx.notify();
    }

    pub(super) fn start_home_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        self.home.refresh = Some(cx.spawn_in(window, async move |view, cx| loop {
            executor.timer(Duration::from_secs(15)).await;
            if view
                .update_in(cx, |view, window, cx| {
                    if view.update_presence_idle() { cx.notify(); }
                    if view.channel.is_none() {
                        view.load_security_sessions(false, window, cx);
                    }
                    if view.server.is_none() {
                        view.refresh_home(cx);
                    } else {
                        view.refresh_server_members(cx);
                        if !view.channels_pending && !view.layout_dialog_pending() {
                            view.reload_layout(None, window, cx);
                        }
                    }
                })
                .is_err()
            {
                break;
            }
        }));
    }

    fn refresh_home(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.home.loading || self.home.busy {
            return;
        }
        self.home.loading = true;
        cx.notify();
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            tokio::join!(api.friends(&session), api.direct_messages(&session))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if revision != view.account_revision {
                    return;
                }
                view.home.loading = false;
                view.home.load_error = None;
                match result {
                    Ok((friends, dms)) => {
                        match friends {
                            Ok(friends) => {
                                view.home.friends = friends;
                            }
                            Err(error) => {
                                view.home.load_error = Some(crate::locale::localized_format!(
                                    "Друзья: {error}",
                                    "Friends: {error}"
                                ))
                            }
                        }
                        match dms {
                            Ok(dms) => {
                                view.home.dms = dms;
                                if view.server.is_none() {
                                    let dm = view
                                        .channel
                                        .as_ref()
                                        .and_then(|channel| {
                                            view.home.dms.iter().find(|dm| dm.id == channel.id)
                                        })
                                        .cloned();
                                    if let Some(dm) = dm {
                                        view.sync_conversation_people(&dm);
                                    }
                                }
                            }
                            Err(error) => {
                                view.home.load_error.get_or_insert_with(|| {
                                    crate::locale::localized_format!(
                                        "Переписки: {error}",
                                        "Conversations: {error}"
                                    )
                                });
                            }
                        }
                    }
                    Err(error) => view.home.load_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_friend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.home.tag.read(cx).value();
        let Some((username, tag)) = value.trim().rsplit_once('#').filter(|(username, tag)| {
            !username.is_empty()
                && !username.contains('#')
                && !username.contains(char::is_whitespace)
                && tag.len() == 4
                && tag.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) else {
            self.home.feedback = Some(Err(
                tr("Введите username#tag.", "Enter username#tag.").into()
            ));
            cx.notify();
            return;
        };
        self.social_action(
            SocialAction::Add {
                username: username.into(),
                tag: tag.to_ascii_lowercase(),
            },
            window,
            cx,
        );
    }

    pub(super) fn open_direct_message(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dm) = self
            .home
            .dms
            .iter()
            .find(|dm| {
                !dm.is_group
                    && (dm.recipient_id.as_ref() == Some(&id)
                        || dm.recipients.iter().any(|recipient| recipient.id == id))
            })
            .cloned()
        {
            self.close_modal(window, cx);
            self.select_dm(dm, window, cx);
            return;
        }
        self.social_action(SocialAction::OpenDm(id), window, cx);
    }

    pub(super) fn social_busy(&self) -> bool {
        self.home.busy || self.home.loading
    }

    pub(super) fn social_error(&self) -> Option<&str> {
        self.home
            .feedback
            .as_ref()?
            .as_ref()
            .err()
            .map(String::as_str)
    }

    pub(super) fn clear_social_feedback(&mut self) {
        self.home.feedback = None;
    }

    fn social_action(&mut self, action: SocialAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.home.busy || self.home.loading {
            return;
        }
        self.home.busy = true;
        self.home.feedback = None;
        cx.notify();
        let account = self.account_revision;
        let location = (
            self.server_revision,
            self.channel_revision,
            self.modal_sequence,
        );
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let outcome = match action {
                SocialAction::Add { username, tag } => Outcome::Request {
                    accepted: api.request_friend(&session, &username, &tag).await?,
                },
                SocialAction::Accept(id) => {
                    api.accept_friend(&session, &id).await?;
                    Outcome::RelationshipChanged
                }
                SocialAction::Remove(id) => {
                    api.remove_friend_request(&session, &id).await?;
                    Outcome::RelationshipChanged
                }
                SocialAction::OpenDm(id) => Outcome::Dm(api.open_dm(&session, &id).await?),
            };
            Ok::<_, anyhow::Error>(outcome)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if account != view.account_revision {
                    return;
                }
                view.home.busy = false;
                let outcome = match result {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) => {
                        let message = error.to_string();
                        let hint = if message.contains("user_not_found") {
                            tr("Пользователь не найден.", "User not found.").into()
                        } else if message.contains("already_friends") {
                            tr("Вы уже друзья.", "You are already friends.").into()
                        } else if message.contains("already_pending") {
                            tr("Заявка уже отправлена.", "A request has already been sent.").into()
                        } else {
                            message
                        };
                        view.home.feedback = Some(Err(hint));
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        view.home.feedback = Some(Err(error.to_string()));
                        cx.notify();
                        return;
                    }
                };
                match outcome {
                    Outcome::Request { accepted } => {
                        view.home
                            .tag
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        view.home.feedback = Some(Ok(if accepted {
                            tr("Заявка принята.", "Request accepted.")
                        } else {
                            tr("Заявка отправлена.", "Request sent.")
                        }
                        .into()));
                    }
                    Outcome::RelationshipChanged => {}
                    Outcome::Dm(dm) => {
                        view.home.dms.retain(|item| item.id != dm.id);
                        view.home.dms.insert(0, dm.clone());
                        if location
                            == (
                                view.server_revision,
                                view.channel_revision,
                                view.modal_sequence,
                            )
                        {
                            view.close_modal(window, cx);
                            view.select_dm(dm, window, cx);
                        }
                    }
                }
                view.refresh_home(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn active_group(&self) -> Option<&DirectMessage> {
        if self.server.is_some() {
            return None;
        }
        let channel = self.channel.as_ref()?;
        self.home
            .dms
            .iter()
            .find(|dm| dm.is_group && dm.id == channel.id)
    }

    fn sync_conversation_people(&mut self, dm: &DirectMessage) {
        let mut names = std::collections::HashMap::new();
        let mut avatars = std::collections::HashMap::new();
        for user in &dm.recipients {
            names.insert(user.id.clone(), user.label().to_owned());
            avatars.insert(user.id.clone(), user.avatar_url.clone());
        }
        if let Some(id) = &dm.recipient_id {
            if let Some(name) = dm
                .recipient_display_name
                .as_ref()
                .or(dm.recipient_username.as_ref())
            {
                names.insert(id.clone(), name.clone());
            }
            avatars.insert(id.clone(), dm.recipient_avatar_url.clone());
        }
        if self.authors != names || self.author_avatars != avatars {
            self.authors = names;
            self.author_avatars = avatars;
            for index in 0..self.timeline.items().len() {
                self.refresh_message_row(index);
            }
        }
        self.author_colors.clear();
    }

    pub(super) fn conversation_portrait(
        &self,
        cx: &Context<Self>,
    ) -> Option<super::people::PersonAvatar> {
        let channel = self.channel.as_ref()?;
        let dm = self
            .home
            .dms
            .iter()
            .find(|dm| dm.id == channel.id && !dm.is_group)?;
        Some(
            self.person_avatar(
                &channel.name,
                dm.recipient_avatar_url
                    .as_deref()
                    .or_else(|| dm.recipients.first()?.avatar_url.as_deref()),
                px(25.),
                cx.weak_entity(),
            ),
        )
    }

    pub(super) fn select_dm(&mut self, dm: DirectMessage, window: &mut Window, cx: &mut Context<Self>) {
        if self.server.is_some() {
            self.clear_server(window, cx);
        }
        self.sync_conversation_people(&dm);
        self.select_channel(dm.channel(), window, cx);
    }

    pub(super) fn dm_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let search = self
            .home
            .conversation_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let dms = self.home.dms.iter().filter(|dm| {
            dm.channel().name.to_lowercase().contains(&search)
                || dm
                    .recipients
                    .iter()
                    .any(|user| user.username.to_lowercase().contains(&search))
        });
        let people = self.home.friends.iter().filter(|friend| {
            !search.is_empty()
                && friend.relationship_type == RelationshipType::Friend
                && matches_friend(friend, &search)
                && !self.home.dms.iter().any(|dm| {
                    !dm.is_group && dm.recipient_id.as_deref() == Some(friend.user_id.as_str())
                })
        });
        div()
            .id("dms")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .min_h(px(0.0))
            .p_2()
            .gap_2()
            .bg(colors.sidebar)
            .child(
                Input::new(&self.home.conversation_search)
                    .prefix(action_icon(SEARCH).size(px(16.0))),
            )
            .child(
                navigation(
                    "friends-nav".into(),
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(tr("Друзья", "Friends"))
                        .children(self.incoming_badge(cx)),
                    self.channel.is_none(),
                    cx,
                )
                .on_click(cx.listener(|view, _, window, cx| view.show_home(window, cx))),
            )
            .child(
                div()
                    .id("dm-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("ЛИЧНЫЕ СООБЩЕНИЯ", "DIRECT MESSAGES")),
                    )
                    .children(dms.clone().cloned().map(|dm| {
                        let channel = dm.channel();
                        let selected = self
                            .channel
                            .as_ref()
                            .is_some_and(|current| current.id == dm.id);
                        let peer_status = dm.recipient_id.as_deref()
                            .and_then(|id| self.home.friends.iter()
                                .find(|friend| friend.user_id == id))
                            .map(|friend| friend.status.as_str())
                            .unwrap_or("offline");
                        let label = div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w(px(0.0))
                            .child(home_avatar(
                                &channel.name,
                                peer_status,
                                self.person_avatar(
                                    &channel.name,
                                    dm.recipient_avatar_url.as_deref().filter(|_| !dm.is_group),
                                    px(30.),
                                    cx.weak_entity(),
                                ),
                                cx,
                            ))
                            .child(div().flex_1().min_w(px(0.0)).truncate().child(channel.name))
                            .when(dm.unread_count > 0, |label| label.child(
                                div().flex_shrink_0().px_2().rounded_full()
                                    .bg(colors.list_active_border).text_color(colors.background)
                                    .text_xs().child(dm.unread_count.min(999).to_string())
                            ));
                        let notification_target=super::notifications::Target::channel(dm.id.clone(), dm.channel().name, true);
                        navigation(format!("dm-{}", dm.id), label, selected, cx)
                        .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |view, _, window, cx| {
                            view.open_notification_settings(Some(notification_target.clone()), window, cx);
                        })).on_click(
                            cx.listener(move |view, _, window, cx| {
                                view.select_dm(dm.clone(), window, cx)
                            }),
                        )
                    }))
                    .children(people.clone().map(|friend| {
                        let id = friend.user_id.clone();
                        Button::new(gpui::SharedString::from(format!("find-dm-{id}")))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .tooltip(tr("Начать переписку", "Start a conversation"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w(px(0.0))
                                    .child(home_avatar(
                                        friend.label(),
                                        &friend.status,
                                        self.person_avatar(
                                            friend.label(),
                                            friend.avatar_url.as_deref(),
                                            px(30.),
                                            cx.weak_entity(),
                                        ),
                                        cx,
                                    ))
                                    .child(div().truncate().child(friend.label().to_owned())),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_direct_message(id.clone(), window, cx)
                            }))
                    }))
                    .when(
                        dms.clone().next().is_none()
                            && people.clone().next().is_none()
                            && !self.home.loading,
                        |list| {
                            list.child(
                                div()
                                    .px_2()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(if search.is_empty() {
                                        tr("Переписок пока нет", "No conversations yet")
                                    } else {
                                        tr("Ничего не найдено", "No results")
                                    }),
                            )
                        },
                    ),
            )
    }

    fn incoming_badge(&self, cx: &App) -> Option<gpui::Div> {
        let count = self
            .home
            .friends
            .iter()
            .filter(|friend| friend.relationship_type == RelationshipType::PendingReceived)
            .count();
        let colors = Theme::global(cx).colors;
        (count > 0).then(|| {
            div()
                .px_1()
                .rounded_full()
                .bg(colors.danger)
                .text_color(colors.danger_foreground)
                .text_xs()
                .child(count.to_string())
        })
    }

    pub(super) fn home_page(
        &self,
        layout: &PanelLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let unavailable = self.home.loading || self.home.busy;
        let tab = self.home.tab;
        let search = self
            .home
            .friend_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let tabs = div()
            .flex()
            .items_center()
            .flex_wrap()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .pr_3()
                    .border_r_1()
                    .border_color(colors.border)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_icon(PEOPLE).size(px(16.0)))
                    .child(tr("Друзья", "Friends")),
            )
            .children(
                [
                    (Tab::Online, tr("В сети", "Online")),
                    (Tab::All, tr("Все", "All")),
                    (Tab::Requests, tr("Заявки", "Requests")),
                    (Tab::Add, tr("Добавить друга", "Add friend")),
                ]
                .into_iter()
                .map(|(destination, label)| {
                    super::controls::labelled_action(label, label)
                        .selected(tab == destination)
                        .map(|button| {
                            if destination == Tab::Add {
                                button.primary()
                            } else {
                                button.ghost()
                            }
                        })
                        .when(destination == Tab::Requests, |button| {
                            button.children(self.incoming_badge(cx))
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.home.tab = destination;
                            view.home.feedback = None;
                            if destination == Tab::Add {
                                view.home
                                    .tag
                                    .update(cx, |input, cx| input.focus(window, cx));
                            }
                            cx.notify();
                        }))
                }),
            );
        let friends = self.home.friends.iter().filter(|friend| {
            let relationship = friend.relationship_type;
            let in_tab = match tab {
                Tab::Online => {
                    relationship == RelationshipType::Friend && matches!(friend.status.as_str(), "online" | "idle" | "dnd")
                }
                Tab::All => relationship == RelationshipType::Friend,
                Tab::Requests => matches!(
                    relationship,
                    RelationshipType::PendingSent | RelationshipType::PendingReceived
                ),
                Tab::Add => false,
            };
            in_tab && matches_friend(friend, &search)
        });
        let count = friends.clone().count();
        let title = match tab {
            Tab::Online => tr("В сети", "Online"),
            Tab::All => tr("Все друзья", "All friends"),
            Tab::Requests => tr("Заявки", "Requests"),
            Tab::Add => tr("Добавить друга", "Add friend"),
        };
        let content = motion::reveal(
            div()
                .id("home-content")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .gap_3()
                .p_4()
                .children(
                    self.home
                        .load_error
                        .iter()
                        .cloned()
                        .map(|error| notice(error, colors.danger)),
                )
                .when(self.home.load_error.is_some(), |page| {
                    page.child(
                        div().child(
                            Button::new("refresh-home")
                                .ghost()
                                .label(tr("Повторить", "Retry"))
                                .disabled(unavailable)
                                .on_click(cx.listener(|view, _, _, cx| view.refresh_home(cx))),
                        ),
                    )
                })
                .children(self.home.feedback.iter().map(|feedback| match feedback {
                    Ok(message) => notice(message.clone(), colors.foreground).into_any_element(),
                    Err(message) => notice(message.clone(), colors.danger).into_any_element(),
                }))
                .when(tab == Tab::Add, |page| {
                    page.child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(tr(
                                "Введите имя пользователя и его тег.",
                                "Enter the username and tag.",
                            )),
                    )
                    .child(
                        div()
                            .id("friend-tag-form")
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .on_action(cx.listener(|view, _: &Enter, window, cx| {
                                view.add_friend(window, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                div()
                                    .w(px(260.0))
                                    .max_w_full()
                                    .child(Input::new(&self.home.tag).disabled(self.home.busy)),
                            )
                            .child(
                                Button::new("send-friend-request")
                                    .primary()
                                    .label(tr("Отправить заявку", "Send request"))
                                    .disabled(unavailable)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.add_friend(window, cx)
                                    })),
                            ),
                    )
                })
                .when(tab != Tab::Add, |page| {
                    page.child(
                        Input::new(&self.home.friend_search)
                            .prefix(action_icon(SEARCH).size(px(16.0))),
                    )
                    .child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(format!("{title} · {count}")),
                    )
                    .when(count == 0, |page| {
                        page.child(div().text_sm().text_color(colors.muted_foreground).child(
                            if self.home.loading {
                                tr("Загрузка…", "Loading…")
                            } else if !search.is_empty() {
                                tr("Ничего не найдено", "No results")
                            } else {
                                match tab {
                                    Tab::Online => {
                                        tr("Друзей в сети пока нет", "No friends online")
                                    }
                                    Tab::All => tr("Друзей пока нет", "No friends yet"),
                                    _ => tr("Заявок пока нет", "No requests yet"),
                                }
                            },
                        ))
                    })
                    .children(friends.map(|friend| self.friend_row(friend, unavailable, cx)))
                }),
            ("home-tab", tab as usize),
            cx.global::<AppearancePreferences>().options.animate_modals,
        );
        div()
            .id("postline-home")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(tabs)
            .child(if tab == Tab::Add {
                content
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .id("friends-pane")
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .w(px(layout.friends))
                            .min_h(px(0.0))
                            .child(content),
                    )
                    .child(self.panel_handle(
                        Panel::Friends,
                        layout.friends,
                        layout.limit(Panel::Friends),
                        cx,
                    ))
                    .into_any_element()
            })
    }

    fn friend_row(
        &self,
        friend: &Relationship,
        unavailable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let id = friend.user_id.clone();
        let profile = id.clone();
        let accept = id.clone();
        let relationship = friend.relationship_type;
        let label = format!("{}#{}", friend.username, friend.discriminator);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(colors.border)
            .id(gpui::SharedString::from(format!("friend-row-{id}")))
            .hover(|row| row.bg(colors.list_hover))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w(px(0.0))
                    .gap_3()
                    .child(home_avatar(
                        friend.label(),
                        &friend.status,
                        self.person_avatar(
                            friend.label(),
                            friend.avatar_url.as_deref(),
                            px(30.),
                            cx.weak_entity(),
                        ),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                Button::new(gpui::SharedString::from(format!("profile-{id}")))
                                    .link()
                                    .p_0()
                                    .h_auto()
                                    .max_w_full()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .child(friend.label().to_owned()),
                                    )
                                    .tooltip(friend.label().to_owned())
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.show_profile(profile.clone(), window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(label),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(colors.muted_foreground).child(
                        match relationship {
                            RelationshipType::Friend => super::people::presence_label(&friend.status),
                            RelationshipType::PendingReceived => tr("Входящая", "Incoming"),
                            _ => tr("Отправлена", "Sent"),
                        },
                    ))
                    .when(relationship == RelationshipType::Friend, |row| {
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("write-{id}")),
                                tr("Написать", "Message"),
                                CHAT,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.open_direct_message(id.clone(), window, cx)
                                },
                            )),
                        )
                    })
                    .when(relationship == RelationshipType::PendingReceived, |row| {
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("accept-{accept}")),
                                tr("Принять", "Accept"),
                                CHECK,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.social_action(
                                        SocialAction::Accept(accept.clone()),
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        )
                    })
                    .when(relationship != RelationshipType::Friend, |row| {
                        let id = friend.user_id.clone();
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("remove-{id}")),
                                if relationship == RelationshipType::PendingReceived {
                                    tr("Отклонить", "Decline")
                                } else {
                                    tr("Отозвать", "Cancel request")
                                },
                                CLOSE,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.social_action(SocialAction::Remove(id.clone()), window, cx)
                                },
                            )),
                        )
                    }),
            )
    }
}

fn matches_friend(friend: &Relationship, search: &str) -> bool {
    search.is_empty()
        || friend.label().to_lowercase().contains(search)
        || format!("{}#{}", friend.username, friend.discriminator)
            .to_lowercase()
            .contains(search)
}

fn home_avatar(
    _name: &str,
    status: &str,
    avatar: super::people::PersonAvatar,
    cx: &App,
) -> gpui::Div {
    div()
        .size(px(30.))
        .relative()
        .child(avatar)
        .when(status != "offline", |avatar| {
            avatar.child(
                super::people::presence_indicator(status, px(9.), cx)
                    .absolute()
                    .bottom_0()
                    .right_0(),
            )
        })
}
