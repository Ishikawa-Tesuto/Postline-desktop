//! Local attachment preparation; network uploads belong to the outgoing account service.
use super::{
    controls,
    media_player::{self, Location, CARD_WIDTH},
    media_player_format::Format,
    Workspace,
};
use crate::{locale::tr, server_icons::{DOWNLOAD, PAPERCLIP}};
use gpui::{div, prelude::*, px, App, Context, Focusable, IntoElement, PathPromptOptions, WeakEntity, Window};
use gpui_component::{scroll::ScrollableElement, Disableable, Theme};
use postline_core::{Media, ATTACHMENT_COUNT_LIMIT};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
#[derive(Clone)]
struct Pending {
    id: u64,
    input: AttachmentInput,
    name: String,
    spoiler: bool,
    preview: Option<Arc<gpui::RenderImage>>,
    blurred_preview: Option<Arc<gpui::RenderImage>>,
    error: Option<String>,
}
#[derive(Clone)]
enum AttachmentInput {
    Path(PathBuf),
    Clipboard(Arc<Vec<u8>>),
}

impl AttachmentInput {
    fn display_name(&self) -> String {
        match self {
            Self::Path(path) => attachment_name(path),
            Self::Clipboard(_) => tr("attachments.clipboard_image_name").into(),
        }
    }

    fn read(self) -> anyhow::Result<(String, &'static str, Vec<u8>)> {
        match self {
            Self::Path(path) => read_attachment(&path),
            Self::Clipboard(bytes) => {
                let bytes = Arc::try_unwrap(bytes).unwrap_or_else(|bytes| bytes.as_ref().clone());
                Ok((tr("attachments.clipboard_image_name").into(), "image/png", bytes))
            }
        }
    }
}

enum ClipboardData {
    Files(Vec<PathBuf>),
    Image(Vec<u8>),
    Text(String),
    MissingFiles,
    Unavailable,
}

fn clipboard_text(text: String) -> ClipboardData {
    if text.is_empty() {
        ClipboardData::Unavailable
    } else {
        ClipboardData::Text(text.replace("\r\n", "\n").replace('\r', "\n"))
    }
}

#[cfg(target_os = "linux")]
fn clipboard_file_path(path: PathBuf) -> Option<PathBuf> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let path = if path.is_absolute() {
        path
    } else {
        // arboard removes file:// but leaves the local URI authority in place.
        std::path::Path::new("/").join(path.strip_prefix("localhost").ok()?)
    };
    // arboard decodes text/uri-list by splitting on LF, leaving the CR in
    // CRLF records. Prefer the original if it is an actual filename.
    if let Some(bytes) = path.as_os_str().as_bytes().strip_suffix(b"\r") {
        if matches!(path.try_exists(), Ok(false)) {
            let without_cr = PathBuf::from(OsStr::from_bytes(bytes));
            if without_cr.try_exists().unwrap_or(false) {
                return Some(without_cr);
            }
        }
    }
    Some(path)
}

#[cfg(not(target_os = "linux"))]
fn clipboard_file_path(path: PathBuf) -> Option<PathBuf> {
    Some(path)
}

fn clipboard_data(allow_attachments: bool) -> anyhow::Result<ClipboardData> {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Ok(ClipboardData::Unavailable);
    };
    if allow_attachments {
        let paths = clipboard.get().file_list().unwrap_or_default();
        let has_files = !paths.is_empty();
        let files = paths.into_iter().filter_map(clipboard_file_path).collect::<Vec<_>>();
        if files.iter().any(|path| !matches!(path.try_exists(), Ok(false))) {
            return Ok(ClipboardData::Files(files));
        }
        if let Ok(image) = clipboard.get().image() {
            return encode_clipboard_image(image);
        }
        if has_files {
            return Ok(ClipboardData::MissingFiles);
        }
    }
    Ok(clipboard.get_text().map(clipboard_text).unwrap_or(ClipboardData::Unavailable))
}

fn encode_clipboard_image(image: arboard::ImageData<'_>) -> anyhow::Result<ClipboardData> {
    let width = u32::try_from(image.width)?;
    let height = u32::try_from(image.height)?;
    anyhow::ensure!(width <= 8192 && height <= 8192
        && image.bytes.len() as u64 <= 96 * 1024 * 1024, tr("attachments.file_size_limit"));
    let pixels = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .ok_or_else(|| anyhow::anyhow!("{}", tr("viewer.unsupported_image")))?;
    encode_clipboard_pixels(pixels)
}

fn encode_clipboard_pixels(pixels: image::RgbaImage) -> anyhow::Result<ClipboardData> {
    let mut encoded = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut encoded, image::ImageFormat::Png)?;
    let bytes = encoded.into_inner();
    anyhow::ensure!(bytes.len() as u64 <= postline_core::ATTACHMENT_LIMIT,
        tr("attachments.file_size_limit"));
    Ok(ClipboardData::Image(bytes))
}

fn native_clipboard_image(bytes: &[u8]) -> anyhow::Result<ClipboardData> {
    anyhow::ensure!(bytes.len() <= 96 * 1024 * 1024, tr("attachments.file_size_limit"));
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    encode_clipboard_pixels(reader.decode()?.into_rgba8())
}

#[derive(Default)]
pub(super) struct State {
    pub busy: HashSet<String>,
    pub downloads: super::media_cache::Cache,
    pub video_previews: super::media_previews::Cache,
    pub(super) upload_indicators: HashMap<(String, usize), gpui::Entity<UploadIndicator>>,
    generations: HashMap<String, u64>,
    next: u64,
    pending: HashMap<String, Vec<Pending>>,
    previews: HashMap<String, Arc<gpui::RenderImage>>,
    blurred_previews: HashMap<String, Arc<gpui::RenderImage>>,
    revealed: HashSet<(u64, String)>,
}
impl State {
    /// Revealing a spoiler only lasts until the user leaves the current channel.
    pub(super) fn reset_revealed(&mut self) {
        self.revealed.clear();
    }
    pub(super) fn spoiler_revealed(&self, message: u64, source: &str) -> bool {
        self.revealed.contains(&(message, source.to_owned()))
    }
}

#[derive(Clone)]
enum Key {
    Uploaded(String),
    Pending(u64),
}
impl Workspace {
    pub(super) fn current_attachment_busy(&self) -> bool {
        self.channel
            .as_ref()
            .is_some_and(|c| self.attachments.busy.contains(&c.id))
    }
    pub(super) fn attachment_pending(&self, channel: &str) -> bool {
        self.attachments.busy.contains(channel)
            || self.attachments.pending.get(channel).is_some_and(|pending| !pending.is_empty())
    }

    pub(super) fn attachment_count(&self, channel: &str) -> usize {
        self.drafts.get(channel).map_or(0, |draft| draft.media.len())
            + self.attachments.pending.get(channel).map_or(0, Vec::len)
    }

    fn choose_attachment(&mut self, channel: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none()
            || self.attachments.busy.contains(&channel)
            || self.attachment_count(&channel) >= ATTACHMENT_COUNT_LIMIT
        {
            return;
        }
        let revision = self.account_revision;
        self.attachments.busy.insert(channel.clone());
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("attachments.attach_file").into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let selected = async { Ok::<_, anyhow::Error>(paths.await??) }.await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return;
                }
                view.attachments.busy.remove(&channel);
                match selected {
                    Ok(Some(paths)) if !paths.is_empty() => {
                        view.stage_attachment_paths(channel.clone(), paths, cx)
                    }
                    Ok(_) => {}
                    Err(e) => view.attachment_notice(
                        &channel, crate::locale::tf!("attachments.failed", error = e),
                    ),
                }
                view.prepare_attachment_batch(channel, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn attachment_notice(&mut self, channel: &str, text: String) {
        if self.voice_chat.channel_id.as_deref() == Some(channel) {
            self.voice_chat.error = Some(text);
        } else {
            self.notice = Some(text);
        }
    }

    fn accepts_attachment(&self, surface: media_player::Surface, channel: &str) -> bool {
        self.modal.is_none() && self.session.is_some()
            && self.channel_id_on_surface(surface) == Some(channel)
            && self.editing_on(surface).is_none()
    }

    pub(super) fn drop_attachment_paths(
        &mut self, surface: media_player::Surface, channel: String,
        paths: &gpui::ExternalPaths, cx: &mut Context<Self>,
    ) {
        if self.accepts_attachment(surface, &channel) && !paths.paths().is_empty() {
            self.stage_attachment_paths(channel, paths.paths().to_vec(), cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn paste_chat_attachment(
        &mut self, surface: media_player::Surface, window: &mut Window, cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else { return };
        if self.modal.is_some() || self.session.is_none() || self.edit_pending(surface) {
            return;
        }
        let input = self.composer_input(surface).clone();
        if !input.focus_handle(cx).is_focused(window) {
            return;
        }
        let revision = self.account_revision;
        let allow_attachments = self.accepts_attachment(surface, &channel);
        let tokio_runtime = self.runtime.clone();
        let job = self.runtime.spawn_blocking(move || clipboard_data(allow_attachments));
        cx.spawn_in(window, async move |view, cx| {
            let mut result = job.await.map_err(anyhow::Error::from).and_then(|result| result);
            let still_target = |view: &Workspace, window: &Window, cx: &Context<Workspace>| {
                view.account_revision == revision
                    && view.channel_id_on_surface(surface) == Some(channel.as_str())
                    && view.composer_input(surface) == &input
                    && input.focus_handle(cx).is_focused(window)
                    && window.is_window_active()
                    && view.modal.is_none()
                    && !view.edit_pending(surface)
            };
            let missing_files = matches!(result, Ok(ClipboardData::MissingFiles));
            if matches!(result, Ok(ClipboardData::Unavailable)) || missing_files {
                let fallback = view.update_in(cx, |view, window, cx| {
                    if still_target(view, window, cx) {
                        cx.read_from_clipboard()
                    } else { None }
                }).ok().flatten();
                if let Some(item) = fallback {
                    if let Some(text) = item.text().filter(|text| !missing_files && !text.is_empty()) {
                        result = Ok(clipboard_text(text));
                    } else if allow_attachments {
                        let image = item.into_entries().find_map(|entry| match entry {
                            gpui::ClipboardEntry::Image(image) => Some(image),
                            _ => None,
                        });
                        if let Some(image) = image {
                            result = tokio_runtime.spawn_blocking(move || native_clipboard_image(&image.bytes))
                                .await.map_err(anyhow::Error::from).and_then(|result| result);
                        }
                    }
                }
            }
            let _ = view.update_in(cx, |view, window, cx| {
                if !still_target(view, window, cx) { return; }
                match result {
                    Ok(ClipboardData::Text(text)) => {
                        input.update(cx, |input, cx| input.replace(text, window, cx));
                    }
                    Ok(ClipboardData::Files(files)) if view.accepts_attachment(surface, &channel) => {
                        view.stage_attachment_paths(channel.clone(), files, cx);
                    }
                    Ok(ClipboardData::Image(bytes)) if view.accepts_attachment(surface, &channel) => {
                        view.stage_attachments(channel.clone(), vec![AttachmentInput::Clipboard(Arc::new(bytes))], cx);
                    }
                    Ok(ClipboardData::MissingFiles) => {
                        view.attachment_notice(&channel, tr("attachments.file_unavailable").into());
                        cx.notify();
                    }
                    Err(error) => {
                        view.attachment_notice(&channel, crate::locale::tf!("attachments.failed", error = error));
                        cx.notify();
                    }
                    _ => {}
                }
            });
        }).detach();
    }

    fn stage_attachment_paths(
        &mut self,
        channel: String,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.stage_attachments(channel, paths.into_iter().map(AttachmentInput::Path).collect(), cx);
    }

    fn stage_attachments(&mut self, channel: String, inputs: Vec<AttachmentInput>, cx: &mut Context<Self>) {
        let count = self.attachment_count(&channel);
        if inputs.len() > ATTACHMENT_COUNT_LIMIT.saturating_sub(count) {
            self.attachment_notice(&channel, tr("attachments.count_limit").into());
            cx.notify();
            return;
        }
        for input in inputs {
            self.attachments.next += 1;
            let id = self.attachments.next;
            let name = input.display_name();
            self.attachments
                .pending
                .entry(channel.clone())
                .or_default()
                .push(Pending {
                    id,
                    input,
                    name,
                    spoiler: false,
                    preview: None,
                    blurred_preview: None,
                    error: None,
                });
        }
        self.prepare_attachment_batch(channel, cx);
    }
    fn prepare_attachment_batch(&mut self, channel: String, cx: &mut Context<Self>) {
        let Some(user_id) = self.session.as_ref().map(|session| session.user.id.clone()) else {
            return;
        };
        if self.attachments.busy.contains(&channel) {
            return;
        }
        let pending = self
            .attachments
            .pending
            .get(&channel)
            .into_iter()
            .flatten()
            .filter(|item| item.error.is_none())
            .cloned()
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return;
        }
        self.attachments.next += 1;
        let generation = self.attachments.next;
        self.attachments
            .generations
            .insert(channel.clone(), generation);
        self.attachments.busy.insert(channel.clone());
        let revision = self.account_revision;
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            for item in pending {
                let current = view
                    .update(cx, |view, cx| {
                        if view.account_revision != revision
                            || view.attachments.generations.get(&channel) != Some(&generation)
                        {
                            return false;
                        }
                        let p = view
                            .attachments
                            .pending
                            .get_mut(&channel)
                            .and_then(|p| p.iter_mut().find(|p| p.id == item.id));
                        if let Some(p) = p {
                            p.error = None;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !current {
                    continue;
                }
                let owner = user_id.clone();
                let result = runtime.spawn_blocking(move || {
                    let (name, mime, bytes) = item.input.read()?;
                    let size = bytes.len() as u64;
                    let (mut width, mut height) = (None, None);
                    let mut preview = None;
                    let mut blurred_preview = None;
                    let mut poster = None;
                    if mime.starts_with("image/") {
                        if let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format() {
                            if let Ok((w, h)) = reader.into_dimensions() {
                                if w > 0 && h > 0 { width = Some(w); height = Some(h); }
                            }
                        }
                        preview = crate::server_icons::decode_attachment_ref(&bytes);
                        blurred_preview = preview.as_deref().and_then(crate::server_icons::blur_attachment_preview);
                    }
                    let mut media = Media { original_name: name, mime: mime.into(), size, width, height, ..Default::default() };
                    let bytes = Arc::new(bytes);
                    if let Some(format) = Format::for_media(&media).filter(|format| format.kind == super::media_player_format::Kind::Video) {
                        poster = super::media_player_backend::local_video_preview(bytes.clone(), format);
                        if let Some(poster) = &poster {
                            let dims = poster.poster.size(0);
                            media.width = Some(u32::from(dims.width));
                            media.height = Some(u32::from(dims.height));
                        }
                    }
                    media.url = super::drafts::stage_local_media(&owner, &bytes)?;
                    Ok::<_, anyhow::Error>((media, preview, blurred_preview, poster))
                }).await.map_err(anyhow::Error::from).and_then(|result| result);
                let mut unclaimed = result.as_ref().ok().map(|(media, ..)| media.source().to_owned());
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision != revision
                        || view.attachments.generations.get(&channel) != Some(&generation)
                    { return; }
                    let Some(pending) = view.attachments.pending.get_mut(&channel) else { return; };
                    let Some(index) = pending.iter().position(|p| p.id == item.id) else { return; };
                    match result {
                        Ok((mut media, preview, blurred_preview, poster)) => {
                            let p = pending.remove(index);
                            media.spoiler = p.spoiler;
                            if let Some(image) = preview {
                                view.attachments.previews.insert(media.source().into(), image);
                            }
                            if let Some(image) = blurred_preview {
                                view.attachments.blurred_previews.insert(media.source().into(), image);
                            }
                            if let Some(poster) = poster {
                                view.store_video_preview(media.source().to_owned(), Some(poster), cx);
                            }
                            view.drafts.entry(channel.clone()).or_default().media.push(media);
                            unclaimed = None;
                            view.schedule_draft_save(cx);
                        }
                        Err(e) => pending[index].error = Some(e.to_string()),
                    }
                    super::people::trim_images(&view.image_cache, cx);
                    cx.notify();
                });
                if let Some(source) = unclaimed {
                    let owner = user_id.clone();
                    let _ = runtime.spawn_blocking(move || super::drafts::remove_local_media(&owner, &source)).await;
                }
            }
            let _ = view.update(cx, |view, cx| {
                if view.account_revision == revision
                    && view.attachments.generations.get(&channel) == Some(&generation)
                {
                    view.attachments.busy.remove(&channel);
                    view.prepare_attachment_batch(channel, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn change_attachment(
        &mut self,
        channel: &str,
        key: &Key,
        remove: bool,
        cx: &mut Context<Self>,
    ) {
        match key {
            Key::Uploaded(source) => {
                if let Some(draft) = self.drafts.get_mut(channel) {
                    if remove {
                        draft.media.retain(|m| m.source() != source);
                        self.attachments.previews.remove(source);
                        self.attachments.blurred_previews.remove(source);
                    } else if let Some(m) = draft.media.iter_mut().find(|m| m.source() == source) {
                        m.spoiler = !m.spoiler;
                    }
                }
            }
            Key::Pending(id) => {
                if let Some(items) = self.attachments.pending.get_mut(channel) {
                    if remove {
                        items.retain(|p| p.id != *id);
                    } else if let Some(p) = items.iter_mut().find(|p| p.id == *id) {
                        p.spoiler = !p.spoiler;
                    }
                    if items.is_empty() {
                        self.attachments.generations.remove(channel);
                        self.attachments.busy.remove(channel);
                    }
                }
            }
        }
        self.schedule_draft_save(cx);
        cx.notify();
    }
    pub(super) fn open_composer_menu(
        &mut self,
        surface: super::media_player::Surface,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::menu::{Item, Menu};
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else { return; };
        let kind = super::menus::MenuKind::Composer(channel.clone());
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.kind == kind && !menu.closing())
        {
            self.close_context_menu(window, cx);
            return;
        }
        let main = surface == super::media_player::Surface::History;
        if self.modal.is_some() || self.editing_on(surface).is_some() {
            return;
        }
        let account = self.account_revision;
        let revision = self.channel_revision;
        let weak = cx.weak_entity();
        let upload = weak.clone();
        let disabled = self.attachments.busy.contains(&channel)
            || self.attachment_count(&channel) >= ATTACHMENT_COUNT_LIMIT;
        let can_embed = self.can_create_embeds_on(surface);
        let embed_disabled = !self.chat_live(surface);
        let upload_channel = channel.clone();
        let plugins = self.plugin_composer_item(surface, &channel, window, cx);
        let menu = Menu::build(window, cx, move |menu, _, _| {
            menu.item(
                Item::new(tr("attachments.attach_file"))
                    .icon(crate::server_icons::action_icon(PAPERCLIP))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        let weak = upload.clone();
                        let channel = upload_channel.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                if view.account_revision == account
                                    && (!main || view.channel_revision == revision)
                                    && view.channel_id_on_surface(surface) == Some(channel.as_str())
                                    && view.editing_on(surface).is_none()
                                {
                                    view.dismiss_context_menu_now(window, cx);
                                    view.choose_attachment(channel, window, cx);
                                }
                            });
                        });
                    }),
            )
            .when_some(plugins, |menu, item| menu.separator().item(item))
            .when(can_embed, |menu| {
                menu.separator().item(
                    Item::new(tr("messages.create_embed"))
                        .icon(crate::server_icons::action_icon(crate::server_icons::EMBED))
                        .disabled(embed_disabled)
                        .on_click(move |_, window, cx| {
                            let weak = weak.clone();
                            let channel = channel.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    if view.account_revision == account
                                        && (!main || view.channel_revision == revision)
                                        && view.channel_id_on_surface(surface) == Some(channel.as_str())
                                    {
                                        view.dismiss_context_menu_now(window, cx);
                                        view.open_embed_editor_on(surface, None, window, cx);
                                    }
                                });
                            });
                        }),
                )
            })
        });
        self.show_context_menu(kind, menu, position, window, cx);
    }
    pub(super) fn outgoing_attachment_previews(&self, media: &Media) -> (Option<Arc<gpui::RenderImage>>, Option<Arc<gpui::RenderImage>>) {
        (self.attachments.previews.get(media.source()).cloned(), self.attachments.blurred_previews.get(media.source()).cloned())
    }

    pub(super) fn clear_attachment_preview(&mut self, channel: &str) {
        // Keep previews for other channel drafts; release completed uploads after sending.
        let retained: HashSet<String> = self
            .drafts
            .iter()
            .filter(|(id, _)| id.as_str() != channel)
            .flat_map(|(_, d)| d.media.iter().map(|m| m.source().to_owned()))
            .chain(self.outbox.values().flatten().flat_map(|entry| entry.media.iter().map(|m| m.source().to_owned())))
            .collect();
        self.attachments
            .previews
            .retain(|source, _| retained.contains(source));
        self.attachments
            .blurred_previews
            .retain(|source, _| retained.contains(source));
    }
    pub(super) fn restore_local_attachment_previews(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.session.as_ref().map(|session| session.user.id.clone()) else { return; };
        let revision = self.account_revision;
        for entry in self.outbox.values().flatten().filter(|entry| entry.sending) {
            for index in 0..entry.media.len() {
                self.attachments.upload_indicators.entry((entry.nonce.clone(), index))
                    .or_insert_with(|| cx.new(|_| UploadIndicator::new()));
            }
        }
        let mut seen = HashSet::new();
        let media: Vec<_> = self.drafts.values().flat_map(|draft| draft.media.iter())
            .chain(self.outbox.values().flatten().flat_map(|entry| entry.media.iter()))
            .filter(|media| super::drafts::is_local_media(media.source()) && seen.insert(media.source().to_owned()))
            .cloned().collect();
        if media.is_empty() { return; }
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            for media in media {
                let owner = owner.clone();
                let source = media.source().to_owned();
                let result = runtime.spawn_blocking(move || {
                    let bytes = super::drafts::read_local_media(&owner, &media).ok()?;
                    let preview = if media.is_image() { crate::server_icons::decode_attachment_ref(&bytes) } else { None };
                    let blurred = preview.as_deref().and_then(crate::server_icons::blur_attachment_preview);
                    let poster = Format::for_media(&media).filter(|f| f.kind == super::media_player_format::Kind::Video)
                        .and_then(|f| super::media_player_backend::local_video_preview(Arc::new(bytes), f));
                    Some((preview, blurred, poster))
                }).await.ok().flatten();
                let current = view.update(cx, |view, cx| {
                    if view.account_revision != revision { return false; }
                    let retained = view.drafts.values().any(|draft| draft.media.iter().any(|media| media.source() == source))
                        || view.outbox.values().flatten().any(|entry| entry.media.iter().any(|media| media.source() == source));
                    if !retained { return true; }
                    if let Some((preview, blurred, poster)) = result {
                        if let Some(image) = preview { view.attachments.previews.insert(source.clone(), image); }
                        if let Some(image) = blurred { view.attachments.blurred_previews.insert(source.clone(), image); }
                        if let Some(poster) = poster { view.store_video_preview(source.clone(), Some(poster), cx); }
                        cx.notify();
                    }
                    true
                }).unwrap_or(false);
                if !current { break; }
            }
        }).detach();
    }

    pub(super) fn attachment_strip(&self, channel: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = channel.to_owned();
        let colors = Theme::global(cx).colors;
        let mut entries: Vec<(
            Key,
            String,
            bool,
            Option<Arc<gpui::RenderImage>>,
            Option<Arc<gpui::RenderImage>>,
            Option<Media>,
            Option<String>,
        )> = Vec::new();
        if let Some(draft) = self.drafts.get(&channel) {
            for m in &draft.media {
                entries.push((
                    Key::Uploaded(m.source().into()),
                    m.name().into(),
                    m.spoiler,
                    self.attachments.previews.get(m.source()).cloned().or_else(|| (!m.spoiler).then(|| self.attachments.video_previews.poster(m.source())).flatten()),
                    self.attachments.blurred_previews.get(m.source()).cloned(),
                    Some(m.clone()),
                    None,
                ));
            }
        }
        if let Some(pending) = self.attachments.pending.get(&channel) {
            for p in pending {
                entries.push((
                    Key::Pending(p.id),
                    p.name.clone(),
                    p.spoiler,
                    p.preview.clone(),
                    p.blurred_preview.clone(),
                    None,
                    p.error.clone(),
                ));
            }
        }
        let height = if entries.is_empty() {
            0.
        } else if entries.iter().any(|e| e.6.is_some()) {
            210.
        } else if entries.iter().any(|e| e.5.is_none()) {
            178.
        } else {
            162.
        };
        div()
            .id("attachment-strip")
            .w_full()
            .max_w_full()
            .min_w(px(0.))
            .overflow_hidden()
            .child(
                div()
                    .id("attachment-cards")
                    .w_full()
                    .min_w(px(0.))
                    .h(px(height))
                    .overflow_x_scrollbar()
                    .child(div().flex().items_start().gap_2().children(
                        entries.into_iter().enumerate().map(
                            |(index, (key, name, spoiler, preview, blurred_preview, media, error))| {
                                let toggle = key.clone();
                                let retry_key = key.clone();
                                let remove = key;
                                let toggle_channel = channel.clone();
                                let remove_channel = channel.clone();
                                let retry_channel = channel.clone();
                                let preview = if spoiler { blurred_preview } else { preview };
                                let has_preview = preview.is_some();
                                div()
                                    .id(("attachment-thumbnail", index))
                                    .debug_selector(|| "attachment-thumbnail".into())
                                    .relative()
                                    .w(px(164.))
                                    .max_w_full()
                                    .min_w(px(0.))
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .p_2()
                                    .rounded(Theme::global(cx).radius)
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(colors.border)
                                    .bg(colors.sidebar)
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(112.))
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when_some(preview, |body, image| {
                                                body.child(
                                                    gpui::img(image)
                                                        .size_full()
                                                        .rounded(crate::appearance::themes::media_radius(cx))
                                                        .object_fit(gpui::ObjectFit::Contain)
                                                        .id(("attachment-composer-preview", index)),
                                                )
                                            })
                                            .when(!has_preview, |body| {
                                                if let Some(m) = media.as_ref().filter(|m| m.is_image() && !super::drafts::is_local_media(m.source())) {
                                                    body.child(super::embeds::EmbedImage {
                                                        source: m.source().into(),
                                                        view: cx.weak_entity(),
                                                        width: 146.,
                                                        height: 112.,
                                                        blurred: spoiler,
                                                        frame: None,
                                                        inspect: None,
                                                        preview: None,
                                                    })
                                                } else {
                                                    body.child(
                                                        div().text_sm().child(if spoiler {
                                                            tr("attachments.spoiler")
                                                        } else {
                                                            tr("attachments.attach_file")
                                                        }),
                                                    )
                                                }
                                            }),
                                    )
                                    .child(div().w_full().truncate().text_xs().child(name))

                                    .when_some(error, |card, error| {
                                        card.child(
                                            div()
                                                .w_full()
                                                .text_xs()
                                                .text_color(colors.danger)
                                                .truncate()
                                                .child(error),
                                        )
                                        .child(
                                            controls::icon_action(
                                                gpui::SharedString::from(format!("retry-{index}")),
                                                tr("attachments.retry"),
                                                crate::server_icons::ROTATE_RIGHT,
                                            )
                                            .disabled(self.current_attachment_busy())
                                            .on_click(
                                                cx.listener(move |view, _, _, cx| {
                                                    if let Some(items) = view.attachments.pending.get_mut(&retry_channel) {
                                                        if let Some(item) = items.iter_mut().find(|item| matches!(&retry_key, Key::Pending(id) if item.id == *id)) {
                                                            item.error = None;
                                                        }
                                                    }
                                                    view.prepare_attachment_batch(retry_channel.clone(), cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(4.))
                                            .right(px(4.))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .rounded(Theme::global(cx).radius)
                                            .bg(colors.popover)
                                            .child(
                                                controls::icon_action(
                                                    gpui::SharedString::from(format!(
                                                        "spoiler-{index}"
                                                    )),
                                                    if spoiler {
                                                        tr("attachments.unspoiler")
                                                    } else {
                                                        tr("attachments.make_spoiler")
                                                    },
                                                    crate::server_icons::EYE,
                                                )
                                                .debug_selector(|| "spoiler-attachment".into())
                                                .size(px(24.))
                                                .min_w(px(24.))
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.change_attachment(
                                                        &toggle_channel,
                                                        &toggle,
                                                        false,
                                                        cx,
                                                    )
                                                })),
                                            )
                                            .child(
                                                controls::icon_action(
                                                    gpui::SharedString::from(format!(
                                                        "remove-{index}"
                                                    )),
                                                    tr("attachments.remove"),
                                                    crate::server_icons::TRASH,
                                                )
                                                .size(px(24.))
                                                .min_w(px(24.))
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.change_attachment(
                                                        &remove_channel,
                                                        &remove,
                                                        true,
                                                        cx,
                                                    )
                                                })),
                                            ),
                                    )
                            },
                        ),
                    )),
            )
    }
}
fn attachment_name(path: &std::path::Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().chars().take(256).collect())
        .unwrap_or_else(|| "file".into())
}

fn read_attachment(path: &std::path::Path) -> anyhow::Result<(String, &'static str, Vec<u8>)> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("{}", tr("attachments.file_unavailable"))
        } else {
            error.into()
        }
    })?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        tr("attachments.file_size_limit")
    );
    let mut bytes = Vec::new();
    file.take(postline_core::ATTACHMENT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= postline_core::ATTACHMENT_LIMIT,
        tr("attachments.file_size_limit")
    );
    let name = attachment_name(path);
    let mime = match image::guess_format(&bytes).ok() {
        Some(image::ImageFormat::Png) => "image/png",
        Some(image::ImageFormat::Jpeg) => "image/jpeg",
        Some(image::ImageFormat::WebP) => "image/webp",
        Some(image::ImageFormat::Gif) => "image/gif",
        _ => Format::upload_mime(&name, &bytes),
    };
    Ok((name, mime, bytes))
}
pub(super) fn attachment_image_size(media: &Media) -> (f32, f32) {
    let (width, height) = match (media.width, media.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (440., 320.),
    };
    let scale = (440. / width).min(320. / height).min(1.);
    ((width * scale).max(1.), (height * scale).max(1.))
}

fn reveal_media_spoiler(
    view: &WeakEntity<Workspace>,
    key: (u64, String),
    message: Option<u64>,
    cx: &mut App,
) {
    cx.stop_propagation();
    let _ = view.update(cx, |view, cx| {
        view.attachments.revealed.insert(key);
        for (index, m) in view.history.timeline.items().iter().enumerate() {
            if Some(m.id) == message {
                view.history.refresh_row(index);
                break;
            }
        }
        cx.notify();
    });
}

const ATTACHMENT_HOVER_GROUP: &str = "attachment-preview";

#[derive(Default)]
pub(super) struct CardPresentation {
    pub max_width: Option<gpui::Pixels>,
    pub timestamp: Option<gpui::SharedString>,
    /// A preview for an outbox entry must not expose server-message actions.
    pub pending: bool,
    pub sending: bool,
    pub indicator: Option<gpui::Entity<UploadIndicator>>,
}

/// An independent view: only this small indicator is invalidated per animation frame.
pub(super) struct UploadIndicator { started: std::time::Instant }
impl UploadIndicator {
    pub(super) fn new() -> Self { Self { started: std::time::Instant::now() } }
}
impl gpui::Render for UploadIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let elapsed = self.started;
        let animate = cx.global::<crate::appearance::AppearancePreferences>().options.animate_modals;
        gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
            let phase = if animate { elapsed.elapsed().as_secs_f32() * std::f32::consts::TAU / 0.9 } else { 0. };
            paint_upload_arc(bounds, phase, window);
            if animate && bounds.intersects(&window.content_mask().bounds) { window.request_animation_frame(); }
        }).size(px(26.))
    }
}
fn paint_upload_arc(bounds: gpui::Bounds<gpui::Pixels>, phase: f32, window: &mut Window) {
    let center = bounds.center();
    let radius = (bounds.size.width.min(bounds.size.height) / 2. - px(2.)).max(px(1.));
    for (length, color) in [(std::f32::consts::TAU, gpui::rgba(0xffffff55)), (std::f32::consts::PI * 1.4, gpui::rgba(0xffffffff))] {
        let mut path = gpui::PathBuilder::stroke(px(2.));
        for step in 0..=32 {
            let angle = phase + length * step as f32 / 32.;
            let point = gpui::point(center.x + radius * angle.cos(), center.y + radius * angle.sin());
            if step == 0 { path.move_to(point); } else { path.line_to(point); }
        }
        if let Ok(path) = path.build() { window.paint_path(path, color); }
    }
}
pub(super) fn sending_overlay(radius: gpui::Pixels, indicator: Option<gpui::Entity<UploadIndicator>>) -> impl IntoElement {
    div().absolute().inset_0().rounded(radius).bg(gpui::rgba(0x00000066))
        .overflow_hidden().flex().items_center().justify_center()
        .child(if let Some(indicator) = indicator { indicator.into_any_element() } else {
            gpui::canvas(|_, _, _| (), |bounds, _, window, _| paint_upload_arc(bounds, 0., window))
                .size(px(26.)).into_any_element()
        })
}

impl CardPresentation {
    pub(super) fn fit_width(&self, desired: gpui::Pixels) -> gpui::Pixels {
        self.max_width.map_or(desired, |limit| desired.min(limit))
    }
}

fn playable_format(media: &Media, workspace: &Workspace, pending: bool) -> Option<Format> {
    Format::for_media(media).filter(|_| (pending && super::drafts::is_local_media(media.source()))
        || workspace.api.can_play_attachment(media.source()))
}

pub(super) fn has_visual_preview(media: &Media, workspace: &Workspace, pending: bool) -> bool {
    media.is_image() || playable_format(media, workspace, pending)
        .is_some_and(|format| format.kind == super::media_player_format::Kind::Video)
}

pub(super) fn preferred_card_width(
    media: &Media, location: Location, workspace: &Workspace, pending: bool, cx: &App,
) -> gpui::Pixels {
    let hidden = media.spoiler && !workspace.attachments.revealed
        .contains(&(location.message, media.source().to_owned()));
    if hidden && !media.is_image() {
        return px(320.);
    }
    if let Some(format) = playable_format(media, workspace, pending) {
        return media_player::inline_card_width(media, location, format, workspace, cx);
    }
    px(if media.is_image() { attachment_image_size(media).0 } else { CARD_WIDTH })
}

pub(super) fn hover_timestamp(
    time: gpui::SharedString, group: &'static str, clearance: gpui::Pixels, cx: &App,
) -> impl IntoElement {
    let theme = Theme::global(cx);
    let radius = crate::appearance::themes::media_radius(cx);
    let inset = px(5.).max(media_player::overlay_inset(radius));
    div().id("attachment-timestamp").absolute().right(inset).bottom(inset + clearance)
        .max_w_full().invisible().group_hover(group, |style| style.visible())
        .rounded(theme.radius).bg(theme.colors.background.opacity(0.86))
        .text_color(theme.colors.foreground).text_xs().px_1().truncate().child(time)
}

pub(super) fn media_card(
    media: &Media,
    location: Location,
    view: WeakEntity<Workspace>,
    workspace: &Workspace,
    previews: super::media_scheduler::Row,
    presentation: CardPresentation,
    cx: &App,
) -> gpui::AnyElement {
    let message = Some(location.message);
    let source = media.source().to_owned();
    let source_for_open = source.clone();
    let open_view = view.clone();
    let save_view = view.clone();
    let save_source = source.clone();
    let save_name = media.name().to_owned();
    let colors = Theme::global(cx).colors;
    let reveal_key = (message.unwrap_or(0), source.clone());
    let pending = presentation.pending;
    let hidden = media.spoiler && (pending || !workspace.attachments.revealed.contains(&reveal_key));
    if !hidden {
        if let Some(format) = playable_format(media, workspace, pending) {
            return media_player::card(
                location, media, format, view, workspace, previews, presentation, cx,
            )
            .into_any_element();
        }
    }

    let local = pending && super::drafts::is_local_media(&source);
    let browser_open = !local && !workspace.api.is_local_attachment(&source);
    let (native_width, native_height) = attachment_image_size(media);
    let image_width = f32::from(presentation.fit_width(px(native_width)));
    let image_height = native_height * image_width / native_width;
    let card_width = presentation.fit_width(px(if hidden { 320. } else { CARD_WIDTH }));
    let timestamp = presentation.timestamp;
    let sending = presentation.sending;
    let indicator = presentation.indicator;
    if local && media.is_image() {
        let radius = crate::appearance::themes::media_radius(cx);
        let image = if hidden { workspace.attachments.blurred_previews.get(&source) }
            else { workspace.attachments.previews.get(&source) }.cloned();
        return div().id(("local-image", location.index)).relative().group(ATTACHMENT_HOVER_GROUP)
            .w(px(image_width)).max_w_full().flex_none()
            .map(|mut card| { card.style().aspect_ratio = Some(image_width / image_height); card })
            .rounded(radius).bg(colors.sidebar).overflow_hidden()
            .when_some(image, |card, image| card.child(gpui::img(image).id("local-image-frame")
                .absolute().inset_0().size_full().object_fit(gpui::ObjectFit::Contain).rounded(radius)))
            .when(hidden && !sending, |card| card.child(div().absolute().inset_0().flex().items_center().justify_center()
                .rounded(radius).bg(gpui::rgba(0x00000055)).child(crate::server_icons::action_icon(crate::server_icons::EYE).size(px(30.)))))
            .when(sending, |card| card.child(sending_overlay(radius, indicator)))
            .children(timestamp.map(|time| hover_timestamp(time, ATTACHMENT_HOVER_GROUP, px(0.), cx)))
            .into_any_element();
    }
    let reveal_view = view.clone();
    let reveal_file_view = view.clone();
    let reveal_file_key = reveal_key.clone();
    div()
        .id(gpui::SharedString::from(format!(
            "attachment-{}-{}", location.message, location.index,
        )))
        // An attachment is an intrinsic-height card, not a growing panel.
        .w(if media.is_image() { px(image_width) } else { card_width })
        .h_auto()
        .relative()
        .flex_none()
        .items_start()
        .min_w(px(0.))
        .max_w_full()
        .flex()
        .flex_col()
        .when(hidden && media.is_image(), |card| {
            card.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "spoiler-{}-{}",
                        reveal_key.0, reveal_key.1
                    )))
                    .debug_selector(|| "chat-spoiler".into())
                    .relative()
                    .group(ATTACHMENT_HOVER_GROUP)
                    .w(px(image_width))
                    .max_w_full()
                    .map(|mut slot| {
                        slot.style().aspect_ratio = Some(image_width / image_height);
                        slot
                    })
                    .overflow_hidden()
                    .rounded(crate::appearance::themes::media_radius(cx))
                    .bg(colors.sidebar)
                    .cursor_pointer()
                    .child(super::embeds::EmbedImage {
                        source: source.clone(),
                        view: view.clone(),
                        width: image_width,
                        height: image_height,
                        blurred: true,
                        frame: Some((image_width, image_height)),
                        inspect: None,
                        preview: Some(previews.clone()),
                    })
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(colors.foreground)
                            .rounded(crate::appearance::themes::media_radius(cx))
                            .bg(gpui::rgba(0x00000055))
                            .child(
                                crate::server_icons::action_icon(crate::server_icons::EYE)
                                    .size(px(30.)),
                            ),
                    )
                    .children(timestamp.clone().map(|time| hover_timestamp(time, ATTACHMENT_HOVER_GROUP, px(0.), cx)))
                    .when(!pending, |slot| slot.on_click(move |_, _, cx| {
                        reveal_media_spoiler(&reveal_view, reveal_key.clone(), message, cx);
                    })),
            )
        })
        .when(hidden && !media.is_image(), |card| {
            card.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "spoiler-file-{}-{}",
                        reveal_file_key.0, reveal_file_key.1
                    )))
                    .w(card_width)
                    .relative()
                    .group(ATTACHMENT_HOVER_GROUP)
                    .children(timestamp.clone().map(|time| hover_timestamp(time, ATTACHMENT_HOVER_GROUP, px(0.), cx)))
                    .max_w_full()
                    .h(px(120.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(Theme::global(cx).radius)
                    .bg(colors.sidebar)
                    .text_color(colors.foreground)
                    .cursor_pointer()
                    .child(
                        crate::server_icons::action_icon(crate::server_icons::EYE)
                            .size(px(30.)),
                    )
                    .when(!pending, |slot| slot.on_click(move |_, _, cx| {
                        reveal_media_spoiler(
                            &reveal_file_view,
                            reveal_file_key.clone(),
                            message,
                            cx,
                        );
                    })),
            )
        })
        .when(!hidden && media.is_image(), |card| {
            card.child(div().relative().group(ATTACHMENT_HOVER_GROUP).w(px(image_width))
                .max_w_full().overflow_hidden().rounded(crate::appearance::themes::media_radius(cx))
                .child(super::embeds::EmbedImage {
                source,
                view,
                width: image_width,
                height: image_height,
                blurred: false,
                frame: Some((image_width, image_height)),
                inspect: (!pending).then(|| super::image_viewer::Source::from_media(
                    media, location.surface, location.message, location.index,
                )),
                preview: Some(previews.clone()),
                })
                .children(timestamp.map(|time| hover_timestamp(time, ATTACHMENT_HOVER_GROUP, px(0.), cx))))
        })
        .when(!hidden && !media.is_image(), |card| {
            card.child(
                div()
                    .w(card_width)
                    .h_auto()
                    .flex_none()
                    .overflow_hidden()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.))
                    .p_2()
                    .rounded(Theme::global(cx).radius)
                    .bg(colors.sidebar)
                    .child(
                        crate::server_icons::action_icon(PAPERCLIP)
                            .size(px(18.))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_sm().child(media.name().to_owned()))
                            .child(div().text_xs().truncate().text_color(colors.muted_foreground).child(
                                crate::locale::tf!(
                                    "attachments.size_bytes",
                                    size = crate::locale::number(media.size)
                                ),
                            )),
                    )
                    .when(browser_open, |row| {
                        row.child(
                            controls::icon_action(
                                "open-attachment",
                                tr("attachments.open"),
                                crate::server_icons::JOIN,
                            )
                            .disabled(pending)
                            .on_click(move |_, _, cx| {
                                let url = open_view
                                    .update(cx, |view, _| view.api.media_url(&source_for_open))
                                    .ok()
                                    .and_then(Result::ok);
                                if let Some(url) = url {
                                    cx.open_url(&url);
                                }
                            }),
                        )
                    })
                    .child(
                        controls::icon_action(
                            "download-attachment",
                            tr("attachments.save"),
                            DOWNLOAD,
                        )
                        .disabled(pending)
                        .on_click(move |_, window, cx| {
                            let _ = save_view.update(cx, |view, cx| {
                                view.save_source_file(
                                    save_source.clone(),
                                    save_name.clone(),
                                    window,
                                    cx,
                                );
                            });
                        }),
                    ),
            )
        })
        .when(sending, |card| card.child(sending_overlay(
            if media.is_image() { crate::appearance::themes::media_radius(cx) } else { Theme::global(cx).radius }, indicator)))
        .into_any_element()
}
#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn clipboard_file_paths_handle_crlf_and_local_authority() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("photo with spaces.png");
        std::fs::write(&file, b"example").unwrap();
        let with_cr = directory.path().join("photo with spaces.png\r");
        assert_eq!(clipboard_file_path(with_cr.clone()), Some(file.clone()));
        let local_uri_path = std::path::Path::new("localhost").join(file.strip_prefix("/").unwrap());
        assert_eq!(clipboard_file_path(local_uri_path), Some(file));
        assert_eq!(clipboard_file_path(PathBuf::from("remote.example/photo.png")), None);

        std::fs::write(&with_cr, b"real filename").unwrap();
        assert_eq!(clipboard_file_path(with_cr.clone()), Some(with_cr));
    }

    #[test]
    fn native_clipboard_image_preserves_pixels_and_rejects_invalid_data() {
        let pixels = image::RgbaImage::from_pixel(2, 1, image::Rgba([15, 60, 200, 190]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let ClipboardData::Image(encoded) = native_clipboard_image(bytes.get_ref()).unwrap() else {
            panic!("expected PNG clipboard attachment");
        };
        assert_eq!(image::load_from_memory(&encoded).unwrap().to_rgba8(), pixels);
        assert!(native_clipboard_image(b"invalid image").is_err());
    }

    use super::*;

    #[test]
    fn clipboard_text_preserves_unicode_whitespace_and_normalizes_line_endings() {
        let ClipboardData::Text(text) = clipboard_text("  Привет\r\n写真\r🦈\n ".into()) else {
            panic!("expected text");
        };
        assert_eq!(text, "  Привет\n写真\n🦈\n ");
        assert!(matches!(clipboard_text(" ".into()), ClipboardData::Text(_)));
        assert!(matches!(clipboard_text(String::new()), ClipboardData::Unavailable));
    }

    #[test]
    fn clipboard_image_preserves_dimensions_and_alpha() {
        let rgba = vec![255, 0, 0, 255, 0, 0, 255, 128];
        let data = arboard::ImageData {
            width: 2,
            height: 1,
            bytes: std::borrow::Cow::Owned(rgba.clone()),
        };
        let ClipboardData::Image(bytes) = encode_clipboard_image(data).unwrap() else {
            panic!("expected PNG image");
        };
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.into_raw(), rgba);
    }

    #[test]
    fn attachment_dimensions_preserve_aspect_ratio() {
        let landscape = Media { width: Some(1600), height: Some(900), ..Default::default() };
        let portrait = Media { width: Some(900), height: Some(1600), ..Default::default() };
        assert_eq!(attachment_image_size(&landscape), (440., 247.5));
        assert_eq!(attachment_image_size(&portrait), (180., 320.));
        assert_eq!(attachment_image_size(&Media::default()), (440., 320.));
    }
    #[test]
    fn picker_rejects_empty_files_and_preserves_unicode_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("写真.txt");
        std::fs::write(&path, []).unwrap();
        assert!(read_attachment(&path).is_err());
        std::fs::write(&path, b"hello").unwrap();
        let (name, mime, bytes) = read_attachment(&path).unwrap();
        assert_eq!(name, "写真.txt");
        assert_eq!(mime, "application/octet-stream");
        assert_eq!(bytes, b"hello");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(postline_core::ATTACHMENT_LIMIT + 1)
            .unwrap();
        assert!(read_attachment(&path).is_err());
    }
}
