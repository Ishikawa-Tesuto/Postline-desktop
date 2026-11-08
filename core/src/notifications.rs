use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationMode {
    All,
    #[default]
    Mentions,
    None,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GlobalNotifications {
    pub desktop: bool,
    pub preview: bool,
    pub server_mode: NotificationMode,
    pub dm_mode: NotificationMode,
}
impl Default for GlobalNotifications {
    fn default() -> Self {
        Self {
            desktop: true,
            preview: true,
            server_mode: NotificationMode::Mentions,
            dm_mode: NotificationMode::All,
        }
    }
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationRule {
    pub mode: Option<NotificationMode>,
    pub muted_until: i64,
    pub label: String,
}
impl NotificationRule {
    pub fn muted(&self, now: i64) -> bool {
        self.muted_until == -1 || self.muted_until > now
    }
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct NotificationPreferences {
    pub revision: u64,
    pub global: GlobalNotifications,
    pub servers: HashMap<String, NotificationRule>,
    pub channels: HashMap<String, NotificationRule>,
    pub dms: HashMap<String, NotificationRule>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageNotification {
    pub message: crate::Message,
    pub server_id: Option<String>,
    pub channel_name: String,
    pub server_name: Option<String>,
    pub author_name: String,
    pub is_dm: bool,
    pub mentioned: bool,
}
impl NotificationPreferences {
    pub fn allows(&self, event: &MessageNotification, now: i64) -> bool {
        let server = event.server_id.as_ref().and_then(|id| self.servers.get(id));
        let local = if event.is_dm {
            self.dms.get(&event.message.channel_id)
        } else {
            self.channels.get(&event.message.channel_id)
        };
        if !self.global.desktop
            || local.is_some_and(|rule| rule.muted(now))
            || (!event.is_dm && server.is_some_and(|rule| rule.muted(now)))
        {
            return false;
        }
        let mode = local.and_then(|rule| rule.mode).unwrap_or_else(|| {
            if event.is_dm {
                self.global.dm_mode
            } else {
                server
                    .and_then(|rule| rule.mode)
                    .unwrap_or(self.global.server_mode)
            }
        });
        mode == NotificationMode::All || (mode == NotificationMode::Mentions && event.mentioned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event() -> MessageNotification {
        serde_json::from_value(serde_json::json!({"message":{"id":"1","channelId":"c","authorId":"u","content":"hi","kind":"text"},"serverId":"s","channelName":"general","serverName":"Server","authorName":"User","isDm":false,"mentioned":false})).unwrap()
    }
    #[test]
    fn policy_inherits_modes_but_server_mute_cannot_be_bypassed() {
        let mut preferences = NotificationPreferences::default();
        let mut event = event();
        assert!(!preferences.allows(&event, 100));
        event.mentioned = true;
        assert!(preferences.allows(&event, 100));
        preferences.servers.insert(
            "s".into(),
            NotificationRule {
                mode: Some(NotificationMode::None),
                ..Default::default()
            },
        );
        assert!(!preferences.allows(&event, 100));
        preferences.channels.insert(
            "c".into(),
            NotificationRule {
                mode: Some(NotificationMode::All),
                ..Default::default()
            },
        );
        assert!(preferences.allows(&event, 100));
        preferences.servers.get_mut("s").unwrap().muted_until = 200;
        assert!(!preferences.allows(&event, 100));
        assert!(preferences.allows(&event, 201));
        preferences.servers.get_mut("s").unwrap().muted_until = -1;
        assert!(!preferences.allows(&event, 201));
        event.is_dm = true;
        event.mentioned = false;
        assert!(preferences.allows(&event, 201));
        preferences.global.desktop = false;
        assert!(!preferences.allows(&event, 201));
    }
}
