//! Paginated message history shared by the main chat and the voice popout.
use std::cell::RefCell;
use gpui::{point, px, Context, ListAlignment, ListOffset, ListState, Pixels, Point, Size};
use gpui_component::scroll::ScrollbarHandle;
use postline_core::{Api, Delta, History, Session, Timeline, TimelineChange};

use crate::locale::tr;
use super::{selection::Selection, Workspace};

/// Keep the thumb size independent of rows being measured during paint.
/// Dragging still maps to GPUI's current scrolling range.
#[derive(Clone)]
pub(super) struct HistoryScrollbar(pub(super) ListState, pub(super) Pixels);

impl HistoryScrollbar {
    fn extent(&self) -> Pixels {
        let viewport = (self.0.viewport_bounds().size.height - self.1).max(px(0.));
        (px(self.0.item_count() as f32 * 64.) - viewport).max(viewport * 0.25)
    }

    fn measured_extent(&self) -> Pixels {
        self.0.max_offset_for_scrollbar().height
    }
}

impl ScrollbarHandle for HistoryScrollbar {
    fn offset(&self) -> Point<Pixels> {
        let measured = self.measured_extent();
        let fraction = if measured > px(0.) {
            (self.0.scroll_px_offset_for_scrollbar().y / measured).clamp(-1., 0.)
        } else {
            0.
        };
        point(px(0.), self.extent() * fraction)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let extent = self.extent();
        if extent > px(0.) {
            let fraction = (offset.y / extent).clamp(-1., 0.);
            self.0.set_offset_from_scrollbar(point(px(0.), self.measured_extent() * fraction));
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        let mut size = self.0.viewport_bounds().size;
        size.height = (size.height - self.1).max(px(0.));
        if self.measured_extent() > px(0.) {
            size.height += self.extent();
        }
        size
    }

    fn start_drag(&self) { self.0.scrollbar_drag_started(); }
    fn end_drag(&self) { self.0.scrollbar_drag_ended(); }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryView {
    Main,
    VoiceChat,
}

/// Presentation-only rows. They never enter the message timeline or Gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryRow {
    OlderGap,
    Message(usize),
    NewerGap,
    Outgoing(usize),
}

// Stable, cheap geometry shared by the skeleton renderer and the approximate
// anchor used when the reader was scrolling inside an unloaded region.
pub(super) const GAP_ROW_HEIGHTS: [f32; 6] = [58., 84., 70., 58., 84., 70.];

fn gap_slot(offset: Pixels) -> usize {
    let mut remaining = f32::from(offset).max(0.);
    for (index, height) in GAP_ROW_HEIGHTS.iter().enumerate() {
        if remaining < *height { return index; }
        remaining -= *height;
    }
    GAP_ROW_HEIGHTS.len() - 1
}

fn gap_replacement_index(inserted: &[usize], older: bool, offset: Pixels) -> Option<usize> {
    if inserted.is_empty() { return None; }
    let slot = gap_slot(offset);
    let index = if older {
        // The bottom of the older skeleton borders the previously loaded page.
        (inserted.len() + slot).saturating_sub(GAP_ROW_HEIGHTS.len())
    } else {
        slot
    };
    inserted.get(index.min(inserted.len() - 1)).copied()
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
    pub(super) composer_overlap: Pixels,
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
    // Presentation rows only, never part of Timeline or read receipts.
    outgoing_rows: RefCell<Vec<(String, bool)>>,
}

impl ChatHistory {
    pub(super) fn new(overdraw: Pixels) -> Self {
        Self {
            timeline: Timeline::default(),
            list: ListState::new(0, ListAlignment::Bottom, overdraw),
            at_bottom: true,
            finding_unread: false,
            unread_divider: None,
            composer_overlap: px(0.),
            viewport_revision: 0,
            selection: None,
            drag_scroll: Default::default(),
            before: None,
            failed_before: None,
            failed_after: None,
            through: None,
            next_request: 0,
            pending: None,
            outgoing_rows: RefCell::new(Vec::new()),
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
        self.reset(History { items: Vec::new(), has_more: false });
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

    pub(super) fn older_failed(&self) -> bool {
        self.before.is_some() && self.failed_before == self.before
    }

    pub(super) fn newer_failed(&self) -> bool {
        self.through.is_some() && self.failed_after == self.through
    }

    fn leading_rows(&self) -> usize { usize::from(self.has_older()) }

    fn messages_end(&self) -> usize { self.leading_rows() + self.timeline.items().len() }

    pub(super) fn list_len(&self) -> usize {
        self.messages_end() + usize::from(self.browsing_history()) + self.outgoing_rows.borrow().len()
    }

    /// Sync the optimistic tail before constructing the List element. Gateway
    /// and HTTP creates still splice only the confirmed message portion.
    pub(super) fn sync_outgoing_rows(&self, entries: &[super::drafts::Outgoing]) {
        let next: Vec<_> = entries.iter().map(|entry| (entry.nonce.clone(), entry.sending)).collect();
        let mut current = self.outgoing_rows.borrow_mut();
        if *current == next { return; }
        let start = self.messages_end() + usize::from(self.browsing_history());
        self.list.splice(start..start + current.len(), next.len());
        *current = next;
        // The last confirmed bubble may now be in the middle of a group.
        if let Some(last) = self.timeline.items().len().checked_sub(1) {
            self.refresh_row(last);
        }
    }

    fn message_list_index(&self, index: usize) -> usize { self.leading_rows() + index }

    pub(super) fn row(&self, index: usize) -> Option<HistoryRow> {
        if index < self.leading_rows() {
            Some(HistoryRow::OlderGap)
        } else if index < self.messages_end() {
            Some(HistoryRow::Message(index - self.leading_rows()))
        } else if index == self.messages_end() && self.browsing_history() {
            Some(HistoryRow::NewerGap)
        } else if index < self.list_len() && !self.browsing_history() {
            Some(HistoryRow::Outgoing(index - self.messages_end()))
        } else {
            None
        }
    }

    /// Convert a physical scroll offset to a real-message bookmark. A gap has
    /// no message ID, so remember the nearest loaded message instead.
    pub(super) fn bookmark_offset(&self) -> ListOffset {
        let offset = self.list.logical_scroll_top();
        let count = self.timeline.items().len();
        match self.row(offset.item_ix) {
            Some(HistoryRow::Message(index)) => ListOffset { item_ix: index, ..offset },
            Some(HistoryRow::OlderGap) => ListOffset { item_ix: 0, offset_in_item: px(0.) },
            Some(HistoryRow::NewerGap) | None if self.browsing_history() && count > 0 =>
                ListOffset { item_ix: count - 1, offset_in_item: px(0.) },
            _ => ListOffset { item_ix: count, offset_in_item: px(0.) },
        }
    }

    pub(super) fn scroll_to_message(&self, index: usize, offset: Pixels) {
        self.list.scroll_to(ListOffset { item_ix: self.message_list_index(index), offset_in_item: offset });
    }

    pub(super) fn scroll_to_bottom(&self) {
        self.list.scroll_to(ListOffset { item_ix: self.list_len(), offset_in_item: px(0.) });
    }

    fn automatic_request(&self, older_visible: bool, newer_visible: bool) -> Option<Request> {
        if self.busy() || self.finding_unread
            || self.list.viewport_bounds().size.height <= px(0.) {
            return None;
        }
        let index = self.list.logical_scroll_top().item_ix;
        let at_bottom = index >= self.list.item_count();
        let max = self.list.max_offset_for_scrollbar().height;
        self.edge_request(index, at_bottom, max <= px(0.), older_visible, newer_visible)
    }

    fn edge_request(&self, index: usize, at_bottom: bool, fits_viewport: bool,
        older_visible: bool, newer_visible: bool) -> Option<Request> {
        if self.busy() || self.finding_unread {
            return None;
        }
        // A historical window has a real gap below it. Start when its
        // skeleton enters the viewport, not only at the scrollbar limit.
        if at_bottom || newer_visible {
            if let Some(after) = self.through.filter(|id| Some(*id) != self.failed_after) {
                return Some(Request::After(after));
            }
        }
        // Also prefetch when within six real rows of the upper boundary.
        if older_visible || (!at_bottom && index <= self.leading_rows() + 6) || fits_viewport {
            return self.before.filter(|id| Some(*id) != self.failed_before).map(Request::Before);
        }
        None
    }

    pub(super) fn can_auto_page(&self, older_visible: bool, newer_visible: bool) -> bool {
        self.automatic_request(older_visible, newer_visible).is_some()
    }

    pub(super) fn browsing_history(&self) -> bool {
        self.through.is_some()
    }

    pub(super) fn refresh_row(&self, index: usize) {
        let physical = self.message_list_index(index);
        if index < self.timeline.items().len() && physical < self.list.item_count() {
            let anchor = self.list.logical_scroll_top();
            self.list.splice(physical..physical + 1, 1);
            // Remeasuring a row normally resets the offset inside that row.
            // Grouping can change on the first visible line after a prepend.
            if anchor.item_ix == physical && anchor.offset_in_item != px(0.0) {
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
            let (index, next) = match change {
                TimelineChange::Insert(index) => {
                    let physical = self.message_list_index(index);
                    self.list.splice(physical..physical, 1);
                    (index, index + 1)
                }
                TimelineChange::Update(index) => {
                    self.refresh_row(index);
                    (index, index + 1)
                }
                TimelineChange::Remove(index) => {
                    let physical = self.message_list_index(index);
                    self.list.splice(physical..physical + 1, 0);
                    (index, index)
                }
            };
            // Bubbles place the avatar on the LAST row of a group. The
            // previous row depends on its successor, not just its predecessor.
            if let Some(previous) = index.checked_sub(1) {
                self.refresh_row(previous);
            }
            self.refresh_row(next);
        }
    }

    fn reveal(&self, id: u64) -> bool {
        let Ok(index) = self.timeline.items().binary_search_by_key(&id, |message| message.id) else {
            return false;
        };
        self.list.scroll_to_reveal_item(self.message_list_index(index));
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
                let anchor = self.list.logical_scroll_top();
                let in_gap = self.row(anchor.item_ix) == Some(HistoryRow::OlderGap);
                let had_gap = self.has_older();
                let inserted = self.timeline.prepend(history.items, cursor, pending.replay);
                let mut next = None;
                for &index in &inserted {
                    if let Some(previous) = next.filter(|previous| *previous != index) {
                        self.refresh_row(previous);
                    }
                    let physical = self.message_list_index(index);
                    self.list.splice(physical..physical, 1);
                    next = Some(index + 1);
                }
                if let Some(next) = next {
                    self.refresh_row(next);
                }
                // An inserted page can also change the previous group's end.
                // The new indices are valid after all list splices have finished.
                for &index in &inserted {
                    if let Some(previous) = index.checked_sub(1) {
                        if inserted.binary_search(&previous).is_err() {
                            self.refresh_row(previous);
                        }
                    }
                }
                self.before = before.filter(|before| *before < cursor);
                if had_gap && !self.has_older() {
                    self.list.splice(0..1, 0);
                } else if !had_gap && self.has_older() {
                    self.list.splice(0..0, 1);
                }
                // Splice already retains any real message anchor. Only when
                // inside a skeleton, map the approximate position to new rows.
                if in_gap {
                    if let Some(index) = gap_replacement_index(&inserted, true, anchor.offset_in_item) {
                        self.scroll_to_message(index, px(0.));
                    }
                }
                Applied::Prepended
            }
            Request::After(cursor) => {
                // The lookahead confirms whether a newer gap remains beyond
                // this adjacent page.
                let end = history.items.iter().map(|message| message.id).filter(|id| *id > cursor).max();
                let more = history.has_more && end.is_some();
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
                let anchor = self.list.logical_scroll_top();
                let had_gap = self.browsing_history();
                let in_gap = had_gap && anchor.item_ix >= self.messages_end();
                let mut inserted = Vec::new();
                for message in page.items().iter().cloned() {
                    if let Some(TimelineChange::Insert(index)) = self.timeline.apply(Delta::Create(message)) {
                        let physical = self.message_list_index(index);
                        self.list.splice(physical..physical, 1);
                        if let Some(previous) = index.checked_sub(1) {
                            self.refresh_row(previous);
                        }
                        self.refresh_row(index + 1);
                        inserted.push(index);
                    }
                }
                self.through = if more { end } else { None };
                let boundary = self.messages_end();
                if had_gap && !self.browsing_history() {
                    self.list.splice(boundary..boundary + 1, 0);
                } else if !had_gap && self.browsing_history() {
                    self.list.splice(boundary..boundary, 1);
                }
                if in_gap {
                    if let Some(index) = gap_replacement_index(&inserted, false, anchor.offset_in_item) {
                        self.scroll_to_message(index, px(0.));
                    }
                }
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
                self.scroll_to_bottom();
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
        self.outgoing_rows.get_mut().clear();
        self.list.reset(self.list_len());
    }
}

fn page_cursor(history: &History) -> Option<u64> {
    if !history.has_more {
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

    pub(super) fn auto_page_history(&mut self, view: HistoryView, older_visible: bool, newer_visible: bool, cx: &mut Context<Self>) {
        let live = match view { HistoryView::Main => self.live, HistoryView::VoiceChat => self.voice_chat.live };
        if live {
            if let Some(request) = self.history(view).automatic_request(older_visible, newer_visible) {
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
                    Ok(Ok(history)) => {
                        workspace.reconcile_outbox_history(&history.items, cx);
                        Ok(workspace.history_mut(view).apply_page(history, pending))
                    },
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
    use postline_core::{Message, PAGE_SIZE};

    fn page(ids: impl IntoIterator<Item = u64>) -> History {
        let items: Vec<_> = ids.into_iter().map(message).collect();
        let has_more = items.len() >= PAGE_SIZE;
        History { items, has_more }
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
    fn optimistic_tail_is_replaced_by_confirmed_rows_without_duplicate_timeline_entries() {
        let mut history = ChatHistory::new(px(240.));
        history.reset(page([10, 11]));
        let entry = super::super::drafts::Outgoing { nonce: "local".into(), sending: true, ..Default::default() };
        history.sync_outgoing_rows(std::slice::from_ref(&entry));
        assert_eq!(history.row(2), Some(HistoryRow::Outgoing(0)));
        assert_eq!(history.list.item_count(), 3);
        assert_eq!(ids(&history), vec![10, 11]);
        history.scroll_to_message(0, px(7.));
        let mut confirmed = message(12);
        confirmed.client_nonce = Some(entry.nonce.clone());
        history.apply_delta(Delta::Create(confirmed.clone()));
        history.sync_outgoing_rows(&[]);
        assert_eq!(history.row(2), Some(HistoryRow::Message(2)));
        assert_eq!(history.list.item_count(), 3);
        assert_eq!(ids(&history), vec![10, 11, 12]);
        assert_eq!(history.bookmark_offset().item_ix, 0);
        assert_eq!(history.bookmark_offset().offset_in_item, px(7.));
        history.apply_delta(Delta::Create(confirmed));
        assert_eq!(history.list.item_count(), 3);
        assert_eq!(ids(&history), vec![10, 11, 12]);
    }

    #[test]
    fn optimistic_tail_can_be_removed_or_reset_without_altering_history() {
        let mut history = ChatHistory::new(px(240.));
        history.reset(page([1]));
        let mut entry = super::super::drafts::Outgoing { nonce: "retry".into(), sending: true, ..Default::default() };
        history.sync_outgoing_rows(std::slice::from_ref(&entry));
        entry.sending = false;
        history.sync_outgoing_rows(std::slice::from_ref(&entry));
        assert_eq!(history.list.item_count(), 2);
        entry.sending = true;
        history.sync_outgoing_rows(std::slice::from_ref(&entry));
        assert_eq!(history.row(1), Some(HistoryRow::Outgoing(0)));
        history.sync_outgoing_rows(&[]);
        assert_eq!(history.list.item_count(), 1);
        history.sync_outgoing_rows(&[entry]);
        history.clear();
        assert_eq!(history.list_len(), 0);
        assert_eq!(history.list.item_count(), 0);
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
        history.scroll_to_message(0, px(11.0));
        let request = history.start(Request::Before(history.before.unwrap())).unwrap();
        history.apply_delta(delete(410));
        assert_eq!(complete(&mut history, request, page([401, 410, 419])), Applied::Prepended);
        assert_eq!(&ids(&history)[..3], &[401, 419, 500]);
        assert_eq!(history.list_len(), history.list.item_count());
        let anchor = history.bookmark_offset();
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
        assert!(matches!(history.edge_request(6, false, false, false, false), Some(Request::Before(500))));
        assert!(history.edge_request(8, false, false, false, false).is_none());
        assert!(history.edge_request(PAGE_SIZE + 1, true, false, false, false).is_none());
        let id = history.start(Request::Before(500)).unwrap();
        assert!(history.edge_request(0, false, false, false, false).is_none());
        history.take(id).unwrap();
        history.failed_before = Some(500);
        assert!(history.edge_request(0, false, false, false, false).is_none());
        let jump = history.start(Request::Through(600)).unwrap();
        complete(&mut history, jump, page(551..=600));
        assert!(matches!(history.edge_request(history.list_len(), true, false, false, false), Some(Request::After(600))));
        assert!(matches!(history.edge_request(20, false, false, false, true), Some(Request::After(600))));
        history.failed_after = Some(600);
        assert!(history.edge_request(history.list_len(), true, false, false, true).is_none());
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
        assert_eq!(history.list_len(), history.list.item_count());
    }

    #[test]
    fn gap_rows_do_not_enter_the_timeline_and_track_page_exhaustion() {
        let mut h = ChatHistory::new(px(240.));
        h.reset(page(500..550));
        assert_eq!(h.row(0), Some(HistoryRow::OlderGap));
        assert_eq!(h.row(1), Some(HistoryRow::Message(0)));
        assert_eq!(h.row(50), Some(HistoryRow::Message(49)));
        assert_eq!(h.row(51), None);
        assert_eq!(h.list.item_count(), 51);
        h.apply_delta(Delta::Create(message(550)));
        h.apply_delta(delete(510));
        assert_eq!(h.list_len(), h.list.item_count());
        h.scroll_to_message(10, px(7.));
        let anchor_id = h.timeline.items()[10].id;
        let req = h.start(Request::Before(500)).unwrap();
        complete(&mut h, req, page(480..500));
        assert_eq!(h.row(0), Some(HistoryRow::Message(0)));
        assert_eq!(h.list.item_count(), h.timeline.items().len());
        let anchor = h.bookmark_offset();
        assert_eq!(h.timeline.items()[anchor.item_ix].id, anchor_id);
        assert_eq!(anchor.offset_in_item, px(7.));
    }

    #[test]
    fn exactly_fifty_confirmed_messages_do_not_create_a_gap() {
        let mut h = ChatHistory::new(px(240.));
        let mut all = page(1..=50);
        all.has_more = false;
        h.reset(all);
        assert!(!h.has_older());
        assert_eq!(h.list_len(), 50);
        assert_eq!(h.row(0), Some(HistoryRow::Message(0)));
    }

    #[test]
    fn exactly_fifty_confirmed_newer_messages_remove_the_lower_gap() {
        let mut h = ChatHistory::new(px(240.));
        let req = h.start(Request::Through(100)).unwrap();
        complete(&mut h, req, page([99, 100]));
        let req = h.start(Request::After(100)).unwrap();
        let mut last = page(101..=150);
        last.has_more = false;
        complete(&mut h, req, last);
        assert!(!h.browsing_history());
        assert_eq!(h.list_len(), 52);
        assert_eq!(h.list.item_count(), 52);
        assert_eq!(h.row(51), Some(HistoryRow::Message(51)));
    }

    #[test]
    fn scrolling_inside_older_gap_lands_near_the_previous_page() {
        let mut h = ChatHistory::new(px(240.));
        h.reset(page(500..550));
        h.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(350.) });
        assert_eq!(h.bookmark_offset().item_ix, 0);
        let req = h.start(Request::Before(500)).unwrap();
        complete(&mut h, req, page(450..500));
        assert_eq!(h.row(0), Some(HistoryRow::OlderGap));
        let anchor = h.bookmark_offset();
        assert!(h.timeline.items()[anchor.item_ix].id >= 494);
        assert!(h.timeline.items()[anchor.item_ix].id < 500);
        let req = h.start(Request::Before(450)).unwrap();
        complete(&mut h, req, page([]));
        assert!(!h.has_older());
        assert_eq!(h.list_len(), h.list.item_count());
    }

    #[test]
    fn scrolling_inside_newer_gap_replaces_it_without_following_latest() {
        let mut h = ChatHistory::new(px(240.));
        let req = h.start(Request::Through(100)).unwrap();
        complete(&mut h, req, page(51..=100));
        let gap = h.messages_end();
        assert_eq!(h.row(gap), Some(HistoryRow::NewerGap));
        h.list.scroll_to(ListOffset { item_ix: gap, offset_in_item: px(70.) });
        let req = h.start(Request::After(100)).unwrap();
        complete(&mut h, req, page(101..=150));
        assert_eq!(h.row(h.messages_end()), Some(HistoryRow::NewerGap));
        assert_eq!(h.timeline.items()[h.bookmark_offset().item_ix].id, 102);
        let req = h.start(Request::After(150)).unwrap();
        complete(&mut h, req, page(151..=153));
        assert!(!h.browsing_history());
        assert_eq!(h.list_len(), h.list.item_count());
        assert_eq!(h.timeline.items()[h.bookmark_offset().item_ix].id, 102);
    }

    #[test]
    fn visible_upper_gap_prefetches_even_if_the_short_history_is_bottom_aligned() {
        let mut h = ChatHistory::new(px(240.));
        h.reset(page(500..550));
        assert!(matches!(h.edge_request(h.list_len(), true, false, true, false), Some(Request::Before(500))));
        let req = h.start(Request::Before(500)).unwrap();
        h.take(req).unwrap();
        h.failed_before = Some(500);
        assert!(h.older_failed());
        assert!(h.edge_request(h.list_len(), true, false, true, false).is_none());
        h.clear();
        assert_eq!(h.list_len(), 0);
        assert_eq!(h.list.item_count(), 0);
        assert!(!h.older_failed());
    }

}
