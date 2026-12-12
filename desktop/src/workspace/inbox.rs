use super::{controls::icon_action, motion::Motion, notifications::Target, Workspace};
use crate::ui::controls::Button;
use crate::{
    appearance::AppearancePreferences,
    locale::tr,
    server_icons::{action_icon, initial, BELL, CHECK, CLOSE, HISTORY, INBOX, SETTINGS},
};
use gpui::{
    actions, div, prelude::*, px, AnyElement, App, Context, EntityId, FocusHandle, IntoElement,
    KeyBinding, RenderOnce, SharedString, Window,
};
use gpui_component::{button::ButtonVariants, text::TextView, Disableable, Selectable, Theme};
use postline_core::{InboxItem, InboxPage};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

const INBOX_CONTEXT: &str = "PostlineInbox";
actions!(postline_inbox, [CloseInbox]);
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseInbox, Some(INBOX_CONTEXT))]);
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Unread,
    Mentions,
    Saved,
    Channels,
}
impl Tab {
    pub(super) fn bookmarks(self) -> bool {
        matches!(self, Self::Saved | Self::Channels)
    }
}
struct OpenInbox {
    motion: Motion,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    sequence: u64,
}
#[derive(Default)]
pub(super) struct Inbox {
    pub trigger: Arc<Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    pub bookmarks_trigger: Arc<Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    open: Option<OpenInbox>,
    pub tab: Tab,
    pub items: Vec<InboxItem>,
    pub dirty: bool,
    pub loading: bool,
    pub read_pending: bool,
    pub error: Option<String>,
    pub next: Option<String>,
    generation: u64,
    sequence: u64,
    refresh_sequence: u64,
    refreshing: bool,
    collapsed: HashSet<String>,
    read_positions: HashMap<String, u64>,
}
impl Inbox {
    pub fn is_open(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| !open.motion.closing())
    }
    pub fn visible(&self) -> bool {
        self.open.is_some()
    }
    pub fn unread_count(&self) -> usize {
        self.items.iter().filter(|item| item.unread).count()
    }
    fn apply_page(&mut self, page: InboxPage, more: bool) {
        if !more {
            self.items.clear();
        }
        for mut item in page.items {
            if self
                .read_positions
                .get(&item.hit.message.channel_id)
                .is_some_and(|id| item.hit.message.id <= *id)
            {
                item.unread = false;
            }
            if self.tab == Tab::Unread && !item.unread {
                continue;
            }
            if let Some(existing) = self
                .items
                .iter_mut()
                .find(|existing| existing.hit.message.id == item.hit.message.id)
            {
                *existing = item;
            } else {
                self.items.push(item);
            }
        }
        self.items
            .sort_by_key(|item| std::cmp::Reverse(item.hit.message.id));
        self.next = page.next_before_id;
    }
    pub(super) fn read_through(&mut self, channel: &str, id: u64) {
        let read = self.read_positions.entry(channel.into()).or_default();
        *read = (*read).max(id);
        for item in &mut self.items {
            if item.hit.message.channel_id == channel && item.hit.message.id <= *read {
                item.unread = false;
            }
        }
        if self.tab == Tab::Unread {
            self.items.retain(|item| item.unread);
        }
    }
}
impl Workspace {
    pub(super) fn hide_inbox_for_search(&mut self, cx: &mut Context<Self>) {
        if self.inbox.open.take().is_some() {
            cx.notify();
        }
    }
    pub(super) fn toggle_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = if self.inbox.tab.bookmarks() { Tab::Unread } else { self.inbox.tab };
        self.toggle_inbox_panel(tab, window, cx);
    }

    pub(super) fn toggle_bookmarks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = if self.inbox.tab.bookmarks() { self.inbox.tab } else { Tab::Saved };
        self.toggle_inbox_panel(tab, window, cx);
    }

    fn toggle_inbox_panel(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_open() && self.inbox.tab == tab {
            self.close_inbox(window, cx);
            return;
        }
        if self.session.is_none() || self.modal.is_some() {
            return;
        }
        let switched = self.inbox.tab != tab;
        if switched {
            self.inbox.tab = tab;
            self.inbox.items.clear();
            self.inbox.next = None;
        }
        self.dismiss_mini_profile_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.dismiss_context_menu_now(window, cx);
        self.search.quick_open = false;
        self.presence_menu_open = false;
        self.inbox.sequence += 1;
        if let Some(open) = self.inbox.open.as_mut() {
            // Closing did not yet discard the contents, focus or media. Reuse
            // them rather than flickering and issuing another HTTP request.
            open.sequence = self.inbox.sequence;
            if !open.focus.contains_focused(window, cx) {
                open.previous = window.focused(cx);
            }
            open.focus.focus(window);
            open.motion.reopen(cx.global::<AppearancePreferences>().options.animate_modals);
            if switched || (self.inbox.dirty && !self.inbox.loading) {
                self.load_inbox(false, cx);
            }
            cx.notify();
            return;
        }
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        focus.focus(window);
        self.inbox.open = Some(OpenInbox {
            motion: Motion::themed(
                cx, crate::appearance::themes::MotionKind::Popups,
                cx.global::<AppearancePreferences>().options.animate_modals,
                130,
                95,
            ),
            focus,
            previous,
            sequence: self.inbox.sequence,
        });
        self.load_inbox(false, cx);
        cx.notify();
    }
    pub(super) fn close_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(open) = &mut self.inbox.open else {
            return;
        };
        if open.motion.closing() {
            return;
        }
        let Some(duration) = open.motion.close(animated) else {
            self.dismiss_inbox_now(window, cx);
            return;
        };
        let sequence = open.sequence;
        let timer = cx.background_executor().timer(duration);
        cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view
                    .inbox
                    .open
                    .as_ref()
                    .is_some_and(|open| open.sequence == sequence && open.motion.closing())
                {
                    view.dismiss_inbox_now(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn dismiss_inbox_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.inbox.open.take() {
            self.media_scheduler.clear(super::media_player::Surface::Inbox);
            self.close_media_on(super::media_player::Surface::Inbox, cx);
            if open.focus.contains_focused(window, cx) || open.focus.is_focused(window) {
                if let Some(previous) = open.previous {
                    previous.focus(window);
                } else {
                    window.blur();
                }
            }
            cx.notify();
        }
    }
    pub(super) fn invalidate_inbox(&mut self, cx: &mut Context<Self>) {
        self.inbox.dirty = true;
        self.inbox.refresh_sequence += 1;
        if !self.inbox.is_open() || self.inbox.refreshing {
            return;
        }
        self.inbox.refreshing = true;
        let account = self.account_revision;
        let timer = cx.background_executor().timer(Duration::from_millis(450));
        cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                view.inbox.refreshing = false;
                if view.inbox.is_open() && !view.inbox.loading {
                    view.load_inbox(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn load_inbox(&mut self, more: bool, cx: &mut Context<Self>) {
        if self.inbox.tab.bookmarks() {
            self.inbox.generation += 1;
            self.inbox.loading = false;
            self.inbox.error = None;
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if more && (self.inbox.loading || self.inbox.next.is_none()) {
            return;
        }
        self.inbox.generation += 1;
        let generation = self.inbox.generation;
        let account = self.account_revision;
        let refresh = self.inbox.refresh_sequence;
        let tab = self.inbox.tab;
        let before = if more { self.inbox.next.clone() } else { None };
        self.inbox.loading = true;
        self.inbox.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.inbox(&session, tab == Tab::Mentions, before.as_deref())
                .await
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account || view.inbox.generation != generation {
                    return;
                }
                view.inbox.loading = false;
                match result {
                    Ok(Ok(page)) => {
                        view.inbox.apply_page(page, more);
                        view.inbox.dirty = view.inbox.refresh_sequence != refresh;
                    }
                    Ok(Err(error)) => view.inbox.error = Some(error.to_string()),
                    Err(error) => view.inbox.error = Some(error.to_string()),
                }
                if view.inbox.dirty && view.inbox.is_open() && view.inbox.error.is_none() {
                    view.invalidate_inbox(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn apply_inbox_read(&mut self, channel: &str, id: u64, cx: &mut Context<Self>) {
        self.read_state.confirm(channel, id);
        self.inbox.read_through(channel, id);
        let remaining = self.locally_remaining_unread(channel, id);
        self.home.mark_dm_read(channel, id, remaining);
        let update = |entry: &mut postline_core::Channel| {
            if entry.id == channel && id > super::read_state::parse_read_id(entry.last_read_message_id.as_deref()) {
                entry.last_read_message_id = Some(id.to_string());
                if let Some(remaining) = remaining {
                    entry.unread_count = remaining;
                }
            }
        };
        if let Some(active) = &mut self.channel {
            update(active);
        }
        for entry in &mut self.channels {
            update(entry);
        }
        for snapshot in self.server_cache.entries.values_mut() {
            for entry in &mut snapshot.channels {
                update(entry);
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_inbox_badges(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let account = self.account_revision;
        let server = self.server.as_ref().map(|s| s.id.clone());
        let selected = server.clone();
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            let channels = async {
                if let Some(server) = server {
                    api.channels(&session, &server).await
                } else {
                    Ok(Vec::new())
                }
            };
            tokio::join!(channels, api.direct_messages(&session))
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                if let Ok((channels, dms)) = result {
                    if selected == view.server.as_ref().map(|s| s.id.clone()) {
                        if let Ok(channels) = channels {
                            for current in &mut view.channels {
                                if let Some(fresh) = channels.iter().find(|c| c.id == current.id) {
                                    let current_read = current.last_read_message_id.as_deref()
                                        .and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
                                    let fresh_read = fresh.last_read_message_id.as_deref()
                                        .and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
                                    // An older HTTP response must never roll back a
                                    // newer local/Gateway read acknowledgement.
                                    if fresh_read >= current_read {
                                        current.unread_count = fresh.unread_count;
                                        current.last_read_message_id = fresh.last_read_message_id.clone();
                                    }
                                }
                            }
                            if let Some(active) = &mut view.channel {
                                if let Some(fresh) = channels.iter().find(|c| c.id == active.id) {
                                    let current_read = active.last_read_message_id.as_deref()
                                        .and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
                                    let fresh_read = fresh.last_read_message_id.as_deref()
                                        .and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
                                    if fresh_read >= current_read {
                                        active.unread_count = fresh.unread_count;
                                        active.last_read_message_id = fresh.last_read_message_id.clone();
                                    }
                                }
                            }
                        }
                    }
                    if let Ok(dms) = dms {
                        view.home.replace_dms(dms);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn mark_inbox_read(&mut self, only: Option<String>, cx: &mut Context<Self>) {
        if self.inbox.read_pending {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let mut targets = HashMap::<String, u64>::new();
        for item in &self.inbox.items {
            let message = &item.hit.message;
            if item.unread
                && only
                    .as_ref()
                    .is_none_or(|channel| *channel == message.channel_id)
            {
                let entry = targets.entry(message.channel_id.clone()).or_default();
                *entry = (*entry).max(message.id);
            }
        }
        if targets.is_empty() {
            return;
        }
        self.inbox.read_pending = true;
        self.inbox.error = None;
        let account = self.account_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            let mut results = Vec::new();
            for (channel, id) in targets {
                let result = api.mark_read(&session, &channel, id).await;
                results.push((channel, id, result.map_err(|error| error.to_string())));
            }
            results
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                view.inbox.read_pending = false;
                view.refresh_inbox_badges(cx);
                match result {
                    Ok(results) => {
                        for (channel, id, result) in results {
                            match result {
                                Ok(()) => view.apply_inbox_read(&channel, id, cx),
                                Err(error) => view.inbox.error = Some(error),
                            }
                        }
                    }
                    Err(error) => view.inbox.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn inbox_layer(
        &self,
        window: &Window,
        surface: EntityId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.inbox.open.as_ref()?;
        let progress = open.motion.frame(window, surface);
        let width = (f32::from(window.viewport_size().width) - 24.).clamp(200., 480.);
        let bookmarks = self.inbox.tab.bookmarks();
        let trigger = if bookmarks { &self.inbox.bookmarks_trigger } else { &self.inbox.trigger };
        let anchor = trigger.lock().ok().and_then(|bounds| *bounds);
        let top = if bookmarks {
            anchor.map_or(px(crate::title_bar::HEIGHT + 4.), |bounds| bounds.top())
        } else { anchor.map_or(px(crate::title_bar::HEIGHT + 4.), |bounds| bounds.bottom() + px(4.)) };
        let right = anchor.map_or(px(12.), |bounds| {
            let viewport = window.viewport_size().width;
            if bookmarks && bounds.left() > viewport / 2. {
                viewport - bounds.left() + px(6.)
            } else if bookmarks {
                (viewport - bounds.right() - px(width + 6.)).max(px(8.))
            } else {
                (viewport - bounds.right()).max(px(8.))
            }
        });
        let width = width.min((f32::from(window.viewport_size().width - right) - 8.).max(1.));
        let height = (f32::from(window.viewport_size().height - top) - 12.).clamp(140., 700.);
        let colors = Theme::global(cx).colors;
        Some(
            div()
                .id("inbox-popover")
                .debug_selector(|| "inbox-popover".into())
                .absolute()
                .right(right)
                .top(top)
                .w(px(width))
                .h(px(height))
                .min_w(px(0.))
                .flex()
                .flex_col()
                .occlude()
                .key_context(INBOX_CONTEXT)
                .track_focus(&open.focus)
                .on_action(
                    cx.listener(|view, _: &CloseInbox, window, cx| view.close_inbox(window, cx)),
                )
                .on_mouse_down_out(
                    cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                        if [&view.inbox.trigger, &view.inbox.bookmarks_trigger].iter().any(|trigger| {
                            trigger.lock().ok().and_then(|bounds| *bounds)
                                .is_some_and(|bounds| bounds.contains(&event.position))
                        }) {
                            return;
                        }
                        view.close_inbox(window, cx);
                    }),
                )
                .bg(colors.popover)
                .text_color(colors.popover_foreground)
                .border_1()
                .border_color(colors.border)
                .rounded(Theme::global(cx).radius)
                .shadow_lg()
                .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                // Keep this content surface live; the workspace beneath is cached.
                // The paint transition affects the entire popup subtree.
                .child(self.inbox_content_surface.clone())
                .when(open.motion.closing(), |body| {
                    body.child(div().absolute().inset_0().occlude())
                })
                .into_any_element(),
        )
    }
    pub(super) fn inbox_contents(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let previews = self.media_scheduler.batch(super::media_player::Surface::Inbox);
        let view = cx.weak_entity();
        let count = self.inbox.unread_count();
        let busy = self.inbox.read_pending;
        let saved = self.inbox.tab.bookmarks();
        let mut groups = Vec::<(String, Vec<&InboxItem>)>::new();
        for item in &self.inbox.items {
            if let Some((_, items)) = groups
                .iter_mut()
                .find(|(id, _)| *id == item.hit.message.channel_id)
            {
                items.push(item);
            } else {
                groups.push((item.hit.message.channel_id.clone(), vec![item]));
            }
        }
        div()
            .relative()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_3()
                    .flex_shrink_0()
                    .child(action_icon(if saved { crate::server_icons::BOOKMARK } else { INBOX }).size(px(18.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(if saved { tr("chat_tools.bookmarks") } else { tr("common.inbox") }),
                    )
                    .when(!saved, |header| header.child(
                        icon_action(
                            "inbox-read-all",
                            tr("inbox.mark_displayed_as_read"),
                            CHECK,
                        )
                        .disabled(busy || count == 0)
                        .on_click(cx.listener(|view, _, _, cx| view.mark_inbox_read(None, cx))),
                    )
                    .child(
                        icon_action("inbox-refresh", tr("common.refresh"), HISTORY)
                            .disabled(self.inbox.loading)
                            .on_click(cx.listener(|view, _, _, cx| view.load_inbox(false, cx))),
                    )
                    )
                    .when(!saved, |header| header.child(
                        icon_action(
                            "inbox-settings",
                            tr("inbox.notification_settings"),
                            SETTINGS,
                        )
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_notification_settings(None, window, cx)
                        })),
                    ))
                    .child(
                        icon_action("inbox-close", tr("common.close"), CLOSE).on_click(
                            cx.listener(|view, _, window, cx| view.close_inbox(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .children(
                        (if saved {
                            [(Tab::Saved, tr("chat_tools.saved_messages")), (Tab::Channels, tr("chat_tools.saved_channels"))]
                        } else {
                            [(Tab::Unread, tr("inbox.unreads")), (Tab::Mentions, tr("common.mentions"))]
                        }).map(|(tab, label)| {
                            Button::new(match tab {
                                Tab::Unread => "inbox-unread-tab",
                                Tab::Mentions => "inbox-mentions-tab",
                                Tab::Saved => "inbox-saved-tab",
                                Tab::Channels => "inbox-saved-channels-tab",
                            })
                            .ghost()
                            .selected(tab == self.inbox.tab)
                            .h(px(34.))
                            .label(label)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    if view.inbox.tab != tab {
                                        view.inbox.tab = tab;
                                        view.inbox.items.clear();
                                        view.inbox.next = None;
                                        view.load_inbox(false, cx);
                                    }
                                },
                            ))
                        }),
                    ),
            )
            .when(self.inbox.tab == Tab::Saved, |body| body.child(self.saved_message_list(cx)))
            .when(self.inbox.tab == Tab::Channels, |body| body.child(self.saved_channel_list(cx)))
            .when(!saved, |body| body.child(
                div()
                    .id("inbox-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .overflow_y_scroll()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(self.inbox.error.iter().map(|error| {
                        div()
                            .text_sm()
                            .text_color(colors.danger)
                            .child(error.clone())
                            .child(
                                Button::new("inbox-retry")
                                    .ghost()
                                    .label(tr("common.retry"))
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.load_inbox(false, cx)),
                                    ),
                            )
                    }))
                    .when(self.inbox.loading, |body| {
                        body.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(tr("common.loading")),
                        )
                    })
                    .when(
                        self.inbox.items.is_empty()
                            && !self.inbox.loading
                            && self.inbox.error.is_none(),
                        |body| {
                            body.child(
                                div()
                                    .py_6()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(if self.inbox.tab == Tab::Unread {
                                        tr("inbox.you_re_all_caught_up_new_messages_will_appear_here")
                                    } else {
                                        tr("inbox.no_mentions_yet")
                                    }),
                            )
                        },
                    )
                    .children(groups.into_iter().map(|(id, mut items)| {
                        let first = items[0];
                        let title = first.hit.channel_name.clone();
                        let server =
                            first.hit.server_name.clone().unwrap_or_else(|| {
                                tr("common.direct_messages").into()
                            });
                        let target = if let Some(dm) = self.home.find_dm(&id) {
                            Target::channel(id.clone(), dm.channel().name, true)
                        } else {
                            Target::channel(id.clone(), title.clone(), first.hit.is_dm)
                        };
                        let unread = items.iter().filter(|item| item.unread).count();
                        let collapsed = self.inbox.collapsed.contains(&id);
                        let read_channel = id.clone();
                        let collapse = id.clone();
                        items.sort_by_key(|item| item.hit.message.id);
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(colors.border)
                            .rounded(Theme::global(cx).radius)
                            .bg(colors.background)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .p_2()
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .size(px(28.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(Theme::global(cx).radius)
                                            .bg(colors.accent)
                                            .text_sm()
                                            .child(initial(&server)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_sm()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .child(if first.hit.is_dm {
                                                        title
                                                    } else {
                                                        format!("# {title}")
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(colors.muted_foreground)
                                                    .child(server),
                                            ),
                                    )
                                    .when(unread > 0, |header| {
                                        header.child(
                                            div()
                                                .flex_shrink_0()
                                                .px_1()
                                                .text_xs()
                                                .bg(colors.accent)
                                                .text_color(colors.accent_foreground)
                                                .rounded(Theme::global(cx).radius)
                                                .child(unread.to_string()),
                                        )
                                    })
                                    .child(
                                        icon_action(
                                            SharedString::from(format!("inbox-mute-{id}")),
                                            tr("common.notifications"),
                                            BELL,
                                        )
                                        .size(px(28.))
                                        .min_w(px(28.))
                                        .on_click(
                                            cx.listener(move |view, _, window, cx| {
                                                view.open_notification_settings(
                                                    Some(target.clone()),
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_action(
                                            SharedString::from(format!("inbox-read-{id}")),
                                            tr("inbox.mark_as_read"),
                                            CHECK,
                                        )
                                        .size(px(28.))
                                        .min_w(px(28.))
                                        .disabled(busy || unread == 0)
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.mark_inbox_read(Some(read_channel.clone()), cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "inbox-collapse-{id}"
                                        )))
                                        .ghost()
                                        .size(px(26.))
                                        .p_0()
                                        .child(if collapsed { "›" } else { "⌄" })
                                        .tooltip(tr("inbox.collapse_expand"))
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if !view.inbox.collapsed.remove(&collapse) {
                                                    view.inbox.collapsed.insert(collapse.clone());
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                            .when(!collapsed, |body| {
                                body.children(
                                    items.into_iter().map(|item| {
                                        self.inbox_message(item, previews.row(), cx)
                                    }),
                                )
                            })
                    }))
                    .when(self.inbox.next.is_some(), |body| {
                        body.child(
                            Button::new("inbox-more")
                                .ghost()
                                .label(tr("inbox.load_more"))
                                .disabled(self.inbox.loading)
                                .on_click(cx.listener(|view, _, _, cx| view.load_inbox(true, cx))),
                        )
                    }),
            ))
            .child(gpui::canvas(|_, _, _| {}, move |_, _, window, cx| {
                previews.flush(&view, window, cx);
            }).absolute().inset_0())
    }
    fn inbox_message(&self, item: &InboxItem, previews: super::media_scheduler::Row, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let message = &item.hit.message;
        let target = super::message_jump::MessageTarget::from_hit(&item.hit);
        let id = message.id;
        let date = super::chat::message_time(message)
            .map(|date| crate::locale::date(&date, crate::locale::DateStyle::MessageDateTime))
            .unwrap_or_default();
        div()
            .min_w(px(0.))
            .p_3()
            .border_t_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .min_w(px(0.))
                    .child(self.person_avatar(
                        &item.hit.author_name,
                        message.author_avatar_url.as_deref(),
                        px(32.),
                        cx.weak_entity(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(item.hit.author_name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(date),
                            ),
                    )
                    .when(item.mentioned, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .px_1()
                                .rounded(Theme::global(cx).radius)
                                .bg(colors.accent)
                                .text_color(colors.accent_foreground)
                                .child("@"),
                        )
                    })
                    .child(
                        icon_action(
                            SharedString::from(format!("inbox-jump-{id}")),
                            tr("inbox.jump_to_message"),
                            crate::server_icons::CHAT,
                        )
                        .size(px(28.))
                        .min_w(px(28.))
                        .disabled(target.is_none())
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                if let Some(target) = target.clone() {
                                    view.open_message_target(target, window, cx);
                                }
                            },
                        )),
                    ),
            )
            .when(!message.content.is_empty(), |body| {
                body.child(div().min_w(px(0.)).text_sm().child(InboxText {
                    key: SharedString::from(format!("inbox-message-{id}")),
                    content: message.content.clone(),
                }))
            })
            .children(
                message.media.iter().enumerate().map(|(index, media)| {
                    super::attachments::media_card(
                        media,
                        super::media_player::Location {
                            surface: super::media_player::Surface::Inbox,
                            message: id,
                            index,
                        },
                        cx.weak_entity(),
                        self,
                        previews.clone(),
                        super::attachments::CardPresentation::default(),
                        cx,
                    )
                }),
            )
            .children(message.sticker_id.as_deref().map(super::chat_picker::render_sticker))
            .children(message.embeds.iter().enumerate().map(|(index, card)| {
                super::embeds::render_embed(
                    card,
                    &format!("inbox-embed-{id}-{index}"),
                    cx.weak_entity(),
                    Some((super::media_player::Surface::Inbox, id)),
                    Some(previews.clone()),
                )
            }))
            .when(
                message.content.is_empty() && message.embeds.is_empty() && message.media.is_empty()
                    && message.sticker_id.is_none(),
                |body| {
                    body.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(tr("inbox.attachment_open_message")),
                    )
                },
            )
    }
}

#[derive(IntoElement)]
struct InboxText {
    key: SharedString,
    content: String,
}
impl RenderOnce for InboxText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        TextView::html(
            self.key,
            super::embeds::rich_html(&self.content),
            window,
            cx,
        )
        .selectable(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: u64, channel: &str) -> InboxItem {
        serde_json::from_value(serde_json::json!({"message":{"id":id.to_string(),"channelId":channel,"authorId":"u","content":"text","kind":"text"},"authorName":"User","channelName":"Channel","serverId":null,"serverName":null,"isDm":true,"unread":true,"mentioned":true})).unwrap()
    }
    #[test]
    fn late_snapshot_cannot_restore_messages_marked_read_on_another_device() {
        let mut inbox = Inbox::default();
        inbox.read_through("c", 20);
        inbox.apply_page(
            InboxPage {
                items: vec![item(10, "c"), item(21, "c"), item(19, "other")],
                next_before_id: None,
            },
            false,
        );
        assert_eq!(
            inbox
                .items
                .iter()
                .map(|i| i.hit.message.id)
                .collect::<Vec<_>>(),
            vec![21, 19]
        );
    }
    #[test]
    fn read_mentions_stay_visible_and_pagination_never_duplicates_messages() {
        let mut inbox = Inbox {
            tab: Tab::Mentions,
            ..Default::default()
        };
        inbox.apply_page(
            InboxPage {
                items: vec![item(10, "c"), item(11, "c")],
                next_before_id: Some("10".into()),
            },
            false,
        );
        inbox.read_through("c", 11);
        inbox.read_through("c", 2);
        inbox.apply_page(
            InboxPage {
                items: vec![item(10, "c"), item(9, "c")],
                next_before_id: None,
            },
            true,
        );
        assert_eq!(
            inbox
                .items
                .iter()
                .map(|i| i.hit.message.id)
                .collect::<Vec<_>>(),
            vec![11, 10, 9]
        );
        assert!(inbox.items.iter().all(|item| !item.unread));
    }
}
