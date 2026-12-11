use super::{
    controls,
    modals::{ModalContent, SettingsTab},
    Workspace,
};
use crate::{desktop_notifications::{self, Alert, Delivery}, locale::tr};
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
    loading: bool,
    choosing_override: bool,
    pub error: Option<String>,
    alert: Option<Alert>,
    pub revision: u64,
    seen: HashSet<u64>,
    order: VecDeque<u64>,
    last_alert: HashMap<String, Instant>,
}
pub(super) fn now_ms() -> i64 {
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
        self.notifications.loading = true;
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
                view.notifications.loading = false;
                if view.notifications.revision == revision {
                    match result {
                        Ok(Ok(preferences)) => {
                            view.background.update_notifications(preferences.clone());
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
                            view.background.update_notifications(preferences.clone());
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
        if event.message.is_system_membership() || event.message.author_id == session.user.id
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
        use super::history::HistoryView;
        let active = [HistoryView::Main, HistoryView::VoiceChat].into_iter().any(|view| {
            self.history_channel_id(view) == Some(event.message.channel_id.as_str())
                && self.reads_visible_history(view, window)
                && self.history(view).at_bottom
                && !self.history(view).finding_unread
                && !self.history(view).browsing_history()
        });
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
        let alert = Alert::new(&event, self.notifications.preferences.global.preview, &session.user.id);
        if desktop_notifications::uses_in_app_card(cx) && window.is_window_active() {
            let message_id = alert.message_id;
            let account = self.account_revision;
            self.notifications.alert = Some(alert);
            cx.notify();
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(desktop_notifications::LIFETIME).await;
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == account
                        && view.notifications.alert.as_ref().is_some_and(|alert| alert.message_id == message_id)
                    {
                        view.notifications.alert = None;
                        cx.notify();
                    }
                });
            }).detach();
        } else if let Some(delivery) = cx.try_global::<Delivery>() {
            let _ = delivery.0.try_send(alert);
        }
    }

    pub(crate) fn open_notification_alert(&mut self, alert: &Alert, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(|session| session.user.id == alert.account_id) {
            self.open_message_target(super::message_jump::MessageTarget::from_alert(alert), window, cx);
        }
    }

    pub(super) fn notification_layer(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let alert = self.notifications.alert.as_ref()?.clone();
        if self.presence_mode == "dnd" || !self.notifications.preferences.global.desktop {
            return None;
        }
        Some(div().absolute().bottom_4().right_4().left_4().flex().justify_end()
            .child(div().relative().w(px(360.)).max_w_full().occlude()
                .child(div().id("open-in-app-alert").cursor_pointer()
                    .child(desktop_notifications::card(&alert, cx))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.notifications.alert = None;
                        view.open_notification_alert(&alert, window, cx);
                        cx.notify();
                    })))
                .child(div().absolute().top_2().right_2()
                    .child(desktop_notifications::dismiss_button().on_click(cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.notifications.alert = None;
                        cx.notify();
                    })))))
            .into_any_element())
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
                        .child(if self.notifications.loading {
                            tr("common.loading")
                        } else {
                            tr("notifications.saving")
                        }),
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
                    None,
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
                    None,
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
                desktop_notifications::uses_in_app_card(cx).then(|| tr("notifications.wayland_delivery")),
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
                None,
                cx,
            )
            .child(
                Button::new("notification-add-override")
                    .label(tr(if self.notifications.choosing_override {
                        "common.cancel"
                    } else {
                        "notifications.add_override"
                    }))
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.notifications.choosing_override = !view.notifications.choosing_override;
                        cx.notify();
                    })),
            );
            if self.notifications.choosing_override {
                let targets = self.servers.iter().map(|server| Target {
                    scope: "servers", id: server.id.clone(), label: server.name.clone(),
                }).chain(self.channels.iter()
                    .map(|channel| Target::channel(channel.id.clone(), channel.name.clone(), false)))
                    .chain(self.home.direct_messages().iter().map(|dm| Target::channel(dm.id.clone(), dm.channel().name, true)));
                exceptions = exceptions.child(
                    div().flex().flex_col().gap_1().children(targets.map(|target| {
                        let scope = match target.scope {
                            "servers" => tr("notifications.server"),
                            "dms" => tr("common.conversation"),
                            _ => tr("common.channel"),
                        };
                        controls::navigation_row(
                            gpui::SharedString::from(format!("notification-add-{}-{}", target.scope, target.id)),
                            format!("{scope} · {}", target.label),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.notifications.choosing_override = false;
                            view.notifications.selected = Some(target.clone());
                            cx.notify();
                        }))
                    })),
                );
            }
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

