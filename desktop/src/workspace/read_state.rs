//! Account-scoped read receipts and unread navigation for both chat views.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{px, Bounds, Context, Pixels, Window};
use postline_core::Message;

use super::{history::HistoryView, Workspace};

#[derive(Default)]
pub(super) struct ReadState {
    channels: HashMap<String, Receipt>,
}

#[derive(Default)]
struct Receipt {
    confirmed: u64,
    in_flight: Option<u64>,
    queued: u64,
    retry_after: Option<Instant>,
}

impl ReadState {
    fn confirmed(&self, channel: &str) -> u64 {
        self.channels.get(channel).map_or(0, |entry| entry.confirmed)
    }

    fn should_observe(&self, channel: &str, id: u64) -> bool {
        self.channels.get(channel).is_none_or(|entry| {
            id > entry.confirmed.max(entry.in_flight.unwrap_or(0)).max(entry.queued)
                && entry.retry_after.is_none_or(|until| until <= Instant::now())
        })
    }

    fn enqueue(&mut self, channel: &str, id: u64) -> Option<u64> {
        if !self.should_observe(channel, id) {
            return None;
        }
        let entry = self.channels.entry(channel.to_owned()).or_default();
        if entry.in_flight.is_some() {
            entry.queued = entry.queued.max(id);
            return None;
        }
        entry.in_flight = Some(id);
        Some(id)
    }

    pub(super) fn confirm(&mut self, channel: &str, id: u64) {
        let entry = self.channels.entry(channel.to_owned()).or_default();
        entry.confirmed = entry.confirmed.max(id);
    }

    fn finish(&mut self, channel: &str, id: u64, success: bool) -> Option<u64> {
        let entry = self.channels.get_mut(channel)?;
        if entry.in_flight != Some(id) {
            return None;
        }
        entry.in_flight = None;
        let queued = std::mem::take(&mut entry.queued);
        if !success {
            // A failing request must not trigger another request on every paint.
            entry.retry_after = Some(Instant::now() + Duration::from_secs(2));
            return None;
        }
        entry.confirmed = entry.confirmed.max(id);
        (queued > entry.confirmed).then_some(queued)
    }
}

pub(super) fn parse_read_id(id: Option<&str>) -> u64 {
    id.and_then(|id| id.parse().ok()).unwrap_or(0)
}

/// Require a meaningful part of the row to be visible in the content mask,
/// including when a floating panel has been dragged partly below the window.
pub(super) fn row_is_readable(row: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    let visible = row.intersect(&viewport);
    visible.size.height >= row.size.height.min(px(16.0))
        && visible.size.height > px(0.0)
        && visible.size.width >= row.size.width.min(px(48.0))
        && visible.size.width > px(0.0)
}

#[derive(PartialEq, Eq, Debug)]
enum UnreadLocation {
    OlderPage,
    Row(usize),
    None,
}

fn locate_unread(items: &[Message], has_older: bool, after: u64, me: &str) -> UnreadLocation {
    let Some(first) = items.first() else { return UnreadLocation::None; };
    if has_older && first.id > after {
        return UnreadLocation::OlderPage;
    }
    let start = items.partition_point(|message| message.id <= after);
    items[start..]
        .iter()
        .position(|message| !message.is_system_membership() && message.author_id != me)
        .map_or(UnreadLocation::None, |offset| UnreadLocation::Row(start + offset))
}

impl Workspace {
    pub(super) fn mark_dm_conversation_read(&mut self, channel: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        let revision = self.account_revision;
        let api = self.api.clone();
        let request_channel = channel.clone();
        let task = self.runtime.spawn(async move {
            let page = api.history(&session, &request_channel, None).await?;
            Ok::<_, anyhow::Error>(page.items.iter().map(|message| message.id).max())
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision { return; }
                match result {
                    Ok(Ok(Some(id))) => {
                        if let Some(id) = view.read_state.enqueue(&channel, id) {
                            view.send_read_receipt(channel, id, cx);
                        }
                    }
                    Ok(Ok(None)) => view.refresh_inbox_badges(cx),
                    _ => view.notice = Some(crate::locale::tr("home.mark_read_failed").to_owned()),
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn mark_server_read(&mut self, server: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        if !self.marking_servers.insert(server.clone()) { return; }
        let revision = self.account_revision;
        let api = self.api.clone();
        let request_server = server.clone();
        let task = self.runtime.spawn(async move {
            let channels = api.channels(&session, &request_server).await?;
            let mut ids = Vec::new();
            let mut failed = false;
            for channel in channels.into_iter().filter(|ch| ch.is_text() && ch.unread_count > 0) {
                match api.history(&session, &channel.id, None).await {
                    Ok(history) => {
                        if let Some(id) = history.items.iter().map(|msg| msg.id).max() {
                            ids.push((channel.id, id));
                        }
                    }
                    Err(_) => failed = true,
                }
            }
            Ok::<_, anyhow::Error>((ids, failed))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision { return; }
                view.marking_servers.remove(&server);
                match result {
                    Ok(Ok((ids, failed))) => {
                        for (channel, id) in ids {
                            if let Some(id) = view.read_state.enqueue(&channel, id) {
                                view.send_read_receipt(channel, id, cx);
                            }
                        }
                        if failed { view.notice = Some(crate::locale::tr("servers.mark_read_partial").to_owned()); }
                    }
                    _ => view.notice = Some(crate::locale::tr("servers.mark_read_partial").to_owned()),
                }
                cx.notify();
            });
        }).detach();
    }
    fn read_channel_config(&self, view: HistoryView) -> Option<&postline_core::Channel> {
        let id = self.history_channel_id(view)?;
        match view {
            HistoryView::Main => self.channel.as_ref(),
            HistoryView::VoiceChat => self.channel_config(id, self.voice_chat.server_id.as_deref()),
        }
    }

    pub(super) fn known_read_id(&self, view: HistoryView) -> u64 {
        let Some(channel) = self.history_channel_id(view) else { return 0; };
        let snapshot = self.read_channel_config(view)
            .map_or(0, |config| parse_read_id(config.last_read_message_id.as_deref()));
        snapshot.max(self.read_state.confirmed(channel))
    }

    pub(super) fn unread_divider(&self, view: HistoryView) -> Option<u64> {
        let history = self.history(view);
        if history.browsing_history() {
            return None;
        }
        if let Some(id) = history.unread_divider {
            return Some(id);
        }
        let me = &self.session.as_ref()?.user.id;
        let items = history.timeline.items();
        match locate_unread(items, history.has_older(), self.known_read_id(view), me) {
            UnreadLocation::Row(index) => Some(items[index].id),
            _ => None,
        }
    }

    pub(super) fn jump_to_unread_on_open(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let Some(me) = self.session.as_ref().map(|session| session.user.id.as_str()) else { return; };
        let after = self.known_read_id(view);
        let recent_unread = self.history(view).timeline.items().iter().rev()
            .take_while(|message| message.id > after)
            .any(|message| !message.is_system_membership() && message.author_id != me);
        let has_unread = recent_unread || self.read_channel_config(view)
            .is_some_and(|channel| channel.unread_count > 0);
        if has_unread {
            self.go_to_first_unread(view, cx);
        }
    }

    pub(super) fn go_to_first_unread(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let Some(me) = self.session.as_ref().map(|session| session.user.id.as_str()) else { return; };
        let history = self.history(view);
        let location = locate_unread(history.timeline.items(), history.has_older(), self.known_read_id(view), me);
        let history = self.history_mut(view);
        history.finding_unread = location == UnreadLocation::OlderPage;
        match location {
            UnreadLocation::OlderPage => self.load_older(view, cx),
            UnreadLocation::Row(index) => {
                let id = history.timeline.items()[index].id;
                history.unread_divider = Some(id);
                history.at_bottom = false;
                history.refresh_row(index);
                history.scroll_to_message(index, px(0.0));
                cx.notify();
            }
            UnreadLocation::None => {}
        }
    }

    pub(super) fn reads_visible_history(&self, view: HistoryView, window: &Window) -> bool {
        if !window.is_window_active()
            || self.session.is_none()
            || self.modal.is_some()
            || self.image_viewer.is_some()
            || self.media_player.as_ref().is_some_and(|open| open.expanded)
            || self.layout_editor.editing()
            || self.inbox.visible()
            || self.search.quick_open
        {
            return false;
        }
        match view {
            HistoryView::Main => self.live
                && self.channel.as_ref().is_some_and(|channel| self.voice_room_for_chat(&channel.id).is_none()),
            HistoryView::VoiceChat => self.voice_chat.open && self.voice_chat.live,
        }
    }

    pub(super) fn should_record_visible_read(&self, view: HistoryView, id: u64) -> bool {
        let history = self.history(view);
        !history.browsing_history() && !history.finding_unread && id > self.known_read_id(view)
            && self.history_channel_id(view).is_some_and(|channel| self.read_state.should_observe(channel, id))
    }

    pub(super) fn record_visible_read(&mut self, view: HistoryView, id: u64, cx: &mut Context<Self>) {
        if !self.should_record_visible_read(view, id) {
            return;
        }
        let Some(channel) = self.history_channel_id(view).map(str::to_owned) else { return; };
        if let Some(id) = self.read_state.enqueue(&channel, id) {
            self.send_read_receipt(channel, id, cx);
        }
    }

    fn send_read_receipt(&mut self, channel: String, id: u64, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        let revision = self.account_revision;
        let api = self.api.clone();
        let request_channel = channel.clone();
        let task = self.runtime.spawn(async move { api.mark_read(&session, &request_channel, id).await });
        cx.spawn(async move |view, cx| {
            let success = matches!(task.await, Ok(Ok(())));
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return;
                }
                let next = view.read_state.finish(&channel, id, success);
                if success {
                    view.apply_inbox_read(&channel, id, cx);
                    // The server counts messages outside the loaded viewport too.
                    view.refresh_inbox_badges(cx);
                }
                if let Some(next) = next {
                    if let Some(next) = view.read_state.enqueue(&channel, next) {
                        view.send_read_receipt(channel, next, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn preserve_layout_read_progress(&self, channels: &mut [postline_core::Channel]) {
        let previous: HashMap<_, _> = self.channels.iter().map(|channel| (channel.id.as_str(), channel)).collect();
        for channel in channels {
            let old = previous.get(channel.id.as_str());
            let old_read = old.map_or(0, |old| parse_read_id(old.last_read_message_id.as_deref()));
            let confirmed = old_read.max(self.read_state.confirmed(&channel.id));
            if parse_read_id(channel.last_read_message_id.as_deref()) < confirmed {
                channel.last_read_message_id = Some(confirmed.to_string());
                if let Some(remaining) = self.locally_remaining_unread(&channel.id, confirmed) {
                    channel.unread_count = remaining;
                } else if let Some(old) = old {
                    channel.unread_count = old.unread_count;
                }
            }
        }
    }

    pub(super) fn locally_remaining_unread(&self, channel: &str, after: u64) -> Option<u64> {
        let me = &self.session.as_ref()?.user.id;
        [HistoryView::VoiceChat, HistoryView::Main].into_iter().find_map(|view| {
            let live = match view {
                HistoryView::Main => self.live,
                HistoryView::VoiceChat => self.voice_chat.live,
            };
            if !live || self.history_channel_id(view) != Some(channel) {
                return None;
            }
            let history = self.history(view);
            if history.browsing_history() || history.timeline.items().is_empty() {
                return None;
            }
            let items = history.timeline.items();
            if history.has_older() && items[0].id > after {
                return None;
            }
            Some(items.iter().rev().take_while(|message| message.id > after)
                .filter(|message| !message.is_system_membership() && message.author_id != *me).count() as u64)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn message(id: u64, author: &str) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": id.to_string(), "channelId": "chat", "authorId": author,
            "content": "message", "kind": "text",
        })).unwrap()
    }

    #[test]
    fn first_unread_waits_for_the_boundary_and_skips_own_messages() {
        let recent = [message(8, "me"), message(10, "other")];
        assert_eq!(locate_unread(&recent, true, 5, "me"), UnreadLocation::OlderPage);
        let expanded = [message(3, "other"), message(6, "me"), message(7, "other"), message(8, "me")];
        assert_eq!(locate_unread(&expanded, true, 5, "me"), UnreadLocation::Row(2));
        assert_eq!(locate_unread(&expanded, false, 7, "me"), UnreadLocation::None);
    }

    #[test]
    fn membership_events_never_become_the_unread_boundary() {
        let mut joined = message(6, "other");
        joined.kind = "system_join".into();
        let mut left = message(7, "other");
        left.kind = "system_leave".into();
        assert_eq!(locate_unread(&[joined.clone(), left.clone()], false, 5, "me"), UnreadLocation::None);
        assert_eq!(locate_unread(&[joined, left, message(8, "other")], false, 5, "me"), UnreadLocation::Row(2));
    }

    #[test]
    fn both_surfaces_coalesce_read_receipts_through_a_common_channel_cursor() {
        let mut reads = ReadState::default();
        assert_eq!(reads.enqueue("voice-text", 10), Some(10));
        assert_eq!(reads.enqueue("voice-text", 10), None);
        assert_eq!(reads.enqueue("voice-text", 12), None);
        assert_eq!(reads.enqueue("voice-text", 11), None);
        assert_eq!(reads.enqueue("other-chat", 9), Some(9));
        assert_eq!(reads.finish("voice-text", 9, true), None);
        assert_eq!(reads.finish("voice-text", 10, true), Some(12));
        reads.confirm("voice-text", 14);
        reads.confirm("voice-text", 11);
        assert_eq!(reads.confirmed("voice-text"), 14);
        assert_eq!(reads.enqueue("voice-text", 12), None);
    }

    #[test]
    fn failing_receipts_do_not_retry_on_each_paint() {
        let mut reads = ReadState::default();
        assert_eq!(reads.enqueue("chat", 10), Some(10));
        assert_eq!(reads.finish("chat", 10, false), None);
        assert_eq!(reads.confirmed("chat"), 0);
        assert!(!reads.should_observe("chat", 10));
        assert!(!reads.should_observe("chat", 11));
    }

    #[test]
    fn clipping_excludes_rows_outside_the_viewport_and_small_slivers() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(320.0), px(100.0)));
        let row = |y| Bounds::new(point(px(0.0), px(y)), size(px(320.0), px(36.0)));
        assert!(row_is_readable(row(30.0), viewport));
        assert!(row_is_readable(row(80.0), viewport));
        assert!(!row_is_readable(row(92.0), viewport));
        assert!(!row_is_readable(row(110.0), viewport));
    }
}
