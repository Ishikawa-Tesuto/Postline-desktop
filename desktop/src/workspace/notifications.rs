use super::{
    controls,
    modals::{ModalContent, SettingsTab},
    Workspace,
};
use crate::locale::tr;
use gpui::{div, prelude::*, Context, IntoElement, Window};
use gpui_component::{
    button::{Button, ButtonVariants},
    Disableable, Theme,
};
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
        NotificationMode::All => tr("Все сообщения", "All messages"),
        NotificationMode::Mentions => tr("Упоминания", "Mentions"),
        NotificationMode::None => tr("Ничего", "Nothing"),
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
    pub(super) fn show_current_notification_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .channel
            .as_ref()
            .map(|c| Target::channel(c.id.clone(), c.name.clone(), self.server.is_none()));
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
                    .unwrap_or(tr("Новое вложение", "New attachment"))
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
            tr("Новое сообщение", "New message").into()
        };
        let account = self.account_revision;
        let request = self
            .runtime
            .spawn_blocking(move || desktop_alert(&title, &body));
        cx.spawn(async move |view,cx| {
            let result=request.await;
            let _=view.update(cx,|view,cx| {
                if view.account_revision!=account { return; }
                view.notifications.delivery_error=match result { Ok(Ok(()))=>None,_=>Some(tr("Не удалось показать уведомление. На Linux нужен notify-send из libnotify и работающая служба уведомлений.","Could not display a notification. Linux requires notify-send (libnotify) and a running notification service.").into()) };
                cx.notify();
            });
        }).detach();
    }
    pub(super) fn notifications_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let busy = self.notifications.pending || !self.notifications.loaded;
        let mut body=div().flex().flex_col().gap_3()
            .child(div().text_sm().text_color(colors.muted_foreground).child(tr("Приглушение не помечает сообщения прочитанными. «Не беспокоить» отключает системные оповещения.","Muting keeps messages unread. Do Not Disturb suppresses desktop alerts.")))
            .children(self.notifications.error.iter().chain(self.notifications.delivery_error.iter()).map(|error| div().text_sm().text_color(colors.danger).child(error.clone())))
            .when(!self.notifications.loaded && !self.notifications.pending,|body| body.child(Button::new("notifications-retry").label(tr("Повторить", "Retry")).on_click(cx.listener(|view,_,_,cx| view.load_notifications(cx)))))
            .when(self.notifications.pending,|body| body.child(div().text_sm().text_color(colors.muted_foreground).child(tr("Сохранение / загрузка…", "Saving / loading…"))));
        if let Some(target) = self.notifications.selected.clone() {
            let rule = match target.scope {
                "servers" => self.notifications.preferences.servers.get(&target.id),
                "dms" => self.notifications.preferences.dms.get(&target.id),
                _ => self.notifications.preferences.channels.get(&target.id),
            }
            .cloned()
            .unwrap_or_default();
            body = body
                .child(
                    Button::new("notifications-global")
                        .ghost()
                        .label(tr("← Общие настройки", "← General settings"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.notifications.selected = None;
                            cx.notify();
                        })),
                )
                .child(div().text_lg().child(target.label.clone()));
            let selected = rule.mode;
            let options = [
                None,
                Some(NotificationMode::All),
                Some(NotificationMode::Mentions),
                Some(NotificationMode::None),
            ];
            let mode_target = target.clone();
            body = body.child(controls::segmented_control(
                "notification-scope-mode",
                options.map(|mode| {
                    (
                        mode.map_or(tr("По умолчанию", "Default"), mode_label),
                        mode == selected,
                    )
                }),
                cx,
                |index, button| {
                    let target = mode_target.clone();
                    let mode = options[index];
                    button
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_notifications(Some(target.clone()), json!({"mode":mode}), cx)
                        }))
                },
            ));
            let now = now_ms();
            let until = rule.muted_until;
            body = body
                .child(div().text_sm().child(if rule.muted(now) {
                    tr("Уведомления приглушены", "Notifications muted")
                } else {
                    tr("Приглушить уведомления", "Mute notifications")
                }))
                .child(controls::segmented_control(
                    "notification-mute",
                    [
                        (tr("Включены", "Unmuted"), !rule.muted(now)),
                        (tr("15 мин", "15 min"), false),
                        (tr("1 час", "1 hour"), false),
                        (tr("8 часов", "8 hours"), false),
                        (tr("До включения", "Until enabled"), until == -1),
                    ],
                    cx,
                    |index, button| {
                        let target = target.clone();
                        button
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let until = match index {
                                    0 => 0,
                                    1 => now_ms() + 900_000,
                                    2 => now_ms() + 3600_000,
                                    3 => now_ms() + 8 * 3600_000,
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
                .when(until > now, |body| {
                    body.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(format!(
                                "{} {}",
                                tr("До", "Until"),
                                chrono::DateTime::from_timestamp_millis(until)
                                    .map(|d| d
                                        .with_timezone(&chrono::Local)
                                        .format("%d.%m %H:%M")
                                        .to_string())
                                    .unwrap_or_default()
                            )),
                    )
                });
        } else {
            let global = &self.notifications.preferences.global;
            for (id, label, key, checked) in [
                (
                    "notifications-desktop",
                    tr("Системные уведомления", "Desktop notifications"),
                    "desktop",
                    global.desktop,
                ),
                (
                    "notifications-preview",
                    tr("Показывать текст сообщения", "Show message preview"),
                    "preview",
                    global.preview,
                ),
            ] {
                body = body.child(
                    controls::switch_row(id, label, checked, cx)
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.save_notifications(None, json!({key:!checked}), cx)
                        })),
                );
            }
            for (id, label, key, selected) in [
                (
                    "notification-server-default",
                    tr("Серверы по умолчанию", "Server default"),
                    "serverMode",
                    global.server_mode,
                ),
                (
                    "notification-dm-default",
                    tr("Личные сообщения по умолчанию", "DM default"),
                    "dmMode",
                    global.dm_mode,
                ),
            ] {
                let modes = [
                    NotificationMode::All,
                    NotificationMode::Mentions,
                    NotificationMode::None,
                ];
                body = body
                    .child(div().text_sm().child(label))
                    .child(controls::segmented_control(
                        id,
                        modes.map(|mode| (mode_label(mode), mode == selected)),
                        cx,
                        |index, button| {
                            let mode = modes[index];
                            button
                                .disabled(busy)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.save_notifications(None, json!({key:mode}), cx)
                                }))
                        },
                    ));
            }
            body=body.child(div().text_sm().text_color(colors.muted_foreground).child(tr("Исключения доступны в меню сервера, по ПКМ на канале или переписке и через колокольчик в шапке чата.","Set overrides from the server menu, by right-clicking a channel or DM, or using the bell in the chat header.")));
            for (scope, label, rules) in [
                (
                    "servers",
                    tr("Сервер", "Server"),
                    &self.notifications.preferences.servers,
                ),
                (
                    "channels",
                    tr("Канал", "Channel"),
                    &self.notifications.preferences.channels,
                ),
                (
                    "dms",
                    tr("Переписка", "Conversation"),
                    &self.notifications.preferences.dms,
                ),
            ] {
                let mut entries = rules
                    .iter()
                    .filter(|(_, r)| r.mode.is_some() || r.muted(now_ms()))
                    .collect::<Vec<_>>();
                entries.sort_by(|a, b| a.1.label.cmp(&b.1.label).then(a.0.cmp(b.0)));
                for (id, rule) in entries {
                    let target = Target {
                        scope,
                        id: id.clone(),
                        label: if rule.label.is_empty() {
                            format!("{label} · {id}")
                        } else {
                            rule.label.clone()
                        },
                    };
                    body = body.child(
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
                    Err(std::io::Error::other("notification service failed"))
                };
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "notification service timed out",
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
            "desktop notifications currently require Linux",
        ))
    }
}
