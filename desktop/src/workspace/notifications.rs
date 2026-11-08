use super::{
    controls,
    modals::{ModalContent, SettingsTab},
    Workspace,
};
use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::{div, prelude::*, px, Context, IntoElement, Window};
use gpui_component::{button::ButtonVariants, Disableable, Theme};
use postline_core::{MessageNotification, NotificationMode, NotificationPreferences};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub(super) struct Target {
    pub scope: &'static str,
    pub id: String,
    pub label: String,
}
impl Target {
    pub(super) fn channel(id: String, label: String, dm: bool) -> Self {
        Self {
            scope: if dm { "dms" } else { "channels" },
            id,
            label,
        }
    }
}
#[derive(Default)]
pub(super) struct Notifications {
    pub preferences: NotificationPreferences,
    pub selected: Option<Target>,
    pub loaded: bool,
    pub pending: bool,
    pub error: Option<String>,
    pub delivery_error: Option<String>,
    pub revision: u64,
    seen: HashSet<u64>,
    order: VecDeque<u64>,
    last_alert: HashMap<String, Instant>,
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn mode_label(mode: NotificationMode) -> &'static str {
    match mode {
        NotificationMode::All => tr("notifications.all_messages"),
        NotificationMode::Mentions => tr("common.mentions"),
        NotificationMode::None => tr("notifications.nothing"),
    }
}
impl Workspace {
    pub(super) fn load_notifications(&mut self, cx: &mut Context<Self>) {
        if self.notifications.pending {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.notifications.pending = true;
        self.notifications.error = None;
        let account = self.account_revision;
        let revision = self.notifications.revision;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.notifications(&session).await });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                view.notifications.pending = false;
                if view.notifications.revision == revision {
                    match result {
                        Ok(Ok(preferences)) => {
                            view.notifications.preferences = preferences;
                            view.notifications.loaded = true;
                        }
                        Ok(Err(error)) => view.notifications.error = Some(error.to_string()),
                        Err(error) => view.notifications.error = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn save_notifications(
        &mut self,
        target: Option<Target>,
        mut changes: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if self.notifications.pending || !self.notifications.loaded {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if let Some(target) = &target {
            changes["label"] = json!(target.label.chars().take(50).collect::<String>());
        }
        self.notifications.pending = true;
        self.notifications.error = None;
        let account = self.account_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.update_notifications(
                &session,
                target.as_ref().map_or("global", |t| t.scope),
                target.as_ref().map(|t| t.id.as_str()),
                changes,
            )
            .await
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                view.notifications.pending = false;
                match result {
                    Ok(Ok(preferences)) => {
                        if preferences.revision >= view.notifications.preferences.revision {
                            view.notifications.preferences = preferences;
                        }
                        view.notifications.revision += 1;
                    }
                    Ok(Err(error)) => view.notifications.error = Some(error.to_string()),
                    Err(error) => view.notifications.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn open_notification_settings(
        &mut self,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notifications.selected = target;
        if !self.notifications.loaded {
            self.load_notifications(cx);
        }
        self.open_modal(
            ModalContent::Settings(SettingsTab::Notifications),
            window,
            cx,
        );
    }
    pub(super) fn show_server_notification_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.server.as_ref().map(|s| Target {
            scope: "servers",
            id: s.id.clone(),
            label: s.name.clone(),
        });
        self.open_notification_settings(target, window, cx);
    }
    pub(super) fn receive_notification(
        &mut self,
        event: MessageNotification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else {
            return;
        };
        if event.message.author_id == session.user.id
            || !self.notifications.seen.insert(event.message.id)
        {
            return;
        }
        self.notifications.order.push_back(event.message.id);
        if self.notifications.order.len() > 1024 {
            if let Some(id) = self.notifications.order.pop_front() {
                self.notifications.seen.remove(&id);
            }
        }
        let active = window.is_window_active()
            && self
                .channel
                .as_ref()
                .is_some_and(|c| c.id == event.message.channel_id)
            && self.history_at_bottom
            && !self.looking_at_history
            && self.modal.is_none();
        if active
            || self.presence_mode == "dnd"
            || !self.notifications.loaded
            || !self.notifications.preferences.allows(&event, now_ms())
        {
            return;
        }
        if self
            .notifications
            .last_alert
            .get(&event.message.channel_id)
            .is_some_and(|last| last.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.notifications
            .last_alert
            .retain(|_, time| time.elapsed() < Duration::from_secs(60));
        self.notifications
            .last_alert
            .insert(event.message.channel_id.clone(), Instant::now());
        let title = if event.is_dm {
            event.author_name.clone()
        } else {
            format!(
                "{} · #{}",
                event.server_name.as_deref().unwrap_or("Postline"),
                event.channel_name
            )
        };
        let body = if self.notifications.preferences.global.preview {
            let text = if event.message.content.trim().is_empty() {
                event
                    .message
                    .embeds
                    .first()
                    .and_then(|e| e.title.as_deref())
                    .unwrap_or(tr("notifications.new_attachment"))
                    .to_owned()
            } else {
                event.message.content.chars().take(240).collect()
            };
            if event.is_dm {
                text
            } else {
                format!("{}: {text}", event.author_name)
            }
        } else {
            tr("notifications.new_message").into()
        };
        let account = self.account_revision;
        let request = self
            .runtime
            .spawn_blocking(move || desktop_alert(&title, &body));
        cx.spawn(async move |view,cx| {
            let result=request.await;
            let _=view.update(cx,|view,cx| {
                if view.account_revision!=account { return; }
                view.notifications.delivery_error=match result { Ok(Ok(()))=>None,_=>Some(tr("notifications.could_not_display_a_notification_linux_requires_notify_send_libnotify_and_a").into()) };
                cx.notify();
            });
        }).detach();
    }
    pub(super) fn notifications_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let busy = self.notifications.pending || !self.notifications.loaded;
        let mut body = div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(tr("notifications.muting_keeps_messages_unread_do_not_disturb_suppresses_desktop_alerts")),
            )
            .children(
                self.notifications
                    .error
                    .iter()
                    .chain(self.notifications.delivery_error.iter())
                    .map(|error| div().text_sm().text_color(colors.danger).child(error.clone())),
            )
            .when(!self.notifications.loaded && !self.notifications.pending, |body| {
                body.child(
                    Button::new("notifications-retry")
                        .label(tr("common.retry"))
                        .on_click(cx.listener(|view, _, _, cx| view.load_notifications(cx))),
                )
            })
            .when(self.notifications.pending, |body| {
                body.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("notifications.saving_loading")),
                )
            });

        if let Some(target) = self.notifications.selected.clone() {
            let rule = match target.scope {
                "servers" => self.notifications.preferences.servers.get(&target.id),
                "dms" => self.notifications.preferences.dms.get(&target.id),
                _ => self.notifications.preferences.channels.get(&target.id),
            }
            .cloned()
            .unwrap_or_default();
            body = body.child(
                Button::new("notifications-global")
                    .ghost()
                    .label(tr("notifications.general_settings"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.notifications.selected = None;
                        cx.notify();
                    })),
            );

            let selected = rule.mode;
            let options = [
                None,
                Some(NotificationMode::All),
                Some(NotificationMode::Mentions),
                Some(NotificationMode::None),
            ];
            let mode_target = target.clone();
            body = body.child(
                super::modals::settings_card(
                    target.label.clone(),
                    tr("settings.notification_scope_hint"),
                    cx,
                )
                .child(controls::segmented_control(
                    "notification-scope-mode",
                    options.map(|mode| {
                        (mode.map_or(tr("common.default"), mode_label), mode == selected)
                    }),
                    cx,
                    |index, button| {
                        let target = mode_target.clone();
                        let mode = options[index];
                        button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                            view.save_notifications(Some(target.clone()), json!({"mode":mode}), cx)
                        }))
                    },
                )),
            );

            let now = now_ms();
            let until = rule.muted_until;
            body = body.child(
                super::modals::settings_card(
                    tr("notifications.mute_notifications"),
                    tr("settings.notification_scope_hint"),
                    cx,
                )
                .child(controls::segmented_control(
                    "notification-mute",
                    [
                        (tr("notifications.unmuted"), !rule.muted(now)),
                        (tr("notifications.15_min"), false),
                        (tr("notifications.1_hour"), false),
                        (tr("notifications.8_hours"), false),
                        (tr("notifications.until_enabled"), until == -1),
                    ],
                    cx,
                    |index, button| {
                        let target = target.clone();
                        button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                            let until = match index {
                                0 => 0,
                                1 => now_ms() + 900_000,
                                2 => now_ms() + 3_600_000,
                                3 => now_ms() + 8 * 3_600_000,
                                _ => -1,
                            };
                            view.save_notifications(
                                Some(target.clone()),
                                json!({"mutedUntil":until}),
                                cx,
                            );
                        }))
                    },
                ))
                .when(until > now, |card| {
                    card.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(format!(
                                "{} {}",
                                tr("notifications.until"),
                                chrono::DateTime::from_timestamp_millis(until)
                                    .map(|date| crate::locale::date(
                                        &date.with_timezone(&chrono::Local),
                                        crate::locale::DateStyle::ShortDateTime,
                                    ))
                                    .unwrap_or_default(),
                            )),
                    )
                }),
            );
        } else {
            let global = &self.notifications.preferences.global;
            let mut desktop = super::modals::settings_card(
                tr("settings.notification_delivery"),
                tr("settings.notification_delivery_hint"),
                cx,
            );
            for (id, label, key, checked) in [
                (
                    "notifications-desktop",
                    tr("notifications.desktop_notifications"),
                    "desktop",
                    global.desktop,
                ),
                (
                    "notifications-preview",
                    tr("notifications.show_message_preview"),
                    "preview",
                    global.preview,
                ),
            ] {
                desktop = desktop.child(
                    controls::switch_row(id, label, checked, cx)
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_notifications(None, json!({key:!checked}), cx)
                        })),
                );
            }
            body = body.child(desktop);

            let mut defaults = super::modals::settings_card(
                tr("settings.notification_defaults"),
                tr("settings.notification_defaults_hint"),
                cx,
            );
            for (id, label, key, selected) in [
                (
                    "notification-server-default",
                    tr("notifications.server_default"),
                    "serverMode",
                    global.server_mode,
                ),
                (
                    "notification-dm-default",
                    tr("notifications.dm_default"),
                    "dmMode",
                    global.dm_mode,
                ),
            ] {
                let modes = [
                    NotificationMode::All,
                    NotificationMode::Mentions,
                    NotificationMode::None,
                ];
                defaults = defaults
                    .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM).child(label))
                    .child(controls::segmented_control(
                        id,
                        modes.map(|mode| (mode_label(mode), mode == selected)),
                        cx,
                        |index, button| {
                            let mode = modes[index];
                            button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                                view.save_notifications(None, json!({key:mode}), cx)
                            }))
                        },
                    ));
            }
            body = body.child(defaults);

            let mut exceptions = super::modals::settings_card(
                tr("settings.notification_overrides"),
                tr("settings.notification_overrides_hint"),
                cx,
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(tr("notifications.set_overrides_from_the_server_menu_by_right_clicking_a_channel_or_dm_or_usi")),
            );
            let mut any_overrides = false;
            for (scope, label, rules) in [
                ("servers", tr("notifications.server"), &self.notifications.preferences.servers),
                ("channels", tr("common.channel"), &self.notifications.preferences.channels),
                ("dms", tr("common.conversation"), &self.notifications.preferences.dms),
            ] {
                let mut entries = rules
                    .iter()
                    .filter(|(_, rule)| rule.mode.is_some() || rule.muted(now_ms()))
                    .collect::<Vec<_>>();
                entries.sort_by(|a, b| a.1.label.cmp(&b.1.label).then(a.0.cmp(b.0)));
                for (id, rule) in entries {
                    any_overrides = true;
                    let target = Target {
                        scope,
                        id: id.clone(),
                        label: if rule.label.is_empty() {
                            format!("{label} · {id}")
                        } else {
                            rule.label.clone()
                        },
                    };
                    exceptions = exceptions.child(
                        controls::navigation_row(
                            gpui::SharedString::from(format!("notification-{scope}-{id}")),
                            format!("{label} · {}", target.label),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.notifications.selected = Some(target.clone());
                            cx.notify();
                        })),
                    );
                }
            }
            if !any_overrides {
                exceptions = exceptions.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(tr("settings.notification_no_overrides")),
                );
            }
            body = body.child(exceptions);
        }
        body
    }

}

fn desktop_alert(title: &str, body: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        // notify-send's body accepts markup; display messages as plain text.
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let mut child = Command::new("notify-send")
            .args([
                "--app-name=Postline",
                "--expire-time=5000",
                "--",
                title,
                &body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(std::io::Error::other(tr("notifications.service_failed")))
                };
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    tr("notifications.service_timed_out"),
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, body);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            tr("notifications.linux_required"),
        ))
    }
}
