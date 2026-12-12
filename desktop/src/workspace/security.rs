use crate::{accounts, locale::tr, navigation};
use crate::ui::controls::Button;
use chrono::{DateTime, Local};
use std::time::{Duration, Instant};
use gpui::prelude::*;
use gpui::{div, px, AppContext, Context, IntoElement, SharedString, Window};
use gpui_component::{
    button::ButtonVariants, input::InputState, tooltip::Tooltip, Disableable, Icon, IconName, Theme,
};
use postline_core::{auth_error_code, is_unauthorized, Server, Session, SessionDetails};

use super::{AuthMode, Workspace};

enum SignupOutcome {
    SignedIn(Session),
    VerifyEmail(bool),
    SignInManually,
}

fn auth_error_text(error: &anyhow::Error) -> String {
    match auth_error_code(error) {
        Some("bad_email") => tr("security.invalid_email_address").into(),
        Some("bad_username") => tr("security.username_must_be_3_24_letters_digits_or").into(),
        Some("bad_password") => tr("security.password_must_be_8_128_characters").into(),
        Some("email_taken") => tr("security.this_email_is_already_registered").into(),
        Some("username_taken") => tr("security.this_username_is_unavailable").into(),
        Some("bad_credentials") => tr("security.invalid_email_or_password").into(),
        Some("email_not_verified") => tr("security.verify_your_email_address_first").into(),
        Some("rate_limited") => tr("security.too_many_attempts_please_try_again_later").into(),
        Some("email_unavailable") => {
            tr("security.email_delivery_is_not_configured_on_the_server").into()
        }
        Some("email_delivery_failed") => tr("security.email_delivery_failed_please_retry").into(),
        Some("register_failed") => {
            tr("security.could_not_create_the_account_please_try_later").into()
        }
        _ => error.to_string(),
    }
}

#[derive(Default)]
pub(super) struct SecurityState {
    sessions: Vec<SessionDetails>,
    last_sessions_fetch: Option<Instant>,
    pub(super) loading: bool,
    saving: bool,
    pub(super) saved: bool,
    revoking: Option<String>,
    pub(super) error: Option<String>,
    pub(super) logout_pending: bool,
    pub(super) logout_error: Option<String>,
    // Only set while an un-migrated legacy credential is still in use.
    legacy_credential: bool,
}

impl Workspace {
    pub(super) fn set_auth_mode(&mut self, mode: AuthMode, cx: &mut Context<Self>) {
        if self.login_pending {
            return;
        }
        self.auth_mode = mode;
        self.notice = None;
        self.auth_info = None;
        cx.notify();
    }

    pub(super) fn sign_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending {
            return;
        }
        let email = self.email.read(cx).value().trim().to_owned();
        let username = self.username.read(cx).value().trim().to_owned();
        let password = self.password.read(cx).value().to_string();
        let confirmation = self.confirm_password.read(cx).value().to_string();
        let error = if !email.contains('@') || email.len() > 254 || !email.contains('.') {
            Some(tr("security.enter_a_valid_email_address"))
        } else if !(3..=24).contains(&username.chars().count())
            || !username
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
        {
            Some(tr("security.username_must_be_3_24_letters_digits_or"))
        } else if !(8..=128).contains(&password.chars().count()) {
            Some(tr("security.password_must_be_8_128_characters"))
        } else if password != confirmation {
            Some(tr("security.passwords_do_not_match"))
        } else {
            None
        };
        if let Some(error) = error {
            self.notice = Some(error.into());
            cx.notify();
            return;
        }
        drop(confirmation);
        self.password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("common.password"))
                .masked(true)
        });
        self.confirm_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("common.confirm_password"))
                .masked(true)
        });
        self.login_pending = true;
        self.notice = None;
        self.auth_info = None;
        cx.notify();

        let api = self.api.clone();
        let store_api = api.clone();
        let request = self.runtime.spawn(async move {
            let registration = api.register(&email, &username, &password).await?;
            if registration.verification_required {
                return Ok(SignupOutcome::VerifyEmail(registration.email_sent));
            }
            let session = match api.login(&email, &password).await {
                Ok(session) => session,
                Err(_) => return Ok(SignupOutcome::SignInManually),
            };
            drop(password);
            Ok(SignupOutcome::SignedIn(session))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from).and_then(|result| result);
            match result {
                Ok(SignupOutcome::SignedIn(session)) => {
                    let key = accounts::credential_key(&store_api, &session.user.id);
                    let write = cx.update(|_, cx| {
                        cx.write_credentials(&key, "session", session.refresh_token().as_bytes())
                    });
                    let stored = match write {
                        Ok(task) => task.await.is_ok(),
                        Err(_) => false,
                    };
                    // Never publish a saved account without a saved credential.
                    let saved = stored && accounts::remember(&store_api, &session.user)
                        .map_err(|error| eprintln!("Postline accounts: {error:#}"))
                        .is_ok();
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.open_session(session, Vec::new(), saved, window, cx);
                        view.refresh_server_list(window, cx);
                    });
                }
                Ok(SignupOutcome::VerifyEmail(sent)) => {
                    let _ = view.update_in(cx, |view, _, cx| {
                        view.login_pending = false;
                        view.auth_mode = AuthMode::VerifyEmail;
                        view.auth_info = Some(if sent {
                            tr("security.we_emailed_you_a_verification_link_after_verifying_sign_in_to_your_account")
                        } else {
                            tr("security.account_created_but_the_email_could_not_be_sent_please_try_resending_it")
                        }.into());
                        cx.notify();
                    });
                }
                Ok(SignupOutcome::SignInManually) => {
                    let _ = view.update_in(cx, |view, _, cx| {
                        view.login_pending = false;
                        view.auth_mode = AuthMode::SignIn;
                        view.auth_info = Some(tr("security.account_created_sign_in_with_your_email_and_password").into());
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = view.update_in(cx, |view, _, cx| {
                        view.login_pending = false;
                        view.notice = Some(auth_error_text(&error));
                        cx.notify();
                    });
                }
            }
        }).detach();
    }

    pub(super) fn resend_verification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending {
            return;
        }
        let email = self.email.read(cx).value().trim().to_owned();
        self.login_pending = true;
        self.notice = None;
        self.auth_info = None;
        cx.notify();
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.resend_verification(&email).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ =
                view.update_in(cx, |view, _, cx| {
                    view.login_pending = false;
                    match result {
                        Ok(()) => view.auth_info = Some(
                            tr("security.if_your_email_is_awaiting_verification_a_new_link_has_been_sent")
                            .into(),
                        ),
                        Err(error) => view.notice = Some(auth_error_text(&error)),
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    pub(super) fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending {
            return;
        }
        let email = self.email.read(cx).value().trim().to_owned();
        let password = self.password.read(cx).value().to_string();
        if email.is_empty() || password.is_empty() {
            self.notice = Some(tr("security.enter_your_email_and_password").into());
            cx.notify();
            return;
        }
        self.password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("common.password"))
                .masked(true)
        });
        self.login_pending = true;
        self.notice = None;
        self.auth_info = None;
        cx.notify();

        let api = self.api.clone();
        let store_api = api.clone();
        let request = self.runtime.spawn(async move {
            let session = api.login(&email, &password).await?;
            drop(password);
            match api.servers(&session).await {
                Ok(servers) => Ok((session, servers)),
                Err(error) => {
                    let _ = api.logout(&session).await;
                    Err(error)
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            match result {
                Ok((session, servers)) => {
                    let key = accounts::credential_key(&store_api, &session.user.id);
                    let write = cx.update(|_, cx| {
                        cx.write_credentials(&key, "session", session.refresh_token().as_bytes())
                    });
                    let stored = match write {
                        Ok(task) => task.await.is_ok(),
                        Err(_) => false,
                    };
                    let saved = stored && accounts::remember(&store_api, &session.user)
                        .map_err(|error| eprintln!("Postline accounts: {error:#}"))
                        .is_ok();
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.open_session(session, servers, saved, window, cx);
                    });
                }
                Err(error) => {
                    let _ = view.update_in(cx, |view, _, cx| {
                        view.login_pending = false;
                        view.notice = Some(auth_error_text(&error));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// Cache the Home projection for a later account switch without retaining
    /// the old Gateway, credentials or other account-scoped state.
    fn snapshot_home_for_switch(&self) -> Option<(String, super::home::HomeSnapshot)> {
        let session = self.session.as_ref()?;
        let snapshot = self.home.snapshot()?;
        Some((accounts::credential_key(&self.api, &session.user.id), snapshot))
    }

    fn remember_inactive_home(&mut self, entry: Option<(String, super::home::HomeSnapshot)>) {
        const MAX_INACTIVE_ACCOUNTS: usize = 3;
        if let Some((key, snapshot)) = entry {
            self.cached_account_homes.retain(|(id, _)| id != &key);
            self.cached_account_homes.push_back((key, snapshot));
            while self.cached_account_homes.len() > MAX_INACTIVE_ACCOUNTS {
                self.cached_account_homes.pop_front();
            }
        }
    }

    /// Remove a saved inactive identity from this device only. Never revoke
    /// the user's server-side session or touch any other account's credential.
    /// First delete the scoped keyring entry; if that fails, keep the registry
    /// entry intact and show an error rather than claiming successful removal.
    pub(super) fn remove_saved_account(
        &mut self,
        user_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.account_remove_pending.is_some()
            || self.account_remove_confirm.as_deref() != Some(user_id)
            || self.session.as_ref().is_some_and(|session| session.user.id == user_id)
            || !self.saved_accounts.iter().any(|entry| entry.user_id == user_id)
        {
            return;
        }
        let id = user_id.to_owned();
        let api = self.api.clone();
        let key = accounts::credential_key(&api, &id);
        let deletion = cx.delete_credentials(&key);
        let background = self.background.clone();
        let revision = self.account_revision;
        self.account_remove_pending = Some(id.clone());
        self.account_remove_error = None;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = deletion.await
                .map_err(|error| anyhow::anyhow!("Keyring deletion failed: {error}"))
                .and_then(|_| accounts::forget(&api, &id));
            if result.is_ok() {
                // Discard only the removed account's socket and cached data.
                background.forget_inactive(&api, &id);
                if let Err(error) = navigation::forget(&api, &id) {
                    eprintln!("Postline navigation: cannot forget removed account: {error:#}");
                }
            }
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision { return; }
                view.account_remove_pending = None;
                match result {
                    Ok(()) => {
                        view.account_remove_confirm = None;
                        view.account_remove_error = None;
                        let key = accounts::credential_key(&api, &id);
                        view.cached_account_homes.retain(|(stored, _)| stored != &key);
                        view.saved_accounts = accounts::list(&view.api).unwrap_or_default();
                    }
                    Err(error) => {
                        view.account_remove_error = Some(format!(
                            "{}: {error}", tr("accounts.remove_failed")
                        ));
                        eprintln!("Postline accounts: could not remove saved identity: {error:#}");
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    /// Switch accounts without server logout or deleting either account's
    /// refresh token. The background connection belongs to one active user.
    pub(super) fn switch_account(
        &mut self,
        user_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.login_pending || self.security.saving || self.security.logout_pending
            || self.account_remove_pending.is_some() {
            return;
        }
        self.account_remove_confirm = None;
        if self.session.as_ref().is_some_and(|active| active.user.id == user_id) {
            self.account_mini_open = false;
            cx.notify();
            return;
        }
        if self.session.is_some() && !self.security.saved {
            self.notice = Some(tr("accounts.save_before_switch").into());
            cx.notify();
            return;
        }
        if let Err(error) = accounts::choose(&self.api, user_id) {
            self.notice = Some(format!("{}: {error}", tr("accounts.switch_failed")));
            cx.notify();
            return;
        }
        let preserved = self.snapshot_home_for_switch();
        self.park_session_for_switch(window, cx);
        self.remember_inactive_home(preserved);
        self.account_add_mode = false;
        self.saved_accounts = accounts::list(&self.api).unwrap_or_default();
        self.auth_mode = AuthMode::SignIn;
        self.restore_login(window, cx);
    }

    /// Begin a new sign-in without revoking the previously active account.
    /// If the user closes the window while entering credentials, it must not
    /// silently auto-restore the previously selected account on reattachment.
    pub(super) fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending || self.security.saving || self.security.logout_pending
            || self.account_remove_pending.is_some() {
            return;
        }
        self.account_remove_confirm = None;
        if self.session.is_some() && !self.security.saved {
            self.notice = Some(tr("accounts.save_before_switch").into());
            cx.notify();
            return;
        }
        let preserved = self.snapshot_home_for_switch();
        self.park_session_for_switch(window, cx);
        self.remember_inactive_home(preserved);
        self.account_add_mode = true;
        self.saved_accounts = accounts::list(&self.api).unwrap_or_default();
        self.auth_mode = AuthMode::SignIn;
        self.login_pending = false;
        self.restore_pending = false;
        self.restore_retry = false;
        self.notice = None;
        self.auth_info = None;
        self.email.update(cx, |field, cx| field.set_value("", window, cx));
        self.password.update(cx, |field, cx| field.set_value("", window, cx));
        cx.notify();
    }

    /// Recreate a Window without re-authenticating or replacing the global
    /// Gateway session. The background account survives the old Workspace.
    pub(super) fn resume_or_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.background.session() else {
            if !self.account_add_mode {
                self.restore_login(window, cx);
            } else {
                self.restore_pending = false;
                cx.notify();
            }
            return;
        };
        self.login_pending = true;
        self.restore_pending = true;
        cx.notify();
        let api = self.background.api().unwrap_or_else(|| self.api.clone());
        self.api = api.clone();
        let already_saved = self.security.saved;
        let legacy_credential = self.security.legacy_credential;
        let request = self.runtime.spawn(async move {
            let servers = api.servers(&session).await;
            (session, servers)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.login_pending = false;
                view.restore_pending = false;
                match result {
                    Ok((session, Ok(servers))) => {
                        view.discard_startup_view(window, cx);
                        view.open_session(session, servers, already_saved, window, cx);
                        view.security.legacy_credential = legacy_credential;
                    }
                    Ok((session, Err(error))) => {
                        view.discard_startup_view(window, cx);
                        // An outage must not turn an existing in-memory account
                        // into a signed-out login screen just because the UI
                        // window was closed and reopened.
                        view.open_session(session, Vec::new(), already_saved, window, cx);
                        view.security.legacy_credential = legacy_credential;
                        view.notice = Some(format!("Не удалось загрузить серверы: {error}"));
                        cx.notify();
                    }
                    Err(_) => view.restore_login(window, cx),
                }
            });
        }).detach();
    }

    pub(super) fn restore_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_pending || self.session.is_some() {
            return;
        }
        let api = self.api.clone();
        // A damaged registry is NOT silently overwritten: it may be the only
        // reference to valid accounts in the keyring.
        let selected = match accounts::selected(&api) {
            Ok(record) => record,
            Err(error) => {
                self.restore_pending = false;
                self.restore_retry = true;
                self.notice = Some(format!("Postline account directory: {error:#}"));
                cx.notify();
                return;
            }
        };
        let legacy = selected.is_none();
        let key = selected.as_ref()
            .map(|record| accounts::credential_key(&api, &record.user_id))
            .unwrap_or_else(|| api.credential_key());
        let selected_user_id = selected.as_ref().map(|record| record.user_id.clone());
        let expected_user_id = selected_user_id.clone();
        let saved_destination = selected_user_id.as_deref()
            .and_then(|id| navigation::load(&api, id).ok().flatten())
            .and_then(|nav| nav.server_id.map(|id| (id, nav.channel_id)));
        self.restore_server_hint = saved_destination.is_some();
        // Only prefetch on a cold restore. Parked accounts already have their
        // own invalidation stream; don't race an account-switch replay.
        let startup_server = saved_destination.filter(|_| self.account_revision == 0
            && self.background.session().is_none());
        self.login_pending = true;
        self.restore_pending = true;
        self.restore_retry = false;
        self.notice = None;
        let runtime = self.runtime.clone();
        let restore_started = gpui::postline_perf::timer();
        let keyring_started = gpui::postline_perf::timer();
        let read = cx.read_credentials(&key);
        cx.spawn_in(window, async move |view, cx| {
            let credential = read.await;
            gpui::postline_perf::record_since("session.keyring_read", keyring_started);
            let prepared = match credential {
                Ok(Some((_, secret))) => match String::from_utf8(secret) {
                    Ok(secret) => runtime
                        .spawn({
                            let api = api.clone();
                            async move {
                                let refresh_started = gpui::postline_perf::timer();
                                let restored = api.restore_session(secret).await;
                                gpui::postline_perf::record_since("session.token_refresh", refresh_started);
                                let session = restored?;
                                if let Some(expected) = expected_user_id.as_deref() {
                                    anyhow::ensure!(
                                        session.user.id == expected,
                                        "Saved credential belongs to another Postline account"
                                    );
                                }
                                gpui::postline_perf::mark("startup.session_verified");
                                // Start the saved server's authorized layout alongside
                                // the server list; never wait for it before opening UI.
                                let startup_layout = startup_server.map(|(id, channel)| {
                                    gpui::postline_perf::mark("startup.layout_request_started");
                                    super::channel_layout::StartupLayoutRequest::start(
                                        api.clone(), session.clone(), id, channel,
                                    )
                                });
                                let servers = tokio::spawn({
                                    let api = api.clone();
                                    let session = session.clone();
                                    async move {
                                        let timer = gpui::postline_perf::timer();
                                        let result = api.servers(&session).await;
                                        gpui::postline_perf::record_since("session.server_list", timer);
                                        result
                                    }
                                });
                                let cached = tokio::task::spawn_blocking({
                                    let api = api.clone();
                                    let session = session.clone();
                                    move || super::startup_cache::load(&api, &session)
                                });
                                Ok(Some((session, servers, startup_layout, cached.await.ok().flatten())))
                            }
                        })
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result),
                    Err(_) => Err(anyhow::anyhow!(tr("security.invalid_keyring_entry"))),
                },
                Ok(None) => Ok(None),
                Err(_) => Err(anyhow::anyhow!(tr(
                    "security.the_system_keyring_is_unavailable"
                ))),
            };
            let result = match prepared {
                Ok(Some((session, servers, startup_layout, Some(cached)))) => {
                    let initial_servers = cached.servers.clone();
                    Ok(Some((session, initial_servers, startup_layout, Some(cached), Some(servers))))
                }
                Ok(Some((session, servers, startup_layout, None))) => {
                    servers.await.map_err(anyhow::Error::from).and_then(|result| result)
                        .map(|servers| Some((session, servers, startup_layout, None, None)))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            gpui::postline_perf::record_since("session.restore_request", restore_started);
            let ended = result.as_ref().err().is_some_and(is_unauthorized);
            let missing = matches!(&result, Ok(None));
            if ended || (missing && !legacy) {
                if let Ok(task) = cx.update(|_, cx| cx.delete_credentials(&key)) {
                    let _ = task.await;
                }
                if let Some(user_id) = &selected_user_id {
                    super::startup_cache::forget(&api, user_id);
                    if let Err(error) = accounts::forget(&api, user_id) {
                        eprintln!("Postline accounts: cannot forget invalid credential: {error:#}");
                    }
                }
            }
            let mut migrated = false;
            if legacy {
                if let Ok(Some((session, _, _, _, _))) = &result {
                    // Commit the new key and directory BEFORE deleting the old key.
                    let scoped_key = accounts::credential_key(&api, &session.user.id);
                    let wrote = match cx.update(|_, cx| {
                        cx.write_credentials(&scoped_key, "session", session.refresh_token().as_bytes())
                    }) {
                        Ok(task) => task.await.is_ok(),
                        Err(_) => false,
                    };
                    if wrote {
                        match accounts::remember(&api, &session.user) {
                            Ok(()) => {
                                if let Ok(task) = cx.update(|_, cx| cx.delete_credentials(&key)) {
                                    match task.await {
                                        Ok(()) => migrated = true,
                                        Err(error) => eprintln!("Postline accounts: legacy key cleanup failed: {error:?}"),
                                    }
                                }
                            }
                            Err(error) => eprintln!("Postline accounts: migration deferred: {error:#}"),
                        }
                    }
                }
            }
            let _ = view.update_in(cx, |view, window, cx| {
                view.login_pending = false;
                view.restore_pending = false;
                let verified_preview = result.as_ref().ok().and_then(Option::as_ref)
                    .is_some_and(|(session, _, _, cached, _)| cached.is_some() && view.startup_preview.as_ref()
                        .is_some_and(|preview| preview.belongs_to(session)));
                if !verified_preview {
                    view.discard_startup_view(window, cx);
                }
                view.startup_preview = None;
                view.saved_accounts = accounts::list(&view.api).unwrap_or_default();
                match result {
                    Ok(Some((session, servers, startup_layout, cached, refresh))) => {
                        view.startup_layout = startup_layout;
                        if let Some(cached) = cached {
                            if view.channel.is_none() {
                                view.startup_history = cached.chat;
                            }
                            if view.startup_user.is_none() {
                                if let Some(home) = cached.home {
                                    view.home.restore_snapshot(home);
                                    view.home.dms_from_disk = true;
                                }
                            }
                        }
                        view.open_session(session, servers, true, window, cx);
                        view.security.legacy_credential = legacy && !migrated;
                        if let Some(refresh) = refresh {
                            let account = view.account_revision;
                            let revision = view.server_list_revision;
                            cx.spawn_in(window, async move |view, cx| {
                                let Ok(Ok(servers)) = refresh.await else { return };
                                let _ = view.update_in(cx, |view, window, cx| {
                                    if view.account_revision == account && view.server_list_revision == revision {
                                        view.apply_server_list(servers, window, cx);
                                    }
                                });
                            }).detach();
                        }
                    }
                    Ok(None) if !legacy => {
                        view.notice = Some(tr("security.your_session_has_ended_sign_in_again").into());
                    }
                    Ok(None) => {}
                    Err(_) if ended => {
                        view.notice = Some(tr("security.your_session_has_ended_sign_in_again").into());
                    }
                    Err(error) => {
                        view.restore_retry = true;
                        view.notice = Some(crate::locale::tf!(
                            "security.could_not_restore_session",
                            error = error
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_session(
        &mut self,
        session: Session,
        servers: Vec<Server>,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _perf = gpui::postline_perf::span("session.open_ui");
        self.login_pending = false;
        self.restore_pending = false;
        self.restore_retry = false;
        self.notice = None;
        self.auth_info = None;
        self.auth_mode = AuthMode::SignIn;
        self.security = SecurityState {
            saved,
            ..Default::default()
        };
        self.account_settings = super::account_settings::AccountSettings::new(window, cx);
        self.saved_accounts = accounts::list(&self.api).unwrap_or_default();
        self.account_add_mode = false;
        let adopted_startup = self.startup_user.take().is_some();
        self.session = Some(session);
        self.sync_desktop_activity();
        self.load_account_avatar(self.session.as_ref().and_then(|session| session.user.avatar_url.clone()), cx);
        // Display the previous Home immediately when switching back to this
        // saved account. Always revalidate below: its Gateway was disconnected.
        if let Some(active) = self.session.as_ref() {
            let key = accounts::credential_key(&self.api, &active.user.id);
            if let Some(index) = self.cached_account_homes.iter().position(|(id, _)| id == &key) {
                if let Some((_, snapshot)) = self.cached_account_homes.remove(index) {
                    self.home.restore_snapshot(snapshot);
                }
            }
        }
        self.own_effective_presence = None;
        self.server_cache = Default::default();
        self.load_account_drafts();
        self.restore_local_attachment_previews(cx);
        self.start_global_presence(window, cx);
        self.restore_inactive_accounts(cx);
        for server in &servers {
            self.load_server_icon(server, cx);
        }
        self.servers = servers;
        // Restore the active server/chat first, rather than always fetching a
        // Home screen that the user did not leave open.
        let started = Instant::now();
        let navigation = match navigation::load(&self.api, &self.session.as_ref().unwrap().user.id) {
            Ok(state) => state,
            Err(error) => {
                eprintln!("Postline: cannot restore account navigation: {error:#}");
                None
            }
        };
        if let Some(navigation) = navigation {
            self.restore_navigation(navigation, window, cx);
        }
        if adopted_startup {
            gpui::postline_perf::mark("startup.cached_workspace_adopted");
            if let Some(channel) = self.channel.as_ref().map(|channel| channel.id.clone()) {
                self.restore_composer_draft(window, cx);
                let watcher = self.startup_layout.as_mut().and_then(|request| request.take_channel());
                self.start_channel_watcher(channel, watcher, window, cx);
            }
            if self.server.is_some() {
                self.reload_layout(None, window, cx);
                if self.server_banner.is_none() { self.load_server_banner(cx); }
                self.refresh_server_info(cx);
                self.refresh_server_members(cx);
            }
        }
        // If the server was removed, the saved selection changed, or navigation
        // couldn't be read, the speculative task is not used and is aborted.
        self.startup_layout = None;
        // A cached DM can be restored before the HTTP reconciliation finishes.
        if self.server.is_none() && !self.home.dms_from_disk {
            if let Some(dm) = self.pending_dm_restore.as_ref()
                .and_then(|id| self.home.find_dm(id)) {
                self.select_dm_restored(dm, window, cx);
            }
        }
        // Give the visible channel (or Home/DM restoration) a head start.
        // Home is still loaded immediately when it is the selected surface.
        // The fallback also covers rules, empty servers and network failures.
        self.startup_prefetch.begin(self.server.is_some());
        if !self.startup_prefetch.home_deferred() {
            self.refresh_home(window, cx);
        }
        let revision = self.account_revision;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            executor.timer(Duration::from_secs(5)).await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision == revision {
                    view.finish_startup_prefetch(window, cx);
                }
            });
        }).detach();
        self.start_home_refresh(window, cx);
        if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() {
            eprintln!("Postline perf: open_session navigation setup: {:?}", started.elapsed());
        }
        if let Some((user_id, identifier)) = self.pending_invite_after_switch.take() {
            if self.session.as_ref().is_some_and(|session| session.user.id == user_id) {
                self.open_server_action(super::ServerAction::Join, window, cx);
                self.server_entry.update(cx, |input, cx| input.set_value(identifier, window, cx));
                self.load_invite_preview(window, cx);
            } else {
                self.pending_invite_after_switch = Some((user_id, identifier));
            }
        }
        if let Some(identifier) = self.pending_external_invite.take() {
            self.open_external_invite(identifier, window, cx);
        }
        self.schedule_startup_checkpoint(cx);
        gpui::postline_perf::first_session();
        if !saved {
            self.notice = Some(
                tr("security.your_session_lasts_until_you_close_the_app_the_keyring_is_unavailable")
                .into(),
            );
        }
    }

    /// Connect all saved identities without ever opening another Window or
    /// changing the selected Workspace. The keyring task runs in GPUI, while
    /// session refresh and Gateway network I/O run on the Tokio runtime.
    pub(super) fn restore_inactive_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.session.as_ref() else { return; };
        for account in &self.saved_accounts {
            if account.user_id == current.user.id ||
                !self.background.start_restore(&self.api, &account.user_id)
            {
                continue;
            }
            let account_id = account.user_id.clone();
            let key = accounts::credential_key(&self.api, &account_id);
            let read = cx.read_credentials(&key);
            let api = self.api.clone();
            let background = self.background.clone();
            let runtime = self.runtime.clone();
            cx.spawn(async move |_, _| {
                let restored = match read.await {
                    Ok(Some((_, secret))) => match String::from_utf8(secret) {
                        Ok(token) => runtime.spawn({
                            let api = api.clone();
                            async move { api.restore_session(token).await }
                        }).await.ok().and_then(Result::ok),
                        Err(_) => None,
                    },
                    _ => None,
                };
                background.finish_restore(&api, &account_id);
                if let Some(session) = restored {
                    // Another window may have removed the account while the
                    // credential request was running. Never revive it.
                    if session.user.id == account_id && accounts::list(&api)
                        .ok().is_some_and(|entries| entries.iter()
                            .any(|entry| entry.user_id == account_id))
                    {
                        background.connect_inactive(api, session);
                    }
                }
            }).detach();
        }
    }

    fn save_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else { return; };
        if self.security.saved || self.security.saving || self.security.logout_pending {
            return;
        }
        self.security.saving = true;
        let api = self.api.clone();
        let user = session.user.clone();
        let key = accounts::credential_key(&api, &user.id);
        let legacy = self.security.legacy_credential;
        let write = cx.write_credentials(&key, "session", session.refresh_token().as_bytes());
        let revision = self.account_revision;
        cx.spawn_in(window, async move |view, cx| {
            let wrote = write.await.is_ok();
            let current = view.update_in(cx, |view, _, _| revision == view.account_revision)
                .unwrap_or(false);
            if !current {
                // Do not publish this obsolete token in the account directory.
                // Also do not delete the scoped key here: the user may already
                // have signed back into this same account in the meantime.
                return;
            }
            let saved = wrote && accounts::remember(&api, &user)
                .map_err(|error| eprintln!("Postline accounts: {error:#}"))
                .is_ok();
            let mut legacy_cleaned = !legacy;
            if saved && legacy {
                if let Ok(task) = cx.update(|_, cx| cx.delete_credentials(&api.credential_key())) {
                    match task.await {
                        Ok(()) => legacy_cleaned = true,
                        Err(error) => eprintln!("Postline accounts: legacy key cleanup failed: {error:?}"),
                    }
                }
            }
            let _ = view.update_in(cx, |view, _, cx| {
                if revision != view.account_revision { return; }
                view.security.saving = false;
                view.security.saved = saved;
                if saved { view.security.legacy_credential = !legacy_cleaned; }
                if !saved {
                    view.security.error = Some(tr("security.the_keyring_is_unavailable").into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        if self.security.logout_pending || self.security.saving { return; }
        self.security.logout_pending = true;
        self.security.logout_error = None;
        let api = self.api.clone();
        let user_id = session.user.id.clone();
        let key = accounts::credential_key(&api, &user_id);
        let legacy = self.security.legacy_credential;
        let request = self.runtime.spawn({
            let api = api.clone();
            async move { api.logout(&session).await }
        });
        let revision = self.account_revision;
        cx.spawn_in(window, async move |view, cx| {
            let revoked = matches!(request.await, Ok(Ok(())));
            let deleted = match cx.update(|_, cx| cx.delete_credentials(&key)) {
                Ok(task) => task.await.is_ok(),
                Err(_) => false,
            };
            let legacy_deleted = if legacy {
                match cx.update(|_, cx| cx.delete_credentials(&api.credential_key())) {
                    Ok(task) => task.await.is_ok(),
                    Err(_) => false,
                }
            } else { true };
            let success = revoked || (deleted && legacy_deleted);
            if success {
                if let Err(error) = accounts::forget(&api, &user_id) {
                    eprintln!("Postline accounts: could not update directory on logout: {error:#}");
                }
            }
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision { return; }
                view.security.logout_pending = false;
                if success {
                    let notice = (!revoked).then(|| {
                        tr("security.you_signed_out_the_server_did_not_confirm_that_the_session_ended")
                            .into()
                    });
                    view.clear_session(window, cx);
                    if let Err(error) = navigation::forget(&api, &user_id) {
                        eprintln!("Postline navigation: could not forget signed-out account: {error:#}");
                    }
                    view.notice = notice;
                } else {
                    view.security.logout_error = Some(
                        tr("security.could_not_end_the_session_try_signing_out_again").into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn invalidate_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.security.logout_pending || self.session.is_none() { return; }
        let user_id = self.session.as_ref().unwrap().user.id.clone();
        let legacy = self.security.legacy_credential;
        let saving = self.security.saving;
        self.clear_session(window, cx);
        super::startup_cache::forget(&self.api, &user_id);
        self.notice = Some(tr("security.your_session_has_ended_sign_in_again").into());
        self.login_pending = true;
        if !saving {
            self.clear_saved_session_for(user_id, legacy, window, cx);
        }
        cx.notify();
    }

    fn clear_saved_session_for(
        &mut self,
        user_id: String,
        legacy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let api = self.api.clone();
        let key = accounts::credential_key(&api, &user_id);
        let delete = cx.delete_credentials(&key);
        cx.spawn_in(window, async move |view, cx| {
            let _ = delete.await;
            if legacy {
                if let Ok(task) = cx.update(|_, cx| cx.delete_credentials(&api.credential_key())) {
                    let _ = task.await;
                }
            }
            if let Err(error) = accounts::forget(&api, &user_id) {
                eprintln!("Postline accounts: {error:#}");
            }
            let _ = view.update_in(cx, |view, _, cx| {
                if view.session.is_none() {
                    view.login_pending = false;
                    cx.notify();
                }
            });
        }).detach();
    }

    fn clear_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_session_internal(false, window, cx);
    }

    fn park_session_for_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_session_internal(true, window, cx);
    }

    fn clear_session_internal(&mut self, preserve_background: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.session.as_ref() {
            let key = accounts::credential_key(&self.api, &session.user.id);
            self.cached_account_homes.retain(|(id, _)| id != &key);
        }
        self.capture_composer_draft(cx);
        self.persist_navigation();
        self.flush_drafts();
        self.account_revision += 1;
        self.startup_checkpoint_pending = false;
        self.invite_cards = Default::default();
        self.marking_servers.clear();
        self.cancel_media_previews();
        self.startup_prefetch = Default::default();
        self.startup_layout = None;
        self.startup_history = None;
        self.startup_preview = None;
        self.restore_server_hint = false;
        self.title_history = Default::default();
        self.conversation_tabs.clear();
        self.primary_tab = None;
        self.active_chat_tab = 0;
        self.saved_channels.clear();
        self.saved_messages.clear();
        self.message_edits.clear();
        self.message_preview = None;
        self.read_state = Default::default();
        self.account_remove_confirm = None;
        self.account_remove_pending = None;
        self.account_remove_error = None;
        // Voice-room text and its watcher are account-scoped too. A floating
        // chat must never remain visible after switching identities.
        self.reset_floating_voice_chat(cx);
        self.reset_direct_calls(cx);
        self.voice.leave(None);
        self.sync_obs_voice();
        self.dock_reveal = Default::default();
        self.members_reveal = Default::default();
        self.clear_video_previews(cx);
        self.attachments = Default::default();
        self.dismiss_mini_profile_now(window, cx);
        self.dismiss_inbox_now(window, cx);
        self.inbox = super::inbox::Inbox::default();
        self.notifications = super::notifications::Notifications::default();
        self.reactions = Default::default();
        self.drafts.clear();
        self.outbox.clear();
        self.recent_sends.clear();
        self.draft_revision = 0;
        self.search.generation += 1;
        self.search.loading = false;
        self.search.searched = false;
        self.search.scope = super::search::SearchScope::Server;
        self.search.selected_author = None;
        self.search.quick_open = false;
        self.search.advanced_mode = false;
        self.search.exact = false;
        self.search.results.clear();
        self.search.next = None;
        self.search.applied = None;
        self.search.error = None;
        self.pending_message_jump = None;
        for input in [
            &self.search.query,
            &self.search.author,
            &self.search.channel_name,
            &self.search.from_date,
            &self.search.to_date,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.home = super::home::Home::new(window, cx);
        self.server_action_pending = false;
        self.delete_pending = false;
        self.dismiss_modal_now(window, cx);
        self.server_action_error = None;
        // Only detach and stop local connections; switching is NOT a server
        // logout, so the saved refresh token stays valid in the OS keyring.
        if preserve_background {
            self.background.park_account();
        } else {
            self.background.sign_out();
        }
        self.saved_accounts = accounts::list(&self.api).unwrap_or_default();
        self.presence_activity = None;
        self.presence_menu_open = false;
        self.account_mini_open = false;
        self.presence_pending = false;
        self.presence_mode = "online".into();
        self.own_effective_presence = None;
        self.session = None;
        self.sync_desktop_activity();
        self.restore_pending = false;
        self.embed_drafts.clear();
        self.embed_editor = None;
        self.security = SecurityState::default();
        self.account_settings = super::account_settings::AccountSettings::new(window, cx);
        self.account_avatar = None;
        self.account_mini_details = None;
        self.account_mini_banner = None;
        self.account_mini_loading = false;
        let old_images = std::mem::replace(&mut self.image_cache, super::people::new_cache());
        self.profile_cards.clear();
        self.server_profiles.clear();
        self.popup_outside_press = None;
        self.panel_drag = None;
        self.servers.clear();
        self.server_icons.clear();
        self.clear_server(window, cx);
        self.positions.clear();
        self.pending_dm_restore = None;
        self.server_cache = Default::default();
        // Old-account decoded images and atlas entries must not survive the
        // account switch. Late tasks can only populate the detached cache.
        cx.defer(move |cx| {
            let removed = old_images.lock().map(|mut cache| cache.clear()).unwrap_or_default();
            for image in removed { cx.drop_image(image, None); }
            cx.refresh_windows();
        });
    }

    pub(super) fn load_security_sessions(
        &mut self,
        show_error: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_security_sessions(None, show_error, window, cx);
    }

    fn update_security_sessions(
        &mut self,
        revoke: Option<String>,
        show_error: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.security.loading || self.security.logout_pending { return; }
        // Re-entering Settings should be instant. Explicit revocations always
        // bypass the TTL and refresh the authoritative session list.
        if revoke.is_none() && self.security.last_sessions_fetch
            .is_some_and(|at| at.elapsed() < Duration::from_secs(30)) { return; }
        self.security.loading = true;
        self.security.revoking = revoke.clone();
        if show_error {
            self.security.error = None;
        }
        let revision = self.account_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            if let Some(id) = revoke {
                api.revoke_session(&session, &id).await?;
            }
            api.sessions(&session).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision {
                    return;
                }
                view.security.loading = false;
                view.security.revoking = None;
                match result {
                    Ok(sessions) => {
                        view.security.sessions = sessions;
                        view.security.last_sessions_fetch = Some(Instant::now());
                        view.security.error = None;
                    }
                    Err(error) if is_unauthorized(&error) => view.invalidate_session(window, cx),
                    Err(error) if show_error => {
                        view.security.error =
                            Some(crate::locale::tf!("security.sessions", error = error))
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
        if show_error {
            cx.notify();
        }
    }

    pub(super) fn security_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let current = self.session.as_ref().map(|session| {
            self.security
                .sessions
                .iter()
                .find(|entry| entry.id == session.details.id)
                .unwrap_or(&session.details)
        });
        let others = self
            .security
            .sessions
            .iter()
            .filter(|session| current.is_none_or(|current| current.id != session.id));
        let has_other_devices = others.clone().next().is_some();
        let current_card = super::modals::settings_card(
            tr("security.current_device"),
            None,
            cx,
        )
        .children(current.map(|session| self.session_row(session, true, cx)))
        .flex_shrink_0()
        .max_h(px(180.));
        let other_card = super::modals::settings_card(
            tr("security.other_devices"),
            None,
            cx,
        )
        .when(self.security.loading, |card| {
            card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("security.loading_sessions")))
        })
        .when(!has_other_devices && !self.security.loading && self.security.error.is_none()
            && self.security.last_sessions_fetch.is_some(), |card| {
            card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("security.no_other_devices")))
        })
        .children(others.map(|session| self.session_row(session, false, cx)))
        .flex_shrink_0();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(current_card)
            .child(other_card)
            .children(self.security.error.iter().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("refresh-sessions")
                            .ghost()
                            .label(tr("common.refresh"))
                            .disabled(self.security.loading)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.load_security_sessions(true, window, cx)
                            })),
                    )
                    .when(!self.security.saved, |row| {
                        row.child(
                            Button::new("save-session")
                                .label(tr("security.remember_this_session"))
                                .disabled(self.security.saving || self.security.logout_pending)
                                .on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.save_session(window, cx)
                                    }),
                                ),
                        )
                    }),
            )
    }

    fn session_row(
        &self,
        session: &SessionDetails,
        current: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::server_icons::{action_icon, MOBILE, MONITOR};
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let id = session.id.clone();
        let pending = self.security.revoking.as_deref() == Some(&id);
        let (system, app, mobile) = device_name(session.user_agent.as_deref().unwrap_or(""));
        let ip = session.ip.as_deref().unwrap_or("—");
        let details = if current {
            ip.to_owned()
        } else {
            format!("{ip} · {}", session_activity(session.last_used_at))
        };
        let date = |timestamp| {
            DateTime::from_timestamp_millis(timestamp)
                .map(|time| {
                    crate::locale::date(
                        &time.with_timezone(&Local),
                        crate::locale::DateStyle::DateTime,
                    )
                })
                .unwrap_or_else(|| "—".into())
        };
        let times = format!(
            "{} · {}
{} · {}
{} · {}",
            tr("security.started"),
            date(session.created_at),
            tr("security.refreshed"),
            date(session.last_used_at),
            tr("security.expires"),
            date(session.expires_at)
        );
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_w(px(0.))
            .child(
                div()
                    .size(px(38.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(colors.sidebar)
                    .child(action_icon(if mobile { MOBILE } else { MONITOR }).size(px(19.))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("session-details-{id}")))
                    .tooltip(move |window, cx| Tooltip::new(times.clone()).build(window, cx))
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(system),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(format!("· {app}")),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(details),
                    ),
            )
            .when(!current, |row| {
                row.child(
                    Button::new(SharedString::from(format!("revoke-session-{id}")))
                        .ghost()
                        .flex_shrink_0()
                        .child(Icon::new(IconName::Close))
                        .tooltip(if pending {
                            tr("security.ending")
                        } else {
                            tr("security.end_session")
                        })
                        .disabled(self.security.loading || self.security.logout_pending)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.update_security_sessions(Some(id.clone()), true, window, cx)
                        })),
                )
            })
    }
}

fn device_name(agent: &str) -> (&'static str, &'static str, bool) {
    let agent = agent.to_ascii_lowercase();
    let (system, mobile) = if agent.contains("android") {
        ("Android", true)
    } else if ["iphone", "ipad", "ios"]
        .iter()
        .any(|name| agent.contains(name))
    {
        ("iOS", true)
    } else if agent.contains("windows") {
        ("Windows", false)
    } else if agent.contains("macintosh") || agent.contains("macos") {
        ("macOS", false)
    } else if agent.contains("linux") {
        ("Linux", false)
    } else {
        (tr("security.unknown_device"), false)
    };
    let app = if agent.contains("postline") {
        "Postline"
    } else if agent.contains("firefox") {
        "Firefox"
    } else if agent.contains("edg/") {
        "Edge"
    } else if agent.contains("chrome") || agent.contains("chromium") {
        "Chrome"
    } else if agent.contains("safari") {
        "Safari"
    } else {
        tr("security.client")
    };
    (system, app, mobile)
}

fn session_activity(timestamp: i64) -> String {
    let minutes = (chrono::Utc::now()
        .timestamp_millis()
        .saturating_sub(timestamp)
        / 60_000)
        .max(0);
    match minutes {
        0 => tr("security.just_now").into(),
        1..=59 => crate::locale::plural("security.minutes_ago", minutes as u64),
        60..=1439 => crate::locale::plural("security.hours_ago", (minutes / 60) as u64),
        _ => DateTime::from_timestamp_millis(timestamp)
            .map(|time| {
                crate::locale::date(&time.with_timezone(&Local), crate::locale::DateStyle::Date)
            })
            .unwrap_or_else(|| "—".into()),
    }
}
