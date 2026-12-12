use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{div, AppContext, Context, Entity, IntoElement, SharedString, Window};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputState},
    switch::Switch,
    Disableable, Selectable, Theme,
};
use postline_core::{Api, Category, Channel, ChannelDraft, ChannelKind, ChannelOverwrite, Role, Session};

use super::{modals::ModalContent, Workspace};

#[derive(Clone)]
pub(super) enum LayoutAction {
    Channel(Option<Channel>),
    Category(Option<Category>),
    DeleteChannel(Channel),
    DeleteCategory(Category),
    Access(Channel),
}

impl LayoutAction {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Channel(None) => tr("common.create_channel"),
            Self::Channel(Some(_)) => tr("channels.channel_settings"),
            Self::Category(None) => tr("common.create_category"),
            Self::Category(Some(_)) => tr("channels.edit_category"),
            Self::DeleteChannel(_) => tr("channels.delete_channel"),
            Self::DeleteCategory(_) => tr("channels.delete_category"),
            Self::Access(_) => tr("channels.channel_access"),
        }
    }
}

pub(super) struct LayoutDialog {
    pub(super) action: LayoutAction,
    name: Entity<InputState>,
    icon: Entity<InputState>,
    topic: Entity<InputState>,
    selected_role: Option<String>,
    access_tab: bool,
    visible_roles: Vec<String>,
    category: Option<String>,
    kind: ChannelKind,
    private: bool,
    pending: bool,
    error: Option<String>,
    roles: Vec<Role>,
    overwrites: Vec<ChannelOverwrite>,
    access_loaded: bool,
    access_changes: Vec<PermissionDraft>,
}

#[derive(Clone)]
struct PermissionDraft {
    role: String,
    key: &'static str,
    expected: &'static str,
    state: &'static str,
}

fn permission_state(overwrites: &[ChannelOverwrite], role: &str, key: &str) -> &'static str {
    let entry = overwrites.iter().find(|entry| entry.target_type == "role" && entry.target_id == role);
    if entry.is_some_and(|e| e.allow.get(key).and_then(|v| v.as_bool()) == Some(true)) { "allow" }
    else if entry.is_some_and(|e| e.deny.get(key).and_then(|v| v.as_bool()) == Some(true)) { "deny" }
    else { "default" }
}

enum AccessChange {
    Private(bool),
    Permission(String, &'static str, &'static str),
}

impl LayoutDialog {
    pub(super) fn target_name(&self) -> Option<&str> {
        match &self.action {
            LayoutAction::Channel(Some(channel)) => Some(&channel.name),
            LayoutAction::Category(Some(category)) => Some(&category.name),
            _ => None,
        }
    }

    pub(super) fn window_height(&self) -> f32 {
        match &self.action {
            LayoutAction::Channel(None) => 680.0,
            LayoutAction::Channel(Some(_)) => 700.0,
            LayoutAction::Category(_) => 265.0,
            LayoutAction::DeleteChannel(_) | LayoutAction::DeleteCategory(_) => 190.0,
            LayoutAction::Access(_) => 700.0,
        }
    }

    fn dirty(&self, cx: &Context<Workspace>) -> bool {
        if let LayoutAction::Category(Some(category)) = &self.action { return self.name.read(cx).value().trim() != category.name; }
        let LayoutAction::Channel(Some(channel)) = &self.action else { return false; };
        self.name.read(cx).value().trim() != channel.name
            || self.icon.read(cx).value().trim() != channel.icon.as_deref().unwrap_or("")
            || self.topic.read(cx).value().trim() != channel.topic.as_deref().unwrap_or("")
            || self.category != channel.category_id || self.private != channel.is_private
            || !self.access_changes.is_empty()
    }

    pub(super) fn editing_existing(&self) -> bool {
        matches!(self.action, LayoutAction::Channel(Some(_)) | LayoutAction::Category(Some(_)))
    }

    pub(super) fn channel_settings(&self) -> bool {
        matches!(self.action, LayoutAction::Channel(Some(_)))
    }
}

type LayoutResult = anyhow::Result<(Vec<Channel>, Vec<Category>)>;

/// One cold-start request. The selected server must still be found in the
/// authoritative server list before this response is consumed. Dropping an
/// unused request cancels it (including on session failure/window teardown).
pub(super) struct StartupLayoutRequest {
    server_id: String,
    task: Option<tokio::task::JoinHandle<LayoutResult>>,
    channel: Option<crate::background::StartupChannel>,
}

impl StartupLayoutRequest {
    pub(super) fn start(api: Api, session: Session, server_id: String, channel_id: Option<String>) -> Self {
        let channel = channel_id.map(|id| crate::background::StartupChannel::start(api.clone(), session.clone(), id));
        let id = server_id.clone();
        let task = tokio::spawn(async move { fetch_layout(&api, &session, &id).await });
        Self { server_id, task: Some(task), channel }
    }

    pub(super) fn take_channel(&mut self) -> Option<crate::background::StartupChannel> {
        self.channel.take()
    }

    fn take_for(mut self, server_id: &str) -> Option<(tokio::task::JoinHandle<LayoutResult>, Option<crate::background::StartupChannel>)> {
        if self.server_id != server_id { return None; }
        self.task.take().map(|task| (task, self.channel.take()))
    }
}

impl Drop for StartupLayoutRequest {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() { task.abort(); }
    }
}

fn choose_layout_channel<'a>(
    channels: &'a [postline_core::Channel],
    preferred: Option<&str>,
    current: Option<&str>,
) -> Option<&'a postline_core::Channel> {
    [preferred, current].into_iter().flatten()
        .find_map(|id| channels.iter().find(|channel| channel.id == id))
        .or_else(|| channels.iter().find(|channel| {
            !channel.is_voice() && !channel.is_rules() && !channels.iter().any(|voice| {
                voice.is_voice() && voice.linked_text_channel_id.as_deref() == Some(channel.id.as_str())
            })
        }))
}

fn choose_exact_text_channel<'a>(
    channels: &'a [postline_core::Channel],
    id: &str,
) -> Option<&'a postline_core::Channel> {
    channels.iter().find(|channel| channel.id == id && !channel.is_voice() && !channel.is_rules())
}

async fn fetch_layout(api: &Api, session: &Session, id: &str) -> LayoutResult {
    tokio::try_join!(
        async {
            let _perf = gpui::postline_perf::span("network.layout_channels");
            api.channels(session, id).await
        },
        async {
            let _perf = gpui::postline_perf::span("network.layout_categories");
            api.categories(session, id).await
        }
    )
}

impl Workspace {
    pub(super) fn can_manage_channels(&self) -> bool {
        self.server.is_some() && (self.can_manage_server() || self.server_access.manage_channels)
    }

    pub(super) fn can_change_channel_access(&self) -> bool {
        self.can_manage_channels() || (self.server.is_some() && self.server_access.manage_roles)
    }

    pub(super) fn reload_layout(
        &mut self,
        preferred: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        if self.layout_refreshing {
            // Reconnect + Gateway + periodic safety refresh may overlap.
            // Coalesce them without losing a mutation that arrived in flight.
            self.layout_refresh_queued = true;
            return;
        }
        let preferred = preferred.or_else(|| self.pending_server_channel.clone());
        self.layout_refreshing = true;
        self.layout_generation += 1;
        let generation = self.layout_generation;
        let revision = self.server_revision;
        let channel_revision = self.channel_revision;
        self.channels_pending = self.channels.is_empty();
        let id = server.id.clone();
        let api = self.api.clone();
        let startup_request = self.startup_layout.take().and_then(|request| request.take_for(&id));
        let (request, startup_channel) = match startup_request {
            Some(request) => {
                gpui::postline_perf::mark("startup.layout_request_reused");
                request
            }
            None => (self.runtime.spawn(async move { fetch_layout(&api, &session, &id).await }), None),
        };
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision || generation != view.layout_generation {
                    return;
                }
                view.channels_pending = false;
                view.layout_refreshing = false;
                let refresh_queued = std::mem::take(&mut view.layout_refresh_queued);
                match result {
                    Ok(Ok((mut channels, categories))) => {
                        view.preserve_layout_read_progress(&mut channels);
                        let jump = view.take_layout_message_jump();
                        let destination = jump.as_ref().and_then(|target| target.destination(&channels));
                        let main_destination = destination.as_ref().filter(|channel| !channel.is_voice());
                        let current = view.channel.as_ref().map(|channel| channel.id.as_str());
                        let preferred = preferred.as_deref()
                            .filter(|_| jump.is_none() && view.channel_revision == channel_revision);
                        if jump.is_some() {
                            view.exact_server_channel = None;
                        }
                        let exact = view.exact_server_channel.as_deref();
                        let chosen = main_destination.or_else(|| match exact {
                            Some(id) => choose_exact_text_channel(&channels, id),
                            None => choose_layout_channel(&channels, preferred, current),
                        }).cloned();
                        let missing_exact = exact.is_some() && chosen.is_none();
                        let same = chosen
                            .as_ref()
                            .is_some_and(|channel| Some(channel.id.as_str()) == current);
                        view.channels = channels;
                        view.categories = categories;
                        view.schedule_startup_checkpoint(cx);
                        view.pending_server_channel = None;
                        view.refresh_voice_roster(cx);
                        // Background layout reconciliation is not a new navigation intent.
                        let resolving_jump = view.take_resolving_message_jump();
                        match chosen {
                            Some(channel) if channel.is_voice() => view.open_voice_room(channel, window, cx),
                            Some(channel) if same => view.channel = Some(channel),
                            Some(channel) => view.select_channel_with_watcher(channel, startup_channel, window, cx),
                            None if view.channel.is_some() => view.clear_channel(window, cx),
                            None => {}
                        }
                        if missing_exact {
                            view.notice = Some(tr("channels.channel_is_no_longer_available").into());
                        }
                        if resolving_jump.is_some() {
                            view.pending_message_jump = resolving_jump;
                        }
                        if let Some(target) = jump {
                            if let Some(channel) = destination {
                                view.open_resolved_server_message(target, channel, window, cx);
                            } else {
                                view.notice = Some(tr("channels.channel_is_no_longer_available").into());
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        if !refresh_queued {
                            view.take_layout_message_jump();
                        }
                        view.notice = Some(crate::locale::tf!("channels.channels", error = error))
                    }
                    Err(error) => {
                        if !refresh_queued {
                            view.take_layout_message_jump();
                        }
                        view.notice = Some(crate::locale::tf!("channels.channels", error = error))
                    }
                }
                if refresh_queued {
                    view.reload_layout(None, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_layout_editor(
        &mut self,
        action: LayoutAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let access = matches!(action, LayoutAction::Access(_));
        if self.layout_dialog_pending()
            || !(if access {
                self.can_change_channel_access()
            } else {
                self.can_manage_channels()
            })
        {
            return;
        }
        let (name, category, private) = match &action {
            LayoutAction::Channel(Some(channel)) | LayoutAction::Access(channel) => (
                channel.name.clone(),
                channel.category_id.clone(),
                channel.is_private,
            ),
            LayoutAction::Category(Some(category)) => (category.name.clone(), None, false),
            _ => (String::new(), None, false),
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let existing = match &action {
            LayoutAction::Channel(Some(channel)) | LayoutAction::Access(channel) => Some(channel),
            _ => None,
        };
        let icon = existing
            .and_then(|channel| channel.icon.clone())
            .unwrap_or_default();
        let kind = if existing.is_some_and(Channel::is_voice) {
            ChannelKind::Voice
        } else {
            ChannelKind::Text
        };
        let topic = existing
            .and_then(|channel| channel.topic.clone())
            .unwrap_or_default();
        let icon = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(icon)
                .placeholder("#")
        });
        let topic = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(3, 6)
                .default_value(topic)
        });
        for input in [&name, &icon, &topic] {
            cx.subscribe(input, |_, _, event: &gpui_component::input::InputEvent, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) { cx.notify(); }
            }).detach();
        }
        self.open_modal(
            ModalContent::Layout(LayoutDialog {
                action: match action {
                    LayoutAction::Access(channel) => LayoutAction::Channel(Some(channel)),
                    action => action,
                },
                name,
                icon,
                topic,
                selected_role: None,
                access_tab: access,
                visible_roles: Vec::new(),
                category,
                kind,
                private,
                pending: false,
                error: None,
                roles: Vec::new(),
                overwrites: Vec::new(),
                access_loaded: false,
                access_changes: Vec::new(),
            }),
            window,
            cx,
        );
        if access {
            self.load_role_access(window, cx);
        }
    }

    pub(super) fn layout_dialog_pending(&self) -> bool {
        matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::Layout(dialog)) if dialog.pending)
    }

    fn layout_dialog_mut(&mut self) -> Option<&mut LayoutDialog> {
        match &mut self.modal.as_mut()?.content {
            ModalContent::Layout(dialog) => Some(dialog),
            _ => None,
        }
    }

    pub(super) fn submit_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.modal.as_ref().map(|modal| &modal.content), Some(ModalContent::Layout(d)) if d.access_tab) {
            self.save_access_draft(window, cx);
            return;
        }
        if !self.can_manage_channels() {
            return;
        }
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let Some(sequence) = self.modal.as_ref().map(|modal| modal.sequence) else {
            return;
        };
        let Some(dialog) = self.layout_dialog_mut().filter(|dialog| !dialog.pending) else {
            return;
        };
        if dialog.access_tab || (dialog.editing_existing() && !dialog.dirty(cx)) {
            return;
        }
        let name = dialog.name.read(cx).value().trim().to_owned();
        let needs_name = matches!(
            dialog.action,
            LayoutAction::Channel(_) | LayoutAction::Category(_)
        );
        if needs_name && name.is_empty() {
            dialog.error = Some(tr("channels.enter_a_name").into());
            cx.notify();
            return;
        }
        let icon = dialog.icon.read(cx).value().trim().to_owned();
        let topic = dialog.topic.read(cx).value().trim().to_owned();
        let unchanged_icon = matches!(&dialog.action,
            LayoutAction::Channel(Some(channel)) if channel.icon.as_deref() == Some(icon.as_str()));
        if topic.encode_utf16().count() > 1024 || (!unchanged_icon && icon.chars().count() > 16) {
            dialog.error = Some(tr("channels.topic_up_to_1_024_characters_icon_up_to_16").into());
            cx.notify();
            return;
        }
        let action = dialog.action.clone();
        let category = dialog.category.clone();
        let kind = dialog.kind;
        // Preserve privacy when editing an existing voice channel. Only
        // newly-created voice rooms are restricted to public in this pass.
        let private = if matches!(dialog.action, LayoutAction::Channel(None))
            && kind == ChannelKind::Voice
        {
            false
        } else {
            dialog.private
        };
        let visible_roles = if kind == ChannelKind::Text {
            dialog.visible_roles.clone()
        } else {
            Vec::new()
        };
        dialog.pending = true;
        dialog.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            match action {
                LayoutAction::Channel(original) => {
                    let channel = api
                        .save_channel(
                            &session,
                            &server_id,
                            original.as_ref(),
                            ChannelDraft {
                                name: &name,
                                kind,
                                icon: if !icon.is_empty() {
                                    Some(icon.as_str())
                                } else if original.is_none() && kind == ChannelKind::Voice {
                                    Some("🔊")
                                } else {
                                    None
                                },
                                topic: (!topic.is_empty()).then_some(topic.as_str()),
                                category: category.as_deref(),
                                private,
                                visible_roles: &visible_roles,
                            },
                        )
                        .await?;
                    // Creating a voice room must not replace the current text view
                    // or trigger message-history loading against a voice channel.
                    Ok((original.is_none() && kind == ChannelKind::Text).then_some(channel.id))
                }
                LayoutAction::Category(original) => {
                    api.save_category(
                        &session,
                        &server_id,
                        original.as_ref().map(|category| category.id.as_str()),
                        &name,
                        None,
                    )
                    .await?;
                    Ok(None)
                }
                LayoutAction::DeleteChannel(channel) => {
                    api.delete_layout_item(&session, false, &channel.id).await?;
                    Ok(None)
                }
                LayoutAction::DeleteCategory(category) => {
                    api.delete_layout_item(&session, true, &category.id).await?;
                    Ok(None)
                }
                LayoutAction::Access(_) => unreachable!(),
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result: anyhow::Result<Option<String>> = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision
                    || view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence)
                {
                    return;
                }
                let Some(dialog) = view.layout_dialog_mut() else {
                    return;
                };
                dialog.pending = false;
                match result {
                    Ok(preferred) => {
                        if let LayoutAction::Channel(Some(channel)) = &mut dialog.action {
                            channel.name = dialog.name.read(cx).value().trim().to_owned();
                            let icon = dialog.icon.read(cx).value().trim().to_owned();
                            let topic = dialog.topic.read(cx).value().trim().to_owned();
                            channel.icon = (!icon.is_empty()).then_some(icon);
                            channel.topic = (!topic.is_empty()).then_some(topic);
                            channel.category_id = dialog.category.clone();
                            channel.is_private = dialog.private;
                        }
                        if let LayoutAction::Category(Some(category)) = &mut dialog.action {
                            category.name = dialog.name.read(cx).value().trim().to_owned();
                        }
                        view.close_modal(window, cx);
                        view.reload_layout(preferred, window, cx);
                    }
                    Err(error) => dialog.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load_role_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_role_access(None, window, cx);
    }

    pub(super) fn block_close_for_unsaved_layout(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = self.layout_dialog_mut() else { return false; };
        if !dialog.dirty(cx) { return false; }
        dialog.error = Some(tr("settings.unsaved_changes").into()); cx.notify(); true
    }

    fn reset_layout_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.layout_dialog_mut().filter(|d| !d.pending) else { return; };
        if let LayoutAction::Category(Some(category)) = &dialog.action {
            dialog.name.update(cx, |i,cx| i.set_value(category.name.clone(), window,cx));
            dialog.error = None; cx.notify(); return;
        }
        let LayoutAction::Channel(Some(channel)) = &dialog.action else { return; };
        dialog.name.update(cx, |i,cx| i.set_value(channel.name.clone(), window,cx));
        dialog.icon.update(cx, |i,cx| i.set_value(channel.icon.clone().unwrap_or_default(), window,cx));
        dialog.topic.update(cx, |i,cx| i.set_value(channel.topic.clone().unwrap_or_default(), window,cx));
        dialog.category = channel.category_id.clone();
        dialog.private = channel.is_private;
        dialog.access_changes.clear(); dialog.error = None; cx.notify();
    }

    fn update_role_access(&mut self, change: Option<AccessChange>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_channel_access()
            || (matches!(change, Some(AccessChange::Private(_))) && !self.can_manage_channels()) { return; }
        if let Some(change) = change {
            let Some(dialog) = self.layout_dialog_mut().filter(|d| !d.pending && d.access_loaded) else { return; };
            match change {
                AccessChange::Private(value) => dialog.private = value,
                AccessChange::Permission(role, key, state) => {
                    let expected = permission_state(&dialog.overwrites, &role, key);
                    dialog.access_changes.retain(|d| d.role != role || d.key != key);
                    if expected != state { dialog.access_changes.push(PermissionDraft { role, key, expected, state }); }
                }
            }
            dialog.error = None; cx.notify(); return;
        }
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else { return; };
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let Some(sequence) = self.modal.as_ref().map(|m| m.sequence) else { return; };
        let Some(dialog) = self.layout_dialog_mut().filter(|d| !d.pending) else { return; };
        let channel_id = match &dialog.action { LayoutAction::Channel(c) => c.as_ref().map(|c| c.id.clone()), _ => return };
        dialog.pending = true; dialog.access_loaded = false; dialog.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            if let Some(id) = channel_id { tokio::try_join!(api.server_roles(&session, &server_id), api.channel_overwrites(&session, &id)) }
            else { Ok((api.server_roles(&session, &server_id).await?, Vec::new())) }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = view.update_in(cx, |view, _, cx| {
                if revision != view.server_revision || view.modal.as_ref().map(|m| m.sequence) != Some(sequence) { return; }
                let Some(dialog) = view.layout_dialog_mut() else { return; };
                dialog.pending = false;
                match result {
                    Ok((roles, overwrites)) => { dialog.roles = roles; dialog.overwrites = overwrites; dialog.access_loaded = true; }
                    Err(error) => { dialog.access_loaded = false; dialog.error = Some(error.to_string()); }
                }
                cx.notify();
            });
        }).detach(); cx.notify();
    }

    fn save_access_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_channel_access() { return; }
        let Some(session) = self.session.clone() else { return; };
        let revision = self.server_revision;
        let Some(sequence) = self.modal.as_ref().map(|m| m.sequence) else { return; };
        let Some(dialog) = self.layout_dialog_mut().filter(|d| !d.pending && d.access_loaded) else { return; };
        let LayoutAction::Channel(Some(channel)) = &dialog.action else { return; };
        let id = channel.id.clone();
        let privacy = (dialog.private != channel.is_private).then(|| serde_json::json!({"expected":channel.is_private,"value":dialog.private}));
        let changes: Vec<_> = dialog.access_changes.iter().map(|d| serde_json::json!({"roleId":d.role,"permission":d.key,"expected":d.expected,"state":d.state})).collect();
        if privacy.is_none() && changes.is_empty() { return; }
        dialog.pending = true; dialog.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.save_channel_access(&session, &id, serde_json::json!({"privacy":privacy,"changes":changes})).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = view.update_in(cx, |view, window, cx| {
                if revision != view.server_revision || view.modal.as_ref().map(|m| m.sequence) != Some(sequence) { return; }
                let Some(dialog) = view.layout_dialog_mut() else { return; };
                dialog.pending = false;
                match result {
                    Ok(overwrites) => {
                        dialog.overwrites = overwrites; dialog.access_changes.clear();
                        if let LayoutAction::Channel(Some(channel)) = &mut dialog.action { channel.is_private = dialog.private; }
                        view.reload_layout(None, window, cx);
                    }
                    Err(error) => dialog.error = Some(if postline_core::auth_error_code(&error) == Some("CHANNEL_ACCESS_CHANGED") {
                        tr("channels.access_conflict").into()
                    } else { error.to_string() }),
                }
                cx.notify();
            });
        }).detach(); cx.notify();
    }

    fn channel_access_body(
        &self,
        dialog: &LayoutDialog,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let wide = width >= 480.;
        let rights_width = if wide { (width - 130. - 32.).max(0.) } else { width };
        let selected = dialog.selected_role.as_deref();
        let everyone = self
            .server
            .as_ref()
            .map(|server| format!("r_{}_member", server.id));
        let role = dialog
            .roles
            .iter()
            .find(|role| Some(role.id.as_str()) == selected)
            .or_else(|| {
                dialog
                    .roles
                    .iter()
                    .find(|role| Some(&role.id) == everyone.as_ref())
            })
            .or_else(|| dialog.roles.first());
        let panel = div()
            .w_full().min_w(gpui::px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3().p_3().border_1().border_color(colors.border)
                    .rounded(Theme::global(cx).radius).bg(colors.sidebar)
                    .child(
                        div()
                            .flex().flex_1().min_w(gpui::px(0.))
                            .flex_col()
                            .gap_1()
                            .child(tr("channels.private_channel"))
                            .child(div().text_xs().text_color(colors.muted_foreground).child(
                                if dialog.private {
                                    tr("channels.access_depends_on_role_permissions")
                                } else {
                                    tr("channels.members_can_see_this_channel_by_default")
                                },
                            )),
                    )
                    .child(
                        Switch::new("edit-channel-privacy")
                            .checked(dialog.private)
                            .disabled(dialog.pending || !dialog.access_loaded || !self.can_manage_channels())
                            .on_click(cx.listener(|view, value, window, cx| {
                                view.update_role_access(
                                    Some(AccessChange::Private(*value)),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("channels.role_permissions")),
            );
        if !dialog.access_loaded {
            return panel.child(Button::new("reload-channel-access").label(tr("common.refresh"))
                .disabled(dialog.pending).on_click(cx.listener(|view, _, window, cx| view.load_role_access(window, cx))))
                .into_any_element();
        }
        let Some(role) = role else {
            return panel
                .child(if dialog.pending {
                    tr("channels.loading_roles")
                } else {
                    tr("channels.no_roles_available")
                })
                .into_any_element();
        };
        let selected_id = role.id.clone();
        let nav = div()
            .id("channel-role-list")
            .flex()
            .flex_col()
            .gap_1()
            .when(wide, |nav| nav.w(gpui::px(130.)))
            .when(!wide, |nav| nav.w_full())
            .flex_shrink_0()
            .max_h(gpui::px(if wide { 320. } else { 110. }))
            .overflow_y_scroll()
            .children(dialog.roles.iter().map(|role| {
                let id = role.id.clone();
                let label = if Some(&id) == everyone.as_ref() {
                    "@everyone".into()
                } else {
                    role.name.clone()
                };
                Button::new(SharedString::from(format!("access-role-{id}")))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .child(div().min_w(gpui::px(0.)).truncate().child(label))
                    .selected(id == selected_id)
                    .disabled(dialog.pending)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(dialog) = view.layout_dialog_mut() {
                            dialog.selected_role = Some(id.clone());
                            cx.notify();
                        }
                    }))
            }));
        let rights = div()
            .w(gpui::px(rights_width)).flex_shrink_0()
            .min_w(gpui::px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .children(
                [
                    (
                        "viewChannel",
                        tr("channels.view_channel"),
                        tr("channels.open_the_channel_and_read_its_history"),
                    ),
                    (
                        "sendMessages",
                        tr("common.send_messages"),
                        tr("channels.write_messages_in_this_channel"),
                    ),
                    (
                        "createEmbeds",
                        tr("common.create_embeds"),
                        tr("channels.publish_cards_in_this_channel"),
                    ),
                    (
                        "manageMessages",
                        tr("common.manage_messages"),
                        tr("common.delete_others_messages_and_manage_pins"),
                    ),
                ]
                .into_iter()
                .map(|(key, label, details)| {
                    let state = dialog.access_changes.iter().find(|d| d.role == selected_id && d.key == key)
                        .map(|d| d.state).unwrap_or_else(|| permission_state(&dialog.overwrites, &selected_id, key));
                    let (allow, deny) = (state == "allow", state == "deny");
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pb_3()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(key == "viewChannel" || key == "sendMessages", |group| group.child(
                            div().font_weight(gpui::FontWeight::SEMIBOLD).child(tr(if key == "viewChannel" { "channels.general_permissions" } else { "channels.message_permissions" }))))
                        .child(div().flex().gap_2().items_center().when(!wide, |row| row.flex_col().items_start())
                            .child(div().flex().flex_col().flex_1().min_w(gpui::px(0.)).gap_1()
                                .child(div().text_sm().child(label))
                                .child(div().text_xs().text_color(colors.muted_foreground).child(details)))
                            .child(div().flex().flex_shrink_0().gap_1().children(
                                [
                                    ("deny", tr("channels.deny"), "×", deny),
                                    ("default", tr("common.default"), "/", !allow && !deny),
                                    ("allow", tr("channels.allow"), "✓", allow),
                                ]
                                .into_iter()
                                .map(|(state, label, symbol, active)| {
                                    let id = selected_id.clone();
                                    Button::new(SharedString::from(format!("{key}-{state}")))
                                        .ghost()
                                        .label(symbol)
                                        .icon_only()
                                        .tooltip(label)
                                        .selected(active)
                                        .disabled(dialog.pending)
                                        .when(active && state == "deny", |b| b.danger())
                                        .when(active && state == "allow", |b| b.primary())
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.update_role_access(
                                                Some(AccessChange::Permission(
                                                    id.clone(),
                                                    key,
                                                    state,
                                                )),
                                                window,
                                                cx,
                                            );
                                        }))
                                }),
                            )),
                        )
                }),
            );
        panel
            .child(div().flex().items_start().gap_3().when(!wide, |row| row.flex_col()).child(nav).child(rights))
            .into_any_element()
    }

    pub(super) fn layout_editor_body(
        &self,
        dialog: &LayoutDialog,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let pending = dialog.pending;
        let mut body = div().flex().flex_col().gap_3();
        let page = match &dialog.action {
            LayoutAction::Channel(Some(channel)) if dialog.access_tab => {
                LayoutAction::Access(channel.clone())
            }
            action => action.clone(),
        };
        match &page {
            LayoutAction::Channel(_) | LayoutAction::Category(_) => {
                if matches!(dialog.action, LayoutAction::Channel(None)) {
                    body = body
                        .child(div().text_sm().child(tr("channels.channel_type")))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("new-channel-text")
                                        .label(tr("channels.text_channel"))
                                        .selected(dialog.kind == ChannelKind::Text)
                                        .disabled(pending)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(dialog) = view.layout_dialog_mut() {
                                                dialog.kind = ChannelKind::Text;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("new-channel-voice")
                                        .label(tr("channels.voice_channel"))
                                        .selected(dialog.kind == ChannelKind::Voice)
                                        .disabled(pending)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(dialog) = view.layout_dialog_mut() {
                                                dialog.kind = ChannelKind::Voice;
                                                // The current server only supports per-role
                                                // visibility at creation for text channels.
                                                dialog.private = false;
                                                dialog.visible_roles.clear();
                                                cx.notify();
                                            }
                                        })),
                                ),
                        )
                        .when(dialog.kind == ChannelKind::Voice, |body| {
                            body.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("channels.voice_channel_help")),
                            )
                        });
                }
                body = body
                    .child(div().text_sm().child(tr("common.name")))
                    .child(Input::new(&dialog.name).disabled(pending));
                if matches!(dialog.action, LayoutAction::Channel(_)) {
                    body = body
                        .child(div().text_sm().child(tr("channels.channel_icon")))
                        .child(Input::new(&dialog.icon).disabled(pending))
                        .child(div().text_sm().child(tr("channels.channel_topic")))
                        .child(Input::new(&dialog.topic).disabled(pending));
                }
                if matches!(dialog.action, LayoutAction::Channel(_)) {
                    body =
                        body.child(div().text_sm().child(tr("channels.category")))
                            .child(
                                div().flex().flex_wrap().gap_2().children(
                                    std::iter::once((None, tr("channels.no_category").to_owned()))
                                        .chain(self.categories.iter().map(|category| {
                                            (Some(category.id.clone()), category.name.clone())
                                        }))
                                        .map(|(id, name)| {
                                            Button::new(SharedString::from(format!(
                                                "pick-category-{}",
                                                id.as_deref().unwrap_or("none")
                                            )))
                                            .label(name)
                                            .selected(dialog.category == id)
                                            .disabled(pending)
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if let Some(dialog) = view.layout_dialog_mut() {
                                                    dialog.category = id.clone();
                                                    cx.notify();
                                                }
                                            }))
                                        }),
                                ),
                            );
                    if matches!(dialog.action, LayoutAction::Channel(None))
                        && dialog.kind == ChannelKind::Text
                    {
                        body = body.child(
                            Button::new("private-channel")
                                .label(tr("channels.private_channel"))
                                .selected(dialog.private)
                                .disabled(pending)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    let Some(dialog) = view.layout_dialog_mut() else {
                                        return;
                                    };
                                    dialog.private = !dialog.private;
                                    if dialog.private
                                        && matches!(dialog.action, LayoutAction::Channel(None))
                                    {
                                        view.load_role_access(window, cx);
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                }
                if dialog.private
                    && dialog.kind == ChannelKind::Text
                    && matches!(dialog.action, LayoutAction::Channel(None))
                {
                    let default_role = self
                        .server
                        .as_ref()
                        .map(|server| format!("r_{}_member", server.id));
                    body = body
                        .child(
                            div()
                                .text_sm()
                                .child(tr("channels.who_can_see_this_channel")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("channels.select_roles_that_need_access")),
                        )
                        .when(pending, |body| body.child(tr("channels.loading_roles")))
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                dialog
                                    .roles
                                    .iter()
                                    .filter(|role| Some(&role.id) != default_role.as_ref())
                                    .map(|role| {
                                        let id = role.id.clone();
                                        Button::new(SharedString::from(format!(
                                            "create-allow-{id}"
                                        )))
                                        .label(role.name.clone())
                                        .selected(dialog.visible_roles.contains(&id))
                                        .disabled(pending)
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Some(dialog) = view.layout_dialog_mut() {
                                                    if let Some(index) = dialog
                                                        .visible_roles
                                                        .iter()
                                                        .position(|role| role == &id)
                                                    {
                                                        dialog.visible_roles.remove(index);
                                                    } else {
                                                        dialog.visible_roles.push(id.clone());
                                                    }
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    }),
                            ),
                        );
                }
                let delete = match &dialog.action {
                    LayoutAction::Category(Some(category)) => {
                        Some(LayoutAction::DeleteCategory(category.clone()))
                    }
                    _ => None,
                };
                if let Some(delete) = delete {
                    body = body.child(
                        Button::new("confirm-layout-delete")
                            .danger()
                            .label(tr("common.delete"))
                            .disabled(pending)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if !view.block_close_for_unsaved_layout(cx) { view.open_layout_editor(delete.clone(), window, cx); }
                            })),
                    );
                }
            }
            LayoutAction::DeleteChannel(channel) => {
                body = body.child(crate::locale::tf!(
                    "channels.delete_its_message_history_will_become_unavailable",
                    name = channel.name
                ))
            }
            LayoutAction::DeleteCategory(category) => {
                body = body.child(crate::locale::tf!(
                    "channels.delete_its_channels_will_move_to_the_main_list",
                    name = category.name
                ))
            }
            LayoutAction::Access(_) => {
                let width = super::modals::settings_content_width(super::modals::modal_inner_width(window, 880.), f32::from(window.rem_size()));
                body = body.child(self.channel_access_body(dialog, width, cx));
            }
        }
        let deleting = matches!(
            dialog.action,
            LayoutAction::DeleteChannel(_) | LayoutAction::DeleteCategory(_)
        );
        let access = dialog.access_tab;
        let form = div().w_full().min_w(gpui::px(0.)).flex().flex_col().gap_3()
            .children(dialog.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .child(body)
            .when(!dialog.editing_existing(), |body| body.child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("close-layout-editor")
                            .label(if access {
                                tr("common.close")
                            } else {
                                tr("common.cancel")
                            })
                            .disabled(pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                            ),
                    )
                    .when(!access, |row| {
                        row.child(
                            Button::new("save-layout-editor")
                                .label(if deleting {
                                    tr("common.delete_2")
                                } else if matches!(
                                    dialog.action,
                                    LayoutAction::Channel(None) | LayoutAction::Category(None)
                                ) {
                                    tr("common.create")
                                } else {
                                    tr("common.save")
                                })
                                .disabled(pending)
                                .map(|button| {
                                    if deleting {
                                        button.danger()
                                    } else {
                                        button.primary()
                                    }
                                })
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.submit_layout_editor(window, cx)
                                })),
                        )
                    }),
            ));
        let tabs = if let LayoutAction::Channel(Some(channel)) = &dialog.action {
            let delete = channel.clone();
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(
                        [
                            (false, tr("channels.overview"), self.can_manage_channels()),
                            (
                                true,
                                tr("channels.access"),
                                self.can_change_channel_access(),
                            ),
                        ]
                        .into_iter()
                        .filter(|(_, _, visible)| *visible)
                        .map(|(access, label, _)| {
                            super::modals::settings_nav_button(label)
                                .selected(dialog.access_tab == access)
                                .disabled(pending)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if let Some(dialog) = view.layout_dialog_mut() {
                                        if dialog.access_tab == access { return; }
                                        if dialog.dirty(cx) {
                                            dialog.error = Some(tr("settings.unsaved_changes").into()); cx.notify(); return;
                                        }
                                        dialog.access_tab = access;
                                        dialog.error = None;
                                        if access {
                                            view.load_role_access(window, cx);
                                        }
                                        cx.notify();
                                    }
                                }))
                        }),
                    )
                    .when(self.can_manage_channels(), |nav| {
                        nav.child(
                            div()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(colors.border)
                                .child(
                                    Button::new("confirm-layout-delete")
                                        .danger()
                                        .ghost()
                                        .w_full()
                                        .justify_start()
                                        .label(tr("channels.delete_channel_2"))
                                        .disabled(pending)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if view.block_close_for_unsaved_layout(cx) { return; }
                                            view.open_layout_editor(
                                                LayoutAction::DeleteChannel(delete.clone()),
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                    }),
            )
        } else {
            None
        };
        let footer = dialog.editing_existing().then(||
            super::modals::settings_action_dock(cx)
                .child(Button::new("reset-channel").ghost().label(tr("common.reset")).disabled(pending || !dialog.dirty(cx))
                    .on_click(cx.listener(|view, _, window, cx| view.reset_layout_draft(window, cx))))
                .child(Button::new("save-channel").primary().label(tr("common.save")).disabled(pending || !dialog.dirty(cx))
                    .on_click(cx.listener(|view, _, window, cx| view.submit_layout_editor(window, cx))))
                .into_any_element());
        super::modals::entity_settings_with_footer(tabs, form, footer, super::modals::modal_inner_width(window, if dialog.channel_settings() { 880. } else { 520. }), window, cx)
    }

    pub(super) fn create_channel_in(
        &mut self,
        category: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_channel_from_menu(window, cx);
        if let Some(dialog) = self
            .layout_dialog_mut()
            .filter(|dialog| matches!(dialog.action, LayoutAction::Channel(None)))
        {
            dialog.category = Some(category);
            cx.notify();
        }
    }

    pub(super) fn create_channel_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_layout_editor(LayoutAction::Channel(None), window, cx);
    }

    pub(super) fn create_category_from_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_layout_editor(LayoutAction::Category(None), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_selected_channel_until_it_is_removed() {
        let channels: Vec<postline_core::Channel> = ["system", "general"].into_iter()
            .map(|id| serde_json::from_value(serde_json::json!({ "id": id, "name": id, "type": "text" })).unwrap())
            .collect();
        assert_eq!(choose_layout_channel(&channels, Some("general"), None).unwrap().id, "general");
        assert_eq!(choose_layout_channel(&channels, None, Some("general")).unwrap().id, "general");
        assert_eq!(choose_layout_channel(&channels[..1], None, Some("general")).unwrap().id, "system");
        assert!(choose_exact_text_channel(&channels[..1], "general").is_none());
        assert_eq!(choose_exact_text_channel(&channels, "general").unwrap().id, "general");
    }
}
