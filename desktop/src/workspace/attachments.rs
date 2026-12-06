//! Per-channel attachment batches; completed uploads persist with the draft and send nonce.
use super::{
    controls,
    media_player::{self, Location, CARD_WIDTH},
    media_player_format::Format,
    Workspace,
};
use crate::{locale::tr, server_icons::{DOWNLOAD, PAPERCLIP}};
use gpui::{div, prelude::*, px, App, Context, IntoElement, PathPromptOptions, WeakEntity, Window};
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
    Sticker(&'static str, &'static [u8]),
}

impl AttachmentInput {
    fn display_name(&self) -> String {
        match self {
            Self::Path(path) => attachment_name(path),
            Self::Sticker(name, _) => (*name).into(),
            Self::Clipboard(_) => tr("attachments.clipboard_image_name").into(),
        }
    }

    fn read(self) -> anyhow::Result<(String, &'static str, Vec<u8>)> {
        match self {
            Self::Path(path) => read_attachment(&path),
            Self::Sticker(name, bytes) => Ok((name.into(), "image/png", bytes.to_vec())),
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
    Text,
}

fn clipboard_data() -> anyhow::Result<ClipboardData> {
    let Ok(mut clipboard) = arboard::Clipboard::new() else { return Ok(ClipboardData::Text) };
    if let Ok(files) = clipboard.get().file_list() {
        if !files.is_empty() {
            return Ok(ClipboardData::Files(files));
        }
    }
    let Ok(image) = clipboard.get().image() else { return Ok(ClipboardData::Text) };
    let width = u32::try_from(image.width)?;
    let height = u32::try_from(image.height)?;
    anyhow::ensure!(width <= 8192 && height <= 8192
        && image.bytes.len() as u64 <= 96 * 1024 * 1024, tr("attachments.file_size_limit"));
    let pixels = image::RgbaImage::from_raw(width, height, image.bytes.into_owned())
        .ok_or_else(|| anyhow::anyhow!("{}", tr("viewer.unsupported_image")))?;
    let mut encoded = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut encoded, image::ImageFormat::Png)?;
    let bytes = encoded.into_inner();
    anyhow::ensure!(bytes.len() as u64 <= postline_core::ATTACHMENT_LIMIT,
        tr("attachments.file_size_limit"));
    Ok(ClipboardData::Image(bytes))
}

#[derive(Default)]
pub(super) struct State {
    pub busy: HashSet<String>,
    pub downloads: super::media_cache::Cache,
    pub video_previews: super::media_previews::Cache,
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

    fn attachment_count(&self, channel: &str) -> usize {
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
                view.upload_attachment_batch(channel, cx);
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

    pub(super) fn stage_chat_sticker(
        &mut self, surface: media_player::Surface, channel: &str,
        name: &'static str, bytes: &'static [u8], cx: &mut Context<Self>,
    ) -> bool {
        if !self.accepts_attachment(surface, channel) || self.attachment_count(channel) >= ATTACHMENT_COUNT_LIMIT {
            return false;
        }
        self.stage_attachments(channel.into(), vec![AttachmentInput::Sticker(name, bytes)], cx);
        true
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
        let revision = self.account_revision;
        let focus = window.focused(cx);
        let job = self.runtime.spawn_blocking(clipboard_data);
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await.map_err(anyhow::Error::from).and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != revision || view.channel_id_on_surface(surface) != Some(&channel)
                    || focus != window.focused(cx) { return; }
                match result {
                    Ok(ClipboardData::Text) => window.dispatch_action(Box::new(gpui_component::input::Paste), cx),
                    Ok(ClipboardData::Files(files)) if view.accepts_attachment(surface, &channel) => {
                        view.stage_attachment_paths(channel, files, cx);
                    }
                    Ok(ClipboardData::Image(bytes)) if view.accepts_attachment(surface, &channel) => {
                        view.stage_attachments(channel, vec![AttachmentInput::Clipboard(Arc::new(bytes))], cx);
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
        self.upload_attachment_batch(channel, cx);
    }
    fn upload_attachment_batch(&mut self, channel: String, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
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
        let api = self.api.clone();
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
                let result = async {
                    let input = item.input;
                    let (name, mime, bytes, preview, blurred_preview) = runtime
                        .spawn_blocking(move || {
                            let (name, mime, bytes) = input.read()?;
                            let preview = if mime.starts_with("image/") {
                                crate::server_icons::decode_attachment_ref(&bytes)
                            } else {
                                None
                            };
                            let blurred_preview = preview.as_deref()
                                .and_then(crate::server_icons::blur_attachment_preview);
                            Ok::<_, anyhow::Error>((name, mime, bytes, preview, blurred_preview))
                        })
                        .await??;
                    let current = view
                        .update(cx, |view, cx| {
                            if view.account_revision != revision
                                || view.attachments.generations.get(&channel) != Some(&generation)
                            {
                                return false;
                            }
                            if let Some(p) = view
                                .attachments
                                .pending
                                .get_mut(&channel)
                                .and_then(|p| p.iter_mut().find(|p| p.id == item.id))
                            {
                                p.preview = preview;
                                p.blurred_preview = blurred_preview;
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !current {
                        return Ok(None);
                    }
                    let api = api.clone();
                    let session = session.clone();
                    let channel = channel.clone();
                    let bytes = Arc::new(bytes);
                    let upload = bytes.as_ref().clone();
                    let media = runtime
                        .spawn(async move {
                            api.upload_attachment(&session, &channel, name, mime, upload).await
                        })
                        .await??;
                    Ok::<_, anyhow::Error>(Some((media, bytes)))
                }
                .await;
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision != revision
                        || view.attachments.generations.get(&channel) != Some(&generation)
                    {
                        return;
                    }
                    let Some(pending) = view.attachments.pending.get_mut(&channel) else {
                        return;
                    };
                    let Some(index) = pending.iter().position(|p| p.id == item.id) else {
                        return;
                    };
                    match result {
                        Ok(Some((mut media, bytes))) => {
                            let p = pending.remove(index);
                            view.attachments.downloads.seed(media.source(), bytes);
                            media.spoiler = p.spoiler;
                            if let Some(image) = p.preview {
                                if let Ok(mut cache) = view.image_cache.lock() {
                                    cache.seed(media.source(), crate::server_icons::decode_attachment, image.clone(), media.width.zip(media.height));
                                }
                                view.attachments
                                    .previews
                                    .insert(media.source().into(), image);
                            }
                            if let Some(image) = p.blurred_preview {
                                if let Ok(mut cache) = view.image_cache.lock() {
                                    cache.seed(media.source(), crate::server_icons::decode_spoiler, image.clone(), media.width.zip(media.height));
                                }
                                view.attachments
                                    .blurred_previews
                                    .insert(media.source().into(), image);
                            }
                            view.drafts
                                .entry(channel.clone())
                                .or_default()
                                .media
                                .push(media);
                            view.schedule_draft_save(cx);
                        }
                        Ok(None) => {}
                        Err(e) => pending[index].error = Some(e.to_string()),
                    }
                    super::people::trim_images(&view.image_cache, cx);
                    cx.notify();
                });
            }
            let _ = view.update(cx, |view, cx| {
                if view.account_revision == revision
                    && view.attachments.generations.get(&channel) == Some(&generation)
                {
                    view.attachments.busy.remove(&channel);
                    view.upload_attachment_batch(channel, cx);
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
    pub(super) fn clear_attachment_preview(&mut self, channel: &str) {
        // Keep previews for other channel drafts; release completed uploads after sending.
        let retained: HashSet<String> = self
            .drafts
            .iter()
            .filter(|(id, _)| id.as_str() != channel)
            .flat_map(|(_, d)| d.media.iter().map(|m| m.source().to_owned()))
            .collect();
        self.attachments
            .previews
            .retain(|source, _| retained.contains(source));
        self.attachments
            .blurred_previews
            .retain(|source, _| retained.contains(source));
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
                    self.attachments.previews.get(m.source()).cloned(),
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
                                                if let Some(m) = media.as_ref().filter(|m| m.is_image()) {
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
                                    .when(media.is_none() && error.is_none(), |card| {
                                        card.child(
                                            div().text_xs().child(tr("attachments.uploading")),
                                        )
                                    })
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
                                                    view.upload_attachment_batch(retry_channel.clone(), cx)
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
    let file = std::fs::File::open(path)?;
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
fn attachment_image_size(media: &Media) -> (f32, f32) {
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

pub(super) fn media_card(
    media: &Media,
    location: Location,
    view: WeakEntity<Workspace>,
    workspace: &Workspace,
    previews: super::media_scheduler::Row,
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
    let hidden = media.spoiler && !workspace.attachments.revealed.contains(&reveal_key);
    if !hidden {
        if let Some(format) = Format::for_media(media)
            .filter(|_| workspace.api.can_play_attachment(&source))
        {
            return media_player::card(
                location, media, format, view, workspace, previews, cx,
            )
            .into_any_element();
        }
    }

    let browser_open = !workspace.api.is_local_attachment(&source);
    let (image_width, image_height) = attachment_image_size(media);
    let reveal_view = view.clone();
    let reveal_file_view = view.clone();
    let reveal_file_key = reveal_key.clone();
    div()
        .id(gpui::SharedString::from(format!(
            "attachment-{}-{}", location.message, location.index,
        )))
        .w_full()
        .items_start()
        .min_w(px(0.))
        .max_w_full()
        .flex()
        .flex_col()
        .gap_2()
        .when(hidden && media.is_image(), |card| {
            card.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "spoiler-{}-{}",
                        reveal_key.0, reveal_key.1
                    )))
                    .debug_selector(|| "chat-spoiler".into())
                    .relative()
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
                    .on_click(move |_, _, cx| {
                        reveal_media_spoiler(&reveal_view, reveal_key.clone(), message, cx);
                    }),
            )
        })
        .when(hidden && !media.is_image(), |card| {
            card.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "spoiler-file-{}-{}",
                        reveal_file_key.0, reveal_file_key.1
                    )))
                    .w(px(320.))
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
                    .on_click(move |_, _, cx| {
                        reveal_media_spoiler(
                            &reveal_file_view,
                            reveal_file_key.clone(),
                            message,
                            cx,
                        );
                    }),
            )
        })
        .when(!hidden && media.is_image(), |card| {
            card.child(super::embeds::EmbedImage {
                source,
                view,
                width: image_width,
                height: image_height,
                blurred: false,
                frame: Some((image_width, image_height)),
                inspect: Some(super::image_viewer::Source::from_media(
                    media, location.surface, location.message, location.index,
                )),
                preview: Some(previews.clone()),
            })
        })
        .when(!hidden && !media.is_image(), |card| {
            card.child(
                div()
                    .w(px(CARD_WIDTH))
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
                            .child(div().text_xs().text_color(colors.muted_foreground).child(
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
        .into_any_element()
}
#[cfg(test)]
mod tests {
    use super::*;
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
