//! Special rules channel and invitation acknowledgement (Patch 04B).
//! These are not chat channels. Never subscribe to messages or fetch raw HTML.
use crate::locale::tr;
use gpui::prelude::*;
use gpui::{div, AnyElement, Context, Window};
use gpui_component::{switch::Switch, Disableable, Theme};

use super::{modals::ModalContent, Workspace};

impl Workspace {
    pub(super) fn open_rules_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.server.as_ref() else { return; };
        let server_id = server.id.clone();
        if self.session.is_none() || !self.channels.iter().any(|ch| ch.is_rules()) { return; }
        self.pending_message_jump = None;
        self.rules_channel_content = None;
        self.rules_channel_error = None;
        self.rules_channel_server_id = Some(server_id);
        self.rules_channel_loading = false;
        self.open_modal(ModalContent::RulesChannel, window, cx);
        self.load_rules_channel(window, cx);
    }

    fn load_rules_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rules_channel_loading { return; }
        let (Some(session), Some(server_id)) =
            (self.session.clone(), self.rules_channel_server_id.clone()) else { return; };
        if !matches!(self.modal.as_ref().map(|m| &m.content), Some(ModalContent::RulesChannel)) { return; }
        self.rules_channel_loading = true;
        self.rules_channel_error = None;
        let sequence = self.modal.as_ref().map(|m| m.sequence);
        let revision = self.server_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.server_rules(&session, &server_id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != revision || sequence != view.modal.as_ref().map(|m| m.sequence)
                    || !matches!(view.modal.as_ref().map(|m| &m.content), Some(ModalContent::RulesChannel)) {
                    return;
                }
                view.rules_channel_loading = false;
                match result {
                    Ok(Ok(item)) => { view.rules_channel_content = Some(item); view.rules_channel_error = None; },
                    Ok(Err(error)) => view.rules_channel_error = Some(error.to_string()),
                    Err(error) => view.rules_channel_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn rules_channel_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        div().w_full().flex().flex_col().gap_3()
            .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("rules.title")))
            .when(self.rules_channel_loading, |view| view.child(tr("common.loading")))
            .when_some(self.rules_channel_error.as_ref(), |view, error| view.child(
                div().text_sm().text_color(colors.danger).child(error.clone())))
            .when_some(self.rules_channel_content.as_ref(), |view, data| {
                if let Some(published) = data.published.as_ref() {
                    view.child(div().text_xs().text_color(colors.muted_foreground)
                        .child(format!("{} {}", tr("rules.published_version"), published.revision)))
                        .child(Self::rules_document_view(&published.document, cx))
                } else {
                    view.child(div().text_sm().child(tr("rules.not_published")))
                }
            })
            .child(super::controls::labelled_action("rules-channel-reload", tr("onboarding.reload"))
                .disabled(self.rules_channel_loading)
                .on_click(cx.listener(|view, _, window, cx| view.load_rules_channel(window, cx))))
            .into_any_element()
    }

    pub(super) fn load_invite_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_action_rules_loading || self.server_action_pending { return; }
        let (Some(session), Some(preview)) = (self.session.clone(), self.server_action_preview.as_ref()) else { return; };
        if !preview.requirements.rules.required { return; }
        let server_id = preview.server_id.clone();
        let identifier = self.server_entry.read(cx).value().trim().to_owned();
        let sequence = self.modal.as_ref().map(|m| m.sequence);
        let revision = self.account_revision;
        let expected_identifier = identifier.clone();
        self.server_action_rules_loading = true;
        self.server_action_rules_accepted = false;
        self.server_action_rules = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.invite_rules(&session, &identifier).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.account_revision != revision || sequence != view.modal.as_ref().map(|m| m.sequence)
                    || !view.server_action_preview.as_ref().is_some_and(|p| p.server_id == server_id)
                    || view.server_entry.read(cx).value().trim() != expected_identifier {
                    return;
                }
                view.server_action_rules_loading = false;
                match result {
                    Ok(Ok(rules)) => { view.server_action_rules = Some(rules); view.server_action_error = None; },
                    Ok(Err(error)) => view.server_action_error = Some(error.to_string()),
                    Err(error) => view.server_action_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn invite_rules_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        div().w_full().flex().flex_col().gap_2().p_2().border_1().border_color(colors.border)
            .rounded(Theme::global(cx).radius)
            .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
                .child(tr("rules.before_join")))
            .when(self.server_action_rules_loading, |view| view.child(tr("common.loading")))
            .when_some(self.server_action_rules.as_ref(), |view, rules| view
                .child(div().text_xs().text_color(colors.muted_foreground)
                    .child(format!("{}: {}", tr("rules.published_version"), rules.revision)))
                .child(Self::rules_document_view(&rules.document, cx)))
            .child(div().flex().items_center().justify_between().gap_2()
                .child(div().text_sm().child(tr("rules.agree")))
                .child(Switch::new("invite-rules-accept")
                    .checked(self.server_action_rules_accepted)
                    .disabled(self.server_action_rules_loading || self.server_action_pending
                        || self.server_action_rules.is_none())
                    .on_click(cx.listener(|view, accepted, _, cx| {
                        if view.server_action_rules.is_some() && !view.server_action_rules_loading {
                            view.server_action_rules_accepted = *accepted;
                            cx.notify();
                        }
                    }))))
            .when(self.server_action_rules.is_none() && !self.server_action_rules_loading, |view|
                view.child(super::controls::labelled_action("invite-rules-retry", tr("onboarding.reload"))
                    .disabled(self.server_action_pending)
                    .on_click(cx.listener(|view, _, window, cx| view.load_invite_rules(window, cx)))))
            .into_any_element()
    }
}
