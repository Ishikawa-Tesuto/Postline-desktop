//! Long-lived account connection and event state, independent of GPUI windows.
//!
//! The UI is an optional subscriber. Account-wide events always update a small
//! background snapshot, even when no window exists. Reopening Postline receives
//! this snapshot before it starts processing live events again.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH, Duration},
};

use postline_core::{
    watch_channel_measured, watch_presence, Api, GatewayEvent, History, Message,
    NotificationPreferences, PresenceEvent, Session, Timeline,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::AbortHandle,
};

use crate::desktop_notifications;

const MAX_PRESENCE_ENTRIES: usize = 2048;
const MAX_READ_RECEIPTS: usize = 2048;
const MAX_NOTIFICATION_IDS: usize = 1024;
const MAX_CHANNEL_MESSAGES: usize = 200;
const CHANNEL_VIEW_QUEUE_CAPACITY: usize = 256;
// Only recently visited channels need their own live sockets. All others
// remain authoritative on the server and will refresh on next selection.
const MAX_LIVE_CHANNELS: usize = 8;
const CHANNEL_NETWORK_QUEUE_CAPACITY: usize = 256;
const MAX_OUTGOING_RESULTS: usize = 256;

/// Reconstructed state rather than a queue of stale messages. It can be applied
/// when the UI opens without replaying every event received while windowless.
#[derive(Clone, Default)]
pub(crate) struct BackgroundSnapshot {
    pub(crate) inbox_revision: u64,
    pub(crate) read_receipts: HashMap<String, u64>,
    pub(crate) users: HashMap<String, String>,
    pub(crate) own_mode: Option<String>,
    pub(crate) notifications: Option<NotificationPreferences>,
    /// Scope flags per server, compacted while there is no native window.
    pub(crate) server_changes: HashMap<String, u8>,
}

impl BackgroundSnapshot {
    fn record(&mut self, event: &PresenceEvent) {
        match event {
            PresenceEvent::Connected | PresenceEvent::InboxUpdate => {
                self.inbox_revision = self.inbox_revision.wrapping_add(1);
            }
            PresenceEvent::ReadState { channel_id, last_read_id } => {
                if !self.read_receipts.contains_key(channel_id)
                    && self.read_receipts.len() >= MAX_READ_RECEIPTS
                {
                    // The HTTP inbox/channel refresh remains authoritative.
                    if let Some(key) = self.read_receipts.keys().next().cloned() {
                        self.read_receipts.remove(&key);
                    }
                }
                self.read_receipts.entry(channel_id.clone())
                    .and_modify(|old| *old = (*old).max(*last_read_id))
                    .or_insert(*last_read_id);
            }
            PresenceEvent::Update { user_id, status } => {
                if !self.users.contains_key(user_id) && self.users.len() >= MAX_PRESENCE_ENTRIES {
                    if let Some(key) = self.users.keys().next().cloned() {
                        self.users.remove(&key);
                    }
                }
                self.users.insert(user_id.clone(), status.clone());
            }
            PresenceEvent::Preference(status) => self.own_mode = Some(status.clone()),
            PresenceEvent::NotificationSettings(preferences) => {
                self.update_notifications(preferences.clone());
            }
            PresenceEvent::DirectCall(_) => {},
            PresenceEvent::Notification(_) => {
                // Message notifications can arrive without a separate inbox event.
                self.inbox_revision = self.inbox_revision.wrapping_add(1);
            }
            PresenceEvent::ServerState { server_id, scope } => {
                const MAX_SERVER_CHANGES: usize = 512;
                if self.server_changes.len() >= MAX_SERVER_CHANGES && !self.server_changes.contains_key(server_id) {
                    // Reconnection still obtains an authoritative server list.
                    if let Some(old) = self.server_changes.keys().next().cloned() {
                        self.server_changes.remove(&old);
                    }
                }
                let flag = match scope.as_str() {
                    "server" => 1,
                    "layout" => 2,
                    "members" => 4,
                    "permissions" => 1 | 2 | 4,
                    "servers" | "removed" => 8,
                    "voice" => 16,
                    _ => 0,
                };
                *self.server_changes.entry(server_id.clone()).or_default() |= flag;
            }
        }
    }

    fn update_notifications(&mut self, incoming: NotificationPreferences) {
        if self.notifications.as_ref().is_none_or(|saved| incoming.revision >= saved.revision) {
            self.notifications = Some(incoming);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ChannelView {
    Main,
    VoiceChat,
}

/// A cold-start watcher whose data stays private until navigation resolves
/// the same channel against the authenticated server layout.
pub(crate) struct StartupChannel {
    id: String,
    session_id: String,
    user_id: String,
    events: mpsc::Receiver<GatewayEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl StartupChannel {
    pub(crate) fn start(api: Api, session: Session, id: String) -> Self {
        let (sender, events) = mpsc::channel(CHANNEL_NETWORK_QUEUE_CAPACITY);
        let session_id = session.details.id.clone();
        let user_id = session.user.id.clone();
        let channel = id.clone();
        let task = tokio::spawn(async move {
            watch_channel_measured(api, session, channel, sender, channel_timing()).await;
        });
        Self { id, session_id, user_id, events, task }
    }

    fn take_received(&mut self, cache: &mut ChannelCache) {
        // Take at most one queue's worth so a busy channel cannot delay paint
        // indefinitely. The worker takes over the same FIFO afterward.
        for _ in 0..CHANNEL_NETWORK_QUEUE_CAPACITY {
            let Ok(event) = self.events.try_recv() else { break; };
            cache.record(&event);
        }
    }
}

impl Drop for StartupChannel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn channel_timing() -> Option<postline_core::ChannelTiming> {
    gpui::postline_perf::timer().map(|_| {
        let report: postline_core::ChannelTiming = |name, started| {
            gpui::postline_perf::record_since(name, Some(started));
        };
        report
    })
}

struct ChannelSubscriber {
    events: mpsc::Sender<GatewayEvent>,
    terminal: mpsc::OwnedPermit<GatewayEvent>,
}

impl ChannelSubscriber {
    fn new(capacity: usize) -> (Self, mpsc::Receiver<GatewayEvent>) {
        // Server membership can be revoked while the worker is waiting for
        // the UI to catch up. Keep room for one final event in the same FIFO.
        let (events, receiver) = mpsc::channel(capacity + 1);
        let terminal = events.clone().try_reserve_owned().expect("new channel has capacity");
        (Self { events, terminal }, receiver)
    }
}

/// The main chat and voice popout can display the same account stream.
struct ChannelStream {
    session_id: String,
    server_id: Option<String>,
    generation: u64,
    worker: AbortHandle,
    ui_updates: [Option<ChannelSubscriber>; 2],
    cache: ChannelCache,
}

impl ChannelStream {
    /// Record the event and enqueue it where there is room. The worker awaits
    /// any remaining deliveries after releasing the account-state lock.
    fn publish(&mut self, event: GatewayEvent) -> impl Future<Output = ()> + use<> {
        self.cache.record(&event);
        let pending = self.ui_updates.each_ref().map(|subscriber| {
            let sender = &subscriber.as_ref()?.events;
            match sender.try_send(event.clone()) {
                Err(mpsc::error::TrySendError::Full(event)) => Some((sender.clone(), event)),
                _ => None,
            }
        });
        async move {
            for (sender, event) in pending.into_iter().flatten() {
                let _ = sender.send(event).await;
            }
        }
    }

    fn finish(&mut self, event: GatewayEvent) {
        self.cache.record(&event);
        for subscriber in self.ui_updates.iter_mut().filter_map(Option::take) {
            subscriber.terminal.send(event.clone());
        }
    }

    /// Called with State locked: install the subscriber at the exact point
    /// represented by the returned snapshot, before another event can arrive.
    fn attach_view(&mut self, surface: ChannelView, subscriber: ChannelSubscriber) -> Option<History> {
        let snapshot = self.cache.ready_snapshot();
        if snapshot.is_none() {
            self.cache.replay_to(&subscriber.events);
        }
        self.ui_updates[surface as usize] = Some(subscriber);
        snapshot
    }

    fn has_view(&self) -> bool {
        self.ui_updates.iter().flatten().any(|ui| !ui.events.is_closed())
    }
}

#[derive(Default)]
struct ChannelCache {
    timeline: Timeline,
    has_snapshot: bool,
    has_more: bool,
    status: ChannelStatus,
}

#[derive(Default)]
enum ChannelStatus {
    #[default]
    Connecting,
    Ready,
    Retrying(String),
    Stopped(String),
    Unavailable,
    SessionEnded,
}

impl ChannelCache {
    fn record(&mut self, event: &GatewayEvent) {
        match event {
            GatewayEvent::Snapshot(history) => {
                self.timeline.replace(history.items.clone());
                self.has_more = history.has_more;
                self.has_snapshot = true;
                self.status = ChannelStatus::Ready;
            }
            GatewayEvent::Delta(delta) => {
                // The socket is still authoritative while all native windows
                // are closed, including edits and deletions.
                self.timeline.apply(delta.clone());
            }
            GatewayEvent::ReactionChanged(_) => {}
            GatewayEvent::Retrying(reason) => self.status = ChannelStatus::Retrying(reason.clone()),
            GatewayEvent::Stopped(reason) => self.status = ChannelStatus::Stopped(reason.clone()),
            GatewayEvent::ChannelUnavailable | GatewayEvent::SessionEnded => {
                self.timeline.replace(Vec::new());
                self.has_snapshot = false;
                self.has_more = false;
                self.status = if matches!(event, GatewayEvent::ChannelUnavailable) {
                    ChannelStatus::Unavailable
                } else {
                    ChannelStatus::SessionEnded
                };
            }
        }
        // This is a hot-channel cache, not an unbounded history database.
        if self.timeline.items().len() > MAX_CHANNEL_MESSAGES {
            let keep_from = self.timeline.items().len() - MAX_CHANNEL_MESSAGES;
            let recent = self.timeline.items()[keep_from..].to_vec();
            self.timeline.replace(recent);
            self.has_more = true;
        }
    }

    /// Only a live, subscribed channel can provide an immediate history.
    /// Called under the account-state lock, before registering the UI receiver.
    fn ready_snapshot(&self) -> Option<History> {
        if self.has_snapshot && matches!(&self.status, ChannelStatus::Ready) {
            Some(History { items: self.timeline.items().to_vec(), has_more: self.has_more })
        } else {
            None
        }
    }

    fn replay_to(&self, tx: &mpsc::Sender<GatewayEvent>) {
        if self.has_snapshot {
            let _ = tx.try_send(GatewayEvent::Snapshot(History {
                items: self.timeline.items().to_vec(),
                has_more: self.has_more,
            }));
        }
        match &self.status {
            ChannelStatus::Connecting | ChannelStatus::Ready => {}
            ChannelStatus::Retrying(reason) => { let _ = tx.try_send(GatewayEvent::Retrying(reason.clone())); }
            ChannelStatus::Stopped(reason) => { let _ = tx.try_send(GatewayEvent::Stopped(reason.clone())); }
            ChannelStatus::Unavailable => { let _ = tx.try_send(GatewayEvent::ChannelUnavailable); }
            ChannelStatus::SessionEnded => { let _ = tx.try_send(GatewayEvent::SessionEnded); }
        }
    }
}

/// Completion of a network send, kept until the UI applies the result.
/// The network request does not depend on the native window or a GPUI task.
#[derive(Clone)]
pub(crate) enum OutgoingResult {
    Sent { channel_id: String, nonce: String, message: Message },
    Failed { channel_id: String, nonce: String, error: String },
}

impl OutgoingResult {
    pub(crate) fn nonce(&self) -> &str {
        match self {
            Self::Sent { nonce, .. } | Self::Failed { nonce, .. } => nonce,
        }
    }
}

#[derive(Default)]
struct State {
    api: Option<Api>,
    session: Option<Session>,
    ui_updates: Option<mpsc::Sender<PresenceEvent>>,
    activity: Option<watch::Sender<bool>>,
    /// Background accounts retain the socket and unread state but are not
    /// publicly present unless another active device also uses that account.
    hidden: Option<watch::Sender<bool>>,
    worker: Option<AbortHandle>,
    channels: HashMap<String, ChannelStream>,
    /// Least recently selected channel is at the front.
    recent_channels: VecDeque<String>,
    channel_generation: u64,
    outgoing_ui: Option<mpsc::Sender<OutgoingResult>>,
    outgoing_tasks: HashMap<String, AbortHandle>,
    outgoing_results: HashMap<String, OutgoingResult>,
    outgoing_order: VecDeque<String>,
    generation: u64,
    snapshot: BackgroundSnapshot,
    notification_seen: HashSet<u64>,
    notification_order: VecDeque<u64>,
    last_alert: HashMap<String, Instant>,
    // Only the selected account is allowed to show desktop notifications.
    notifications_enabled: bool,
}

impl State {
    fn touch_channel(&mut self, id: &str) {
        self.recent_channels.retain(|entry| entry != id);
        self.recent_channels.push_back(id.to_owned());
    }

    fn forget_channel(&mut self, id: &str) {
        if let Some(channel) = self.channels.remove(id) {
            channel.worker.abort();
        }
        self.recent_channels.retain(|entry| entry != id);
    }

    fn clear_channels(&mut self) {
        for (_, channel) in self.channels.drain() {
            channel.worker.abort();
        }
        self.recent_channels.clear();
    }

    fn forget_server_channels(&mut self, server_id: &str) {
        let ids: Vec<String> = self.channels.iter()
            .filter_map(|(id, channel)| {
                (channel.server_id.as_deref() == Some(server_id)).then(|| id.clone())
            })
            .collect();
        for id in ids {
            if let Some(channel) = self.channels.get_mut(&id) {
                channel.finish(GatewayEvent::ChannelUnavailable);
            }
            self.forget_channel(&id);
        }
    }

    /// Whether a notification should be delivered directly by the background
    /// service, without a Workspace or any native window.
    fn background_alert(&mut self, event: &PresenceEvent) -> Option<desktop_notifications::Alert> {
        let PresenceEvent::Notification(notification) = event else {
            return None;
        };
        let message = &notification.message;
        let user_id = &self.session.as_ref()?.user.id;
        if message.is_system_membership() || message.author_id == user_id.as_str() || !self.notification_seen.insert(message.id) {
            return None;
        }
        self.notification_order.push_back(message.id);
        while self.notification_order.len() > MAX_NOTIFICATION_IDS {
            if let Some(id) = self.notification_order.pop_front() {
                self.notification_seen.remove(&id);
            }
        }

        // When the UI is attached, its existing active-channel suppression and
        // notification delivery remain the owner of desktop alerts.
        if !self.notifications_enabled || self.ui_updates.is_some() || self.snapshot.own_mode.as_deref() == Some("dnd") {
            return None;
        }
        let preferences = self.snapshot.notifications.as_ref()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)
            .unwrap_or_default().as_millis() as i64;
        if !preferences.allows(notification, now) {
            return None;
        }
        if self.last_alert.get(&message.channel_id)
            .is_some_and(|time| time.elapsed() < Duration::from_secs(2))
        {
            return None;
        }
        self.last_alert.retain(|_, time| time.elapsed() < Duration::from_secs(60));
        self.last_alert.insert(message.channel_id.clone(), Instant::now());
        Some(desktop_notifications::Alert::new(notification, preferences.global.preview, user_id))
    }
}

// Every account owns its own State, watchers and bounded channel caches.
// Routing to the selected account never moves the underlying State: an
// in-flight Gateway task keeps writing to its original account's Arc.
#[derive(Default)]
struct AccountRuntime {
    selected: Option<String>,
    current: Arc<Mutex<State>>,
    parked: HashMap<String, Arc<Mutex<State>>>,
    restoring: HashSet<String>,
    // Prevent an in-flight keyring restore from resurrecting a locally removed identity.
    removed: HashSet<String>,
}

fn account_key(api: &Api, user_id: &str) -> String {
    crate::accounts::credential_key(api, user_id)
}

#[derive(Clone)]
pub(crate) struct BackgroundGateway {
    runtime: Handle,
    accounts: Arc<Mutex<AccountRuntime>>,
    notification_tx: Option<mpsc::Sender<desktop_notifications::Alert>>,
}

impl BackgroundGateway {
    pub(crate) fn new(runtime: Handle) -> Self {
        Self { runtime, accounts: Arc::new(Mutex::new(AccountRuntime::default())), notification_tx: None }
    }

    pub(crate) fn with_notifications(mut self, sender: mpsc::Sender<desktop_notifications::Alert>) -> Self {
        self.notification_tx = Some(sender);
        self
    }

    fn current_state(&self) -> Arc<Mutex<State>> {
        self.accounts.lock().unwrap().current.clone()
    }

    fn detach_view_from(state: &mut State) {
        state.ui_updates = None;
        state.outgoing_ui = None;
        for channel in state.channels.values_mut() { channel.ui_updates = [None, None]; }
    }

    /// Retain the old session and its Gateway when switching identities.
    /// This is not logout; refresh credentials are untouched.
    pub(crate) fn park_account(&self) {
        let mut accounts = self.accounts.lock().unwrap();
        if let Some(key) = accounts.selected.take() {
            let old = accounts.current.clone();
            {
                let mut state = old.lock().unwrap();
                Self::detach_view_from(&mut state);
                state.notifications_enabled = false;
                if let Some(hidden) = &state.hidden { hidden.send_replace(true); }
                if let Some(activity) = &state.activity { activity.send_replace(true); }
            }
            accounts.parked.insert(key, old);
        }
        accounts.current = Arc::new(Mutex::new(State::default()));
    }

    /// Move one account's state to the visible UI without restarting its
    /// socket. The remaining accounts continue updating in the background.
    fn select_account(&self, api: &Api, session: &Session) {
        let key = account_key(api, &session.user.id);
        let mut accounts = self.accounts.lock().unwrap();
        // An explicit sign-in can restore an account removed from this device.
        accounts.removed.remove(&key);
        if accounts.selected.as_deref() == Some(key.as_str()) { return; }
        if let Some(previous_key) = accounts.selected.take() {
            let previous = accounts.current.clone();
            {
                let mut state = previous.lock().unwrap();
                Self::detach_view_from(&mut state);
                state.notifications_enabled = false;
                if let Some(hidden) = &state.hidden { hidden.send_replace(true); }
                if let Some(activity) = &state.activity { activity.send_replace(true); }
            }
            accounts.parked.insert(previous_key, previous);
        }
        let next_state = accounts.parked.remove(&key)
            .unwrap_or_else(|| Arc::new(Mutex::new(State::default())));
        accounts.current = next_state;
        accounts.selected = Some(key);
        {
            let mut state = accounts.current.lock().unwrap();
            state.notifications_enabled = true;
            if let Some(hidden) = &state.hidden { hidden.send_replace(false); }
            if let Some(activity) = &state.activity { activity.send_replace(false); }
        }
    }

    pub(crate) fn start_restore(&self, api: &Api, user_id: &str) -> bool {
        let key = account_key(api, user_id);
        let mut accounts = self.accounts.lock().unwrap();
        if accounts.removed.contains(&key)
            || accounts.selected.as_deref() == Some(key.as_str())
            || accounts.parked.contains_key(&key)
        {
            return false;
        }
        accounts.restoring.insert(key)
    }

    pub(crate) fn finish_restore(&self, api: &Api, user_id: &str) {
        self.accounts.lock().unwrap().restoring.remove(&account_key(api, user_id));
    }

    /// Restore a second account without ever binding it to the visible view.
    /// Its presence Gateway remains live but cannot produce system alerts.
    pub(crate) fn connect_inactive(&self, api: Api, session: Session) {
        let key = account_key(&api, &session.user.id);
        let mut accounts = self.accounts.lock().unwrap();
        if accounts.removed.contains(&key)
            || accounts.selected.as_deref() == Some(key.as_str()) || accounts.parked.contains_key(&key) {
            return;
        }
        let state_arc = Arc::new(Mutex::new(State::default()));
        let (activity_tx, activity_rx) = watch::channel(true);
        let (hidden_tx, hidden_rx) = watch::channel(true);
        {
            let mut state = state_arc.lock().unwrap();
            state.api = Some(api.clone());
            state.session = Some(session.clone());
            state.activity = Some(activity_tx);
            state.hidden = Some(hidden_tx);
            state.generation = 1;
            let generation = state.generation;
            state.worker = Some(self.spawn_presence_worker(
                state_arc.clone(), api, session, generation, activity_rx, hidden_rx,
            ));
        }
        accounts.parked.insert(key, state_arc);
    }

    /// Disconnect only a non-selected account removed from this device.
    /// The selected account, other parked connections and their notifications
    /// remain untouched. `removed` also guards against an in-flight restore.
    pub(crate) fn forget_inactive(&self, api: &Api, user_id: &str) -> bool {
        let key = account_key(api, user_id);
        let parked = {
            let mut accounts = self.accounts.lock().unwrap();
            if accounts.selected.as_deref() == Some(key.as_str()) {
                return false;
            }
            accounts.removed.insert(key.clone());
            accounts.restoring.remove(&key);
            accounts.parked.remove(&key)
        };
        if let Some(state) = parked {
            let mut state = state.lock().unwrap();
            if let Some(task) = state.worker.take() { task.abort(); }
            state.clear_channels();
            for (_, task) in state.outgoing_tasks.drain() { task.abort(); }
            state.outgoing_results.clear();
            state.outgoing_order.clear();
            state.session = None;
            state.api = None;
        }
        true
    }

    #[cfg(test)]
    fn parked_accounts(&self) -> usize {
        self.accounts.lock().unwrap().parked.len()
    }

    pub(crate) fn session(&self) -> Option<Session> {
        self.current_state().lock().unwrap().session.clone()
    }

    pub(crate) fn api(&self) -> Option<Api> {
        self.current_state().lock().unwrap().api.clone()
    }

    /// Called after GPUI destroys the native window. The socket and state stay
    /// alive; the next attachment never sees messages meant for the old view.
    pub(crate) fn detach_ui(&self) {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        state.ui_updates = None;
        state.outgoing_ui = None;
        for channel in state.channels.values_mut() {
            channel.ui_updates = [None, None];
        }
    }

    /// Attach the selected chat to its existing background stream, or start a
    /// bounded hot-channel stream. All other live channels keep receiving
    /// edits/deletes after the user switches chats or closes the native window.
    pub(crate) fn attach_channel(
        &self,
        api: Api,
        session: Session,
        channel_id: String,
        server_id: Option<String>,
        surface: ChannelView,
        startup: Option<StartupChannel>,
    ) -> (Option<History>, mpsc::Receiver<GatewayEvent>) {
        let (subscriber, receiver) = ChannelSubscriber::new(CHANNEL_VIEW_QUEUE_CAPACITY);
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        // Never allow an obsolete window to spawn a stream in another account.
        if !state.session.as_ref().is_some_and(|active| {
            active.details.id == session.details.id && active.user.id == session.user.id
        }) {
            return (None, receiver);
        }
        if state.channels.get(&channel_id).is_some_and(|channel| {
            channel.session_id == session.details.id && !channel.worker.is_finished()
        }) {
            state.touch_channel(&channel_id);
            let channel = state.channels.get_mut(&channel_id).unwrap();
            // Extract the ready snapshot and install the receiver atomically.
            // All later deltas follow it in the queue; do not enqueue the same
            // snapshot again or let a deferred replay replace fresh UI state.
            let snapshot = channel.attach_view(surface, subscriber);
            return (snapshot, receiver);
        }
        state.forget_channel(&channel_id);
        while state.channels.len() >= MAX_LIVE_CHANNELS {
            let Some(oldest) = state.recent_channels.iter().find(|id| {
                state.channels.get(*id).is_some_and(|channel| !channel.has_view())
            }).cloned() else { break; };
            state.forget_channel(&oldest);
        }
        state.channel_generation = state.channel_generation.wrapping_add(1);
        let generation = state.channel_generation;
        let weak_state = Arc::downgrade(&current);
        let stream_id = channel_id.clone();
        let session_id = session.details.id.clone();
        let mut startup = startup.filter(|watch| {
            // A layout/permission change observed since startup requires a
            // fresh subscription before using any history from that server.
            let invalidated = server_id.as_ref().and_then(|id| state.snapshot.server_changes.get(id))
                .is_some_and(|flags| flags & (2 | 8) != 0);
            !invalidated && watch.id == channel_id
                && watch.session_id == session_id && watch.user_id == session.user.id
        });
        let mut cache = ChannelCache::default();
        if let Some(watch) = startup.as_mut() {
            watch.take_received(&mut cache);
        }
        let worker = self.runtime.spawn(async move {
            let publish = |event: GatewayEvent| async {
                let delivery = {
                    let Some(arc) = weak_state.upgrade() else { return false; };
                    let mut state = arc.lock().unwrap();
                    let Some(channel) = state.channels.get_mut(&stream_id) else { return false; };
                    if channel.generation != generation { return false; }
                    if matches!(event, GatewayEvent::ChannelUnavailable | GatewayEvent::SessionEnded | GatewayEvent::Stopped(_)) {
                        channel.finish(event);
                        return true;
                    }
                    channel.publish(event)
                };
                delivery.await;
                true
            };
            if let Some(mut startup) = startup {
                gpui::postline_perf::mark("startup.channel_request_reused");
                while let Some(event) = startup.events.recv().await {
                    if !publish(event).await { break; }
                }
                return;
            }
            let (network_tx, mut network_rx) = mpsc::channel(CHANNEL_NETWORK_QUEUE_CAPACITY);
            let stream = watch_channel_measured(api, session, stream_id.clone(), network_tx, channel_timing());
            let forward = async {
                while let Some(event) = network_rx.recv().await {
                    if !publish(event).await { break; }
                }
            };
            tokio::pin!(forward);
            tokio::select! {
                _ = &mut forward => {}
                // Once the watcher drops its sender, drain any buffered events,
                // including its terminal status, before ending the worker.
                _ = stream => forward.await,
            }
        });
        let mut channel = ChannelStream {
            session_id,
            server_id,
            generation,
            worker: worker.abort_handle(),
            ui_updates: [None, None],
            cache,
        };
        let snapshot = channel.attach_view(surface, subscriber);
        state.channels.insert(channel_id.clone(), channel);
        state.touch_channel(&channel_id);
        (snapshot, receiver)
    }

    /// UI navigation detaches only the receiver; the socket continues in the
    /// bounded background pool for recent channels.
    pub(crate) fn detach_channel(&self, channel_id: &str, surface: ChannelView) {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        if let Some(channel) = state.channels.get_mut(channel_id) {
            channel.ui_updates[surface as usize] = None;
        }
    }

    /// Called when the server revokes a channel subscription. Do not replay a
    /// cached forbidden or deleted channel when it is selected again.
    pub(crate) fn forget_server(&self, server_id: &str) {
        self.current_state().lock().unwrap().forget_server_channels(server_id);
    }

    pub(crate) fn forget_channel(&self, channel_id: &str) {
        self.current_state().lock().unwrap().forget_channel(channel_id);
    }

    /// Subscribe a new window to completed sends. The result cache belongs to
    /// the account: it survives X and is cleared on logout/session switch.
    pub(crate) fn attach_outgoing(&self) -> (mpsc::Receiver<OutgoingResult>, Vec<OutgoingResult>) {
        let (tx, rx) = mpsc::channel(512);
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        let completed = state.outgoing_order.iter()
            .filter_map(|nonce| state.outgoing_results.get(nonce).cloned())
            .collect();
        state.outgoing_ui = Some(tx);
        (rx, completed)
    }

    pub(crate) fn outgoing_in_flight(&self, session: &Session, nonce: &str) -> bool {
        let current = self.current_state();
        let state = current.lock().unwrap();
        state.session.as_ref().is_some_and(|active| active.user.id == session.user.id
            && active.details.id == session.details.id) && state.outgoing_tasks.contains_key(nonce)
    }

    /// Outgoing network work is launched and owned by the account service.
    /// A sign-out aborts it; closing a native window does not.
    pub(crate) fn dispatch_outgoing<F>(
        &self,
        session: &Session,
        channel_id: String,
        nonce: String,
        request: F,
    ) -> bool
    where
        F: Future<Output = Result<Message, String>> + Send + 'static,
    {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        if !state.session.as_ref().is_some_and(|active| {
            active.user.id == session.user.id && active.details.id == session.details.id
        }) { return false; }
        let background = self.clone();
        let user_id = session.user.id.clone();
        let session_id = session.details.id.clone();
        let key = nonce.clone();
        let worker = self.runtime.spawn(async move {
            let result = request.await;
            background.finish_outgoing(&user_id, &session_id, channel_id, nonce, result);
        });
        state.outgoing_tasks.insert(key, worker.abort_handle());
        true
    }

    fn finish_outgoing(
        &self,
        user_id: &str,
        session_id: &str,
        channel_id: String,
        nonce: String,
        result: Result<Message, String>,
    ) {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        // An obsolete account's async result must never reach the next login.
        if !state.session.as_ref().is_some_and(|s| {
            s.user.id == user_id && s.details.id == session_id
        }) { return; }
        state.outgoing_tasks.remove(&nonce);
        let completed = match result {
            Ok(message) => OutgoingResult::Sent { channel_id, nonce: nonce.clone(), message },
            Err(error) => OutgoingResult::Failed { channel_id, nonce: nonce.clone(), error },
        };
        if !state.outgoing_results.contains_key(&nonce) {
            state.outgoing_order.push_back(nonce.clone());
        }
        state.outgoing_results.insert(nonce, completed.clone());
        while state.outgoing_order.len() > MAX_OUTGOING_RESULTS {
            if let Some(old) = state.outgoing_order.pop_front() {
                state.outgoing_results.remove(&old);
            }
        }
        if let Some(ui) = &state.outgoing_ui {
            let _ = ui.try_send(completed);
        }
    }

    pub(crate) fn acknowledge_outgoing(&self, nonce: &str) {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        if state.outgoing_results.remove(nonce).is_some() {
            state.outgoing_order.retain(|key| key != nonce);
        }
    }

    pub(crate) fn update_notifications(&self, preferences: NotificationPreferences) {
        self.current_state().lock().unwrap().snapshot.update_notifications(preferences);
    }

    pub(crate) fn update_presence_mode(&self, status: String) {
        self.current_state().lock().unwrap().snapshot.own_mode = Some(status);
    }

    /// Attach a new native-window receiver to the existing global connection.
    /// The snapshot is captured under the same lock as receiver installation,
    /// so an event cannot fall between snapshot capture and subscription.
    pub(crate) fn attach(
        &self,
        api: Api,
        session: Session,
    ) -> (mpsc::Receiver<PresenceEvent>, watch::Sender<bool>, BackgroundSnapshot) {
        self.select_account(&api, &session);
        let (ui_tx, ui_rx) = mpsc::channel(128);
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        let reusable = state.session.as_ref().is_some_and(|previous| {
            previous.details.id == session.details.id && previous.user.id == session.user.id
        }) && state.worker.as_ref().is_some_and(|worker| !worker.is_finished());
        state.ui_updates = Some(ui_tx);

        if reusable {
            let snapshot = state.snapshot.clone();
            // A connected socket will not send READY a second time. Refresh
            // authoritative HTTP data (inbox, channels) on reattachment.
            if let Some(ui) = state.ui_updates.as_ref() {
                let _ = ui.try_send(PresenceEvent::Connected);
            }
            return (ui_rx, state.activity.as_ref().unwrap().clone(), snapshot);
        }

        if let Some(old) = state.worker.take() { old.abort(); }
        state.clear_channels();
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.snapshot = BackgroundSnapshot::default();
        state.outgoing_ui = None;
        for (_, task) in state.outgoing_tasks.drain() { task.abort(); }
        state.outgoing_results.clear();
        state.outgoing_order.clear();
        state.notification_seen.clear();
        state.notification_order.clear();
        state.last_alert.clear();
        let (activity_tx, activity_rx) = watch::channel(false);
        let (hidden_tx, hidden_rx) = watch::channel(false);
        state.api = Some(api.clone());
        state.session = Some(session.clone());
        state.activity = Some(activity_tx.clone());
        state.hidden = Some(hidden_tx);
        state.worker = Some(self.spawn_presence_worker(
            current.clone(), api, session, generation, activity_rx, hidden_rx,
        ));
        (ui_rx, activity_tx, state.snapshot.clone())
    }

    fn spawn_presence_worker(
        &self,
        state_arc: Arc<Mutex<State>>,
        api: Api,
        session: Session,
        generation: u64,
        activity_rx: watch::Receiver<bool>,
        hidden_rx: watch::Receiver<bool>,
    ) -> AbortHandle {
        let (network_tx, mut network_rx) = mpsc::channel(128);
        let weak_state = Arc::downgrade(&state_arc);
        let notification_tx = self.notification_tx.clone();
        let worker = self.runtime.spawn(async move {
            let stream = watch_presence(api, session, network_tx, activity_rx, hidden_rx);
            tokio::pin!(stream);
            loop {
                tokio::select! {
                    _ = &mut stream => break,
                    event = network_rx.recv() => {
                        let Some(event) = event else { break; };
                        let Some(arc) = weak_state.upgrade() else { break; };
                        let (ui, background_alert) = {
                            let mut state = arc.lock().unwrap();
                            if state.generation != generation { break; }
                            state.snapshot.record(&event);
                            if let PresenceEvent::ServerState { server_id, scope } = &event {
                                if scope == "removed" {
                                    // Server membership was revoked: do not keep
                                    // its private channel histories in the pool.
                                    state.forget_server_channels(server_id);
                                }
                            }
                            let alert = state.background_alert(&event);
                            (state.ui_updates.clone(), alert)
                        };
                        if let (Some(alert), Some(sender)) = (background_alert, &notification_tx) {
                            let _ = sender.try_send(alert);
                        }
                        if let Some(ui) = ui {
                            // Slow or suspended UI must not block the Gateway.
                            let _ = ui.try_send(event);
                        }
                    }
                }
            }
        });
        worker.abort_handle()
    }

    /// The app will reconnect with the new transport on the next attach.
    pub(crate) fn transport_changed(&self) {
        let mut accounts = self.accounts.lock().unwrap();
        for (_, state) in accounts.parked.drain() {
            let mut state = state.lock().unwrap();
            if let Some(worker) = state.worker.take() { worker.abort(); }
            state.clear_channels();
        }
        accounts.restoring.clear();
        drop(accounts);
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        if let Some(task) = state.worker.take() { task.abort(); }
        state.clear_channels();
        state.generation = state.generation.wrapping_add(1);
        state.ui_updates = None;
        state.outgoing_ui = None;
        state.activity = None;
        state.hidden = None;
        state.api = None;
        state.snapshot = BackgroundSnapshot::default();
        // Keep the Session until the Workspace starts the new connection.
    }

    pub(crate) fn sign_out(&self) {
        let current = self.current_state();
        let mut state = current.lock().unwrap();
        if let Some(task) = state.worker.take() { task.abort(); }
        state.clear_channels();
        state.generation = state.generation.wrapping_add(1);
        state.ui_updates = None;
        state.outgoing_ui = None;
        state.activity = None;
        state.hidden = None;
        state.api = None;
        state.session = None;
        state.snapshot = BackgroundSnapshot::default();
        for (_, task) in state.outgoing_tasks.drain() { task.abort(); }
        state.outgoing_results.clear();
        state.outgoing_order.clear();
        state.notification_seen.clear();
        state.notification_order.clear();
        state.last_alert.clear();
        drop(state);
        let mut accounts = self.accounts.lock().unwrap();
        accounts.selected = None;
        accounts.current = Arc::new(Mutex::new(State::default()));
    }

    /// A full process shutdown terminates every account's background socket.
    fn shutdown_all(&self) {
        let mut accounts = self.accounts.lock().unwrap();
        let mut states = vec![accounts.current.clone()];
        states.extend(accounts.parked.drain().map(|(_, state)| state));
        accounts.restoring.clear();
        accounts.selected = None;
        drop(accounts);
        for state in states {
            let mut state = state.lock().unwrap();
            if let Some(worker) = state.worker.take() { worker.abort(); }
            state.clear_channels();
            for (_, task) in state.outgoing_tasks.drain() { task.abort(); }
        }
    }
}

impl Drop for BackgroundGateway {
    fn drop(&mut self) {
        if Arc::strong_count(&self.accounts) == 1 { self.shutdown_all(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use postline_core::Delta;

    #[test]
    fn account_parking_keeps_snapshot_and_disables_alerts() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let background = BackgroundGateway::new(runtime.handle().clone());
        let state = background.current_state();
        {
            let mut state = state.lock().unwrap();
            state.notifications_enabled = true;
            state.snapshot.record(&PresenceEvent::Update {
                user_id: "alice".into(), status: "online".into(),
            });
        }
        background.accounts.lock().unwrap().selected = Some("account-alice".into());
        background.park_account();
        assert_eq!(background.parked_accounts(), 1);
        let old = background.accounts.lock().unwrap()
            .parked.get("account-alice").unwrap().clone();
        assert!(!old.lock().unwrap().notifications_enabled);
        assert_eq!(old.lock().unwrap().snapshot.users.get("alice").map(String::as_str), Some("online"));
        assert!(background.current_state().lock().unwrap().snapshot.users.is_empty());
    }

    #[test]
    fn removed_inactive_identity_cannot_be_restored_by_a_stale_task() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let gateway = BackgroundGateway::new(runtime.handle().clone());
        let api = Api::new(postline_core::Config::from_env().unwrap()).unwrap();
        let active = account_key(&api, "active");
        let inactive = account_key(&api, "inactive");
        {
            let mut accounts = gateway.accounts.lock().unwrap();
            accounts.selected = Some(active.clone());
            accounts.parked.insert(inactive.clone(), Arc::new(Mutex::new(State::default())));
        }
        assert!(!gateway.forget_inactive(&api, "active"));
        assert!(gateway.forget_inactive(&api, "inactive"));
        assert_eq!(gateway.parked_accounts(), 0);
        assert!(!gateway.start_restore(&api, "inactive"));
        assert_eq!(gateway.accounts.lock().unwrap().selected.as_deref(), Some(active.as_str()));
    }

    #[test]
    fn account_runtime_separates_each_accounts_snapshot() {
        let mut runtime = AccountRuntime::default();
        let alice = runtime.current.clone();
        alice.lock().unwrap().snapshot.record(&PresenceEvent::Update {
            user_id: "someone".into(), status: "online".into(),
        });
        runtime.selected = Some("alice".into());
        runtime.parked.insert("bob".into(), Arc::new(Mutex::new(State::default())));
        let bob = runtime.parked.get("bob").unwrap().clone();
        bob.lock().unwrap().snapshot.record(&PresenceEvent::Update {
            user_id: "someone".into(), status: "idle".into(),
        });
        assert_eq!(alice.lock().unwrap().snapshot.users["someone"], "online");
        assert_eq!(bob.lock().unwrap().snapshot.users["someone"], "idle");
    }

    #[test]
    fn last_read_never_decreases() {
        let mut state = BackgroundSnapshot::default();
        for id in [100, 90, 120] {
            state.record(&PresenceEvent::ReadState { channel_id: "chat".into(), last_read_id: id });
        }
        assert_eq!(state.read_receipts.get("chat"), Some(&120));
    }

    #[test]
    fn presence_is_compacted_to_latest_status() {
        let mut state = BackgroundSnapshot::default();
        state.record(&PresenceEvent::Update { user_id: "alice".into(), status: "online".into() });
        state.record(&PresenceEvent::Update { user_id: "alice".into(), status: "idle".into() });
        assert_eq!(state.users.get("alice").map(String::as_str), Some("idle"));
    }

    #[test]
    fn stale_notification_settings_do_not_replace_newer_rules() {
        let mut snapshot = BackgroundSnapshot::default();
        let mut newer = NotificationPreferences::default();
        newer.revision = 7;
        let mut stale = NotificationPreferences::default();
        stale.revision = 3;
        snapshot.update_notifications(newer);
        snapshot.update_notifications(stale);
        assert_eq!(snapshot.notifications.unwrap().revision, 7);
    }

    #[test]
    fn server_invalidation_is_compacted_while_windowless() {
        let mut snapshot = BackgroundSnapshot::default();
        for scope in ["layout", "members", "server"] {
            snapshot.record(&PresenceEvent::ServerState {
                server_id: "server-one".into(), scope: scope.into(),
            });
        }
        snapshot.record(&PresenceEvent::ServerState {
            server_id: "server-two".into(), scope: "removed".into(),
        });
        assert_eq!(snapshot.server_changes.get("server-one"), Some(&(1 | 2 | 4)));
        assert_eq!(snapshot.server_changes.get("server-two"), Some(&8));
    }

    #[test]
    fn inbox_events_accumulate_while_windowless() {
        let mut snapshot = BackgroundSnapshot::default();
        snapshot.record(&PresenceEvent::Connected);
        snapshot.record(&PresenceEvent::InboxUpdate);
        assert_eq!(snapshot.inbox_revision, 2);
    }

    fn message(id: u64, content: &str) -> postline_core::Message {
        postline_core::Message {
            id, channel_id: "channel".into(), author_id: "user".into(),
            author_avatar_url: None, client_nonce: None,
            content: content.into(), embeds: Vec::new(), kind: "text".into(), sticker_id: None,
            media: Vec::new(), ts: None, edited_at: None, reply_to_id: None,
        }
    }

    #[test]
    fn windowless_channel_cache_applies_deletes_and_edits() {
        let mut state = ChannelCache::default();
        state.record(&GatewayEvent::Snapshot(History { items: vec![message(1, "old")], has_more: false }));
        state.record(&GatewayEvent::Delta(Delta::Update(message(1, "edited"))));
        state.record(&GatewayEvent::Delta(Delta::Create(message(2, "new"))));
        assert_eq!(state.timeline.items()[0].content, "edited");
        let delete: Delta = serde_json::from_value(serde_json::json!({
            "t": "MESSAGE_DELETE", "d": { "id": "1", "channelId": "channel" }
        })).unwrap();
        state.record(&GatewayEvent::Delta(delete));
        assert_eq!(state.timeline.items().len(), 1);
        assert_eq!(state.timeline.items()[0].id, 2);
    }

    #[test]
    fn voice_popout_shares_live_history_with_main_and_replays_edits_on_reopen() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (main_tx, mut main_rx) = ChannelSubscriber::new(8);
        let (voice_tx, mut voice_rx) = ChannelSubscriber::new(8);
        let mut stream = ChannelStream {
            session_id: "session".into(),
            server_id: Some("server".into()),
            generation: 1,
            worker: runtime.spawn(std::future::pending::<()>()).abort_handle(),
            ui_updates: [Some(main_tx), Some(voice_tx)],
            cache: ChannelCache::default(),
        };
        runtime.block_on(stream.publish(GatewayEvent::Snapshot(History {
            items: vec![message(1, "before")], has_more: false,
        })));
        assert!(matches!(main_rx.try_recv(), Ok(GatewayEvent::Snapshot(_))));
        assert!(matches!(voice_rx.try_recv(), Ok(GatewayEvent::Snapshot(_))));

        stream.ui_updates[ChannelView::VoiceChat as usize] = None;
        runtime.block_on(stream.publish(GatewayEvent::Delta(Delta::Update(message(1, "edited while closed")))));
        assert!(matches!(main_rx.try_recv(), Ok(GatewayEvent::Delta(Delta::Update(_)))));
        assert!(voice_rx.try_recv().is_err());

        let (reopened_tx, mut reopened_rx) = mpsc::channel(8);
        stream.cache.replay_to(&reopened_tx);
        let GatewayEvent::Snapshot(history) = reopened_rx.try_recv().unwrap() else {
            panic!("reopened chat must receive its cached history");
        };
        assert_eq!(history.items[0].content, "edited while closed");

        stream.finish(GatewayEvent::ChannelUnavailable);
        stream.cache.replay_to(&reopened_tx);
        assert!(matches!(reopened_rx.try_recv(), Ok(GatewayEvent::ChannelUnavailable)));
        assert!(reopened_rx.try_recv().is_err());
    }

    #[test]
    fn cached_snapshots_preserve_the_confirmed_older_boundary() {
        let mut cache = ChannelCache::default();
        cache.record(&GatewayEvent::Snapshot(History { items: vec![message(51, "recent")], has_more: true }));
        assert!(cache.ready_snapshot().unwrap().has_more);
        cache.record(&GatewayEvent::Delta(Delta::Create(message(52, "new"))));
        assert!(cache.ready_snapshot().unwrap().has_more);
        cache.record(&GatewayEvent::Snapshot(History { items: vec![message(1, "all")], has_more: false }));
        assert!(!cache.ready_snapshot().unwrap().has_more);
    }

    #[test]
    fn immediate_snapshot_requires_a_ready_stream_and_contains_latest_deltas() {
        let mut cache = ChannelCache::default();
        assert!(cache.ready_snapshot().is_none());
        cache.record(&GatewayEvent::Snapshot(History { items: vec![message(1, "old")], has_more: false }));
        cache.record(&GatewayEvent::Delta(Delta::Update(message(1, "new"))));
        assert_eq!(cache.ready_snapshot().unwrap().items[0].content, "new");
        cache.record(&GatewayEvent::Retrying("offline".into()));
        assert!(cache.ready_snapshot().is_none());
        cache.record(&GatewayEvent::Snapshot(History { items: vec![], has_more: false }));
        assert!(cache.ready_snapshot().unwrap().items.is_empty());
        cache.record(&GatewayEvent::ChannelUnavailable);
        assert!(cache.ready_snapshot().is_none());
        cache.record(&GatewayEvent::SessionEnded);
        assert!(cache.ready_snapshot().is_none());
    }

    #[test]
    fn immediate_attachment_delivers_only_subsequent_events() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut stream = ChannelStream {
            session_id: "session".into(), server_id: None, generation: 1,
            worker: runtime.spawn(std::future::pending::<()>()).abort_handle(),
            ui_updates: [None, None], cache: ChannelCache::default(),
        };
        runtime.block_on(stream.publish(GatewayEvent::Snapshot(History {
            items: vec![message(1, "before")], has_more: false,
        })));
        let (tx, mut rx) = ChannelSubscriber::new(8);
        let snapshot = stream.attach_view(ChannelView::Main, tx).unwrap();
        assert_eq!(snapshot.items[0].content, "before");
        assert!(rx.try_recv().is_err(), "snapshot must not be replayed twice");
        runtime.block_on(stream.publish(GatewayEvent::Delta(Delta::Update(message(1, "after")))));
        let GatewayEvent::Delta(Delta::Update(updated)) = rx.try_recv().unwrap() else {
            panic!("the next queued event must be the live update");
        };
        assert_eq!(updated.content, "after");
        stream.finish(GatewayEvent::ChannelUnavailable);
        assert!(matches!(rx.try_recv(), Ok(GatewayEvent::ChannelUnavailable)));
        let (tx, mut rx) = ChannelSubscriber::new(8);
        assert!(stream.attach_view(ChannelView::VoiceChat, tx).is_none());
        assert!(matches!(rx.try_recv(), Ok(GatewayEvent::ChannelUnavailable)));
    }

    #[test]
    fn startup_snapshot_includes_queued_edits_preserves_order_and_honors_revocation() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (sender, events) = mpsc::channel(8);
        let mut startup = StartupChannel {
            id: "channel".into(),
            session_id: "session".into(),
            user_id: "user".into(),
            events,
            task: runtime.spawn(std::future::pending()),
        };
        sender.try_send(GatewayEvent::Snapshot(History {
            items: vec![message(1, "original")],
            has_more: false,
        })).unwrap();
        sender.try_send(GatewayEvent::Delta(Delta::Update(message(1, "edited")))).unwrap();
        let mut cache = ChannelCache::default();
        startup.take_received(&mut cache);
        assert_eq!(cache.ready_snapshot().unwrap().items[0].content, "edited");

        sender.try_send(GatewayEvent::ChannelUnavailable).unwrap();
        startup.take_received(&mut cache);
        assert!(cache.ready_snapshot().is_none());
    }

    #[test]
    fn a_full_view_queue_delivers_the_edit_when_the_view_catches_up() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (main, mut main_rx) = ChannelSubscriber::new(1);
        let (voice, mut voice_rx) = ChannelSubscriber::new(1);
        let mut stream = ChannelStream {
            session_id: "session".into(), server_id: None, generation: 1,
            worker: runtime.spawn(std::future::pending::<()>()).abort_handle(),
            ui_updates: [Some(main), Some(voice)], cache: ChannelCache::default(),
        };
        runtime.block_on(stream.publish(GatewayEvent::Snapshot(History {
            items: vec![message(1, "before")], has_more: false,
        })));
        assert!(matches!(voice_rx.try_recv(), Ok(GatewayEvent::Snapshot(_))));

        let delivery = stream.publish(GatewayEvent::Delta(Delta::Update(message(1, "after"))));
        tokio::pin!(delivery);
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(delivery.as_mut().poll(&mut context).is_pending());
        assert!(matches!(voice_rx.try_recv(), Ok(GatewayEvent::Delta(Delta::Update(message))) if message.content == "after"));

        assert!(matches!(main_rx.try_recv(), Ok(GatewayEvent::Snapshot(_))));
        runtime.block_on(delivery);
        assert!(matches!(main_rx.try_recv(), Ok(GatewayEvent::Delta(Delta::Update(message))) if message.content == "after"));
        assert!(matches!(main_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }

    #[test]
    fn windowless_channel_cache_is_bounded() {
        let mut state = ChannelCache::default();
        state.record(&GatewayEvent::Snapshot(History { items: vec![], has_more: false }));
        for id in 0..(MAX_CHANNEL_MESSAGES + 23) {
            state.record(&GatewayEvent::Delta(Delta::Create(message(id as u64, "text"))));
        }
        assert_eq!(state.timeline.items().len(), MAX_CHANNEL_MESSAGES);
        assert_eq!(state.timeline.items().last().unwrap().id, (MAX_CHANNEL_MESSAGES + 22) as u64);
        assert!(state.ready_snapshot().unwrap().has_more);
    }

    #[test]
    fn recent_channel_order_is_unique_and_most_recent_last() {
        let mut state = State::default();
        for id in ["alpha", "beta", "gamma", "alpha", "delta"] {
            state.touch_channel(id);
        }
        assert_eq!(state.recent_channels.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["beta", "gamma", "alpha", "delta"]);
        state.forget_channel("gamma");
        assert_eq!(state.recent_channels.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["beta", "alpha", "delta"]);
        state.clear_channels();
        assert!(state.recent_channels.is_empty());
    }

    #[test]
    fn losing_server_membership_clears_only_its_channels() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut state = State::default();
        for (id, server_id) in [
            ("alpha", Some("server-a")),
            ("beta", Some("server-b")),
            ("dm", None),
        ] {
            let worker = runtime.spawn(std::future::pending::<()>());
            state.channels.insert(id.into(), ChannelStream {
                session_id: "session".into(),
                server_id: server_id.map(str::to_owned),
                generation: 1,
                worker: worker.abort_handle(),
                ui_updates: [None, None],
                cache: ChannelCache::default(),
            });
            state.touch_channel(id);
        }
        let (subscriber, mut receiver) = ChannelSubscriber::new(1);
        let channel = state.channels.get_mut("alpha").unwrap();
        channel.attach_view(ChannelView::Main, subscriber);
        runtime.block_on(channel.publish(GatewayEvent::Snapshot(History {
            items: vec![message(1, "before")], has_more: false,
        })));
        state.forget_server_channels("server-a");
        assert!(matches!(receiver.try_recv(), Ok(GatewayEvent::Snapshot(_))));
        assert!(matches!(receiver.try_recv(), Ok(GatewayEvent::ChannelUnavailable)));
        assert!(matches!(receiver.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)));
        assert!(!state.channels.contains_key("alpha"));
        assert!(state.channels.contains_key("beta"));
        assert!(state.channels.contains_key("dm"));
        assert_eq!(state.recent_channels.len(), 2);
        state.clear_channels();
    }

    #[test]
    fn hot_channel_histories_do_not_bleed_into_each_other() {
        let mut a = ChannelCache::default();
        let mut b = ChannelCache::default();
        let mut first = message(1, "a-original");
        first.channel_id = "alpha".into();
        let mut second = message(2, "b-original");
        second.channel_id = "beta".into();
        a.record(&GatewayEvent::Snapshot(History { items: vec![first.clone()], has_more: false }));
        b.record(&GatewayEvent::Snapshot(History { items: vec![second], has_more: false }));
        first.content = "a-edited".into();
        a.record(&GatewayEvent::Delta(Delta::Update(first)));
        assert_eq!(a.timeline.items()[0].content, "a-edited");
        assert_eq!(b.timeline.items()[0].content, "b-original");
    }

    #[test]
    fn snapshot_caps_channel_history() {
        let mut state = BackgroundSnapshot::default();
        for i in 0..(MAX_READ_RECEIPTS + 50) {
            state.record(&PresenceEvent::ReadState {
                channel_id: format!("channel-{i}"), last_read_id: i as u64,
            });
        }
        assert!(state.read_receipts.len() <= MAX_READ_RECEIPTS);
    }
}
