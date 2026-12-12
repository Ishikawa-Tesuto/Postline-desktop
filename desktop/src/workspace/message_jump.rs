use std::sync::Arc;

use gpui::{Context, Window};
use postline_core::{Channel, SearchHit};

use crate::locale::tr;

use super::{history::HistoryView, Workspace};

#[derive(Clone)]
pub(super) struct MessageTarget {
    channel_id: String,
    message_id: u64,
    // None is an explicit direct or group conversation.
    server_id: Option<String>,
}

impl MessageTarget {
    pub(super) fn from_saved(saved: &crate::navigation::SavedMessage) -> Self {
        Self {
            channel_id: saved.conversation.channel_id.clone(),
            message_id: saved.id,
            server_id: saved.conversation.server_id.clone(),
        }
    }

    pub(super) fn from_hit(hit: &SearchHit) -> Option<Self> {
        let server_id = if hit.is_dm { None } else { Some(hit.server_id.clone()?) };
        Some(Self {
            channel_id: hit.message.channel_id.clone(),
            message_id: hit.message.id,
            server_id,
        })
    }

    pub(super) fn from_alert(alert: &crate::desktop_notifications::Alert) -> Self {
        Self {
            channel_id: alert.channel_id.clone(),
            message_id: alert.message_id,
            server_id: alert.server_id.clone(),
        }
    }

    fn matches(&self, server: Option<&str>, channel: Option<&str>) -> bool {
        self.server_id.as_deref() == server && Some(self.channel_id.as_str()) == channel
    }

    pub(super) fn destination(&self, channels: &[Channel]) -> Option<Channel> {
        let belongs_to_server = |channel: &&Channel| {
            channel.server_id.as_deref()
                .is_none_or(|server| Some(server) == self.server_id.as_deref())
        };
        let chat = channels.iter().filter(belongs_to_server)
            .find(|channel| channel.id == self.channel_id && !channel.is_voice() && !channel.is_rules())?;
        let room = channels.iter().filter(belongs_to_server)
            .find(|room| room.is_voice()
                && room.linked_text_channel_id.as_deref() == Some(chat.id.as_str()));
        let mut destination = room.unwrap_or(chat).clone();
        destination.server_id.clone_from(&self.server_id);
        Some(destination)
    }
}

pub(super) enum PendingMessageJump {
    ServerLayout(MessageTarget),
    DirectMessages(Arc<MessageTarget>),
    MainHistory(MessageTarget),
}

impl Workspace {
    pub(super) fn open_message_target(
        &mut self,
        target: MessageTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.quick_open = false;
        self.dismiss_inbox_now(window, cx);
        self.dismiss_modal_now(window, cx);
        self.pending_message_jump = None;
        if self.voice_chat.open && target.matches(
            self.voice_chat.server_id.as_deref(),
            self.voice_chat.channel_id.as_deref(),
        ) {
            self.jump_to_voice_chat_message(None, target.message_id, window, cx);
        } else if let Some(server_id) = target.server_id.clone() {
            self.resolve_server_message(target, &server_id, window, cx);
        } else if target.matches(self.current_server_id(), self.history_channel_id(HistoryView::Main)) {
            self.jump_to_main_message(target, cx);
        } else if let Some(dm) = self.home.find_dm(&target.channel_id) {
            self.select_dm(dm, window, cx);
            self.jump_to_main_message(target, cx);
        } else {
            self.resolve_message_dm(target, window, cx);
        }
        cx.notify();
    }

    fn current_server_id(&self) -> Option<&str> {
        self.server.as_ref().map(|server| server.id.as_str())
    }

    fn resolve_server_message(
        &mut self,
        target: MessageTarget,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_server_id() == Some(server_id) {
            if let Some(channel) = target.destination(&self.channels) {
                if !channel.is_voice() { self.record_channel_navigation(&channel); }
                self.open_resolved_server_message(target, channel, window, cx);
            } else {
                self.pending_message_jump = Some(PendingMessageJump::ServerLayout(target));
                self.reload_layout(None, window, cx);
            }
            return;
        }
        let Some(server) = self.servers.iter().find(|server| server.id == server_id).cloned() else {
            self.notice = Some(tr("search.server_not_found_in_your_list_refresh_servers").into());
            return;
        };
        // An already known voice chat can open over any conversation.
        let known_voice = self.server_cache.entries.get(server_id)
            .and_then(|cached| target.destination(&cached.channels))
            .filter(|channel| channel.is_voice());
        if let Some(room) = known_voice {
            self.jump_to_voice_chat_message(Some(room), target.message_id, window, cx);
            return;
        }
        self.record_title_navigation(super::title_navigation::Destination::Server {
            id: server.id.clone(), channel: Some(target.channel_id.clone()),
        });
        self.select_server_view(server, None, false, window, cx);
        self.pending_message_jump = Some(PendingMessageJump::ServerLayout(target));
    }

    fn resolve_message_dm(
        &mut self,
        target: MessageTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else { return; };
        let target = Arc::new(target);
        self.pending_message_jump = Some(PendingMessageJump::DirectMessages(target.clone()));
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move { api.direct_messages(&session).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != revision
                    || !matches!(&view.pending_message_jump,
                        Some(PendingMessageJump::DirectMessages(current)) if Arc::ptr_eq(current, &target))
                {
                    return;
                }
                view.pending_message_jump = None;
                match result {
                    Ok(Ok(dms)) => {
                        let dm = dms.iter().find(|dm| dm.id == target.channel_id).cloned();
                        view.home.replace_dms(dms);
                        if let Some(dm) = dm {
                            view.select_dm(dm, window, cx);
                            view.jump_to_main_message((*target).clone(), cx);
                        } else {
                            view.notice = Some(tr("search.conversation_is_no_longer_available").into());
                        }
                    }
                    Ok(Err(error)) => view.notice = Some(error.to_string()),
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_resolved_server_message(
        &mut self,
        target: MessageTarget,
        channel: Channel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if channel.is_voice() {
            self.jump_to_voice_chat_message(Some(channel), target.message_id, window, cx);
        } else {
            if self.history_channel_id(HistoryView::Main) != Some(target.channel_id.as_str()) {
                self.select_channel(channel, window, cx);
            }
            self.jump_to_main_message(target, cx);
        }
    }

    fn jump_to_main_message(&mut self, target: MessageTarget, cx: &mut Context<Self>) {
        if target.matches(self.current_server_id(), self.history_channel_id(HistoryView::Main)) {
            if self.live {
                self.jump_in_history(HistoryView::Main, target.message_id, cx);
            } else {
                self.pending_message_jump = Some(PendingMessageJump::MainHistory(target));
            }
        }
    }

    pub(super) fn take_layout_message_jump(&mut self) -> Option<MessageTarget> {
        let active = self.server.as_ref().map(|server| server.id.as_str());
        let jump = self.pending_message_jump.take_if(|pending| {
            matches!(pending, PendingMessageJump::ServerLayout(target)
                if target.server_id.as_deref() == active)
        });
        match jump {
            Some(PendingMessageJump::ServerLayout(target)) => Some(target),
            _ => None,
        }
    }

    pub(super) fn take_resolving_message_jump(&mut self) -> Option<PendingMessageJump> {
        self.pending_message_jump.take_if(|pending| {
            matches!(pending, PendingMessageJump::DirectMessages(_) | PendingMessageJump::ServerLayout(_))
        })
    }

    pub(super) fn remember_interrupted_main_jump(&mut self) {
        let (None, Some(message_id), Some(channel)) = (
            &self.pending_message_jump,
            self.history.pending_jump_target(),
            self.channel.as_ref(),
        ) else { return; };
        self.pending_message_jump = Some(PendingMessageJump::MainHistory(MessageTarget {
            channel_id: channel.id.clone(),
            message_id,
            server_id: self.current_server_id().map(str::to_owned),
        }));
    }

    pub(super) fn take_main_history_message_jump(&mut self) -> Option<u64> {
        let active = self.server.as_ref().map(|server| server.id.as_str());
        let channel = self.channel.as_ref().map(|channel| channel.id.as_str());
        let jump = self.pending_message_jump.take_if(|pending| {
            matches!(pending, PendingMessageJump::MainHistory(target) if target.matches(active, channel))
        });
        match jump {
            Some(PendingMessageJump::MainHistory(target)) => Some(target.message_id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn channel(id: &str, server: Option<&str>, kind: &str, link: Option<&str>) -> Channel {
        serde_json::from_value(json!({
            "id": id,
            "name": id,
            "serverId": server,
            "type": kind,
            "room": (kind == "voice").then_some(id),
            "linkedTextChannelId": link,
        }))
        .unwrap()
    }

    fn hit(server: Option<&str>, is_dm: bool) -> SearchHit {
        serde_json::from_value(json!({
            "message": { "id": "123", "channelId": "chat", "authorId": "user",
                         "content": "Text", "kind": "text" },
            "authorName": "User", "channelName": "Chat", "serverId": server, "isDm": is_dm,
        }))
        .unwrap()
    }

    #[test]
    fn server_and_direct_message_targets_require_their_exact_conversations() {
        let server = MessageTarget::from_hit(&hit(Some("origin"), false)).unwrap();
        assert!(server.matches(Some("origin"), Some("chat")));
        assert!(!server.matches(Some("main"), Some("chat")));
        assert!(!server.matches(Some("origin"), Some("different")));
        let dm = MessageTarget::from_hit(&hit(None, true)).unwrap();
        assert!(dm.matches(None, Some("chat")));
        assert!(!dm.matches(Some("origin"), Some("chat")));
        assert!(MessageTarget::from_hit(&hit(None, false)).is_none());
    }

    #[test]
    fn linked_message_uses_its_voice_room_and_retains_the_original_server() {
        let destination = MessageTarget::from_hit(&hit(Some("origin"), false)).unwrap()
            .destination(&[
                channel("other-room", Some("other"), "voice", Some("chat")),
                channel("room", None, "voice", Some("chat")),
                channel("chat", Some("origin"), "text", None),
            ]).unwrap();
        assert!(destination.is_voice());
        assert_eq!(destination.id, "room");
        assert_eq!(destination.server_id.as_deref(), Some("origin"));
    }

    #[test]
    fn only_a_visible_chat_on_the_target_server_resolves() {
        let target = MessageTarget::from_hit(&hit(Some("origin"), false)).unwrap();
        let room = channel("room", Some("origin"), "voice", Some("chat"));
        assert!(target.destination(&[room.clone()]).is_none());
        assert!(target.destination(&[room, channel("chat", Some("other"), "text", None)]).is_none());
        let text = target.destination(&[channel("chat", Some("origin"), "text", None)]).unwrap();
        assert!(text.is_text());
        assert!(target.destination(&[channel("chat", Some("origin"), "forum", None)]).is_some());
        assert!(target.destination(&[channel("chat", Some("origin"), "rules", None)]).is_none());
    }
}
