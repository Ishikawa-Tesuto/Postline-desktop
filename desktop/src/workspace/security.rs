use crate::locale::tr;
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
    SignedIn(Session, Vec<Server>),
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
    saved: bool,
    revoking: Option<String>,
    pub(super) error: Option<String>,
    pub(super) logout_pending: bool,
    pub(super) logout_error: Option<String>,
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
        let key = api.credential_key();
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
            let servers = match api.servers(&session).await {
                Ok(servers) => servers,
                Err(_) => {
                    let _ = api.logout(&session).await;
                    return Ok(SignupOutcome::SignInManually);
                }
            };
            Ok(SignupOutcome::SignedIn(session, servers))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from).and_then(|result| result);
            match result {
                Ok(SignupOutcome::SignedIn(session, servers)) => {
                    let write = cx.update(|_, cx| {
                        cx.write_credentials(&key, "session", session.refresh_token().as_bytes())
                    });
                    let saved = match write {
                        Ok(task) => task.await.is_ok(),
                        Err(_) => false,
                    };
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.open_session(session, servers, saved, window, cx);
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
        let key = api.credential_key();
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
                    let write = cx.update(|_, cx| {
                        cx.write_credentials(&key, "session", session.refresh_token().as_bytes())
                    });
                    let saved = match write {
                        Ok(task) => task.await.is_ok(),
                        Err(_) => false,
                    };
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

    /// Recreate a Window without re-authenticating or replacing the global
    /// Gateway session. The background account survives the old Workspace.
    pub(super) fn resume_or_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.background.session() else {
            self.restore_login(window, cx);
            return;
        };
        self.login_pending = true;
        let api = self.background.api().unwrap_or_else(|| self.api.clone());
        self.api = api.clone();
        let request = self.runtime.spawn(async move {
            let servers = api.servers(&session).await;
            (session, servers)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.login_pending = false;
                match result {
                    Ok((session, Ok(servers))) => {
                        view.open_session(session, servers, true, window, cx);
                    }
                    Ok((session, Err(error))) => {
                        // An outage must not turn an existing in-memory account
                        // into a signed-out login screen just because the UI
                        // window was closed and reopened.
                        view.open_session(session, Vec::new(), true, window, cx);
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
        self.login_pending = true;
        self.restore_pending = true;
        self.restore_retry = false;
        self.notice = None;
        let api = self.api.clone();
        let runtime = self.runtime.clone();
        let key = api.credential_key();
        let read = cx.read_credentials(&key);
        cx.spawn_in(window, async move |view, cx| {
            let result = match read.await {
                Ok(Some((_, secret))) => match String::from_utf8(secret) {
                    Ok(secret) => runtime
                        .spawn(async move {
                            let session = api.restore_session(secret).await?;
                            let servers = api.servers(&session).await?;
                            Ok(Some((session, servers)))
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
            let ended = result.as_ref().err().is_some_and(is_unauthorized);
            if ended {
                if let Ok(task) = cx.update(|_, cx| cx.delete_credentials(&key)) {
                    let _ = task.await;
                }
            }
            let _ = view.update_in(cx, |view, window, cx| {
                view.login_pending = false;
                view.restore_pending = false;
                match result {
                    Ok(Some((session, servers))) => {
                        view.open_session(session, servers, true, window, cx)
                    }
                    Ok(None) => {}
                    Err(_) if ended => {
                        view.notice =
                            Some(tr("security.your_session_has_ended_sign_in_again").into())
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
        self.login_pending = false;
        self.restore_retry = false;
        self.notice = None;
        self.auth_info = None;
        self.auth_mode = AuthMode::SignIn;
        self.security = SecurityState {
            saved,
            ..Default::default()
        };
        self.account_settings = super::account_settings::AccountSettings::new(window, cx);
        self.load_account_avatar(session.user.avatar_url.clone(), cx);
        self.session = Some(session);
        self.own_effective_presence = None;
        self.server_cache = Default::default();
        self.load_account_drafts();
        self.start_global_presence(window, cx);
        for server in &servers {
            self.load_server_icon(server, cx);
        }
        self.servers = servers;
        self.prewarm_server_layouts(cx);
        self.show_home(window, cx);
        self.start_home_refresh(window, cx);
        if !saved {
            self.notice = Some(
                tr("security.your_session_lasts_until_you_close_the_app_the_keyring_is_unavailable")
                .into(),
            );
        }
    }

    fn save_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if self.security.saved || self.security.saving || self.security.logout_pending {
            return;
        }
        self.security.saving = true;
        let key = self.api.credential_key();
        let write = cx.write_credentials(&key, "session", session.refresh_token().as_bytes());
        let revision = self.account_revision;
        cx.spawn_in(window, async move |view, cx| {
            let saved = write.await.is_ok();
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision {
                    if view.session.is_none() && view.login_pending {
                        view.clear_saved_session(window, cx);
                    }
                    return;
                }
                view.security.saving = false;
                view.security.saved = saved;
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
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.security.logout_pending || self.security.saving {
            return;
        }
        self.security.logout_pending = true;
        self.security.logout_error = None;
        let api = self.api.clone();
        let key = api.credential_key();
        let request = self
            .runtime
            .spawn(async move { api.logout(&session).await });
        let revision = self.account_revision;
        cx.spawn_in(window, async move |view, cx| {
            let revoked = matches!(request.await, Ok(Ok(())));
            let deleted = match cx.update(|_, cx| cx.delete_credentials(&key)) {
                Ok(task) => task.await.is_ok(),
                Err(_) => return,
            };
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision {
                    return;
                }
                view.security.logout_pending = false;
                if revoked || deleted {
                    let notice = (!revoked).then(|| {
                        tr("security.you_signed_out_the_server_did_not_confirm_that_the_session_ended")
                        .into()
                    });
                    view.clear_session(window, cx);
                    view.notice = notice;
                } else {
                    view.security.logout_error = Some(
                        tr("security.could_not_end_the_session_try_signing_out_again")
                        .into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn invalidate_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.security.logout_pending || self.session.is_none() {
            return;
        }
        let saving = self.security.saving;
        self.clear_session(window, cx);
        self.notice = Some(tr("security.your_session_has_ended_sign_in_again").into());
        self.login_pending = true;
        if !saving {
            self.clear_saved_session(window, cx);
        }
        cx.notify();
    }

    fn clear_saved_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_pending = true;
        let delete = cx.delete_credentials(&self.api.credential_key());
        cx.spawn_in(window, async move |view, cx| {
            let _ = delete.await;
            let _ = view.update_in(cx, |view, _, cx| {
                view.login_pending = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_composer_draft(cx);
        self.flush_drafts();
        self.account_revision += 1;
        self.attachments = Default::default();
        self.dismiss_mini_profile_now(window, cx);
        self.dismiss_inbox_now(window, cx);
        self.inbox = super::inbox::Inbox::default();
        self.notifications = super::notifications::Notifications::default();
        self.drafts.clear();
        self.outbox.clear();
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
        self.search_jump_target = None;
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
        self.background.sign_out();
        self.presence_activity = None;
        self.presence_menu_open = false;
        self.account_mini_open = false;
        self.presence_pending = false;
        self.presence_mode = "online".into();
        self.own_effective_presence = None;
        self.session = None;
        self.embed_drafts.clear();
        self.embed_editor = None;
        self.security = SecurityState::default();
        self.account_settings = super::account_settings::AccountSettings::new(window, cx);
        self.account_avatar = None;
        self.account_mini_details = None;
        self.account_mini_banner = None;
        self.account_mini_loading = false;
        self.image_cache = super::people::new_cache();
        self.profile_cards.clear();
        self.panel_drag = None;
        self.servers.clear();
        self.server_icons.clear();
        self.clear_server(window, cx);
        self.server_cache = Default::default();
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
            tr("settings.sessions_hint"),
            cx,
        )
        .children(current.map(|session| self.session_row(session, true, cx)))
        .flex_shrink_0()
        .max_h(px(180.));
        let other_card = super::modals::settings_card(
            tr("security.other_devices"),
            tr("settings.sessions_hint"),
            cx,
        )
        .when(!has_other_devices, |card| {
            card.child(div().text_sm().text_color(colors.muted_foreground).child(
                if self.security.loading {
                    tr("security.loading_sessions")
                } else {
                    tr("security.no_other_devices")
                },
            ))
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
