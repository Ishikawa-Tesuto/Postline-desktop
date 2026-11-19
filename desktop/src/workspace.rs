use crate::locale::tr;
mod account_popover;
mod account_settings;
mod artwork;
mod attachments;
mod channel_layout;
mod channel_list;
pub(crate) mod chat;
mod controls;
mod drafts;
mod embeds;
mod home;
mod image_viewer;
mod media_player;
mod media_player_backend;
mod media_player_format;
mod media_previews;
mod inbox;
mod localization;
mod layout_editor;
mod members;
mod menus;
pub(crate) mod modals;
mod motion;
mod notifications;
mod panels;
mod people;
mod profiles;
mod proxy;
mod render;
mod rules_channel;
mod search;
mod security;
mod selection;
mod server_settings;
mod smooth_scroll;
mod theme_workshop;
mod voice;
mod voice_chat;

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    px, AppContext, ClipboardItem, Context, Entity, ListAlignment, ListOffset, ListScrollEvent,
    ListState, RenderImage, Window,
};
use gpui_component::input::InputState;
use postline_core::{
    Api, Category, Channel, Delta, GatewayEvent, History, Member,
    PresenceEvent, Server, ServerAccess, Session, Timeline, TimelineChange, InvitePreview, InviteRules, ServerRules, PAGE_SIZE,
};
use tokio::{
    runtime::Handle,
    sync::{watch, Semaphore},
};

use crate::{
    background::{BackgroundGateway, OutgoingResult},
    server_icons::decode_icon,
};

const MESSAGE_LIMIT: usize = 2000;

/// A message ID survives history refreshes and prepended pages; an item index
/// does not. Bottom is a separate state so reopening the window keeps following
/// new messages rather than freezing at the previous last item.
#[derive(Clone, Copy, Debug)]
enum HistoryScrollBookmark {
    Bottom,
    Message {
        id: u64,
        offset_in_item: gpui::Pixels,
    },
}

/// Resolve a saved message ID against a (sorted) timeline without allocating.
/// If the saved message is older than the loaded page, do not jump to item 0;
/// that would incorrectly look like the user scrolled to the top.
fn bookmark_message_index(
    item_count: usize,
    id: u64,
    mut id_at: impl FnMut(usize) -> u64,
) -> Option<usize> {
    if item_count == 0 || id < id_at(0) || id > id_at(item_count - 1) {
        return None;
    }
    let mut left = 0;
    let mut right = item_count;
    while left < right {
        let middle = left + (right - left) / 2;
        if id_at(middle) < id {
            left = middle + 1;
        } else {
            right = middle;
        }
    }
    Some(left.min(item_count - 1))
}

struct PendingPage {
    before: u64,
    replay: Vec<Delta>,
}

/// In-memory projection for servers not currently visible. The UI can render
/// channels and members immediately and revalidate them in the background.
/// Entries belong to one signed-in account and never hold message history.
#[derive(Default)]
struct ServerSnapshot {
    channels: Vec<Channel>,
    categories: Vec<Category>,
    access: ServerAccess,
    members: Option<Result<Vec<Member>, String>>,
    authors: HashMap<String, String>,
    author_colors: HashMap<String, gpui::Hsla>,
    author_avatars: HashMap<String, Option<String>>,
    banner: Option<Arc<RenderImage>>,
    banner_url: Option<String>,
    last_channel: Option<String>,
}

const MAX_CACHED_SERVERS: usize = 8;

#[derive(Default)]
struct ServerViewCache {
    entries: HashMap<String, ServerSnapshot>,
    order: VecDeque<String>,
    // In-flight prefetches must not resurrect data invalidated by Gateway.
    generation: u64,
}

impl ServerViewCache {
    fn put(&mut self, id: String, snapshot: ServerSnapshot) {
        self.order.retain(|entry| entry != &id);
        self.order.push_back(id.clone());
        self.entries.insert(id, snapshot);
        while self.entries.len() > MAX_CACHED_SERVERS {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
    }

    fn take(&mut self, id: &str) -> Option<ServerSnapshot> {
        self.order.retain(|entry| entry != id);
        self.entries.remove(id)
    }

    fn invalidate(&mut self, id: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.take(id);
    }

    fn retain_servers(&mut self, ids: &[Server]) {
        self.order.retain(|id| ids.iter().any(|server| server.id == *id));
        self.entries.retain(|id, _| ids.iter().any(|server| server.id == *id));
    }
}

#[derive(Clone, Copy)]
enum ServerAction {
    Create,
    Join,
}

impl ServerAction {
    fn title(self) -> &'static str {
        match self {
            Self::Create => tr("app.create_server"),
            Self::Join => tr("app.join_by_code"),
        }
    }

    fn confirmation(self) -> &'static str {
        match self {
            Self::Create => tr("common.create"),
            Self::Join => tr("app.join"),
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Create => tr("common.server_name"),
            Self::Join => tr("app.invite_code"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthMode {
    SignIn,
    Register,
    VerifyEmail,
}

/// Actual paint bounds of buttons that toggle independent popovers.
/// Using these instead of hard-coded screen coordinates prevents an outside-
/// click dismiss handler from closing a menu just before its button reopens it.
#[derive(Default)]
struct PopoverTriggerRects {
    account: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    accounts_button: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    accounts_menu: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    mini_presence: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    mini_presence_menu: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    presence: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
    quick_search: Arc<std::sync::Mutex<Option<gpui::Bounds<gpui::Pixels>>>>,
}

pub(crate) fn load_proxy_settings() -> postline_core::ProxySettings {
    proxy::load()
}

pub struct Workspace {
    base_surface: Entity<render::WorkspaceSurface>,
    history_surface: Entity<render::WorkspaceSurface>,
    inbox_surface: Entity<render::WorkspaceSurface>,
    inbox_content_surface: Entity<render::WorkspaceSurface>,
    modal_surface: Entity<render::WorkspaceSurface>,
    modal_content_surface: Entity<render::WorkspaceSurface>,
    menu_surface: Entity<render::WorkspaceSurface>,
    profile_menu_surface: Entity<render::WorkspaceSurface>,
    mini_profile_surface: Entity<render::WorkspaceSurface>,
    mini_profile: Option<profiles::MiniProfile>,
    last_mini_outside_close: Option<(String, Instant)>,
    mini_profile_sequence: u64,
    account_popup_surface: Entity<render::WorkspaceSurface>,
    account_popup: Option<account_popover::AccountPopup>,
    account_popup_sequence: u64,
    folder_popup_surface: Entity<render::WorkspaceSurface>,
    api: Api,
    saved_accounts: Vec<crate::accounts::AccountRecord>,
    account_add_mode: bool,
    // Confirmation and keyring deletion for removing an inactive saved identity.
    account_remove_confirm: Option<String>,
    account_remove_pending: Option<String>,
    account_remove_error: Option<String>,
    background: BackgroundGateway,
    runtime: Handle,
    email: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    confirm_password: Entity<InputState>,
    auth_mode: AuthMode,
    auth_info: Option<String>,
    draft: Entity<InputState>,
    drafts: HashMap<String, drafts::DraftEntry>,
    outbox: HashMap<String, Vec<drafts::Outgoing>>,
    notifications: notifications::Notifications,
    inbox: inbox::Inbox,
    theme_workshop: theme_workshop::Workshop,
    draft_revision: u64,
    draft_writer: Arc<drafts::DraftWriter>,
    embed_drafts: HashMap<String, Vec<postline_core::Embed>>,
    embed_editor: Option<embeds::EmbedEditor>,
    home: home::Home,
    // Bounded Home projections of *inactive* accounts. Never persisted to disk.
    cached_account_homes: VecDeque<(String, home::HomeSnapshot)>,
    search: search::SearchState,
    search_jump_target: Option<(String, u64)>,
    chat_focus: gpui::FocusHandle,
    selection: Option<selection::Selection>,
    editing: Option<chat::EditingMessage>,
    context_menu: Option<menus::ContextMenu>,
    image_viewer: Option<image_viewer::Opened>,
    media_player: Option<media_player::Opened>,
    delete_pending: bool,
    delete_error: Option<String>,
    modal: Option<modals::OpenModal>,
    modal_sequence: usize,
    artwork: Option<artwork::ArtworkEditor>,
    artwork_loading: bool,
    artwork_error: Option<String>,
    server_entry: Entity<InputState>,
    server_action: Option<ServerAction>,
    server_action_pending: bool,
    server_action_error: Option<String>,
    server_action_preview: Option<InvitePreview>,
    server_action_preview_icon: Option<Arc<RenderImage>>,
    server_action_rules: Option<InviteRules>,
    server_action_rules_loading: bool,
    server_action_rules_accepted: bool,
    rules_channel_content: Option<ServerRules>,
    rules_channel_loading: bool,
    rules_channel_error: Option<String>,
    rules_channel_server_id: Option<String>,
    pending_invite_after_switch: Option<(String, String)>,
    /// A native URI received while signed out, restoring a session or busy.
    /// Never auto-join; open the normal preview after sign-in.
    pending_external_invite: Option<String>,
    account_revision: u64,
    invite_pending: bool,
    invite_result: Option<Result<String, String>>,
    session: Option<Session>,
    security: security::SecurityState,
    account_settings: account_settings::AccountSettings,
    proxy: proxy::ProxyState,
    restore_pending: bool,
    restore_retry: bool,
    account_avatar: Option<Arc<RenderImage>>,
    account_mini_details: Option<postline_core::Profile>,
    account_mini_banner: Option<Arc<RenderImage>>,
    account_mini_loading: bool,
    image_cache: Arc<std::sync::Mutex<people::ImageCache>>,
    profile_cards: HashMap<String, Entity<modals::ProfileCard>>,
    profile_editor: Option<profiles::ProfileEditor>,
    profile_popover: Option<profiles::ProfilePopover>,
    author_avatars: HashMap<String, Option<String>>,
    servers: Vec<Server>,
    server_cache: ServerViewCache,
    server_icons: HashMap<String, Arc<RenderImage>>,
    icon_slots: Arc<Semaphore>,
    server: Option<Server>,
    server_access: ServerAccess,
    server_banner: Option<Arc<RenderImage>>,
    server_config_generation: u64,
    channels: Vec<Channel>,
    categories: Vec<Category>,
    layout_generation: u64,
    channel: Option<Channel>,
    authors: HashMap<String, String>,
    author_colors: HashMap<String, gpui::Hsla>,
    server_members: Option<Result<Vec<Member>, String>>,
    members_loading: bool,
    panel_drag: Option<panels::PanelDrag>,
    layout_editor: layout_editor::LayoutEditor,
    voice: voice::Voice,
    voice_chat: voice_chat::VoiceChat,
    timeline: Timeline,
    list: ListState,
    // The keystroke observer must follow the actual native window.
    window_keystrokes: Option<gpui::Subscription>,
    // Independent scroll positions/momentum for each visible vertical surface.
    dm_wheel: smooth_scroll::VerticalWheel,
    friends_wheel: smooth_scroll::VerticalWheel,
    rail_wheel: smooth_scroll::VerticalWheel,
    channels_wheel: smooth_scroll::VerticalWheel,
    history_at_bottom: bool,
    new_messages_away: usize,
    looking_at_history: bool,
    jump_to_unread: bool,
    jump_pending: bool,
    history_replay: Option<Vec<Delta>>,
    read_request_up_to: u64,
    positions: HashMap<String, HistoryScrollBookmark>,
    pending_dm_restore: Option<String>,
    server_revision: u64,
    channel_revision: u64,
    stream_revision: u64,
    presence_activity: Option<watch::Sender<bool>>,
    last_ui_activity: Instant,
    presence_mode: String,
    // Public status reported by the gateway (may differ from this device's
    // inactivity when the same account is active on another device).
    own_effective_presence: Option<String>,
    presence_menu_open: bool,
    account_mini_open: bool,
    accounts_menu_open: bool,
    popover_triggers: PopoverTriggerRects,
    presence_pending: bool,
    login_pending: bool,
    channels_pending: bool,
    layout_refreshing: bool,
    layout_refresh_queued: bool,
    send_pending: bool,
    live: bool,
    before: Option<u64>,
    older: Option<PendingPage>,
    connection: postline_core::locale::Text,
    attachments: attachments::State,
    notice: Option<String>,
}

impl Workspace {
    pub fn new(api: Api, proxy_settings: postline_core::ProxySettings, runtime: Handle, background: BackgroundGateway, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspace = cx.entity();
        let handle = window.window_handle();
        let window_keystrokes = cx.observe_keystrokes(move |view, event, window, cx| {
            if window.window_handle() == handle {
                if view.note_ui_activity() {
                    cx.notify();
                }
                view.focus_composer_on_typing(event, window, cx);
            }
        });
        let weak = workspace.downgrade();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |view, cx| view.resume_or_restore(window, cx));
        });
        let draft = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("common.write_a_message"))
                .auto_grow(1, 5)
        });
        cx.subscribe(
            &draft,
            |view, _, event: &gpui_component::input::InputEvent, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    view.capture_composer_draft(cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let search = search::SearchState::new(window, cx);
        cx.subscribe(
            &search.query,
            |view, _, event: &gpui_component::input::InputEvent, cx| {
                match event {
                    gpui_component::input::InputEvent::PressEnter { .. } => {
                        // Enter works in both the compact field and the advanced dialog.
                        view.search.advanced_mode = view.modal.as_ref().is_some_and(|modal| {
                            matches!(&modal.content, modals::ModalContent::Search)
                        });
                        if view.session.is_some() {
                            view.run_search(false, cx);
                        }
                    }
                    gpui_component::input::InputEvent::Change => {
                        view.search_query_changed(cx);
                    }
                    gpui_component::input::InputEvent::Focus => {
                        if view.session.is_some() && view.modal.is_none() {
                            view.mini_profile = None;
                            view.account_mini_open = false;
                            view.hide_inbox_for_search(cx);
                            view.search.quick_open = true;
                            view.search.advanced_mode = false;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            },
        )
        .detach();
        let list = ListState::new(0, ListAlignment::Bottom, px(480.0));
        let scroll_view = workspace.downgrade();
        list.set_scroll_handler(move |event: &ListScrollEvent, _, cx| {
            let _ = scroll_view.update(cx, |view, cx| {
                // Ignore stale events after channel changes and list resets.
                if event.count == view.timeline.items().len() && view.channel.is_some() {
                    let at_bottom = !event.is_scrolled;
                    if view.history_at_bottom != at_bottom
                        || (at_bottom && view.new_messages_away > 0)
                    {
                        view.history_at_bottom = at_bottom;
                        if at_bottom {
                            view.new_messages_away = 0;
                        }
                        cx.notify();
                    }
                    if !view.looking_at_history && view.session.is_some() {
                        if at_bottom {
                            view.mark_current_read(cx);
                        } else {
                            // A message becomes read when it enters the visible
                            // viewport, not only when scrolling to the bottom.
                            view.mark_visible_read(event.visible_range.end, cx);
                        }
                    }
                }
            });
        });
        Self {
            base_surface: cx.new(|cx| {
                // Animation surfaces notify themselves, leaving this sibling clean.
                // Data and appearance changes still rebuild the live interface.
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                cx.observe_global::<gpui_component::Theme>(|_, cx| cx.notify())
                    .detach();
                cx.observe_global::<crate::appearance::AppearancePreferences>(|_, cx| cx.notify())
                    .detach();
                cx.observe_global::<crate::appearance::ThemeOverrides>(|_, cx| cx.notify())
                    .detach();
                render::WorkspaceSurface::Base(workspace.downgrade())
            }),
            history_surface: cx.new(|cx| {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                render::WorkspaceSurface::History(workspace.downgrade())
            }),
            inbox_surface: cx.new(|_| render::WorkspaceSurface::Inbox(workspace.downgrade())),
            inbox_content_surface: cx.new(|cx| {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                render::WorkspaceSurface::InboxContent(workspace.downgrade())
            }),
            modal_surface: cx.new(|_| render::WorkspaceSurface::Modal(workspace.downgrade())),
            modal_content_surface: cx.new(|cx| {
                // Rebuild modal content only when Workspace state changes.
                // Frame-to-frame opacity animation notifies modal_surface instead.
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                render::WorkspaceSurface::ModalContent(workspace.downgrade())
            }),
            menu_surface: cx.new(|_| render::WorkspaceSurface::Menu(workspace.downgrade())),
            profile_menu_surface: cx
                .new(|_| render::WorkspaceSurface::ProfileMenu(workspace.downgrade())),
            mini_profile_surface: cx
                .new(|_| render::WorkspaceSurface::MiniProfile(workspace.downgrade())),
            mini_profile: None,
            last_mini_outside_close: None,
            mini_profile_sequence: 0,
            account_popup_surface: cx.new(|cx| {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                cx.observe_global::<gpui_component::Theme>(|_, cx| cx.notify())
                    .detach();
                cx.observe_global::<crate::appearance::AppearancePreferences>(|_, cx| cx.notify())
                    .detach();
                render::WorkspaceSurface::AccountPopup(workspace.downgrade())
            }),
            account_popup: None,
            account_popup_sequence: 0,
            folder_popup_surface: cx.new(|cx| {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                cx.observe_global::<gpui_component::Theme>(|_, cx| cx.notify())
                    .detach();
                render::WorkspaceSurface::FolderPopup(workspace.downgrade())
            }),
            saved_accounts: crate::accounts::list(&api).unwrap_or_default(),
            account_add_mode: false,
            account_remove_confirm: None,
            account_remove_pending: None,
            account_remove_error: None,
            api,
            background,
            runtime,
            email: cx.new(|cx| InputState::new(window, cx).placeholder(tr("common.email"))),
            username: cx.new(|cx| InputState::new(window, cx).placeholder(tr("app.username"))),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr("common.password"))
                    .masked(true)
            }),
            confirm_password: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr("common.confirm_password"))
                    .masked(true)
            }),
            auth_mode: AuthMode::SignIn,
            auth_info: None,
            draft,
            drafts: HashMap::new(),
            outbox: HashMap::new(),
            notifications: notifications::Notifications::default(),
            inbox: inbox::Inbox::default(),
            theme_workshop: theme_workshop::Workshop::default(),
            draft_revision: 0,
            draft_writer: Arc::new(drafts::DraftWriter::default()),
            embed_drafts: HashMap::new(),
            embed_editor: None,
            home: home::Home::new(window, cx),
            cached_account_homes: VecDeque::new(),
            search,
            search_jump_target: None,
            chat_focus: cx.focus_handle(),
            selection: None,
            editing: None,
            context_menu: None,
            image_viewer: None,
            media_player: None,
            delete_pending: false,
            delete_error: None,
            modal: None,
            modal_sequence: 0,
            artwork: None,
            artwork_loading: false,
            artwork_error: None,
            server_entry: cx.new(|cx| InputState::new(window, cx)),
            server_action: None,
            server_action_pending: false,
            server_action_error: None,
            server_action_preview: None,
            server_action_preview_icon: None,
            server_action_rules: None,
            server_action_rules_loading: false,
            server_action_rules_accepted: false,
            rules_channel_content: None,
            rules_channel_loading: false,
            rules_channel_error: None,
            rules_channel_server_id: None,
            pending_invite_after_switch: None,
            pending_external_invite: None,
            account_revision: 0,
            invite_pending: false,
            invite_result: None,
            session: None,
            security: security::SecurityState::default(),
            account_settings: account_settings::AccountSettings::new(window, cx),
            proxy: proxy::ProxyState::new(proxy_settings, window, cx),
            restore_pending: false,
            restore_retry: false,
            account_avatar: None,
            account_mini_details: None,
            account_mini_banner: None,
            account_mini_loading: false,
            image_cache: people::new_cache(),
            profile_cards: HashMap::new(),
            profile_editor: None,
            profile_popover: None,
            author_avatars: HashMap::new(),
            servers: Vec::new(),
            server_cache: ServerViewCache::default(),
            server_icons: HashMap::new(),
            icon_slots: Arc::new(Semaphore::new(4)),
            server: None,
            server_access: ServerAccess::default(),
            server_banner: None,
            server_config_generation: 0,
            channels: Vec::new(),
            categories: Vec::new(),
            layout_generation: 0,
            channel: None,
            authors: HashMap::new(),
            author_colors: HashMap::new(),
            server_members: None,
            members_loading: false,
            panel_drag: None,
            layout_editor: layout_editor::LayoutEditor::new(),
            voice: voice::Voice::default(),
            voice_chat: voice_chat::VoiceChat::new(window, cx),
            timeline: Timeline::default(),
            list,
            window_keystrokes: Some(window_keystrokes),
            dm_wheel: smooth_scroll::VerticalWheel::default(),
            friends_wheel: smooth_scroll::VerticalWheel::default(),
            rail_wheel: smooth_scroll::VerticalWheel::default(),
            channels_wheel: smooth_scroll::VerticalWheel::default(),
            history_at_bottom: true,
            new_messages_away: 0,
            looking_at_history: false,
            jump_to_unread: false,
            jump_pending: false,
            history_replay: None,
            read_request_up_to: 0,
            positions: HashMap::new(),
            pending_dm_restore: None,
            server_revision: 0,
            channel_revision: 0,
            stream_revision: 0,
            presence_activity: None,
            last_ui_activity: Instant::now(),
            presence_mode: "online".into(),
            own_effective_presence: None,
            presence_menu_open: false,
            account_mini_open: false,
            accounts_menu_open: false,
            popover_triggers: PopoverTriggerRects::default(),
            presence_pending: false,
            login_pending: false,
            channels_pending: false,
            layout_refreshing: false,
            layout_refresh_queued: false,
            send_pending: false,
            live: false,
            before: None,
            older: None,
            connection: Default::default(),
            attachments: Default::default(),
            notice: None,
        }
    }

    /// The root window was closed while Postline stayed in the tray. Reattach
    /// its existing Workspace to the new window instead of logging in again or
    /// losing the selected chat, open settings, local drafts, or voice-room UI.
    /// Window-scoped GPUI tasks must be restarted: they refer to a destroyed
    /// native window and otherwise stop receiving server notifications.
    pub(crate) fn reattach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        self.window_keystrokes = Some(cx.observe_keystrokes(move |view, event, window, cx| {
            if window.window_handle() == handle {
                if view.note_ui_activity() {
                    cx.notify();
                }
                view.focus_composer_on_typing(event, window, cx);
            }
        }));

        // A ListState carries measurements from the destroyed native window.
        // Invalidate those measurements for the new viewport, then restore a
        // stable message anchor. Keep the bookmark until the background channel
        // sends its authoritative Snapshot, which will reset the list again.
        if let Some(channel_id) = self.channel.as_ref().map(|channel| channel.id.clone()) {
            if !self.positions.contains_key(&channel_id) {
                self.remember_active_scroll();
            }
            let bookmark = self.positions.get(&channel_id).copied();
            self.list.reset(self.timeline.items().len());
            if let Some(bookmark) = bookmark {
                self.restore_history_scroll(bookmark);
            }
        }

        // This subscribes a new UI receiver to the same background Gateway.
        // BackgroundGateway::attach will NOT restart an existing network session.
        // Tasks spawned into the destroyed Window cannot finish. Clear their
        // loading flags before scheduling the replacement HTTP requests.
        self.home.reset_window_tasks();
        if self.session.is_some() {
            self.start_global_presence(window, cx);
            // Authoritative HTTP snapshots close gaps while no UI receiver
            // existed. A saved Workspace is not assumed to be current.
            self.refresh_inbox_badges(cx);
            self.refresh_home(window, cx);
        }
        if let Some(channel_id) = self.channel.as_ref().map(|c| c.id.clone()) {
            self.start_channel_watcher(channel_id, window, cx);
        }
        self.resume_floating_voice_chat(window, cx);
        // Pending window-scoped operations no longer have completion callbacks.
        // Reset their busy indicators rather than leaving controls locked.
        self.server_action_pending = false;
        self.invite_pending = false;
        self.members_loading = false;
        self.channels_pending = false;
        self.layout_refreshing = false;
        self.layout_refresh_queued = false;
        // Requests bound to the destroyed window cannot complete. Restart
        // their state synchronization on the replacement native window.
        self.security.loading = false;
        self.account_settings.loading = false;
        if self.session.is_some() {
            self.start_home_refresh(window, cx);
            if self.server.is_some() {
                self.reload_layout(None, window, cx);
                self.refresh_server_members(cx);
            }
        } else if !self.account_add_mode {
            // A keyring restore is window-scoped. If X was pressed during a
            // switch, its completion task was cancelled with the old window.
            self.login_pending = false;
            self.restore_pending = false;
            self.restore_login(window, cx);
        }
        self.send_pending = false;
        self.voice_chat.dragging = None;
        cx.notify();
    }

    /// Only an actual idle/active transition needs a workspace repaint.
    /// Mouse movement normally updates the timestamp without invalidating the UI.
    fn note_ui_activity(&mut self) -> bool {
        self.last_ui_activity = Instant::now();
        self.presence_activity.as_ref().is_some_and(|tx| {
            tx.send_if_modified(|idle| {
                if *idle {
                    *idle = false;
                    true
                } else {
                    false
                }
            })
        })
    }

    fn update_presence_idle(&mut self) -> bool {
        let should_idle = self.last_ui_activity.elapsed() >= Duration::from_secs(5 * 60);
        self.presence_activity.as_ref().is_some_and(|tx| {
            tx.send_if_modified(|idle| {
                if *idle != should_idle {
                    *idle = should_idle;
                    true
                } else {
                    false
                }
            })
        })
    }

    fn own_presence_status(&self) -> &str {
        // The gateway computes presence across *all* devices. Prefer that
        // authoritative public value in every view, including the account bar.
        // The local value is only used until the first gateway update arrives.
        if let Some(status) = self.own_effective_presence.as_deref() {
            return status;
        }
        if self.presence_mode == "online"
            && self
                .presence_activity
                .as_ref()
                .is_some_and(|tx| *tx.borrow())
        {
            "idle"
        } else {
            &self.presence_mode
        }
    }

    /// Starts when the account signs in, not when a channel is selected.
    fn start_global_presence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let user_id = session.user.id.clone();
        let revision = self.account_revision;
        let api = self.api.clone();
        let status_session = session.clone();
        let status_task = self
            .runtime
            .spawn(async move { api.my_presence(&status_session).await });
        cx.spawn(async move |view, cx| {
            let result = status_task.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision || view.presence_pending {
                    return;
                }
                if let Ok(Ok(status)) = result {
                    view.background.update_presence_mode(status.clone());
                    view.presence_mode = status;
                    cx.notify();
                }
            });
        })
        .detach();

        self.last_ui_activity = Instant::now();
        let (mut receiver, activity_tx, snapshot) =
            self.background.attach(self.api.clone(), session);
        self.presence_activity = Some(activity_tx);
        self.start_outgoing_listener(window, cx);
        // Replay compacted account state while the native window was absent.
        // The same lock used to create this snapshot installed the receiver,
        // so new events follow it in order and cannot vanish between the two.
        if let Some(preferences) = snapshot.notifications {
            if preferences.revision >= self.notifications.preferences.revision {
                self.notifications.preferences = preferences;
                self.notifications.loaded = true;
                self.notifications.error = None;
            }
        }
        if let Some(mode) = snapshot.own_mode {
            if !self.presence_pending {
                self.presence_mode = mode;
            }
        }
        for (target_id, status) in snapshot.users {
            if target_id == user_id {
                self.own_effective_presence = Some(status);
            } else {
                self.home.update_friend_presence(&target_id, &status);
                if let Some(Ok(members)) = &mut self.server_members {
                    for member in members {
                        if member.user_id == target_id { member.status = Some(status.clone()); }
                    }
                }
            }
        }
        for (channel_id, last_read) in snapshot.read_receipts {
            self.apply_inbox_read(&channel_id, last_read, cx);
        }
        // Server invalidations accumulated while the window was closed must be
        // applied even though the Gateway never disconnected.
        for (server_id, flags) in snapshot.server_changes {
            if flags & 8 != 0 { self.refresh_server_list(window, cx); }
            if flags & 1 != 0 { self.apply_server_change(&server_id, "server", window, cx); }
            if flags & 2 != 0 { self.apply_server_change(&server_id, "layout", window, cx); }
            if flags & 4 != 0 { self.apply_server_change(&server_id, "members", window, cx); }
            if flags & 16 != 0 { self.apply_server_change(&server_id, "voice", window, cx); }
        }
        if snapshot.inbox_revision > 0 {
            self.inbox.dirty = true;
        }
        self.load_notifications(cx);
        cx.spawn_in(window, async move |view, cx| {
            while let Some(event) = receiver.recv().await {
                let result = view.update_in(cx, |view, window, cx| {
                    if view.account_revision != revision {
                        return false;
                    }
                    match event {
                        PresenceEvent::Connected => {
                            // A reconnect might have missed events. Refresh the
                            // authoritative server projection as well as inbox.
                            view.load_inbox(false, cx);
                            view.refresh_server_list(window, cx);
                            if view.server.is_some() {
                                view.invalidate_voice_roster(cx);
                                view.refresh_server_info(cx);
                                view.reload_layout(None, window, cx);
                                view.refresh_server_members(cx);
                            }
                        }
                        PresenceEvent::InboxUpdate => {
                            view.invalidate_inbox(cx);
                            view.refresh_inbox_badges(cx);
                        },
                        PresenceEvent::ReadState {
                            channel_id,
                            last_read_id,
                        } => {
                            view.apply_inbox_read(&channel_id, last_read_id, cx);
                            view.refresh_inbox_badges(cx);
                        }
                        PresenceEvent::ServerState { server_id, scope } => {
                            view.apply_server_change(&server_id, &scope, window, cx);
                        }
                        PresenceEvent::Update {
                            user_id: ref target,
                            status: ref next,
                        } => {
                            if target == &user_id {
                                view.own_effective_presence = Some(next.clone());
                            } else {
                                view.home.update_friend_presence(target, next);
                                if let Some(Ok(members)) = &mut view.server_members {
                                    for member in members {
                                        if member.user_id == *target {
                                            member.status = Some(next.clone());
                                        }
                                    }
                                }
                            }
                        }
                        PresenceEvent::Notification(event) => {
                            view.receive_notification(*event, window, cx)
                        }
                        PresenceEvent::NotificationSettings(preferences) => {
                            if preferences.revision >= view.notifications.preferences.revision {
                                view.background.update_notifications(preferences.clone());
                                view.notifications.preferences = preferences;
                                view.notifications.error = None;
                            }
                            view.notifications.loaded = true;
                            view.notifications.revision += 1;
                        }
                        PresenceEvent::Preference(ref status) => {
                            if !view.presence_pending {
                                view.presence_mode = status.clone();
                                // The next PRESENCE_UPDATE contains the public
                                // status calculated for all connected devices.
                                view.own_effective_presence = None;
                            }
                        }
                    }
                    cx.notify();
                    true
                });
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Respond to an account-wide server invalidation without switching away
    /// from the selected server or rebuilding the active message timeline.
    fn apply_server_change(
        &mut self, server_id: &str, scope: &str,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        if matches!(scope, "removed" | "servers") {
            self.server_cache.invalidate(server_id);
            self.refresh_server_list(window, cx);
            return;
        }
        if self.server.as_ref().is_none_or(|server| server.id != server_id) {
            if matches!(scope, "layout" | "permissions") {
                self.server_cache.invalidate(server_id);
            } else if scope == "members" {
                if let Some(snapshot) = self.server_cache.entries.get_mut(server_id) {
                    snapshot.members = None;
                    snapshot.authors.clear();
                    snapshot.author_colors.clear();
                    snapshot.author_avatars.clear();
                }
            }
            // A non-selected server will be fetched when it is selected.
            // Server name/icon in the rail is refreshed separately.
            if scope == "server" {
                self.refresh_server_list(window, cx);
            }
            return;
        }
        match scope {
            "server" => self.refresh_server_info(cx),
            "layout" => self.reload_layout(None, window, cx),
            "members" => self.refresh_server_members(cx),
            "voice" => self.invalidate_voice_roster(cx),
            "permissions" => {
                self.refresh_server_info(cx);
                self.reload_layout(None, window, cx);
                self.refresh_server_members(cx);
                // The roles editor is its own snapshot of the same data.
                if self.modal.as_ref().is_some_and(|modal|
                    matches!(&modal.content, modals::ModalContent::ServerSettings(_)))
                {
                    self.load_settings_roles(false, window, cx);
                }
            }
            _ => {}
        }
    }

    /// Refresh the sidebar's server list without discarding open conversations.
    /// Losing access to the selected server is the only case that closes it.
    fn refresh_server_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        let account = self.account_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.servers(&session).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account { return; }
                let Ok(Ok(servers)) = result else { return; };
                let previous = std::mem::replace(&mut view.servers, servers);
                view.server_cache.retain_servers(&view.servers);
                for server in &view.servers {
                    if !previous.iter().any(|old| old.id == server.id && old.icon == server.icon) {
                        view.server_icons.remove(&server.id);
                        view.load_server_icon(server, cx);
                    }
                }
                let active = view.server.as_ref().map(|server| server.id.clone());
                if let Some(active) = active {
                    if !view.servers.iter().any(|server| server.id == active) {
                        view.clear_server(window, cx);
                        view.server_cache.invalidate(&active);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn set_global_presence(&mut self, status: &'static str, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.presence_pending {
            return;
        }
        self.presence_menu_open = false;
        // The user's own mini-profile stays mounted when changing status.
        self.presence_pending = true;
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self
            .runtime
            .spawn(async move { api.set_presence(&session, status).await });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return;
                }
                view.presence_pending = false;
                match result {
                    Ok(Ok(saved)) => {
                        view.background.update_presence_mode(saved.clone());
                        view.presence_mode = saved;
                        view.own_effective_presence = None;
                    }
                    Ok(Err(error)) => view.notice = Some(error.to_string()),
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn request_icon(&self, source: String) -> tokio::task::JoinHandle<Option<Arc<RenderImage>>> {
        self.request_image(source, decode_icon)
    }

    fn request_image(
        &self,
        source: String,
        decode: fn(Vec<u8>) -> Option<Arc<RenderImage>>,
    ) -> tokio::task::JoinHandle<Option<Arc<RenderImage>>> {
        let cell = self
            .image_cache
            .lock()
            .expect("image cache lock")
            .cell(source.clone(), decode);
        let api = self.api.clone();
        let session = self.session.clone();
        let slots = self.icon_slots.clone();
        self.runtime.spawn(async move {
            let (image, _) = cell
                .get_or_init(|| async {
                    let image = async {
                        let _slot = slots.acquire().await.ok()?;
                        let bytes = if std::ptr::fn_addr_eq(
                            decode,
                            decode_icon as fn(Vec<u8>) -> Option<Arc<RenderImage>>,
                        ) {
                            api.server_icon(session.as_ref(), &source).await
                        } else {
                            api.media_image(session.as_ref(), &source).await
                        }
                        .ok()?;
                        tokio::task::spawn_blocking(move || decode(bytes))
                            .await
                            .ok()?
                    }
                    .await;
                    (image, std::time::Instant::now())
                })
                .await;
            image.clone()
        })
    }

    fn load_account_avatar(&self, source: Option<String>, cx: &mut Context<Self>) {
        let Some(source) = source.filter(|value| !value.trim().is_empty()) else {
            return;
        };
        let revision = self.account_revision;
        let request = self.request_icon(source);
        cx.spawn(async move |view, cx| {
            if let Ok(Some(avatar)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if revision == view.account_revision {
                        view.account_avatar = Some(avatar);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn load_server_icon(&self, server: &Server, cx: &mut Context<Self>) {
        let Some(source) = server.icon.clone().filter(|value| !value.trim().is_empty()) else {
            return;
        };
        let id = server.id.clone();
        let revision = self.account_revision;
        let request = self.request_icon(source.clone());

        cx.spawn(async move |view, cx| {
            if let Ok(Some(icon)) = request.await {
                let _ = view.update(cx, |view, cx| {
                    if revision == view.account_revision
                        && view
                            .servers
                            .iter()
                            .any(|server| server.id == id && server.icon.as_ref() == Some(&source))
                    {
                        view.server_icons.insert(id, icon);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn open_server_action(
        &mut self,
        action: ServerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server_action_pending {
            return;
        }
        self.server_entry =
            cx.new(|cx| InputState::new(window, cx).placeholder(action.placeholder()));
        self.server_action = Some(action);
        self.server_action_error = None;
        self.server_action_preview = None;
        self.server_action_preview_icon = None;
        self.server_action_rules = None;
        self.server_action_rules_loading = false;
        self.server_action_rules_accepted = false;
        let input = self.server_entry.clone();
        cx.subscribe(&input, |view, _, event: &gpui_component::input::InputEvent, cx| {
            if matches!(event, gpui_component::input::InputEvent::Change) {
                view.server_action_preview = None;
                view.server_action_preview_icon = None;
                view.server_action_rules = None;
                view.server_action_rules_loading = false;
                view.server_action_rules_accepted = false;
                view.server_action_error = None;
                cx.notify();
            }
        }).detach();
        self.open_modal(modals::ModalContent::ServerAction, window, cx);
        self.server_entry
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Handle a validated native invitation without opening a second session.
    /// When the account isn't ready, keep only the short public invite slug.
    pub(crate) fn open_external_invite(&mut self, identifier: String,
        window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            self.pending_external_invite = Some(identifier);
            self.notice = Some(tr("invitations.sign_in_to_open_link").to_owned());
            cx.notify();
            return;
        }
        if self.server_action_pending {
            self.pending_external_invite = Some(identifier);
            return;
        }
        self.pending_external_invite = None;
        self.open_server_action(ServerAction::Join, window, cx);
        self.server_entry.update(cx, |input, cx| {
            input.set_value(identifier, window, cx);
        });
        self.load_invite_preview(window, cx);
    }

    fn load_invite_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.server_action_pending || !matches!(self.server_action, Some(ServerAction::Join)) { return; }
        let input = self.server_entry.read(cx).value().trim().to_owned();
        let identifier = match postline_core::invite_identifier(&input) {
            Ok(id) => id,
            Err(error) => { self.server_action_error = Some(error.to_string()); cx.notify(); return; }
        };
        self.server_action_pending = true;
        self.server_action_error = None;
        self.server_action_preview_icon = None;
        self.server_action_rules = None;
        self.server_action_rules_accepted = false;
        self.server_action_rules_loading = false;
        let revision = self.account_revision;
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.preview_invite(&session, &identifier).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != revision || sequence != view.modal.as_ref().map(|m| m.sequence)
                    || !matches!(view.server_action, Some(ServerAction::Join)) { return; }
                view.server_action_pending = false;
                match result {
                    Ok(Ok(preview)) => {
                        let icon = preview.server_icon.clone();
                        let server_id = preview.server_id.clone();
                        let rules_required = preview.requirements.rules.required;
                        view.server_action_preview = Some(preview);
                        view.server_action_error = None;
                        if rules_required {
                            view.load_invite_rules(window, cx);
                        }
                        if let Some(icon) = icon.filter(|source| !source.is_empty()) {
                            let task = view.request_icon(icon);
                            cx.spawn(async move |view, cx| {
                                if let Ok(Some(image)) = task.await {
                                    let _ = view.update(cx, |view, cx| {
                                        if view.account_revision == revision
                                            && view.modal.as_ref().map(|m| m.sequence) == sequence
                                            && view.server_action_preview.as_ref().is_some_and(|p| p.server_id == server_id)
                                        {
                                            view.server_action_preview_icon = Some(image);
                                            cx.notify();
                                        }
                                    });
                                }
                            }).detach();
                        }
                    }
                    Ok(Err(error)) => view.server_action_error = Some(error.to_string()),
                    Err(error) => view.server_action_error = Some(error.to_string()),
                }
                if let Some(identifier) = view.pending_external_invite.take() {
                    view.open_external_invite(identifier, window, cx);
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn select_invite_account(&mut self, user_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_action_pending || self.session.as_ref().is_some_and(|s| s.user.id == user_id) {
            return;
        }
        if !self.security.saved {
            self.server_action_error = Some(tr("accounts.save_before_switch").to_owned());
            cx.notify();
            return;
        }
        let input = self.server_entry.read(cx).value().trim().to_owned();
        let Ok(identifier) = postline_core::invite_identifier(&input) else { return };
        self.pending_invite_after_switch = Some((user_id.to_owned(), identifier));
        self.switch_account(user_id, window, cx);
    }

    fn submit_server_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(action)) = (self.session.clone(), self.server_action) else {
            return;
        };
        if self.server_action_pending { return; }
        if matches!(action, ServerAction::Join) && self.server_action_preview.is_none() {
            self.load_invite_preview(window, cx);
            return;
        }
        let input = self.server_entry.read(cx).value().trim().to_owned();
        if input.is_empty() {
            self.server_action_error = Some(crate::locale::tf!("app.enter", field = action.placeholder()));
            window.refresh();
            cx.notify();
            return;
        }
        let preview_channel = self.server_action_preview.as_ref().and_then(|preview|
            preview.destination_channel.as_ref().map(|c| c.id.clone())
                .or_else(|| preview.channel_id.clone()));
        let requires_rules = self.server_action_preview.as_ref().is_some_and(|p| p.requirements.rules.required);
        if self.server_action_preview.as_ref().is_some_and(|preview|
            preview.requirements.questionnaire.required || preview.requirements.approval_required)
        {
            self.server_action_error = Some(tr("invitations.onboarding_pending").to_owned());
            cx.notify();
            return;
        }
        let accepted_revision = if requires_rules && self.server_action_rules_accepted {
            self.server_action_rules.as_ref().map(|rules| rules.revision)
        } else if requires_rules { None } else { Some(0) };
        let Some(accepted_revision) = accepted_revision else {
            self.server_action_error = Some(tr("rules.acknowledge_required").to_owned());
            cx.notify();
            return;
        };
        self.server_action_pending = true;
        self.server_action_error = None;
        let revision = self.account_revision;
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            match action {
                ServerAction::Create => api.create_server(&session, &input).await.map(|server| (server, None)),
                ServerAction::Join => {
                    let server = if requires_rules {
                        api.accept_invite_rules(&session, &input, accepted_revision).await?
                    } else {
                        api.join_resolved_invite(&session, &input).await?
                    };
                    // For official invitations the destination is private until
                    // membership exists. Reload the preview *after* joining.
                    let destination = api.preview_invite(&session, &input).await.ok()
                        .and_then(|preview| preview.destination_channel.map(|c| c.id)
                            .or(preview.channel_id));
                    Ok((server, destination))
                },
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if revision != view.account_revision || sequence != view.modal.as_ref().map(|m| m.sequence) {
                    return;
                }
                view.server_action_pending = false;
                match result {
                    Ok(Ok((server, actual_destination))) => {
                        let preferred_channel = actual_destination.or(preview_channel.clone());
                        if let Some(existing) = view.servers.iter_mut().find(|item| item.id == server.id) {
                            *existing = server.clone();
                        } else {
                            view.servers.push(server.clone());
                        }
                        view.close_modal(window, cx);
                        view.server_icons.remove(&server.id);
                        view.load_server_icon(&server, cx);
                        if view.server.as_ref().is_some_and(|s| s.id == server.id) {
                            if let Some(channel) = preferred_channel.as_deref()
                                .and_then(|id| view.channels.iter().find(|c| c.id == id && !c.is_voice()).cloned())
                            {
                                view.select_channel(channel, window, cx);
                            }
                        } else {
                            view.select_server_preferring(server, preferred_channel, window, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        if postline_core::auth_error_code(&error) == Some("RULES_CHANGED") {
                            view.server_action_rules = None;
                            view.server_action_rules_accepted = false;
                            view.server_action_error = Some(tr("rules.changed").to_owned());
                            view.load_invite_rules(window, cx);
                        } else {
                            view.server_action_error = Some(error.to_string());
                        }
                    }
                    Err(error) => view.server_action_error =
                        Some(crate::locale::tf!("app.action_interrupted", error = error)),
                }
                // A link may have arrived while an earlier join was still in
                // flight. Show it now, using the usual preview/consent flow.
                if let Some(identifier) = view.pending_external_invite.take() {
                    view.open_external_invite(identifier, window, cx);
                }
                window.refresh();
                cx.notify();
            });
        }).detach();
        window.refresh();
        cx.notify();
    }

    fn invite(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        if self.invite_pending || !self.can_invite() {
            return;
        }

        self.invite_pending = true;
        self.invite_result = None;
        let revision = self.server_revision;
        let id = server.id.clone();
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.create_invite(&session, &id).await });
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |view, cx| {
                if revision != view.server_revision {
                    return;
                }
                view.invite_pending = false;
                view.invite_result = Some(match result {
                    Ok(Ok(code)) => {
                        // Portable native URI, handled by the installed Postline desktop protocol.
                        let link = format!("postline://invite/{code}");
                        cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                        Ok(link)
                    }
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(error) => Err(crate::locale::tf!("app.invite_interrupted", error = error)),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Preserve UI projections before leaving a server. Message timelines are
    /// deliberately not copied; BackgroundGateway already caches channel data.
    fn stash_selected_server(&mut self) {
        let Some(id) = self.server.as_ref().map(|server| server.id.clone()) else { return; };
        let snapshot = ServerSnapshot {
            channels: std::mem::take(&mut self.channels),
            categories: std::mem::take(&mut self.categories),
            access: self.server_access,
            members: self.server_members.take(),
            authors: std::mem::take(&mut self.authors),
            author_colors: std::mem::take(&mut self.author_colors),
            author_avatars: std::mem::take(&mut self.author_avatars),
            banner: self.server_banner.take(),
            banner_url: self.server.as_ref().and_then(|server| server.banner_url.clone()),
            last_channel: self.channel.as_ref().map(|channel| channel.id.clone()),
        };
        self.server_cache.put(id, snapshot);
    }

    /// Prefetch just a few channel trees after login. No history, avatars or
    /// membership requests: sidebar navigation must not flood the server.
    fn prewarm_server_layouts(&mut self, skip_server: Option<&str>, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        // Avoid requesting the restored server twice; its selection already
        // starts an authoritative layout fetch. Limit speculative background
        // traffic so switching accounts does not compete with the visible UI.
        let targets: Vec<String> = self.servers.iter()
            .filter(|server| Some(server.id.as_str()) != skip_server)
            .take(2).map(|server| server.id.clone()).collect();
        if targets.is_empty() { return; }
        let generation = self.server_cache.generation;
        let account_revision = self.account_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            let mut loaded = Vec::new();
            for id in targets {
                if let Ok((channels, categories)) = tokio::try_join!(
                    api.channels(&session, &id), api.categories(&session, &id)
                ) {
                    loaded.push((id, channels, categories));
                }
            }
            loaded
        });
        cx.spawn(async move |view, cx| {
            let Ok(loaded) = request.await else { return; };
            let _ = view.update(cx, |view, _| {
                if view.account_revision != account_revision
                    || view.server_cache.generation != generation { return; }
                for (id, channels, categories) in loaded {
                    if !view.servers.iter().any(|server| server.id == id)
                        || view.server.as_ref().is_some_and(|server| server.id == id)
                        || view.server_cache.entries.contains_key(&id) { continue; }
                    view.server_cache.put(id, ServerSnapshot {
                        channels, categories, ..Default::default()
                    });
                }
            });
        }).detach();
    }

    fn clear_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stash_selected_server();
        self.server_revision += 1;
        self.dismiss_context_menu_now(window, cx);
        self.invite_pending = false;
        self.invite_result = None;
        self.server = None;
        self.voice.clear_rosters();
        self.server_banner = None;
        self.server_access = ServerAccess::default();
        self.channels.clear();
        self.categories.clear();
        self.authors.clear();
        self.author_avatars.clear();
        self.author_colors.clear();
        self.server_members = None;
        self.members_loading = false;
        self.channels_pending = false;
        self.layout_refreshing = false;
        self.layout_refresh_queued = false;
        self.clear_channel(window, cx);
    }

    /// Called while the old native window still exists. Record the visible
    /// message rather than the current row number (which changes on refresh).
    pub(crate) fn remember_active_scroll(&mut self) {
        let Some(channel_id) = self.channel.as_ref().map(|channel| channel.id.clone()) else {
            return;
        };
        let messages = self.timeline.items();
        if messages.is_empty() {
            return;
        }
        let offset = self.list.logical_scroll_top();
        let bookmark = if (self.history_at_bottom && !self.looking_at_history)
            || offset.item_ix >= messages.len()
        {
            HistoryScrollBookmark::Bottom
        } else {
            HistoryScrollBookmark::Message {
                id: messages[offset.item_ix].id,
                offset_in_item: offset.offset_in_item,
            }
        };
        self.positions.insert(channel_id, bookmark);
    }

    fn restore_history_scroll(&mut self, bookmark: HistoryScrollBookmark) {
        let messages = self.timeline.items();
        let count = messages.len();
        let offset = match bookmark {
            HistoryScrollBookmark::Bottom => None,
            HistoryScrollBookmark::Message { id, offset_in_item } => {
                bookmark_message_index(count, id, |index| messages[index].id).map(|index| {
                    let offset_in_item = if messages[index].id == id {
                        offset_in_item
                    } else {
                        // The bookmarked message was deleted. Start at the
                        // next message instead of borrowing its row offset.
                        px(0.)
                    };
                    ListOffset { item_ix: index, offset_in_item }
                })
            }
        };
        if let Some(offset) = offset {
            self.history_at_bottom = false;
            self.list.scroll_to(offset);
        } else {
            // The original message may have left the bounded background cache.
            // The safest fallback is the latest page, not an unrelated top row.
            self.history_at_bottom = true;
            self.list.scroll_to(ListOffset { item_ix: count, offset_in_item: px(0.) });
        }
    }

    /// Persist only navigation metadata, never messages, tokens or draft content.
    /// This runs on account switches and native window close, not in `render` or
    /// on each scroll event. A failed disk write leaves the older snapshot intact.
    pub(crate) fn persist_navigation(&mut self) {
        let Some(user_id) = self.session.as_ref().map(|session| session.user.id.clone()) else {
            return;
        };
        self.remember_active_scroll();
        let settings_tab = self.modal.as_ref().and_then(|modal| {
            match &modal.content {
                modals::ModalContent::Settings(tab) => Some(*tab),
                _ => modal.return_to_settings,
            }
        }).map(|tab| tab.id().to_owned());
        let bookmarks = self.positions.iter().map(|(id, position)| {
            let bookmark = match position {
                HistoryScrollBookmark::Bottom => crate::navigation::Bookmark::Bottom,
                HistoryScrollBookmark::Message { id, offset_in_item } => {
                    crate::navigation::Bookmark::Message {
                        id: *id,
                        offset_px: f32::from(*offset_in_item),
                    }
                }
            };
            (id.clone(), bookmark)
        }).collect();
        let state = crate::navigation::Navigation {
            server_id: self.server.as_ref().map(|server| server.id.clone()),
            channel_id: self.channel.as_ref().map(|channel| channel.id.clone()),
            friends: self.home.view == home::HomeView::Friends,
            settings_tab,
            bookmarks,
        };
        if let Err(error) = crate::navigation::save(&self.api, &user_id, state) {
            eprintln!("Postline: cannot persist account navigation: {error:#}");
        }
    }

    fn restore_navigation(&mut self, state: crate::navigation::Navigation,
        window: &mut Window, cx: &mut Context<Self>) {
        self.positions = state.bookmarks.into_iter().map(|(channel, bookmark)| {
            let position = match bookmark {
                crate::navigation::Bookmark::Bottom => HistoryScrollBookmark::Bottom,
                crate::navigation::Bookmark::Message { id, offset_px } => {
                    HistoryScrollBookmark::Message { id, offset_in_item: px(offset_px) }
                }
            };
            (channel, position)
        }).collect();
        self.home.view = if state.friends { home::HomeView::Friends } else { home::HomeView::Chats };
        if let Some(server) = state.server_id.as_ref().and_then(|id| {
            self.servers.iter().find(|server| &server.id == id).cloned()
        }) {
            self.select_server_preferring(server, state.channel_id, window, cx);
        } else if !state.friends {
            // DM data is loaded by refresh_home; resolve its ID against the
            // authoritative list before attaching the channel's receiver.
            self.pending_dm_restore = state.channel_id;
        }
        if let Some(tab) = state.settings_tab.as_deref()
            .and_then(modals::SettingsTab::from_nav_id) {
            self.open_modal(modals::ModalContent::Settings(tab), window, cx);
            match tab {
                modals::SettingsTab::Notifications if !self.notifications.loaded => {
                    self.load_notifications(cx);
                }
                modals::SettingsTab::Account => self.load_account_settings(window, cx),
                modals::SettingsTab::Security => self.load_security_sessions(true, window, cx),
                _ => {}
            }
        }
    }

    fn clear_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_composer_draft(cx);
        self.remember_active_scroll();
        self.history_at_bottom = true;
        self.new_messages_away = 0;
        self.looking_at_history = false;
        self.jump_to_unread = false;
        self.jump_pending = false;
        self.history_replay = None;
        self.read_request_up_to = 0;
        if let Some(channel) = self.channel.as_ref() {
            self.background.detach_channel(&channel.id, crate::background::ChannelView::Main);
        }
        self.channel_revision += 1;
        self.channel = None;
        self.live = false;
        self.send_pending = false;
        self.editing = None;
        self.selection = None;
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| !menu.is_server())
        {
            self.dismiss_context_menu_now(window, cx);
        }
        self.delete_pending = false;
        if self.deleting_message().is_some() {
            self.dismiss_modal_now(window, cx);
        }
        self.before = None;
        self.older = None;
        self.timeline.replace(Vec::new());
        self.list.reset(0);
        self.connection.clear();
        if self.image_viewer.is_some() {
            self.close_image_viewer(window, cx);
        }
        self.close_media_player_now(cx);
        self.notice = None;
        self.draft
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn select_server(&mut self, server: Server, window: &mut Window, cx: &mut Context<Self>) {
        self.select_server_preferring(server, None, window, cx);
    }

    fn select_server_preferring(&mut self, server: Server, preferred: Option<String>,
        window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() { return; }
        // Clicking the selected rail icon must not destroy an active chat.
        if self.server.as_ref().is_some_and(|active| active.id == server.id) { return; }
        let started = Instant::now();
        self.pending_dm_restore = None;
        self.clear_server(window, cx);
        let cached = self.server_cache.take(&server.id);
        self.server = Some(server);
        if let Some(cached) = cached {
            self.channels = cached.channels;
            self.categories = cached.categories;
            self.server_access = cached.access;
            self.server_members = cached.members;
            self.authors = cached.authors;
            self.author_colors = cached.author_colors;
            self.author_avatars = cached.author_avatars;
            // An inactive server may have changed its banner through Gateway.
            // Never paint a cached image associated with the previous URL.
            self.server_banner = if cached.banner_url == self.server.as_ref().and_then(|server| server.banner_url.clone()) {
                cached.banner
            } else { None };
            if let Some(channel) = preferred.as_deref().or(cached.last_channel.as_deref())
                .and_then(|id| self.channels.iter().find(|channel| channel.id == id && !channel.is_voice() && !channel.is_rules()).cloned()) {
                self.select_channel(channel, window, cx);
            }
        }
        if self.server_banner.is_none() { self.load_server_banner(cx); }
        // Stale-while-revalidate: cached sidebar first, authoritative REST next.
        self.refresh_server_info(cx);
        self.reload_layout(preferred, window, cx);
        self.refresh_server_members(cx);
        if std::env::var_os("POSTLINE_PERF_DEBUG").is_some() && started.elapsed().as_millis() >= 8 {
            eprintln!("Postline perf: switch server UI setup: {:?}", started.elapsed());
        }
        cx.notify();
    }

    pub(super) fn is_linked_voice_chat(&self, id: &str) -> bool {
        self.channels.iter().any(|channel| channel.is_voice()
            && channel.linked_text_channel_id.as_deref() == Some(id))
    }

    pub(super) fn voice_room_for_chat(&self, id: &str) -> Option<&Channel> {
        self.channels.iter().find(|channel| channel.is_voice()
            && channel.linked_text_channel_id.as_deref() == Some(id))
    }

    pub(super) fn open_voice_room(&mut self, channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat_id) = channel.linked_text_channel_id.as_deref() {
            if let Some(chat) = self.channels.iter().find(|item| item.id == chat_id).cloned() {
                if self.channel.as_ref().map(|current| current.id.as_str()) != Some(chat_id) {
                    self.select_channel(chat, window, cx);
                }
            }
        }
        self.join_voice_channel(channel, window, cx);
    }

    fn select_channel(&mut self, channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if channel.is_rules() {
            self.open_rules_channel(window, cx);
            return;
        }
        if self.session.is_none() {
            return;
        }
        self.clear_channel(window, cx);
        let id = channel.id.clone();
        self.channel = Some(channel);
        self.restore_composer_draft(window, cx);
        self.connection = postline_core::locale::Text::key("app.connecting");
        self.start_channel_watcher(id, window, cx);
        cx.notify();
    }

    fn start_channel_watcher(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return; };
        let revision = self.channel_revision;
        // Window attachment only: network worker and timeline cache survive X.
        let watched_id = id.clone();
        let server_id = self.server.as_ref().map(|server| server.id.clone());
        let mut receiver = self.background.attach_channel(
            self.api.clone(), session, id, server_id, crate::background::ChannelView::Main,
        );
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                let result = this.update_in(cx, |view, window, cx| {
                    if revision != view.channel_revision {
                        return false;
                    }
                    if matches!(event, GatewayEvent::SessionEnded) {
                        view.invalidate_session(window, cx);
                        return false;
                    }
                    if matches!(event, GatewayEvent::ChannelUnavailable) {
                        view.background.forget_channel(&watched_id);
                        if view.server.is_some() {
                            view.clear_channel(window, cx);
                            view.reload_layout(None, window, cx);
                        } else {
                            view.show_home(window, cx);
                        }
                        return false;
                    }
                    view.receive(event, cx);
                    cx.notify();
                    true
                });
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn receive(&mut self, event: GatewayEvent, cx: &mut Context<Self>) {
        match event {
            GatewayEvent::Snapshot(history) => {
                self.history_replay = None;
                self.stream_revision += 1;
                self.older = None;
                self.before = page_cursor(&history);
                self.reconcile_outbox_history(&history.items, cx);
                self.timeline.replace(history.items);
                self.list.reset(self.timeline.items().len());
                // Loading unread history may request an earlier page immediately.
                // The channel must be considered live before that request starts.
                self.connection = postline_core::locale::Text::key("common.online");
                self.live = true;
                self.history_at_bottom = true;
                self.looking_at_history = false;
                self.jump_pending = false;
                self.new_messages_away = 0;
                if let Some((target_channel, target_id)) = self.search_jump_target.clone() {
                    if self
                        .channel
                        .as_ref()
                        .is_some_and(|channel| channel.id == target_channel)
                    {
                        self.search_jump_target = None;
                        self.jump_to_message(target_id, cx);
                        return;
                    }
                }
                if let Some(channel) = self.channel.as_ref() {
                    let channel_id = channel.id.clone();
                    let unread_count = channel.unread_count;
                    if let Some(bookmark) = self.positions.remove(&channel_id) {
                        self.restore_history_scroll(bookmark);
                    } else if unread_count > 0 {
                        self.jump_to_unread = true;
                        self.go_to_first_unread(cx);
                    }
                }
            }
            GatewayEvent::Delta(delta) => {
                if matches!(&delta, Delta::Delete(_)) {
                    self.close_media_for_message(delta.id(), cx);
                }
                self.invalidate_inbox(cx);
                if let Some(replay) = &mut self.history_replay {
                    replay.push(delta.clone());
                }
                if let Delta::Create(message) = &delta {
                    self.reconcile_outbox_message(message, cx);
                    if self.server.is_none() {
                        self.home.note_dm_message(message, false);
                    }
                }
                if let Delta::Create(message) = &delta {
                    let own = self.session.as_ref().is_some_and(|session| message.author_id == session.user.id);
                    if !own && !self.history_at_bottom {
                        self.new_messages_away = self.new_messages_away.saturating_add(1);
                    }
                }
                if let Some(pending) = &mut self.older {
                    if delta.id() < pending.before {
                        pending.replay.push(delta.clone());
                    }
                }
                if let Some(change) = self.timeline.apply(delta) {
                    let next = match change {
                        TimelineChange::Insert(index) => {
                            self.list.splice(index..index, 1);
                            index + 1
                        }
                        TimelineChange::Update(index) => {
                            self.list.splice(index..index + 1, 1);
                            index + 1
                        }
                        TimelineChange::Remove(index) => {
                            self.list.splice(index..index + 1, 0);
                            index
                        }
                    };
                    self.refresh_message_row(next);
                }
                if self.history_at_bottom && !self.looking_at_history {
                    self.mark_current_read(cx);
                }
            }
            GatewayEvent::Retrying(reason) => {
                self.stream_revision += 1;
                self.older = None;
                self.history_replay = None;
                self.jump_pending = false;
                self.connection =
                    postline_core::locale::Text::with("app.reconnecting", vec![("reason", reason)]);
                self.live = false;
            }
            GatewayEvent::Stopped(reason) => {
                self.stream_revision += 1;
                self.older = None;
                self.history_replay = None;
                self.jump_pending = false;
                self.connection = reason.into();
                self.live = false;
            }
            GatewayEvent::ChannelUnavailable | GatewayEvent::SessionEnded => {
                unreachable!("handled with the window in select_channel")
            }
        }
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(channel), Some(before)) =
            (self.session.clone(), self.channel.as_ref(), self.before)
        else {
            return;
        };
        if self.older.is_some() || !self.live || self.jump_pending {
            return;
        }
        self.older = Some(PendingPage {
            before,
            replay: Vec::new(),
        });
        self.notice = None;
        cx.notify();

        let api = self.api.clone();
        let id = channel.id.clone();
        let revision = (self.channel_revision, self.stream_revision);
        let request = self
            .runtime
            .spawn(async move { api.history(&session, &id, Some(before)).await });
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |view, cx| {
                if revision != (view.channel_revision, view.stream_revision) {
                    return;
                }
                let Some(pending) = view.older.take() else {
                    return;
                };
                match result {
                    Ok(Ok(history)) => {
                        view.before = page_cursor(&history).filter(|cursor| *cursor < before);
                        let mut next = None;
                        for index in view.timeline.prepend(history.items, before, pending.replay) {
                            if let Some(previous) = next.filter(|previous| *previous != index) {
                                view.refresh_message_row(previous);
                            }
                            view.list.splice(index..index, 1);
                            next = Some(index + 1);
                        }
                        if let Some(index) = next {
                            view.refresh_message_row(index);
                        }
                        if view.jump_to_unread {
                            view.go_to_first_unread(cx);
                        }
                    }
                    Ok(Err(error)) => {
                        view.notice = Some(crate::locale::tf!("app.history", error = error))
                    }
                    Err(error) => {
                        view.notice = Some(crate::locale::tf!(
                            "app.loading_history_was_interrupted",
                            error = error
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the first unread message even if it requires loading earlier pages.
    fn go_to_first_unread(&mut self, cx: &mut Context<Self>) {
        self.history_at_bottom = false;
        let Some(channel) = self.channel.as_ref() else {
            return;
        };
        if self.timeline.items().is_empty() {
            self.jump_to_unread = false;
            return;
        }
        let last_read = channel
            .last_read_message_id
            .as_deref()
            .and_then(|id| id.parse::<u64>().ok())
            .unwrap_or(0);
        if self.timeline.items()[0].id > last_read && self.before.is_some() {
            self.jump_to_unread = true;
            self.load_older(cx);
            return;
        }
        self.jump_to_unread = false;
        let me = self.session.as_ref().map(|session| session.user.id.as_str()).unwrap_or("");
        let index = self.timeline.items().iter().position(|message|
            message.id > last_read && message.author_id != me
        );
        if let Some(index) = index {
            self.history_at_bottom = false;
            self.list.scroll_to_reveal_item(index);
            // The target is the first unread message: opening it acknowledges
            // that message, not messages later in the timeline.
            let id = self.timeline.items()[index].id;
            self.mark_read_up_to(id, cx);
            cx.notify();
        }
    }

    fn mark_current_read(&mut self, cx: &mut Context<Self>) {
        if !self.history_at_bottom || self.looking_at_history { return; }
        if let Some(last) = self.timeline.items().last() {
            self.mark_read_up_to(last.id, cx);
        }
    }

    fn mark_visible_read(&mut self, visible_end: usize, cx: &mut Context<Self>) {
        if self.looking_at_history || visible_end == 0 { return; }
        if let Some(message) = self.timeline.items().get(visible_end.saturating_sub(1)) {
            self.mark_read_up_to(message.id, cx);
        }
    }

    /// Only acknowledge a concrete message ID the user has navigated to.
    /// Never ask the API to mark the whole channel by omitting messageId.
    fn mark_read_up_to(&mut self, id: u64, cx: &mut Context<Self>) {
        let (Some(session), Some(channel)) = (self.session.clone(), self.channel.as_ref()) else {
            return;
        };
        let previous = channel
            .last_read_message_id
            .as_deref()
            .and_then(|id| id.parse::<u64>().ok())
            .unwrap_or(0);
        if id <= previous || id <= self.read_request_up_to {
            return;
        }
        let channel_id = channel.id.clone();
        let revision = self.channel_revision;
        self.read_request_up_to = id;
        let api = self.api.clone();
        let own_user_id = session.user.id.clone();
        let request = self
            .runtime
            .spawn(async move { api.mark_read(&session, &channel_id, id).await });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if revision != view.channel_revision {
                    return;
                }
                match result {
                    Ok(Ok(())) => {
                        if let Some(channel) = &mut view.channel {
                            let current = channel.last_read_message_id.as_deref()
                                .and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
                            if id <= current { return; }
                            channel.last_read_message_id = Some(id.to_string());
                            // Do not clear every unread on a partial scroll.
                            // The server will recompute the exact remaining total.
                            let remaining = view.timeline.items().iter()
                                .filter(|message| message.id > id && message.author_id != own_user_id)
                                .count() as u64;
                            channel.unread_count = remaining;
                            for item in &mut view.channels {
                                if item.id == channel.id {
                                    item.last_read_message_id = Some(id.to_string());
                                    item.unread_count = remaining;
                                }
                            }
                            if remaining == 0 { view.home.mark_dm_read(&channel.id, id); }
                            view.inbox.read_through(&channel.id, id);
                        }
                        // The authoritative unread count also includes messages
                        // outside the currently loaded history window.
                        view.refresh_inbox_badges(cx);
                        cx.notify();
                    }
                    _ => {
                        view.read_request_up_to = 0;
                    }
                }
            });
        })
        .detach();
    }

    fn begin_history_reload(&mut self) {
        // Any earlier pagination request belongs to the old timeline basis.
        self.stream_revision += 1;
        self.older = None;
        self.jump_to_unread = false;
        self.jump_pending = true;
        self.history_replay = Some(Vec::new());
    }

    /// Jump to a reply target, including targets older than the loaded page.
    pub(super) fn jump_to_message(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.jump_pending {
            return;
        }
        if let Ok(index) = self
            .timeline
            .items()
            .binary_search_by_key(&id, |message| message.id)
        {
            self.history_at_bottom = false;
            self.list.scroll_to_reveal_item(index);
            cx.notify();
            return;
        }
        let (Some(session), Some(channel)) = (self.session.clone(), self.channel.as_ref()) else {
            return;
        };
        let channel_id = channel.id.clone();
        self.begin_history_reload();
        let revision = (self.channel_revision, self.stream_revision);
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.history_through(&session, &channel_id, id).await });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if revision != (view.channel_revision, view.stream_revision) {
                    return;
                }
                let Some(replay) = view.history_replay.take() else {
                    return;
                };
                view.jump_pending = false;
                match result {
                    Ok(Ok(history)) => {
                        let before = page_cursor(&history);
                        let mut timeline = Timeline::default();
                        timeline.replace_and_replay(history.items, replay);
                        if let Ok(index) = timeline.items().binary_search_by_key(&id, |m| m.id) {
                            view.before = before;
                            view.timeline = timeline;
                            view.list.reset(view.timeline.items().len());
                            view.looking_at_history = true;
                            view.history_at_bottom = false;
                            view.list.scroll_to_reveal_item(index);
                        } else {
                            view.notice = Some(tr("app.original_message_was_deleted").into());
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

    pub(super) fn return_to_latest(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(channel)) = (self.session.clone(), self.channel.as_ref()) else {
            return;
        };
        if self.jump_pending {
            return;
        }
        let channel_id = channel.id.clone();
        self.begin_history_reload();
        let revision = (self.channel_revision, self.stream_revision);
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.history(&session, &channel_id, None).await });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if revision != (view.channel_revision, view.stream_revision) {
                    return;
                }
                let Some(replay) = view.history_replay.take() else {
                    return;
                };
                view.jump_pending = false;
                match result {
                    Ok(Ok(history)) => {
                        view.before = page_cursor(&history);
                        view.timeline.replace_and_replay(history.items, replay);
                        view.list.reset(view.timeline.items().len());
                        view.looking_at_history = false;
                        view.history_at_bottom = true;
                        view.new_messages_away = 0;
                        view.list.scroll_to(ListOffset {
                            item_ix: view.timeline.items().len(),
                            offset_in_item: px(0.),
                        });
                        view.mark_current_read(cx);
                    }
                    Ok(Err(error)) => view.notice = Some(error.to_string()),
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_message_row(&self, index: usize) {
        if index < self.list.item_count() {
            self.list.splice(index..index + 1, 1);
        }
    }

    /// A failed request can be retried with the original nonce. It is never
    /// re-created as a new logical message, even after switching channels.
    fn retry_outgoing(&mut self, channel_id: &str, nonce: &str, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let main_live = self.live && self.channel.as_ref().is_some_and(|ch| ch.id == channel_id);
        let voice_live = self.voice_chat.live && self.voice_chat.channel_id.as_deref() == Some(channel_id);
        if !main_live && !voice_live { return; }
        let Some(item) = self.outbox.get_mut(channel_id).and_then(|items| {
            items
                .iter_mut()
                .find(|item| item.nonce == nonce && !item.sending)
        }) else {
            return;
        };
        item.sending = true;
        item.error = None;
        let sending = item.clone();
        self.schedule_draft_save(cx);
        self.start_outgoing_request(session, channel_id.to_string(), sending, cx);
    }

    fn discard_outgoing(&mut self, channel_id: &str, nonce: &str, cx: &mut Context<Self>) {
        if let Some(items) = self.outbox.get_mut(channel_id) {
            items.retain(|item| item.nonce != nonce || item.sending);
            if items.is_empty() {
                self.outbox.remove(channel_id);
            }
        }
        self.schedule_draft_save(cx);
        cx.notify();
    }

    fn reconcile_outbox_message(
        &mut self,
        message: &postline_core::Message,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else {
            return;
        };
        if message.author_id != session.user.id {
            return;
        }
        let Some(nonce) = message.client_nonce.as_deref() else {
            return;
        };
        if let Some(items) = self.outbox.get_mut(&message.channel_id) {
            let previous = items.len();
            items.retain(|item| item.nonce != nonce);
            if items.len() != previous {
                if items.is_empty() {
                    self.outbox.remove(&message.channel_id);
                }
                self.schedule_draft_save(cx);
            }
        }
    }

    fn reconcile_outbox_history(
        &mut self,
        messages: &[postline_core::Message],
        cx: &mut Context<Self>,
    ) {
        for message in messages {
            self.reconcile_outbox_message(message, cx);
        }
    }

    /// A new native window only subscribes to terminal send results. The send
    /// itself is performed and retained by the background account service.
    fn start_outgoing_listener(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let revision = self.account_revision;
        let (mut receiver, completed) = self.background.attach_outgoing();
        for event in completed {
            self.apply_outgoing_result(event, cx);
        }
        cx.spawn_in(window, async move |view, cx| {
            while let Some(event) = receiver.recv().await {
                let result = view.update_in(cx, |view, _, cx| {
                    if view.account_revision != revision {
                        return false;
                    }
                    view.apply_outgoing_result(event, cx);
                    cx.notify();
                    true
                });
                if !matches!(result, Ok(true)) { break; }
            }
        }).detach();
    }

    fn apply_outgoing_result(&mut self, event: OutgoingResult, cx: &mut Context<Self>) {
        let nonce = event.nonce().to_owned();
        match event {
            OutgoingResult::Sent { channel_id, message, .. } => {
                self.reconcile_outbox_message(&message, cx);
                if self.channel.as_ref().is_some_and(|ch| ch.id == channel_id)
                    && !self.looking_at_history
                {
                    self.receive(GatewayEvent::Delta(Delta::Create(message)), cx);
                }
            }
            OutgoingResult::Failed { channel_id, error, .. } => {
                if let Some(item) = self.outbox.get_mut(&channel_id)
                    .and_then(|items| items.iter_mut().find(|item| item.nonce == nonce))
                {
                    item.sending = false;
                    item.error = Some(error);
                    self.schedule_draft_save(cx);
                }
            }
        }
        self.background.acknowledge_outgoing(&nonce);
    }

    fn start_outgoing_request(
        &mut self,
        session: Session,
        channel_id: String,
        outgoing: drafts::Outgoing,
        cx: &mut Context<Self>,
    ) {
        let api = self.api.clone();
        let writer = self.draft_writer.clone();
        let snapshot = writer.snapshot(
            &session.user.id,
            self.drafts.clone(),
            self.embed_drafts.clone(),
            self.outbox.clone(),
        );
        let nonce = outgoing.nonce.clone();
        let request_channel = channel_id.clone();
        let request_session = session.clone();
        let fallback_channel = channel_id.clone();
        let fallback_nonce = nonce.clone();
        let accepted = self.background.dispatch_outgoing(&session, channel_id, nonce, async move {
            // Commit the nonce first: a retry after a crash must never create
            // a second logical message on the server.
            let result: anyhow::Result<postline_core::Message> = async {
                let snapshot = snapshot?;
                tokio::task::spawn_blocking(move || writer.commit(snapshot)).await??;
                api.send(
                    &request_session,
                    &request_channel,
                    &outgoing.content,
                    &outgoing.embeds,
                    outgoing.reply_to,
                    &outgoing.nonce,
                    &outgoing.media,
                ).await
            }.await;
            result.map_err(|err| err.to_string())
        });
        if !accepted {
            if let Some(item) = self.outbox.get_mut(&fallback_channel)
                .and_then(|items| items.iter_mut().find(|item| item.nonce == fallback_nonce))
            {
                item.sending = false;
                item.error = Some(tr("security.your_session_has_ended_sign_in_again").into());
                self.schedule_draft_save(cx);
            }
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(channel)) = (self.session.clone(), self.channel.as_ref()) else {
            return;
        };
        if self.send_pending {
            return;
        }
        let edit_id = self.editing.as_ref().map(|edit| edit.id);
        if edit_id.is_some() && !self.live {
            return;
        }
        if let Some(id) = edit_id {
            if !self
                .own_message(id)
                .is_some_and(|message| message.kind == "text")
            {
                self.notice = Some(tr("app.this_message_can_no_longer_be_edited").into());
                cx.notify();
                return;
            }
        }
        let input = self.composer_input().clone();
        let draft = input.read(cx).value().to_string();
        let cards = match edit_id {
            None => self
                .embed_drafts
                .get(&channel.id)
                .cloned()
                .unwrap_or_default(),
            Some(id) => self
                .own_message(id)
                .map(|m| m.embeds.clone())
                .unwrap_or_default(),
        };
        let media = if edit_id.is_none() {
            self.drafts
                .get(&channel.id)
                .map(|draft| draft.media.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if edit_id.is_none() && self.current_attachment_pending() {
            return;
        }
        if draft.trim().is_empty() && cards.is_empty() && media.is_empty() {
            return;
        }
        if draft.chars().count() > MESSAGE_LIMIT {
            self.notice = Some(crate::locale::tf!(
                "app.messages_can_be_up_to_characters",
                limit = crate::locale::number(MESSAGE_LIMIT as u64)
            ));
            cx.notify();
            return;
        }
        self.notice = None;
        let channel_id = channel.id.clone();
        if edit_id.is_none() {
            let outgoing = drafts::Outgoing {
                nonce: drafts::next_nonce(),
                content: draft,
                embeds: cards,
                media,
                reply_to: self.reply_target(),
                sending: true,
                error: None,
            };
            self.outbox
                .entry(channel_id.clone())
                .or_default()
                .push(outgoing.clone());
            self.clear_attachment_preview(&channel_id);
            self.embed_drafts.remove(&channel_id);
            self.drafts.remove(&channel_id);
            input.update(cx, |input, cx| input.set_value("", window, cx));
            self.start_outgoing_request(session, channel_id, outgoing, cx);
            return;
        }
        // Edits retain their existing request lifecycle and do not create a
        // second logical message. The draft stays intact on failure.
        let id = edit_id.expect("checked above");
        self.send_pending = true;
        let api = self.api.clone();
        let revision = self.channel_revision;
        let account_revision = self.account_revision;
        let request = self
            .runtime
            .spawn(async move { api.edit_message(&session, id, &draft).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.account_revision != account_revision || view.channel_revision != revision {
                    return;
                }
                view.send_pending = false;
                match result {
                    Ok(Ok(())) => view.finish_edit(window, cx),
                    Ok(Err(error)) => view.notice = Some(format!("{}: {error}", tr("app.editing"))),
                    Err(error) => view.notice = Some(format!("{}: {error}", tr("app.editing"))),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.flush_drafts();
        // Channel worker belongs to BackgroundGateway; the Workspace may
        // disappear while the account continues to run without a window.
    }
}

fn page_cursor(history: &History) -> Option<u64> {
    if history.items.len() < PAGE_SIZE {
        return None;
    }
    history.items.iter().map(|message| message.id).min()
}

#[cfg(test)]
mod history_scroll_tests {
    use super::bookmark_message_index;

    #[test]
    fn finds_same_message_after_older_messages_are_prepended() {
        let original = [10_u64, 20, 30];
        let expanded = [1_u64, 5, 10, 20, 30];
        assert_eq!(bookmark_message_index(original.len(), 20, |i| original[i]), Some(1));
        assert_eq!(bookmark_message_index(expanded.len(), 20, |i| expanded[i]), Some(3));
    }

    #[test]
    fn deleted_anchor_uses_next_message() {
        let ids = [10_u64, 30, 40];
        assert_eq!(bookmark_message_index(ids.len(), 20, |i| ids[i]), Some(1));
    }

    #[test]
    fn missing_old_history_never_restores_at_unrelated_first_row() {
        let ids = [100_u64, 110, 120];
        assert_eq!(bookmark_message_index(ids.len(), 20, |i| ids[i]), None);
        assert_eq!(bookmark_message_index(ids.len(), 130, |i| ids[i]), None);
        assert_eq!(bookmark_message_index(0, 20, |_| unreachable!()), None);
    }
}

#[cfg(test)]
mod server_cache_tests {
    use super::{ServerSnapshot, ServerViewCache, MAX_CACHED_SERVERS};

    #[test]
    fn most_recent_snapshots_survive_eviction() {
        let mut cache = ServerViewCache::default();
        for index in 0..MAX_CACHED_SERVERS + 2 {
            cache.put(index.to_string(), ServerSnapshot::default());
        }
        assert_eq!(cache.entries.len(), MAX_CACHED_SERVERS);
        assert!(!cache.entries.contains_key("0"));
        assert!(!cache.entries.contains_key("1"));
        assert!(cache.take(&(MAX_CACHED_SERVERS + 1).to_string()).is_some());
    }

    #[test]
    fn invalidation_bumps_generation_and_removes_snapshot() {
        let mut cache = ServerViewCache::default();
        cache.put("server".to_owned(), ServerSnapshot::default());
        let old_generation = cache.generation;
        cache.invalidate("server");
        assert!(!cache.entries.contains_key("server"));
        assert_ne!(cache.generation, old_generation);
    }
}
