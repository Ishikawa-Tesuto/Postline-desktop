//! Server lifecycle actions are authenticated and committed by the backend.
use crate::{locale::tr, ui::controls::Button};
use gpui::{div, px, Context, IntoElement, Window};
use gpui::prelude::*;
use gpui_component::{button::ButtonVariants, Disableable, Theme};
use postline_core::Server;
use super::{ModalContent, Workspace};

pub(in crate::workspace) struct ServerRemoval {
    server: Server,
    delete: bool,
    pending: bool,
    failed: bool,
}

impl ServerRemoval {
    pub(in crate::workspace) fn title(&self) -> &'static str {
        if self.delete { "servers.delete_server" } else { "servers.leave_server" }
    }
}

impl Workspace {
    pub(in crate::workspace) fn confirm_server_removal(&mut self, server: Server, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else { return; };
        if server.id == "postline" { return; }
        let delete = server.owner_id.as_deref() == Some(session.user.id.as_str());
        self.open_modal(ModalContent::ServerRemoval(ServerRemoval {
            server, delete, pending: false, failed: false,
        }), window, cx);
    }

    pub(in crate::workspace) fn server_removal_pending(&self) -> bool {
        matches!(self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ServerRemoval(removal)) if removal.pending)
    }

    pub(in crate::workspace) fn server_removal_body(&self, removal: &ServerRemoval, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = Theme::global(cx).colors.danger;
        div().w_full().min_w(px(0.)).flex().flex_col().gap_3()
            .child(div().w_full().font_weight(gpui::FontWeight::SEMIBOLD).child(removal.server.name.clone()))
            .child(div().w_full().text_sm().child(tr(if removal.delete { "servers.delete_confirm" } else { "servers.leave_confirm" })))
            .when(removal.failed, |body| body.child(div().text_sm().text_color(danger).child(tr("servers.removal_failed"))))
            .child(div().flex().flex_wrap().justify_end().gap_2()
                .child(Button::new("cancel-server-removal").label(tr("common.cancel")).disabled(removal.pending)
                    .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))))
                .child(Button::new("confirm-server-removal").danger().label(tr(removal.title())).disabled(removal.pending)
                    .on_click(cx.listener(|view, _, window, cx| view.submit_server_removal(window, cx)))))
    }

    fn submit_server_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        let Some(modal) = self.modal.as_mut() else { return; };
        let ModalContent::ServerRemoval(removal) = &mut modal.content else { return; };
        if removal.pending || removal.server.id == "postline" { return; }
        let id = removal.server.id.clone();
        let delete = removal.delete;
        // Don't trust the cached owner status if it has changed since opening.
        let valid = self.servers.iter().find(|server| server.id == id)
            .is_some_and(|server| (server.owner_id.as_deref() == Some(session.user.id.as_str())) == delete);
        if !valid { removal.failed = true; cx.notify(); return; }
        removal.pending = true;
        removal.failed = false;
        let sequence = modal.sequence;
        let account = self.account_revision;
        let api = self.api.clone();
        let target = id.clone();
        let request = self.runtime.spawn(async move {
            if delete { api.delete_server(&session, &target).await }
            else { api.leave_server(&session, &target).await }
        });
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account { return; }
                let success = matches!(result, Ok(Ok(())));
                let same_modal = view.modal.as_ref().is_some_and(|modal| modal.sequence == sequence);
                if same_modal {
                    if let Some(ModalContent::ServerRemoval(removal)) = view.modal.as_mut().map(|modal| &mut modal.content) {
                        removal.pending = false;
                        removal.failed = !success;
                    }
                    if success { view.close_modal(window, cx); }
                }
                if success {
                    view.apply_server_removal(&id, window, cx);
                    view.refresh_server_list(window, cx);
                }
                cx.notify();
            });
        }).detach();
    }

    /// Use for both an acknowledged local request and an account-wide Gateway removal.
    pub(in crate::workspace) fn apply_server_removal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.server_list_revision = self.server_list_revision.wrapping_add(1);
        // A Gateway acknowledgement can arrive before the HTTP response.
        // Close only the confirmation for this exact server.
        let completed = self.modal.as_mut().is_some_and(|modal| {
            if let ModalContent::ServerRemoval(removal) = &mut modal.content {
                if removal.server.id == id { removal.pending = false; return true; }
            }
            false
        });
        if completed { self.close_modal(window, cx); }
        if self.context_menu.as_ref().is_some_and(|menu| menu.is_server_for(id)) {
            self.dismiss_context_menu_now(window, cx);
        }
        if self.modal.as_ref().is_some_and(|modal| matches!(&modal.content,
            ModalContent::Profile { scope, .. } if scope.server.as_ref().is_some_and(|(server, _)| server == id))) {
            self.dismiss_modal_now(window, cx);
        }
        if self.voice.channel.as_ref().is_some_and(|channel| channel.server_id.as_deref() == Some(id)) {
            self.leave_voice(cx);
        }
        if self.voice_chat.server_id.as_deref() == Some(id) {
            self.close_floating_voice_chat(cx);
        }
        if self.server.as_ref().is_some_and(|server| server.id == id) {
            // Do not leave an editor for a revoked server open.
            if self.modal.as_ref().is_some_and(|modal| matches!(&modal.content,
                ModalContent::ServerSettings(_) | ModalContent::Layout(_) | ModalContent::RulesChannel)) {
                self.dismiss_modal_now(window, cx);
            }
            self.show_home(window, cx);
        }
        self.background.forget_server(id);
        self.server_cache.invalidate(id);
        self.servers.retain(|server| server.id != id);
        self.server_icons.remove(id);
        cx.notify();
    }
}
