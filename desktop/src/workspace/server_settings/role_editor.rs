use crate::locale::tr;
use crate::ui::controls::Button;
mod spectrum;

use gpui::prelude::*;
use gpui::{div, px, AnyElement, AppContext, Context, Entity, Hsla, SharedString, Window};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    Disableable, Selectable, Theme,
};
use postline_core::{Member, Role, RolePatch};

use super::ServerSettings;
use crate::workspace::{modals::ModalContent, render::parse_role_color, Workspace};

fn permissions() -> [(&'static str, &'static str, &'static str); 16] {
    [
        (
            "createEmbeds",
            tr("common.create_embeds"),
            tr("roles.publish_rich_message_cards"),
        ),
        (
            "viewChannel",
            tr("roles.view_channels"),
            tr("roles.open_public_channels"),
        ),
        (
            "sendMessages",
            tr("common.send_messages"),
            tr("roles.write_in_accessible_channels"),
        ),
        (
            "manageServer",
            tr("roles.manage_server"),
            tr("roles.change_settings_and_manage_the_server"),
        ),
        (
            "manageChannels",
            tr("roles.manage_channels"),
            tr("roles.create_edit_and_delete_channels"),
        ),
        (
            "manageRoles",
            tr("roles.manage_roles"),
            tr("roles.edit_and_assign_roles_within_your_authority"),
        ),
        (
            "viewPrivateChannels",
            tr("roles.view_private_channels"),
            tr("roles.open_private_channels_by_default"),
        ),
        (
            "createInvites",
            tr("roles.create_invites"),
            tr("roles.invite_new_members"),
        ),
        (
            "manageInvites",
            tr("roles.manage_invites"),
            tr("roles.view_and_revoke_invites"),
        ),
        (
            "manageOnboarding",
            tr("roles.manage_onboarding"),
            tr("roles.manage_onboarding_description"),
        ),
        (
            "manageRules",
            tr("roles.manage_rules"),
            tr("roles.manage_rules_description"),
        ),
        (
            "reviewApplications",
            tr("roles.review_applications"),
            tr("roles.review_applications_description"),
        ),
        (
            "overrideApplicationCooldown",
            tr("roles.override_application_cooldown"),
            tr("roles.override_application_cooldown_description"),
        ),
        (
            "manageMessages",
            tr("common.manage_messages"),
            tr("common.delete_others_messages_and_manage_pins"),
        ),
        (
            "kickMembers",
            tr("roles.kick_members"),
            tr("roles.remove_a_member_from_the_server"),
        ),
        (
            "banMembers",
            tr("roles.ban_members"),
            tr("roles.prevent_users_from_rejoining_the_server"),
        ),
    ]
}

#[derive(Clone)]
struct RoleDrag {
    server: String,
    role: String,
    name: String,
    modal_sequence: usize,
}

impl gpui::Render for RoleDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .px_3()
            .py_2()
            .bg(colors.popover)
            .text_sm()
            .text_color(colors.foreground)
            .border_1()
            .border_color(colors.list_active_border)
            .rounded(Theme::global(cx).radius)
            .child(self.name.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Display,
    Permissions,
    Members,
}

pub(super) struct RoleEditor {
    original: Role,
    tab: Tab,
    name: Entity<InputState>,
    color: Entity<InputState>,
    member_search: Entity<InputState>,
    permission_changes: std::collections::BTreeMap<String, bool>,
    adding: bool,
    picker_open: bool,
    picker_position: Option<gpui::Point<gpui::Pixels>>,
    picker_hue: f32,
}

impl RoleEditor {
    fn patch(&self, cx: &Context<Workspace>) -> RolePatch {
        let name = self.name.read(cx).value().trim().to_owned();
        let color = self.color.read(cx).value().trim().to_owned();
        let color = (!color.is_empty()).then_some(color);
        RolePatch {
            name: (name != self.original.name).then_some(name),
            color: (color != self.original.color).then_some(color),
            permission_changes: self.permission_changes.clone(),
        }
    }
}

impl ServerSettings {
    pub(super) fn has_unsaved_role(&self, cx: &Context<Workspace>) -> bool {
        self.role_editor
            .as_ref()
            .is_some_and(|editor| !editor.patch(cx).is_empty())
    }

    fn base_role(&self, role: &Role) -> bool {
        role.id == format!("r_{}_member", self.original.id)
    }

    fn implicit_membership(&self, role: &Role, member: &Member) -> bool {
        self.base_role(role)
            || (role.is_managed
                && member.legacy_role.as_deref().is_some_and(|legacy| {
                    matches!(legacy, "admin" | "moderator")
                        && role.id == format!("r_{}_{legacy}", self.original.id)
                }))
    }

    fn is_assigned(&self, role: &Role, member: &Member) -> bool {
        self.implicit_membership(role, member) || member.role_ids.contains(&role.id)
    }
}

enum RoleChange {
    Save(RolePatch),
    Member { id: String, assigned: bool },
}

enum Saved {
    Role(Role),
    Member { id: String, roles: Vec<String> },
}

impl Workspace {
    pub(in crate::workspace) fn dismiss_role_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.role_settings_mut().and_then(|settings| settings.role_editor.as_mut()) else { return false; };
        if !editor.picker_open { return false; }
        editor.picker_open = false;
        editor.picker_position = None;
        cx.notify();
        true
    }
    pub(in crate::workspace) fn role_picker_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let ModalContent::ServerSettings(settings) = &self.modal.as_ref()?.content else { return None; };
        let editor = settings.role_editor.as_ref().filter(|editor| editor.picker_open && editor.tab == Tab::Display)?;
        if settings.page != super::SettingsPage::Roles || settings.pending || (settings.base_role(&editor.original) && !self.owns_selected_server()) { return None; }
        let body = self.role_spectrum(editor, cx);
        Some(self.floating_color_picker("role-floating-picker", editor.picker_position?, body, cx))
    }
    fn role_settings_mut(&mut self) -> Option<&mut ServerSettings> {
        match &mut self.modal.as_mut()?.content {
            ModalContent::ServerSettings(settings) => Some(settings),
            _ => None,
        }
    }

    pub(super) fn open_role(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = self
            .role_settings_mut()
            .filter(|settings| !settings.pending)
        else {
            return;
        };
        if settings
            .role_editor
            .as_ref()
            .map(|editor| &editor.original.id)
            == id.as_ref()
        {
            return;
        }
        if settings.has_unsaved_role(cx) {
            settings.error = Some(tr("common.save_or_reset_the_role_changes").into());
            cx.notify();
            return;
        }
        let selected = id.and_then(|id| settings.roles.iter().find(|role| role.id == id).cloned());
        settings.error = None;
        settings.role_editor = selected.map(|original| {
            let name =
                cx.new(|cx| InputState::new(window, cx).default_value(original.name.clone()));
            let color = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("#A983C8")
                    .default_value(original.color.clone().unwrap_or_default())
            });
            let member_search =
                cx.new(|cx| InputState::new(window, cx).placeholder(tr("roles.search_members")));
            for input in [&name, &color, &member_search] {
                cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
            }
            RoleEditor {
                original,
                tab: Tab::Display,
                name,
                color,
                member_search,
                permission_changes: Default::default(),
                adding: false,
                picker_open: false,
                picker_position: None,
                picker_hue: 0.75,
            }
        });
        cx.notify();
    }

    pub(super) fn save_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.role_settings_mut() else {
            return;
        };
        let Some(editor) = settings.role_editor.as_ref() else {
            return;
        };
        let mut patch = editor.patch(cx);
        if settings.base_role(&editor.original) {
            patch.name = None;
        }
        if patch.is_empty() {
            return;
        }
        if patch
            .name
            .as_ref()
            .is_some_and(|name| name.is_empty() || name.encode_utf16().count() > 64)
        {
            settings.error = Some(tr("roles.enter_a_role_name_up_to_64_characters").into());
            cx.notify();
            return;
        }
        if patch
            .color
            .as_ref()
            .and_then(Option::as_deref)
            .is_some_and(|value| parse_role_color(value).is_none())
        {
            settings.error = Some(tr("roles.enter_a_color_in_rrggbb_format").into());
            cx.notify();
            return;
        }
        self.apply_role_change(RoleChange::Save(patch), window, cx);
    }

    pub(super) fn reset_role(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.role_settings_mut() else {
            return;
        };
        let Some(editor) = settings.role_editor.as_mut() else {
            return;
        };
        editor.name.update(cx, |input, cx| {
            input.set_value(editor.original.name.clone(), window, cx)
        });
        editor.color.update(cx, |input, cx| {
            input.set_value(
                editor.original.color.clone().unwrap_or_default(),
                window,
                cx,
            )
        });
        editor.permission_changes.clear();
        settings.error = None;
        cx.notify();
    }

    fn apply_role_change(
        &mut self,
        change: RoleChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(self.can_manage_server() || self.server_access.manage_roles) {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        let Some(editor) = settings.role_editor.as_ref().filter(|_| !settings.pending) else {
            return;
        };
        let role = editor.original.id.clone();
        let server = settings.original.id.clone();
        let sequence = modal.sequence;
        settings.pending = true;
        settings.error = None;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            match change {
                RoleChange::Save(patch) => api
                    .update_role(&session, &server, &role, &patch)
                    .await
                    .map(Saved::Role),
                RoleChange::Member { id, assigned } => {
                    let roles = api
                        .set_member_role(&session, &server, &id, &role, assigned)
                        .await?;
                    Ok(Saved::Member { id, roles })
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence) {
                    return;
                }
                let Some(settings) = view.role_settings_mut() else {
                    return;
                };
                settings.pending = false;
                let refresh_members = result.is_ok();
                match result {
                    Ok(Saved::Role(role)) => {
                        if let Some(row) = settings.roles.iter_mut().find(|row| row.id == role.id) {
                            *row = role.clone();
                        }
                        if let Some(editor) = settings.role_editor.as_mut() {
                            editor.original = role;
                            editor.permission_changes.clear();
                        }
                    }
                    Ok(Saved::Member { id, roles }) => {
                        if let Some(member) = settings
                            .role_members
                            .iter_mut()
                            .find(|member| member.user_id == id)
                        {
                            member.role_ids = roles;
                        }
                    }
                    Err(error) => settings.error = Some(error.to_string()),
                }
                if refresh_members {
                    view.refresh_server_members(cx);
                    view.reload_layout(None, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn move_role_before(
        &mut self,
        dragged: &RoleDrag,
        before: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if dragged.modal_sequence != self.modal_sequence
            || !(self.can_manage_server() || self.server_access.manage_roles)
            || dragged.role == before
        {
            return;
        }
        let owner = self.owns_selected_server();
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending || settings.original.id != dragged.server {
            return;
        }
        if settings.has_unsaved_role(cx) {
            settings.error =
                Some(tr("roles.save_the_current_role_changes_before_reordering").into());
            cx.notify();
            return;
        }
        let Some(source) = settings.roles.iter().find(|role| role.id == dragged.role) else {
            return;
        };
        if settings.base_role(source)
            || source.is_managed
            || (!owner && source.can_assign != Some(true))
        {
            return;
        }
        let original: Vec<String> = settings.roles.iter().map(|role| role.id.clone()).collect();
        let Some(source_index) = original.iter().position(|id| id == &dragged.role) else {
            return;
        };
        let Some(target_index) = original.iter().position(|id| id == before) else {
            return;
        };
        let base = format!("r_{}_member", settings.original.id);
        let mut order = original.clone();
        order.remove(source_index);
        let Some(mut index) = order.iter().position(|id| id == before) else {
            return;
        };
        // Dropping down places the role after the hovered row. @everyone is
        // the bottom anchor and must never have roles inserted underneath it.
        if source_index < target_index && before != base {
            index += 1;
        }
        order.insert(index, dragged.role.clone());
        if order == original {
            return;
        }
        let server = settings.original.id.clone();
        let sequence = modal.sequence;
        settings.pending = true;
        settings.error = None;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.reorder_roles(&session, &server, &order).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence) {
                    return;
                }
                let Some(settings) = view.role_settings_mut() else {
                    return;
                };
                settings.pending = false;
                match result {
                    Ok(roles) => {
                        if let Some(editor) = settings.role_editor.as_mut() {
                            if let Some(role) =
                                roles.iter().find(|role| role.id == editor.original.id)
                            {
                                editor.original = role.clone();
                            }
                        }
                        settings.roles = roles;
                        settings.normalize_roles();
                        view.refresh_server_members(cx);
                        view.reload_layout(None, window, cx);
                    }
                    Err(error) => settings.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn role_settings_body(
        &self,
        settings: &ServerSettings,
        width: f32,
        rem: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(editor) = &settings.role_editor {
            return self
                .role_editor_body(settings, editor, width, rem, cx)
                .into_any_element();
        }
        let colors = Theme::global(cx).colors;
        let search = settings.role_search.read(cx).value().trim().to_lowercase();
        if !settings.roles_loaded {
            return div().w_full().flex().flex_col().gap_3()
                .child(super::super::modals::settings_page_intro(
                    tr("common.roles"), Some(tr("roles.manage_permissions_and_assign_roles_to_members")), cx,
                ))
                .when(settings.roles_loading, |page| page.child(super::loading_cards(cx)))
                .children(settings.roles_error.as_ref().map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                }))
                .when(!settings.roles_loading, |page| page.child(
                    super::super::controls::labelled_action("server-roles-retry", tr("common.retry"))
                        .on_click(cx.listener(|view, _, window, cx| view.load_settings_roles(false, window, cx))),
                ))
                .into_any_element();
        }
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("common.roles")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(tr("roles.manage_permissions_and_assign_roles_to_members")),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(Input::new(&settings.new_role).disabled(settings.pending)),
                    )
                    .child(
                        Button::new("new-server-role")
                            .primary()
                            .label(tr("common.create"))
                            .disabled(settings.pending)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.load_settings_roles(true, window, cx)
                            })),
                    ),
            )
            .child(Input::new(&settings.role_search));
        let matched: Vec<_> = settings
            .roles
            .iter()
            .filter(|role| !settings.base_role(role) && role.name.to_lowercase().contains(&search))
            .collect();
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .mt_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(tr("roles.role_hierarchy")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(tr("roles.drag_roles_to_reorder")),
                ),
        );
        content
            .when(
                !settings.pending && matched.is_empty() && !search.is_empty(),
                |body| body.child(tr("roles.no_roles_found")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_1()
                    .border_color(colors.border)
                    .rounded(Theme::global(cx).radius)
                    .children(
                        matched
                            .into_iter()
                            .map(|role| self.role_list_row(settings, role, cx)),
                    )
                    .when(search.is_empty(), |list| {
                        list.children(
                            settings
                                .roles
                                .iter()
                                .filter(|role| settings.base_role(role))
                                .map(|role| self.role_list_row(settings, role, cx)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn role_list_row(
        &self,
        settings: &ServerSettings,
        role: &Role,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let id = role.id.clone();
        let count = settings
            .role_members
            .iter()
            .filter(|member| settings.is_assigned(role, member))
            .count();
        let label = if settings.base_role(role) {
            "@everyone".to_owned()
        } else {
            role.name.clone()
        };
        let draggable = !settings.base_role(role)
            && !role.is_managed
            && (self.owns_selected_server() || role.can_assign == Some(true));
        let drag = RoleDrag {
            server: settings.original.id.clone(),
            role: id.clone(),
            name: label.clone(),
            modal_sequence: self.modal_sequence,
        };
        let target = id.clone();
        let accent = colors.list_active_border;
        div()
            .id(SharedString::from(format!("role-drop-{id}")))
            .w_full()
            .border_t_1()
            .border_color(gpui::transparent_black())
            .when(draggable && !settings.pending, |row| {
                row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .drag_over::<RoleDrag>(move |style, drag, _, _| {
                if drag.role != target {
                    style.border_color(accent)
                } else {
                    style
                }
            })
            .on_drop(cx.listener({
                let target = id.clone();
                move |view, drag: &RoleDrag, window, cx| {
                    view.move_role_before(drag, &target, window, cx)
                }
            }))
            .child(
                Button::new(SharedString::from(format!("open-role-{id}")))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .disabled(settings.pending)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .w_full()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .w(px(15.))
                                    .flex_shrink_0()
                                    .text_color(colors.muted_foreground)
                                    .child(if draggable { "⠿" } else { " " }),
                            )
                            .child(role_dot(role.color.as_deref(), colors.muted_foreground, cx))
                            .child(div().flex_1().min_w(px(0.)).truncate().child(label))
                            .child(
                                div()
                                    .text_xs()
                                    .flex_shrink_0()
                                    .text_color(colors.muted_foreground)
                                    .child(if settings.role_members_loaded {
                                        crate::locale::plural("roles.members", count as u64)
                                    } else {
                                        "—".to_owned()
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_role(Some(id.clone()), window, cx)
                    })),
            )
    }

    fn role_editor_body(
        &self,
        settings: &ServerSettings,
        editor: &RoleEditor,
        width: f32,
        rem: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let wide = width >= 182. + rem * 0.75 + 400.;
        let nav_width = if wide { 182. } else { width };
        let content_width = if wide { width - nav_width - rem * 0.75 } else { width };
        let base = settings.base_role(&editor.original);
        let label = if base {
            "@everyone".into()
        } else {
            editor.original.name.clone()
        };
        let title = div()
            .text_lg()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .truncate()
            .child(label);
        let nav = div()
            .id("role-editor-list")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(nav_width))
            .flex_shrink_0()
            .max_h(px(if wide { 510. } else { 150. }))
            .overflow_y_scroll()
            .p_2()
            .border_1()
            .border_color(colors.border)
            .rounded(Theme::global(cx).radius)
            .bg(colors.sidebar)
            .child(
                Button::new("back-to-roles")
                    .ghost()
                    .label(tr("roles.back_to_roles"))
                    .disabled(settings.pending)
                    .on_click(cx.listener(|view, _, window, cx| view.open_role(None, window, cx))),
            )
            .children(settings.roles.iter().map(|role| {
                let id = role.id.clone();
                let label = if settings.base_role(role) {
                    "@everyone".to_owned()
                } else {
                    role.name.clone()
                };
                let draggable = !settings.base_role(role)
                    && !role.is_managed
                    && (self.owns_selected_server() || role.can_assign == Some(true));
                let drag = RoleDrag {
                    server: settings.original.id.clone(),
                    role: id.clone(),
                    name: label.clone(),
                    modal_sequence: self.modal_sequence,
                };
                let target = id.clone();
                let accent = colors.list_active_border;
                div()
                    .id(SharedString::from(format!("editor-role-drop-{id}")))
                    .border_t_1()
                    .border_color(gpui::transparent_black())
                    .when(draggable && !settings.pending, |row| {
                        row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    })
                    .drag_over::<RoleDrag>(move |style, drag, _, _| {
                        if drag.role != target {
                            style.border_color(accent)
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener({
                        let target = id.clone();
                        move |view, drag: &RoleDrag, window, cx| {
                            view.move_role_before(drag, &target, window, cx)
                        }
                    }))
                    .child(
                        Button::new(SharedString::from(format!("switch-role-{id}")))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .selected(id == editor.original.id)
                            .disabled(settings.pending)
                            .child(
                                div()
                                    .w(px(12.))
                                    .flex_shrink_0()
                                    .text_color(colors.muted_foreground)
                                    .child(if draggable { "⠿" } else { " " }),
                            )
                            .child(role_dot(role.color.as_deref(), colors.muted_foreground, cx))
                            .child(div().min_w(px(0.)).flex_1().truncate().child(label))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_role(Some(id.clone()), window, cx)
                            })),
                    )
            }));
        let tabs = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.background)
            .children(
                [
                    (Tab::Display, tr("common.appearance")),
                    (Tab::Permissions, tr("common.permissions")),
                    (Tab::Members, tr("common.members")),
                ]
                .into_iter()
                .map(|(tab, label)| {
                    Button::new(label)
                        .ghost()
                        .label(label)
                        .selected(tab == editor.tab)
                        .disabled(settings.pending)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(editor) = view
                                .role_settings_mut()
                                .and_then(|settings| settings.role_editor.as_mut())
                            {
                                editor.tab = tab;
                                cx.notify();
                            }
                        }))
                }),
            );
        let body = match editor.tab {
            Tab::Display => self.role_display(settings, editor, cx).into_any_element(),
            Tab::Permissions => self
                .role_permissions(settings, editor, cx)
                .into_any_element(),
            Tab::Members => self.role_members(settings, editor, cx).into_any_element(),
        };
        div().w(px(width)).flex().items_start().gap_3()
            .when(!wide, |shell| shell.flex_col()).child(nav).child(
            div().w(px(content_width)).flex_shrink_0()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .border_1()
                .border_color(colors.border)
                .rounded(Theme::global(cx).radius)
                .bg(colors.sidebar)
                .child(title)
                .child(tabs)
                .when(
                    settings.base_role(&editor.original) && editor.tab != Tab::Members,
                    |body| {
                        body.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("roles.this_role_applies_to_all_members")),
                        )
                    },
                )
                .child(body)

        )
    }

    fn role_display(
        &self,
        settings: &ServerSettings,
        editor: &RoleEditor,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let disabled = settings.pending
            || (settings.base_role(&editor.original) && !self.owns_selected_server());
        let colors = Theme::global(cx).colors;
        let value = editor.color.read(cx).value();
        let preview = parse_role_color(value.trim()).unwrap_or(colors.foreground);
        let username = self
            .session
            .as_ref()
            .map(|session| session.user.label().to_owned())
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child(tr("common.role_name")))
            .child(
                Input::new(&editor.name).disabled(disabled || settings.base_role(&editor.original)),
            )
            .child(div().text_sm().child(tr("roles.role_color")))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(110.))
                            .child(Input::new(&editor.color).disabled(disabled)),
                    )
                    .child(
                        Button::new("role-picker")
                            .ghost()
                            .size(px(76.))
                            .selected(editor.picker_open)
                            .disabled(disabled)
                            .tooltip(tr("roles.open_color_picker"))
                            .child(
                                div()
                                    .size(px(64.))
                                    .rounded(Theme::global(cx).radius)
                                    .border_1()
                                    .border_color(colors.border)
                                    .bg(preview),
                            )
                            .on_click(cx.listener(|view, event, _, cx| {
                                if let Some(editor) = view
                                    .role_settings_mut()
                                    .and_then(|settings| settings.role_editor.as_mut())
                                {
                                    editor.picker_open = !editor.picker_open;
                                    editor.picker_position = editor.picker_open.then(|| crate::workspace::controls::menu_position(event));
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        "", "#CE89F5", "#79C3E5", "#61C8AC", "#E5AE57", "#E47880", "#99A4B2",
                    ]
                    .into_iter()
                    .map(|value| {
                        let swatch = parse_role_color(value).unwrap_or(colors.muted_foreground);
                        let selected =
                            value.eq_ignore_ascii_case(editor.color.read(cx).value().trim());
                        Button::new(SharedString::from(format!("role-color-{value}")))
                            .ghost()
                            .size(px(40.))
                            .selected(selected)
                            .tooltip(if value.is_empty() {
                                tr("roles.default_color")
                            } else {
                                value
                            })
                            .disabled(disabled)
                            .child(
                                div()
                                    .size(px(30.))
                                    .rounded(Theme::global(cx).radius)
                                    .border_1()
                                    .border_color(if selected {
                                        colors.list_active_border
                                    } else {
                                        colors.border
                                    })
                                    .bg(swatch),
                            )
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(editor) = view
                                    .role_settings_mut()
                                    .and_then(|settings| settings.role_editor.as_mut())
                                {
                                    editor
                                        .color
                                        .update(cx, |input, cx| input.set_value(value, window, cx));
                                    cx.notify();
                                }
                            }))
                    }),
                ),
            )
            .child(
                div()
                    .p_3()
                    .rounded(Theme::global(cx).radius)
                    .bg(colors.background)
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_sm()
                            .text_color(preview)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(username),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child(tr("roles.this_is_how_a_name_looks_in_this_color")),
                    ),
            )
    }

    fn role_permissions(
        &self,
        settings: &ServerSettings,
        editor: &RoleEditor,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(permissions().into_iter().map(|(key, label, description)| {
                let original = editor.original.has_permission(key);
                let checked = editor
                    .permission_changes
                    .get(key)
                    .copied()
                    .unwrap_or(original);
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().child(label))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(description),
                            ),
                    )
                    .child(
                        Switch::new(key)
                            .checked(checked)
                            .disabled(
                                settings.pending
                                    || (settings.base_role(&editor.original)
                                        && !self.owns_selected_server()),
                            )
                            .on_click(cx.listener(move |view, checked, _, cx| {
                                if let Some(editor) = view
                                    .role_settings_mut()
                                    .and_then(|settings| settings.role_editor.as_mut())
                                {
                                    if *checked == original {
                                        editor.permission_changes.remove(key);
                                    } else {
                                        editor.permission_changes.insert(key.into(), *checked);
                                    }
                                    cx.notify();
                                }
                            })),
                    )
            }))
    }

    fn role_members(
        &self,
        settings: &ServerSettings,
        editor: &RoleEditor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Theme::global(cx).colors;
        if !settings.role_members_loaded {
            return div().w_full().flex().flex_col().gap_3()
                .when(settings.role_members_loading, |page| page.child(super::loading_cards(cx)))
                .children(settings.role_members_error.as_ref().map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                }))
                .when(!settings.role_members_loading, |page| page.child(
                    super::super::controls::labelled_action("role-members-retry", tr("common.retry"))
                        .on_click(cx.listener(|view, _, window, cx| view.load_settings_role_members(window, cx))),
                ))
                .into_any_element();
        }
        let query = editor.member_search.read(cx).value().trim().to_lowercase();
        let count = settings
            .role_members
            .iter()
            .filter(|member| settings.is_assigned(&editor.original, member))
            .count();
        let matches: Vec<_> = settings
            .role_members
            .iter()
            .filter(|member| settings.is_assigned(&editor.original, member) != editor.adding)
            .filter(|member| {
                member.label().to_lowercase().contains(&query)
                    || member.username.to_lowercase().contains(&query)
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().flex_1().child(crate::locale::tf!(
                        "roles.members_2",
                        count = crate::locale::number(count as u64)
                    )))
                    .when(!settings.base_role(&editor.original), |row| {
                        row.child(
                            Button::new("role-add-mode")
                                .ghost()
                                .label(if editor.adding {
                                    tr("roles.back_to_list")
                                } else {
                                    tr("roles.add_members")
                                })
                                .disabled(settings.pending)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(editor) = view
                                        .role_settings_mut()
                                        .and_then(|settings| settings.role_editor.as_mut())
                                    {
                                        editor.adding = !editor.adding;
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(Input::new(&editor.member_search))
            .when(matches.is_empty(), |body| {
                body.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("roles.no_members_found")),
                )
            })
            .children(matches.iter().take(60).map(|member| {
                let member_id = member.user_id.clone();
                let assigned = editor.adding;
                let implicit = settings.implicit_membership(&editor.original, member);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(div().text_sm().truncate().child(member.label().to_owned()))
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(colors.muted_foreground)
                                    .child(format!("@{}", member.username)),
                            ),
                    )
                    .when(!implicit, |row| {
                        row.child(
                            Button::new(SharedString::from(format!("set-member-role-{member_id}")))
                                .ghost()
                                .label(if assigned {
                                    tr("common.add")
                                } else {
                                    tr("roles.remove")
                                })
                                .disabled(settings.pending)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.apply_role_change(
                                        RoleChange::Member {
                                            id: member_id.clone(),
                                            assigned,
                                        },
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
            }))
            .when(matches.len() > 60, |body| {
                body.child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(tr("roles.refine_your_search_to_find_more_members")),
                )
            })
            .into_any_element()
    }
}

fn role_dot(color: Option<&str>, fallback: Hsla, cx: &gpui::App) -> impl IntoElement {
    div()
        .size(px(11.))
        .flex_shrink_0()
        .rounded(Theme::global(cx).radius)
        .bg(color.and_then(parse_role_color).unwrap_or(fallback))
}
