use super::{ModalContent, ServerSettings, SettingsPage, Workspace};
use crate::{locale::tr, ui::controls::Button};
use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, Window};
use gpui_component::{button::ButtonVariants, Disableable, Selectable, Theme};

use crate::locale::{date, DateStyle};
use postline_core::ServerInvite;

pub(super) struct InvitationForm {
    max_uses: Option<u32>,
    days: Option<u32>,
    creating: bool,
    loading: bool,
    revoking: bool,
    pub(super) confirm: Option<String>,
    items: Vec<ServerInvite>,
    list_error: Option<String>,
    link: Option<String>,
    error: Option<String>,
}

impl Default for InvitationForm {
    fn default() -> Self {
        Self {
            max_uses: Some(1),
            days: None,
            creating: false,
            loading: false,
            revoking: false,
            confirm: None,
            items: Vec::new(),
            list_error: None,
            link: None,
            error: None,
        }
    }
}

impl InvitationForm {
    pub(super) fn mutating(&self) -> bool {
        self.creating || self.revoking
    }
}

impl Workspace {
    pub(super) fn invitations_page(
        &self,
        settings: &ServerSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = &settings.invitation;
        let mut card = super::super::modals::settings_card(tr("servers.invite_link"), None, cx);
        for (expiry, title, choices) in [
            (
                false,
                "servers.invite_uses",
                [
                    (Some(1), "1"),
                    (Some(10), "10"),
                    (None, tr("servers.invite_unlimited")),
                ],
            ),
            (
                true,
                "servers.invite_expiry",
                [
                    (Some(1), tr("servers.invite_day")),
                    (Some(7), tr("servers.invite_week")),
                    (None, tr("servers.invite_never")),
                ],
            ),
        ] {
            let selected = if expiry { form.days } else { form.max_uses };
            card =
                card.child(div().text_sm().child(tr(title))).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(choices.into_iter().enumerate().map(
                            |(index, (value, label))| {
                                Button::new((title, index))
                                    .label(label)
                                    .selected(selected == value)
                                    .disabled(form.creating)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let Some(ModalContent::ServerSettings(s)) =
                                            view.modal.as_mut().map(|m| &mut m.content)
                                        else {
                                            return;
                                        };
                                        if expiry {
                                            s.invitation.days = value;
                                        } else {
                                            s.invitation.max_uses = value;
                                        }
                                        s.invitation.error = None;
                                        s.invitation.link = None;
                                        cx.notify();
                                    }))
                            },
                        )),
                );
        }
        let card = card
            .child(
                Button::new("invite-create-copy")
                    .primary()
                    .label(tr("servers.invite_create_copy"))
                    .disabled(form.mutating() || form.loading || !self.can_invite())
                    .on_click(
                        cx.listener(|view, _, window, cx| view.create_settings_invite(window, cx)),
                    ),
            )
            .children(form.link.iter().map(|link| {
                div()
                    .text_sm()
                    .child(crate::locale::tf!("invitations.link_copied", link = link))
            }))
            .children(form.error.iter().map(|error| {
                div()
                    .text_sm()
                    .text_color(Theme::global(cx).colors.danger)
                    .child(error.clone())
            }));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(card)
            .when(self.owns_selected_server(), |page| {
                page.child(self.official_invite_settings_body(settings, cx))
            })
            .child(self.invite_list(form, cx))
            .into_any_element()
    }

    fn create_settings_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_invite() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        let form = &mut settings.invitation;
        if settings.page != SettingsPage::Invitations || form.mutating() || form.loading {
            return;
        }
        form.confirm = None;
        form.creating = true;
        form.error = None;
        form.link = None;
        let max_uses = form.max_uses;
        let expires_at = form
            .days
            .map(|days| super::super::notifications::now_ms() + i64::from(days) * 86_400_000);
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.create_limited_invite(&session, &id, max_uses, expires_at)
                .await
        });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else {
                    return;
                };
                let ModalContent::ServerSettings(s) = &mut modal.content else {
                    return;
                };
                s.invitation.creating = false;
                match result {
                    Ok(Ok(code)) => {
                        let link = format!("postline://invite/{code}");
                        cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                        s.invitation.link = Some(link);
                        view.refresh_invites(window, cx);
                    }
                    Ok(Err(error)) => s.invitation.error = Some(error.to_string()),
                    Err(error) => s.invitation.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn invite_list(&self, form: &InvitationForm, cx: &mut Context<Self>) -> AnyElement {
        let title = if self.can_manage_server() || self.server_access.manage_invites {
            tr("servers.invite_all")
        } else {
            tr("servers.invite_mine")
        };
        let colors = Theme::global(cx).colors;
        let now = super::super::notifications::now_ms();
        let mut card = super::super::modals::settings_card(title, None, cx).child(
            Button::new("refresh-invites")
                .label(if form.loading {
                    tr("common.loading")
                } else {
                    tr("common.refresh")
                })
                .disabled(form.loading || form.mutating())
                .on_click(cx.listener(|view, _, window, cx| view.refresh_invites(window, cx))),
        );
        if let Some(error) = &form.list_error {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone()),
            );
        }
        let mut rows = form
            .items
            .iter()
            .filter(|item| item.active_at(now))
            .peekable();
        if rows.peek().is_none() && !form.loading && form.list_error.is_none() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(tr("servers.invite_empty")),
            );
        }
        for (index, item) in rows.enumerate() {
            let code = item.code.clone();
            let link = format!("postline://invite/{code}");
            let confirming = form.confirm.as_ref() == Some(&code);
            let uses = item.max_uses.map_or_else(
                || item.uses.to_string(),
                |limit| format!("{}/{limit}", item.uses),
            );
            let expires = item
                .expires_at
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|time| date(&time.with_timezone(&chrono::Local), DateStyle::DateTime))
                .unwrap_or_else(|| tr("servers.invite_never").to_owned());
            let author = self
                .authors
                .get(&item.created_by)
                .unwrap_or(&item.created_by);
            let details = format!(
                "{} · {} {} · {} {}",
                author,
                tr("servers.invite_count"),
                uses,
                tr("servers.invite_until"),
                expires
            );
            let busy = form.loading || form.mutating();
            let mut actions = div().flex().flex_wrap().gap_2();
            if confirming {
                actions = actions.child(
                    Button::new(("cancel-revoke", index))
                        .label(tr("common.cancel"))
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) =
                                view.modal.as_mut().map(|m| &mut m.content)
                            {
                                s.invitation.confirm = None;
                                cx.notify();
                            }
                        })),
                );
            } else {
                actions = actions.child(
                    Button::new(("copy-invite", index))
                        .label(if form.link.as_ref() == Some(&link) {
                            tr("servers.invite_copied")
                        } else {
                            tr("invitations.copy_link")
                        })
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) =
                                view.modal.as_mut().map(|m| &mut m.content)
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                s.invitation.link = Some(link.clone());
                                cx.notify();
                            }
                        })),
                );
            }
            actions = actions.child(
                Button::new(("revoke-invite", index))
                    .danger()
                    .disabled(busy)
                    .label(if confirming {
                        tr("servers.invite_confirm")
                    } else {
                        tr("servers.invite_revoke")
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.revoke_settings_invite(code.clone(), window, cx)
                    })),
            );
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_t_1()
                    .border_color(colors.border)
                    .pt_2()
                    .child(item.code.clone())
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(details),
                    )
                    .child(actions),
            );
        }
        card.into_any_element()
    }

    pub(super) fn refresh_invites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_invite() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(s) = &mut modal.content else {
            return;
        };
        let form = &mut s.invitation;
        if form.loading || form.mutating() {
            return;
        }
        form.loading = true;
        form.confirm = None;
        form.list_error = None;
        let sequence = modal.sequence;
        let id = s.original.id.clone();
        let api = self.api.clone();
        let task = self
            .runtime
            .spawn(async move { api.server_invites(&session, &id).await });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, _, cx| {
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else {
                    return;
                };
                let ModalContent::ServerSettings(s) = &mut modal.content else {
                    return;
                };
                let form = &mut s.invitation;
                form.loading = false;
                form.items.clear();
                match result {
                    Ok(Ok(items)) => form.items = items,
                    Ok(Err(error)) => form.list_error = Some(error.to_string()),
                    Err(error) => form.list_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn revoke_settings_invite(
        &mut self,
        code: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_invite() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(s) = &mut modal.content else {
            return;
        };
        let form = &mut s.invitation;
        if form.loading || form.mutating() || !form.items.iter().any(|item| item.code == code) {
            return;
        }
        if form.confirm.as_ref() != Some(&code) {
            form.confirm = Some(code);
            cx.notify();
            return;
        }
        form.revoking = true;
        form.list_error = None;
        let sequence = modal.sequence;
        let api = self.api.clone();
        let target = code.clone();
        let task = self
            .runtime
            .spawn(async move { api.revoke_invite(&session, &target).await });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, _, cx| {
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else {
                    return;
                };
                let ModalContent::ServerSettings(s) = &mut modal.content else {
                    return;
                };
                let form = &mut s.invitation;
                form.revoking = false;
                form.confirm = None;
                match result {
                    Ok(Ok(())) => {
                        form.items.retain(|item| item.code != code);
                        let link = format!("postline://invite/{code}");
                        if form.link.as_ref() == Some(&link) {
                            form.link = None;
                        }
                        if view
                            .invite_result
                            .as_ref()
                            .and_then(|result| result.as_ref().ok())
                            == Some(&link)
                        {
                            view.invite_result = None;
                        }
                    }
                    Ok(Err(error)) => form.list_error = Some(error.to_string()),
                    Err(error) => form.list_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
