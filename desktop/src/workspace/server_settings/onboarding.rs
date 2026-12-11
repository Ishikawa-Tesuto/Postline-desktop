//! Server Onboarding preferences (Patch 02B).
//!
//! Only the non-enforcing fields implemented by server Patch 02A are editable.
//! Requirements remain read-only until the admission, rules and applications
//! stages are ready. Modal sequence guards prevent responses from an old
//! server/settings window from modifying a newer one.
use crate::locale::tr;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, Window};
use gpui_component::{button::ButtonVariants, switch::Switch, Disableable, Selectable, Theme};
use postline_core::OnboardingSettingsPatch;

use super::ServerSettings;
use crate::workspace::{modals::ModalContent, Workspace};

const DAY: u64 = 86_400_000;

impl ServerSettings {
    pub(super) fn has_unsaved_onboarding(&self) -> bool {
        self.onboarding_original
            .as_ref()
            .zip(self.onboarding_edit.as_ref())
            .is_some_and(|(saved, edited)| !OnboardingSettingsPatch::between(saved, edited).is_empty())
    }
}

impl Workspace {
    pub(super) fn load_onboarding_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_onboarding() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending || settings.onboarding_loading || settings.has_unsaved_onboarding() {
            return;
        }
        let server_id = settings.original.id.clone();
        let sequence = modal.sequence;
        let server_revision = self.server_revision;
        settings.onboarding_loading = true;
        settings.onboarding_error = None;
        settings.onboarding_channel_picker = false;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.server_onboarding(&session, &server_id).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != server_revision {
                    return;
                }
                let Some(modal) = view.modal.as_mut().filter(|modal| modal.sequence == sequence) else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                settings.onboarding_loading = false;
                match result {
                    Ok(loaded) => {
                        settings.onboarding_edit = Some(loaded.clone());
                        settings.onboarding_original = Some(loaded);
                        settings.onboarding_error = None;
                    }
                    Err(error) => {
                        settings.onboarding_error = Some(crate::locale::tf!(
                            "onboarding.load_failed", error = error.to_string()
                        ));
                    }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn save_onboarding_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_onboarding() {
            return;
        }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else {
            return;
        };
        let ModalContent::ServerSettings(settings) = &mut modal.content else {
            return;
        };
        if settings.pending || !settings.onboarding_tab {
            return;
        }
        let (Some(original), Some(edited)) = (
            settings.onboarding_original.as_ref(), settings.onboarding_edit.as_ref()
        ) else {
            return;
        };
        let patch = OnboardingSettingsPatch::between(original, edited);
        if patch.is_empty() {
            settings.error = None;
            cx.notify();
            return;
        }
        let server_id = settings.original.id.clone();
        let sequence = modal.sequence;
        let server_revision = self.server_revision;
        settings.pending = true;
        settings.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.update_server_onboarding(&session, &server_id, &patch).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != server_revision {
                    return;
                }
                let Some(modal) = view.modal.as_mut().filter(|modal| modal.sequence == sequence) else {
                    return;
                };
                let ModalContent::ServerSettings(settings) = &mut modal.content else {
                    return;
                };
                settings.pending = false;
                match result {
                    Ok(saved) => {
                        settings.onboarding_original = Some(saved.clone());
                        settings.onboarding_edit = Some(saved);
                        settings.error = None;
                    }
                    Err(error) => {
                        settings.error = Some(if postline_core::auth_error_code(&error)
                            == Some("ONBOARDING_SETTINGS_CHANGED")
                        {
                            tr("onboarding.changed").to_owned()
                        } else {
                            crate::locale::tf!("onboarding.save_failed", error = error.to_string())
                        });
                    }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn onboarding_switch_row(
        &self,
        key: &'static str,
        label: &'static str,
        checked: bool,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_2()
            .child(div().flex_1().min_w(px(0.)).text_sm().child(label))
            .child(
                Switch::new(key)
                    .checked(checked)
                    .disabled(disabled)
                    .on_click(cx.listener(move |view, value, _, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_mut().map(|modal| &mut modal.content)
                        {
                            if !settings.pending && settings.onboarding_tab {
                                if let Some(edited) = settings.onboarding_edit.as_mut() {
                                    match key {
                                        "joinEvents" => edited.join_events = *value,
                                        "leaveEvents" => edited.leave_events = *value,
                                        "groupJoinEvents" => edited.group_join_events = *value,
                                        _ => return,
                                    }
                                    settings.error = None;
                                    cx.notify();
                                }
                            }
                        }
                    })),
            )
            .border_b_1()
            .border_color(colors.border)
    }

    pub(super) fn onboarding_settings_body(
        &self,
        settings: &ServerSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let pending = settings.pending || settings.onboarding_loading;
        let Some(edited) = settings.onboarding_edit.as_ref() else {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap_3()
                .child(super::super::modals::settings_page_intro(
                    tr("onboarding.title"), tr("onboarding.description"), cx
                ))
                .when(settings.onboarding_loading, |page| page.child(super::loading_cards(cx)))
                .children(settings.onboarding_error.as_ref().map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                }))
                .when(!settings.onboarding_loading, |page| page.child(
                    super::super::controls::labelled_action("reload-server-onboarding", tr("common.retry"))
                        .on_click(cx.listener(|view, _, window, cx| view.load_onboarding_settings(window, cx))),
                ))
                .into_any_element();
        };

        let selected_name = edited.system_channel_id.as_ref().map(|id| {
            self.channels.iter().find(|channel| &channel.id == id)
                .map(|channel| format!("# {}", channel.name))
                .unwrap_or_else(|| tr("onboarding.channel_unavailable").to_owned())
        }).unwrap_or_else(|| tr("onboarding.no_channel").to_owned());

        let channel_select = div()
            .w_full().flex().flex_col().gap_2()
            .child(super::super::controls::labelled_action(
                "onboarding-select-channel", selected_name
            ).disabled(pending).on_click(cx.listener(|view, _, _, cx| {
                if let Some(ModalContent::ServerSettings(settings)) =
                    view.modal.as_mut().map(|modal| &mut modal.content)
                {
                    settings.onboarding_channel_picker = !settings.onboarding_channel_picker;
                    cx.notify();
                }
            })))
            .when(settings.onboarding_channel_picker, |select| {
                let channel_options = std::iter::once((None, tr("onboarding.no_channel").to_owned()))
                    .chain(self.channels.iter().filter(|c| c.is_text())
                        .map(|c| (Some(c.id.clone()), format!("# {}", c.name))));
                select.child(
                    div().w_full().flex().flex_col().gap_1().border_1()
                        .border_color(colors.border).rounded(Theme::global(cx).radius).p_2()
                        .children(channel_options.enumerate().map(|(index, (id, title))| {
                            super::super::controls::navigation_row(("onboarding-channel", index), title)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(ModalContent::ServerSettings(settings)) =
                                        view.modal.as_mut().map(|modal| &mut modal.content)
                                    {
                                        if let Some(edit) = settings.onboarding_edit.as_mut() {
                                            edit.system_channel_id = id.clone();
                                            settings.onboarding_channel_picker = false;
                                            settings.error = None;
                                            cx.notify();
                                        }
                                    }
                                }))
                        }))
                )
            });

        let delay_options = [
            ("onboarding-delay-none", 0, tr("onboarding.delay_now")),
            ("onboarding-delay-one", DAY, tr("onboarding.delay_one")),
            ("onboarding-delay-seven", 7 * DAY, tr("onboarding.delay_seven")),
            ("onboarding-delay-thirty", 30 * DAY, tr("onboarding.delay_thirty")),
        ];
        let delay_controls = div().flex().flex_wrap().gap_2().children(
            delay_options.into_iter().map(|(key, delay, label)| {
                super::super::controls::labelled_action(key, label)
                    .ghost()
                    .selected(edited.reapply_delay_ms == delay)
                    .disabled(pending)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_mut().map(|modal| &mut modal.content)
                        {
                            if let Some(edit) = settings.onboarding_edit.as_mut() {
                                edit.reapply_delay_ms = delay;
                                settings.error = None;
                                cx.notify();
                            }
                        }
                    }))
            })
        );

        let known_delay = [0, DAY, 7 * DAY, 30 * DAY].contains(&edited.reapply_delay_ms);
        div()
            .w_full().min_w(px(0.)).flex().flex_col().gap_4()
            .child(super::super::modals::settings_page_intro(
                tr("onboarding.title"), tr("onboarding.description"), cx
            ))
            .child(super::super::modals::settings_card(
                tr("onboarding.events_title"), tr("onboarding.events_description"), cx
            )
                .child(self.onboarding_switch_row("joinEvents", tr("onboarding.join_events"),
                    edited.join_events, pending, cx))
                .child(self.onboarding_switch_row("leaveEvents", tr("onboarding.leave_events"),
                    edited.leave_events, pending, cx))
                .child(self.onboarding_switch_row("groupJoinEvents", tr("onboarding.group_join_events"),
                    edited.group_join_events, pending, cx))
                .child(div().flex().flex_col().gap_2().pt_2()
                    .child(div().text_sm().child(tr("onboarding.channel_title")))
                    .child(div().text_xs().text_color(colors.muted_foreground)
                        .child(tr("onboarding.channel_description")))
                    .child(channel_select)))
            .child(super::super::modals::settings_card(
                tr("onboarding.reapply_title"), tr("onboarding.reapply_description"), cx
            )
                .child(delay_controls)
                .when(!known_delay, |card| card.child(
                    div().text_xs().text_color(colors.muted_foreground)
                        .child(format!("{}: {} ms", tr("onboarding.delay_custom"), edited.reapply_delay_ms))
                )))
            .child(super::super::modals::settings_card(
                tr("onboarding.future_title"), tr("onboarding.future_description"), cx
            )
                .child(self.onboarding_switch_row("pending-rules", tr("onboarding.require_rules"),
                    edited.require_rules, true, cx))
                .child(self.onboarding_switch_row("pending-approval", tr("onboarding.require_approval"),
                    edited.require_approval, true, cx))
                .child(self.onboarding_switch_row("pending-questionnaire", tr("onboarding.questionnaire"),
                    edited.questionnaire_enabled, true, cx))
                .child(div().text_xs().text_color(colors.muted_foreground)
                    .child(tr("onboarding.unavailable"))))
            .when(self.owns_selected_server(), |page| page.child(
                self.official_invite_settings_body(settings, cx)
            ))
            .children(settings.onboarding_error.as_ref().map(|error| {
                div().text_sm().text_color(colors.danger).child(error.clone())
            }))
            .child(div().flex().flex_wrap().justify_end().gap_2().pt_1()
                .child(super::super::controls::labelled_action(
                    "reload-onboarding", tr("onboarding.reload")
                ).disabled(pending || settings.has_unsaved_onboarding()).on_click(cx.listener(|view, _, window, cx| {
                    view.load_onboarding_settings(window, cx)
                }))))
            .into_any_element()
    }
}
