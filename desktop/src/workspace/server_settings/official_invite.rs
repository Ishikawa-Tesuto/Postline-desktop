//! Server-owned permanent invitation management (Patch 03B).
//! The 03A API authorizes only the owner. Read and save are kept separate
//! from OnboardingSettings PATCH so a stale settings revision is not overwritten.
use crate::locale::tr;
use gpui::prelude::*;
use gpui::{div, AnyElement, ClipboardItem, Context, Window};
use gpui_component::{input::Input, Disableable, Theme};
use super::ServerSettings;
use crate::workspace::{modals::ModalContent, Workspace};

impl ServerSettings {
    pub(super) fn has_unsaved_official_invite(&self, cx: &gpui::App) -> bool {
        if !self.official_loaded { return false; }
        let slug = self.official_slug.read(cx).value();
        let slug = slug.trim();
        let old_slug = self.official_invite.as_ref().map(|invite| invite.slug.as_str()).unwrap_or("");
        let old_channel = self.official_invite.as_ref().and_then(|invite| invite.channel_id.as_ref());
        slug != old_slug || self.official_channel_id.as_ref() != old_channel
    }
}

impl Workspace {
    pub(super) fn load_official_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.owns_selected_server() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.official_loading || settings.official_busy || settings.official_loaded { return; }
        settings.official_loading = true;
        settings.official_error = None;
        let server_id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.official_invite(&session, &server_id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.official_loading = false;
                match result {
                    Ok(Ok(item)) => {
                        let slug = item.as_ref().map(|inv| inv.slug.as_str()).unwrap_or("").to_owned();
                        settings.official_channel_id = item.as_ref().and_then(|inv| inv.channel_id.clone());
                        settings.official_invite = item;
                        settings.official_loaded = true;
                        settings.official_confirm_delete = false;
                        settings.official_slug.update(cx, |field, cx| field.set_value(slug, window, cx));
                    }
                    Ok(Err(error)) => settings.official_error = Some(error.to_string()),
                    Err(error) => settings.official_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn save_official_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.owns_selected_server() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.page != super::SettingsPage::Invitations || !settings.has_unsaved_official_invite(cx) || settings.official_loading || settings.official_busy { return; }
        let slug = settings.official_slug.read(cx).value().trim().to_owned();
        if slug.is_empty() { settings.official_error = Some(tr("invitations.slug_required").into()); cx.notify(); return; }
        let channel_id = settings.official_channel_id.clone();
        let server_id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        settings.official_busy = true;
        settings.official_error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.save_official_invite(&session, &server_id, &slug, channel_id.as_deref()).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.official_busy = false;
                match result {
                    Ok(Ok(item)) => {
                        settings.official_channel_id = item.channel_id.clone();
                        settings.official_slug.update(cx, |field, cx| field.set_value(item.slug.clone(), window, cx));
                        settings.official_invite = Some(item);
                        settings.official_loaded = true;
                        settings.official_error = None;
                    }
                    Ok(Err(error)) => settings.official_error = Some(error.to_string()),
                    Err(error) => settings.official_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn delete_official_invite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.owns_selected_server() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if !settings.official_confirm_delete || settings.official_busy || settings.official_loading { return; }
        let server_id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        settings.official_busy = true;
        settings.official_error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.delete_official_invite(&session, &server_id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.official_busy = false;
                settings.official_confirm_delete = false;
                match result {
                    Ok(Ok(())) => {
                        settings.official_invite = None;
                        settings.official_channel_id = None;
                        settings.official_slug.update(cx, |field, cx| field.set_value("", window, cx));
                        settings.official_error = None;
                    }
                    Ok(Err(error)) => settings.official_error = Some(error.to_string()),
                    Err(error) => settings.official_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn official_invite_settings_body(&self,
        settings: &ServerSettings, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let busy = !settings.official_loaded || settings.official_busy;
        let saved = settings.official_invite.as_ref();
        let slug = settings.official_slug.read(cx).value().trim().to_owned();
        let chosen_channel = settings.official_channel_id.as_ref().and_then(|id|
            self.channels.iter().find(|c| &c.id == id)).map(|channel| format!("# {}", channel.name))
            .unwrap_or_else(|| tr("onboarding.no_channel").into());
        super::super::modals::settings_card(
            tr("invitations.official_title"), tr("invitations.official_description"), cx
        )
        .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM)
            .child(tr("invitations.address")))
        .child(Input::new(&settings.official_slug).disabled(busy))
        .child(div().text_xs().text_color(colors.muted_foreground)
            .child(if slug.is_empty() { "postline://invite/…".to_owned() } else { format!("postline://invite/{slug}") }))
        .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM)
            .child(tr("invitations.destination")))
        .child(super::super::controls::labelled_action("official-channel-select", chosen_channel)
            .disabled(busy)
            .on_click(cx.listener(|view, _, _, cx| {
                if let Some(ModalContent::ServerSettings(settings)) =
                    view.modal.as_mut().map(|modal| &mut modal.content)
                {
                    settings.official_channel_picker = !settings.official_channel_picker;
                    cx.notify();
                }
            })))
        .when(settings.official_channel_picker, |section| {
            let candidates = std::iter::once((None, tr("onboarding.no_channel").to_owned()))
                .chain(self.channels.iter().filter(|c| c.is_text())
                    .map(|c| (Some(c.id.clone()), format!("# {}", c.name))));
            section.child(div().flex().flex_col().gap_1().p_2()
                .border_1().border_color(colors.border)
                .rounded(Theme::global(cx).radius)
                .children(candidates.enumerate().map(|(index, (id, title))|
                    super::super::controls::navigation_row(("official-channel", index), title)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(settings)) =
                                view.modal.as_mut().map(|modal| &mut modal.content)
                            {
                                settings.official_channel_id = id.clone();
                                settings.official_channel_picker = false;
                                settings.official_error = None;
                                cx.notify();
                            }
                        }))
                )))
        })
        .when(settings.official_loading, |section| section.child(
            div().text_sm().text_color(colors.muted_foreground)
                .child(tr("common.loading"))))
        .children(settings.official_error.iter().cloned().map(|error|
            div().text_sm().text_color(colors.danger).child(error)))
        .when(!settings.official_loaded && !settings.official_loading, |section| section.child(
            super::super::controls::labelled_action("official-invite-retry", tr("common.retry"))
                .on_click(cx.listener(|view, _, window, cx| view.load_official_invite(window, cx))),
        ))
        .when(settings.official_confirm_delete, |section| section.child(
            div().text_sm().child(tr("invitations.delete_confirmation"))))
        .child(div().flex().flex_wrap().gap_2()
            .when(saved.is_some(), |actions| actions.child(
                super::super::controls::labelled_action("official-invite-copy", tr("invitations.copy_link"))
                    .disabled(busy || settings.has_unsaved_official_invite(cx))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_ref().map(|modal| &modal.content)
                        {
                            if let Some(item) = settings.official_invite.as_ref() {
                                cx.write_to_clipboard(ClipboardItem::new_string(format!("postline://invite/{}", item.slug)));
                            }
                        }
                    }))
            ))
            .when(saved.is_some(), |actions| actions.child(
                super::super::controls::labelled_action("official-invite-delete",
                    if settings.official_confirm_delete { tr("invitations.confirm_delete") }
                    else { tr("invitations.delete_link") })
                    .disabled(busy || settings.has_unsaved_official_invite(cx))
                    .on_click(cx.listener(|view, _, window, cx| {
                        let confirmed = if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_mut().map(|modal| &mut modal.content)
                        {
                            if settings.official_confirm_delete { true }
                            else { settings.official_confirm_delete = true; cx.notify(); false }
                        } else { false };
                        if confirmed { view.delete_official_invite(window, cx); }
                    }))
            ))
            .when(settings.official_confirm_delete, |actions| actions.child(
                super::super::controls::labelled_action("official-invite-cancel-delete", tr("common.cancel"))
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) = view.modal.as_mut().map(|m| &mut m.content) {
                            settings.official_confirm_delete = false;
                            cx.notify();
                        }
                    }))
            ))
            .child(super::super::controls::labelled_action("official-invite-reload", tr("common.refresh"))
                .disabled(busy || settings.has_unsaved_official_invite(cx))
                .on_click(cx.listener(|view, _, window, cx| {
                    if let Some(ModalContent::ServerSettings(settings)) =
                        view.modal.as_mut().map(|modal| &mut modal.content)
                    {
                        settings.official_loaded = false;
                        settings.official_confirm_delete = false;
                    }
                    view.load_official_invite(window, cx);
                })))
        )
        .into_any_element()
    }
}
