//! Paginated message history shared by the main chat and the voice popout.
use gpui::{px, Context, ListAlignment, ListOffset, ListState, Pixels};
use postline_core::{Api, Delta, History, Session, Timeline, TimelineChange, PAGE_SIZE};

use crate::locale::tr;
use super::{selection::Selection, Workspace};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryView {
    Main,
    VoiceChat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Before(u64),
    After(u64),
    Through(u64),
    Latest,
}

impl Request {
    async fn fetch(self, api: Api, session: Session, channel: String) -> anyhow::Result<History> {
        match self {
            Self::Before(id) => api.history(&session, &channel, Some(id)).await,
            Self::After(id) => api.history_after(&session, &channel, id).await,
            Self::Through(id) => api.history_through(&session, &channel, id).await,
            Self::Latest => api.history(&session, &channel, None).await,
        }
    }

    fn includes(self, delta: &Delta) -> bool {
        match self {
            Self::Before(before) => delta.id() < before,
            Self::After(after) => delta.id() > after,
            Self::Through(target) => delta.id() <= target,
            Self::Latest => true,
        }
    }
}

struct Pending {
    id: u64,
    request: Request,
    replay: Vec<Delta>,
}

#[derive(PartialEq, Eq, Debug)]
enum Applied {
    Prepended,
    Appended,
    Jumped,
    Latest,
    MissingMessage,
}

pub(super) struct ChatHistory {
    pub(super) timeline: Timeline,
    pub(super) list: ListState,
    pub(super) at_bottom: bool,
    pub(super) finding_unread: bool,
    pub(super) unread_divider: Option<u64>,
    pub(super) viewport_revision: u64,
    pub(super) selection: Option<Selection>,
    pub(super) drag_scroll: super::history_drag::DragScroll,
    before: Option<u64>,
    failed_before: Option<u64>,
    failed_after: Option<u64>,
    /// Upper bound of a historic page, so live creates cannot bridge its gap
    /// to the latest messages. Edits and deletes within the page still apply.
    through: Option<u64>,
    next_request: u64,
    pending: Option<Pending>,
}

impl ChatHistory {
    pub(super) fn new(overdraw: Pixels) -> Self {
        Self {
            timeline: Timeline::default(),
            list: ListState::new(0, ListAlignment::Bottom, overdraw),
            at_bottom: true,
            finding_unread: false,
            unread_divider: None,
            viewport_revision: 0,
            selection: None,
            drag_scroll: Default::default(),
            before: None,
            failed_before: None,
            failed_after: None,
            through: None,
            next_request: 0,
            pending: None,
        }
    }

    pub(super) fn watch_manual_scroll(&self, view: HistoryView, cx: &Context<Workspace>) {
        let workspace = cx.weak_entity();
        self.list.set_scroll_handler(move |_, _, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                let history = workspace.history_mut(view);
                history.drag_scroll.cancel();
                if history.finding_unread {
                    // Keep a page already in flight, but let manual scrolling
                    // take precedence over automatic unread navigation.
                    history.finding_unread = false;
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn reset(&mut self, history: History) {
        self.cancel_request();
        let before = page_cursor(&history);
        let mut timeline = Timeline::default();
        timeline.replace(history.items);
        self.replace(timeline, before, None);
    }

    pub(super) fn clear(&mut self) {
        self.reset(History { items: Vec::new() });
    }

    pub(super) fn cancel_request(&mut self) {
        self.pending = None;
        self.finding_unread = false;
    }

    pub(super) fn pending_jump_target(&self) -> Option<u64> {
        match self.pending.as_ref()?.request {
            Request::Through(id) => Some(id),
            Request::Before(_) | Request::After(_) | Request::Latest => None,
        }
    }

    pub(super) fn has_older(&self) -> bool {
        self.before.is_some()
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn loading_older(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| matches!(p.request, Request::Before(_)))
    }

    pub(super) fn loading_newer(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| matches!(p.request, Request::After(_)))
    }

    pub(super) fn newer_failed(&self) -> bool {
        self.through.is_some() && self.failed_after == self.through
    }

    fn automatic_request(&self) -> Option<Request> {
        if self.busy() || self.finding_unread || self.timeline.items().is_empty()
            || self.list.viewport_bounds().size.height <= px(0.) {
            return None;
        }
        let index = self.list.logical_scroll_top().item_ix;
        let at_bottom = index >= self.list.item_count();
        let max = self.list.max_offset_for_scrollbar().height;
        self.edge_request(index, at_bottom, max <= px(0.))
    }

    fn edge_request(&self, index: usize, at_bottom: bool, fits_viewport: bool) -> Option<Request> {
        if self.busy() || self.finding_unread {
            return None;
        }
        // A historical window has a real gap below it. At its bottom,
        // load the adjacent page, not a replacement snapshot of the latest.
        if at_bottom {
            if let Some(after) = self.through.filter(|id| Some(*id) != self.failed_after) {
                return Some(Request::After(after));
            }
        }
        if (!at_bottom && index <= 6) || fits_viewport {
            return self.before.filter(|id| Some(*id) != self.failed_before).map(Request::Before);
        }
        None
    }

    pub(super) fn can_auto_page(&self) -> bool {
        self.automatic_request().is_some()
    }

    pub(super) fn browsing_history(&self) -> bool {
        self.through.is_some()
    }

    pub(super) fn refresh_row(&self, index: usize) {
        if index < self.list.item_count() {
            let anchor = self.list.logical_scroll_top();
            self.list.splice(index..index + 1, 1);
            // Remeasuring a row normally resets the offset inside that row.
            // Grouping can change on the first visible line after a prepend.
            if anchor.item_ix == index && anchor.offset_in_item != px(0.0) {
                self.list.scroll_to(anchor);
            }
        }
    }

    pub(super) fn apply_delta(&mut self, delta: Delta) {
        if let Some(pending) = self.pending.as_mut() {
            if pending.request.includes(&delta) {
                pending.replay.push(delta.clone());
            }
        }
        if self.through.is_some_and(|id| delta.id() > id) {
            return;
        }
        if matches!(&delta, Delta::Delete(_)) {
            let id = delta.id();
            if self.unread_divider == Some(id) {
                self.unread_divider = None;
            }
            if self.selection.as_ref().is_some_and(|selection| selection.has_endpoint(id)) {
                self.selection = None;
            }
        }
        if let Some(change) = self.timeline.apply(delta) {
            let next = match change {
                TimelineChange::Insert(index) => {
                    self.list.splice(index..index, 1);
                    index + 1
                }
                TimelineChange::Update(index) => {
                    self.refresh_row(index);
                    index + 1
                }
                TimelineChange::Remove(index) => {
                    self.list.splice(index..index + 1, 0);
                    index
                }
            };
            self.refresh_row(next);
        }
    }

    fn reveal(&self, id: u64) -> bool {
        let Ok(index) = self.timeline.items().binary_search_by_key(&id, |message| message.id) else {
            return false;
        };
        self.list.scroll_to_reveal_item(index);
        true
    }

    fn start(&mut self, request: Request) -> Option<u64> {
        if self.pending.as_ref().is_some_and(|pending| {
            request == pending.request || !matches!(request, Request::Through(_))
        }) {
            return None;
        }
        self.next_request = self.next_request.wrapping_add(1);
        let id = self.next_request;
        self.pending = Some(Pending { id, request, replay: Vec::new() });
        Some(id)
    }

    fn take(&mut self, id: u64) -> Option<Pending> {
        if self.pending.as_ref()?.id != id {
            return None;
        }
        self.pending.take()
    }

    fn apply_page(&mut self, history: History, pending: Pending) -> Applied {
        let before = page_cursor(&history);
        match pending.request {
            Request::Before(cursor) => {
                self.before = before.filter(|before| *before < cursor);
                let mut next = None;
                for index in self.timeline.prepend(history.items, cursor, pending.replay) {
                    if let Some(previous) = next.filter(|previous| *previous != index) {
                        self.refresh_row(previous);
                    }
                    self.list.splice(index..index, 1);
                    next = Some(index + 1);
                }
                if let Some(next) = next {
                    self.refresh_row(next);
                }
                Applied::Prepended
            }
            Request::After(cursor) => {
                // The server returns the closest newer messages in ascending ID
                // order. A full page still has an unverified gap above its end.
                let end = history.items.iter().map(|message| message.id).filter(|id| *id > cursor).max();
                let more = history.items.len() >= PAGE_SIZE && end.is_some();
                let mut page = Timeline::default();
                let items = history.items.into_iter().filter(|message| message.id > cursor).collect();
                let replay = pending.replay.into_iter().filter(|event| {
                    event.id() > cursor && (!more || end.is_some_and(|id| event.id() <= id))
                }).collect();
                page.replace_and_replay(items, replay);
                // Bottom-aligned ListState normally follows appended rows.
                // Convert that sentinel to a logical viewport anchor first.
                if self.list.logical_scroll_top().item_ix >= self.list.item_count()
                    && self.list.viewport_bounds().size.height > px(0.) {
                    self.list.scroll_by(-self.list.viewport_bounds().size.height);
                }
                for message in page.items().iter().cloned() {
                    if let Some(TimelineChange::Insert(index)) = self.timeline.apply(Delta::Create(message)) {
                        self.list.splice(index..index, 1);
                        self.refresh_row(index + 1);
                    }
                }
                self.through = if more { end } else { None };
                self.at_bottom = false;
                Applied::Appended
            }
            Request::Through(target) => {
                let mut timeline = Timeline::default();
                timeline.replace_and_replay(history.items, pending.replay);
                if timeline.items().binary_search_by_key(&target, |message| message.id).is_err() {
                    return Applied::MissingMessage;
                }
                self.replace(timeline, before, Some(target));
                self.reveal(target);
                Applied::Jumped
            }
            Request::Latest => {
                let mut timeline = Timeline::default();
                timeline.replace_and_replay(history.items, pending.replay);
                self.replace(timeline, before, None);
                self.list.scroll_to(ListOffset {
                    item_ix: self.timeline.items().len(),
                    offset_in_item: px(0.0),
                });
                Applied::Latest
            }
        }
    }

    fn replace(&mut self, timeline: Timeline, before: Option<u64>, through: Option<u64>) {
        self.viewport_revision = self.viewport_revision.wrapping_add(1);
        self.drag_scroll.cancel();
        self.at_bottom = through.is_none();
        self.finding_unread = false;
        self.unread_divider = None;
        self.selection = None;
        self.timeline = timeline;
        self.before = before;
        self.through = through;
        self.failed_before = None;
        self.failed_after = None;
        self.list.reset(self.timeline.items().len());
    }
}

fn page_cursor(history: &History) -> Option<u64> {
    if history.items.len() < PAGE_SIZE {
        return None;
    }
    history.items.iter().map(|message| message.id).min()
}

impl Workspace {
    pub(super) fn history(&self, view: HistoryView) -> &ChatHistory {
        match view {
            HistoryView::Main => &self.history,
            HistoryView::VoiceChat => &self.voice_chat.history,
        }
    }

    pub(super) fn history_mut(&mut self, view: HistoryView) -> &mut ChatHistory {
        match view {
            HistoryView::Main => &mut self.history,
            HistoryView::VoiceChat => &mut self.voice_chat.history,
        }
    }

    pub(super) fn history_channel_id(&self, view: HistoryView) -> Option<&str> {
        match view {
            HistoryView::Main => self.channel.as_ref().map(|channel| channel.id.as_str()),
            HistoryView::VoiceChat => self.voice_chat.channel_id.as_deref(),
        }
    }

    pub(super) fn load_older(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let live = match view {
            HistoryView::Main => self.live,
            HistoryView::VoiceChat => self.voice_chat.live,
        };
        if live {
            if let Some(before) = self.history(view).before {
                self.request_history(view, Request::Before(before), cx);
            }
        }
    }

    pub(super) fn auto_page_history(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let live = match view { HistoryView::Main => self.live, HistoryView::VoiceChat => self.voice_chat.live };
        if live {
            if let Some(request) = self.history(view).automatic_request() {
                self.request_history(view, request, cx);
            }
        }
    }

    pub(super) fn retry_newer_history(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        let live = match view { HistoryView::Main => self.live, HistoryView::VoiceChat => self.voice_chat.live };
        if live {
            if let Some(after) = self.history(view).through {
                self.request_history(view, Request::After(after), cx);
            }
        }
    }

    pub(super) fn jump_in_history(&mut self, view: HistoryView, id: u64, cx: &mut Context<Self>) {
        if self.history(view).reveal(id) {
            if self.history(view).pending.as_ref().is_some_and(|p| !matches!(p.request, Request::Before(_) | Request::After(_))) {
                self.history_mut(view).cancel_request();
            }
            let history = self.history_mut(view);
            history.at_bottom = false;
            history.finding_unread = false;
            cx.notify();
        } else {
            self.request_history(view, Request::Through(id), cx);
        }
    }

    pub(super) fn return_to_latest(&mut self, view: HistoryView, cx: &mut Context<Self>) {
        self.request_history(view, Request::Latest, cx);
    }

    fn request_history(&mut self, view: HistoryView, request: Request, cx: &mut Context<Self>) {
        let channel = self.history_channel_id(view).map(str::to_owned);
        let (Some(session), Some(channel)) = (self.session.clone(), channel) else {
            return;
        };
        let Some(id) = self.history_mut(view).start(request) else { return; };
        match request {
            Request::Before(_) => self.history_mut(view).failed_before = None,
            Request::After(_) => self.history_mut(view).failed_after = None,
            _ => {}
        }
        if !matches!(request, Request::Before(_)) {
            self.history_mut(view).finding_unread = false;
        }
        *self.history_notice(view) = None;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let _perf = gpui::postline_perf::span("history.page_request");
            request.fetch(api, session, channel).await
        });
        cx.spawn(async move |workspace, cx| {
            let result = task.await;
            let _ = workspace.update(cx, |workspace, cx| {
                let Some(pending) = workspace.history_mut(view).take(id) else { return; };
                let _perf = gpui::postline_perf::span("history.page_apply");
                let result = match result {
                    Ok(Ok(history)) => Ok(workspace.history_mut(view).apply_page(history, pending)),
                    Ok(Err(error)) if matches!(request, Request::Before(_) | Request::After(_)) => {
                        Err(crate::locale::tf!("app.history", error = error))
                    }
                    Err(error) if matches!(request, Request::Before(_) | Request::After(_)) => {
                        Err(crate::locale::tf!("app.loading_history_was_interrupted", error = error))
                    }
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                match result {
                    Ok(Applied::Prepended) if workspace.history(view).finding_unread => {
                        workspace.go_to_first_unread(view, cx);
                    }
                    Ok(Applied::Latest) if view == HistoryView::Main => {
                        workspace.new_messages_away = 0;
                    }
                    Ok(Applied::MissingMessage) => {
                        *workspace.history_notice(view) = Some(tr("app.original_message_was_deleted").into());
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let history = workspace.history_mut(view);
                        history.finding_unread = false;
                        match request {
                            Request::Before(id) => history.failed_before = Some(id),
                            Request::After(id) => history.failed_after = Some(id),
                            _ => {}
                        }
                        *workspace.history_notice(view) = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn history_notice(&mut self, view: HistoryView) -> &mut Option<String> {
        match view {
            HistoryView::Main => &mut self.notice,
            HistoryView::VoiceChat => &mut self.voice_chat.error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use postline_core::Message;

    fn page(ids: impl IntoIterator<Item = u64>) -> History {
        History { items: ids.into_iter().map(message).collect() }
    }

    fn message(id: u64) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": id.to_string(), "channelId": "chat", "authorId": "user",
            "content": "message", "kind": "text"
        })).unwrap()
    }

    fn delete(id: u64) -> Delta {
        serde_json::from_value(serde_json::json!({
            "t": "MESSAGE_DELETE",
            "d": { "id": id.to_string(), "channelId": "chat" },
        })).unwrap()
    }

    fn ids(history: &ChatHistory) -> Vec<u64> {
        history.timeline.items().iter().map(|message| message.id).collect()
    }

    fn complete(history: &mut ChatHistory, request: u64, page: History) -> Applied {
        let pending = history.take(request).unwrap();
        history.apply_page(page, pending)
    }

    #[test]
    fn a_message_jump_can_resume_after_a_reconnect_snapshot() {
        let mut history = ChatHistory::new(px(240.0));
        let original = history.start(Request::Through(42)).unwrap();
        let target = history.pending_jump_target().unwrap();
        history.reset(page([98, 99]));
        assert!(history.take(original).is_none());

        let resumed = history.start(Request::Through(target)).unwrap();
        assert_eq!(complete(&mut history, resumed, page([41, 42])), Applied::Jumped);
        assert_eq!(history.pending_jump_target(), None);
    }

    #[test]
    fn old_page_is_prepended_and_replays_a_pending_delete() {
        let mut history = ChatHistory::new(px(240.0));
        let start = 500_u64;
        history.reset(page(start..start + PAGE_SIZE as u64));
        history.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(11.0) });
        let request = history.start(Request::Before(history.before.unwrap())).unwrap();
        history.apply_delta(delete(410));
        assert_eq!(complete(&mut history, request, page([401, 410, 419])), Applied::Prepended);
        assert_eq!(&ids(&history)[..3], &[401, 419, 500]);
        assert_eq!(history.timeline.items().len(), history.list.item_count());
        let anchor = history.list.logical_scroll_top();
        assert_eq!(history.timeline.items()[anchor.item_ix].id, 500);
        assert_eq!(anchor.offset_in_item, px(11.0));
        assert!(!history.has_older(), "a partial page ends pagination");
    }

    #[test]
    fn jump_keeps_recent_messages_out_of_a_historic_page_until_returning() {
        let mut history = ChatHistory::new(px(240.0));
        history.reset(page([500, 501]));
        let jump = history.start(Request::Through(101)).unwrap();
        history.apply_delta(Delta::Create(message(502)));
        assert_eq!(complete(&mut history, jump, page([100, 101])), Applied::Jumped);
        history.apply_delta(Delta::Create(message(503)));
        history.apply_delta(delete(100));
        assert_eq!(ids(&history), vec![101]);
        assert!(history.browsing_history());

        let latest = history.start(Request::Latest).unwrap();
        history.apply_delta(Delta::Create(message(504)));
        assert_eq!(complete(&mut history, latest, page(500..504)), Applied::Latest);
        assert_eq!(ids(&history), vec![500, 501, 502, 503, 504]);
        assert!(!history.browsing_history());
    }

    #[test]
    fn deleting_a_jump_target_during_the_request_keeps_the_current_page() {
        let mut history = ChatHistory::new(px(240.0));
        history.reset(page([500, 501]));
        let jump = history.start(Request::Through(101)).unwrap();
        history.apply_delta(delete(101));
        assert_eq!(complete(&mut history, jump, page([100, 101])), Applied::MissingMessage);
        assert_eq!(ids(&history), vec![500, 501]);
        assert!(!history.browsing_history());
    }

    #[test]
    fn late_responses_cannot_replace_a_newer_request_or_another_channel() {
        let mut history = ChatHistory::new(px(240.0));
        history.reset(page([500, 501]));
        let first = history.start(Request::Through(101)).unwrap();
        let second = history.start(Request::Through(202)).unwrap();
        assert!(history.take(first).is_none());
        history.reset(page([800, 801]));
        let next_channel = history.start(Request::Through(303)).unwrap();
        assert!(history.take(second).is_none());
        assert!(history.take(next_channel).is_some());
        assert_eq!(ids(&history), vec![800, 801]);
    }
    #[test]
    fn automatic_paging_is_bounded_and_stops_after_failure() {
        let mut history = ChatHistory::new(px(240.));
        history.reset(page(500..500 + PAGE_SIZE as u64));
        assert!(matches!(history.edge_request(5, false, false), Some(Request::Before(500))));
        assert!(history.edge_request(7, false, false).is_none());
        assert!(history.edge_request(PAGE_SIZE, true, false).is_none());
        let id = history.start(Request::Before(500)).unwrap();
        assert!(history.edge_request(0, false, false).is_none());
        history.take(id).unwrap();
        history.failed_before = Some(500);
        assert!(history.edge_request(0, false, false).is_none());
        history.through = Some(600);
        assert!(matches!(history.edge_request(PAGE_SIZE, true, false), Some(Request::After(600))));
        history.failed_after = Some(600);
        assert!(history.edge_request(PAGE_SIZE, true, false).is_none());
    }

    #[test]
    fn newer_pages_extend_history_without_bridging_a_gap() {
        let mut history = ChatHistory::new(px(240.));
        let jump = history.start(Request::Through(100)).unwrap();
        complete(&mut history, jump, page([99, 100]));
        let request = history.start(Request::After(100)).unwrap();
        let end = 100 + PAGE_SIZE as u64;
        history.apply_delta(delete(101));
        history.apply_delta(Delta::Create(message(end + 5)));
        assert_eq!(complete(&mut history, request, page(101..=end)), Applied::Appended);
        assert_eq!(history.through, Some(end));
        assert!(!ids(&history).contains(&101));
        assert!(!ids(&history).contains(&(end + 5)));
        let request = history.start(Request::After(end)).unwrap();
        history.apply_delta(Delta::Create(message(end + 6)));
        assert_eq!(complete(&mut history, request, page([end + 5])), Applied::Appended);
        assert!(!history.browsing_history());
        assert_eq!(&ids(&history)[ids(&history).len()-2..], &[end + 5, end + 6]);
        assert_eq!(history.timeline.items().len(), history.list.item_count());
    }

}
