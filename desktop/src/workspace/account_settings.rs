//! Account credentials editor. Profile appearance remains in the profile editor.
use super::Workspace;
use crate::{locale::tr, ui::controls::Button};
use chrono::{DateTime, Local};
use gpui::prelude::*;
use gpui::{div, AppContext, Context, Entity, IntoElement, Window};
use gpui_component::{button::ButtonVariants, input::{Input, InputState}, Disableable, Theme};
use postline_core::{auth_error_code, AccountInfo};
use serde_json::json;

const COOLDOWN_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccountForm {
    Username,
    Email,
    Password,
}

pub(super) struct AccountSettings {
    pub(super) data: Option<AccountInfo>,
    pub(super) loading: bool,
    pub(super) pending: bool,
    pub(super) error: Option<String>,
    pub(super) status: Option<String>,
    feedback_form: Option<AccountForm>,
    username: Entity<InputState>,
    email: Entity<InputState>,
    email_password: Entity<InputState>,
    old_password: Entity<InputState>,
    new_password: Entity<InputState>,
    repeat_password: Entity<InputState>,
}

impl AccountSettings {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let mut input = |placeholder: &'static str, secret: bool, cx: &mut Context<Workspace>| {
            cx.new(|cx| {
                let state = InputState::new(window, cx).placeholder(placeholder);
                if secret { state.masked(true) } else { state }
            })
        };
        Self {
            data: None,
            loading: false,
            pending: false,
            error: None,
            status: None,
            feedback_form: None,
            username: input(tr("app.username"), false, cx),
            email: input(tr("common.email"), false, cx),
            email_password: input(tr("common.password"), true, cx),
            old_password: input(tr("common.password"), true, cx),
            new_password: input(tr("common.password"), true, cx),
            repeat_password: input(tr("common.confirm_password"), true, cx),
        }
    }

    fn update(&mut self, info: AccountInfo, window: &mut Window, cx: &mut Context<Workspace>) {
        self.username.update(cx, |entry, cx| entry.set_value(info.username.clone(), window, cx));
        self.email.update(cx, |entry, cx| entry.set_value(info.email.clone().unwrap_or_default(), window, cx));
        self.data = Some(info);
    }
}

fn error_message(error: &anyhow::Error) -> String {
    match auth_error_code(error) {
        Some("bad_email") => tr("security.invalid_email_address").into(),
        Some("bad_username") => tr("security.username_must_be_3_24_letters_digits_or").into(),
        Some("username_taken") => tr("security.this_username_is_unavailable").into(),
        Some("email_taken") => tr("security.this_email_is_already_registered").into(),
        Some("bad_credentials") => tr("settings.account_wrong_password").into(),
        Some("username_cooldown") => tr("settings.account_username_cooldown").into(),
        Some("bad_password") => tr("security.password_must_be_8_128_characters").into(),
        _ => error.to_string(),
    }
}

impl Workspace {
    pub(super) fn load_account_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_settings.pending || self.account_settings.loading || self.session.is_none() {
            return;
        }
        if self.account_settings.data.is_some() { return; }
        let session = self.session.clone().expect("session checked");
        let api = self.api.clone();
        let account = self.account_revision;
        self.account_settings.loading = true;
        self.account_settings.feedback_form = None;
        self.account_settings.error = None;
        let request = self.runtime.spawn(async move { api.account_info(&session).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if account != view.account_revision { return; }
                view.account_settings.loading = false;
                match result {
                    Ok(Ok(info)) => view.account_settings.update(info, window, cx),
                    Ok(Err(error)) => view.account_settings.error = Some(error_message(&error)),
                    Err(error) => view.account_settings.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn save_account_username(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_settings.pending { return; }
        let Some(current) = &self.account_settings.data else { return; };
        let value = self.account_settings.username.read(cx).value().trim().to_owned();
        if value == current.username { return; }
        self.account_settings.feedback_form = Some(AccountForm::Username);
        self.account_settings.status = None;
        let now = chrono::Utc::now().timestamp_millis();
        if current.last_username_change_at.is_some_and(|at| at != current.created_at && at + COOLDOWN_MS > now) {
            self.account_settings.error = Some(tr("settings.account_username_cooldown").into());
            cx.notify();
            return;
        }
        self.update_account(json!({"username": value}), window, cx);
    }

    fn save_account_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_settings.pending { return; }
        let Some(current) = &self.account_settings.data else { return; };
        let email = self.account_settings.email.read(cx).value().trim().to_owned();
        if email.eq_ignore_ascii_case(current.email.as_deref().unwrap_or("")) { return; }
        self.account_settings.feedback_form = Some(AccountForm::Email);
        self.account_settings.status = None;
        if !email.contains('@') || email.len() > 254 {
            self.account_settings.error = Some(tr("security.invalid_email_address").into());
            cx.notify();
            return;
        }
        let password = self.account_settings.email_password.read(cx).value().to_string();
        if password.is_empty() {
            self.account_settings.error = Some(tr("settings.account_password_required").into());
            cx.notify();
            return;
        }
        self.update_account(json!({"email": email, "currentPassword": password}), window, cx);
    }

    fn update_account(&mut self, patch: serde_json::Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        self.account_settings.pending = true;
        self.account_settings.error = None;
        self.account_settings.status = None;
        let api = self.api.clone();
        let account = self.account_revision;
        let request = self.runtime.spawn(async move { api.update_account_credentials(&session, patch).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if account != view.account_revision { return; }
                view.account_settings.pending = false;
                match result {
                    Ok(Ok(info)) => {
                        if let Some(session) = &mut view.session {
                            session.user.username = info.username.clone();
                        }
                        // Keep the compact multi-account menu in sync with
                        // edits to the username.
                        if let Some(session) = &view.session {
                            if view.security.saved {
                                if let Err(error) = crate::accounts::remember(&view.api, &session.user) {
                                    eprintln!("Postline accounts: cannot update account label: {error:#}");
                                }
                                view.saved_accounts = crate::accounts::list(&view.api).unwrap_or_default();
                            }
                        }
                        view.account_settings.update(info, window, cx);
                        view.account_settings.email_password.update(cx, |entry, cx| entry.set_value("", window, cx));
                        view.account_settings.status = Some(tr("settings.account_saved").into());
                        // Profile caches include the public username.
                        view.account_mini_details = None;
                        view.profile_cards.clear();
                    }
                    Ok(Err(error)) => view.account_settings.error = Some(error_message(&error)),
                    Err(error) => view.account_settings.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn save_account_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_settings.pending { return; }
        let old = self.account_settings.old_password.read(cx).value().to_string();
        let new = self.account_settings.new_password.read(cx).value().to_string();
        let confirmation = self.account_settings.repeat_password.read(cx).value().to_string();
        self.account_settings.feedback_form = Some(AccountForm::Password);
        self.account_settings.status = None;
        if !(8..=128).contains(&new.chars().count()) {
            self.account_settings.error = Some(tr("security.password_must_be_8_128_characters").into());
            cx.notify(); return;
        }
        if new != confirmation {
            self.account_settings.error = Some(tr("security.passwords_do_not_match").into());
            cx.notify(); return;
        }
        if old.is_empty() {
            self.account_settings.error = Some(tr("settings.account_password_required").into());
            cx.notify(); return;
        }
        let Some(session) = self.session.clone() else { return; };
        self.account_settings.pending = true;
        self.account_settings.error = None;
        self.account_settings.status = None;
        let api = self.api.clone();
        let account = self.account_revision;
        let request = self.runtime.spawn(async move { api.change_account_password(&session, &old, &new).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if account != view.account_revision { return; }
                view.account_settings.pending = false;
                match result {
                    Ok(Ok(())) => {
                        // The server revoked every refresh token; never keep a stale session.
                        view.invalidate_session(window, cx);
                    }
                    Ok(Err(error)) => view.account_settings.error = Some(error_message(&error)),
                    Err(error) => view.account_settings.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn account_settings_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let state = &self.account_settings;
        let busy = state.pending || state.loading || state.data.is_none();
        let info = state.data.as_ref();
        let now = chrono::Utc::now().timestamp_millis();
        let next_change = info.and_then(|info| info.last_username_change_at
            .filter(|at| *at != info.created_at && *at + COOLDOWN_MS > now)
            .map(|at| at + COOLDOWN_MS));
        let username_hint = next_change
            .and_then(|timestamp| DateTime::from_timestamp_millis(timestamp))
            .map(|time| format!("{} {}", tr("settings.account_next_username_change"),
                crate::locale::date(&time.with_timezone(&Local), crate::locale::DateStyle::ShortDateTime)))
            .unwrap_or_else(|| tr("settings.account_username_limit").into());
        let username = info.map(|data| data.username.clone()).unwrap_or_default();
        let email = info.and_then(|data| data.email.clone()).unwrap_or_default();
        let feedback = |form| {
            div()
                .children(state.error.iter().filter(|_| state.feedback_form == form).map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                }))
                .children(state.status.iter().filter(|_| state.feedback_form == form).map(|status| {
                    div().text_sm().text_color(colors.success).child(status.clone())
                }))
        };
        div().w_full().min_w(gpui::px(0.)).flex().flex_col().gap_4()
            .when(state.loading, |body| body.child(div().text_sm().text_color(colors.muted_foreground)
                .child(tr("settings.account_loading"))))
            .when(state.data.is_none() && !state.loading, |body| body.child(
                Button::new("account-reload").label(tr("common.refresh"))
                    .on_click(cx.listener(|view, _, window, cx| view.load_account_settings(window, cx)))))
            .when(state.feedback_form.is_none() && state.error.is_some(), |body| body.child(feedback(None)))
            .child(super::modals::settings_card(tr("settings.account_username"), None, cx)
                .child(div().text_sm().child(username))
                .child(Input::new(&state.username).disabled(busy || next_change.is_some()))
                .child(div().text_xs().text_color(colors.muted_foreground).child(username_hint))
                .child(Button::new("account-save-username").label(tr("settings.account_change_username"))
                    .disabled(busy || next_change.is_some())
                    .on_click(cx.listener(|view, _, window, cx| view.save_account_username(window, cx))))
                .when(state.feedback_form == Some(AccountForm::Username), |card| {
                    card.child(feedback(Some(AccountForm::Username)))
                }))
            .child(super::modals::settings_card(tr("settings.account_email"), None, cx)
                .child(div().text_sm().text_color(colors.muted_foreground).child(email))
                .child(Input::new(&state.email).disabled(busy))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("settings.account_email_password_hint")))
                .child(Input::new(&state.email_password).disabled(busy))
                .child(Button::new("account-save-email").label(tr("settings.account_change_email"))
                    .disabled(busy).on_click(cx.listener(|view, _, window, cx| view.save_account_email(window, cx))))
                .when(state.feedback_form == Some(AccountForm::Email), |card| {
                    card.child(feedback(Some(AccountForm::Email)))
                }))
            .child(super::modals::settings_card(tr("settings.account_password"), tr("settings.account_password_hint"), cx)
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("settings.account_old_password")))
                .child(Input::new(&state.old_password).disabled(busy))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("settings.account_new_password")))
                .child(Input::new(&state.new_password).disabled(busy))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("settings.account_repeat_password")))
                .child(Input::new(&state.repeat_password).disabled(busy))
                .child(Button::new("account-save-password").label(tr("settings.account_change_password"))
                    .disabled(busy).on_click(cx.listener(|view, _, window, cx| view.save_account_password(window, cx))))
                .when(state.feedback_form == Some(AccountForm::Password), |card| {
                    card.child(feedback(Some(AccountForm::Password)))
                }))
            .child(super::modals::settings_card(tr("settings.current_session"), None, cx)
                .children(self.security.logout_error.iter().map(|error| div().text_sm()
                    .text_color(colors.danger).child(error.clone())))
                .child(Button::new("account-logout").danger().label(tr("settings.sign_out"))
                    .disabled(self.security.logout_pending)
                    .on_click(cx.listener(|view, _, window, cx| view.sign_out(window, cx)))))
    }
}
