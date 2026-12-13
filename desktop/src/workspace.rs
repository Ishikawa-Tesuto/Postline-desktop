use crate::locale::tr;
mod desktop_activity;
mod account_popover;
mod account_settings;
mod artwork;
mod attachments;
mod channel_layout;
mod channel_list;
pub(crate) mod chat;
mod chat_tools;
mod chat_commands;
mod chat_picker;
mod direct_calls;
mod controls;
mod drafts;
mod embeds;
mod history;
mod history_drag;
mod home;
mod image_viewer;
mod media_player;
mod media_transition;
mod media_player_backend;
pub(crate) use media_player_backend::check_media;
mod media_player_format;
mod media_previews;
mod media_scheduler;
mod media_cache;
mod message_jump;
mod inbox;
mod localization;
mod layout_editor;
mod members;
mod menus;
pub(crate) mod modals;
mod motion;
mod notifications;
mod obs_overlay;
mod panels;
mod people;
mod plugins;
mod profiles;
mod read_state;
mod reactions;
mod proxy;
mod render;
mod rules_channel;
mod search;
mod security;
pub(crate) mod startup_cache;
mod selection;
mod server_settings;
mod smooth_scroll;
mod theme_workshop;
mod title_navigation;
mod updates;
mod voice;
mod voice_chat;

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    px, AppContext, ClipboardItem, Context, Entity, ListOffset,
    RenderImage, Window,
};
use gpui_component::input::InputState;
use postline_core::{
    Api, Category, Channel, Delta, GatewayEvent, Member,
    PresenceEvent, Server, ServerAccess, Session, InvitePreview, InviteRules, ServerRules,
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
    fn draft_index(self) -> usize {
        match self {
            Self::Create => 0,
            Self::Join => 1,
        }
    }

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

/// One-shot scheduling for noncritical startup work. `None` means released
/// or cancelled; `Some(true)` also defers the nonvisible Home refresh.
#[derive(Default)]
struct StartupPrefetch(Option<bool>);

impl StartupPrefetch {
    fn begin(&mut self, server_visible: bool) {
        self.0 = Some(server_visible);
    }

    fn home_deferred(&self) -> bool {
        self.0 == Some(true)
    }

    fn home_started(&mut self) {
        if let Some(deferred) = &mut self.0 {
            *deferred = false;
        }
    }

    fn release(&mut self) -> Option<bool> {
        self.0.take()
    }
}

pub struct Workspace {
    base_surface: Entity<render::WorkspaceSurface>,
    dock_surface: Entity<render::WorkspaceSurface>,
    members_reveal: motion::LayoutReveal,
    dock_reveal: motion::LayoutReveal,
    history_surface: Entity<render::WorkspaceSurface>,
    inbox_surface: Entity<render::WorkspaceSurface>,
    inbox_content_surface: Entity<render::WorkspaceSurface>,
    modal_surface: Entity<render::WorkspaceSurface>,
    modal_content_surface: Entity<render::WorkspaceSurface>,
    menu_surface: Entity<render::WorkspaceSurface>,
    profile_menu_surface: Entity<render::WorkspaceSurface>,
    mini_profile_surface: Entity<render::WorkspaceSurface>,
    mini_profile: Option<profiles::MiniProfile>,
    last_mini_outside_close: Option<(profiles::ProfileTarget, Instant)>,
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
    recent_sends: VecDeque<(String, Instant)>,
    notifications: notifications::Notifications,
    hide_muted_channels: std::collections::HashSet<(String, String)>,
    inbox: inbox::Inbox,
    chat_picker: Option<chat_picker::Picker>,
    emoji_preferences: Option<chat_picker::EmojiPreferences>,
    reactions: reactions::Reactions,
    direct_calls: direct_calls::State,
    theme_workshop: theme_workshop::Workshop,
    update_check: updates::UpdateCheck,
    draft_revision: u64,
    draft_writer: Arc<drafts::DraftWriter>,
    embed_drafts: HashMap<String, Vec<postline_core::Embed>>,
    embed_editor: Option<embeds::EmbedEditor>,
    home: home::Home,
    // Bounded Home projections of *inactive* accounts. Never persisted to disk.
    cached_account_homes: VecDeque<(String, home::HomeSnapshot)>,
    search: search::SearchState,
    pending_message_jump: Option<message_jump::PendingMessageJump>,
    chat_focus: gpui::FocusHandle,
    message_edits: HashMap<String, chat::EditingMessage>,
    message_preview: Option<(media_player::Surface, String)>,
    context_menu: Option<menus::ContextMenu>,
    popup_outside_press: Option<menus::OutsidePress>,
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
    server_action_from_chooser: bool,
    server_action_drafts: [String; 2],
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
    startup_prefetch: StartupPrefetch,
    invite_cards: chat::InviteCards,
    marking_servers: std::collections::HashSet<String>,
    invite_pending: bool,
    invite_result: Option<Result<String, String>>,
    session: Option<Session>,
    security: security::SecurityState,
    account_settings: account_settings::AccountSettings,
    proxy: proxy::ProxyState,
    restore_pending: bool,
    restore_server_hint: bool,
    startup_layout: Option<channel_layout::StartupLayoutRequest>,
    startup_history: Option<startup_cache::Chat>,
    startup_preview: Option<std::sync::Arc<startup_cache::Snapshot>>,
    startup_user: Option<postline_core::User>,
    startup_checkpoint_pending: bool,
    startup_writer: Arc<startup_cache::Writer>,
    startup_channel_hint: Option<String>,
    pending_server_channel: Option<String>,
    exact_server_channel: Option<String>,
    restore_retry: bool,
    account_avatar: Option<Arc<RenderImage>>,
    account_mini_details: Option<postline_core::Profile>,
    account_mini_banner: Option<Arc<RenderImage>>,
    account_mini_loading: bool,
    image_cache: Arc<std::sync::Mutex<people::ImageCache>>,
    media_scheduler: media_scheduler::Scheduler,
    media_anchors: media_transition::Registry,
    profile_cards: HashMap<String, Entity<modals::ProfileCard>>,
    server_profiles: HashMap<(String, String), profiles::CachedServerProfile>,
    server_profile_epoch: u64,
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
    obs_overlay: obs_overlay::ObsOverlay,
    desktop_activity: desktop_activity::DesktopActivity,
    plugins: plugins::Plugins,
    voice_chat: voice_chat::VoiceChat,
    history: history::ChatHistory,
    // The keystroke observer must follow the actual native window.
    window_keystrokes: Option<gpui::Subscription>,
    read_window_activation: gpui::Subscription,
    // Independent scroll positions/momentum for each visible vertical surface.
    dm_wheel: smooth_scroll::VerticalWheel,
    friends_wheel: smooth_scroll::VerticalWheel,
    rail_wheel: smooth_scroll::VerticalWheel,
    channels_wheel: smooth_scroll::VerticalWheel,
    channel_list_focus: channel_list::ChannelListFocus,
    new_messages_away: usize,
    read_state: read_state::ReadState,
    positions: HashMap<String, HistoryScrollBookmark>,
    pending_dm_restore: Option<String>,
    title_history: title_navigation::TitleHistory,
    conversation_tabs: Vec<crate::navigation::ConversationTab>,
    primary_tab: Option<crate::navigation::ConversationTab>,
    active_chat_tab: usize,
    saved_channels: Vec<crate::navigation::ConversationTab>,
    saved_messages: Vec<crate::navigation::SavedMessage>,
    server_revision: u64,
    server_list_revision: u64,
    channel_revision: u64,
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
    live: bool,
    connection: postline_core::locale::Text,
    attachments: attachments::State,
    notice: Option<String>,
}

impl Workspace {
    pub fn new(api: Api, proxy_settings: postline_core::ProxySettings, runtime: Handle, background: BackgroundGateway, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let selected_account = crate::accounts::selected(&api).ok().flatten();
        let startup_navigation = selected_account.as_ref()
            .and_then(|account| crate::navigation::load(&api, &account.user_id).ok().flatten());
        let restore_server_hint = startup_navigation.as_ref().is_some_and(|nav| nav.server_id.is_some());
        let startup_preview = selected_account.as_ref()
            .and_then(|account| startup_cache::preview(&api, &account.user_id))
            .map(std::sync::Arc::new);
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
            let _ = weak.update(cx, |view, cx| {
                view.resume_or_restore(window, cx);
                view.restore_obs_overlay(cx);
                view.start_desktop_activity(cx);
            });
        });
        let draft = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("common.write_a_message"))
                .multi_line(true)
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
        let history = history::ChatHistory::new(px(480.0));
        history.watch_manual_scroll(history::HistoryView::Main, cx);
        let read_window_activation =
            cx.observe_window_activation(window, |_, _, cx| cx.notify());
        let mut view = Self {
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
            dock_surface: cx.new(|cx| {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                cx.observe_global::<gpui_component::Theme>(|_, cx| cx.notify()).detach();
                cx.observe_global::<crate::appearance::AppearancePreferences>(|_, cx| cx.notify()).detach();
                cx.observe_global::<crate::appearance::ThemeOverrides>(|_, cx| cx.notify()).detach();
                render::WorkspaceSurface::Dock(workspace.downgrade())
            }),
            members_reveal: motion::LayoutReveal::default(),
            dock_reveal: motion::LayoutReveal::default(),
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
            recent_sends: VecDeque::new(),
            notifications: notifications::Notifications::default(),
            inbox: inbox::Inbox::default(),
            chat_picker: None,
            emoji_preferences: Some(chat_picker::EmojiPreferences::load()),
            reactions: Default::default(),
            direct_calls: direct_calls::State::default(),
            theme_workshop: theme_workshop::Workshop::default(),
            draft_revision: 0,
            draft_writer: Arc::new(drafts::DraftWriter::default()),
            embed_drafts: HashMap::new(),
            embed_editor: None,
            home: home::Home::new(window, cx),
            cached_account_homes: VecDeque::new(),
            search,
            pending_message_jump: None,
            chat_focus: cx.focus_handle(),
            message_edits: HashMap::new(),
            message_preview: None,
            context_menu: None,
            popup_outside_press: None,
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
            server_action_from_chooser: false,
            server_action_drafts: Default::default(),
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
            startup_prefetch: StartupPrefetch::default(),
            invite_cards: Default::default(),
            marking_servers: Default::default(),
            invite_pending: false,
            invite_result: None,
            session: None,
            security: security::SecurityState::default(),
            account_settings: account_settings::AccountSettings::new(window, cx),
            proxy: proxy::ProxyState::new(proxy_settings, window, cx),
            // The deferred keyring probe has not run yet. Never paint the
            // sign-in form while the initial restore decision is unresolved.
            restore_pending: true,
            restore_server_hint,
            startup_layout: None,
            startup_history: None,
            startup_preview: startup_preview.clone(),
            startup_user: None,
            startup_checkpoint_pending: false,
            startup_writer: Default::default(),
            startup_channel_hint: startup_navigation.as_ref().and_then(|nav| nav.channel_id.clone()),
            pending_server_channel: None,
            exact_server_channel: None,
            restore_retry: false,
            account_avatar: None,
            account_mini_details: None,
            account_mini_banner: None,
            account_mini_loading: false,
            image_cache: people::new_cache(),
            media_anchors: Default::default(),
            media_scheduler: Default::default(),
            profile_cards: HashMap::new(),
            server_profiles: HashMap::new(),
            server_profile_epoch: 0,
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
            voice: voice::Voice::new(),
            obs_overlay: Default::default(),
            desktop_activity: desktop_activity::DesktopActivity::new(window, cx),
            plugins: plugins::Plugins::load(),
            hide_muted_channels: Default::default(),
            update_check: updates::UpdateCheck::default(),
            voice_chat: voice_chat::VoiceChat::new(window, cx),
            history,
            window_keystrokes: Some(window_keystrokes),
            read_window_activation,
            dm_wheel: smooth_scroll::VerticalWheel::default(),
            friends_wheel: smooth_scroll::VerticalWheel::default(),
            rail_wheel: smooth_scroll::VerticalWheel::default(),
            channels_wheel: smooth_scroll::VerticalWheel::default(),
            channel_list_focus: channel_list::ChannelListFocus::new(window, cx),
            new_messages_away: 0,
            read_state: Default::default(),
            positions: HashMap::new(),
            pending_dm_restore: None,
            title_history: Default::default(),
            conversation_tabs: Vec::new(),
            primary_tab: None,
            active_chat_tab: 0,
            saved_channels: Vec::new(),
            saved_messages: Vec::new(),
            server_revision: 0,
            server_list_revision: 0,
            channel_revision: 0,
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
            live: false,
            connection: Default::default(),
            attachments: Default::default(),
            notice: None,
        };
        if let (Some(snapshot), Some(navigation)) = (startup_preview.as_deref(), startup_navigation) {
            view.mount_startup_view(snapshot, &navigation, selected_account.as_ref());
        }
        view
    }

    fn mount_startup_view(
        &mut self,
        snapshot: &startup_cache::Snapshot,
        navigation: &crate::navigation::Navigation,
        account: Option<&crate::accounts::AccountRecord>,
    ) {
        let user = snapshot.user.clone().or_else(|| account.map(|account| postline_core::User {
            id: account.user_id.clone(),
            username: account.username.clone(),
            global_name: Some(account.display_name.clone()),
            avatar_url: account.avatar_url.clone(),
        }));
        let Some(user) = user else { return };
        let channel = if let Some(server_id) = &navigation.server_id {
            let Some(server) = snapshot.servers.iter().find(|server| &server.id == server_id) else { return };
            self.server = Some(server.clone());
            self.pending_server_channel = navigation.channel_id.clone();
            let layout = snapshot.layout.as_ref().filter(|layout| &layout.server_id == server_id);
            if let Some(layout) = layout {
                self.channels.clone_from(&layout.channels);
                self.categories.clone_from(&layout.categories);
                if let Some(members) = layout.members.clone() {
                    self.install_member_snapshot(members);
                }
            }
            navigation.channel_id.as_ref().and_then(|id| {
                self.channels.iter().find(|channel| &channel.id == id && channel.is_text()).cloned()
            })
        } else if let Some(home) = snapshot.home.as_ref() {
            if navigation.channel_id.is_none() {
                None
            } else {
                let Some(dm) = home.dms.iter().find(|dm| Some(dm.id.as_str()) == navigation.channel_id.as_deref()) else { return };
                self.sync_conversation_people(dm);
                Some(dm.channel())
            }
        } else {
            return;
        };
        self.startup_user = Some(user);
        self.servers.clone_from(&snapshot.servers);
        if let Some(home) = snapshot.home.clone() {
            self.home.restore_snapshot(home);
            self.home.dms_from_disk = true;
        }
        self.channel = channel;
        self.install_startup_art(&snapshot.art);
        if let Some(chat) = snapshot.chat_for(self.channel.as_ref().map(|channel| channel.id.as_str())) {
            self.history.reset(chat.history.clone());
            let bookmark = navigation.bookmarks.get(&chat.channel_id).copied()
                .map(Self::history_bookmark).unwrap_or(HistoryScrollBookmark::Bottom);
            self.restore_history_scroll(bookmark);
        }
        gpui::postline_perf::mark("startup.cached_workspace_mounted");
    }

    fn install_startup_art(&mut self, art: &[startup_cache::Art]) {
        use startup_cache::ArtKind;
        use crate::server_icons::{decode_attachment, decode_spoiler};
        let Ok(mut cache) = self.image_cache.lock() else { return };
        for art in art.iter().take(32) {
            let Some(image) = art.render() else { continue };
            match art.kind {
                ArtKind::Banner => {
                    if self.server.as_ref().and_then(|server| server.banner_url.as_deref()) == Some(&art.source) {
                        self.server_banner = Some(image);
                    }
                }
                ArtKind::Icon => {
                    for server in self.servers.iter().filter(|server| server.icon.as_deref() == Some(&art.source)) {
                        self.server_icons.insert(server.id.clone(), image.clone());
                    }
                }
                ArtKind::Portrait => {
                    if self.startup_user.as_ref().and_then(|user| user.avatar_url.as_deref()) == Some(&art.source) {
                        self.account_avatar = Some(image.clone());
                    }
                    cache.seed(&art.source, decode_icon, image, None);
                }
                ArtKind::Attachment => cache.seed(&art.source, decode_attachment, image, art.original_size),
                ArtKind::Spoiler => cache.seed(&art.source, decode_spoiler, image, art.original_size),
            }
        }
    }

    fn capture_startup_art(&self, user: &postline_core::User) -> Vec<startup_cache::ArtSource> {
        use startup_cache::{ArtKind, ArtSource};
        use crate::server_icons::{decode_attachment, decode_spoiler};
        let mut art = Vec::new();
        let mut insert = |kind, source: &str, image: &Arc<RenderImage>, original_size| {
            if art.len() < 32 && !art.iter().any(|entry: &ArtSource| entry.kind == kind && entry.source == source) {
                art.push(ArtSource { kind, source: source.to_owned(), image: image.clone(), original_size });
            }
        };
        if let Some((source, image)) = self.server.as_ref().and_then(|server| server.banner_url.as_deref())
            .zip(self.server_banner.as_ref()) {
            insert(ArtKind::Banner, source, image, None);
        }
        if let Some((source, image)) = user.avatar_url.as_deref().zip(self.account_avatar.as_ref()) {
            insert(ArtKind::Portrait, source, image, None);
        }
        for server in self.servers.iter().take(12) {
            if let Some((source, image)) = server.icon.as_deref().zip(self.server_icons.get(&server.id)) {
                insert(ArtKind::Icon, source, image, None);
            }
        }
        if let Ok(mut cache) = self.image_cache.lock() {
            for message in self.history.timeline.items().iter().rev().take(24) {
                if let Some(source) = self.author_avatar_source(&message.author_id, message.author_avatar_url.as_deref()) {
                    if let Some(image) = cache.get(source, decode_icon) {
                        insert(ArtKind::Portrait, source, &image, None);
                    }
                }
                for media in message.media.iter().filter(|media| media.is_image()) {
                    let source = media.source();
                    let (kind, decoder) = if media.spoiler {
                        (ArtKind::Spoiler, decode_spoiler as people::Decoder)
                    } else {
                        (ArtKind::Attachment, decode_attachment as people::Decoder)
                    };
                    if let Some(image) = cache.get(source, decoder) {
                        let size = media.width.zip(media.height);
                        insert(kind, source, &image, size);
                    }
                }
            }
            if let Some(Ok(members)) = self.server_members.as_ref() {
                for source in members.iter().take(18).filter_map(|member| member.avatar_url.as_deref()) {
                    if let Some(image) = cache.get(source, decode_icon) {
                        insert(ArtKind::Portrait, source, &image, None);
                    }
                }
            }
        }
        art
    }

    fn display_user(&self) -> Option<&postline_core::User> {
        self.session.as_ref().map(|session| &session.user).or(self.startup_user.as_ref())
    }

    fn discard_startup_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.startup_user.take().is_some() {
            self.clear_server(window, cx);
            self.server_cache = Default::default();
            self.servers.clear();
            self.server_icons.clear();
            self.account_avatar = None;
            self.home = home::Home::new(window, cx);
        }
    }

    /// The root window was closed while Postline stayed in the tray. Reattach
    /// its existing Workspace to the new window instead of logging in again or
    /// losing the selected chat, open settings, local drafts, or voice-room UI.
    /// Window-scoped GPUI tasks must be restarted: they refer to a destroyed
    /// native window and otherwise stop receiving server notifications.
    pub(crate) fn reattach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resume_viewer_request(cx);
        self.channel_list_focus.reattach(window, cx);
        self.read_window_activation =
            cx.observe_window_activation(window, |_, _, cx| cx.notify());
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
            self.history.list.reset(self.history.list_len());
            if let Some(bookmark) = bookmark {
                self.restore_history_scroll(bookmark);
            }
        }

        // Reset window-scoped requests before reattaching so the presence
        // snapshot can invalidate cached data and start a replacement request.
        self.home.reset_window_tasks();
        self.members_loading = false;
        self.channels_pending = false;
        self.layout_refreshing = false;
        self.layout_refresh_queued = false;
        if self.session.is_some() {
            self.start_global_presence(window, cx);
            // Authoritative HTTP snapshots close gaps while no UI receiver
            // existed. A saved Workspace is not assumed to be current.
            self.refresh_inbox_badges(cx);
            self.refresh_home(window, cx);
        }
        if let Some(channel_id) = self.channel.as_ref().map(|c| c.id.clone()) {
            self.start_channel_watcher(channel_id, None, window, cx);
        }
        self.resume_floating_voice_chat(window, cx);
        // Pending window-scoped operations no longer have completion callbacks.
        // Reset their busy indicators rather than leaving controls locked.
        self.server_action_pending = false;
        self.invite_pending = false;
        // Requests bound to the destroyed window cannot complete. Restart
        // their state synchronization on the replacement native window.
        self.security.loading = false;
        self.account_settings.loading = false;
        if self.session.is_some() {
            self.start_home_refresh(window, cx);
            // Presence attachment already queues Connected for an existing
            // worker. That handler reconciles layout and members for this window.
        } else if !self.account_add_mode {
            // A keyring restore is window-scoped. If X was pressed during a
            // switch, its completion task was cancelled with the old window.
            self.login_pending = false;
            self.restore_pending = false;
            self.restore_login(window, cx);
        }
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
                        PresenceEvent::DirectCall(call) => view.receive_direct_call(call, window, cx),
                        PresenceEvent::Connected => {
                            view.refresh_direct_call(window, cx);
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
        if matches!(scope, "removed" | "members" | "permissions") {
            self.server_profile_epoch = self.server_profile_epoch.wrapping_add(1);
            self.server_profiles.retain(|(server, _), _| server != server_id);
        }
        if scope == "removed" {
            self.apply_server_removal(server_id, window, cx);
            self.refresh_server_list(window, cx);
            return;
        }
        if scope == "servers" {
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
        self.server_list_revision = self.server_list_revision.wrapping_add(1);
        let revision = self.server_list_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.servers(&session).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account || view.server_list_revision != revision { return; }
                let Ok(Ok(servers)) = result else { return; };
                view.apply_server_list(servers, window, cx);
            });
        }).detach();
    }

    fn apply_server_list(&mut self, servers: Vec<Server>, window: &mut Window, cx: &mut Context<Self>) {
        // A missed Gateway event must not leave a removed server's
        // channel or voice transport active on this device.
        let removed: Vec<_> = self.servers.iter().filter(|old|
            !servers.iter().any(|server| server.id == old.id))
            .map(|server| server.id.clone()).collect();
        for id in removed { self.apply_server_removal(&id, window, cx); }
        let previous = std::mem::replace(&mut self.servers, servers);
        self.server_cache.retain_servers(&self.servers);
        for server in &self.servers {
            if !previous.iter().any(|old| old.id == server.id && old.icon == server.icon) {
                self.server_icons.remove(&server.id);
                self.load_server_icon(server, cx);
            }
        }
        let active = self.server.as_ref().map(|server| server.id.clone());
        if let Some(active) = active {
            if !self.servers.iter().any(|server| server.id == active) {
                self.clear_server(window, cx);
                self.server_cache.invalidate(&active);
            }
        }
        cx.notify();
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
        let media_cache = self.attachments.downloads.clone();
        self.runtime.spawn(async move {
            let decoded = cell
                .get_or_init(|| async {
                    let decoded = async {
                        let _slot = slots.acquire().await.ok()?;
                        let bytes = if std::ptr::fn_addr_eq(
                            decode,
                            decode_icon as fn(Vec<u8>) -> Option<Arc<RenderImage>>,
                        ) {
                            api.server_icon(session.as_ref(), &source).await.map(Arc::new)
                        } else {
                            let attachment_decoder = std::ptr::fn_addr_eq(
                                decode, crate::server_icons::decode_attachment as fn(Vec<u8>) -> Option<Arc<RenderImage>>
                            ) || std::ptr::fn_addr_eq(
                                decode, crate::server_icons::decode_spoiler as fn(Vec<u8>) -> Option<Arc<RenderImage>>
                            );
                            if attachment_decoder {
                                media_cache.download(&api, session.as_ref(), &source).await
                            } else {
                                api.media_image(session.as_ref(), &source).await.map(Arc::new)
                            }
                        }
                        .ok()?;
                        tokio::task::spawn_blocking(move || people::decode_cached(bytes, decode))
                            .await.ok()
                    }
                    .await;
                    decoded.unwrap_or_else(|| people::DecodedImage::new(None, None))
                })
                .await;
            decoded.image.clone()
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
                        view.schedule_startup_checkpoint(cx);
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
                        view.schedule_startup_checkpoint(cx);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn reset_server_action_form(&mut self, action: Option<ServerAction>) {
        self.server_action = action;
        self.server_action_from_chooser = false;
        self.server_action_error = None;
        self.server_action_preview = None;
        self.server_action_preview_icon = None;
        self.server_action_rules = None;
        self.server_action_rules_loading = false;
        self.server_action_rules_accepted = false;
    }

    fn open_server_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_action_pending || self.session.is_none() {
            return;
        }
        if self.modal.as_ref().is_some_and(|modal| matches!(modal.content, modals::ModalContent::ServerAction)) {
            self.close_modal(window, cx);
            return;
        }
        self.server_action_drafts = Default::default();
        self.show_server_chooser(window, cx);
    }

    fn show_server_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_server_action_form(None);
        // A new modal sequence also invalidates any late invite/rules results.
        self.open_modal(modals::ModalContent::ServerAction, window, cx);
    }

    fn choose_server_action(
        &mut self,
        action: ServerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.server_action_pending || self.server_action.is_some()
            || !matches!(self.modal.as_ref().map(|modal| &modal.content),
                Some(modals::ModalContent::ServerAction))
        {
            return;
        }
        let draft = self.server_action_drafts[action.draft_index()].clone();
        self.open_server_action(action, window, cx);
        self.server_action_from_chooser = true;
        if !draft.is_empty() {
            self.server_entry.update(cx, |input, cx| input.set_value(draft, window, cx));
        }
        cx.notify();
    }

    fn back_to_server_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_action_pending || !self.server_action_from_chooser {
            return;
        }
        if let Some(action) = self.server_action {
            self.server_action_drafts[action.draft_index()] = self.server_entry.read(cx).value().to_string();
        }
        self.show_server_chooser(window, cx);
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
        self.reset_server_action_form(Some(action));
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

    /// Release low-priority startup work exactly once, either after the first
    /// accepted main-chat snapshot or the bounded fallback timer. Account
    /// switches reset the flags; the timer also checks the account revision.
    fn finish_startup_prefetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        let Some(refresh_home) = self.startup_prefetch.release() else { return; };
        gpui::postline_perf::mark("startup.prefetch_released");
        let active_server = self.server.as_ref().map(|server| server.id.clone());
        self.prewarm_server_layouts(active_server.as_deref(), cx);
        if refresh_home {
            self.refresh_home(window, cx);
        }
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
        self.channel_list_focus.reset(window);
        self.invite_pending = false;
        self.invite_result = None;
        self.server = None;
        self.pending_server_channel = None;
        self.exact_server_channel = None;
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
        let messages = self.history.timeline.items();
        if messages.is_empty() {
            return;
        }
        let offset = self.history.bookmark_offset();
        let bookmark = if (self.history.at_bottom && !self.history.browsing_history())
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
        let messages = self.history.timeline.items();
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
            self.history.at_bottom = false;
            self.history.scroll_to_message(offset.item_ix, offset.offset_in_item);
        } else {
            // The original message may have left the bounded background cache.
            // The safest fallback is the latest page, not an unrelated top row.
            self.history.at_bottom = true;
            self.history.scroll_to_bottom();
        }
    }

    /// Persist navigation and the bounded startup cache for saved sessions.
    /// This runs on account switches and native window close, not in `render` or
    /// on each scroll event. A failed disk write leaves the older snapshot intact.
    pub(crate) fn persist_navigation(&mut self) {
        let Some(user_id) = self.session.as_ref().map(|session| session.user.id.clone()) else {
            return;
        };
        self.remember_active_scroll();
        let state = self.navigation_snapshot();
        if let Some(checkpoint) = self.startup_checkpoint(state.channel_id.as_deref()) {
            let revision = self.startup_writer.next();
            if let Err(error) = startup_cache::save(&self.startup_writer, revision, checkpoint) {
                eprintln!("Postline startup cache: {error:#}");
            }
        }
        if let Err(error) = crate::navigation::save(&self.api, &user_id, state) {
            eprintln!("Postline: cannot persist account navigation: {error:#}");
        }
    }

    fn startup_checkpoint(&self, selected: Option<&str>) -> Option<startup_cache::Checkpoint> {
        let session = self.session.as_ref().filter(|_| self.security.saved)?;
        let chat = self.channel.as_ref()
            .filter(|_| !self.history.timeline.items().is_empty() && !self.history.browsing_history())
            .map(|channel| startup_cache::Chat::latest(
                channel.id.clone(), channel.name.clone(), self.history.timeline.items(), self.history.has_older(),
            ));
        Some(startup_cache::Checkpoint {
            api: self.api.clone(),
            session: session.clone(),
            home: self.home.snapshot(),
            chat,
            servers: self.servers.clone(),
            active_channel: selected.map(str::to_owned),
            layout: self.server.as_ref().map(|server| startup_cache::Layout {
                server_id: server.id.clone(),
                channels: self.channels.iter().enumerate()
                    .filter(|(index, channel)| *index < 256 || Some(channel.id.as_str()) == selected)
                    .map(|(_, channel)| channel.clone()).collect(),
                categories: self.categories.iter().take(128).cloned().collect(),
                members: self.server_members.as_ref().and_then(|members| members.as_ref().ok())
                    .map(|members| members.iter().take(256).cloned().collect()),
            }),
            art: self.capture_startup_art(&session.user),
        })
    }

    fn schedule_startup_checkpoint(&mut self, cx: &mut Context<Self>) {
        if self.startup_checkpoint_pending || self.session.is_none() || !self.security.saved {
            return;
        }
        self.startup_checkpoint_pending = true;
        let account = self.account_revision;
        let timer = cx.background_executor().timer(Duration::from_millis(850));
        cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |view, _| {
                if view.account_revision != account { return; }
                view.startup_checkpoint_pending = false;
                if view.server.is_some() && view.channels.is_empty() && view.layout_refreshing {
                    return;
                }
                let state = view.navigation_snapshot();
                let Some(checkpoint) = view.startup_checkpoint(state.channel_id.as_deref()) else { return };
                let writer = view.startup_writer.clone();
                let revision = writer.next();
                view.runtime.spawn_blocking(move || {
                    if let Err(error) = startup_cache::save(&writer, revision, checkpoint) {
                        eprintln!("Postline startup cache: {error:#}");
                    }
                });
            });
        }).detach();
    }

    fn navigation_snapshot(&self) -> crate::navigation::Navigation {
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
        let channel_id = self.channel.as_ref().map(|channel| channel.id.clone())
            .or_else(|| if self.server.is_some() {
                self.pending_server_channel.clone().or_else(|| self.exact_server_channel.clone())
            } else {
                self.pending_dm_restore.clone()
            });
        let (primary_tab, conversation_tabs) = self.chat_tools_snapshot();
        crate::navigation::Navigation {
            server_id: self.server.as_ref().map(|server| server.id.clone()),
            friends: channel_id.is_none(),
            exact_channel: self.exact_server_channel.is_some(),
            channel_id,
            settings_tab,
            bookmarks,
            conversation_tabs,
            primary_tab,
            active_tab: self.active_chat_tab,
            saved_channels: self.saved_channels.clone(),
            saved_messages: self.saved_messages.clone(),
        }
    }

    fn persist_selected_channel(&mut self) {
        let Some(session) = self.session.as_ref().filter(|_| self.security.saved) else { return };
        let state = self.navigation_snapshot();
        if let Err(error) = crate::navigation::save(&self.api, &session.user.id, state) {
            eprintln!("Postline: cannot persist selected channel: {error:#}");
        }
    }

    fn history_bookmark(bookmark: crate::navigation::Bookmark) -> HistoryScrollBookmark {
        match bookmark {
            crate::navigation::Bookmark::Bottom => HistoryScrollBookmark::Bottom,
            crate::navigation::Bookmark::Message { id, offset_px } =>
                HistoryScrollBookmark::Message { id, offset_in_item: px(offset_px) },
        }
    }

    fn restore_navigation(&mut self, state: crate::navigation::Navigation,
        window: &mut Window, cx: &mut Context<Self>) {
        self.conversation_tabs = state.conversation_tabs;
        self.primary_tab = state.primary_tab;
        self.active_chat_tab = if cx.global::<crate::appearance::AppearancePreferences>().options.chat_tabs {
            state.active_tab
        } else { 0 };
        self.saved_channels = state.saved_channels;
        self.saved_messages = state.saved_messages;
        self.positions = state.bookmarks.into_iter()
            .map(|(channel, bookmark)| (channel, Self::history_bookmark(bookmark))).collect();
        if let Some(server) = state.server_id.as_ref().and_then(|id| {
            self.servers.iter().find(|server| &server.id == id).cloned()
        }) {
            let exact = state.exact_channel.then(|| state.channel_id.clone()).flatten();
            self.select_server_preferring(server, state.channel_id, window, cx);
            self.exact_server_channel = exact;
        } else if state.server_id.is_none() && self.channel.is_none() {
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
        self.dismiss_mini_profile_now(window, cx);
        self.chat_picker = None;
        self.media_scheduler.clear(media_player::Surface::History);
        self.pending_message_jump = None;
        self.capture_composer_draft(cx);
        self.remember_active_scroll();
        self.history.at_bottom = true;
        self.new_messages_away = 0;
        if let Some(channel) = self.channel.as_ref() {
            self.background.detach_channel(&channel.id, crate::background::ChannelView::Main);
        }
        self.channel_revision += 1;
        self.channel = None;
        self.live = false;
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
        self.history.clear();
        self.connection.clear();
        if self.image_viewer.is_some() {
            self.close_image_viewer_now(window, cx);
        }
        self.close_media_player_now(cx);
        self.notice = None;
        self.draft
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn select_server(&mut self, server: Server, window: &mut Window, cx: &mut Context<Self>) {
        if self.server.as_ref().is_some_and(|active| active.id == server.id) { return; }
        self.record_title_navigation(title_navigation::Destination::Server { id: server.id.clone(), channel: None });
        self.pending_message_jump = None;
        self.select_server_preferring(server, None, window, cx);
    }

    fn select_server_preferring(&mut self, server: Server, preferred: Option<String>,
        window: &mut Window, cx: &mut Context<Self>) {
        self.select_server_view(server, preferred, true, window, cx);
    }

    fn select_server_view(
        &mut self,
        server: Server,
        preferred: Option<String>,
        restore_cached_channel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() { return; }
        // Clicking the selected rail icon must not destroy an active chat.
        if self.server.as_ref().is_some_and(|active| active.id == server.id) { return; }
        let _perf = gpui::postline_perf::span("navigation.server_setup");
        let started = Instant::now();
        self.pending_dm_restore = None;
        self.clear_server(window, cx);
        let cached = self.server_cache.take(&server.id);
        self.server = Some(server);
        self.pending_server_channel = preferred.clone();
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
            if restore_cached_channel {
                if let Some(channel) = preferred.as_deref().or(cached.last_channel.as_deref())
                    .and_then(|id| self.channels.iter().find(|channel| channel.id == id && !channel.is_voice() && !channel.is_rules()).cloned()) {
                    self.select_channel(channel, window, cx);
                }
            }
        }
        // Start the channel tree first: it is needed to attach the main chat.
        // Auxiliary requests can overlap; they do not gate the selection.
        self.reload_layout(preferred, window, cx);
        if self.server_banner.is_none() { self.load_server_banner(cx); }
        self.refresh_server_info(cx);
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
        self.pending_message_jump = None;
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
        if self.exact_server_channel.as_ref().is_some_and(|id| id != &channel.id) && !channel.is_rules() {
            self.exact_server_channel = None;
        }
        self.select_channel_with_watcher(channel, None, window, cx);
        if self.channel.is_some() {
            self.persist_selected_channel();
        }
    }

    fn select_channel_with_watcher(
        &mut self,
        channel: Channel,
        startup: Option<crate::background::StartupChannel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if channel.is_rules() {
            self.open_rules_channel(window, cx);
            return;
        }
        if self.session.is_none() {
            return;
        }
        let _perf = gpui::postline_perf::span("navigation.channel_setup");
        self.clear_channel(window, cx);
        let id = channel.id.clone();
        self.channel = Some(channel);
        self.pending_server_channel = None;
        self.restore_composer_draft(window, cx);
        self.connection = postline_core::locale::Text::key("app.connecting");
        self.start_channel_watcher(id, startup, window, cx);
        cx.notify();
    }

    fn start_channel_watcher(
        &mut self,
        id: String,
        startup: Option<crate::background::StartupChannel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else { return; };
        let revision = self.channel_revision;
        // Window attachment only: network worker and timeline cache survive X.
        let watched_id = id.clone();
        let server_id = self.server.as_ref().map(|server| server.id.clone());
        let mut first_snapshot = gpui::postline_perf::timer();
        let (cached, mut receiver) = self.background.attach_channel(
            self.api.clone(), session, id, server_id, crate::background::ChannelView::Main, startup,
        );
        let startup_history = self.startup_history.take().filter(|chat| {
            chat.channel_id == watched_id && (self.server.is_some() || !self.home.dms_from_disk)
        });
        if let Some(history) = cached {
            // Apply the account-scoped, live snapshot before the first paint.
            // Deltas arriving after attachment are queued for the watcher.
            self.receive(GatewayEvent::Snapshot(history), cx);
            gpui::postline_perf::record_since("navigation.cached_snapshot", first_snapshot.take());
            gpui::postline_perf::first_history();
            self.finish_startup_prefetch(window, cx);
        } else if let Some(chat) = startup_history {
            self.history.reset(chat.history);
            if let Some(bookmark) = self.positions.get(&watched_id).copied() {
                self.restore_history_scroll(bookmark);
            }
            gpui::postline_perf::mark("startup.disk_history");
        }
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
                        let resolving_jump = view.take_resolving_message_jump();
                        view.background.forget_channel(&watched_id);
                        if view.server.is_some() {
                            let unavailable = view.channel.take();
                            view.clear_channel(window, cx);
                            // The subscription can fail before the server layout responds.
                            // Keep the destination until that layout confirms removal.
                            view.channel = unavailable;
                            view.reload_layout(None, window, cx);
                        } else {
                            view.show_home(window, cx);
                        }
                        view.pending_message_jump = resolving_jump;
                        view.notice = Some(tr("channels.channel_is_no_longer_available").into());
                        cx.notify();
                        return false;
                    }
                    let snapshot = matches!(&event, GatewayEvent::Snapshot(_));
                    view.receive(event, cx);
                    if snapshot {
                        gpui::postline_perf::record_since("navigation.first_snapshot", first_snapshot.take());
                        gpui::postline_perf::first_history();
                        view.finish_startup_prefetch(window, cx);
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
        cx.notify();
    }

    fn receive(&mut self, event: GatewayEvent, cx: &mut Context<Self>) {
        match event {
            GatewayEvent::Snapshot(history) => {
                let _perf = gpui::postline_perf::span("history.snapshot_apply");
                if let Some(channel) = &self.channel {
                    self.reactions.invalidate_channel(&channel.id);
                }
                self.remember_interrupted_main_jump();
                self.reconcile_outbox_history(&history.items, cx);
                self.history.reset(history);
                self.schedule_startup_checkpoint(cx);
                // Loading unread history may request an earlier page immediately.
                // The channel must be considered live before that request starts.
                self.connection = postline_core::locale::Text::key("common.online");
                self.live = true;
                self.history.at_bottom = true;
                self.new_messages_away = 0;
                if let Some(target_id) = self.take_main_history_message_jump() {
                    self.jump_in_history(history::HistoryView::Main, target_id, cx);
                    return;
                }
                if let Some(channel) = self.channel.as_ref() {
                    let channel_id = channel.id.clone();
                    if let Some(bookmark @ HistoryScrollBookmark::Message { .. }) = self.positions.remove(&channel_id) {
                        self.restore_history_scroll(bookmark);
                    } else {
                        self.jump_to_unread_on_open(history::HistoryView::Main, cx);
                    }
                }
            }
            GatewayEvent::Delta(delta) => {
                if let Delta::Delete(message) = &delta {
                    self.reactions.remove(message.id);
                    self.close_media_for_message(message.id, cx);
                    self.mark_edit_deleted(&message.channel_id, message.id);
                }
                self.invalidate_inbox(cx);
                if let Delta::Create(message) = &delta {
                    self.reconcile_outbox_message(message, cx);
                    if self.server.is_none() {
                        self.home.note_dm_message(message, false);
                    }
                }
                if let Delta::Create(message) = &delta {
                    let own = self.session.as_ref().is_some_and(|session| message.author_id == session.user.id);
                    if !own && !message.is_system_membership() && !self.history.at_bottom {
                        self.new_messages_away = self.new_messages_away.saturating_add(1);
                    }
                }
                self.history.apply_delta(delta);
            }
            GatewayEvent::ReactionChanged(change) => self.receive_reaction_change(change, cx),
            GatewayEvent::Retrying(reason) => {
                self.remember_interrupted_main_jump();
                self.history.cancel_request();
                self.connection =
                    postline_core::locale::Text::with("app.reconnecting", vec![("reason", reason)]);
                self.live = false;
            }
            GatewayEvent::Stopped(reason) => {
                self.history.cancel_request();
                self.take_main_history_message_jump();
                self.connection = reason.into();
                self.live = false;
            }
            GatewayEvent::ChannelUnavailable | GatewayEvent::SessionEnded => {
                unreachable!("handled with the window in select_channel")
            }
        }
    }

    fn refresh_message_row(&self, index: usize) {
        self.history.refresh_row(index);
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
        self.attachments.upload_indicators.retain(|(key, _), _| key != nonce);
        self.clear_attachment_preview("");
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
        // The acknowledged message may arrive via Gateway before the HTTP result.
        // Transfer the poster geometry from the local source before removing its row.
        let local = self.outbox.get(&message.channel_id)
            .and_then(|items| items.iter().find(|item| item.nonce == nonce))
            .map(|item| item.media.clone()).unwrap_or_default();
        if local.len() == message.media.len() {
            for (before, after) in local.iter().zip(&message.media) {
                if drafts::is_local_media(before.source()) && before.name() == after.name() {
                    if let (Some(poster), Some(aspect)) = (self.attachments.video_previews.poster(before.source()), self.attachments.video_previews.aspect(before.source())) {
                        self.store_video_preview(after.source().to_owned(), Some(media_player_backend::VideoPreview { poster, aspect }), cx);
                    }
                }
            }
        }
        if let Some(items) = self.outbox.get_mut(&message.channel_id) {
            let previous = items.len();
            items.retain(|item| item.nonce != nonce);
            if items.len() != previous {
                if items.is_empty() {
                    self.outbox.remove(&message.channel_id);
                }
                self.attachments.upload_indicators.retain(|(key, _), _| key != nonce);
                self.clear_attachment_preview("");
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
                let still_pending = self.outbox.get(&channel_id)
                    .is_some_and(|items| items.iter().any(|entry| entry.nonce == nonce));
                self.reconcile_outbox_message(&message, cx);
                // A late HTTP reply must not resurrect a message that Gateway
                // already acknowledged and subsequently deleted or edited.
                if still_pending {
                    if self.voice_chat.channel_id.as_deref() == Some(channel_id.as_str())
                        && !self.voice_chat.history.browsing_history()
                    {
                        self.voice_chat.history.apply_delta(Delta::Create(message.clone()));
                    }
                    if self.channel.as_ref().is_some_and(|ch| ch.id == channel_id)
                        && !self.history.browsing_history()
                    {
                        self.receive(GatewayEvent::Delta(Delta::Create(message)), cx);
                    }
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
        self.attachments.upload_indicators.retain(|(key, _), _| key != &nonce);
        people::trim_images(&self.image_cache, cx);
        self.background.acknowledge_outgoing(&nonce);
    }

    fn start_outgoing_request(
        &mut self,
        session: Session,
        channel_id: String,
        outgoing: drafts::Outgoing,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        self.recent_sends.retain(|(nonce, started)| {
            nonce != &outgoing.nonce && now.duration_since(*started) < Duration::from_secs(1)
        });
        if self.recent_sends.len() == 32 {
            self.recent_sends.pop_front();
        }
        self.recent_sends.push_back((outgoing.nonce.clone(), now));
        // Each rotating indicator is an independent GPUI entity, not a
        // repeating animation on the whole Workspace.
        for index in 0..outgoing.media.len() {
            self.attachments.upload_indicators.entry((outgoing.nonce.clone(), index))
                .or_insert_with(|| cx.new(|_| attachments::UploadIndicator::new()));
        }
        let api = self.api.clone();
        let writer = self.draft_writer.clone();
        let runtime = self.runtime.clone();
        let downloads = self.attachments.downloads.clone();
        let image_cache = self.image_cache.clone();
        let previews = outgoing.media.iter().map(|media| self.outgoing_attachment_previews(media)).collect::<Vec<_>>();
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
                // Resolve only local sources here. Old drafts with already-uploaded
                // media remain compatible; the server never receives a local ID.
                let mut media = Vec::with_capacity(outgoing.media.len());
                for (staged, (preview, blurred)) in outgoing.media.iter().zip(previews) {
                    if !drafts::is_local_media(staged.source()) {
                        media.push(staged.clone());
                        continue;
                    }
                    let owner = request_session.user.id.clone();
                    let file = staged.clone();
                    let bytes = runtime.spawn_blocking(move || drafts::read_local_media(&owner, &file)).await??;
                    let bytes = std::sync::Arc::new(bytes);
                    let mut uploaded = api.upload_attachment(&request_session, &request_channel,
                        staged.name().to_owned(), &staged.mime, bytes.as_ref().clone()).await?;
                    uploaded.spoiler = staged.spoiler;
                    if uploaded.width.is_none() || uploaded.height.is_none() {
                        uploaded.width = staged.width;
                        uploaded.height = staged.height;
                    }
                    downloads.seed(uploaded.source(), bytes);
                    if let Ok(mut cache) = image_cache.lock() {
                        let dimensions = uploaded.width.zip(uploaded.height);
                        if let Some(image) = preview {
                            cache.seed(uploaded.source(), crate::server_icons::decode_attachment, image, dimensions);
                        }
                        if let Some(image) = blurred {
                            cache.seed(uploaded.source(), crate::server_icons::decode_spoiler, image, dimensions);
                        }
                    }
                    media.push(uploaded);
                }
                api.send(
                    &request_session,
                    &request_channel,
                    &outgoing.content,
                    &outgoing.embeds,
                    outgoing.reply_to,
                    &outgoing.nonce,
                    &media,
                    outgoing.sticker_id.as_deref(),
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
                self.attachments.upload_indicators.retain(|(key, _), _| key != &fallback_nonce);
                self.schedule_draft_save(cx);
            }
        }
        cx.notify();
    }

    fn send_message(
        &mut self,
        surface: media_player::Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main = surface == media_player::Surface::History;
        let (Some(session), Some(channel)) = (
            self.session.clone(),
            self.channel_id_on_surface(surface).map(str::to_owned),
        ) else {
            return;
        };
        // The main chat can queue a draft while it reconnects.
        if (!main && !self.chat_live(surface)) || self.attachment_pending(&channel) {
            return;
        }
        let input = self.draft_input(surface).clone();
        let content = input.read(cx).value().to_string();
        let draft = self.drafts.get(&channel);
        let media = draft.map(|draft| draft.media.clone()).unwrap_or_default();
        let embeds = self.embed_drafts.get(&channel).cloned().unwrap_or_default();
        if content.trim().is_empty() && media.is_empty() && embeds.is_empty() {
            return;
        }
        if content.chars().count() > MESSAGE_LIMIT {
            if main {
                self.notice = Some(crate::locale::tf!(
                    "app.messages_can_be_up_to_characters",
                    limit = crate::locale::number(MESSAGE_LIMIT as u64)
                ));
                cx.notify();
            }
            return;
        }
        if main {
            self.notice = None;
        }
        let outgoing = drafts::Outgoing {
            nonce: drafts::next_nonce(),
            sticker_id: None,
            content,
            embeds,
            media,
            reply_to: draft.and_then(|draft| draft.reply_to),
            sending: true,
            error: None,
        };
        self.clear_message_preview(surface, &channel);
        self.outbox.entry(channel.clone()).or_default().push(outgoing.clone());
        self.clear_attachment_preview(&channel);
        self.embed_drafts.remove(&channel);
        input.update(cx, |input, cx| input.set_value("", window, cx));
        self.drafts.remove(&channel);
        self.start_outgoing_request(session, channel, outgoing, cx);
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.flush_drafts();
        // Channel worker belongs to BackgroundGateway; the Workspace may
        // disappear while the account continues to run without a window.
    }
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

#[cfg(test)]
mod startup_prefetch_tests {
    use super::StartupPrefetch;

    #[test]
    fn server_defers_home_and_releases_only_once() {
        let mut state = StartupPrefetch::default();
        state.begin(true);
        assert!(state.home_deferred());
        assert_eq!(state.release(), Some(true));
        assert_eq!(state.release(), None);
    }

    #[test]
    fn opening_home_early_avoids_duplicate_refresh() {
        let mut state = StartupPrefetch::default();
        state.begin(true);
        state.home_started();
        assert!(!state.home_deferred());
        assert_eq!(state.release(), Some(false));
    }

    #[test]
    fn home_start_and_account_reset() {
        let mut state = StartupPrefetch::default();
        state.begin(false);
        assert!(!state.home_deferred());
        assert_eq!(state.release(), Some(false));
        state.begin(true);
        state = StartupPrefetch::default();
        assert_eq!(state.release(), None);
    }
}
