pub(super) const PROFILE_WIDTH: f32 = 300.;
pub(super) const PROFILE_BANNER_ASPECT_RATIO: f32 = 600. / 240.;

pub(super) fn profile_accent(value: &str) -> Option<gpui::Hsla> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) { return None; }
    u32::from_str_radix(hex, 16).ok().map(|value| gpui::rgb(value).into())
}

mod menu;
mod mini;
pub(in crate::workspace) use menu::{init, ProfilePopover};
pub(in crate::workspace) use mini::{init as init_mini, MiniProfile};

use super::{
    artwork::ArtworkTarget,
    modals::{ModalContent, ProfileCard},
    render::parse_role_color,
    Workspace,
};
use crate::locale::tr;
use chrono::{DateTime, Local};
use gpui::prelude::*;
use gpui::{div, px, Context, Div, Entity, SharedString, Window};
use gpui_component::{button::ButtonVariants, input::InputState, Disableable, Theme};
use postline_core::{Profile, Role, ServerProfile};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ProfileTarget {
    pub(super) user: String,
    server_id: Option<String>,
}

impl ProfileTarget {
    pub(super) fn new(user: String, server_id: Option<&str>) -> Self {
        Self { user, server_id: server_id.map(str::to_owned) }
    }

    fn server_context(
        &self,
        current: Option<&postline_core::Server>,
        servers: &[postline_core::Server],
    ) -> Option<(String, String)> {
        let id = self.server_id.as_deref()?;
        let name = current.into_iter().chain(servers)
            .find(|server| server.id == id)
            .map(|server| server.name.clone())
            .unwrap_or_else(|| tr("notifications.server").to_owned());
        Some((id.to_owned(), name))
    }
}

#[derive(Clone)]
pub(super) struct ProfileScope {
    pub(super) server: Option<(String, String)>,
    pub(super) selected: bool,
    member: Option<ServerProfile>,
    roles: Vec<Role>,
    loading: bool,
    changing: bool,
    error: Option<String>,
}

pub(super) struct CachedServerProfile {
    member: ServerProfile,
    roles: Vec<Role>,
    fetched_at: std::time::Instant,
}

impl CachedServerProfile {
    pub(super) fn new(member: ServerProfile, roles: Vec<Role>) -> Self {
        Self { member, roles, fetched_at: std::time::Instant::now() }
    }

    pub(super) fn apply(&self, scope: &mut ProfileScope) -> bool {
        scope.member = Some(self.member.clone());
        scope.roles = self.roles.clone();
        self.fetched_at.elapsed() < std::time::Duration::from_secs(60)
    }
}

impl ProfileScope {
    pub(super) fn new(server: Option<(String, String)>) -> Self {
        Self {
            server,
            selected: false,
            member: None,
            roles: Vec::new(),
            loading: false,
            changing: false,
            error: None,
        }
    }
}

pub(super) struct ProfileEditor {
    server: Option<(String, String)>,
    selected: bool,
    fields: [ProfileFields; 2],
    loading: bool,
    pub(super) saving: bool,
    error: Option<String>,
    saved: bool,
}

struct ProfileFields {
    name: Entity<InputState>,
    bio: Entity<InputState>,
    accent: Entity<InputState>,
    ready: bool,
    original_name: String,
    original_bio: String,
    original_accent: String,
}

impl ProfileFields {
    fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let bio = cx.new(|cx| InputState::new(window, cx).auto_grow(2, 5));
        let accent = cx.new(|cx| InputState::new(window, cx));
        for input in [&name, &bio, &accent] {
            cx.subscribe(
                input,
                |view, _, event: &gpui_component::input::InputEvent, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        if let Some(editor) = view.profile_editor.as_mut() {
                            editor.saved = false;
                            editor.error = None;
                            cx.notify();
                        }
                    }
                },
            )
            .detach();
        }
        Self {
            name,
            bio,
            accent,
            ready: false,
            original_name: String::new(),
            original_bio: String::new(),
            original_accent: String::new(),
        }
    }
    fn set(&mut self, name: &str, bio: &str, accent: &str, window: &mut Window, cx: &mut Context<Workspace>) {
        self.name
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
        self.bio
            .update(cx, |input, cx| input.set_value(bio.to_owned(), window, cx));
        self.accent.update(cx, |input, cx| input.set_value(accent.to_owned(), window, cx));
        self.original_accent = accent.to_owned();
        self.ready = true;
        self.original_name = name.to_owned();
        self.original_bio = bio.to_owned();
    }
}

enum EditResult {
    Global(Profile),
    Server(ServerProfile),
}

impl Workspace {
    fn remember_server_profile(&mut self, key: (String, String), cached: CachedServerProfile) {
        if self.server_profiles.len() >= 64 && !self.server_profiles.contains_key(&key) {
            if let Some(oldest) = self.server_profiles.iter().min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(key, _)| key.clone())
            {
                self.server_profiles.remove(&oldest);
            }
        }
        self.server_profiles.insert(key, cached);
    }
    pub(super) fn profile_server_context(&self, target: &ProfileTarget) -> Option<(String, String)> {
        target.server_context(self.server.as_ref(), &self.servers)
    }

    pub(super) fn server_author_name(&self, server: &str, user: &str) -> Option<&str> {
        let names = if self.server.as_ref().is_some_and(|active| active.id == server) {
            &self.authors
        } else {
            &self.server_cache.entries.get(server)?.authors
        };
        names.get(user).map(String::as_str)
    }

    pub(super) fn global_author_name<'a>(&'a self, user: &str, cx: &'a gpui::App) -> Option<&'a str> {
        self.display_user()
            .filter(|profile| profile.id == user)
            .map(|profile| profile.label())
            .or_else(|| self.profile_cards.get(user)
                .and_then(|card| card.read(cx).result.as_ref()?.as_ref().ok())
                .map(|profile| profile.global_name.as_deref().unwrap_or(&profile.username)))
    }

    pub(super) fn profile_card_for(
        &mut self,
        target: &ProfileTarget,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Entity<ProfileCard> {
        let user = &target.user;
        let fallback = self.global_author_name(user, cx)
            .or_else(|| self.home.known_user_name(user))
            .unwrap_or(user)
            .to_owned();
        let nickname = target.server_id.as_deref()
            .filter(|_| compact)
            .and_then(|server| self.server_author_name(server, user))
            .map(str::to_owned);
        if self.profile_cards.len() >= 64 && !self.profile_cards.contains_key(user) {
            self.profile_cards.clear();
        }
        let card = self.profile_cards.entry(user.clone())
            .or_insert_with(|| cx.new(|_| ProfileCard::new(fallback.clone())))
            .clone();
        card.update(cx, |card, cx| {
            card.prepare(fallback, nickname, compact.then(|| user.clone()), cx);
        });
        card
    }

    pub(super) fn profile_friend_button(&self, user: &str, card: &Entity<ProfileCard>, cx: &Context<Self>) -> Option<crate::ui::controls::Button> {
        use postline_core::RelationshipType;
        let username = card.read(cx).result.as_ref()?.as_ref().ok()?.username.clone();
        let user = user.to_owned();
        let (label, icon, passive) = match self.profile_relationship(&user) {
            Some(RelationshipType::Friend) => ("profiles.already_friends", crate::server_icons::CHECK, true),
            Some(RelationshipType::PendingSent) => ("profiles.friend_request_pending", crate::server_icons::CHECK, true),
            Some(RelationshipType::PendingReceived) => ("home.accept", crate::server_icons::CHECK, false),
            None => ("home.add_friend", crate::server_icons::ADD, false),
            Some(RelationshipType::Unknown) => return None,
        };
        Some(super::controls::icon_action("profile-friend", tr(label), icon)
            .disabled(passive || self.social_busy())
            .on_click(cx.listener(move |view, _, window, cx| {
                view.profile_friend_action(user.clone(), username.clone(), window, cx);
            })))
    }

    pub(super) fn profile_busy(&self) -> bool {
        self.profile_editor
            .as_ref()
            .is_some_and(|editor| editor.saving)
    }

    pub(super) fn open_profile_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ModalContent::Profile {
            own: true, scope, ..
        }) = self.modal.as_ref().map(|m| &m.content)
        else {
            return;
        };
        let server = scope.server.clone();
        let selected = scope.selected;
        if self.profile_editor.is_some() {
            return;
        }
        self.profile_editor = Some(ProfileEditor {
            server,
            selected,
            fields: [
                ProfileFields::new(window, cx),
                ProfileFields::new(window, cx),
            ],
            loading: false,
            saving: false,
            error: None,
            saved: false,
        });
        self.edit_profile(selected, false, window, cx);
    }

    fn edit_profile(
        &mut self,
        selected: bool,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Some(editor)) = (self.session.clone(), self.profile_editor.as_mut())
        else {
            return;
        };
        if editor.loading || editor.saving || (selected && editor.server.is_none()) {
            return;
        }
        editor.selected = selected;
        editor.error = None;
        editor.saved = false;
        let fields = &editor.fields[usize::from(selected)];
        if fields.ready != save {
            cx.notify();
            return;
        }
        let name = fields.name.read(cx).value().trim().to_owned();
        let bio = fields.bio.read(cx).value().trim().to_owned();
        // Global fields retain the limits of the existing profile API.
        let count = |value: &str| {
            if selected {
                value.chars().count()
            } else {
                value.encode_utf16().count()
            }
        };
        if save && (count(&name) > 64 || count(&bio) > 190 || (!selected && count(&name) == 1)) {
            editor.error = Some(tr("profiles.name_up_to_64_characters_bio_up_to_190_a_global_name_needs_two_characters_o").into());
            cx.notify();
            return;
        }
        let accent = fields.accent.read(cx).value().trim().to_ascii_lowercase();
        if save && !selected && !accent.is_empty() && profile_accent(&accent).is_none() {
            editor.error = Some(tr("profiles.invalid_accent").into());
            cx.notify();
            return;
        }
        let accent = (!accent.is_empty()).then_some(accent);
        editor.loading = !save;
        editor.saving = save;
        let server = editor.server.clone().filter(|_| selected);
        let user = session.user.id.clone();
        let sequence = self.modal_sequence;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            match (server, save) {
                (Some((id, _)), true) => api
                    .update_server_profile(&session, &id, &name, &bio)
                    .await
                    .map(EditResult::Server),
                (Some((id, _)), false) => api
                    .server_profile(&session, &id, &session.user.id)
                    .await
                    .map(EditResult::Server),
                (None, true) => api
                    .update_profile(&session, &name, &bio, accent.as_deref())
                    .await
                    .map(EditResult::Global),
                (None, false) => api
                    .profile(&session, &session.user.id)
                    .await
                    .map(EditResult::Global),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.modal_sequence != sequence {
                    return;
                }
                let Some(editor) = view.profile_editor.as_mut() else {
                    return;
                };
                editor.loading = false;
                editor.saving = false;
                editor.saved = save && result.is_ok();
                match result {
                    Ok(EditResult::Global(data)) => {
                        {
                            editor.fields[0].set(
                                data.global_name.as_deref().unwrap_or(""),
                                data.bio.as_deref().unwrap_or(""),
                                data.accent_color.as_deref().unwrap_or(""),
                                window,
                                cx,
                            );
                        }
                        if let Some(session) = view.session.as_mut() {
                            session.user.global_name = data.global_name.clone();
                            session.user.avatar_url = data.avatar_url.clone();
                        }
                        view.remember_profile(&user, data, cx);
                    }
                    Ok(EditResult::Server(data)) => {
                        if let Some(ModalContent::Profile { scope, card, .. }) =
                            view.modal.as_mut().map(|m| &mut m.content)
                        {
                            card.update(cx, |card, cx| {
                                card.name_override =
                                    data.nickname.clone().filter(|_| scope.selected);
                                cx.notify();
                            });
                            scope.member = Some(data.clone());
                        }
                        {
                            editor.fields[1].set(
                                data.nickname.as_deref().unwrap_or(""),
                                data.bio.as_deref().unwrap_or(""),
                                "",
                                window,
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        editor.error = Some(crate::locale::tf!("profiles.profile", error = error))
                    }
                }
                if save {
                    view.refresh_server_members(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn remember_profile(
        &mut self,
        user: &str,
        profile: Profile,
        cx: &mut Context<Self>,
    ) {
        let fallback = profile
            .global_name
            .as_deref()
            .unwrap_or(&profile.username)
            .to_owned();
        let card = if let Some(card) = self.profile_cards.get(user) {
            card.clone()
        } else {
            if self.profile_cards.len() >= 64 {
                self.profile_cards.clear();
            }
            let card = cx.new(|_| ProfileCard::new(fallback));
            self.profile_cards.insert(user.to_owned(), card.clone());
            card
        };
        let avatar = profile
            .avatar_url
            .as_ref()
            .map(|url| self.request_icon(url.clone()));
        let banner = profile
            .banner_url
            .as_ref()
            .map(|url| self.request_image(url.clone(), crate::server_icons::decode_banner));
        let generation = card.update(cx, |card, cx| {
            card.generation += 1;
            card.result = Some(Ok(profile));
            cx.notify();
            card.generation
        });
        let card = card.downgrade();
        cx.spawn(async move |_, cx| {
            let (avatar, banner) = super::modals::futures_images(avatar, banner).await;
            let _ = card.update(cx, |card, cx| {
                card.set_images(avatar, banner, generation, cx)
            });
        })
        .detach();
    }

    pub(super) fn profile_editor_body(&self, cx: &mut Context<Self>) -> Div {
        let Some(editor) = &self.profile_editor else {
            return div();
        };
        let colors = Theme::global(cx).colors;
        let fields = &editor.fields[usize::from(editor.selected)];
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(editor.loading, |body| body.child(tr("common.loading")))
            .when(fields.ready, |body| {
                body.child(
                    crate::ui::controls::Field::new(&fields.name)
                        .label(if editor.selected {
                            tr("profiles.server_nickname")
                        } else {
                            tr("profiles.display_name")
                        })
                        .disabled(editor.saving),
                )
                .child(
                    crate::ui::controls::Field::new(&fields.bio)
                        .multiline()
                        .label(tr("profiles.about_me"))
                        .disabled(editor.saving),
                )
                .when(!editor.selected, |body| {
                    let active = fields.accent.read(cx).value().trim().to_ascii_lowercase();
                    let preview = profile_accent(&active).unwrap_or(colors.accent);
                    body.child(crate::ui::controls::Field::new(&fields.accent)
                        .label(tr("profiles.accent_color"))
                        .disabled(editor.saving))
                        .child(div().flex().flex_wrap().items_center().gap_2()
                            .child(div().w(px(32.)).h(px(26.)).rounded_md().bg(preview)
                                .border_1().border_color(colors.border))
                            .children(["#ca7dab", "#8d7ce2", "#5794d2", "#50a88f", "#c68947"]
                                .into_iter().chain([""]).enumerate().map(|(index, color)| {
                                    let input = fields.accent.clone();
                                    let button = crate::ui::controls::Button::new(("profile-accent", index))
                                        .compact().ghost().disabled(editor.saving)
                                        .on_click(cx.listener(move |_, _, window, cx| {
                                            input.update(cx, |input, cx| input.set_value(color.to_owned(), window, cx));
                                            cx.notify();
                                        }));
                                    if let Some(swatch) = profile_accent(color) {
                                        button.tooltip(color).child(div().size(px(16.)).rounded_full().bg(swatch))
                                    } else {
                                        button.label(tr("profiles.default_accent"))
                                    }
                                })))
                })
            })
            .when(editor.saved, |body| {
                body.child(
                    div()
                        .text_sm()
                        .text_color(colors.success)
                        .child(tr("profiles.saved")),
                )
            })
            .children(editor.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
    }

    pub(super) fn profile_editor_dirty(&self, cx: &Context<Self>) -> bool {
        self.profile_editor.as_ref().is_some_and(|editor| editor.fields.iter().any(|f| f.ready &&
            (f.name.read(cx).value().trim() != f.original_name || f.bio.read(cx).value().trim() != f.original_bio
                || !f.accent.read(cx).value().trim().eq_ignore_ascii_case(&f.original_accent))))
    }

    pub(super) fn block_close_for_profile_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.profile_editor_dirty(cx) { return false; }
        if let Some(editor) = &mut self.profile_editor {
            editor.error = Some(tr("settings.unsaved_changes").into()); cx.notify();
        }
        true
    }

    pub(super) fn profile_editor_actions(&self, cx: &mut Context<Self>) -> Div {
        let Some(editor) = &self.profile_editor else { return div(); };
        let dirty = self.profile_editor_dirty(cx);
        let busy = editor.loading || editor.saving;
        super::modals::settings_action_dock(cx)
            .child(super::controls::labelled_action("reset-profile", tr("common.reset")).ghost()
                .disabled(busy || !dirty).on_click(cx.listener(|view, _, window, cx| {
                    if let Some(editor) = view.profile_editor.as_mut().filter(|e| !e.saving && !e.loading) {
                        for f in &mut editor.fields {
                            if f.ready {
                                let name = f.original_name.clone(); let bio = f.original_bio.clone();
                                let accent = f.original_accent.clone();
                                f.set(&name, &bio, &accent, window, cx);
                            }
                        }
                        editor.saved = false; editor.error = None; cx.notify();
                    }
                })))
            .child(super::controls::labelled_action("save-profile", tr("common.save")).primary()
                .disabled(busy || !dirty || !editor.fields[usize::from(editor.selected)].ready)
                .on_click(cx.listener(|view, _, window, cx| {
                    let selected = view.profile_editor.as_ref().is_some_and(|e| e.selected);
                    view.edit_profile(selected, true, window, cx);
                })))
            .child(super::controls::labelled_action("done-profile", tr("profiles.done")).ghost()
                .disabled(busy || dirty).on_click(cx.listener(|view, _, _, cx| {
                    view.profile_editor = None; cx.notify();
                })))
    }

    pub(super) fn record_profile_artwork(
        &mut self,
        target: ArtworkTarget,
        url: String,
        image: std::sync::Arc<gpui::RenderImage>,
        cx: &mut Context<Self>,
    ) {
        let avatar = matches!(target, ArtworkTarget::Avatar);
        let decoder = if avatar {
            crate::server_icons::decode_icon
        } else {
            crate::server_icons::decode_banner
        };
        if let Ok(mut cache) = self.image_cache.lock() {
            cache.seed(&url, decoder, image.clone(), None);
        }
        if !avatar {
            if let Some(id) = self.session.as_ref().map(|session| session.user.id.clone()) {
                self.remember_voice_banner(&id, image.clone(), cx);
            }
        }
        if let Some(session) = &mut self.session {
            if avatar {
                session.user.avatar_url = Some(url.clone());
                self.account_avatar = Some(image.clone());
            }
            if let Some(card) = self.profile_cards.get(&session.user.id) {
                card.update(cx, |card, cx| {
                    if let Some(Ok(profile)) = card.result.as_mut() {
                        if avatar {
                            profile.avatar_url = Some(url);
                        } else {
                            profile.banner_url = Some(url);
                        }
                    }
                    card.set_artwork(avatar, image, cx);
                });
            }
        }
        for index in 0..self.history.timeline.items().len() {
            self.refresh_message_row(index);
        }
        cx.notify();
    }

    pub(in crate::workspace) fn select_profile_scope(
        &mut self,
        selected: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ModalContent::Profile {
            card,
            user_id,
            scope,
            ..
        }) = self.modal.as_mut().map(|modal| &mut modal.content)
        else {
            return;
        };
        scope.selected = selected;
        let key = scope.server.as_ref().map(|(server, _)| (server.clone(), user_id.clone()));
        let fresh = selected && key.as_ref().and_then(|key| self.server_profiles.get(key))
            .is_some_and(|cached| cached.apply(scope));
        let name = scope
            .member
            .as_ref()
            .filter(|_| selected)
            .and_then(|member| member.nickname.clone());
        card.update(cx, |card, cx| {
            card.name_override = name;
            cx.notify();
        });
        cx.notify();
        if !selected || fresh || scope.loading {
            return;
        }
        let (Some((server, _)), Some(session)) = (scope.server.clone(), self.session.clone())
        else {
            return;
        };
        scope.loading = true;
        scope.error = None;
        let user = user_id.clone();
        let sequence = self.modal_sequence;
        let revision = self.account_revision;
        let epoch = self.server_profile_epoch;
        let key = (server.clone(), user.clone());
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let (member, roles) = tokio::try_join!(
                api.server_profile(&session, &server, &user),
                api.server_roles(&session, &server)
            )?;
            Ok::<_, anyhow::Error>((member, roles))
        });
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision { return; }
                let current = view.server_profile_epoch == epoch;
                if let (Ok((member, roles)), true) = (&result, current) {
                    view.remember_server_profile(key, CachedServerProfile::new(member.clone(), roles.clone()));
                }
                let Some(ModalContent::Profile { card, scope, .. }) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                    .map(|modal| &mut modal.content)
                else {
                    return;
                };
                scope.loading = false;
                if !current {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((member, roles)) => {
                        let name = member.nickname.clone().filter(|_| scope.selected);
                        card.update(cx, |card, cx| {
                            card.name_override = name;
                            cx.notify();
                        });
                        scope.member = Some(member);
                        scope.roles = roles;
                    }
                    Err(error) => {
                        scope.error = Some(crate::locale::tf!("profiles.profile", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn profile_details(
        &self,
        card: &Entity<ProfileCard>,
        scope: &ProfileScope,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = Theme::global(cx).colors;
        let data = card.read(cx);
        let profile = data.result.as_ref().and_then(|result| result.as_ref().ok());
        let body = div().flex().flex_col().gap_3();
        if !scope.selected {
            return body
                .child(section(
                    tr("profiles.about_me"),
                    profile.and_then(|profile| profile.bio.as_deref()),
                    cx,
                ))
                .children(
                    profile
                        .and_then(|profile| profile.created_at)
                        .and_then(|time| date_line(time, false, cx)),
                );
        }
        let body = body
            .children(scope.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }));
        let Some(member) = &scope.member else {
            return body;
        };
        body.child(section(
            tr("profiles.server_bio"),
            member
                .bio
                .as_deref()
                .or_else(|| profile.and_then(|profile| profile.bio.as_deref())),
            cx,
        ))
        .children(date_line(member.joined_at, true, cx))
        .child(self.profile_role_list(scope, member, cx))
    }

    fn profile_role_list(
        &self,
        scope: &ProfileScope,
        member: &ServerProfile,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = Theme::global(cx).colors;
        let (server, _) = scope.server.as_ref().expect("server profile context");
        let everyone = format!("r_{server}_member");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(tr("common.roles")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .children(
                        scope
                            .roles
                            .iter()
                            .filter(|role| role.id != everyone && has_role(member, role, server))
                            .map(|role| {
                                div()
                                    .max_w_full()
                                    .bg(colors.sidebar)
                                    .px_2()
                                    .py_1()
                                    .child(role_badge(role, cx))
                            }),
                    )
                    .when(self.can_assign_profile_roles(scope), |row| {
                        row.child(
                            super::controls::icon_action(
                                "manage-profile-roles",
                                tr("profiles.add_role"),
                                crate::server_icons::ADD,
                            )
                            .on_click(cx.listener(
                                |view, event: &gpui::ClickEvent, window, cx| {
                                    view.open_profile_popover(
                                        true,
                                        super::controls::menu_position(event),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
    }

    fn can_assign_profile_roles(&self, scope: &ProfileScope) -> bool {
        scope.selected
            && self
                .server
                .as_ref()
                .zip(scope.server.as_ref())
                .is_some_and(|(active, (server, _))| active.id == *server)
            && (self.can_manage_server() || self.server_access.manage_roles)
    }

    fn change_profile_role(&mut self, role: String, assigned: bool, cx: &mut Context<Self>) {
        let Some(ModalContent::Profile { user_id, scope, .. }) =
            self.modal.as_mut().map(|modal| &mut modal.content)
        else {
            return;
        };
        if scope.changing {
            return;
        }
        let (Some((server, _)), Some(session)) = (scope.server.clone(), self.session.clone())
        else {
            return;
        };
        let user = user_id.clone();
        scope.changing = true;
        scope.error = None;
        let api = self.api.clone();
        let sequence = self.modal_sequence;
        let id = server.clone();
        let task = self.runtime.spawn(async move {
            api.set_member_role(&session, &id, &user, &role, assigned)
                .await
        });
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update(cx, |view, cx| {
                if let Some(ModalContent::Profile { scope, .. }) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                    .map(|modal| &mut modal.content)
                {
                    scope.changing = false;
                    match result {
                        Ok(ref roles) => {
                            if let Some(member) = &mut scope.member {
                                member.role_ids = roles.clone();
                            }
                        }
                        Err(ref error) => {
                            scope.error = Some(crate::locale::tf!("profiles.role", error = error))
                        }
                    }
                }
                if result.is_ok()
                    && view
                        .server
                        .as_ref()
                        .is_some_and(|active| active.id == server)
                {
                    view.refresh_server_members(cx);
                    view.refresh_server_info(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn section(label: &'static str, body: Option<&str>, cx: &gpui::App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(Theme::global(cx).colors.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .child(body.unwrap_or(tr("profiles.no_bio_yet")).to_owned()),
        )
}

fn date_line(time: i64, server: bool, cx: &gpui::App) -> Option<Div> {
    let time = DateTime::from_timestamp_millis(time)?.with_timezone(&Local);
    let date = crate::locale::date(&time, crate::locale::DateStyle::Date);
    Some(
        div()
            .text_xs()
            .text_color(Theme::global(cx).colors.muted_foreground)
            .child(if server {
                crate::locale::tf!("profiles.joined_server_on", date = date)
            } else {
                crate::locale::tf!("profiles.on_postline_since", date = date)
            }),
    )
}

fn has_role(member: &ServerProfile, role: &Role, server: &str) -> bool {
    member.role_ids.contains(&role.id)
        || member.legacy_role.as_ref().is_some_and(|legacy| {
            matches!(legacy.as_str(), "admin" | "moderator")
                && role.id == format!("r_{}_{}", server, legacy)
        })
}

fn role_badge(role: &Role, cx: &gpui::App) -> Div {
    let colors = Theme::global(cx).colors;
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w(px(0.))
        .child(
            div().size(px(8.)).flex_shrink_0().rounded(Theme::global(cx).radius).bg(role
                .color
                .as_deref()
                .and_then(parse_role_color)
                .unwrap_or(colors.muted_foreground)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_sm()
                .truncate()
                .child(role.name.clone()),
        )
}

#[cfg(test)]
mod tests {
    use super::ProfileTarget;
    use postline_core::Server;

    fn server(id: &str, name: &str) -> Server {
        Server {
            id: id.to_owned(),
            name: name.to_owned(),
            owner_id: None,
            icon: None,
            banner_url: None,
        }
    }

    #[test]
    fn profile_uses_the_chat_server_when_the_main_view_is_elsewhere() {
        let active = server("current", "Current server");
        let servers = [server("voice", "Voice server")];
        let target = ProfileTarget::new("user".into(), Some("voice"));
        let expected = Some(("voice".into(), "Voice server".into()));
        assert_eq!(target.server_context(Some(&active), &servers), expected);
        assert_eq!(target.server_context(None, &servers), expected);
        let uncached = target.server_context(Some(&active), &[]).unwrap();
        assert_eq!(uncached.0, "voice");
    }

    #[test]
    fn global_and_server_popovers_for_the_same_user_are_distinct() {
        let active = server("current", "Current server");
        let global = ProfileTarget::new("user".into(), None);
        let current = ProfileTarget::new("user".into(), Some("current"));
        let voice = ProfileTarget::new("user".into(), Some("voice"));
        assert_eq!(global.server_context(Some(&active), &[]), None);
        assert!(global != current && current != voice && voice != global);
    }
}
