use crate::locale::tr;
use crate::ui::controls::Button;
use crate::ui::menu::{Item as PopupMenuItem, Menu as PopupMenu};
mod onboarding;
mod official_invite;
mod invitations;
mod role_editor;
mod rules;
mod lifecycle;
pub(super) use lifecycle::ServerRemoval;

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gpui::prelude::*;
use gpui::{
    canvas, div, img, linear_color_stop, linear_gradient, point, px, rgba, Animation, AnimationExt,
    AnyElement, AppContext, ClipboardItem, Context, Entity, IntoElement, ObjectFit, Pixels, Point,
    RenderImage, SharedString, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{InputEvent, InputState},
    Disableable, Selectable, Theme,
};
use postline_core::{Member, OnboardingSettings, OfficialInvite, Role, Server, ServerPatch};
use rules::RulesEditor;

use super::{artwork::{ArtworkTarget, SERVER_BANNER_ASPECT_RATIO}, menus::MenuKind, modals::ModalContent, Workspace};
use crate::{
    appearance::AppearancePreferences,
    server_icons::{action_icon, decode_banner, initial, COPY},
};

pub(super) const SERVER_SETTINGS_WIDTH: f32 = 1010.;

fn loading_cards(cx: &gpui::App) -> impl IntoElement {
    let colors = Theme::global(cx).colors;
    div().w_full().flex().flex_col().gap_3()
        .child(div().text_sm().text_color(colors.muted_foreground).child(tr("common.loading")))
        .children([0.45, 0.72, 0.58].map(|width| {
            div().w_full().rounded(Theme::global(cx).radius).border_1()
                .border_color(colors.border).p_3()
                .child(div().h(px(12.)).w(gpui::relative(width))
                    .rounded(Theme::global(cx).radius).bg(colors.muted))
        }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Overview,
    Roles,
    Onboarding,
    Rules,
    Invitations,
}

impl SettingsPage {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Overview => "servers.server_profile",
            Self::Roles => "common.roles",
            Self::Onboarding => "onboarding.title",
            Self::Rules => "rules.title",
            Self::Invitations => "servers.invitations",
        })
    }
}

pub(super) struct ServerSettings {
    original: Server,
    name: Entity<InputState>,
    icon: Option<String>,
    banner: Option<String>,
    pending: bool,
    error: Option<String>,
    unsaved_prompt: bool,
    page: SettingsPage,
    invitation: invitations::InvitationForm,
    rules_editor: RulesEditor,
    onboarding_loading: bool,
    onboarding_error: Option<String>,
    onboarding_original: Option<OnboardingSettings>,
    onboarding_edit: Option<OnboardingSettings>,
    onboarding_channel_picker: bool,
    official_loaded: bool,
    official_loading: bool,
    official_busy: bool,
    official_invite: Option<OfficialInvite>,
    official_slug: Entity<InputState>,
    official_channel_id: Option<String>,
    official_channel_picker: bool,
    official_error: Option<String>,
    official_confirm_delete: bool,
    roles: Vec<Role>,
    roles_loaded: bool,
    roles_loading: bool,
    roles_error: Option<String>,
    new_role: Entity<InputState>,
    role_search: Entity<InputState>,
    role_members: Vec<Member>,
    role_members_loaded: bool,
    role_members_loading: bool,
    role_members_error: Option<String>,
    role_editor: Option<role_editor::RoleEditor>,
    preview_icon: Option<Arc<RenderImage>>,
    preview_banner: Option<Arc<RenderImage>>,
}

impl ServerSettings {
    /// Prevents the settings modal from closing when the rules draft has
    /// unsaved edits. Expose the operation, not private fields, to modals.rs.
    pub(super) fn block_close_for_unsaved_changes(&mut self, cx: &Context<Workspace>) -> bool {
        if !self.has_unsaved_overview(cx) && !self.has_unsaved_role(cx)
            && !self.has_unsaved_onboarding() && !self.has_unsaved_official_invite(cx)
            && !self.has_unsaved_rules(cx) { return false; }
        self.unsaved_prompt = true;
        true
    }

    fn has_unsaved_overview(&self, cx: &Context<Workspace>) -> bool {
        self.name.read(cx).value().trim() != self.original.name
            || self.icon != self.original.icon || self.banner != self.original.banner_url
    }

    pub(super) fn set_uploaded_artwork(
        &mut self,
        target: ArtworkTarget,
        url: String,
        preview: Arc<RenderImage>,
    ) {
        let (input, image) = if matches!(target, ArtworkTarget::ServerIcon) {
            (&mut self.icon, &mut self.preview_icon)
        } else {
            (&mut self.banner, &mut self.preview_banner)
        };
        *input = Some(url);
        *image = Some(preview);
    }

    pub(super) fn target_name(&self) -> &str {
        &self.original.name
    }

    pub(super) fn normalize_roles(&mut self) {
        let base_id = format!("r_{}_member", self.original.id);
        // @everyone is always displayed last, even when old data contains
        // arbitrary/duplicate positions.
        self.roles.sort_by(|a, b| {
            (a.id == base_id)
                .cmp(&(b.id == base_id))
                .then_with(|| b.position.cmp(&a.position))
        });
    }
}

impl Workspace {
    fn owns_selected_server(&self) -> bool {
        self.server
            .as_ref()
            .zip(self.session.as_ref())
            .is_some_and(|(server, session)| {
                server.owner_id.as_deref() == Some(session.user.id.as_str())
            })
    }

    pub(super) fn can_manage_server(&self) -> bool {
        self.owns_selected_server() || self.server_access.manage_server
    }

    pub(super) fn can_manage_onboarding(&self) -> bool {
        self.can_manage_server() || self.server_access.manage_onboarding
    }

    pub(super) fn can_manage_rules(&self) -> bool {
        self.can_manage_server() || self.server_access.manage_rules
    }

    pub(super) fn can_invite(&self) -> bool {
        self.can_manage_server()
            || self.server_access.create_invites
            || self.server_access.manage_invites
    }

    pub(super) fn refresh_server_info(&self, cx: &mut Context<Self>) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let id = server.id.clone();
        let revision = self.server_revision;
        let generation = self.server_config_generation;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            tokio::join!(
                api.server_info(&session, &id),
                api.server_access(&session, &id)
            )
        });
        cx.spawn(async move |view, cx| {
            let Ok((server, access)) = request.await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if view.server_revision != revision {
                    return;
                }
                if let Ok(access) = access {
                    view.server_access = access;
                }
                if view.server_config_generation == generation {
                    if let Ok(server) = server {
                        view.apply_server_info(server, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_server_info(&mut self, server: Server, cx: &mut Context<Self>) {
        let Some(current) = self
            .server
            .as_ref()
            .filter(|current| current.id == server.id)
        else {
            return;
        };
        let icon_changed = current.icon != server.icon;
        let banner_changed = current.banner_url != server.banner_url;
        if let Some(entry) = self.servers.iter_mut().find(|entry| entry.id == server.id) {
            *entry = server.clone();
        }
        self.server = Some(server.clone());
        if icon_changed {
            self.server_icons.remove(&server.id);
            self.load_server_icon(&server, cx);
        }
        if banner_changed {
            self.load_server_banner(cx);
        }
    }

    pub(super) fn load_server_banner(&mut self, cx: &mut Context<Self>) {
        self.server_banner = None;
        let Some(source) = self
            .server
            .as_ref()
            .and_then(|server| server.banner_url.clone())
            .filter(|source| !source.trim().is_empty())
        else {
            return;
        };
        let revision = self.server_revision;
        let request = self.request_image(source.clone(), decode_banner);
        cx.spawn(async move |view, cx| {
            if let Ok(Some(image)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if view.server_revision == revision
                        && view
                            .server
                            .as_ref()
                            .and_then(|server| server.banner_url.as_ref())
                            == Some(&source)
                    {
                        view.server_banner = Some(image);
                        view.schedule_startup_checkpoint(cx);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn server_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = self.server.as_ref()?;
        let colors = Theme::global(cx).colors;
        let bash = crate::appearance::themes::bash::active(cx);
        let banner = self.server_banner.clone();
        let has_banner = server.banner_url.is_some() || banner.is_some();
        let over_art = banner.is_some();
        let foreground = if over_art {
            rgba(0xfffaf4ff).into()
        } else {
            colors.foreground
        };
        let anchor = Rc::new(Cell::new(None));
        let track_anchor = anchor.clone();
        let show_menu = self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.is_server_for(&server.id) && !menu.closing());
        let icon = self.server_icons.get(&server.id).map_or_else(
            || {
                div()
                    .size(px(22.0))
                    .rounded(super::people::portrait_radius(px(22.), cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .bg(if over_art {
                        rgba(0x110c15a0).into()
                    } else {
                        colors.accent
                    })
                    .child(initial(&server.name))
                    .into_any_element()
            },
            |image| {
                img(image.clone())
                    .size(px(22.0))
                    .rounded(super::people::portrait_radius(px(22.), cx))
                    .object_fit(ObjectFit::Cover)
                    .id("server-header-icon-image")
                    .into_any_element()
            },
        );
        let banner_key = SharedString::from(format!(
            "server-art-{}-{}",
            self.server_revision,
            server.banner_url.as_deref().unwrap_or("")
        ));
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let banner_radius = crate::appearance::themes::FrameTarget::Navigation.current(cx);
        Some(
            div()
                .id("server-header")
                .relative()
                .w_full()
                .flex_shrink_0()
                .when(has_banner, |mut header| {
                    header.style().aspect_ratio = Some(SERVER_BANNER_ASPECT_RATIO);
                    header
                })
                .when(!has_banner, |header| header.h(px(if bash { 100. } else { 42. })))
                .when(bash && !has_banner, |header| header.child(
                    div().absolute().top(px(42.)).left_0().right_0()
                        .child(crate::appearance::themes::bash::banner(colors.primary, 1.))
                ))
                .rounded_tl(banner_radius)
                .rounded_tr(banner_radius)
                .overflow_hidden()
                .border_b_1()
                .border_color(colors.border)
                .when_some(banner, |header, image| {
                    let art = img(image).absolute().inset_0().size_full().rounded_tl(banner_radius).rounded_tr(banner_radius).object_fit(ObjectFit::Cover)
                        .id("server-header-banner-image");
                    header
                        .child(if animated {
                            art.with_animation(
                                banner_key,
                                Animation::new(Duration::from_millis(200)),
                                |art, progress| art.opacity(progress),
                            )
                            .into_any_element()
                        } else {
                            art.into_any_element()
                        })
                        .child(div().absolute().inset_0().rounded_tl(banner_radius).rounded_tr(banner_radius).bg(linear_gradient(
                            180.0,
                            linear_color_stop(rgba(0x100b13bb), 0.30),
                            linear_color_stop(rgba(0x100b1300), 0.88),
                        )))
                })
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(41.0))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    track_anchor
                                        .set(Some(point(bounds.left() + px(7.0), bounds.bottom())));
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            Button::new("server-header-menu")
                                .ghost()
                                .w_full()
                                .h_full()
                                .px_2()
                                .justify_start()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w(px(0.0))
                                        .text_color(foreground)
                                        .when(!bash, |row| row.child(div().flex_shrink_0().child(icon)))
                                        .when(bash, |row| row.child(div().text_color(colors.primary).child("~/")))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .child(server.name.clone()),
                                        )
                                        .child(
                                            div().flex_shrink_0().text_xs().child(if bash { if show_menu { "[-]" } else { "[+]" } } else if show_menu {
                                                "▴"
                                            } else {
                                                "▾"
                                            }),
                                        ),
                                )
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.open_server_menu(
                                        anchor.get().unwrap_or_else(|| window.mouse_position()),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn open_server_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.server.as_ref().map(|server| server.id.clone()) {
            self.open_server_context_menu(id, position, window, cx);
        }
    }

    pub(super) fn open_server_context_menu(&mut self, id: String, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() { return; }
        if self.context_menu.as_ref().is_some_and(|menu| menu.is_server_for(&id)) {
            self.close_context_menu(window, cx);
            return;
        }
        let Some(session) = self.session.as_ref() else { return; };
        let Some(server) = self.servers.iter().find(|server| server.id == id)
            .or_else(|| self.server.as_ref().filter(|server| server.id == id)).cloned() else { return; };
        let own = server.owner_id.as_deref() == Some(session.user.id.as_str());
        let selected = self.server.as_ref().is_some_and(|server| server.id == id);
        // Only use delegated permissions for the active, authoritative projection.
        let can_invite = own || (selected && self.can_invite());
        let can_manage = own || (selected && (self.can_manage_server() || self.server_access.manage_roles
            || self.can_manage_onboarding() || self.can_manage_rules() || self.can_invite()));
        let can_channels = own || (selected && self.can_manage_channels());
        let visibility = (session.user.id.clone(), id.clone());
        let muted = self.notifications.preferences.servers.get(&id)
            .is_some_and(|rule| rule.muted(super::notifications::now_ms()));
        let target = super::notifications::Target { scope: "servers", id: id.clone(), label: server.name.clone() };
        let account = self.account_revision;
        let revision = self.server_revision;
        let weak = cx.weak_entity();
        let item = |name, icon, run: fn(&mut Workspace, Server, &mut Window, &mut Context<Workspace>)| {
            let weak = weak.clone(); let server = server.clone();
            PopupMenuItem::new(name).symbol(icon).on_click(move |_, window, cx| {
                let weak = weak.clone(); let id = server.id.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.account_revision != account || view.server_revision != revision || view.modal.is_some() { return; }
                        let Some(server) = view.servers.iter().find(|server| server.id == id)
                            .or_else(|| view.server.as_ref().filter(|server| server.id == id)).cloned() else { return; };
                        view.dismiss_context_menu_now(window, cx);
                        run(view, server, window, cx);
                    });
                });
            })
        };
        let mute_disabled = !self.notifications.loaded || self.notifications.pending;
        let mute_menu = (!muted).then(|| PopupMenu::build(window, cx, |menu, _, _| {
            [ ("notifications.15_min", 900_000_i64), ("notifications.1_hour", 3_600_000),
              ("notifications.8_hours", 28_800_000), ("notifications.until_enabled", -1) ]
                .into_iter().fold(menu, |menu, (key, duration)| {
                    let weak = weak.clone(); let target = target.clone();
                    menu.item(PopupMenuItem::new(tr(key)).symbol(crate::server_icons::CLOCK).disabled(mute_disabled).on_click(move |_, window, cx| {
                        let weak = weak.clone(); let target = target.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                if view.account_revision != account || view.server_revision != revision || view.modal.is_some()
                                    || !view.servers.iter().any(|server| server.id == target.id) { return; }
                                view.dismiss_context_menu_now(window, cx);
                                let until = if duration < 0 { -1 } else { super::notifications::now_ms() + duration };
                                view.save_notifications(Some(target), serde_json::json!({"mutedUntil": until}), cx);
                            });
                        });
                    }))
                })
        }));
        let popup = PopupMenu::build(window, cx, |menu, _, _| {
            menu.min_w(px(296.))
                .item(item(tr("inbox.mark_as_read"), crate::server_icons::CHECK, |view, server, _, cx| view.mark_server_read(server.id, cx))
                    .disabled(self.marking_servers.contains(&id)))
                .separator()
                .when(can_invite, |menu| menu.item(item(tr("servers.copy_invite"), crate::server_icons::LINK, |view, server, window, cx| {
                    view.select_server(server, window, cx);
                    if view.can_invite() { view.invite(cx); }
                }).disabled(self.invite_pending)).separator())
                .when_some(mute_menu, |menu, child| menu.item(PopupMenuItem::submenu(tr("servers.mute_server"), child).symbol(crate::server_icons::MUTE).disabled(mute_disabled)))
                .when(muted, |menu| menu.item(item(tr("servers.unmute_server"), crate::server_icons::BELL, |view, server, _, cx| {
                    view.save_notifications(Some(super::notifications::Target {scope: "servers", id: server.id, label: server.name}),
                        serde_json::json!({"mutedUntil": 0}), cx);
                }).disabled(mute_disabled)))
                .item(item(tr("common.notifications"), crate::server_icons::BELL, |view, server, window, cx| {
                    view.open_notification_settings(Some(super::notifications::Target {scope: "servers", id: server.id, label: server.name}), window, cx);
                }))
                .item(item(tr("channels.hide_muted_channels"), crate::server_icons::EYE, |view, server, _, cx| {
                    let Some(session) = view.session.as_ref() else { return; };
                    let key = (session.user.id.clone(), server.id);
                    if !view.hide_muted_channels.remove(&key) { view.hide_muted_channels.insert(key); }
                    if !view.notifications.loaded { view.load_notifications(cx); }
                    cx.notify();
                }).checked(self.hide_muted_channels.contains(&visibility)))
                .separator()
                .when(can_manage, |menu| menu.item(item(tr("common.server_settings"), crate::server_icons::SETTINGS, |view, server, window, cx| {
                    view.select_server(server, window, cx);
                    view.show_server_settings(window, cx);
                })))
                .item(item(tr("servers.edit_server_profile"), crate::server_icons::EDIT, |view, server, window, cx| {
                    let Some(user) = view.session.as_ref().map(|session| session.user.id.clone()) else { return; };
                    view.show_profile(super::profiles::ProfileTarget::new(user, Some(&server.id)), window, cx);
                    view.open_profile_editor(window, cx);
                }))
                .when(can_channels, |menu| menu.separator()
                    .item(item(tr("common.create_channel"), crate::server_icons::ADD, |view, server, window, cx| {
                        view.select_server(server, window, cx);
                        if view.can_manage_channels() { view.create_channel_from_menu(window, cx); }
                    }))
                    .item(item(tr("common.create_category"), crate::server_icons::FOLDER, |view, server, window, cx| {
                        view.select_server(server, window, cx);
                        if view.can_manage_channels() { view.create_category_from_menu(window, cx); }
                    })))
                .when(server.id != "postline", |menu| menu.separator()
                    .item(item(tr(if own { "servers.delete_server" } else { "servers.leave_server" }),
                        if own { crate::server_icons::TRASH } else { crate::server_icons::BACK },
                        |view, server, window, cx| view.confirm_server_removal(server, window, cx)).danger(true)))
                .separator()
                .item(PopupMenuItem::new(tr("servers.copy_server_id")).icon(action_icon(COPY))
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(target.id.clone()))))
        });
        self.show_context_menu(MenuKind::Server(id), popup, position, window, cx);
    }

    fn show_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(original) = self
            .server
            .clone()
            .filter(|_| self.can_manage_server() || self.server_access.manage_roles || self.can_manage_onboarding() || self.can_manage_rules() || self.can_invite())
        else {
            return;
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(original.name.clone()));
        let icon = original.icon.clone();
        let banner = original.banner_url.clone();
        let page = if self.can_manage_server() { SettingsPage::Overview }
            else if self.server_access.manage_roles { SettingsPage::Roles }
            else if self.can_manage_onboarding() { SettingsPage::Onboarding }
            else if self.can_manage_rules() { SettingsPage::Rules }
            else { SettingsPage::Invitations };
        cx.subscribe(&name, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let preview_icon = self.server_icons.get(&original.id).cloned();
        let preview_banner = self.server_banner.clone();
        let new_role = cx.new(|cx| InputState::new(window, cx).placeholder(tr("common.role_name")));
        let role_search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("servers.search_roles")));
        let official_slug = cx.new(|cx| InputState::new(window, cx)
            .placeholder(tr("invitations.slug_placeholder")));
        cx.subscribe(&official_slug, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) { cx.notify(); }
        }).detach();
        cx.subscribe(&role_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.open_modal(
            ModalContent::ServerSettings(ServerSettings {
                original,
                name,
                icon,
                banner,
                pending: false,
                error: None,
                unsaved_prompt: false,
                page,
                invitation: Default::default(),
                rules_editor: RulesEditor::default(),
                onboarding_loading: false,
                onboarding_error: None,
                onboarding_original: None,
                onboarding_edit: None,
                onboarding_channel_picker: false,
                official_loaded: false,
                official_loading: false,
                official_busy: false,
                official_invite: None,
                official_slug,
                official_channel_id: None,
                official_channel_picker: false,
                official_error: None,
                official_confirm_delete: false,
                roles: Vec::new(),
                roles_loaded: false,
                roles_loading: false,
                roles_error: None,
                new_role,
                role_search,
                role_members: Vec::new(),
                role_members_loaded: false,
                role_members_loading: false,
                role_members_error: None,
                role_editor: None,
                preview_icon,
                preview_banner,
            }),
            window,
            cx,
        );
        let sequence = self.modal_sequence;
        let view = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| {
                if !view.modal.as_ref().is_some_and(|modal| {
                    modal.sequence == sequence && matches!(modal.content, ModalContent::ServerSettings(_))
                }) { return; }
                view.load_server_settings_page(page, window, cx);
            });
        });
    }

    fn load_server_settings_page(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            SettingsPage::Roles => {
                if matches!(self.modal.as_ref().map(|m| &m.content), Some(ModalContent::ServerSettings(s)) if !s.roles_loaded) {
                    self.load_settings_roles(false, window, cx);
                }
                self.load_settings_role_members(window, cx);
            }
            SettingsPage::Invitations => {
                self.load_official_invite(window, cx);
                self.refresh_invites(window, cx);
            }
            SettingsPage::Onboarding => {
                if matches!(self.modal.as_ref().map(|m| &m.content), Some(ModalContent::ServerSettings(s)) if s.onboarding_original.is_none()) {
                    self.load_onboarding_settings(window, cx);
                }
            }
            SettingsPage::Rules => {
                if matches!(self.modal.as_ref().map(|m| &m.content), Some(ModalContent::ServerSettings(s)) if !s.rules_editor.loaded) {
                    self.load_rules_editor(window, cx);
                }
            }
            SettingsPage::Overview => {}
        }
    }

    pub(super) fn load_settings_roles(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.can_manage_server() || self.server_access.manage_roles) {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending || settings.roles_loading || (create && !settings.roles_loaded) {
            return;
        }
        let name = settings.new_role.read(cx).value().trim().to_owned();
        if create && name.is_empty() {
            return;
        }
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        let api = self.api.clone();
        if create {
            settings.pending = true;
            settings.error = None;
        } else {
            settings.roles_loading = true;
            settings.roles_error = None;
        }
        let task = self.runtime.spawn(async move {
            let created = if create {
                Some(api.create_role(&session, &id, &name).await?.id)
            } else {
                None
            };
            let roles = api.server_roles(&session, &id).await?;
            Ok::<_, anyhow::Error>((roles, created))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                if create { settings.pending = false; } else { settings.roles_loading = false; }
                match result {
                    Ok((roles, Some(created))) => {
                        settings.roles = roles;
                        settings.normalize_roles();
                        settings
                            .new_role
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        view.open_role(Some(created), window, cx);
                    }
                    Ok((roles, None)) => {
                        settings.roles = roles;
                        settings.normalize_roles();
                        settings.roles_loaded = true;
                    }
                    Err(error) if create => settings.error = Some(error.to_string()),
                    Err(error) => settings.roles_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_settings_role_members(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.can_manage_server() || self.server_access.manage_roles) { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.role_members_loading || settings.role_members_loaded { return; }
        settings.role_members_loading = true;
        settings.role_members_error = None;
        let server_id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.server_members(&session, &server_id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|modal| modal.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.role_members_loading = false;
                match result {
                    Ok(Ok(members)) => {
                        settings.role_members = members;
                        settings.role_members_loaded = true;
                    }
                    Ok(Err(error)) => settings.role_members_error = Some(error.to_string()),
                    Err(error) => settings.role_members_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn server_settings_pending(&self) -> bool {
        matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.pending || settings.invitation.mutating() || settings.official_busy || settings.rules_editor.busy)
    }

    pub(super) fn submit_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modal.as_ref().map(|m| &m.content), Some(ModalContent::ServerSettings(s)) if s.page == SettingsPage::Invitations) {
            self.save_official_invite(window, cx);
            return;
        }
        if matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.page == SettingsPage::Rules)
        {
            self.save_rules_editor(window, cx);
            return;
        }
        if matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.page == SettingsPage::Onboarding)
        {
            self.save_onboarding_settings(window, cx);
            return;
        }
        if matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerSettings(settings)) if settings.page == SettingsPage::Roles)
        {
            if matches!(self.modal.as_ref().map(|modal| &modal.content),
                Some(ModalContent::ServerSettings(settings)) if settings.role_editor.is_some())
            {
                self.save_role(window, cx);
            } else {
                self.load_settings_roles(true, window, cx);
            }
            return;
        }
        if !self.can_manage_server() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending
            || self.server.as_ref().map(|server| &server.id) != Some(&settings.original.id)
        {
            return;
        }
        let name = settings.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            settings.error = Some(tr("servers.enter_a_server_name").into());
            cx.notify();
            return;
        }
        let patch = ServerPatch {
            name: (name != settings.original.name).then_some(name),
            icon: (settings.icon != settings.original.icon).then(|| settings.icon.clone()),
            banner_url: (settings.banner != settings.original.banner_url)
                .then(|| settings.banner.clone()),
        };
        if patch.name.is_none() && patch.icon.is_none() && patch.banner_url.is_none() {
            return;
        }
        settings.pending = true;
        settings.error = None;
        let id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.update_server(&session, &id, &patch).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = match request.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision {
                    return;
                }
                let Some(modal) = view
                    .modal
                    .as_mut()
                    .filter(|modal| modal.sequence == sequence)
                else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                settings.pending = false;
                match result {
                    Ok(server) => {
                        settings.original = server.clone();
                        settings.name.update(cx, |input, cx| input.set_value(server.name.clone(), window, cx));
                        settings.icon = server.icon.clone();
                        settings.banner = server.banner_url.clone();
                        view.server_config_generation += 1;
                        view.apply_server_info(server, cx);
                    }
                    Err(error) => {
                        settings.error =
                            Some(crate::locale::tf!("servers.could_not_save", error = error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn server_settings_body(
        &self,
        settings: &ServerSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let pending = settings.pending;
        let overview = || div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_4()
            .child(super::modals::settings_page_intro(
                tr("servers.server_profile"),
                None,
                cx,
            ))
            .child(
                super::modals::settings_card(
                    tr("servers.general_information"),
                    None,
                    cx,
                )
                .child(
                    crate::ui::controls::Field::new(&settings.name)
                        .label(tr("common.server_name"))
                        .disabled(pending),
                ),
            )
            .child(
                super::modals::settings_card(
                    tr("common.appearance"),
                    None,
                    cx,
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .gap_5()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(tr("servers.icon")),
                                )
                                .child(
                                    div()
                                        .size(px(84.))
                                        .rounded(super::people::portrait_radius(px(84.), cx))
                                        .overflow_hidden()
                                        .bg(colors.background)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(settings.preview_icon.clone().map_or_else(
                                            || {
                                                div()
                                                    .text_lg()
                                                    .child(initial(&settings.name.read(cx).value()))
                                                    .into_any_element()
                                            },
                                            |image| {
                                                img(image)
                                                    .size_full()
                                                    .rounded(super::people::portrait_radius(px(84.), cx))
                                                    .object_fit(ObjectFit::Cover)
                                                    .id("server-settings-icon-image")
                                                    .into_any_element()
                                            },
                                        )),
                                )
                                .child(super::controls::labelled_action("choose-server-icon", tr("servers.change_icon"))
                                    .disabled(pending || self.artwork_loading)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.choose_artwork(ArtworkTarget::ServerIcon, window, cx)
                                    })))
                                .when(settings.icon.is_some(), |column| column.child(
                                    Button::new("remove-server-icon").ghost().label(tr("servers.remove_icon"))
                                        .disabled(pending || self.artwork_loading)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                                s.icon = None;
                                                s.preview_icon = None;
                                                cx.notify();
                                            }
                                        })),
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(tr("servers.banner")),
                                )
                                .child(self.server_art_preview(settings, cx))
                                .child(super::controls::labelled_action("choose-server-banner", tr("common.change_banner"))
                                    .disabled(pending || self.artwork_loading)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.choose_artwork(ArtworkTarget::ServerBanner, window, cx)
                                    })))
                                .when(settings.banner.is_some(), |column| column.child(
                                    Button::new("remove-server-banner").ghost().label(tr("servers.remove_banner"))
                                        .disabled(pending || self.artwork_loading)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                                s.banner = None;
                                                s.preview_banner = None;
                                                cx.notify();
                                            }
                                        })),
                                )),
                        ),
                )
                .when(self.artwork_loading, |card| {
                    card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("artwork.opening_image")))
                }),
            );
        let tabs = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colors.muted_foreground)
                    .child(tr("settings.server_nav_heading")),
            )
            .children(
                [
                    (SettingsPage::Overview, crate::server_icons::IMAGE, self.can_manage_server()),
                    (SettingsPage::Roles, crate::server_icons::PEOPLE, self.can_manage_server() || self.server_access.manage_roles),
                    (SettingsPage::Onboarding, crate::server_icons::JOIN, self.can_manage_onboarding()),
                    (SettingsPage::Rules, crate::server_icons::SHIELD, self.can_manage_rules()),
                    (SettingsPage::Invitations, COPY, self.can_invite()),
                ]
                .into_iter()
                .filter(|(_, _, visible)| *visible)
                .map(|(page, icon, _)| {
                    super::modals::settings_icon_nav_button(page.label(), icon)
                    .selected(settings.page == page)
                    .disabled(self.server_settings_pending() || self.artwork_loading)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(modal) = &mut view.modal {
                            let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                            if settings.page == page {
                                modal.settings_nav_open = false;
                                cx.notify();
                                return;
                            }
                            if settings.block_close_for_unsaved_changes(cx) {
                                modal.settings_nav_open = false;
                                cx.notify();
                                return;
                            }
                            modal.settings_nav_open = false;
                            settings.unsaved_prompt = false;
                            settings.page = page;
                            settings.onboarding_channel_picker = false;
                            settings.official_channel_picker = false;
                            settings.invitation.confirm = None;
                            settings.official_confirm_delete = false;
                            settings.error = None;
                        }
                        view.load_server_settings_page(page, window, cx);
                        cx.notify();
                    }))
                }),
            );
        let width = super::modals::modal_inner_width(window, SERVER_SETTINGS_WIDTH);
        let current_label = settings.page.label();
        let (tabs, picker) = self.settings_navigation(tabs.into_any_element(), current_label, width, window, cx);
        if let Some(picker) = picker {
            return super::modals::entity_settings_with_footer(Some(tabs), picker, None, width, window, cx).into_any_element();
        }
        let body = div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_4()
            .children(settings.error.as_ref().map(|error| {
                div().text_sm().text_color(colors.danger).child(error.clone())
            }))
            .child(if settings.page == SettingsPage::Roles {
                self.role_settings_body(settings, super::modals::settings_content_width(
                    width, f32::from(window.rem_size())),
                    f32::from(window.rem_size()), cx)
            } else if settings.page == SettingsPage::Onboarding {
                self.onboarding_settings_body(settings, cx)
            } else if settings.page == SettingsPage::Rules {
                self.rules_editor_body(settings, cx)
            } else if settings.page == SettingsPage::Invitations {
                self.invitations_page(settings, cx)
            } else {
                overview().into_any_element()
            });
        let footer = self.server_settings_actions(settings, cx);
        super::modals::entity_settings_with_footer(Some(tabs), body, footer, width, window, cx).into_any_element()
    }

    fn reset_server_settings_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ModalContent::ServerSettings(settings)) = self.modal.as_mut().map(|m| &mut m.content) else { return; };
        if settings.pending || settings.official_busy || settings.rules_editor.busy { return; }
        settings.unsaved_prompt = false;
        if settings.page == SettingsPage::Roles { self.reset_role(window, cx); return; }
        if settings.page == SettingsPage::Rules { self.discard_rules_changes(window, cx); return; }
        if settings.page == SettingsPage::Onboarding {
            settings.onboarding_edit = settings.onboarding_original.clone();
        } else if settings.page == SettingsPage::Invitations {
            let slug = settings.official_invite.as_ref().map(|i| i.slug.clone()).unwrap_or_default();
            settings.official_channel_id = settings.official_invite.as_ref().and_then(|i| i.channel_id.clone());
            settings.official_slug.update(cx, |input, cx| input.set_value(slug, window, cx));
            settings.official_error = None;
            settings.official_confirm_delete = false;
        } else {
            settings.name.update(cx, |input, cx| input.set_value(settings.original.name.clone(), window, cx));
            settings.icon = settings.original.icon.clone();
            settings.banner = settings.original.banner_url.clone();
            settings.preview_icon = self.server_icons.get(&settings.original.id).cloned();
            settings.preview_banner = self.server_banner.clone();
        }
        settings.error = None;
        cx.notify();
    }

    fn server_settings_actions(&self, settings: &ServerSettings, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let invite_dirty = settings.page == SettingsPage::Invitations && settings.has_unsaved_official_invite(cx);
        let dirty = if settings.page == SettingsPage::Roles { settings.has_unsaved_role(cx) }
            else if settings.page == SettingsPage::Rules { settings.has_unsaved_rules(cx) }
            else if settings.page == SettingsPage::Onboarding { settings.has_unsaved_onboarding() }
            else { settings.page == SettingsPage::Overview && settings.has_unsaved_overview(cx) };
        let busy = settings.pending || settings.official_busy || settings.rules_editor.busy;
        if !dirty && !invite_dirty && !busy { return None; }
        Some(super::modals::settings_action_dock(cx)
            .when(settings.unsaved_prompt && (dirty || invite_dirty), |dock| {
                dock.child(div().flex_1().min_w(px(160.)).text_sm().child(tr("settings.unsaved_changes")))
                    .child(Button::new("settings-continue-editing").ghost().label(tr("settings.continue_editing"))
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(settings)) = view.modal.as_mut().map(|modal| &mut modal.content) {
                                settings.unsaved_prompt = false;
                                cx.notify();
                            }
                        })))
            })
            .child(Button::new("settings-reset").ghost().label(tr("common.reset")).disabled(busy)
                .on_click(cx.listener(|view, _, window, cx| view.reset_server_settings_page(window, cx))))
            .when(dirty || (busy && !invite_dirty), |dock| dock.child(
                Button::new("settings-save").primary().label(if settings.page == SettingsPage::Rules { tr("rules.save_draft") } else { tr("common.save") })
                    .disabled(busy).on_click(cx.listener(|view, _, window, cx| view.submit_server_settings(window, cx)))))
            .when(invite_dirty, |dock| dock.child(Button::new("settings-save-invite").primary().label(tr("settings.save_invitation"))
                .disabled(busy || settings.official_slug.read(cx).value().trim().is_empty())
                .on_click(cx.listener(|view, _, window, cx| view.save_official_invite(window, cx)))))
            .into_any_element())
    }

    fn server_art_preview(
        &self,
        settings: &ServerSettings,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let name = settings.name.read(cx).value();
        let name = name.trim();
        let over_art = settings.preview_banner.is_some();
        let foreground = if over_art {
            rgba(0xfffaf4ff).into()
        } else {
            colors.foreground
        };
        div()
            .relative()
            .w(px(208.))
            .max_w_full()
            .overflow_hidden()
            .rounded(Theme::global(cx).radius)
            .map(|mut preview| {
                preview.style().aspect_ratio = Some(SERVER_BANNER_ASPECT_RATIO);
                preview
            })
            .bg(colors.sidebar)
            .border_1()
            .border_color(colors.border)
            .when_some(settings.preview_banner.clone(), |header, image| {
                header
                    .child(
                        img(image)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .rounded(Theme::global(cx).radius)
                            .object_fit(ObjectFit::Cover)
                            .id("server-settings-banner-image"),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(Theme::global(cx).radius)
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(rgba(0x100b13bb), 0.30),
                                linear_color_stop(rgba(0x100b1300), 0.88),
                            )),
                    )
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(40.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(foreground)
                    .child(settings.preview_icon.clone().map_or_else(
                        || {
                            div()
                                .size(px(22.0))
                                .rounded(super::people::portrait_radius(px(22.), cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .bg(if over_art {
                                    rgba(0x110c15a0).into()
                                } else {
                                    colors.accent
                                })
                                .child(initial(name))
                                .into_any_element()
                        },
                        |image| {
                            img(image)
                                .size(px(22.0))
                                .rounded(super::people::portrait_radius(px(22.), cx))
                                .object_fit(ObjectFit::Cover)
                                .id("server-settings-banner-icon")
                                .into_any_element()
                        },
                    ))
                    .child(div().truncate().text_sm().child(name.to_owned())),
            )
    }
}
