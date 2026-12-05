//! An independent image surface: zoom/pan never invalidates chat history.
use super::{controls, media_player::Surface, media_transition::{Anchor, Flight, Key}, menus::MenuKind, motion::Motion, Workspace};
use crate::{
    appearance::AppearancePreferences,
    locale::tr,
    server_icons as icons,
    ui::menu::{Item, Menu},
};
use gpui::{
    div, img, point, size, prelude::*, px, App, AppContext, Bounds, ClipboardItem, Context, Entity,
    FocusHandle, Focusable, IntoElement, MouseButton, Pixels, Point, Render, RenderImage,
    Subscription, WeakEntity, Window,
};
use gpui_component::Disableable;
use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug)]
pub(super) struct Source {
    pub source: String,
    pub name: String,
    message: Option<(Surface, u64)>,
    dimensions: Option<(f32, f32)>,
    attachment_index: Option<usize>,
    embed_slot: Option<String>,
}
impl Source {
    pub fn new(
        source: impl Into<String>,
        name: impl Into<String>,
        message: Option<(Surface, u64)>,
    ) -> Self {
        Self {
            source: source.into(),
            name: name.into(),
            message,
            dimensions: None,
            attachment_index: None,
            embed_slot: None,
        }
    }

    pub(super) fn from_media(media: &postline_core::Media, surface: Surface, message: u64, index: usize) -> Self {
        let mut source = Self::new(media.source(), media.name(), Some((surface, message)));
        source.attachment_index = Some(index);
        source.dimensions = media.width.zip(media.height)
            .filter(|(width, height)| *width > 0 && *height > 0)
            .map(|(width, height)| (width as f32, height as f32));
        source
    }

    pub(super) fn with_embed_slot(mut self, slot: String) -> Self {
        self.embed_slot = Some(slot);
        self
    }

    pub(super) fn anchor_key(&self, revision: u64) -> Option<Key> {
        let (surface, message) = self.message?;
        Some(Key { revision, surface, message, index: self.attachment_index,
            embed_slot: self.embed_slot.clone(), source: self.source.clone() })
    }

    fn same_image(&self, other: &Self) -> bool {
        self.source == other.source && self.message == other.message
            && self.attachment_index == other.attachment_index
            && self.embed_slot == other.embed_slot
    }
}

fn visible_gallery(
    media: &[postline_core::Media],
    surface: Surface,
    message: u64,
    revealed: impl Fn(&postline_core::Media) -> bool,
) -> Vec<Source> {
    media.iter().enumerate()
        .filter(|(_, media)| media.is_image() && !media.source().is_empty()
            && (!media.spoiler || revealed(media)))
        .map(|(index, media)| Source::from_media(media, surface, message, index))
        .collect()
}

fn gallery_index(images: &[Source], current: &Source) -> Option<usize> {
    images.iter().position(|image| image.same_image(current))
}

fn adjacent_index(index: usize, count: usize, step: i32) -> Option<usize> {
    if index >= count { return None; }
    let next = match step {
        -1 => index.checked_sub(1)?,
        1 => index.checked_add(1)?,
        _ => return None,
    };
    (next < count).then_some(next)
}

enum Action {
    Dismiss,
    Step(i32),
}
pub(super) struct Opened {
    pub view: Entity<Viewer>,
    _actions: Subscription,
    restore: Option<FocusHandle>,
    close_sequence: u64,
}
struct Loaded {
    bytes: Arc<Vec<u8>>,
    image: Arc<RenderImage>,
    format: gpui::ImageFormat,
    width: f32,
    height: f32,
}
pub(super) struct Viewer {
    source: Source,
    api: postline_core::Api,
    session: Option<postline_core::Session>,
    runtime: tokio::runtime::Handle,
    cache: super::media_cache::Cache,
    decoded: Arc<Mutex<super::people::ImageCache>>,
    preview: Option<Arc<RenderImage>>,
    focus: FocusHandle,
    loaded: Option<Arc<Loaded>>,
    error: Option<String>,
    zoom: f32,
    pan: Point<f32>,
    drag: Option<Point<Pixels>>,
    saving: bool,
    motion: Motion,
    picture_motion: Motion,
    flight_anchor: Option<Anchor>,
    generation: u64,
    cancel_load: Option<tokio::sync::watch::Sender<bool>>,
    // Only the position is cached; adjacent sources are resolved from the
    // current authorized message on each navigation action.
    gallery: Option<(usize, usize)>,
}
fn image_format(bytes: &[u8]) -> anyhow::Result<gpui::ImageFormat> {
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    Ok(match reader.format() {
        Some(image::ImageFormat::Png) => gpui::ImageFormat::Png,
        Some(image::ImageFormat::Jpeg) => gpui::ImageFormat::Jpeg,
        Some(image::ImageFormat::WebP) => gpui::ImageFormat::Webp,
        Some(image::ImageFormat::Gif) => gpui::ImageFormat::Gif,
        _ => anyhow::bail!(tr("viewer.unsupported_image")),
    })
}

fn image_metadata(bytes: &[u8]) -> anyhow::Result<(gpui::ImageFormat, u32, u32)> {
    let format = image_format(bytes)?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let (width, height) = reader.into_dimensions()?;
    anyhow::ensure!(width > 0 && height > 0 && width <= 8192 && height <= 8192,
        tr("viewer.unsupported_image"));
    Ok((format, width, height))
}

fn viewer_decoder(format: &gpui::ImageFormat, width: u32, height: u32) -> super::people::Decoder {
    // Static originals that already fit the chat preview need neither a
    // second decode nor a second GPU image ID. GIFs may need larger frames.
    if *format != gpui::ImageFormat::Gif && width <= 768 && height <= 320 {
        icons::decode_attachment
    } else {
        icons::decode_full_attachment
    }
}

#[cfg(test)]
fn decode(bytes: impl Into<super::media_cache::Bytes>) -> anyhow::Result<Loaded> {
    let bytes = bytes.into();
    let (format, width, height) = image_metadata(bytes.as_slice())?;
    let image = super::people::decode_shared(bytes.clone(), viewer_decoder(&format, width, height))
        .ok_or_else(|| anyhow::anyhow!("{}", tr("viewer.unsupported_image")))?;
    Ok(Loaded { bytes, image, format, width: width as f32, height: height as f32 })
}

async fn load(
    cache: super::media_cache::Cache,
    decoded: Arc<Mutex<super::people::ImageCache>>,
    api: postline_core::Api,
    session: Option<postline_core::Session>,
    runtime: tokio::runtime::Handle,
    source: String,
    mut cancel: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<Option<Arc<Loaded>>> {
    let _perf = gpui::postline_perf::span("media.viewer.load");
    runtime.spawn(async move {
        let bytes = tokio::select! {
            biased;
            _ = super::media_scheduler::cancelled(&mut cancel) => return Ok(None),
            result = cache.download(&api, session.as_ref(), &source) => result?,
        };
        let header = bytes.clone();
        let (format, width, height) = tokio::task::spawn_blocking(move || image_metadata(header.as_slice())).await??;
        let decoder = viewer_decoder(&format, width, height);
        let (cell, slots) = {
            let mut cache = decoded.lock().map_err(|_| anyhow::anyhow!("decoded image cache poisoned"))?;
            let slots = cache.viewer_slots.clone();
            (cache.cell(source, decoder), slots)
        };
        if cell.get().is_some_and(|(image, _)| image.is_some()) {
            let _hit = gpui::postline_perf::span("media.decoded.hit");
        }
        let decoded = cell.get_or_try_init(|| async {
            let permit = tokio::select! {
                biased;
                _ = super::media_scheduler::cancelled(&mut cancel) => return Err(()),
                result = slots.acquire_owned() => result.map_err(|_| ())?,
            };
            let bytes = bytes.clone();
            let image = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                super::people::decode_shared(bytes, decoder)
            }).await.ok().flatten();
            Ok((image, std::time::Instant::now()))
        }).await;
        let Ok((image, _)) = decoded else { return Ok(None); };
        let image = image.clone().ok_or_else(|| anyhow::anyhow!("{}", tr("viewer.unsupported_image")))?;
        Ok::<_, anyhow::Error>(Some(Arc::new(Loaded { bytes, image, format, width: width as f32, height: height as f32 })))
    }).await?
}
// GPUI's native image payload on supported platforms should always be real PNG.
#[cfg(any(test, not(target_os = "linux")))]
fn clipboard(bytes: &[u8]) -> anyhow::Result<ClipboardItem> {
    let mut reader =
        image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(ClipboardItem::new_image(&gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        png.into_inner(),
    )))
}

/// GPUI 0.2.2's Linux clipboard currently does not advertise image/png.
/// Keep an arboard owner alive so a second process can actually paste pixels.
#[cfg(target_os = "linux")]
fn native_clipboard(bytes: &[u8]) -> anyhow::Result<()> {
    use std::borrow::Cow;
    use std::sync::{Mutex, OnceLock};

    static OWNER: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    let mut reader =
        image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode()?.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut owner = OWNER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| anyhow::anyhow!("native image clipboard lock poisoned"))?;
    if owner.is_none() {
        *owner = Some(arboard::Clipboard::new()?);
    }
    owner.as_mut().expect("clipboard initialized").set_image(
        arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Owned(rgba.into_raw()),
        },
    )?;
    Ok(())
}

// Returning None means the native clipboard has already been written: do NOT
// call GPUI afterwards, as that replaces the actual Linux image MIME payload.
fn copy_for_platform(bytes: &[u8]) -> anyhow::Result<Option<ClipboardItem>> {
    #[cfg(target_os = "linux")]
    {
        native_clipboard(bytes)?;
        Ok(None)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Some(clipboard(bytes)?))
    }
}
fn file_name(name: &str, format: &gpui::ImageFormat) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '\0'))
        .take(255)
        .collect();
    let name = name.trim();
    let actual_extension = match format {
        gpui::ImageFormat::Jpeg => "jpg",
        gpui::ImageFormat::Webp => "webp",
        gpui::ImageFormat::Gif => "gif",
        _ => "png",
    };
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    let matching = extension.eq_ignore_ascii_case(actual_extension)
        || (*format == gpui::ImageFormat::Jpeg && extension.eq_ignore_ascii_case("jpeg"));
    if matching {
        return name.to_string();
    }
    // A legacy server may return WebP bytes for a JPG upload. Never suggest
    // saving WebP bytes as .jpg; the original cannot be reconstructed here.
    let stem = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("image");
    format!("{stem}.{actual_extension}")
}

fn safe_attachment_name(name: &str) -> String {
    let basename = name.rsplit(['/', '\\']).next().unwrap_or("");
    let basename: String = basename
        .chars()
        .filter(|c| !c.is_control() && *c != ':')
        .take(255)
        .collect();
    let basename = basename.trim();
    if basename.is_empty() || matches!(basename, "." | "..") {
        "attachment".to_string()
    } else {
        basename.to_string()
    }
}

fn directory() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::document_dir)
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}
fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("invalid image path"))?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
impl Workspace {
    pub(crate) fn suspend_media_requests(&mut self, cx: &mut Context<Self>) {
        self.cancel_media_previews();
        if let Some(open) = self.image_viewer.as_ref() {
            open.view.update(cx, |viewer, _| {
                if viewer.cancel_load.is_some() {
                    viewer.generation = viewer.generation.wrapping_add(1);
                    viewer.cancel_pending_load();
                }
            });
        }
    }

    pub(super) fn resume_viewer_request(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.image_viewer.as_ref() {
            open.view.update(cx, |viewer, cx| {
                if viewer.loaded.is_none() && viewer.cancel_load.is_none()
                    && viewer.error.is_none() && !viewer.motion.closing()
                {
                    viewer.load(cx);
                }
            });
        }
    }

    fn viewer_gallery(&self, source: &Source) -> Vec<Source> {
        let Some((surface, id)) = source.message else { return Vec::new() };
        let message = match surface {
            Surface::History => self.message(id),
            Surface::VoiceChat => self.voice_chat.message(id),
            Surface::Inbox => self.inbox.items.iter()
                .find(|item| item.hit.message.id == id)
                .map(|item| &item.hit.message),
        };
        let Some(message) = message else { return Vec::new() };
        visible_gallery(&message.media, surface, id, |media|
            self.attachments.spoiler_revealed(id, media.source()))
    }

    pub(super) fn open_image_viewer(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() { return; }
        self.dismiss_context_menu_now(window, cx);
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        if let Some(open) = self.image_viewer.as_mut()
            .filter(|open| open.view.read(cx).source.same_image(&source))
        {
            open.close_sequence = open.close_sequence.wrapping_add(1);
            open.view.update(cx, |viewer, cx| {
                viewer.motion.reopen(animated);
                viewer.picture_motion.reopen(animated);
                viewer.focus.focus(window);
                cx.notify();
            });
            return;
        }
        self.close_image_viewer_now(window, cx);
        let restore = window.focused(cx);
        let images = self.viewer_gallery(&source);
        let gallery = gallery_index(&images, &source).map(|index| (index, images.len()));
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let cache = self.attachments.downloads.clone();
        let preview = self.image_cache.lock().ok().and_then(|mut cache|
            cache.viewer_preview(&source.source));
        let key = source.anchor_key(self.account_revision);
        let flight_anchor = key.as_ref().and_then(|key| self.media_anchors.get(key, window));
        // Leave the original layout intact, but do not show a second bright
        // copy under the flying image. The tracker remains mounted.
        self.media_anchors.hide_image(key.filter(|_| flight_anchor.is_some() && preview.is_some() && animated));
        let view = cx.new(|cx| Viewer {
            source,
            api,
            session,
            runtime,
            cache,
            decoded: self.image_cache.clone(),
            preview,
            focus: cx.focus_handle(),
            loaded: None,
            error: None,
            zoom: 1.,
            pan: point(0., 0.),
            drag: None,
            saving: false,
            motion: Motion::themed(cx, crate::appearance::themes::MotionKind::Media, animated, 200, 160),
            picture_motion: Motion::themed(cx, crate::appearance::themes::MotionKind::Media, false, 130, 0),
            flight_anchor,
            generation: 0,
            cancel_load: None,
            gallery,
        });
        view.focus_handle(cx).focus(window);
        let actions = cx.subscribe_in(
            &view,
            window,
            |workspace, entity, action: &Action, window, cx| {
                if workspace
                    .image_viewer
                    .as_ref()
                    .is_some_and(|open| &open.view == entity)
                {
                    match action {
                        Action::Dismiss => workspace.close_image_viewer(window, cx),
                        Action::Step(step) => workspace.step_image_viewer(*step, window, cx),
                    }
                }
            },
        );
        view.update(cx, |view, cx| view.load(cx));
        self.image_viewer = Some(Opened {
            view,
            _actions: actions,
            restore,
            close_sequence: 0,
        });
        cx.notify();
    }
    fn step_image_viewer(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.image_viewer else { return };
        let view = open.view.clone();
        if view.read(cx).motion.closing() { return; }
        let images = self.viewer_gallery(&view.read(cx).source);
        let index = gallery_index(&images, &view.read(cx).source);
        let next = index.and_then(|index| adjacent_index(index, images.len(), step));
        let Some(next) = next else {
            view.update(cx, |viewer, cx| {
                viewer.gallery = index.map(|index| (index, images.len()));
                cx.notify();
            });
            return;
        };
        let source = images[next].clone();
        let preview = self.image_cache.lock().ok().and_then(|mut cache|
            cache.viewer_preview(&source.source));
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let key = source.anchor_key(self.account_revision).filter(|key|
            animated && preview.is_some() && self.media_anchors.get(key, window).is_some());
        self.media_anchors.hide_image(key);
        view.update(cx, |viewer, cx| {
            viewer.switch_image(source, preview, (next, images.len()), animated, cx);
        });
        cx.notify();
    }

    pub(super) fn close_image_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_context_menu_now(window, cx);
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        // Re-resolve the origin in the last rendered frame. The message may
        // have moved, disappeared, or been scrolled out while viewing it.
        let target = self.image_viewer.as_ref().and_then(|open| {
            let key = open.view.read(cx).source.anchor_key(self.account_revision)?;
            self.media_anchors.get(&key, window)
        });
        let Some(open) = self.image_viewer.as_mut() else { return };
        if animated && open.view.read(cx).motion.closing() { return; }
        let duration = open.view.update(cx, |viewer, cx| {
            viewer.drag = None;
            // Preserve the path on an immediate reversal. At rest use the
            // freshly measured target, including after gallery navigation.
            if viewer.motion.progress() >= 1. || viewer.flight_anchor.is_none() || target.is_none() {
                viewer.flight_anchor = target;
            }
            let duration = viewer.motion.close(animated);
            cx.notify();
            duration
        });
        let Some(duration) = duration else {
            self.close_image_viewer_now(window, cx);
            return;
        };
        open.close_sequence = open.close_sequence.wrapping_add(1);
        let sequence = open.close_sequence;
        let id = open.view.entity_id();
        let timer = cx.background_executor().timer(duration);
        cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |workspace, window, cx| {
                if workspace.image_viewer.as_ref().is_some_and(|open|
                    open.view.entity_id() == id && open.close_sequence == sequence
                        && open.view.read(cx).motion.closing())
                {
                    workspace.close_image_viewer_now(window, cx);
                }
            });
        }).detach();
    }

    // Channel/account changes must never leave the old image on screen for an
    // exit animation. Only explicit user dismissals go through Motion.
    pub(super) fn close_image_viewer_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.image_viewer.take() {
            self.media_anchors.hide_image(None);
            open.view.update(cx, |viewer, cx| viewer.release(cx));
            if let Some(focus) = open.restore {
                focus.focus(window);
            }
            cx.notify();
        }
    }
    pub(super) fn open_image_menu(
        &mut self,
        source: Source,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source.message.is_some_and(|(surface, id)| {
            self.try_open_message_menu_with_image(id, surface, &source, position, window, cx)
        }) {
            return;
        }
        let key = source.source.clone();
        let weak = cx.weak_entity();
        let revision = self.account_revision;
        let menu = Menu::build(window, cx, move |menu, _, _| {
            image_items(menu, source, weak, revision)
        });
        self.show_context_menu(MenuKind::Image(key), menu, position, window, cx);
    }
    pub(super) fn copy_source_image(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            let result = async {
                let bytes = runtime.spawn(async move { cache.download(&api, session.as_ref(), &source.source).await }).await??;
                Ok::<_, anyhow::Error>(runtime.spawn_blocking(move || copy_for_platform(bytes.as_slice())).await??)
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return;
                }
                match result {
                    Ok(Some(item)) => cx.write_to_clipboard(item),
                    Ok(None) => {}
                    Err(error) => {
                        view.notice =
                            Some(crate::locale::tf!("viewer.operation_failed", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Unlike the image viewer, arbitrary files must be downloaded byte-for-byte
    /// without decoding or guessing an extension from their MIME type.
    pub(super) fn save_source_file(
        &mut self,
        source: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let filename = safe_attachment_name(&name);
        let dialog = cx.prompt_for_new_path(&directory(), Some(&filename));
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(path) = dialog.await?? else {
                    return Ok::<_, anyhow::Error>(());
                };
                let bytes = runtime
                    .spawn(async move { cache.download(&api, session.as_ref(), &source).await })
                    .await??;
                runtime.spawn_blocking(move || save(&path, &bytes)).await??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.notice = Some(
                            crate::locale::tf!("viewer.operation_failed", error = error),
                        );
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn save_source_image(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let media_source = source.source;
                let bytes = runtime.spawn(async move { cache.download(&api, session.as_ref(), &media_source).await }).await??;
                let header = bytes.clone();
                let format = runtime.spawn_blocking(move || image_format(header.as_slice())).await??;
                let name = file_name(&source.name, &format);
                let dialog = view.update_in(cx, |view, _, cx| {
                    if view.account_revision != revision {
                        return None;
                    }
                    Some(cx.prompt_for_new_path(&directory(), Some(&name)))
                })?;
                let Some(dialog) = dialog else {
                    return Ok(());
                };
                let Some(path) = dialog.await?? else {
                    return Ok(());
                };
                runtime
                    .spawn_blocking(move || save(&path, &bytes))
                    .await??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.notice =
                            Some(crate::locale::tf!("viewer.operation_failed", error = error));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}
pub(super) fn image_items(
    menu: Menu,
    source: Source,
    view: WeakEntity<Workspace>,
    revision: u64,
) -> Menu {
    let action =
        |label: &'static str,
         icon: &'static str,
         handler: fn(&mut Workspace, Source, &mut Window, &mut Context<Workspace>)| {
            let weak = view.clone();
            let source = source.clone();
            Item::new(label)
                .icon(icons::action_icon(icon))
                .on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let source = source.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if view.account_revision == revision {
                                handler(view, source, window, cx);
                            }
                        });
                    });
                })
        };
    let open = action(
        tr("viewer.open"),
        icons::IMAGE,
        Workspace::open_image_viewer,
    );
    let copy = action(
        tr("viewer.copy_image"),
        icons::COPY,
        Workspace::copy_source_image,
    );
    let save = action(
        tr("viewer.save_image"),
        icons::DOWNLOAD,
        Workspace::save_source_image,
    );
    let weak = view;
    let value = source.source;
    menu.item(open).item(copy).item(save).item(
        Item::new(tr("viewer.copy_link"))
            .icon(icons::action_icon(icons::LINK))
            .on_click(move |_, _, cx| {
                let url = weak
                    .update(cx, |view, _| view.api.media_url(&value))
                    .ok()
                    .and_then(Result::ok);
                if let Some(url) = url {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            }),
    )
}
impl gpui::EventEmitter<Action> for Viewer {}
impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Viewer {
    fn cancel_pending_load(&mut self) {
        if let Some(cancel) = self.cancel_load.take() {
            cancel.send_replace(true);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_load();
        self.generation = self.generation.wrapping_add(1);
        self.loaded = None;
        self.preview = None;
        // A closed viewer must not delete an image still cached for reopening
        // or shared by the chat. The account-scoped LRU owns atlas eviction.
        let decoded = self.decoded.clone();
        // The last rendered GPUI frame may still pin the outgoing image.
        // A one-shot follow-up after the transition can reclaim it without
        // asking for animation frames or polling in idle.
        let timer = cx.background_executor().timer(std::time::Duration::from_millis(120));
        cx.spawn(async move |_, cx| {
            timer.await;
            let _ = cx.update(|cx| super::people::trim_images(&decoded, cx));
        }).detach();
    }

    fn switch_image(&mut self, source: Source, preview: Option<Arc<RenderImage>>,
        gallery: (usize, usize), animated: bool, cx: &mut Context<Self>)
    {
        self.release(cx);
        self.source = source;
        // A gallery step is not the opening flight of the previous image.
        // Settle that transition, then let the new image use its own fade.
        self.motion.reopen(false);
        self.flight_anchor = None;
        self.preview = preview;
        self.gallery = Some(gallery);
        self.error = None;
        self.saving = false;
        self.zoom = 1.;
        self.pan = point(0., 0.);
        self.drag = None;
        self.picture_motion = Motion::themed(cx, crate::appearance::themes::MotionKind::Media, animated && self.preview.is_some(), 130, 0);
        self.load(cx);
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let cache = self.cache.clone();
        let decoded = self.decoded.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let source = self.source.source.clone();
        let generation = self.generation;
        let (abort, cancel) = tokio::sync::watch::channel(false);
        self.cancel_load = Some(abort);
        cx.spawn(async move |view, cx| {
            let result = load(cache, decoded.clone(), api, session, runtime, source, cancel).await;
            let _ = view.update(cx, |view, cx| {
                if view.generation != generation { return; }
                view.cancel_load = None;
                match result {
                    Ok(Some(image)) => {
                        if view.preview.is_none() {
                            let animated = cx.global::<AppearancePreferences>().options.animate_modals;
                            view.picture_motion = Motion::themed(cx, crate::appearance::themes::MotionKind::Media, animated && !view.motion.closing(), 130, 0);
                            // A late download must not pop into a closing viewer.
                            if view.motion.closing() {
                                let _ = view.picture_motion.close(false);
                            }
                        }
                        view.loaded = Some(image);
                    },
                    Ok(None) => return,
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
            let _ = cx.update(|cx| super::people::trim_images(&decoded, cx));
        })
        .detach();
    }
    fn area(&self, window: &Window) -> (f32, f32, f32) {
        let width = f32::from(window.viewport_size().width);
        let has_gallery = self.gallery.is_some_and(|(_, count)| count > 1);
        let top = if has_gallery && width < 380. { 140. }
            else if width < (if has_gallery { 780. } else { 640. }) { 104. }
            else { 64. };
        (
            width,
            (f32::from(window.viewport_size().height) - top - 16.).max(1.),
            top,
        )
    }
    fn picture(&self) -> Option<(Arc<RenderImage>, f32, f32)> {
        if let Some(loaded) = &self.loaded {
            Some((loaded.image.clone(), loaded.width, loaded.height))
        } else {
            let image = self.preview.as_ref()?;
            let size = image.size(0);
            let (width, height) = self.source.dimensions.unwrap_or((size.width.0 as f32, size.height.0 as f32));
            Some((image.clone(), width, height))
        }
    }

    fn fit(&self, window: &Window) -> f32 {
        let (w, h, _) = self.area(window);
        self.picture()
            .map(|(_, width, height)| {
                ((w - 32.).max(1.) / width)
                    .min((h - 32.).max(1.) / height)
                    .min(1.)
            })
            .unwrap_or(1.)
    }
    fn constrain(&mut self, window: &Window) {
        if let Some(image) = &self.loaded {
            let (w, h, _) = self.area(window);
            let scale = self.fit(window) * self.zoom;
            self.pan.x = self.pan.x.clamp(
                -((image.width * scale - w) / 2.).max(0.),
                ((image.width * scale - w) / 2.).max(0.),
            );
            self.pan.y = self.pan.y.clamp(
                -((image.height * scale - h) / 2.).max(0.),
                ((image.height * scale - h) / 2.).max(0.),
            );
        }
    }
    fn zoom_by(
        &mut self,
        factor: f32,
        at: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.motion.closing() { return; }
        let old = self.zoom;
        self.zoom = (old * factor).clamp(0.1, 16.);
        let ratio = self.zoom / old;
        if let Some(at) = at {
            let (w, h, top) = self.area(window);
            let x = f32::from(at.x) - w / 2.;
            let y = f32::from(at.y) - top - h / 2.;
            self.pan = point(
                self.pan.x * ratio + x * (1. - ratio),
                self.pan.y * ratio + y * (1. - ratio),
            );
        }
        self.constrain(window);
        cx.notify();
    }
    fn reset(&mut self, cx: &mut Context<Self>) {
        if self.motion.closing() { return; }
        self.zoom = 1.;
        self.pan = point(0., 0.);
        cx.notify();
    }
    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.motion.closing() { return; }
        let generation = self.generation;
        let Some(loaded) = self.loaded.clone() else {
            return;
        };
        let task = self.runtime.spawn_blocking(move || copy_for_platform(loaded.bytes.as_slice()));
        cx.spawn(async move |view, cx| {
            let result = async { task.await? }.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(Some(item)) => cx.write_to_clipboard(item),
                    Ok(None) => {}
                    Err(error) if view.generation == generation => view.error = Some(error.to_string()),
                    Err(_) => {},
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.motion.closing() { return; }
        let generation = self.generation;
        let Some(loaded) = self.loaded.clone() else {
            return;
        };
        if self.saving {
            return;
        }
        let name = file_name(&self.source.name, &loaded.format);
        let dialog = cx.prompt_for_new_path(&directory(), Some(&name));
        let runtime = self.runtime.clone();
        self.saving = true;
        cx.spawn(async move |view, cx| {
            let result = async {
                if let Some(path) = dialog.await?? {
                    runtime
                        .spawn_blocking(move || save(&path, &loaded.bytes))
                        .await??;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                if view.generation != generation { return; }
                view.saving = false;
                if let Err(error) = result {
                    view.error = Some(error.to_string());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = gpui::postline_perf::span("ui.image_viewer");
        self.constrain(window);
        let (w, h, top) = self.area(window);
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let closing = self.motion.closing();
        let progress = if animated { self.motion.frame(window, cx.entity_id()) }
            else if closing { 0. } else { 1. };
        let picture_progress = if animated {
            self.picture_motion.frame(window, cx.entity_id())
        } else { 1. };
        let ready = self.loaded.is_some() && !closing;
        let scale = self.fit(window) * self.zoom;
        let tool = |id, label, icon| {
            controls::icon_action(id, label, icon)
                .text_color(gpui::rgb(0xf2f5f8))
                .size(px(28.))
                .min_w(px(28.))
        };
        let image = self.picture();
        let waiting = image.is_none() && self.error.is_none() && !closing;
        let pan = self.pan;
        let picture = image.map(|(image, width, height)| {
            let destination = Bounds::new(
                point(px((w - width * scale) / 2. + pan.x), px(top + (h - height * scale) / 2. + pan.y)),
                size(px(width * scale), px(height * scale)),
            );
            let clip = Bounds::new(point(px(0.), px(top)), size(px(w), px(h)));
            let anchor = self.flight_anchor.filter(|anchor| animated && anchor.matches_viewport(window));
            let (geometry, opacity) = match anchor {
                Some(anchor) => (Flight::new(anchor, destination, clip, progress), picture_progress),
                None => (Flight { bounds: destination, clip }, progress * picture_progress),
            };
            (geometry, opacity, image)
        });
        div()
            .id("image-viewer")
            .debug_selector(|| "image-viewer".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.focus)
            .key_context("PostlineImageViewer")
            .bg(gpui::Hsla::from(gpui::rgba(0x000000ed)).opacity(progress))
            .text_color(gpui::rgb(0xf2f5f8))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if view.motion.closing() {
                    cx.stop_propagation();
                    return;
                }
                let key = event.keystroke.key.as_str();
                let command =
                    event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                match key {
                    "escape" => cx.emit(Action::Dismiss),
                    "left" => cx.emit(Action::Step(-1)),
                    "right" => cx.emit(Action::Step(1)),
                    "+" | "=" => view.zoom_by(1.25, None, window, cx),
                    "-" => view.zoom_by(0.8, None, window, cx),
                    "0" => view.reset(cx),
                    "1" => {
                        view.zoom = 1. / view.fit(window);
                        view.constrain(window);
                        cx.notify();
                    }
                    "c" if command => view.copy(cx),
                    "s" if command => view.save(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(Action::Dismiss);
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(
                cx.listener(|view, event: &gpui::ScrollWheelEvent, window, cx| {
                    let delta = f32::from(event.delta.pixel_delta(px(16.)).y);
                    view.zoom_by((delta * 0.005).exp(), Some(event.position), window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    if view.motion.closing() || event.pressed_button != Some(MouseButton::Left) {
                        view.drag = None;
                        return;
                    }
                    if let Some(previous) = view.drag.replace(event.position) {
                        let delta = event.position - previous;
                        view.pan.x += f32::from(delta.x);
                        view.pan.y += f32::from(delta.y);
                        view.constrain(window);
                        cx.notify();
                    } else {
                        view.drag = None;
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.drag = None;
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .right_0()
                    .bottom(px(16.))
                    .overflow_hidden()
                    .when(waiting, |area| {
                        area.child(div().size_full().flex().items_center().justify_center()
                            .text_sm().opacity(progress).child(tr("viewer.loading")))
                    })
                    .when_some(self.error.clone(), |area, error| {
                        area.child(div().size_full().flex().items_center().justify_center()
                            .text_sm().opacity(progress).child(error))
                    }),
            )
            .when_some(picture, |root, (geometry, opacity, image)| {
                // The same element hierarchy is used at rest and in flight.
                // Hit testing follows the displayed rectangle, not its endpoint.
                root.child(geometry.layer(
                    div().id("viewer-image")
                        .debug_selector(|| "viewer-image".into())
                        .size_full().cursor_pointer().opacity(opacity)
                        .on_mouse_down(MouseButton::Left,
                            cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                                if !view.motion.closing() {
                                    view.drag = Some(event.position);
                                }
                                cx.stop_propagation();
                            }))
                        .child(img(image).size_full()
                            .rounded(crate::appearance::themes::media_radius(cx))
                            .object_fit(gpui::ObjectFit::Contain)
                            .id("image-viewer-animation"))))
            })
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(16.))
                    .right(px(16.))
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .opacity(progress)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .min_w(px(0.))
                            .max_w(px(if w < 640. { w - 32. } else { w * 0.4 }))
                            .truncate()
                            .text_sm()
                            .child(self.source.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .max_w_full()
                            .items_center()
                            .gap_1()
                            .p_1()
                            .rounded(gpui_component::Theme::global(cx).radius)
                            .bg(gpui::rgba(0x20242beb))
                            .when_some(self.gallery.filter(|(_, count)| *count > 1), |bar, (index, count)| {
                                bar.child(tool("viewer-previous", tr("viewer.previous"), icons::BACK)
                                    .disabled(closing || index == 0)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Step(-1)))))
                                    .child(div().text_xs().child(format!("{} / {}", index + 1, count)))
                                    .child(tool("viewer-next", tr("viewer.next"), icons::FORWARD)
                                    .disabled(closing || index + 1 == count)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Step(1)))))
                            })
                            .child(
                                tool("viewer-minus", tr("viewer.zoom_out"), icons::ZOOM_OUT)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.zoom_by(0.8, None, window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(48.))
                                    .text_sm()
                                    .text_center()
                                    .child(format!("{:.0}%", scale * 100.)),
                            )
                            .child(
                                tool("viewer-plus", tr("viewer.zoom_in"), icons::ZOOM_IN)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.zoom_by(1.25, None, window, cx)
                                    })),
                            )
                            .child(
                                tool("viewer-fit", tr("viewer.fit"), icons::FIT)
                                    .disabled(closing)
                                    .on_click(cx.listener(|view, _, _, cx| view.reset(cx))),
                            )
                            .child(
                                tool("viewer-copy", tr("viewer.copy_image"), icons::COPY)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, _, cx| view.copy(cx))),
                            )
                            .child(
                                tool("viewer-save", tr("viewer.save_image"), icons::DOWNLOAD)
                                    .disabled(!ready || self.saving)
                                    .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                            )
                            .when(!self.api.is_local_attachment(&self.source.source), |bar| {
                                bar.child(
                                    tool("viewer-original", tr("viewer.original"), icons::LINK)
                                        .disabled(closing)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Ok(url) = view.api.media_url(&view.source.source) {
                                                cx.open_url(&url);
                                            }
                                        })),
                                )
                            })
                            .child(
                                tool("viewer-close", tr("common.close"), icons::CLOSE)
                                    .disabled(closing)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Dismiss))),
                            ),
                    ),
            )
            .children(self.error.as_ref().filter(|_| ready).map(|error| {
                div()
                    .absolute()
                    .bottom_2()
                    .left_4()
                    .text_sm()
                    .opacity(progress)
                    .child(error.clone())
            }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gallery_steps_do_not_wrap_or_cross_boundaries() {
        for count in 1..=10 {
            for index in 0..count {
                assert_eq!(adjacent_index(index, count, -1), index.checked_sub(1));
                assert_eq!(adjacent_index(index, count, 1), (index + 1 < count).then_some(index + 1));
                assert_eq!(adjacent_index(index, count, 0), None);
            }
        }
        assert_eq!(adjacent_index(0, 0, 1), None);
    }
    #[test]
    fn gallery_identity_is_scoped_to_message_and_surface() {
        let images = vec![Source::new("a", "a.png", Some((Surface::History, 7)))];
        assert_eq!(gallery_index(&images, &images[0]), Some(0));
        assert_eq!(gallery_index(&images, &Source::new("a", "a.png", Some((Surface::History, 8)))), None);
        assert_eq!(gallery_index(&images, &Source::new("a", "a.png", Some((Surface::VoiceChat, 7)))), None);
        assert_eq!(gallery_index(&images, &Source::new("b", "b.png", Some((Surface::History, 7)))), None);
    }
    #[test]
    fn gallery_keeps_attachment_identity_and_excludes_unrevealed_spoilers() {
        let image = postline_core::Media { url: "a.png".into(), mime: "image/png".into(), ..Default::default() };
        let spoiler = postline_core::Media { url: "hidden.png".into(), spoiler: true, ..image.clone() };
        let file = postline_core::Media { url: "a.txt".into(), mime: "text/plain".into(), ..Default::default() };
        let media = [image.clone(), spoiler, file, image];
        let images = visible_gallery(&media, Surface::History, 7, |_| false);
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].attachment_index, Some(0));
        assert_eq!(images[1].attachment_index, Some(3));
        assert_eq!(gallery_index(&images, &images[1]), Some(1));
        assert_eq!(visible_gallery(&media, Surface::History, 7, |_| true).len(), 3);
    }
    #[test]
    fn preview_uses_valid_original_dimensions_when_available() {
        let mut media = postline_core::Media { width: Some(4096), height: Some(2048), ..Default::default() };
        assert_eq!(Source::from_media(&media, Surface::History, 7, 0).dimensions, Some((4096., 2048.)));
        media.width = Some(0);
        assert_eq!(Source::from_media(&media, Surface::History, 7, 0).dimensions, None);
    }
    #[test]
    fn safe_name_preserves_actual_format() {
        assert_eq!(
            file_name("photo.jpg", &gpui::ImageFormat::Webp),
            "photo.webp"
        );
        assert_eq!(file_name("../猫.png", &gpui::ImageFormat::Png), "猫.png");
        assert_eq!(file_name("写真.jpeg", &gpui::ImageFormat::Jpeg), "写真.jpeg");
        assert_eq!(file_name("folder\\photo.PNG", &gpui::ImageFormat::Png), "photo.PNG");
        assert_eq!(safe_attachment_name("dir/日本語.tar.gz"), "日本語.tar.gz");
        assert_eq!(safe_attachment_name("../../secret.txt"), "secret.txt");
        assert_eq!(safe_attachment_name(".gitignore"), ".gitignore");
    }
    #[test]
    fn small_static_images_use_the_chat_variant() {
        assert!(std::ptr::fn_addr_eq(viewer_decoder(&gpui::ImageFormat::Png, 768, 320),
            icons::decode_attachment as super::super::people::Decoder));
        assert!(std::ptr::fn_addr_eq(viewer_decoder(&gpui::ImageFormat::Png, 769, 320),
            icons::decode_full_attachment as super::super::people::Decoder));
        assert!(std::ptr::fn_addr_eq(viewer_decoder(&gpui::ImageFormat::Gif, 100, 100),
            icons::decode_full_attachment as super::super::people::Decoder));
    }

    #[test]
    fn small_original_is_not_upscaled_in_preview() {
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(37, 23))
            .write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        let loaded = decode(encoded.into_inner()).unwrap();
        let size = loaded.image.size(0);
        assert_eq!((u32::from(size.width), u32::from(size.height)), (37, 23));
    }

    #[test]
    fn decoding_is_bounded_and_rejects_non_images() {
        assert!(decode(b"not an image".to_vec()).is_err());
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;
    #[test]
    fn webp_clipboard_contains_real_opaque_png_at_original_dimensions() {
        let original = image::RgbaImage::from_pixel(37, 23, image::Rgba([210, 40, 90, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(original)
            .write_to(&mut encoded, image::ImageFormat::WebP)
            .unwrap();
        let loaded = decode(encoded.into_inner()).unwrap();
        let item = clipboard(loaded.bytes.as_slice()).unwrap();
        let gpui::ClipboardEntry::Image(image) = &item.entries()[0] else {
            panic!("missing clipboard image")
        };
        assert_eq!(image.format(), gpui::ImageFormat::Png);
        assert!(image.bytes().starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(image.bytes()).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (37, 23));
        assert_eq!(decoded.get_pixel(10, 10).0, [210, 40, 90, 255]);
    }
}
