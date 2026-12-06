use crate::locale::tr;
use crate::ui::controls::Button;
use crate::ui::menu::{Item, Menu};
use chrono::{DateTime, Local};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    div, point, px, App, AppContext, Context, Entity, IntoElement, ScrollHandle, WeakEntity, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Enter, Input, InputState},
    Disableable, Selectable, Theme,
};
use postline_core::{DirectMessage, DmFolder, DmPreferences, Relationship, RelationshipType};
use serde_json::json;

use super::{
    motion,
    panels::PanelLayout,
    render::{icon_button, navigation, notice},
    smooth_scroll::VerticalRegion,
    Workspace,
};
use crate::{
    appearance::AppearancePreferences,
    server_icons::{action_icon, CHAT, CHECK, CLOSE, PEOPLE, SEARCH},
};

const HOME_FRESH_FOR: Duration = Duration::from_secs(30);

fn dm_peer_id<'a>(dm: &'a DirectMessage, own: &str) -> Option<&'a str> {
    if dm.is_group { return None; }
    let mut peers = dm.recipient_id.as_deref().into_iter()
        .chain(dm.recipients.iter().map(|recipient| recipient.id.as_str()))
        .filter(|id| !id.is_empty() && *id != own);
    let peer = peers.next()?;
    peers.all(|id| id == peer).then_some(peer)
}

fn home_snapshot_is_fresh(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|instant| now.saturating_duration_since(instant) < HOME_FRESH_FOR)
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Online,
    #[default]
    All,
    Requests,
    Add,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum HomeView {
    #[default]
    Chats,
    Friends,
}

#[derive(Clone, Default, PartialEq, Eq)]
enum ChatFilter {
    #[default]
    All,
    Archived,
    Folder(String),
}

/// The wheel changes the *target*, while a single critically damped spring
/// approaches it. Retaining velocity avoids a stop/start on rapid wheel ticks.
#[derive(Clone, Copy)]
struct FolderScrollMotion {
    target: f32,
    velocity: f32,
    last_frame: Instant,
}

#[derive(Clone)]
enum FolderEdit {
    New,
    Rename(String),
}

#[derive(Clone)]
enum FolderAction {
    Create(String),
    Rename(String, String),
    Delete(String),
}

/// In-memory only: the visible Home lists of an inactive, saved account.
/// No session tokens or passwords. Revalidated immediately on activation.
#[derive(Clone)]
pub(super) struct HomeSnapshot {
    friends: Vec<Relationship>,
    dms: Vec<DirectMessage>,
    folders: Vec<DmFolder>,
    last_refresh: Option<Instant>,
}

pub(super) struct Home {
    pub(super) view: HomeView,
    tab: Tab,
    friend_username: Entity<InputState>,
    friend_search: Entity<InputState>,
    conversation_search: Entity<InputState>,
    friends: Vec<Relationship>,
    dms: Vec<DirectMessage>,
    folders: Vec<DmFolder>,
    chat_filter: ChatFilter,
    folder_menu_open: bool,
    folder_popup: Option<FolderPopup>,
    folder_sequence: u64,
    folder_trigger: Arc<Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    // Reuse the handle across renders so folder scrolling never snaps back.
    folder_scroll: ScrollHandle,
    folder_scroll_motion: Option<FolderScrollMotion>,
    folder_scroll_epoch: u64,
    manage_dm: Option<String>,
    dm_action_pending: bool,
    folder_edit: Option<FolderEdit>,
    folder_name: Entity<InputState>,
    folder_busy: bool,
    confirm_folder_delete: Option<String>,
    loading: bool,
    // One batch consists of three independent HTTP requests. A slow friends
    // endpoint must not hold back the DM list or folder navigation.
    refresh_epoch: u64,
    refresh_pending: u8,
    refresh_queued: bool,
    last_refresh: Option<Instant>,
    busy: bool,
    feedback: Option<Result<String, String>>,
    load_error: Option<String>,
    refresh: Option<gpui::Task<()>>,
}

impl Home {
    pub(super) fn known_user_name(&self, user: &str) -> Option<&str> {
        self.friends.iter().find(|friend| friend.user_id == user).map(Relationship::label)
            .or_else(|| self.dms.iter().find_map(|dm| {
                if dm.recipient_id.as_deref() == Some(user) {
                    if let Some(name) = dm.recipient_display_name.as_deref().or(dm.recipient_username.as_deref()) {
                        return Some(name);
                    }
                }
                dm.recipients.iter().find(|recipient| recipient.id == user)
                    .map(|recipient| recipient.label())
            }))
    }

    pub(super) fn snapshot(&self) -> Option<HomeSnapshot> {
        if self.last_refresh.is_none()
            && self.friends.is_empty()
            && self.dms.is_empty()
            && self.folders.is_empty()
        {
            return None;
        }
        Some(HomeSnapshot {
            friends: self.friends.clone(),
            dms: self.dms.clone(),
            folders: self.folders.clone(),
            last_refresh: self.last_refresh,
        })
    }

    pub(super) fn restore_snapshot(&mut self, snapshot: HomeSnapshot) {
        self.friends = snapshot.friends;
        self.dms = snapshot.dms;
        self.folders = snapshot.folders;
        self.last_refresh = snapshot.last_refresh;
        // A restored snapshot never inherits in-flight work or errors.
        self.loading = false;
        self.refresh_pending = 0;
        self.refresh_queued = false;
        self.load_error = None;
        self.sort_dms();
    }

    /// A window-scoped HTTP callback cannot finish after X destroyed its Window.
    /// Unstick its busy indicators before requesting fresh data on reattachment.
    pub(super) fn reset_window_tasks(&mut self) {
        self.refresh_epoch = self.refresh_epoch.wrapping_add(1);
        self.refresh_pending = 0;
        self.refresh_queued = false;
        self.loading = false;
        self.folder_busy = false;
    }

    pub(super) fn is_group_dm(&self, channel_id: &str) -> bool {
        self.dms.iter().any(|dm| dm.id == channel_id && dm.is_group)
    }

    pub(super) fn find_dm(&self, channel_id: &str) -> Option<DirectMessage> {
        self.dms.iter().find(|dm| dm.id == channel_id).cloned()
    }

    pub(super) fn replace_dms(&mut self, mut dms: Vec<DirectMessage>) {
        let old: HashMap<_, _> = self.dms.iter().map(|dm| (dm.id.as_str(), dm)).collect();
        for dm in &mut dms {
            if let Some(previous) = old.get(dm.id.as_str()) {
                if super::read_state::parse_read_id(dm.last_read_message_id.as_deref())
                    < super::read_state::parse_read_id(previous.last_read_message_id.as_deref())
                {
                    dm.last_read_message_id.clone_from(&previous.last_read_message_id);
                    dm.unread_count = previous.unread_count;
                }
            }
        }
        self.dms = dms;
        self.sort_dms();
    }

    fn sort_dms(&mut self) {
        self.dms.sort_by(|a, b| {
            a.archived
                .cmp(&b.archived)
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| b.last_message_at.cmp(&a.last_message_at))
                .then_with(|| b.id.cmp(&a.id))
        });
    }

    pub(super) fn mark_dm_read(&mut self, channel_id: &str, up_to: u64, remaining: Option<u64>) {
        for dm in &mut self.dms {
            if dm.id == channel_id {
                let current = dm
                    .last_read_message_id
                    .as_deref()
                    .and_then(|id| id.parse::<u64>().ok())
                    .unwrap_or(0);
                if up_to > current {
                    dm.last_read_message_id = Some(up_to.to_string());
                    if let Some(remaining) = remaining {
                        dm.unread_count = remaining;
                    }
                }
            }
        }
    }

    pub(super) fn update_friend_presence(&mut self, user_id: &str, status: &str) {
        for friend in &mut self.friends {
            if friend.user_id == user_id {
                friend.status = status.to_owned();
            }
        }
    }

    // Lightweight optimistic update for the conversation list. The periodic
    // /me/dms refresh remains authoritative for the unread total and order.
    pub(super) fn note_dm_message(&mut self, message: &postline_core::Message, unread: bool) {
        let Some(index) = self.dms.iter().position(|dm| dm.id == message.channel_id) else {
            return;
        };
        let entry = &mut self.dms[index];
        let stamp = message.ts.and_then(|ts| i64::try_from(ts).ok());
        if stamp.is_some_and(|stamp| stamp < entry.last_message_at.unwrap_or(i64::MIN)) {
            return;
        }
        entry.last_message_content = Some(message.content.clone());
        entry.last_message_kind = Some(message.kind.clone());
        entry.last_message_author_id = Some(message.author_id.clone());
        entry.last_message_at = stamp;
        if unread {
            entry.unread_count = entry.unread_count.saturating_add(1);
        }
        self.sort_dms();
    }

    pub(super) fn update_language(&self, window: &mut Window, cx: &mut Context<Workspace>) {
        self.friend_username.update(cx, |input, cx| {
            input.set_placeholder(tr("home.username_placeholder"), window, cx)
        });
        self.folder_name.update(cx, |input, cx| {
            input.set_placeholder(tr("home.folder_name"), window, cx)
        });
        self.friend_search.update(cx, |input, cx| {
            input.set_placeholder(tr("home.search_friends"), window, cx);
        });
        self.conversation_search.update(cx, |input, cx| {
            input.set_placeholder(tr("home.find_a_conversation"), window, cx);
        });
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            view: HomeView::Chats,
            tab: Tab::All,
            friend_username: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("home.username_placeholder"))),
            friend_search: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("home.search_friends"))),
            conversation_search: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("home.find_a_conversation"))),
            friends: Vec::new(),
            dms: Vec::new(),
            folders: Vec::new(),
            chat_filter: ChatFilter::All,
            folder_menu_open: false,
            folder_popup: None,
            folder_sequence: 0,
            folder_trigger: Arc::default(),
            folder_scroll: ScrollHandle::new(),
            folder_scroll_motion: None,
            folder_scroll_epoch: 0,
            manage_dm: None,
            dm_action_pending: false,
            folder_edit: None,
            folder_name: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("home.folder_name"))),
            folder_busy: false,
            confirm_folder_delete: None,
            loading: false,
            refresh_epoch: 0,
            refresh_pending: 0,
            refresh_queued: false,
            last_refresh: None,
            busy: false,
            feedback: None,
            load_error: None,
            refresh: None,
        }
    }
}

enum SocialAction {
    Add { username: String },
    Accept(String),
    Remove(String),
    OpenDm(String),
}

enum Outcome {
    Request { accepted: bool },
    RelationshipChanged,
    Dm(DirectMessage),
}

impl Workspace {
    /// Queue a mouse-wheel step for the folder strip. Precise pixel deltas
    /// (touchpads) must bypass this path and remain native GPUI scrolling.
    /// Returns false if the strip cannot scroll, allowing the wheel to bubble.
    fn ease_folder_scroll(
        &mut self,
        amount: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let handle = &self.home.folder_scroll;
        let max = f32::from(handle.max_offset().width).max(0.0);
        if max <= 0.0 || amount.abs() < f32::EPSILON {
            return false;
        }

        let current = f32::from(handle.offset().x);
        let base = self
            .home
            .folder_scroll_motion
            .map(|motion| motion.target)
            .unwrap_or(current);
        let target = (base + amount).clamp(-max, 0.0);
        if (target - current).abs() < 0.1 && self.home.folder_scroll_motion.is_none() {
            return false;
        }

        if let Some(motion) = &mut self.home.folder_scroll_motion {
            // Crucially: do not restart the animation or discard its velocity.
            motion.target = target;
        } else {
            self.home.folder_scroll_motion = Some(FolderScrollMotion {
                target,
                velocity: 0.0,
                last_frame: Instant::now(),
            });
            self.home.folder_scroll_epoch = self.home.folder_scroll_epoch.wrapping_add(1);
            Self::animate_folder_scroll(cx.weak_entity(), self.home.folder_scroll_epoch, window);
        }
        true
    }

    fn animate_folder_scroll(weak: WeakEntity<Self>, epoch: u64, window: &Window) {
        window.on_next_frame(move |window, cx| {
            let next = weak
                .update(cx, |view, cx| {
                    if view.home.folder_scroll_epoch != epoch {
                        return false;
                    }
                    let handle = view.home.folder_scroll.clone();
                    let Some(motion) = &mut view.home.folder_scroll_motion else {
                        return false;
                    };

                    let now = Instant::now();
                    // Avoid a large leap after lagging frames or window suspension.
                    let dt = now
                        .duration_since(motion.last_frame)
                        .as_secs_f32()
                        .clamp(0.001, 0.05);
                    motion.last_frame = now;
                    let max = f32::from(handle.max_offset().width).max(0.0);
                    let current = f32::from(handle.offset().x);
                    let target = motion.target.clamp(-max, 0.0);

                    // Critically damped spring: smooth initial acceleration, smooth
                    // braking and continuous velocity when more wheel ticks arrive.
                    // omega = 2 / response_time, response_time = 100 ms.
                    let omega = 20.0_f32;
                    let decay = (-omega * dt).exp();
                    let displacement = current - target;
                    let acceleration_term = (motion.velocity + omega * displacement) * dt;
                    let mut velocity = (motion.velocity - omega * acceleration_term) * decay;
                    let mut position =
                        (target + (displacement + acceleration_term) * decay).clamp(-max, 0.0);

                    let finished = (position - target).abs() < 0.15 && velocity.abs() < 2.0;
                    if finished || max <= 0.0 {
                        position = target;
                        velocity = 0.0;
                    }
                    let y = handle.offset().y;
                    handle.set_offset(point(px(position), y));
                    if finished || max <= 0.0 {
                        view.home.folder_scroll_motion = None;
                    } else {
                        motion.velocity = velocity;
                    }
                    cx.notify();
                    !(finished || max <= 0.0)
                })
                .unwrap_or(false);
            if next {
                Self::animate_folder_scroll(weak, epoch, window);
            }
        });
    }

    pub(super) fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.record_title_navigation(super::title_navigation::Destination::Home { friends: false });
        self.pending_dm_restore = None;
        self.clear_server(window, cx);
        self.home.view = HomeView::Chats;
        self.home.folder_menu_open = false;
        self.refresh_home_if_stale(window, cx);
        cx.notify();
    }

    pub(super) fn show_friends(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.record_title_navigation(super::title_navigation::Destination::Home { friends: true });
        self.pending_dm_restore = None;
        self.clear_server(window, cx);
        self.home.view = HomeView::Friends;
        self.home.folder_menu_open = false;
        self.refresh_home_if_stale(window, cx);
        cx.notify();
    }

    pub(super) fn start_home_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        self.home.refresh = Some(cx.spawn_in(window, async move |view, cx| {
            let mut ticks: u64 = 0;
            loop {
                executor.timer(Duration::from_secs(15)).await;
                ticks = ticks.wrapping_add(1);
                if view.update_in(cx, |view, window, cx| {
                    if view.update_presence_idle() { cx.notify(); }
                    // Gateway delivers server mutations immediately. Poll only
                    // as a slow fallback for disconnected or older servers.
                    if view.server.is_none() {
                        if ticks % 4 == 0 { view.refresh_home(window, cx); }
                    } else {
                        view.refresh_voice_roster(cx);
                        if ticks % 4 == 0 { view.refresh_server_members(cx); }
                        if ticks % 8 == 0 && !view.channels_pending && !view.layout_dialog_pending() {
                            view.reload_layout(None, window, cx);
                        }
                    }
                }).is_err() { break; }
            }
        }));
    }

    // A cache is a UX shortcut, not an authority for unread counts. Reuse it
    // for brief navigation hops only; cross-account activation always fetches.
    /// Navigating back to Home should paint the already loaded data, not
    /// re-fetch three endpoints on every click. Gateway events keep the live
    /// lists current; the timer remains a fallback for missed updates.
    fn refresh_home_if_stale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.loading { return; }
        if self.home.load_error.is_none()
            && home_snapshot_is_fresh(self.home.last_refresh, Instant::now())
        {
            return;
        }
        self.refresh_home(window, cx);
    }

    fn finish_home_refresh_part(&mut self) -> bool {
        self.home.refresh_pending = self.home.refresh_pending.saturating_sub(1);
        if self.home.refresh_pending == 0 {
            self.home.loading = false;
            self.home.last_refresh = Some(Instant::now());
            return std::mem::take(&mut self.home.refresh_queued);
        }
        false
    }

    /// Run each Home endpoint independently. Previously tokio::join! waited
    /// for the slowest request before updating *any* of the three lists.
    /// Partial failures leave the other lists usable.
    pub(super) fn refresh_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.home.loading {
            self.startup_prefetch.home_started();
            // An explicit post-mutation refresh must not be lost to a pending
            // request started before the mutation. Coalesce to one rerun.
            self.home.refresh_queued = true;
            return;
        }
        if self.home.busy { return; }
        self.startup_prefetch.home_started();
        self.home.loading = true;
        self.home.refresh_queued = false;
        self.home.refresh_pending = 3;
        self.home.refresh_epoch = self.home.refresh_epoch.wrapping_add(1);
        self.home.load_error = None;
        let epoch = self.home.refresh_epoch;
        let revision = self.account_revision;
        cx.notify();

        // Friends: update as soon as this endpoint finishes, regardless of DMs.
        let api = self.api.clone();
        let friend_session = session.clone();
        let task = self.runtime.spawn(async move {
            let started = Instant::now();
            let perf = gpui::postline_perf::span("network.home_friends");
            let result = api.friends(&friend_session).await;
            drop(perf);
            (result, started.elapsed(), Instant::now())
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let handoff = Instant::now();
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision || epoch != view.home.refresh_epoch {
                    return;
                }
                let apply = Instant::now();
                let mut timings = None;
                match result {
                    Ok((Ok(friends), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        view.home.friends = friends;
                    }
                    Ok((Err(error), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        view.home.load_error =
                            Some(crate::locale::tf!("home.friends_2", error = error));
                    }
                    Err(error) => view.home.load_error = Some(error.to_string()),
                }
                let rerun = view.finish_home_refresh_part();
                if rerun { view.refresh_home(window, cx); }
                if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() {
                    if let Some((network, handoff_delay)) = timings {
                        eprintln!("[Postline][Perf] Home friends: request={network:?}, handoff={handoff_delay:?}, apply={:?}", apply.elapsed());
                    }
                }
                cx.notify();
            });
        }).detach();

        // DMs are latency-critical: display the conversations as soon as they
        // arrive, and resolve pending account-navigation restoration here.
        let api = self.api.clone();
        let dm_session = session.clone();
        let task = self.runtime.spawn(async move {
            let started = Instant::now();
            let perf = gpui::postline_perf::span("network.home_dms");
            let result = api.direct_messages(&dm_session).await;
            drop(perf);
            (result, started.elapsed(), Instant::now())
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let handoff = Instant::now();
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision || epoch != view.home.refresh_epoch {
                    return;
                }
                let apply = Instant::now();
                let mut timings = None;
                match result {
                    Ok((Ok(dms), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        view.home.replace_dms(dms);
                        if view.server.is_none() {
                            if let Some(saved) = view.pending_dm_restore.take() {
                                if let Some(dm) = view.home.find_dm(&saved) {
                                    view.select_dm_restored(dm, window, cx);
                                }
                            }
                            let dm = view.channel.as_ref().and_then(|channel| {
                                view.home.dms.iter().find(|dm| dm.id == channel.id)
                            }).cloned();
                            if let Some(dm) = dm {
                                view.sync_conversation_people(&dm);
                            }
                        }
                    }
                    Ok((Err(error), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        view.home.load_error.get_or_insert_with(|| {
                            crate::locale::tf!("home.conversations", error = error)
                        });
                    }
                    Err(error) => view.home.load_error = Some(error.to_string()),
                }
                let rerun = view.finish_home_refresh_part();
                if rerun { view.refresh_home(window, cx); }
                if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() {
                    if let Some((network, handoff_delay)) = timings {
                        eprintln!("[Postline][Perf] Home dms: request={network:?}, handoff={handoff_delay:?}, apply={:?}", apply.elapsed());
                    }
                }
                cx.notify();
            });
        }).detach();

        // Folders can arrive independently as well. Validate the selected
        // filter only against a successfully fetched server folder list.
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let started = Instant::now();
            let perf = gpui::postline_perf::span("network.home_folders");
            let result = api.dm_folders(&session).await;
            drop(perf);
            (result, started.elapsed(), Instant::now())
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let handoff = Instant::now();
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.account_revision || epoch != view.home.refresh_epoch {
                    return;
                }
                let apply = Instant::now();
                let mut timings = None;
                match result {
                    Ok((Ok(folders), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        if let ChatFilter::Folder(id) = &view.home.chat_filter {
                            if !folders.iter().any(|folder| &folder.id == id) {
                                view.home.chat_filter = ChatFilter::All;
                            }
                        }
                        view.home.folders = folders;
                    }
                    Ok((Err(error), request, finished)) => {
                        timings = Some((request, handoff.duration_since(finished)));
                        view.home.load_error =
                            Some(crate::locale::tf!("home.folders_2", error = error));
                    }
                    Err(error) => view.home.load_error = Some(error.to_string()),
                }
                let rerun = view.finish_home_refresh_part();
                if rerun { view.refresh_home(window, cx); }
                if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() {
                    if let Some((network, handoff_delay)) = timings {
                        eprintln!("[Postline][Perf] Home folders: request={network:?}, handoff={handoff_delay:?}, apply={:?}", apply.elapsed());
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn add_friend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.home.friend_username.read(cx).value();
        let username = value.trim().strip_prefix('@').unwrap_or(value.trim());
        if !(3..=24).contains(&username.encode_utf16().count())
            || !username.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
        {
            self.home.feedback = Some(Err(tr("home.enter_username").into()));
            cx.notify();
            return;
        }
        self.social_action(
            SocialAction::Add {
                username: username.into(),
            },
            window,
            cx,
        );
    }

    pub(super) fn open_direct_message(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dm) = self
            .home
            .dms
            .iter()
            .find(|dm| {
                !dm.is_group
                    && (dm.recipient_id.as_ref() == Some(&id)
                        || dm.recipients.iter().any(|recipient| recipient.id == id))
            })
            .cloned()
        {
            self.close_modal(window, cx);
            self.select_dm(dm, window, cx);
            return;
        }
        self.social_action(SocialAction::OpenDm(id), window, cx);
    }

    pub(super) fn social_busy(&self) -> bool {
        self.home.busy || self.home.loading
    }

    pub(super) fn social_error(&self) -> Option<&str> {
        self.home
            .feedback
            .as_ref()?
            .as_ref()
            .err()
            .map(String::as_str)
    }

    pub(super) fn clear_social_feedback(&mut self) {
        self.home.feedback = None;
    }

    fn social_action(&mut self, action: SocialAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.home.busy || self.home.loading {
            return;
        }
        self.home.busy = true;
        self.home.feedback = None;
        cx.notify();
        let account = self.account_revision;
        let location = (
            self.server_revision,
            self.channel_revision,
            self.modal_sequence,
        );
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let outcome = match action {
                SocialAction::Add { username } => Outcome::Request {
                    accepted: api.request_friend(&session, &username).await?,
                },
                SocialAction::Accept(id) => {
                    api.accept_friend(&session, &id).await?;
                    Outcome::RelationshipChanged
                }
                SocialAction::Remove(id) => {
                    api.remove_friend_request(&session, &id).await?;
                    Outcome::RelationshipChanged
                }
                SocialAction::OpenDm(id) => Outcome::Dm(api.open_dm(&session, &id).await?),
            };
            Ok::<_, anyhow::Error>(outcome)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if account != view.account_revision {
                    return;
                }
                view.home.busy = false;
                let outcome = match result {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) => {
                        let message = error.to_string();
                        let hint = if message.contains("user_not_found") {
                            tr("home.user_not_found").into()
                        } else if message.contains("already_friends") {
                            tr("home.you_are_already_friends").into()
                        } else if message.contains("already_pending") {
                            tr("home.a_request_has_already_been_sent").into()
                        } else {
                            message
                        };
                        view.home.feedback = Some(Err(hint));
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        view.home.feedback = Some(Err(error.to_string()));
                        cx.notify();
                        return;
                    }
                };
                match outcome {
                    Outcome::Request { accepted } => {
                        view.home
                            .friend_username
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        view.home.feedback = Some(Ok(if accepted {
                            tr("home.request_accepted")
                        } else {
                            tr("home.request_sent")
                        }
                        .into()));
                    }
                    Outcome::RelationshipChanged => {}
                    Outcome::Dm(dm) => {
                        view.home.dms.retain(|item| item.id != dm.id);
                        view.home.dms.insert(0, dm.clone());
                        view.home.sort_dms();
                        if location
                            == (
                                view.server_revision,
                                view.channel_revision,
                                view.modal_sequence,
                            )
                        {
                            view.close_modal(window, cx);
                            view.select_dm(dm, window, cx);
                        }
                    }
                }
                view.refresh_home(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_dm_preference(
        &mut self,
        channel_id: String,
        patch: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.home.dm_action_pending {
            return;
        }
        self.home.dm_action_pending = true;
        self.home.load_error = None;
        let account = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            api.update_dm_preferences(&session, &channel_id, patch)
                .await
                .map(|prefs| (channel_id, prefs))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != account {
                    return;
                }
                view.home.dm_action_pending = false;
                match result {
                    Ok(Ok((
                        id,
                        DmPreferences {
                            pinned,
                            archived,
                            folder_id,
                        },
                    ))) => {
                        if let Some(dm) = view.home.dms.iter_mut().find(|dm| dm.id == id) {
                            dm.pinned = pinned;
                            dm.archived = archived;
                            dm.folder_id = folder_id;
                        }
                        view.home.sort_dms();
                        view.home.manage_dm = None;
                    }
                    Ok(Err(err)) => view.home.load_error = Some(err.to_string()),
                    Err(err) => view.home.load_error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn edit_folder(&mut self, edit: FolderEdit, window: &mut Window, cx: &mut Context<Self>) {
        let initial = match &edit {
            FolderEdit::New => String::new(),
            FolderEdit::Rename(id) => self
                .home
                .folders
                .iter()
                .find(|folder| &folder.id == id)
                .map(|folder| folder.name.clone())
                .unwrap_or_default(),
        };
        self.home
            .folder_name
            .update(cx, |input, cx| input.set_value(initial, window, cx));
        self.home.folder_edit = Some(edit);
        self.home.confirm_folder_delete = None;
        cx.notify();
    }

    fn save_folder_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.folder_busy {
            return;
        }
        let name = self.home.folder_name.read(cx).value().trim().to_string();
        if name.is_empty() || name.chars().count() > 32 {
            self.home.load_error = Some(tr("home.folder_name_must_be_1_32_characters").into());
            cx.notify();
            return;
        }
        let Some(edit) = self.home.folder_edit.clone() else {
            return;
        };
        let action = match edit {
            FolderEdit::New => FolderAction::Create(name),
            FolderEdit::Rename(id) => FolderAction::Rename(id, name),
        };
        self.perform_folder_action(action, window, cx);
    }

    fn perform_folder_action(&mut self, action: FolderAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.folder_busy {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.home.folder_busy = true;
        self.home.load_error = None;
        let account = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            match action {
                FolderAction::Create(name) => api.create_dm_folder(&session, &name).await.map(Some),
                FolderAction::Rename(id, name) => {
                    api.rename_dm_folder(&session, &id, &name).await.map(Some)
                }
                FolderAction::Delete(id) => api.delete_dm_folder(&session, &id).await.map(|_| None),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account {
                    return;
                }
                view.home.folder_busy = false;
                match result {
                    Ok(Ok(_)) => {
                        view.home.folder_edit = None;
                        view.home.confirm_folder_delete = None;
                        view.home.manage_dm = None;
                        view.home.folder_menu_open = false;
                        // Folder deletion clears membership server-side. Reload both lists.
                        view.refresh_home(window, cx);
                    }
                    Ok(Err(err)) => view.home.load_error = Some(err.to_string()),
                    Err(err) => view.home.load_error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn active_group(&self) -> Option<&DirectMessage> {
        if self.server.is_some() {
            return None;
        }
        let channel = self.channel.as_ref()?;
        self.home
            .dms
            .iter()
            .find(|dm| dm.is_group && dm.id == channel.id)
    }

    fn sync_conversation_people(&mut self, dm: &DirectMessage) {
        let mut names = std::collections::HashMap::new();
        let mut avatars = std::collections::HashMap::new();
        for user in &dm.recipients {
            names.insert(user.id.clone(), user.label().to_owned());
            avatars.insert(user.id.clone(), user.avatar_url.clone());
        }
        if let Some(id) = &dm.recipient_id {
            if let Some(name) = dm
                .recipient_display_name
                .as_ref()
                .or(dm.recipient_username.as_ref())
            {
                names.insert(id.clone(), name.clone());
            }
            avatars.insert(id.clone(), dm.recipient_avatar_url.clone());
        }
        if self.authors != names || self.author_avatars != avatars {
            self.authors = names;
            self.author_avatars = avatars;
            for index in 0..self.history.timeline.items().len() {
                self.refresh_message_row(index);
            }
        }
        self.author_colors.clear();
    }

    pub(super) fn conversation_profile_target(&self) -> Option<super::profiles::ProfileTarget> {
        if self.server.is_some() { return None; }
        let own = &self.session.as_ref()?.user.id;
        let channel = self.channel.as_ref()?;
        let dm = self.home.dms.iter().find(|dm| dm.id == channel.id)?;
        Some(super::profiles::ProfileTarget::new(dm_peer_id(dm, own)?.to_owned(), None))
    }

    pub(super) fn conversation_portrait(
        &self,
        cx: &Context<Self>,
    ) -> Option<super::people::PersonAvatar> {
        let channel = self.channel.as_ref()?;
        let dm = self
            .home
            .dms
            .iter()
            .find(|dm| dm.id == channel.id && !dm.is_group)?;
        let peer = dm_peer_id(dm, &self.session.as_ref()?.user.id)?;
        let avatar = dm.recipient_avatar_url.as_deref()
            .filter(|_| dm.recipient_id.as_deref() == Some(peer))
            .or_else(|| dm.recipients.iter().find(|recipient| recipient.id == peer)?.avatar_url.as_deref());
        Some(
            self.person_avatar(
                &channel.name,
                avatar,
                px(25.),
                cx.weak_entity(),
            ),
        )
    }

    pub(super) fn select_dm(
        &mut self,
        dm: DirectMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.record_title_navigation(super::title_navigation::Destination::Dm(dm.id.clone()));
        if self.live && self.server.is_none() && self.home.view == HomeView::Chats
            && self.channel.as_ref().is_some_and(|channel| channel.id == dm.id) {
            return;
        }
        self.select_dm_restored(dm, window, cx);
    }

    /// Restoring a saved conversation is not a new history entry.
    pub(super) fn select_dm_restored(
        &mut self,
        dm: DirectMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_dm_restore = None;
        self.home.view = HomeView::Chats;
        if self.server.is_some() {
            self.clear_server(window, cx);
        }
        self.sync_conversation_people(&dm);
        self.select_channel(dm.channel(), window, cx);
    }

    pub(super) fn dm_sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let search = self
            .home
            .conversation_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let active_filter = self.home.chat_filter.clone();
        let dms: Vec<DirectMessage> = self
            .home
            .dms
            .iter()
            .filter(|dm| {
                let matches_text = dm.channel().name.to_lowercase().contains(&search)
                    || dm
                        .recipients
                        .iter()
                        .any(|user| user.username.to_lowercase().contains(&search));
                let matches_filter = match &active_filter {
                    ChatFilter::All => !dm.archived,
                    ChatFilter::Archived => dm.archived,
                    ChatFilter::Folder(id) => {
                        !dm.archived && dm.folder_id.as_deref() == Some(id.as_str())
                    }
                };
                matches_text && matches_filter
            })
            .cloned()
            .collect();
        let people: Vec<Relationship> = self
            .home
            .friends
            .iter()
            .filter(|friend| {
                matches!(&active_filter, ChatFilter::All)
                    && !search.is_empty()
                    && friend.relationship_type == RelationshipType::Friend
                    && matches_friend(friend, &search)
                    && !self.home.dms.iter().any(|dm| {
                        !dm.is_group && dm.recipient_id.as_deref() == Some(friend.user_id.as_str())
                    })
            })
            .cloned()
            .collect();
        let no_people = people.is_empty();
        let own_id = self
            .session
            .as_ref()
            .map(|session| session.user.id.as_str());
        let friends_selected = self.channel.is_none() && self.home.view == HomeView::Friends;
        let folder_popup_surface = self.folder_popup_surface.entity_id();
        let folder_trigger = self.home.folder_trigger.clone();

        div()
            .id("dms")
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .min_h(px(0.0))
            .p_2()
            .gap_1()
            .bg(crate::appearance::themes::surface(
                crate::appearance::themes::Surface::Panel,
                cx,
            ))
            // Search, Friends and folder controls share a single toolbar.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .w_full()
                    .child(
                        div().flex_1().min_w(px(0.0)).child(
                            Input::new(&self.home.conversation_search)
                                .prefix(action_icon(SEARCH).size(px(16.0))),
                        ),
                    )
                    .child(
                        Button::new("sidebar-friends")
                            .ghost()
                            .size(px(30.0))
                            .p_0()
                            .flex_shrink_0()
                            .selected(friends_selected)
                            .child(action_icon(PEOPLE).size(px(17.0)))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if view.home.view == HomeView::Friends && view.channel.is_none() {
                                    view.show_home(window, cx);
                                } else {
                                    view.show_friends(window, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .child(
                                Button::new("sidebar-folders")
                                    .ghost()
                                    .size(px(30.0))
                                    .p_0()
                                    .selected(self.home.folder_menu_open)
                                    .child("⋯")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.home.folder_menu_open = !view.home.folder_menu_open;
                                        if view.home.folder_menu_open {
                                            view.home.manage_dm = None;
                                        } else {
                                            view.home.folder_edit = None;
                                            view.home.confirm_folder_delete = None;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                gpui::canvas(
                                    move |bounds, window, _| {
                                        if let Ok(mut stored) = folder_trigger.lock() {
                                            if *stored != Some(bounds) {
                                                *stored = Some(bounds);
                                                window.on_next_frame(move |_, cx| {
                                                    cx.notify(folder_popup_surface)
                                                });
                                            }
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    ),
            )
            // The pinned flag is a priority WITHIN each folder, not a tab of its own.
            // System views stay at the edges; user folders are grouped between them.
            // The canvas is a sibling of the scrollable strip, not inside it:
            // native GPUI handles precise touchpad gestures, while our capture
            // listener intercepts *line wheel* events before native scrolling.
            // This prevents two handlers from moving the same ScrollHandle.
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("dm-filter-tabs")
                            .w_full()
                            .min_w(px(0.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .overflow_x_scroll()
                            .track_scroll(&self.home.folder_scroll)
                            .child(
                                navigation(
                                    "chat-filter-all".to_string(),
                                    tr("home.all"),
                                    active_filter == ChatFilter::All,
                                    cx,
                                )
                                .flex_shrink_0()
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.home.chat_filter = ChatFilter::All;
                                        view.home.view = HomeView::Chats;
                                        view.home.manage_dm = None;
                                        view.home.folder_menu_open = false;
                                        cx.notify();
                                    },
                                )),
                            )
                            .children(self.home.folders.iter().cloned().map(|folder| {
                                let id = folder.id.clone();
                                let selected = active_filter == ChatFilter::Folder(id.clone());
                                navigation(format!("folder-tab-{id}"), folder.name, selected, cx)
                                    .flex_shrink_0()
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.home.chat_filter = ChatFilter::Folder(id.clone());
                                        view.home.view = HomeView::Chats;
                                        view.home.manage_dm = None;
                                        view.home.folder_menu_open = false;
                                        cx.notify();
                                    }))
                            }))
                            .child(
                                navigation(
                                    "chat-filter-archive".to_string(),
                                    tr("home.archive"),
                                    active_filter == ChatFilter::Archived,
                                    cx,
                                )
                                .flex_shrink_0()
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.home.chat_filter = ChatFilter::Archived;
                                        view.home.view = HomeView::Chats;
                                        view.home.manage_dm = None;
                                        view.home.folder_menu_open = false;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        gpui::canvas(|_, _, _| {}, {
                            let weak = cx.weak_entity();
                            move |bounds, _, window, _| {
                                window.on_mouse_event(
                                    move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                                        if phase != gpui::DispatchPhase::Capture
                                            || !bounds.contains(&event.position)
                                        {
                                            return;
                                        }
                                        if event.delta.precise() {
                                            // Let GPUI process precise gestures, and cancel
                                            // any pending wheel interpolation first.
                                            let _ = weak.update(cx, |view, _| {
                                                view.home.folder_scroll_motion = None;
                                                view.home.folder_scroll_epoch =
                                                    view.home.folder_scroll_epoch.wrapping_add(1);
                                            });
                                            return;
                                        }
                                        let delta = event.delta.pixel_delta(px(12.0));
                                        let dx = f32::from(delta.x);
                                        let dy = f32::from(delta.y);
                                        let amount = if dx.abs() > dy.abs() { dx } else { dy };
                                        if amount.abs() < f32::EPSILON {
                                            return;
                                        }
                                        let handled = weak
                                            .update(cx, |view, cx| {
                                                view.ease_folder_scroll(
                                                    amount.clamp(-32.0, 32.0),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .unwrap_or(false);
                                        if handled {
                                            cx.stop_propagation();
                                        }
                                    },
                                );
                            }
                        })
                        .absolute()
                        .inset_0(),
                    ),
            )
            .children(self.home.load_error.as_ref().map(|error| {
                div()
                    .text_xs()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .id("dm-list")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.dm_wheel.handle)
                            .gap_1()
                            .pt_2()
                            .border_t_1()
                            .border_color(colors.border)
                            .children(dms.iter().cloned().map(|dm| {
                                let channel = dm.channel();
                                let selected = self
                                    .channel
                                    .as_ref()
                                    .is_some_and(|current| current.id == dm.id);
                                let peer_status = dm
                                    .recipient_id
                                    .as_deref()
                                    .and_then(|id| {
                                        self.home.friends.iter().find(|friend| friend.user_id == id)
                                    })
                                    .map(|friend| friend.status.as_str())
                                    .unwrap_or("offline");
                                let draft_text = self.drafts.get(&dm.id).and_then(|entry| {
                                    let text = entry.text.trim();
                                    if !text.is_empty() {
                                        Some(text)
                                    } else {
                                        entry.media.first().map(|media| media.name())
                                    }
                                });
                                let preview = if let Some(text) = draft_text {
                                    format!(
                                        "{}: {}",
                                        tr("home.draft"),
                                        text.split_whitespace().collect::<Vec<_>>().join(" ")
                                    )
                                } else {
                                    dm_preview(&dm, own_id)
                                };
                                let timestamp = dm.last_message_at.and_then(dm_time_label);
                                let selected_dm = dm.clone();
                                // Give the text column a *definite* width. In GPUI a
                                // flex child containing only `truncate()` children can be
                                // measured at its minimum (ellipsis-only) intrinsic size.
                                // Reserve space for the avatar, gaps, padding and time.
                                let text_width = (width - 140.0).max(48.0);
                                div().flex().flex_col().gap_1().child(
                                    navigation(
                                        format!("dm-{}", dm.id),
                                        div()
                                            .w_full()
                                            .min_w(px(0.0))
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .py_2()
                                            .child(
                                                home_avatar(
                                                    peer_status,
                                                    self.person_avatar(
                                                        &channel.name,
                                                        dm.recipient_avatar_url
                                                            .as_deref()
                                                            .filter(|_| !dm.is_group),
                                                        px(40.),
                                                        cx.weak_entity(),
                                                    ),
                                                    40.,
                                                    cx,
                                                )
                                                .flex_shrink_0(),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .w(px(text_width))
                                                    .min_w(px(0.0))
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .min_w(px(0.0))
                                                            .whitespace_nowrap()
                                                            .overflow_hidden()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .child(channel.name),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .min_w(px(0.0))
                                                            .whitespace_nowrap()
                                                            .overflow_hidden()
                                                            .text_xs()
                                                            .text_color(if draft_text.is_some() {
                                                                colors.list_active_border
                                                            } else if dm.unread_count > 0 {
                                                                colors.foreground
                                                            } else {
                                                                colors.muted_foreground
                                                            })
                                                            .child(preview),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_shrink_0()
                                                    .items_end()
                                                    .gap_2()
                                                    .children(timestamp.map(|time| {
                                                        div()
                                                            .text_xs()
                                                            .text_color(colors.muted_foreground)
                                                            .child(time)
                                                    }))
                                                    .when(dm.pinned && !dm.archived, |col| {
                                                        col.child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(colors.muted_foreground)
                                                                .child("📌"),
                                                        )
                                                    })
                                                    .when(dm.unread_count > 0, |col| {
                                                        col.child(
                                                            div()
                                                                .px_2()
                                                                .rounded(Theme::global(cx).radius)
                                                                .bg(colors.list_active_border)
                                                                .text_color(colors.background)
                                                                .text_xs()
                                                                .child(
                                                                    dm.unread_count
                                                                        .min(999)
                                                                        .to_string(),
                                                                ),
                                                        )
                                                    }),
                                            ),
                                        selected,
                                        cx,
                                    )
                                    .w_full()
                                    .min_w(px(0.0))
                                    .on_mouse_down(
                                        gpui::MouseButton::Right,
                                        cx.listener({
                                            let dm = dm.clone();
                                            move |view, event: &gpui::MouseDownEvent, window, cx| {
                                                view.open_dm_menu(
                                                    dm.clone(),
                                                    event.position,
                                                    window,
                                                    cx,
                                                );
                                                cx.stop_propagation();
                                            }
                                        }),
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.home.manage_dm = None;
                                            view.select_dm(selected_dm.clone(), window, cx);
                                        },
                                    )),
                                )
                            }))
                            .children(people.into_iter().map(|friend| {
                                let id = friend.user_id.clone();
                                Button::new(gpui::SharedString::from(format!("find-dm-{id}")))
                                    .ghost()
                                    .w_full()
                                    .justify_start()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w(px(0.0))
                                            .child(home_avatar(
                                                &friend.status,
                                                self.person_avatar(
                                                    friend.label(),
                                                    friend.avatar_url.as_deref(),
                                                    px(32.),
                                                    cx.weak_entity(),
                                                ),
                                                32.,
                                                cx,
                                            ))
                                            .child(
                                                div().truncate().child(friend.label().to_owned()),
                                            ),
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_direct_message(id.clone(), window, cx)
                                    }))
                            }))
                            .when(dms.is_empty() && no_people && !self.home.loading, |list| {
                                list.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_sm()
                                        .text_color(colors.muted_foreground)
                                        .child(if search.is_empty() {
                                            tr("home.no_conversations_here")
                                        } else {
                                            tr("common.no_results")
                                        }),
                                )
                            }),
                    )
                    .child(self.vertical_wheel_mask(VerticalRegion::Conversations, cx)),
            )
    }

    // Overlay: folder management is not part of the list's layout height.
    fn dm_folder_menu(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let popup_width = (width - 16.0).min(235.0).max(160.0);
        let disabled = self.home.folder_busy || self.home.dm_action_pending;
        let editing = self.home.folder_edit.clone();
        let current_folder = match &self.home.chat_filter {
            ChatFilter::Folder(id) => Some(id.clone()),
            _ => None,
        };

        let style = crate::ui::popup::Style::get(crate::ui::popup::Kind::Menu, cx);
        style
            .shell("dm-folders-menu")
            .debug_selector(|| "dm-folders-menu".into())
            .w(px(popup_width))
            .gap_2()
            .p(style.padding)
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if view
                    .home
                    .folder_trigger
                    .lock()
                    .ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    // Let the trigger handle its own second click as a close.
                    return;
                }
                view.home.folder_menu_open = false;
                view.home.folder_edit = None;
                view.home.confirm_folder_delete = None;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("home.folders")),
                    )
                    .child(
                        Button::new("folder-menu-close")
                            .ghost()
                            .size(px(24.0))
                            .p_0()
                            .child("×")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.home.folder_menu_open = false;
                                view.home.folder_edit = None;
                                view.home.confirm_folder_delete = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                Button::new("folder-create")
                    .ghost()
                    .w_full()
                    .justify_start()
                    .min_h(style.row_height)
                    .text_color(style.text)
                    .custom(style.button(cx))
                    .h_auto()
                    .rounded(style.radius.min(px(8.)))
                    .h(px(30.0))
                    .child(format!("+ {}", tr("home.new_folder")))
                    .disabled(disabled || self.home.folders.len() >= 20)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.edit_folder(FolderEdit::New, window, cx);
                    })),
            )
            .when(!self.home.folders.is_empty(), |menu| {
                menu.child(
                    div()
                        .pt_1()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(tr("home.my_folders")),
                )
                .child(
                    div()
                        .id("folder-menu-list")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(200.0))
                        .overflow_y_scroll()
                        .children(self.home.folders.iter().cloned().map(|folder| {
                            let selected = current_folder.as_deref() == Some(folder.id.as_str());
                            let id = folder.id.clone();
                            let title = folder.name.clone();
                            Button::new(gpui::SharedString::from(format!(
                                "folder-menu-select-{id}"
                            )))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .min_h(style.row_height)
                            .text_color(style.text)
                            .custom(style.button(cx))
                            .h_auto()
                            .rounded(style.radius.min(px(8.)))
                            .h(px(27.0))
                            .selected(selected)
                            .child(title)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.home.chat_filter = ChatFilter::Folder(id.clone());
                                    view.home.folder_menu_open = false;
                                    view.home.folder_edit = None;
                                    view.home.view = HomeView::Chats;
                                    cx.notify();
                                },
                            ))
                        })),
                )
            })
            .when(current_folder.is_some(), |menu| {
                let id = current_folder.clone().unwrap_or_default();
                menu.child(
                    div()
                        .border_t_1()
                        .border_color(colors.border)
                        .pt_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(tr("home.selected_folder")),
                )
                .child(
                    Button::new("folder-rename")
                        .ghost()
                        .w_full()
                        .justify_start()
                        .min_h(style.row_height)
                        .text_color(style.text)
                        .custom(style.button(cx))
                        .h_auto()
                        .rounded(style.radius.min(px(8.)))
                        .h(px(28.0))
                        .child(tr("home.rename"))
                        .disabled(disabled)
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |view, _, window, cx| {
                                view.edit_folder(FolderEdit::Rename(id.clone()), window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("folder-remove")
                        .ghost()
                        .w_full()
                        .justify_start()
                        .min_h(style.row_height)
                        .text_color(style.text)
                        .custom(style.button(cx))
                        .h_auto()
                        .rounded(style.radius.min(px(8.)))
                        .h(px(28.0))
                        .child(tr("home.delete_folder"))
                        .disabled(disabled)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.home.confirm_folder_delete = Some(id.clone());
                            view.home.folder_edit = None;
                            cx.notify();
                        })),
                )
            })
            .when(editing.is_some(), |menu| {
                menu.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(Input::new(&self.home.folder_name))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("folder-save")
                                        .primary()
                                        .h(px(27.0))
                                        .child(tr("common.save"))
                                        .disabled(self.home.folder_busy)
                                        .on_click(
                                            cx.listener(|view, _, window, cx| view.save_folder_edit(window, cx)),
                                        ),
                                )
                                .child(
                                    Button::new("folder-cancel")
                                        .ghost()
                                        .h(px(27.0))
                                        .child(tr("common.cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.home.folder_edit = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            .when(self.home.confirm_folder_delete.is_some(), |menu| {
                let id = self.home.confirm_folder_delete.clone().unwrap_or_default();
                menu.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("home.delete_folder_conversations_will_stay")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child(
                                    Button::new("folder-delete-confirm")
                                        .ghost()
                                        .h(px(27.0))
                                        .child(tr("common.delete_2"))
                                        .disabled(self.home.folder_busy)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.home.chat_filter = ChatFilter::All;
                                            view.perform_folder_action(
                                                FolderAction::Delete(id.clone()),
                                                window, cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("folder-delete-cancel")
                                        .ghost()
                                        .h(px(27.0))
                                        .child(tr("common.cancel"))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.home.confirm_folder_delete = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
    }

    fn incoming_badge(&self, cx: &App) -> Option<gpui::Div> {
        let count = self
            .home
            .friends
            .iter()
            .filter(|friend| friend.relationship_type == RelationshipType::PendingReceived)
            .count();
        let colors = Theme::global(cx).colors;
        (count > 0).then(|| {
            div()
                .px_1()
                .rounded(Theme::global(cx).radius)
                .bg(colors.danger)
                .text_color(colors.danger_foreground)
                .text_xs()
                .child(count.to_string())
        })
    }

    pub(super) fn home_page(
        &self,
        _layout: &PanelLayout,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.home.view == HomeView::Chats {
            return self.chats_empty_page(cx).into_any_element();
        }
        let colors = Theme::global(cx).colors;
        let unavailable = self.home.loading || self.home.busy;
        let tab = self.home.tab;
        let search = self
            .home
            .friend_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let tabs = div()
            .flex()
            .items_center()
            .flex_wrap()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .pr_3()
                    .border_r_1()
                    .border_color(colors.border)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action_icon(PEOPLE).size(px(16.0)))
                    .child(tr("home.friends")),
            )
            .children(
                [
                    (Tab::Online, tr("common.online")),
                    (Tab::All, tr("home.all")),
                    (Tab::Requests, tr("home.requests")),
                    (Tab::Add, tr("home.add_friend")),
                ]
                .into_iter()
                .map(|(destination, label)| {
                    super::controls::labelled_action(label, label)
                        .selected(tab == destination)
                        .map(|button| {
                            if destination == Tab::Add {
                                button.primary()
                            } else {
                                button.ghost()
                            }
                        })
                        .when(destination == Tab::Requests, |button| {
                            button.children(self.incoming_badge(cx))
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.home.tab = destination;
                            view.home.feedback = None;
                            if destination == Tab::Add {
                                view.home
                                    .friend_username
                                    .update(cx, |input, cx| input.focus(window, cx));
                            }
                            cx.notify();
                        }))
                }),
            );
        let friends = self.home.friends.iter().filter(|friend| {
            let relationship = friend.relationship_type;
            let in_tab = match tab {
                Tab::Online => {
                    relationship == RelationshipType::Friend
                        && matches!(friend.status.as_str(), "online" | "idle" | "dnd")
                }
                Tab::All => relationship == RelationshipType::Friend,
                Tab::Requests => matches!(
                    relationship,
                    RelationshipType::PendingSent | RelationshipType::PendingReceived
                ),
                Tab::Add => false,
            };
            in_tab && matches_friend(friend, &search)
        });
        let count = friends.clone().count();
        let title = match tab {
            Tab::Online => tr("common.online"),
            Tab::All => tr("home.all_friends"),
            Tab::Requests => tr("home.requests"),
            Tab::Add => tr("home.add_friend"),
        };
        let content = motion::reveal(
            div()
                .id("home-content")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.friends_wheel.handle)
                .gap_3()
                .p_4()
                .children(
                    self.home
                        .load_error
                        .iter()
                        .cloned()
                        .map(|error| notice(error, colors.danger)),
                )
                .when(self.home.load_error.is_some(), |page| {
                    page.child(
                        div().child(
                            Button::new("refresh-home")
                                .ghost()
                                .label(tr("common.retry"))
                                .disabled(unavailable)
                                .on_click(cx.listener(|view, _, window, cx| view.refresh_home(window, cx))),
                        ),
                    )
                })
                .children(self.home.feedback.iter().map(|feedback| match feedback {
                    Ok(message) => notice(message.clone(), colors.foreground).into_any_element(),
                    Err(message) => notice(message.clone(), colors.danger).into_any_element(),
                }))
                .when(tab == Tab::Add, |page| {
                    page.child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(tr("home.enter_the_username_and_tag")),
                    )
                    .child(
                        div()
                            .id("friend-username-form")
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .on_action(cx.listener(|view, _: &Enter, window, cx| {
                                view.add_friend(window, cx);
                                cx.stop_propagation();
                            }))
                            .child(
                                div()
                                    .w(px(260.0))
                                    .max_w_full()
                                    .child(Input::new(&self.home.friend_username).disabled(self.home.busy)),
                            )
                            .child(
                                Button::new("send-friend-request")
                                    .primary()
                                    .label(tr("home.send_request"))
                                    .disabled(unavailable)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.add_friend(window, cx)
                                    })),
                            ),
                    )
                })
                .when(tab != Tab::Add, |page| {
                    page.child(
                        Input::new(&self.home.friend_search)
                            .prefix(action_icon(SEARCH).size(px(16.0))),
                    )
                    .child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(format!("{title} · {count}")),
                    )
                    .when(count == 0, |page| {
                        page.child(div().text_sm().text_color(colors.muted_foreground).child(
                            if self.home.loading {
                                tr("common.loading")
                            } else if !search.is_empty() {
                                tr("common.no_results")
                            } else {
                                match tab {
                                    Tab::Online => tr("home.no_friends_online"),
                                    Tab::All => tr("home.no_friends_yet"),
                                    _ => tr("home.no_requests_yet"),
                                }
                            },
                        ))
                    })
                    .children(friends.map(|friend| self.friend_row(friend, unavailable, cx)))
                }),
            ("home-tab", tab as usize),
            cx.global::<AppearancePreferences>().options.animate_modals,
            cx,
        );
        // The DM sidebar is the only conversation list. The home view owns
        // the friends management area; duplicating DMs to its right produced
        // three competing navigation columns.
        div()
            .id("postline-home")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(tabs)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(content)
                    .child(self.vertical_wheel_mask(VerticalRegion::Friends, cx)),
            )
            .into_any_element()
    }

    // Telegram-style landing state: the DM list is the primary navigation.
    // Friends management is opened explicitly and never duplicated on the right.
    fn chats_empty_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        div()
            .id("chats-empty-page")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .p_6()
                    .child(action_icon(CHAT).size(px(34.)))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("home.choose_a_conversation")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(tr(
                                "home.choose_a_chat_on_the_left_or_find_a_friend_to_start_talking",
                            )),
                    )
                    .child(
                        Button::new("home-find-friends")
                            .ghost()
                            .label(tr("home.open_friends"))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.show_friends(window, cx)),
                            ),
                    ),
            )
    }

    fn friend_row(
        &self,
        friend: &Relationship,
        unavailable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let id = friend.user_id.clone();
        let profile = id.clone();
        let accept = id.clone();
        let relationship = friend.relationship_type;
        let label = friend.username.clone();
        div()
            .flex()
            .w_full()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(colors.border)
            .id(gpui::SharedString::from(format!("friend-row-{id}")))
            .hover(|row| row.bg(colors.list_hover))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .min_w(px(0.0))
                    .gap_3()
                    .child(home_avatar(
                        &friend.status,
                        self.person_avatar(
                            friend.label(),
                            friend.avatar_url.as_deref(),
                            px(30.),
                            cx.weak_entity(),
                        ),
                        30.,
                        cx,
                    ))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .child(
                                Button::new(gpui::SharedString::from(format!("profile-{id}")))
                                    .link()
                                    .p_0()
                                    .h_auto()
                                    .w_full()
                                    .justify_start()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .max_w_full()
                                            .truncate()
                                            .child(friend.label().to_owned()),
                                    )
                                    .on_click(cx.listener(move |view, event, window, cx| {
                                        view.show_mini_profile(
                                            super::profiles::ProfileTarget::new(profile.clone(), None),
                                            super::controls::menu_position(event),
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(label),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(colors.muted_foreground).child(
                        match relationship {
                            RelationshipType::Friend => {
                                super::people::presence_label(&friend.status)
                            }
                            RelationshipType::PendingReceived => tr("home.incoming"),
                            _ => tr("home.sent"),
                        },
                    ))
                    .when(relationship == RelationshipType::Friend, |row| {
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("write-{id}")),
                                tr("common.message"),
                                CHAT,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.open_direct_message(id.clone(), window, cx)
                                },
                            )),
                        )
                    })
                    .when(relationship == RelationshipType::PendingReceived, |row| {
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("accept-{accept}")),
                                tr("home.accept"),
                                CHECK,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.social_action(
                                        SocialAction::Accept(accept.clone()),
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        )
                    })
                    .when(relationship != RelationshipType::Friend, |row| {
                        let id = friend.user_id.clone();
                        row.child(
                            icon_button(
                                gpui::SharedString::from(format!("remove-{id}")),
                                if relationship == RelationshipType::PendingReceived {
                                    tr("home.decline")
                                } else {
                                    tr("home.cancel_request")
                                },
                                CLOSE,
                            )
                            .disabled(unavailable)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.social_action(SocialAction::Remove(id.clone()), window, cx)
                                },
                            )),
                        )
                    }),
            )
    }
}

fn matches_friend(friend: &Relationship, search: &str) -> bool {
    search.is_empty()
        || friend.label().to_lowercase().contains(search)
        || friend.username.to_lowercase()
            .contains(search)
}

fn dm_preview(dm: &DirectMessage, own_id: Option<&str>) -> String {
    let text = dm.last_message_content.as_deref().unwrap_or("");
    let summary = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = if summary.is_empty() {
        if dm.last_message_kind.as_deref() == Some("sticker") {
            tr("picker.sticker").to_string()
        } else if dm.last_message_kind.is_some() {
            tr("home.attachment").to_string()
        } else {
            tr("home.start_a_conversation").to_string()
        }
    } else {
        summary.chars().take(100).collect::<String>()
    };
    if dm
        .last_message_author_id
        .as_deref()
        .is_some_and(|id| Some(id) == own_id)
    {
        format!("{}: {}", tr("common.you"), summary)
    } else {
        summary
    }
}

fn dm_time_label(ts: i64) -> Option<String> {
    let time: DateTime<Local> = DateTime::from_timestamp_millis(ts)?.with_timezone(&Local);
    let today = Local::now().date_naive();
    if time.date_naive() == today {
        Some(crate::locale::date(&time, crate::locale::DateStyle::Time))
    } else if today.pred_opt() == Some(time.date_naive()) {
        Some(tr("home.yesterday").to_string())
    } else {
        Some(crate::locale::date(
            &time,
            crate::locale::DateStyle::ShortDate,
        ))
    }
}

fn home_avatar(
    status: &str,
    avatar: super::people::PersonAvatar,
    size: f32,
    cx: &App,
) -> gpui::Div {
    div()
        .size(px(size))
        .relative()
        .child(avatar)
        .when(status != "offline", |avatar| {
            avatar.child(
                super::people::presence_indicator(status, px(9.), cx)
                    .absolute()
                    .bottom_0()
                    .right_0(),
            )
        })
}

impl Workspace {
    fn open_dm_menu(
        &mut self,
        dm: DirectMessage,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.is_some() || self.session.is_none() { return; }
        // Resolve current data instead of a potentially stale rendered row.
        let Some(dm) = self.home.dms.iter().find(|current| current.id == dm.id).cloned() else { return; };
        let kind = super::menus::MenuKind::DirectMessage(dm.id.clone());
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.kind == kind && !menu.closing())
        {
            self.close_context_menu(window, cx);
            return;
        }
        self.home.folder_menu_open = false;
        let revision = self.account_revision;
        let disabled = self.home.dm_action_pending || self.home.folder_busy;
        let weak = cx.weak_entity();
        let action = |label: &str, patch: serde_json::Value| {
            let weak = weak.clone();
            let id = dm.id.clone();
            Item::new(label.to_owned())
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let id = id.clone();
                    let patch = patch.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if view.account_revision == revision
                                && view.home.dms.iter().any(|dm| dm.id == id)
                            {
                                view.close_context_menu(window, cx);
                                view.set_dm_preference(id, patch, cx);
                            }
                        });
                    });
                })
        };
        let peer = self.session.as_ref().and_then(|session| dm_peer_id(&dm, &session.user.id));
        let profile = peer.map(|id| self.profile_context_item(super::profiles::ProfileTarget::new(id.to_owned(), None), cx));
        let copy_user = peer.map(|id| Self::copy_user_id_context_item(id.to_owned()));
        let copy_channel = dm.id.clone();
        let read_id = dm.id.clone();
        let read_weak = weak.clone();
        let mark_read = Item::new(tr("inbox.mark_as_read"))
            .disabled(dm.unread_count == 0)
            .on_click(move |_, window, cx| {
                let weak = read_weak.clone();
                let id = read_id.clone();
                window.defer(cx, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.account_revision != revision || view.modal.is_some()
                            || !view.home.dms.iter().any(|dm| dm.id == id && dm.unread_count > 0) { return; }
                        view.dismiss_context_menu_now(window, cx);
                        view.mark_dm_conversation_read(id, cx);
                    });
                });
            });
        let popup = Menu::build(window, cx, |menu, _, _| {
            let weak = weak.clone();
            let target =
                super::notifications::Target::channel(dm.id.clone(), dm.channel().name, true);
            menu.item(mark_read)
            .separator()
            .item(action(
                if dm.pinned {
                    tr("home.unpin")
                } else {
                    tr("home.pin")
                },
                json!({"pinned":!dm.pinned,"archived":false}),
            ))
            .when_some(profile, |menu, item| menu.item(item))
            .item(action(
                if dm.archived {
                    tr("home.unarchive")
                } else {
                    tr("home.archive_2")
                },
                json!({"archived":!dm.archived,"pinned":false}),
            ))
            .item(
                Item::new(tr("common.notifications")).on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let target = target.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if view.account_revision == revision {
                                view.close_context_menu(window, cx);
                                view.open_notification_settings(Some(target), window, cx);
                            }
                        });
                    });
                }),
            )
            .separator()
            .item(Item::label(tr("home.move_to_folder")))
            .item(
                action(tr("home.no_folder"), json!({"folderId":null}))
                    .checked(dm.folder_id.is_none()),
            )
            .map(|menu| {
                self.home.folders.iter().fold(menu, |menu, folder| {
                    menu.item(
                        action(&folder.name, json!({"folderId":folder.id}))
                            .checked(dm.folder_id.as_deref() == Some(folder.id.as_str())),
                    )
                })
            })
            .separator()
            .when_some(copy_user, |menu, item| menu.item(item))
            .item(Item::new(tr("home.copy_channel_id")).on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_channel.clone()));
            }))
        });
        self.show_context_menu(kind, popup, position, window, cx);
    }
}

struct FolderPopup {
    motion: crate::ui::motion::Motion,
    focus: gpui::FocusHandle,
    previous: Option<gpui::FocusHandle>,
    sequence: u64,
}
gpui::actions!(folder_popup, [DismissFolders]);
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([gpui::KeyBinding::new(
        "escape",
        DismissFolders,
        Some("PostlineFolders"),
    )]);
}
impl Workspace {
    pub(super) fn dismiss_folder_popup_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home.folder_menu_open = false;
        self.home.folder_edit = None;
        self.home.confirm_folder_delete = None;
        if let Some(popup) = self.home.folder_popup.take() {
            if popup.focus.contains_focused(window, cx) {
                if let Some(previous) = popup.previous {
                    previous.focus(window);
                }
            }
            cx.notify();
        }
    }
    pub(super) fn folder_popup_visible(&self) -> bool {
        self.home.folder_popup.is_some()
    }
    pub(super) fn sync_folder_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.is_some() || self.session.is_none() || self.server.is_some() {
            self.home.folder_menu_open = false;
        }
        if self.home.folder_menu_open {
            if let Some(popup) = self.home.folder_popup.as_mut() {
                if popup.motion.closing() {
                    self.home.folder_sequence += 1;
                    popup.sequence = self.home.folder_sequence;
                    if !popup.focus.contains_focused(window, cx) {
                        popup.previous = window.focused(cx);
                    }
                    popup.focus.focus(window);
                    popup.motion.reopen(cx.global::<AppearancePreferences>().options.animate_modals);
                }
                return;
            }
            self.home.folder_sequence += 1;
            let focus = cx.focus_handle();
            let previous = window.focused(cx);
            focus.focus(window);
            self.home.folder_popup = Some(FolderPopup {
                motion: crate::ui::popup::Style::get(crate::ui::popup::Kind::Menu, cx).motion(cx),
                focus,
                previous,
                sequence: self.home.folder_sequence,
            });
        } else if let Some(popup) = self.home.folder_popup.as_mut() {
            if popup.motion.closing() {
                return;
            }
            if popup.focus.contains_focused(window, cx) {
                if let Some(previous) = popup.previous.take() {
                    previous.focus(window);
                }
            }
            let sequence = popup.sequence;
            let focus = popup.focus.clone();
            if let Some(duration) = popup
                .motion
                .close(cx.global::<AppearancePreferences>().options.animate_modals)
            {
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(duration).await;
                    let _ = view.update(cx, |view, cx| {
                        if view.home.folder_popup.as_ref().is_some_and(|popup| {
                            popup.sequence == sequence
                                && popup.focus == focus
                                && popup.motion.closing()
                        }) {
                            view.home.folder_popup = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            } else {
                self.home.folder_popup = None;
            }
        }
    }
    pub(super) fn folder_popup_layer(
        &self,
        window: &mut Window,
        surface: gpui::EntityId,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let popup = self.home.folder_popup.as_ref()?;
        let bounds = self
            .home
            .folder_trigger
            .lock()
            .ok()
            .and_then(|bounds| *bounds)?;
        let right = crate::appearance::themes::ThemeLibrary::layout(cx)
            .positions
            .navigation
            == crate::appearance::themes::Side::Right;
        let (position, corner) = if right {
            (bounds.bottom_right(), gpui::Corner::TopRight)
        } else {
            (bounds.bottom_left(), gpui::Corner::TopLeft)
        };
        let style = crate::ui::popup::Style::get(crate::ui::popup::Kind::Menu, cx);
        let progress = popup.motion.frame(window, surface);
        Some(
            style.place(
                div()
                    .id("folder-popup-frame")
                    .key_context("PostlineFolders")
                    .track_focus(&popup.focus)
                    .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                    .max_h((window.viewport_size().height - px(16.)).max(px(0.)))
                    .overflow_y_scroll()
                    .on_action(cx.listener(|view, _: &DismissFolders, _, cx| {
                        view.home.folder_menu_open = false;
                        view.home.folder_edit = None;
                        view.home.confirm_folder_delete = None;
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .child(self.dm_folder_menu(
                        f32::from(window.viewport_size().width - px(16.)).min(260.),
                        cx,
                    ))
                    .when(popup.motion.closing(), |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
                position,
                corner,
                progress,
            ),
        )
    }
}

#[cfg(test)]
mod home_refresh_tests {
    use super::*;

    fn test_dm(value: serde_json::Value) -> DirectMessage {
        serde_json::from_value(value).expect("valid DM fixture")
    }

    #[test]
    fn direct_message_peer_supports_legacy_and_recipient_array() {
        let legacy = test_dm(json!({"id":"dm", "recipientId":"peer"}));
        assert_eq!(dm_peer_id(&legacy, "self"), Some("peer"));
        let modern = test_dm(json!({"id":"dm", "recipientId":"peer", "recipients":[
            {"id":"self", "username":"Me"}, {"id":"peer", "username":"Other"}
        ]}));
        assert_eq!(dm_peer_id(&modern, "self"), Some("peer"));
        let array_only = test_dm(json!({"id":"dm", "recipients":[
            {"id":"peer", "username":"Other"}
        ]}));
        assert_eq!(dm_peer_id(&array_only, "self"), Some("peer"));
    }

    #[test]
    fn direct_message_peer_rejects_groups_and_ambiguous_identity() {
        for value in [
            json!({"id":"dm", "isGroup":true, "recipientId":"peer"}),
            json!({"id":"dm", "recipientId":"self"}),
            json!({"id":"dm"}),
            json!({"id":"dm", "recipientId":"peer", "recipients":[
                {"id":"different", "username":"Other"}
            ]}),
        ] {
            assert_eq!(dm_peer_id(&test_dm(value), "self"), None);
        }
    }

    #[test]
    fn cache_has_bounded_freshness() {
        let now = Instant::now();
        assert!(!home_snapshot_is_fresh(None, now));
        assert!(home_snapshot_is_fresh(Some(now), now));
        assert!(home_snapshot_is_fresh(
            Some(now - Duration::from_secs(29)), now
        ));
        assert!(!home_snapshot_is_fresh(
            Some(now - Duration::from_secs(31)), now
        ));
    }
}
